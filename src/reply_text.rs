// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Reading an answer: its headers, text and files, what a delivery report says, and a guess at the
//! outcome by keyword rules in English and German (spec section 7). Pure: no database.
//!
//! - A delivery report whose only action is `delayed` (or `delivered`, `relayed`, `expanded`) is no
//!   bounce.
//! - `Auto-Submitted: auto-generated` alone is no automatic reply: ticket systems send real answers
//!   with it.

use std::sync::LazyLock;

use jiff::{Timestamp, civil::Date, tz::TimeZone};
use mail_parser::{MessagePart, decoders::html::add_html_token};
use regex::{Match, Regex};
use sha2::{Digest, Sha256};

use crate::{
    domains, hex, i18n,
    message::{self, Headers, Message, collapse, content_type, decode, host_of, is_message, lines, parts, plain},
    scanner::{self, cut, pattern},
};

const BODY_MAX: usize = 200_000; // characters of text kept per reply
const RULES_TEXT_MAX: usize = 20_000; // characters the keyword rules read
const PARTS_MAX: usize = 50;
const RETURNED_MAX: usize = 3; // returned messages of a delivery report, and reference codes per subject line
const FILE_MAX: usize = 50 * 1024 * 1024; // bytes, as for an upload

// --- Suggestions -----------------------------------------------------------------------------

/// A guess at a reply's outcome. Shown to the Operator, never applied on its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub outcome: &'static str,
    /// "rules" or "llm".
    pub source: &'static str,
    /// Why, in a few words.
    pub note: String,
    /// What a refusal refers to.
    pub exception: String,
    pub suppression_confirmed: Option<bool>,
    pub with_reasons: Option<bool>,
}

/// "Welche Daten meinen Sie", not "welche Daten wir über Sie gespeichert haben"; see `which_data`.
const WHICH_DATA: &str = r"welche[nrs]? (daten|informationen|konto|zeitraum|dienst|vertrag)\b";

const REFUSED: &str = "refused";

