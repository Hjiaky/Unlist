// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The four jobs of the optional model (spec section 12). Each is a suggestion with a fallback.
//!
//! Every job builds what it sends from explicit values, and sends only what `SENDS` lists. None
//! touches the database, so none can talk to the network inside a transaction: read first, ask,
//! then write what the Operator applies.
//!
//! - Sorting is offered only for mail the rules left unsorted, and the model may answer
//!   transaction, account, bulk or none: order markup is a fact of the HTML, which it never sees.
//! - The reply job sends the new part of the reply only (the quoted original holds the Subject's
//!   request with all their details).
//! - Adapting a draft sends its subject line as well as its body.

use std::{sync::LazyLock, time::Duration};

use regex::Regex;
use serde_json::{Value, json};
use ureq::unversioned::resolver::Resolver;

use super::{client, redaction::Redactor};
use crate::{
    fetch::{self, PageError},
    i18n::{Lang, lang, tr, tr_fmt},
    letters,
    lifecycle::Action,
    message,
    model::{Draft, DraftStatus, LlmSettings, Organization, Subject},
    reply_text::{self, Suggestion},
    scanner::Evidence,
    web::fields::is_address,
};

pub const SORTABLE: [Evidence; 3] = [Evidence::Transaction, Evidence::Account, Evidence::Bulk];
const SORT_TEXT_MAX: usize = 500;
const DRAFT_TEXT_MAX: usize = 40_000;
const REPLY_TEXT_MAX: usize = 12_000;
/// More of a reply than this is not looked at, so that one huge mail cannot keep the scan busy.
const REPLY_BODY_MAX: usize = 100_000;
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
const REASON_MAX: usize = 300;
const PAGE_MAX: u64 = 2 * 1024 * 1024; // bytes read
const PAGE_TEXT_MAX: usize = 30_000; // characters of page text sent
const PAGE_TIMEOUT: Duration = Duration::from_secs(20);

fn cut(text: &str, max: usize) -> &str {
    text.char_indices().nth(max).and_then(|(end, _)| text.get(..end)).unwrap_or(text)
}

fn messages(instructions: &str, text: &str) -> Value {
    json!([{"role": "system", "content": instructions}, {"role": "user", "content": text}])
}

/// A value of a model's answer as text; "" for anything that is not a word or a number.
fn said(found: &Value, name: &str) -> String {
    match &found[name] {
        Value::String(text) => text.clone(),
        Value::Number(number) if number.as_f64() != Some(0.0) => number.to_string(),
        _ => String::new(),
    }
}

fn reason(found: &Value) -> String {
    let words = said(found, "reason").split_whitespace().collect::<Vec<_>>().join(" ");
    cut(&words, REASON_MAX).to_owned()
}

fn failed(job: &str, why: &dyn std::fmt::Display) {
    crate::log!("{job} with the LLM failed: {why}");
}

fn ask(settings: &LlmSettings, job: &str, sent: &Value) -> Option<Value> {
    let answer = client::chat(settings, sent, client::TIMEOUT).and_then(|text| client::parse_json_object(&text));
    answer.map_err(|why| failed(job, &why)).ok()
}

// --- 1. Discovery leftovers ------------------------------------------------------------------

/// The whole request for job 1: built from the sender and the subject line, nothing else.
pub fn sort_messages(sender: &str, subject_line: &str) -> Value {
    let instructions = "You sort the senders of email for a personal-data tool. From the sender and one subject line, \
        say what kind of mail it is. Answer with JSON only: \
        {\"evidence\": \"transaction\" | \"account\" | \"bulk\" | \"none\", \"reason\": \"a few words\"}. \
        transaction: an order, receipt, invoice, booking or shipping notice. \
        account: an account notice such as a welcome, verification, password reset, security or policy notice. \
        bulk: a newsletter or marketing mail. none: you cannot tell.";
    let (sender, line) = (cut(sender, SORT_TEXT_MAX), cut(subject_line, SORT_TEXT_MAX));
    messages(instructions, &format!("Sender: {sender}\nSubject line: {line}"))
}

/// The sender as name and domain.
pub fn sender_of(name: &str, domain: &str) -> String {
    match (name, domain) {
        ("", domain) => domain.to_owned(),
        (name, "") => name.to_owned(),
        _ => format!("{name} ({domain})"),
    }
}

