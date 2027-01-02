// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The letters: what goes into them (law, language, identifying details) and rendering the
//! templates in `letters/<lang>/<kind>.txt`, which `letters/README.md` describes.
//!
//! Errors of a template are for whoever writes it: not translated.

use std::{fmt, fs, io, io::Read, path::Path, path::PathBuf};

use jiff::civil::Date;
use minijinja::{Environment, ErrorKind, UndefinedBehavior, Value};
use serde_json::Value as Json;

use crate::{
    i18n::{self, Lang, Style},
    model::{Detail, Organization, Subject},
};

const FALLBACK_LANGUAGE: &str = "en";
// Erasure grounds of Art. 17(1) a removal request can name.
pub const ERASURE_GROUNDS: [&str; 4] = ["no_longer_necessary", "consent_withdrawn", "objection", "unlawful"];
// The requests a reminder or a UK complaint to the Organization can refer to.
pub const ORIGINAL_KINDS: [&str; 2] = ["access_request", "removal_request"];
// Spec section 6, research: the grounds for a service no longer used. Overridable per draft.
const DEFAULT_ERASURE_GROUNDS: [&str; 3] = ["no_longer_necessary", "consent_withdrawn", "objection"];
// A Broker usually got the data elsewhere: the Subject never was its customer.
const BROKER_ERASURE_GROUNDS: [&str; 3] = ["objection", "unlawful", "consent_withdrawn"];

// An Operator's own letter may not hang or exhaust the process.
const MAX_TEMPLATE_BYTES: u64 = 32 * 1024;
const MAX_LETTER_BYTES: usize = 1024 * 1024;
const FUEL: u64 = 1_000_000;
// The parser recurses for every operator and block; these keep the stack from overflowing.
const MAX_TAG_BYTES: usize = 200;
const MAX_BLOCK_TAGS: usize = 100;

// --- What goes into a letter -------------------------------------------------------------------

// Supervisory Authority slugs (supervisory-authorities.json) that apply the UK GDPR.
const UK_SUPERVISORY_AUTHORITIES: [&str; 1] = ["gbico"];
const UK_COUNTRIES: [&str; 2] = ["GB", "UK"];
// Which list entries without a request language are written to in German, and by whom. A Subject
// elsewhere would be asked to send a letter they may not be able to read.
const GERMAN_SPEAKING_ORGANIZATIONS: [&str; 3] = ["DE", "AT", "LI"];
const GERMAN_SPEAKING_SUBJECTS: [&str; 5] = ["DE", "AT", "LI", "CH", "LU"];
// The EU, the EEA (IS, LI, NO) and the UK.
const GDPR_COUNTRIES: &str = "AT BE BG CY CZ DE DK EE ES FI FR GR HR HU IE IT LT LU LV MT NL PL PT RO SE SI SK IS LI NO \
                              GB UK";

// How the last line of a postal address names a country (English, and the local names in the lists).
const COUNTRY_NAMES: &[(&str, &[&str])] = &[
    ("AT", &["austria", "österreich"]),
    ("BE", &["belgium", "belgië", "belgique", "belgien"]),
    ("BG", &["bulgaria"]),
    ("CH", &["switzerland", "schweiz", "suisse", "svizzera"]),
    ("CY", &["cyprus"]),
    ("CZ", &["czech republic", "czechia"]),
    ("DE", &["germany", "deutschland"]),
    ("DK", &["denmark", "danmark"]),
    ("EE", &["estonia"]),
    ("ES", &["spain", "españa"]),
    ("FI", &["finland", "suomi"]),
    ("FR", &["france"]),
    ("GB", &["united kingdom", "uk", "great britain", "england", "scotland", "wales", "northern ireland"]),
    ("GR", &["greece"]),
    ("HR", &["croatia"]),
    ("HU", &["hungary"]),
    ("IE", &["ireland"]),
    ("IS", &["iceland"]),
    ("IT", &["italy", "italia"]),
    ("LI", &["liechtenstein"]),
    ("LT", &["lithuania"]),
    ("LU", &["luxembourg", "luxemburg"]),
    ("LV", &["latvia"]),
    ("MT", &["malta"]),
    ("NL", &["netherlands", "the netherlands", "nederland"]),
    ("NO", &["norway", "norge"]),
    ("PL", &["poland", "polska"]),
    ("PT", &["portugal"]),
    ("RO", &["romania"]),
    ("SE", &["sweden", "sverige"]),
    ("SI", &["slovenia"]),
    ("SK", &["slovakia"]),
    ("US", &["united states of america", "united states", "usa"]),
];