/// Each outcome with what gives it away. The first that fits wins.
#[rustfmt::skip]
const RULES: [(&str, &[&str]); 7] = [
    ("refused", &[
        r"\b(unable|not able|cannot|can ?not|can't|won't|will not)( to)? (fully )?(delete|erase|remove|comply|fulfil|fulfill)",
        r"\b(must|need to|required to|obliged to|obligated to|have to) (retain|keep|store)\b",
        r"\bretention (period|obligation|requirement|dut)",
        r"\b(refuse|decline|reject)(d|s)?\b.{0,40}\brequest",
        r"\bart(icle|\.)? ?17 ?\(3\)",
        r"\bmanifestly unfounded\b",
        r"\bart(icle|\.)? ?12 ?\(5\)",
        r"(können|könnten|dürfen)\b.{0,60}\bnicht\b.{0,30}(löschen|entfernen|nachkommen)",
        r"nicht gelöscht werden",
        r"aufbewahrungs(pflicht|frist)",
        r"(aufbewahren|speichern) müssen|müssen\b.{0,40}\b(aufbewahren|speichern)",
        r"\blehnen\b.{0,60}\bab\b",
        r"art\.? ?17 abs\.? ?3",
        r"offenkundig unbegründet",
    ]),
    ("extension_announced", &[
        r"\bextend(ed|ing)? (the )?(deadline|period|time|response time)",
        r"\bextension\b",
        r"\b(two|2) (further|additional|more) months\b",
        r"\bneed (more|additional|further) time\b",
        r"fristverlängerung",
        r"(frist|bearbeitungszeit|bearbeitungsfrist)\b.{0,40}verlänger",
        r"verlänger\w*\b.{0,40}\b(frist|monate)",
        r"(zwei|2) (weitere|zusätzliche) monate",
    ]),
    ("clarification_asked", &[
        r"\bplease (specify|clarify)\b",
        r"\b(specify|clarify) (which|what) (personal )?(data|information)",
        r"\bwhich (personal )?(data|information) (you are|you're) (requesting|looking for|interested in)",
        r"\bnarrow (down )?(your|the) request",
        r"bitte (präzisieren|konkretisieren|spezifizieren)",
        WHICH_DATA,
        r"auf welche\b.{0,40}\bbezieh",
    ]),
    ("id_or_details_asked", &[
        r"\bverify (your )?identity\b",
        r"\bidentity (document|card|verification|check)",
        r"\b(copy|scan|photo|picture) of (your |a |an )?(valid )?(id|passport|identity|driving licen[cs]e|driver'?s licen[cs]e)",
        r"\bpassport\b",
        r"\bproof of (identity|address)\b",
        r"\bconfirm (your )?identity\b",
        r"\bphoto id\b",
        r"\b(verify|verification of) (you|your)\b",
        r"\bunable to (identify|locate|find) (you|your account|your data)",
        r"\b(provide|send|tell)( us)?( with)? (your )?.{0,30}(customer number|account number|date of birth|order number|postal address)",
        r"ausweis",
        r"reisepass",
        r"identität\w*\b.{0,40}\b(bestätigen|nachweisen|prüfen|verifizieren)",
        r"identitätsnachweis|identitätsprüfung",
        r"(kundennummer|geburtsdatum|anschrift|bestellnummer)\b.{0,60}\b(mitteilen|nennen|angeben|zusenden|übermitteln)",
        r"nicht (eindeutig )?(zuordnen|identifizieren)",
    ]),
    ("removed", &[
        r"\b(have|has|had|been|was|were) (now |successfully |permanently |fully )*(deleted|erased|removed)\b",
        r"\b(deleted|erased|removed) (all )?(of )?(your|the) (personal )?(data|information|account|details|records?)\b",
        r"\bdeletion (is |has been )?(complete|completed|confirmed|carried out)",
        r"\b(wurden|wurde|ist|sind|haben)\b.{0,60}\bgelöscht\b",
        r"löschung\b.{0,40}\b(durchgeführt|abgeschlossen|bestätigt|erfolgt)",
    ]),
    ("nothing_held", &[
        r"\b(no|not any) (personal )?(data|information|records?)\b.{0,60}\b(about|on|for|relating to|regarding|concerning)\b (you|your)",
        r"\b(do|does|did) not (hold|have|store|process|keep) any\b",
        r"\bcould not find any\b",
        r"\bno (matching |such )?(account|record|data)s? (was |were )?found\b",
        r"\bwe (hold|have|store|process) no (personal )?(data|information)",
        r"keine (personenbezogenen )?daten",
        r"keine (daten|informationen|einträge|datensätze)\b.{0,40}\b(gespeichert|vorhanden|gefunden)",
        r"\b(kein|keinen) (kundenkonto|konto|eintrag|datensatz)",
    ]),
    ("listing_found", &[
        r"\b(copy|overview|summary|export) of (your|the) (personal )?(data|information)",
        r"\b(attached|enclosed|attachment)\b.{0,60}\b(data|information)\b",
        r"\bthe following (personal )?(data|information)\b",
        r"\byour (personal )?data\b",
        r"\b(datenauskunft|(ihre|die|unsere) auskunft)\b",
        r"\bauskunft\b.{0,60}\b(anbei|anhang|beigefügt|erteilen wir)",
        r"\b(erteilen wir|anbei|anhang|beigefügt)\b.{0,80}\bauskunft\b",
        r"(kopie|übersicht|auszug|export) (ihrer|der) (personenbezogenen )?daten",
        r"(anbei|anhang|beigefügt)\b.{0,60}\bdaten",
        r"folgende (daten|informationen)",
    ]),
];

/// Speaks of a list that keeps an address from being collected again.
pub static SUPPRESSION: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"suppression|sperrliste|sperrvermerk|werbesperre|robinson|do[- ]not[- ](contact|mail|call|",
        r"email)|block ?list|blacklist",
    ))
});

/// Gives a reason for taking longer.
pub static REASONS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\bbecause\b|\bdue to\b|\bowing to\b|\bcomplex|\bnumber of requests\b|\bvolume of\b|",
        r"\baufgrund\b|\bwegen\b|komplexität|vielzahl|umfang",
    ))
});