#[derive(Debug)]
pub struct EvidenceSuggestion {
    pub evidence: Evidence,
    pub reason: String,
}

/// Job 1: an evidence kind for a sender the rules left unsorted.
pub fn sort(
    settings: &LlmSettings,
    redactor: &Redactor,
    sender: &str,
    subject_line: &str,
) -> Option<EvidenceSuggestion> {
    if !settings.usable() {
        return None;
    }
    let found = ask(settings, "sorting", &sort_messages(sender, &redactor.redact(subject_line)))?;
    read_evidence(&found)
}

pub fn read_evidence(found: &Value) -> Option<EvidenceSuggestion> {
    let word = said(found, "evidence").trim().to_lowercase();
    let known = SORTABLE.into_iter().chain([Evidence::None]).find(|evidence| evidence.as_str() == word);
    if known.is_none() {
        failed("sorting", &format!("unknown evidence kind {:?}", cut(&word, 40)));
    }
    Some(EvidenceSuggestion { evidence: known?, reason: reason(found) })
}

// --- 2. Drafts in another language -----------------------------------------------------------

/// Languages by their codes, in English and German (from Django's list).
const LANGUAGES: &[(&str, &str, &str)] = &[
    ("af", "Afrikaans", "Afrikaans"),
    ("ar", "Arabic", "Arabisch"),
    ("ast", "Asturian", "Asturisch"),
    ("az", "Azerbaijani", "Aserbaidschanisch"),
    ("be", "Belarusian", "Weißrussisch"),
    ("bg", "Bulgarian", "Bulgarisch"),
    ("bn", "Bengali", "Bengali"),
    ("br", "Breton", "Bretonisch"),
    ("bs", "Bosnian", "Bosnisch"),
    ("ca", "Catalan", "Katalanisch"),
    ("ckb", "Central Kurdish (Sorani)", "Zentralkurdisch (Sorani)"),
    ("cs", "Czech", "Tschechisch"),
    ("cy", "Welsh", "Walisisch"),
    ("da", "Danish", "Dänisch"),
    ("de", "German", "Deutsch"),
    ("dsb", "Lower Sorbian", "Niedersorbisch"),
    ("el", "Greek", "Griechisch"),
    ("en", "English", "Englisch"),
    ("eo", "Esperanto", "Esperanto"),
    ("es", "Spanish", "Spanisch"),
    ("et", "Estonian", "Estnisch"),
    ("eu", "Basque", "Baskisch"),
    ("fa", "Persian", "Persisch"),
    ("fi", "Finnish", "Finnisch"),
    ("fr", "French", "Französisch"),
    ("fy", "Frisian", "Friesisch"),
    ("ga", "Irish", "Irisch"),
    ("gd", "Scottish Gaelic", "Schottisch-Gälisch"),
    ("gl", "Galician", "Galicisch"),
    ("he", "Hebrew", "Hebräisch"),
    ("hi", "Hindi", "Hindi"),
    ("hr", "Croatian", "Kroatisch"),
    ("hsb", "Upper Sorbian", "Obersorbisch"),
    ("hu", "Hungarian", "Ungarisch"),
    ("hy", "Armenian", "Armenisch"),
    ("ia", "Interlingua", "Interlingua"),
    ("id", "Indonesian", "Indonesisch"),
    ("ig", "Igbo", "Igbo"),
    ("io", "Ido", "Ido"),
    ("is", "Icelandic", "Isländisch"),
    ("it", "Italian", "Italienisch"),
    ("ja", "Japanese", "Japanisch"),
    ("ka", "Georgian", "Georgisch"),
    ("kab", "Kabyle", "Kabylisch"),
    ("kk", "Kazakh", "Kasachisch"),
    ("km", "Khmer", "Khmer"),
    ("kn", "Kannada", "Kannada"),
    ("ko", "Korean", "Koreanisch"),
    ("ky", "Kyrgyz", "Kirgisisch"),
    ("lb", "Luxembourgish", "Luxemburgisch"),
    ("lt", "Lithuanian", "Litauisch"),
    ("lv", "Latvian", "Lettisch"),
    ("mk", "Macedonian", "Mazedonisch"),
    ("ml", "Malayalam", "Malayalam"),
    ("mn", "Mongolian", "Mongolisch"),
    ("mr", "Marathi", "Marathi"),
    ("ms", "Malay", "Malaiisch"),
    ("my", "Burmese", "Birmanisch"),
    ("nb", "Norwegian Bokmal", "Norwegian Bokmal"),
    ("ne", "Nepali", "Nepali"),
    ("nl", "Dutch", "Niederländisch"),
    ("nn", "Norwegian Nynorsk", "Norwegisch (Nynorsk)"),
    ("no", "Norwegian", "Norwegian"),
    ("os", "Ossetic", "Ossetisch"),
    ("pa", "Punjabi", "Panjabi"),
    ("pl", "Polish", "Polnisch"),
    ("pt", "Portuguese", "Portugiesisch"),
    ("ro", "Romanian", "Rumänisch"),
    ("ru", "Russian", "Russisch"),
    ("sk", "Slovak", "Slowakisch"),
    ("sl", "Slovenian", "Slowenisch"),
    ("sq", "Albanian", "Albanisch"),
    ("sr", "Serbian", "Serbisch"),
    ("sv", "Swedish", "Schwedisch"),
    ("sw", "Swahili", "Swahili"),
    ("ta", "Tamil", "Tamilisch"),
    ("te", "Telugu", "Telugisch"),
    ("tg", "Tajik", "Tadschikisch"),
    ("th", "Thai", "Thailändisch"),
    ("tk", "Turkmen", "Turkmenisch"),
    ("tr", "Turkish", "Türkisch"),
    ("tt", "Tatar", "Tatarisch"),
    ("udm", "Udmurt", "Udmurtisch"),
    ("ug", "Uyghur", "Uigurisch"),
    ("uk", "Ukrainian", "Ukrainisch"),
    ("ur", "Urdu", "Urdu"),
    ("uz", "Uzbek", "Usbekisch"),
    ("vi", "Vietnamese", "Vietnamesisch"),
];