/// Lower case for comparing with the lower-case words here, including the few other letters
/// that Python's case-blind matching takes for `s` and `i`.
fn fold(text: &str) -> String {
    text.chars()
        .flat_map(|c| match c {
            'ſ' => 's'.to_lowercase(),
            'ı' | 'İ' => 'i'.to_lowercase(),
            _ => c.to_lowercase(),
        })
        .collect()
}

fn strings(list: &Json) -> impl Iterator<Item = &str> {
    list.as_array().into_iter().flatten().filter_map(Json::as_str)
}

/// The Organization's relevant countries in upper case, without "all".
pub fn countries(organization: &Organization) -> Vec<String> {
    strings(&organization.relevant_countries)
        .filter(|code| !code.is_empty() && code.to_lowercase() != "all")
        .map(str::to_uppercase)
        .collect()
}

/// The country named on the last line of the postal address, if Unlist knows the name.
fn address_country(organization: &Organization) -> Option<&'static str> {
    // The line breaks of Python's `splitlines`.
    let breaks = ['\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}'];
    let last = organization.address.split(breaks).map(strip).rfind(|line| !line.is_empty())?;
    let last = fold(last);
    COUNTRY_NAMES.iter().find(|(_, names)| names.contains(&last.as_str())).map(|(code, _)| *code)
}

fn country_of(subject: &Subject) -> String {
    strip(&subject.country).to_uppercase()
}

/// The law a request invokes: "UK" (the UK GDPR) or "EU".
///
/// The Organization's Supervisory Authority decides if it is known, else its relevant countries:
/// only the UK means UK. Most list entries name no authority, so for a Subject living in the UK
/// an Organization that is relevant in the UK, or everywhere, is asked under UK law too.
pub fn jurisdiction_for(organization: &Organization, subject: &Subject) -> &'static str {
    let authority = organization.supervisory_authority.to_lowercase();
    if !authority.is_empty() {
        return if UK_SUPERVISORY_AUTHORITIES.contains(&authority.as_str()) { "UK" } else { "EU" };
    }
    let found = countries(organization);
    let uk = |code: &String| UK_COUNTRIES.contains(&code.as_str());
    if !found.is_empty() && found.iter().all(uk) {
        return "UK";
    }
    if UK_COUNTRIES.contains(&country_of(subject).as_str()) && (found.is_empty() || found.iter().any(uk)) {
        return "UK";
    }
    "EU"
}

/// Where the Organization sits, for public holidays: its address, else its first relevant country.
pub fn country_for(organization: &Organization) -> Option<String> {
    address_country(organization).map(str::to_owned).or_else(|| countries(organization).into_iter().next())
}

/// The language to write in: the one the list names, else German between German speakers, else English.
pub fn request_language(organization: &Organization, subject: &Subject) -> String {
    let named = strip(&organization.request_language).to_lowercase();
    if !named.is_empty() {
        return named;
    }
    if GERMAN_SPEAKING_SUBJECTS.contains(&country_of(subject).as_str())
        && country_for(organization).is_some_and(|code| GERMAN_SPEAKING_ORGANIZATIONS.contains(&code.as_str()))
    {
        return "de".to_owned();
    }
    FALLBACK_LANGUAGE.to_owned()
}