static EXCEPTION_HINTS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\bart(icle|\.)?\s*\d|§|legal obligation|legal requirement|retain|retention|aufbewahr|",
        r"gesetzlich|\btax|steuer|handelsrecht|\bhgb\b|\bao\b|accounting|buchhaltung|fraud|betrug|",
        r"legal claims|rechtsansprüch|freedom of expression|meinungsfreiheit|public interest|",
        r"öffentlichen interesse|manifestly|offenkundig",
    ))
});

static ACKNOWLEDGEMENT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(we have|we've) received your (request|email|message)|thank you for (your|contacting)|",
        r"(wir haben|haben wir) ihre (anfrage|e-mail|nachricht)\b.{0,20}erhalten|",
        r"vielen dank für ihre (anfrage|nachricht)",
    ))
});

// Words that contain "ID" without asking for an identity document.
static NOT_AN_ID: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\b(ticket|request|case|customer|reference|order|user|account|message|transaction|vorgangs|",
        r"kunden)[- ]?id\b",
    ))
});

static QUOTE_START: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"^(-{2,}\s*(original message|ursprüngliche nachricht|forwarded message|",
        r"weitergeleitete nachricht)|on .{0,200}wrote:|am .{0,200}schrieb.{0,100}:)\s*$",
    ))
});

static OUT_OF_OFFICE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"out of (the )?office|automatic reply|auto[- ]?reply|autoreply|auto[- ]?response|",
        r"away from (the )?office|on (vacation|holiday|leave)|abwesenheit|abwesend|automatische antwort|",
        r"nicht im büro|urlaub",
    ))
});

fn rules() -> &'static [(&'static str, Vec<Regex>)] {
    static COMPILED: LazyLock<Vec<(&str, Vec<Regex>)>> = LazyLock::new(|| {
        RULES.map(|(outcome, patterns)| (outcome, patterns.iter().map(|p| pattern(p)).collect())).into()
    });
    &COMPILED
}

/// What in the text gives this outcome away.
fn find<'t>(patterns: &[Regex], text: &'t str) -> Option<&'t str> {
    patterns.iter().find_map(|rule| {
        if rule.as_str().ends_with(WHICH_DATA) { which_data(rule, text) } else { rule.find(text).map(|m| m.as_str()) }
    })
}

fn which_data<'t>(start: &Regex, text: &'t str) -> Option<&'t str> {
    static US: LazyLock<Regex> = LazyLock::new(|| pattern(r"^.{0,60}\b(wir|gespeichert|verarbeitet|verarbeiten)\b"));
    static YOU: LazyLock<Regex> = LazyLock::new(|| pattern(r"^.{0,60}\b(sie|ihre|es geht|geht es)\b"));
    start.find_iter(text).find_map(|found| {
        let rest = text.get(found.end()..).filter(|rest| !US.is_match(rest))?;
        text.get(found.start()..found.end() + YOU.find(rest)?.end())
    })
}

/// The new part of a reply: without ">" lines and without the quoted original below it.
pub fn strip_quoted(text: &str) -> String {
    let new = lines(text).take_while(|line| !QUOTE_START.is_match(line.trim()));
    new.filter(|line| !line.trim_start().starts_with('>')).collect::<Vec<_>>().join("\n")
}

/// Sentences and paragraphs.
fn sentences(text: &str) -> Vec<String> {
    static END: LazyLock<Regex> = LazyLock::new(|| pattern(r"[.!?]\s+|\n\s*\n"));
    let mut start = 0;
    let mut found = Vec::new();
    for end in END.find_iter(text) {
        let mark = usize::from(!end.as_str().starts_with('\n')); // the full stop belongs to the sentence
        found.push(collapse(text.get(start..end.start() + mark).unwrap_or_default()));
        start = end.end();
    }
    found.push(collapse(text.get(start..).unwrap_or_default()));
    found.retain(|sentence| !sentence.is_empty());
    found
}

/// The sentence of a refusal that names the exception or legal duty, as best the rules can tell.
pub fn cited_exception(text: &str) -> String {
    let sentences = sentences(text);
    let refusal = rules().iter().find(|(outcome, _)| *outcome == REFUSED).map(|(_, patterns)| patterns.as_slice());
    let named = sentences.iter().find(|sentence| EXCEPTION_HINTS.is_match(sentence));
    let cited =
        named.or_else(|| sentences.iter().find(|sentence| find(refusal.unwrap_or_default(), sentence).is_some()));
    cited.map(|sentence| cut(sentence, 300)).unwrap_or_default()
}