fn language(code: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    LANGUAGES.iter().find(|(known, _, _)| known.eq_ignore_ascii_case(code))
}

/// The name of a language for the reader; the code in capitals if it is not known.
pub fn language_name(code: &str) -> String {
    let named = language(code).map(|(_, english, german)| if lang() == Lang::De { german } else { english });
    named.map_or_else(|| code.to_uppercase(), |&name| name.to_owned())
}

/// The language a draft could be adapted to: the Organization's, when no template exists for it.
pub fn adapt_target(draft: &Draft, organization: &Organization, subject: &Subject) -> Option<String> {
    if draft.status != DraftStatus::AwaitingApproval {
        return None;
    }
    let wanted = letters::request_language(organization, subject);
    let code = (2..=3).contains(&wanted.len()) && wanted.bytes().all(|byte| byte.is_ascii_lowercase());
    Some(wanted).filter(|wanted| code && *wanted != draft.lang)
}

/// The whole request for job 2: the target language and the (already redacted) draft.
pub fn adapt_messages(code: &str, subject_line: &str, body: &str) -> Value {
    let name = language(code).map_or_else(|| code.to_uppercase(), |&(_, english, _)| english.to_owned());
    let instructions = format!(
        "Translate the email below into {name}. It is a data-protection request a person sends to an \
         organization: keep its meaning, its polite tone and every legal reference. Keep every placeholder in \
         double curly braces, such as {{{{NAME}}}}, exactly as written. Keep the first line in the form \
         'Subject: ...'. Answer with the translated email only."
    );
    messages(&instructions, cut(&format!("Subject: {subject_line}\n\n{body}"), DRAFT_TEXT_MAX))
}

/// The subject line and the text of a translated email.
pub fn split_email(answer: &str) -> Option<(String, String)> {
    static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*```\w*\n|\n```\s*$").expect("a valid pattern"));
    static FIRST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*\**\s*([^:\n]{1,30}?)\s*\**\s*:\s*(.*)$").expect("a valid pattern"));
    let text = FENCE.replace_all(answer.trim(), "");
    let (first, rest) = text.trim().split_once('\n')?;
    let found = FIRST.captures(first)?;
    // "Subject:" as asked, or a translated label on a line that keeps the reference code.
    if rest.trim().is_empty() || (found[1].trim().to_lowercase() != "subject" && !found[2].contains("{{REFERENCE}}")) {
        return None;
    }
    let line = found[2].split_whitespace().collect::<Vec<_>>().join(" ");
    Some((line, format!("{}\n", rest.trim_start_matches('\n').trim_end())))
}