/// True for a Subject living outside the EU, the EEA and the UK.
pub fn outside_gdpr(subject: &Subject) -> bool {
    let country = country_of(subject);
    !country.is_empty() && !GDPR_COUNTRIES.split_whitespace().any(|code| code == country)
}

/// A Subject outside the GDPR's countries at an Organization relevant only in Switzerland.
///
/// Swiss law applies there, and Unlist has no letters for it.
pub fn swiss_only(organization: &Organization, subject: &Subject) -> bool {
    outside_gdpr(subject) && countries(organization) == ["CH"]
}

pub fn default_erasure_grounds(organization: &Organization) -> [&'static str; 3] {
    if organization.broker { BROKER_ERASURE_GROUNDS } else { DEFAULT_ERASURE_GROUNDS }
}

/// A date as the templates expect it: `2 October 2026` or `2. Oktober 2026`.
pub fn format_date(day: Option<Date>, lang: &str) -> String {
    let lang = if lang == "de" { Lang::De } else { Lang::En };
    day.map(|day| i18n::with_lang(lang, || i18n::show(day, Style::Day))).unwrap_or_default()
}

/// An identifying detail's label in a letter; `None` for a kind without one.
pub fn detail_label(kind: &str, lang: &str) -> Option<&'static str> {
    let [en, de] = match kind {
        "customer_number" => ["Customer number", "Kundennummer"],
        "address" => ["Address", "Anschrift"],
        "previous_address" => ["Previous address", "Frühere Anschrift"],
        "date_of_birth" => ["Date of birth", "Geburtsdatum"],
        _ => return None,
    };
    Some(if lang == "de" { de } else { en })
}

// Words in a required field's description (several languages, as the lists hold them).
const CUSTOMER_NUMBER_WORDS: &[&str] = &[
    "kunde",
    "customer",
    "client", // also "numéro de client" and "cliente"
    "kontonummer",
    "mitglied",
    "member",
    "vertrag",
    "contract",
    "klant",
];
const PREVIOUS_ADDRESS_WORDS: &[&str] = &[
    "previous",
    "former",
    "earlier",
    "vorherig",
    "früher",
    "frueher",
    "voranschrift",
    "vorige",
    "ancienne",
    "anterior",
];

fn asks_customer_number(desc: &str) -> bool {
    // "account.?(number|no|id)"
    let account = desc.match_indices("account").any(|(at, word)| {
        let rest = &desc[at + word.len()..];
        let mut skipped = rest.chars();
        let after_one = skipped.next().filter(|c| *c != '\n').map(|_| skipped.as_str());
        [Some(rest), after_one].into_iter().flatten().any(|r| ["number", "no", "id"].iter().any(|w| r.starts_with(w)))
    });
    account || CUSTOMER_NUMBER_WORDS.iter().any(|word| desc.contains(word))
}

fn asks_previous_address(desc: &str) -> bool {
    let in_word = |c: char| c.is_alphanumeric() || c == '_';
    // "\bold\b" and "\balte"
    let starts = |at: usize| !desc[..at].chars().next_back().is_some_and(in_word);
    let old =
        desc.match_indices("old").any(|(at, _)| starts(at) && !desc[at + 3..].chars().next().is_some_and(in_word));
    old || desc.match_indices("alte").any(|(at, _)| starts(at))
        || PREVIOUS_ADDRESS_WORDS.iter().any(|word| desc.contains(word))
}