/// The keyword rules, in English and German.
pub fn rules_suggestion(subject_line: &str, body: &str, has_files: bool) -> Option<Suggestion> {
    static BARE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bID\b").expect("a valid pattern"));
    // A subject line with a reference code is ours, sent back to us.
    let subject_line = if reference_codes(subject_line).is_empty() { subject_line } else { "" };
    let text = cut(&format!("{subject_line}\n{}", strip_quoted(body)), RULES_TEXT_MAX);
    let suppression = SUPPRESSION.is_match(&text);
    // Keeping an address on a suppression list after removal is what a Removal Request asks a
    // Broker for, not a refusal.
    let removed =
        suppression && rules().iter().any(|(outcome, rule)| *outcome == "removed" && find(rule, &text).is_some());
    let suggestion = |outcome, note: String| Suggestion {
        outcome,
        source: "rules",
        note,
        exception: String::new(),
        suppression_confirmed: None,
        with_reasons: None,
    };
    for (outcome, patterns) in rules() {
        if removed && *outcome == REFUSED {
            continue;
        }
        let mut found = find(patterns, &text);
        if *outcome == "id_or_details_asked" && BARE_ID.is_match(&NOT_AN_ID.replace_all(&text, " ")) {
            found = found.or(Some("ID"));
        }
        let Some(found) = found else { continue };
        if *outcome == "listing_found" && !has_files && ACKNOWLEDGEMENT.is_match(&text) {
            return None; // "we received your request" is not an answer yet
        }
        let suggestion = suggestion(*outcome, format!("“{}”", cut(&collapse(found), 60)));
        return Some(match *outcome {
            REFUSED => Suggestion { exception: cited_exception(&text), ..suggestion },
            "removed" => Suggestion { suppression_confirmed: Some(suppression), ..suggestion },
            "extension_announced" => Suggestion { with_reasons: Some(REASONS.is_match(&text)), ..suggestion },
            _ => suggestion,
        });
    }
    // The note is stored in English and translated on the page.
    has_files.then(|| suggestion("listing_found", "Files are attached".to_owned()))
}

// --- HTML ------------------------------------------------------------------------------------

const BLOCKS: [&str; 22] = [
    "p", "div", "br", "li", "tr", "table", "ul", "ol", "h1", "h2", "h3", "h4", "h5", "h6", "section", "article",
    "header", "footer", "pre", "hr", "dd", "dt",
];

#[derive(Default)]
struct HtmlText {
    out: String,
    /// How many elements with nothing to read are open, and how many quotes.
    skip: usize,
    quote: usize,
}

impl HtmlText {
    fn newline(&mut self) {
        self.out.push_str(if self.quote > 0 { "\n> " } else { "\n" });
    }