/// Job 2: the draft translated, the Subject's data put back.
pub fn adapt(
    settings: &LlmSettings,
    redactor: &Redactor,
    code: &str,
    subject_line: &str,
    body: &str,
) -> Option<(String, String)> {
    if !settings.usable() {
        return None;
    }
    let (subject_line, body) = (redactor.redact(subject_line), redactor.redact(body));
    let sent = adapt_messages(code, &subject_line, &body);
    let answer = client::chat(settings, &sent, client::TIMEOUT).map_err(|why| failed("adapting a draft", &why)).ok()?;
    read_translation(redactor, &format!("{subject_line}\n{body}"), &answer)
}

pub fn read_translation(redactor: &Redactor, sent: &str, answer: &str) -> Option<(String, String)> {
    let Some((line, body)) = split_email(answer) else {
        failed("adapting a draft", &"the translation has no subject line");
        return None;
    };
    let lost = redactor.missing_in(sent, &format!("{line}\n{body}"));
    if !lost.is_empty() {
        failed("adapting a draft", &format!("the translation lost placeholders {lost:?}"));
        return None;
    }
    // Filled in, it would tell the Organization something that nobody wrote into the letter.
    let added = redactor.missing_in(&format!("{line}\n{body}"), sent);
    if !added.is_empty() {
        failed("adapting a draft", &format!("the translation added placeholders {added:?}"));
        return None;
    }
    Some((redactor.restore(&line), redactor.restore(&body)))
}

// --- 3. Reply outcomes -----------------------------------------------------------------------

/// The whole request for job 3: the (already redacted) reply text, nothing else.
pub fn reply_messages(text: &str) -> Value {
    // The prompt stays English, whoever is reading the page.
    let outcomes = Action::OUTCOMES.iter().filter(|action| **action != Action::Bounce);
    let choices: Vec<String> = outcomes.map(|action| format!("{}: {}.", action.as_str(), action.label_en())).collect();
    let instructions = format!(
        "You read one reply an organization sent to a person's data-protection request (an access or \
         erasure request). Choose the one outcome that fits best and answer with JSON only: \
         {{\"outcome\": \"...\", \"reason\": \"a short reason\"}}. Outcomes: {} If none fits or it only \
         acknowledges the request, answer {{\"outcome\": \"none\", \"reason\": \"...\"}}.",
        choices.join(" ")
    );
    messages(&instructions, cut(text, REPLY_TEXT_MAX))
}

/// What job 3 sends: the new part of a reply's text, the Subject's data replaced.
pub fn reply_text(redactor: &Redactor, body: &str) -> String {
    let new = reply_text::strip_quoted(cut(body, REPLY_BODY_MAX));
    cut(&redactor.redact(new.trim()), REPLY_TEXT_MAX).to_owned()
}

/// Job 3: what the model makes of a reply, or None, so that the keyword rules apply. Touches no
/// database: call it once per reply, before the transaction that stores it.
pub fn suggest(settings: &LlmSettings, redactor: &Redactor, body: &str) -> Option<Suggestion> {
    if !settings.usable() {
        return None;
    }
    let text = reply_text(redactor, body);
    if text.trim().is_empty() {
        return None;
    }
    let answer =
        client::chat(settings, &reply_messages(&text), REPLY_TIMEOUT).and_then(|text| client::parse_json_object(&text));
    let found = answer.map_err(|why| failed("suggesting a reply outcome", &why)).ok()?;
    read_outcome(settings, &found, body)
}

pub fn read_outcome(settings: &LlmSettings, found: &Value, body: &str) -> Option<Suggestion> {
    let word = said(found, "outcome").trim().to_lowercase();
    let action = Action::OUTCOMES.into_iter().find(|action| action.as_str() == word && *action != Action::Bounce)?;
    // Stored with the reply, so in English.
    let label = crate::i18n::with_lang(Lang::En, || settings.source_label());
    let note = format!("{label}: {}", reason(found)).trim_end_matches([':', ' ']).to_owned();
    // The details the Operator confirms are read from the reply here, as the rules read them.
    let body = reply_text::strip_quoted(cut(body, REPLY_BODY_MAX));
    let is = |wanted| action == wanted;
    Some(Suggestion {
        outcome: action.as_str(),
        source: "llm",
        note,
        exception: if is(Action::Refused) { reply_text::cited_exception(&body) } else { String::new() },
        suppression_confirmed: is(Action::Removed).then(|| reply_text::SUPPRESSION.is_match(&body)),
        with_reasons: is(Action::ExtensionAnnounced).then(|| reply_text::REASONS.is_match(&body)),
    })
}