/// Which identifying-detail kinds the Organization needs: its required identification fields. Optional
/// ones only where they give nothing away (the customer number is the Organization's own) or help a
/// Broker to find a person who never was its customer.
///
/// Name and email are always in the request already. An address field asks for the current address,
/// unless it says "previous" (or similar). Free-text fields match customer numbers by their words.
pub fn asked_detail_kinds(organization: &Organization) -> Vec<&'static str> {
    let mut kinds = Vec::new();
    let elements = organization.required_elements.as_array().map_or(&[][..], Vec::as_slice);
    let broker = organization.broker && !organization.knows_only_devices();
    // Nobody wrote down what it asks for, but these look people up by name and address.
    let by_address = |kind: &str| matches!(kind, "addresses" | "credit agency");
    if broker && elements.is_empty() && strings(&organization.categories).any(by_address) {
        kinds.push("address");
    }
    for element in elements {
        let field = element.get("type").and_then(Json::as_str).unwrap_or("");
        let desc = fold(element.get("desc").and_then(Json::as_str).unwrap_or(""));
        let found = match field {
            "birthdate" => "date_of_birth",
            "address" if asks_previous_address(&desc) => "previous_address",
            "address" => "address",
            "input" | "textarea" if asks_customer_number(&desc) => "customer_number",
            _ => continue,
        };
        let given = element["optional"] != true || broker || found == "customer_number";
        if given && !kinds.contains(&found) {
            kinds.push(found);
        }
    }
    kinds
}

/// `identifying_details` for a request: only what the Organization asks for, nothing else.
///
/// Customer numbers are per Organization: only those whose label names this Organization (its
/// name, slug, a brand or a domain) are used. Dates of birth and addresses belong to the
/// Subject and are used whenever asked for.
pub fn identifying_lines(organization: &Organization, details: &[Detail], lang: &str) -> Vec<String> {
    let normal = |name: &str| strip(name).to_lowercase();
    let names: Vec<String> = [organization.name.as_str(), organization.slug.as_str()]
        .into_iter()
        .chain(strings(&organization.runs))
        .chain(strings(&organization.domains))
        .map(normal)
        .filter(|name| !name.is_empty())
        .collect();
    let mut lines = Vec::new();
    for kind in asked_detail_kinds(organization) {
        let label = detail_label(kind, lang).unwrap_or(kind);
        for detail in details.iter().filter(|detail| detail.kind == kind) {
            if kind != "customer_number" || names.contains(&normal(&detail.organization_label)) {
                lines.push(format!("{label}: {}", detail.value));
            }
        }
    }
    lines
}

// --- The templates -----------------------------------------------------------------------------

/// Why a letter could not be written. The text is for the Operator.
#[derive(Debug, PartialEq)]
pub enum LetterError {
    /// The template needed a variable the context did not give.
    MissingVariable(String),
    /// Anything else that is wrong with the template or the request for it.
    Template(String),
}

impl fmt::Display for LetterError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (Self::MissingVariable(text) | Self::Template(text)) = self;
        f.write_str(text)
    }
}

impl std::error::Error for LetterError {}

fn wrong(text: impl Into<String>) -> LetterError {
    LetterError::Template(text.into())
}

macro_rules! bundled {
    ($($path:literal),+) => {
        &[$(($path, include_str!(concat!("../letters/", $path, ".txt")))),+]
    };
}

const BUNDLED: &[(&str, &str)] = bundled!(
    "de/access_request",
    "de/authority_letter",
    "de/complaint",
    "de/details_reply",
    "de/id_copy_reply",
    "de/id_pushback",
    "de/reconsider",
    "de/reminder",
    "de/removal_request",
    "en/access_request",
    "en/authority_letter",
    "en/complaint",
    "en/details_reply",
    "en/id_copy_reply",
    "en/id_pushback",
    "en/reconsider",
    "en/reminder",
    "en/removal_request",
    "en/uk_complaint_to_organization"
);

/// Every kind and the variables it cannot do without, besides the five every kind needs.
/// Optional variables are in the README.
fn required(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "access_request" | "details_reply" | "id_pushback" | "id_copy_reply" => &[],
        "removal_request" => &["erasure_grounds"],
        "reminder" => &["original_kind", "original_date", "deadline_date"],
        "reconsider" => &["original_kind"],
        "authority_letter" => &["operator_name", "letter_date"],
        "uk_complaint_to_organization" => &["original_kind", "original_date", "infringement", "remedy"],
        "complaint" => &[
            "supervisory_authority_name",
            "organization_contacts",
            "timeline",
            "infringement",
            "remedy",
            "prior_contact",
            "attachments",
        ],
        _ => return None,
    })
}