    fn start(&mut self, tag: &str) {
        match tag {
            "script" | "style" | "head" | "title" => self.skip += 1,
            "body" => self.skip = 0, // ends a head that nobody closed
            "blockquote" => {
                self.quote += 1;
                self.newline();
            }
            _ if BLOCKS.contains(&tag) => {
                self.newline();
                self.out.push_str(if tag == "li" { "- " } else { "" });
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: &str) {
        match tag {
            "script" | "style" | "head" | "title" => self.skip = self.skip.saturating_sub(1),
            "blockquote" => {
                self.quote = self.quote.saturating_sub(1);
                self.newline();
            }
            _ if BLOCKS.contains(&tag) => self.newline(),
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        if self.skip > 0 {
        } else if self.quote > 0 {
            self.out.push_str(&text.replace('\n', "\n> "));
        } else {
            self.out.push_str(text);
        }
    }
}

/// Readable text from HTML: blocks become lines, quotes get ">", so that `strip_quoted` finds them.
///
/// Reads tags as a browser does, in one pass: whatever is never closed ends the text.
pub fn html_to_text(html: &str) -> String {
    static COMMENT_END: LazyLock<Regex> = LazyLock::new(|| pattern("^-?>|--!?>"));
    let mut writer = HtmlText::default();
    let mut raw: Option<String> = None; // the open element whose content is no HTML
    let mut rest = html;
    loop {
        let end = match &raw {
            Some(tag) => closing_tag(rest, tag),
            None => rest.find('<'),
        };
        let (text, markup) = rest.split_at_checked(end.unwrap_or(rest.len())).unwrap_or((rest, ""));
        if matches!(raw.as_deref(), None | Some("title" | "textarea")) {
            writer.text(&unescape(text));
        } else {
            writer.text(text);
        }
        let Some(inside) = markup.strip_prefix('<') else { break };
        let is_tag = |text: &str| text.starts_with(|c: char| c.is_ascii_alphabetic());
        let after = if is_tag(inside) {
            read_tag(inside).map(|(tag, closed, after)| {
                if !closed {
                    writer.start(&tag);
                } else if BLOCKS.contains(&tag.as_str()) {
                    writer.newline();
                }
                const RAW: [&str; 8] = ["script", "style", "xmp", "iframe", "noembed", "noframes", "textarea", "title"];
                raw = Some(tag).filter(|tag| !closed && RAW.contains(&tag.as_str()));
                after
            })
        } else if let Some(name) = inside.strip_prefix('/').filter(|name| is_tag(name)) {
            read_tag(name).map(|(tag, _, after)| {
                writer.end(&tag);
                raw = None;
                after
            })
        } else if let Some(comment) = inside.strip_prefix("!--") {
            COMMENT_END.find(comment).and_then(|end| comment.get(end.end()..))
        } else if let Some(data) = inside.strip_prefix("![CDATA[") {
            data.split_once("]]>").map(|(_, after)| after)
        } else if inside.starts_with(['!', '?', '/']) && inside != "/" {
            inside.split_once('>').map(|(_, after)| after)
        } else {
            writer.text("<");
            Some(inside)
        };
        let Some(after) = after else { break };
        rest = after;
    }
    let mut text = String::new();
    let mut empty = 0;
    for line in lines(&writer.out).map(collapse) {
        empty = if line.is_empty() { empty + 1 } else { 0 };
        if empty < 2 {
            text.push_str(&line);
            text.push('\n');
        }
    }
    text.trim().to_owned()
}

fn is_html_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\r' | b'\x0c' | b' ')
}

/// Where `</tag` starts.
fn closing_tag(html: &str, tag: &str) -> Option<usize> {
    html.match_indices("</").map(|(at, _)| at).find(|at| {
        let after = html.as_bytes().get(at + 2..).unwrap_or_default();
        after.get(..tag.len()).is_some_and(|name| name.eq_ignore_ascii_case(tag.as_bytes()))
            && after.get(tag.len()).is_some_and(|byte| is_html_space(*byte) || matches!(byte, b'/' | b'>'))
    })
}

/// A tag from its name on: the name in lower case, whether it ends in "/>", and what follows. None
/// if it never ends. A ">" within quotes does not end it.
fn read_tag(html: &str) -> Option<(String, bool, &str)> {
    let bytes = html.as_bytes();
    let run =
        |from: usize, accept: fn(u8) -> bool| from + bytes.iter().skip(from).take_while(|byte| accept(**byte)).count();
    let name_end = run(0, |byte| !is_html_space(byte) && !matches!(byte, b'/' | b'>'));
    let mut at = name_end;
    loop {
        let gap = at;
        at = run(at, |byte| is_html_space(byte) || byte == b'/');
        let before = *bytes.get(at.checked_sub(1)?)?;
        if *bytes.get(at)? == b'>' {
            return Some((html.get(..name_end)?.to_ascii_lowercase(), at > gap && before == b'/', html.get(at + 1..)?));
        }
        if !is_html_space(before) && !matches!(before, b'/' | b'"' | b'\'') {
            return None;
        }
        at = run(at + 1, |byte| !is_html_space(byte) && !matches!(byte, b'/' | b'=' | b'>')); // an attribute
        let equals = run(at, is_html_space);
        if bytes.get(equals) != Some(&b'=') {
            continue;
        }
        let value = run(equals + 1, is_html_space);
        match *bytes.get(value)? {
            quote @ (b'"' | b'\'') => {
                let end = bytes.iter().skip(value + 1).position(|byte| *byte == quote);
                at = end.map_or(at, |length| value + length + 2);
            }
            _ => at = run(value, |byte| !is_html_space(byte) && byte != b'>'),
        }
    }
}

/// Character references that count without the ";" too, for old HTML.
#[rustfmt::skip]
const WITHOUT_SEMICOLON: &str = "\
    AElig AMP Aacute Acirc Agrave Aring Atilde Auml COPY Ccedil ETH Eacute Ecirc Egrave Euml GT Iacute \
    Icirc Igrave Iuml LT Ntilde Oacute Ocirc Ograve Oslash Otilde Ouml QUOT REG THORN Uacute Ucirc \
    Ugrave Uuml Yacute aacute acirc acute aelig agrave amp aring atilde auml brvbar ccedil cedil cent \
    copy curren deg divide eacute ecirc egrave eth euml frac12 frac14 frac34 gt iacute icirc iexcl \
    igrave iquest iuml laquo lt macr micro middot nbsp not ntilde oacute ocirc ograve ordf ordm oslash \
    otilde ouml para plusmn pound quot raquo reg sect shy sup1 sup2 sup3 szlig thorn times uacute ucirc \
    ugrave uml uuml yacute yen yuml";

/// Text with its character references (`&uuml;`, `&#252;`) replaced.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let (number, digits): (bool, fn(char) -> bool) = match after.as_bytes() {
            [b'#', b'x' | b'X', ..] => (true, |c| c.is_ascii_hexdigit()),
            [b'#', ..] => (true, |c| c.is_ascii_digit()),
            _ => (false, |c| !"\t\n\x0c <&#;".contains(c)),
        };
        let prefix = if after.starts_with("#x") || after.starts_with("#X") { 2 } else { usize::from(number) };
        let name = after.get(prefix..).unwrap_or_default();
        let limit = if number { usize::MAX } else { 32 };
        let length: usize = name.chars().take(limit).take_while(|c| digits(*c)).map(char::len_utf8).sum();
        let closed = name.get(length..).is_some_and(|tail| tail.starts_with(';'));
        let name = name.get(..length).unwrap_or_default();
        let replaced = |name: &str| {
            let token = format!("&{}{name};", after.get(..prefix).unwrap_or_default());
            let mut found = String::new();
            add_html_token(&mut found, token.as_bytes(), false);
            (found != token).then_some(found)
        };
        let is_old = |name: &&str| WITHOUT_SEMICOLON.split(' ').any(|old| old == *name);
        if let Some(found) = replaced(name).filter(|_| !name.is_empty() && (number || closed)) {
            let invisible = number && found.chars().all(|c| c.is_control() && !"\t\n\x0c\r".contains(c));
            out.push_str(if invisible { "" } else { &found });
            rest = after.get(prefix + length + usize::from(closed)..).unwrap_or_default();
        } else if let Some(old) = (2..=6).rev().filter_map(|end| name.get(..end)).find(is_old) {
            out.extend(replaced(old));
            rest = after.get(old.len()..).unwrap_or_default();
        } else {
            out.push('&');
            rest = after;
        }
    }
    out + rest
}