// --- 4. Privacy contact ----------------------------------------------------------------------

/// The whole request for job 4: the public page's text, nothing else.
pub fn contact_messages(page_text: &str) -> Value {
    let instructions = "Below is the text of an organization's privacy policy. Find how a person contacts the \
        organization about data protection (its data protection officer or privacy team). Answer with JSON only: \
        {\"email\": \"...\", \"address\": \"...\", \"webform\": \"...\", \"reason\": \"a few words\"}. \
        address: the full postal address for data-protection requests, one line per part. webform: the full \
        URL of a form for privacy requests. Use an empty string for anything the text does not state; \
        never guess.";
    messages(instructions, cut(page_text, PAGE_TEXT_MAX))
}

#[derive(Debug, PartialEq)]
pub struct Contact {
    pub email: String,
    pub address: String,
    pub webform: String,
    pub reason: String,
}

fn clean_email(value: &str) -> String {
    let value = value.trim();
    let value = value.strip_prefix("mailto:").unwrap_or(value);
    if is_address(value) { cut(value, 300).to_owned() } else { String::new() }
}

fn clean_webform(value: &str) -> String {
    static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://[^\s/]+\.[^\s]+$").expect("a valid pattern"));
    let value = value.trim();
    if URL.is_match(value) { cut(value, 1000).to_owned() } else { String::new() }
}

/// None if the answer names no usable contact.
pub fn read_contact(found: &Value) -> Option<Contact> {
    let address = said(found, "address");
    let lines = address.split(['\n', '\r', '\x0b', '\x0c', '\u{85}', '\u{2028}', '\u{2029}']);
    let address = lines.map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
    let (email, webform) = (clean_email(&said(found, "email")), clean_webform(&said(found, "webform")));
    if email.is_empty() && address.is_empty() && webform.is_empty() {
        return None;
    }
    Some(Contact { email, address: cut(&address, 1000).to_owned(), webform, reason: reason(found) })
}

/// The readable text of the public page at `url`. The error is a sentence for the Operator.
pub fn page_text(url: &str, resolver: impl Resolver) -> Result<String, String> {
    let page = fetch::page(url, resolver, &client::user_agent(), PAGE_MAX, PAGE_TIMEOUT).map_err(|why| match why {
        PageError::Address => tr("Enter an http:// or https:// address."),
        PageError::NotFound(host) => tr_fmt("{host} could not be found.", &[("host", &host)]),
        PageError::NotPublic(host) => tr_fmt("{host} is not a public address.", &[("host", &host)]),
        PageError::Status(code) => tr_fmt("The page answered HTTP {code}.", &[("code", &code)]),
        PageError::TooLarge => tr("The page is too large."),
        PageError::Failed(error) => tr_fmt("The page could not be fetched: {error}", &[("error", &error)]),
    })?;
    let kind = page.content_type.as_str();
    if !["text/html", "application/xhtml+xml", "text/plain"].contains(&kind) {
        return Err(tr_fmt("The address is not a web page ({type}).", &[("type", &cut(kind, 100))]));
    }
    let charset = message::charset_of(&page.charset).unwrap_or_default();
    let mut text = charset.decode(&page.body).into_owned();
    if kind != "text/plain" {
        text = reply_text::html_to_text(&text);
    }
    match text.trim() {
        "" => Err(tr("The page has no text.")),
        text => Ok(cut(text, PAGE_TEXT_MAX).to_owned()),
    }
}

/// Job 4: fetch the public page at `url` and ask for its data-protection contact. `Err` is why the
/// page could not be fetched; `resolver` is `fetch::public()` outside the tests.
pub fn find_contact(settings: &LlmSettings, url: &str, resolver: impl Resolver) -> Result<Option<Contact>, String> {
    if !settings.usable() {
        return Ok(None);
    }
    let text = page_text(url, resolver)?;
    Ok(ask(settings, "finding a privacy contact", &contact_messages(&text)).and_then(|found| read_contact(&found)))
}