const COMMON: [&str; 4] = ["reference", "subject_name", "subject_email", "organization_name"];

fn check(kind: &str, required: &[&str], context: &Json) -> Result<(), LetterError> {
    let missing = |name: &str| context.get(name).is_none_or(Json::is_null);
    let mut absent: Vec<&str> = COMMON.iter().chain(required).copied().filter(|name| missing(name)).collect();
    let truthy = |name: &str| match context.get(name) {
        Some(Json::Array(list)) => !list.is_empty(),
        Some(Json::Bool(yes)) => *yes,
        Some(Json::String(text)) => !text.is_empty(),
        _ => false,
    };
    if absent.is_empty() && kind == "details_reply" && !truthy("details") && !truthy("covers_all_data") {
        absent.push("details");
    }
    if !absent.is_empty() {
        absent.sort_unstable();
        return Err(LetterError::MissingVariable(format!("{kind}: missing {}", absent.join(", "))));
    }
    if kind == "removal_request" {
        let grounds = context.get("erasure_grounds").and_then(Json::as_array);
        let known = |ground: &Json| ground.as_str().is_some_and(|g| ERASURE_GROUNDS.contains(&g));
        if !grounds.is_some_and(|list| list.iter().all(known)) {
            return Err(wrong(format!("{kind}: unknown erasure grounds")));
        }
    }
    let original = context.get("original_kind").and_then(Json::as_str);
    if required.contains(&"original_kind") && !original.is_some_and(|kind| ORIGINAL_KINDS.contains(&kind)) {
        return Err(wrong(format!("{kind}: original_kind must be one of {ORIGINAL_KINDS:?}")));
    }
    Ok(())
}

fn normalise_language(lang: &str) -> String {
    let lang = strip(lang).to_lowercase().replace('_', "-");
    let lang = lang.split('-').next().unwrap_or("");
    let valid = (2..=3).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_lowercase());
    if valid { lang } else { FALLBACK_LANGUAGE }.to_owned()
}

fn own_file(data_dir: &Path, lang: &str, kind: &str) -> PathBuf {
    data_dir.join("mail_templates").join(lang).join(format!("{kind}.txt"))
}

fn bundled(lang: &str, kind: &str) -> Option<&'static str> {
    let wanted = format!("{lang}/{kind}");
    BUNDLED.iter().find(|(path, _)| *path == wanted).map(|(_, source)| *source)
}

/// The language `render` will use for this kind, language and jurisdiction.
pub fn template_language(data_dir: &Path, kind: &str, lang: &str, jurisdiction: &str) -> String {
    let lang = normalise_language(lang);
    // UK templates exist only in English: the German texts cite the EU GDPR as "DSGVO".
    let found = (jurisdiction != "UK" || lang == FALLBACK_LANGUAGE)
        && (own_file(data_dir, &lang, kind).is_file() || bundled(&lang, kind).is_some());
    if found { lang } else { FALLBACK_LANGUAGE.to_owned() }
}