// --- Parts -----------------------------------------------------------------------------------

fn is_attachment(part: &MessagePart) -> bool {
    part.content_disposition().is_some_and(|disposition| disposition.is_attachment())
}

/// The first plain-text part, else the first HTML part as text. Attached messages are not read.
pub fn body_text(message: &Message) -> String {
    let root = message.root().map(|root| root.id());
    let parts = parts(message.root(), PARTS_MAX, |part| Some(part.id()) == root || !is_message(part));
    let text_of = |kind: &str| {
        let part = parts.iter().find(|part| !is_attachment(part) && content_type(part) == kind)?;
        Some(decode(part, &part.decoded()))
    };
    let text = text_of("text/plain").filter(|text| !text.trim().is_empty());
    let text = text.or_else(|| Some(html_to_text(&text_of("text/html")?))).unwrap_or_default();
    cut(text.replace("\r\n", "\n").trim(), BODY_MAX)
}

pub struct FilePart {
    /// As the sender wrote it: never a path to write to.
    pub name: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// The files a reply carries: attachments, and attached messages as `.eml`. Inline images are skipped.
pub fn file_parts(message: &Message) -> Vec<FilePart> {
    let mut files = Vec::new();
    for part in parts(message.root(), PARTS_MAX, |part| !is_message(part)) {
        let content_type = content_type(&part);
        let name = collapse(part.attachment_name().unwrap_or_default());
        let number = files.len() + 1;
        let (standard_name, content_type, data) = if is_message(&part) {
            if !is_attachment(&part) && name.is_empty() {
                continue;
            }
            let data = part.nested().map_or_else(|| part.decoded().into_owned(), |inner| inner.raw().to_vec());
            (format!("attached-message-{number}.eml"), "message/rfc822".to_owned(), data)
        } else {
            let attached = is_attachment(&part);
            let inline_image = content_type.starts_with("image/") && part.headers().contains("Content-ID");
            if !attached && (inline_image || name.is_empty() || content_type.starts_with("text/")) {
                continue;
            }
            (format!("attachment-{number}{}", extension(&content_type)), content_type, part.decoded().into_owned())
        };
        if data.len() <= FILE_MAX {
            files.push(FilePart { name: if name.is_empty() { standard_name } else { name }, content_type, data });
        }
    }
    files
}

fn extension(content_type: &str) -> &'static str {
    match content_type {
        "application/pdf" => ".pdf",
        "application/zip" => ".zip",
        "application/json" => ".json",
        "application/xml" | "text/xml" => ".xml",
        "application/msword" => ".doc",
        "application/vnd.ms-excel" => ".xls",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => ".docx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => ".xlsx",
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/gif" => ".gif",
        "text/plain" => ".txt",
        "text/html" => ".html",
        "text/csv" => ".csv",
        _ => ".bin",
    }
}

// --- Headers ---------------------------------------------------------------------------------

pub fn normalise_message_id(id: &str) -> String {
    id.trim().trim_matches(['<', '>']).trim().to_lowercase()
}

/// The Message-IDs in an `In-Reply-To` or `References` value, normalised.
pub fn message_ids(value: &str) -> Vec<String> {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^<>\s]+>").expect("a valid pattern"));
    let mut found: Vec<&str> = ID.find_iter(value).map(|id| id.as_str()).collect();
    if found.is_empty() {
        found = value.split_whitespace().collect();
    }
    found.into_iter().filter(|id| id.contains('@')).map(normalise_message_id).collect()
}

/// Things that look like Case reference codes ("U-7KQ3"), in capitals, in their order.
pub fn reference_codes(text: &str) -> Vec<String> {
    static CODE: LazyLock<Regex> = LazyLock::new(|| pattern("U-[23456789ABCDEFGHJKLMNPQRSTUVWXYZ]{4,8}"));
    let text = cut(text, 500);
    let stands_alone = |found: &Match| {
        let (before, after) = (text.get(..found.start()), text.get(found.end()..));
        !before.is_some_and(|before| before.ends_with(|c: char| c.is_ascii_alphanumeric()))
            && !after.is_some_and(|after| after.starts_with(|c: char| c.is_ascii_alphanumeric()))
    };
    CODE.find_iter(&text).filter(stands_alone).map(|code| code.as_str().to_uppercase()).take(RETURNED_MAX).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeliveryReport {
    pub failed: bool,
    /// Message-IDs and subject lines of the messages that came back.
    pub original_ids: Vec<String>,
    pub original_subjects: Vec<String>,
}

/// What a delivery status notification (RFC 3464) says, or None if the message is not one.
pub fn delivery_report(message: &Message, sender_address: &str) -> Option<DeliveryReport> {
    let root = message.root()?;
    let report_type = root.content_type().and_then(|header| header.attribute("report-type"));
    let is_report = content_type(&root) == "multipart/report"
        && report_type.is_some_and(|kind| kind.eq_ignore_ascii_case("delivery-status"));
    let mut has_status = false;
    let mut actions: Vec<String> = Vec::new();
    let mut report = DeliveryReport { failed: false, original_ids: vec![], original_subjects: vec![] };
    for part in parts(Some(root), PARTS_MAX, |_| true) {
        match content_type(&part).as_str() {
            "message/delivery-status" => {
                has_status = true;
                let status = String::from_utf8_lossy(&part.decoded()).into_owned();
                let fields = lines(&status).filter_map(|line| line.split_once(':'));
                actions.extend(
                    fields
                        .filter(|(name, _)| name.eq_ignore_ascii_case("action"))
                        .map(|(_, action)| action.trim().to_ascii_lowercase())
                        .filter(|action| !action.is_empty()),
                );
            }
            "message/rfc822" | "message/rfc822-headers" | "text/rfc822-headers" => {
                let original = part.nested().map_or_else(|| part.decoded(), |inner| inner.raw().into());
                let headers = Headers::read(&original);
                let value = |name| headers.get(name).filter(|value| !plain(value).is_empty()).map(message::text);
                report.original_ids.extend(value("Message-ID").map(|id| normalise_message_id(&id)));
                report.original_subjects.extend(value("Subject"));
            }
            _ => {}
        }
    }
    let local = sender_address.split('@').next().unwrap_or_default();
    let from_system = ["mailer-daemon", "postmaster", "mail-daemon", "mailerdaemon"].contains(&local);
    if !is_report && !(from_system && has_status) {
        return None;
    }
    report.failed = actions.is_empty() || actions.iter().any(|action| action.starts_with("failed"));
    report.original_ids.truncate(RETURNED_MAX);
    report.original_subjects.truncate(RETURNED_MAX);
    Some(report)
}

pub fn is_auto_reply(message: &Message, subject_line: &str) -> bool {
    let headers = &message.headers;
    headers.keyword("Auto-Submitted") == "auto-replied"
        || headers.get("X-Autoreply").is_some()
        || headers.get("X-Autorespond").is_some()
        || headers.get("Precedence").is_some_and(|value| plain(value).trim().eq_ignore_ascii_case("auto_reply"))
        || OUT_OF_OFFICE.is_match(subject_line)
}

/// The headers of one message, as matching needs them.
#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    pub from_address: String,
    pub from_name: String,
    /// The registrable domain of the sender.
    pub sender_domain: Option<String>,
    pub authenticated: bool,
    pub bulk: bool,
    pub date: Option<Timestamp>,
    pub message_id: String,
    pub subject_line: String,
    pub thread_ids: Vec<String>,
    pub report: Option<DeliveryReport>,
    pub auto_reply: bool,
}