/// The Operator's own version of a letter if there is one, and whether it is, else the bundled one.
fn source(data_dir: &Path, lang: &str, kind: &str) -> Result<(String, String), LetterError> {
    let path = own_file(data_dir, lang, kind);
    if !path.is_file() {
        let text = bundled(lang, kind).ok_or_else(|| wrong(format!("No mail template {lang}/{kind}.txt")))?;
        return Ok((format!("{lang}/{kind}.txt"), text.to_owned()));
    }
    let name = path.display().to_string();
    let mut text = String::new();
    fs::File::open(&path)
        .and_then(|file| file.take(MAX_TEMPLATE_BYTES + 1).read_to_string(&mut text))
        .map_err(|error| wrong(format!("{name}: {error}")))?;
    if text.len() as u64 > MAX_TEMPLATE_BYTES {
        return Err(wrong(format!("{name}: larger than {} KB", MAX_TEMPLATE_BYTES / 1024)));
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if !is_plain(&text) {
        return Err(wrong(format!(
            "{name}: a letter may only use {{% if %}} and {{% for %}} (at most {MAX_BLOCK_TAGS} tags), names, quoted \
             text and comparisons, in tags of at most {MAX_TAG_BYTES} characters"
        )));
    }
    Ok((name, text))
}

/// Whether a template only chooses and repeats. Arithmetic, joining, `set` and the like could
/// build values that use up all memory, which no fuel limit stops.
fn is_plain(mut text: &str) -> bool {
    let mut blocks = 0;
    while let Some(at) = text.find('{') {
        text = &text[at + 1..];
        let end = match text.chars().next() {
            Some('{') => "}}",
            Some('%') => "%}",
            Some('#') => match text[1..].find("#}") {
                Some(length) => {
                    text = &text[length + 3..];
                    continue;
                }
                None => return true, // minijinja reports it
            },
            _ => continue,
        };
        let code = text[1..].strip_prefix(['-', '+']).unwrap_or(&text[1..]);
        if end == "%}" {
            blocks += 1;
            if blocks > MAX_BLOCK_TAGS {
                return false;
            }
            let word = code.trim_start().split(|c: char| !c.is_ascii_alphabetic()).next();
            if !matches!(word, Some("if" | "elif" | "else" | "endif" | "for" | "endfor")) {
                return false;
            }
        }
        let (mut quote, mut escaped) = (None, false);
        let mut closed = None;
        for (at, c) in code.char_indices() {
            if let Some(open) = quote {
                if !escaped && c == open {
                    quote = None;
                }
                escaped = !escaped && c == '\\';
            } else if code[at..].starts_with(end) || (c == '-' && code[at + 1..].starts_with(end)) {
                closed = Some(at + if c == '-' { 3 } else { 2 });
                break;
            } else if c == '"' || c == '\'' {
                quote = Some(c);
            } else if !(c.is_alphanumeric() || c.is_whitespace() || "_.=!<>()".contains(c)) {
                return false;
            }
        }
        match closed {
            Some(length) if length > MAX_TAG_BYTES => return false,
            Some(length) => text = &code[length..],
            None => return true, // minijinja reports it
        }
    }
    true
}

/// Whether a line holds nothing but `{% ... %}` and `{# ... #}`.
fn only_tags(line: &str) -> bool {
    let mut rest = line.trim_matches([' ', '\t']);
    if rest.is_empty() {
        return false;
    }
    while !rest.is_empty() {
        let end = match rest.get(..2) {
            Some("{%") => "%}",
            Some("{#") => "#}",
            _ => return false,
        };
        let Some((_, after)) = rest[2..].split_once(end) else { return false };
        rest = after.trim_start_matches([' ', '\t']);
    }
    true
}

/// A line of only tags produces no line of output, so `{% if %}` can sit on its own line.
fn join_tag_lines(body: &str) -> String {
    body.split_inclusive('\n')
        .map(|line| match line.strip_suffix('\n') {
            Some(content) if only_tags(content) => content.trim_matches([' ', '\t']),
            _ => line,
        })
        .collect()
}

/// A variable as the template sees it: text, yes or no, a list of texts.
fn value(json: &Json) -> Value {
    match json {
        Json::Null => Value::from(()),
        Json::Bool(yes) => Value::from(*yes),
        Json::String(text) => Value::from(text.as_str()),
        Json::Array(list) => Value::from(list.iter().map(value).collect::<Vec<_>>()),
        other => Value::from(other.to_string()),
    }
}

struct Limited(Vec<u8>);

impl io::Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_LETTER_BYTES {
            return Err(io::Error::other("the letter is too long"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn run(name: &str, source: &str, context: &Value) -> Result<String, LetterError> {
    // No filters, functions or loader: a letter needs none.
    let mut env = Environment::empty();
    env.set_undefined_behavior(UndefinedBehavior::SemiStrict); // a misspelt name is an error, not a gap
    env.set_fuel(Some(FUEL));
    env.set_debug(true); // for the name of a missing variable
    let failed = |error: minijinja::Error| {
        if error.kind() == ErrorKind::UndefinedError {
            let what = error.range().and_then(|range| source.get(range)).unwrap_or("a variable");
            LetterError::MissingVariable(format!("{name}: missing {what}"))
        } else if error.kind() == ErrorKind::WriteFailure {
            wrong(format!("{name}: the letter is too long"))
        } else {
            wrong(format!("{name}: {} {}", error.kind(), error.detail().unwrap_or("")))
        }
    };
    let mut out = Limited(Vec::new());
    env.template_from_str(source).map_err(failed)?.render_captured_to(context.clone(), &mut out).map_err(failed)?;
    String::from_utf8(out.0).map_err(|error| wrong(format!("{name}: {error}")))
}

// What Python counts as white space: Unicode's, and the four separator controls.
pub(crate) fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// Render one letter and return (subject, body).
///
/// `context` is a JSON object with the variables of `letters/README.md`. The Operator's own file
/// in `<data_dir>/mail_templates/<lang>/<kind>.txt` comes before the bundled one.
pub fn render(data_dir: &Path, kind: &str, lang: &str, context: &Json) -> Result<(String, String), LetterError> {
    let needed = required(kind).ok_or_else(|| wrong(format!("Unknown mail template kind {kind:?}")))?;
    let jurisdiction = context.get("jurisdiction").and_then(Json::as_str).unwrap_or("");
    if !["EU", "UK"].contains(&jurisdiction) {
        return Err(wrong(format!("jurisdiction must be EU or UK, not {jurisdiction:?}")));
    }
    if kind == "uk_complaint_to_organization" && jurisdiction != "UK" {
        return Err(wrong(format!("{kind} exists only for the UK")));
    }
    check(kind, needed, context)?;

    let lang = template_language(data_dir, kind, lang, jurisdiction);
    let (name, text) = source(data_dir, &lang, kind)?;
    let (first, rest) = text.split_once('\n').unwrap_or((&text, ""));
    let (Some(first), true) = (first.strip_prefix("Subject:"), rest.starts_with('\n')) else {
        return Err(wrong(format!("{name}: the first line must be 'Subject: ...', followed by a blank line")));
    };

    // The short name of the law, by language and jurisdiction.
    let gdpr = match (lang.as_str(), jurisdiction) {
        ("de", "EU") => "DSGVO",
        (_, "UK") if lang != "de" => "UK GDPR",
        _ => "GDPR",
    };
    // What the context says overrides what follows from the jurisdiction.
    let derived = [("uk", Value::from(jurisdiction == "UK")), ("gdpr", gdpr.into()), ("by_email", true.into())];
    let given = context.as_object().into_iter().flatten().map(|(name, json)| (name.as_str(), value(json)));
    let full = Value::from_pairs(derived.into_iter().chain(given));
    let subject = run(&name, first, &full)?;
    let body = run(&name, &join_tag_lines(rest), &full)?;

    // One line, whatever the variables held: the subject becomes a mail header.
    let subject = subject.split(is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    let mut tidy = String::with_capacity(body.len() + 1);
    let mut blank = 0;
    for (number, line) in body.split('\n').map(|line| line.trim_end_matches(is_space)).enumerate() {
        blank = if line.is_empty() { blank + 1 } else { 0 };
        if blank < 2 {
            if number > 0 {
                tidy.push('\n');
            }
            tidy.push_str(line);
        }
    }
    Ok((subject, format!("{}\n", strip(&tidy))))
}