impl Parsed {
    /// The local day it arrived; a date in the future counts as today.
    pub fn received_on(&self) -> Date {
        let today = i18n::today();
        self.date.map_or(today, |date| date.to_zoned_datetime(TimeZone::system()).date().min(today))
    }

    /// The Case reference codes in the subject lines, its own and those that came back.
    pub fn codes(&self) -> Vec<String> {
        let returned = self.report.iter().flat_map(|report| &report.original_subjects);
        std::iter::once(&self.subject_line).chain(returned).flat_map(|subject| reference_codes(subject)).collect()
    }

    /// The same for two copies of one message.
    pub fn dedup_key(&self) -> String {
        let key = if self.message_id.is_empty() {
            let date = self.date.map(|date| date.to_string()).unwrap_or_default();
            format!("hdr:{}\n{date}\n{}", self.from_address, self.subject_line)
        } else {
            format!("id:{}", normalise_message_id(&self.message_id))
        };
        cut(&hex::encode(&Sha256::digest(key)), 32)
    }
}

pub fn parse(message: &Message) -> Parsed {
    let (name, address) = message.sender();
    let subject_line = cut(&message.headers.text("Subject"), 500);
    let references = message.headers.all("References").map(message::text).collect::<Vec<_>>().join(" ");
    let sender_domain = host_of(&address).and_then(domains::registrable_domain);
    let report = delivery_report(message, &address);
    Parsed {
        from_name: cut(&name, 200),
        authenticated: sender_domain.as_deref().is_some_and(|domain| scanner::is_authenticated(message, domain)),
        sender_domain,
        bulk: scanner::is_bulk(message),
        date: message.date(),
        message_id: cut(&message.headers.text("Message-ID"), 500),
        thread_ids: [message.headers.text("In-Reply-To"), references].iter().flat_map(|ids| message_ids(ids)).collect(),
        auto_reply: report.is_none() && is_auto_reply(message, &subject_line),
        report,
        subject_line,
        from_address: address,
    }
}
