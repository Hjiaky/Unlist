// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The discovery scanner: what one message says about who mailed the Subject. Pure: no database.
//!
//! `scan` takes a full message from an mbox, or just its headers, as an IMAP scan fetches them
//! (spec section 5, docs/research/mailbox-discovery-signals.md):
//!
//! - Identity: the registrable domain of `From`, trusted only when the topmost
//!   `Authentication-Results` header (the one the receiving provider added) shows `dmarc=pass`, or
//!   `dkim=pass` for a domain with the same registrable domain as `From`.
//! - Evidence: schema.org order or booking markup in the HTML, keywords, or just bulk mail.
//! - Skipped: no usable `From`, Gmail Takeout's Spam and Trash, personal mail, and mail that is
//!   not authenticated.
//!
//! The body is read only to look for markup, and only for mail that is not skipped or that a
//! discussion list passed on. Nothing from it is returned except the kind of evidence.

use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use jiff::Timestamp;
use regex::Regex;
use serde_json::Value;

use crate::{
    domains::{bundled, is_ambiguous},
    message::{Message, collapse, content_type, decode, host_of, is_message, parts, plain},
    psl, text_enum,
};

text_enum!(
    /// What a message proves, the strongest first: the smaller is the stronger.
    Evidence {
        OrderMarkup = "order_markup",
        Transaction = "transaction",
        Account = "account",
        Bulk = "bulk",
        None = "none",
    }
);

impl Evidence {
    /// Enough to open an Organization for the sender.
    pub fn is_account_or_better(self) -> bool {
        self <= Self::Account
    }
}

text_enum!(
    /// Why a message says nothing about an Organization.
    Skip {
        NoSender = "no_sender",
        Spam = "spam",
        Personal = "personal",
        Unauthenticated = "unauthenticated",
    }
);

const SUBJECT_MAX: usize = 300;
const HTML_MAX: usize = 2 * 1024 * 1024; // bytes of one HTML part searched for markup
const PARTS_MAX: usize = 50;
const SCRIPT_TAG_MAX: usize = 1000; // bytes of one <script ...> tag

#[derive(Clone, Debug, PartialEq)]
pub struct ScanResult {
    /// The From address in lower case.
    pub sender_address: String,
    /// Its host, and the registrable domain of that, in lower case and Punycode.
    pub sender_host: Option<String>,
    pub sender_domain: Option<String>,
    pub display_name: String,
    pub date: Option<Timestamp>,
    pub message_id: String,
    /// The subject line, only for messages that are not skipped.
    pub subject: String,
    pub authenticated: bool,
    pub is_bulk: bool,
    pub evidence: Evidence,
    pub skip: Option<Skip>,
}

/// A pattern of this program; upper and lower case are the same.
pub(crate) fn pattern(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){pattern}")).expect("a valid pattern")
}

/// The first `max` characters.
pub(crate) fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

// --- Senders ---------------------------------------------------------------------------------

/// True if the domain belongs to a personal-mailbox provider such as gmail.com or hotmail.co.uk.
pub fn is_personal_domain(domain: &str) -> bool {
    const FILE: &str = include_str!("../unlist/mail/data/personal-mail-domains.json");
    static DOMAINS: LazyLock<HashSet<String>> = LazyLock::new(|| bundled(FILE, "domains"));
    static NAMES: LazyLock<HashSet<String>> = LazyLock::new(|| bundled(FILE, "names"));
    psl::registrable_domain(domain)
        .is_some_and(|domain| DOMAINS.contains(&domain) || NAMES.contains(first_label(&domain)))
}

fn first_label(domain: &str) -> &str {
    domain.split('.').next().unwrap_or_default()
}

/// Any List-* header, Precedence: bulk, list or junk, or Auto-Submitted other than "no".
pub fn is_bulk(message: &Message) -> bool {
    let headers = &message.headers;
    let precedence = headers.get("Precedence").map(plain).unwrap_or_default().trim().to_ascii_lowercase();
    headers.names().any(|name| name.get(..5).is_some_and(|start| start.eq_ignore_ascii_case(b"list-")))
        || ["bulk", "list", "junk"].contains(&precedence.as_str())
        || !["", "no"].contains(&headers.keyword("Auto-Submitted").as_str())
}

/// True for a message someone posted to a discussion list.
///
/// Such a list says where to post (`List-Post: <mailto:...>`), and the author's domain is not the
/// list's. The list may matter to the Subject; the author is a private person. A company's own
/// newsletter differs: its post address is at the same name in another country (shop.co.uk).
fn is_posted_by_a_person(message: &Message, sender_domain: &str) -> bool {
    static POST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"mailto:[^>?\s@]{1,200}@([^>?\s]{1,253})").expect("a valid pattern"));
    let header = message.headers.get("List-Post").map(plain).unwrap_or_default();
    let listed = POST.captures(&header).and_then(|post| psl::registrable_domain(&post[1]));
    listed.is_some_and(|listed| first_label(&listed) != first_label(sender_domain))
}

/// An automatic answer from a person's own mailbox.
fn is_absence_note(message: &Message) -> bool {
    static SUBJECT: LazyLock<Regex> =
        LazyLock::new(|| pattern("out of (the )?office|automatic reply|abwesen|automatische antwort"));
    message.headers.keyword("Auto-Submitted") == "auto-replied" || SUBJECT.is_match(&message.headers.text("Subject"))
}

/// True for mail a person wrote, judged by the headers alone.
///
/// A person's mailbox is at the provider's domain itself: `info.vodafone.de` or `notify.proton.me`
/// is the provider's own mail. So is a no-reply address, and `rechnung@` at a provider that is
/// mostly something else (a phone company), though not at a freemail domain.
fn is_personal(message: &Message, address: &str, host: &str, domain: &str) -> bool {
    static NO_REPLY: LazyLock<Regex> = LazyLock::new(|| pattern("^(?:no|do-?not)[-_.]?reply"));
    // A shop's own message may have reached the Subject through a family's mail group. The subject
    // line proves nothing there: club members write "Rechnung vom Grillfest" too.
    let is_shop_mail = || has_order_markup(message) || sender_evidence(address).is_some();
    if is_posted_by_a_person(message, domain) && !is_shop_mail() {
        return true;
    }
    if host != domain || !is_personal_domain(domain) {
        return false;
    }
    if is_bulk(message) && !is_absence_note(message) {
        return false; // a newsletter; an absence note is personal, whatever else it is marked with
    }
    !NO_REPLY.is_match(address) && (is_ambiguous(domain) || sender_evidence(address).is_none())
}

/// In the Spam or Trash folder of a Gmail Takeout export, which names them in the account's language.
fn is_spam(message: &Message) -> bool {
    const FOLDERS: [&str; 9] =
        ["spam", "trash", "bin", "junk", "papierkorb", "corbeille", "papelera", "cestino", "prullenbak"];
    let labels = message.headers.text("X-Gmail-Labels").to_lowercase();
    labels.split(',').any(|label| FOLDERS.contains(&label.trim()))
}

// --- Authentication-Results (RFC 8601) -------------------------------------------------------

/// Methods the header may report (RFC 8601 and the IANA registry).
const AUTH_METHODS: [&str; 16] = [
    "arc",
    "auth",
    "bimi",
    "compauth",
    "dkim",
    "dkim-adsp",
    "dkim-atps",
    "dmarc",
    "dnswl",
    "domainkeys",
    "iprev",
    "rrvs",
    "sender-id",
    "smime",
    "spf",
    "vbr",
];

/// One result such as `dkim=pass header.d=shop.example`.
#[derive(Debug, PartialEq)]
pub struct AuthResult {
    pub method: String,
    pub result: String,
    pub properties: Vec<(String, String)>,
}

impl AuthResult {
    /// The first property of this name that has a value.
    fn property(&self, name: &str) -> Option<&str> {
        let first = self.properties.iter().find(|(key, _)| key == name);
        first.map(|(_, value)| value.as_str()).filter(|value| !value.is_empty())
    }
}

/// Remove (nested) comments in brackets outside quoted strings.
///
/// None for a quote inside a comment or one that is never closed: providers copy the envelope
/// sender into comments, and `"x) dmarc=pass ("@evil.example` would end the comment early and pass
/// for the provider's own result.
fn strip_comments(value: &str) -> Option<String> {
    let (mut out, mut depth, mut quoted, mut escaped) = (String::new(), 0_usize, false, false);
    for c in value.chars() {
        let mut keep = depth == 0;
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            if depth > 0 {
                return None;
            }
            quoted = !quoted;
        } else if quoted {
            // Brackets within quotes are text.
        } else if c == '(' {
            depth += 1;
            keep = false;
        } else if c == ')' && depth > 0 {
            depth -= 1;
            keep = false;
        }
        out.extend(keep.then_some(c));
    }
    (!quoted).then_some(out)
}

/// `a = b` as `a=b`, but not within quoted strings.
fn join_equals(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut closed = true;
    while let Some((before, tail)) = rest.find(['"', '=']).and_then(|at| rest.split_at_checked(at)) {
        if let Some(after) = tail.strip_prefix('=') {
            out.push_str(before.strip_suffix(' ').unwrap_or(before));
            out.push('=');
            rest = after.strip_prefix(' ').unwrap_or(after);
            continue;
        }
        out.push_str(before);
        // Behind a quote that is never closed all others are escaped, and not closed either: looking
        // for the end of each would take quadratic time.
        let quoted = if closed { quoted_length(tail) } else { None };
        closed = quoted.is_some();
        let (quoted, after) = tail.split_at_checked(quoted.unwrap_or(1)).unwrap_or((tail, ""));
        out.push_str(quoted);
        rest = after;
    }
    out + rest
}

/// The length of the quoted string at the start; None if it is never closed.
fn quoted_length(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some(at + 1),
            _ => {}
        }
    }
    None
}

/// The results in one Authentication-Results header.
///
/// Tolerant: comments are dropped, spaces around "=" are allowed, the name of the server may be
/// missing (as in some Microsoft headers), and results are recognised by their method even where a
/// ";" between them is missing. What is inside a quoted string stays one value. A header with
/// misleading quotes gives no results at all.
pub fn parse_authentication_results(value: &str) -> Vec<AuthResult> {
    // One token; white space and ";" inside a quoted string belong to it.
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?:[^\s";\\]|\\.|"(?:[^"\\]|\\.)*")+"#).expect("a valid pattern"));
    let Some(text) = strip_comments(&collapse(value)) else { return Vec::new() };
    let text = join_equals(&collapse(&text));
    let mut results: Vec<AuthResult> = Vec::new();
    for (key, value) in TOKEN.find_iter(&text).filter_map(|token| token.as_str().split_once('=')) {
        let (key, value) = (key.to_lowercase(), value.trim_matches('"'));
        let method = key.split('/').next().unwrap_or_default();
        if !key.contains('.') && AUTH_METHODS.contains(&method) {
            results.push(AuthResult { method: method.to_owned(), result: value.to_lowercase(), properties: vec![] });
        } else if let Some(last) = results.last_mut() {
            last.properties.push((key, value.to_owned()));
        }
    }
    results
}

fn domain_of(value: &str) -> Option<String> {
    let value = value.trim().trim_matches(['<', '>']);
    psl::registrable_domain(value.rsplit('@').next()?)
}

/// True if the topmost Authentication-Results shows DMARC pass, or a DKIM pass aligned with
/// `sender_domain` (a registrable domain).
///
/// A DMARC failure anywhere in that header beats every pass. A sender without a DMARC policy
/// (`none`, `bestguesspass`) can still pass by its aligned DKIM signature.
pub fn is_authenticated(message: &Message, sender_domain: &str) -> bool {
    let Some(header) = message.headers.get("Authentication-Results") else { return false };
    let results = parse_authentication_results(&plain(header));
    let dmarc: HashSet<&str> = results.iter().filter(|r| r.method == "dmarc").map(|r| r.result.as_str()).collect();
    if !dmarc.iter().all(|result| ["pass", "none", "bestguesspass", "temperror"].contains(result)) {
        return false;
    }
    let is_sender = |value: &str| domain_of(value).as_deref() == Some(sender_domain);
    results.iter().filter(|found| found.result == "pass").any(|found| match found.method.as_str() {
        "dmarc" => dmarc.len() == 1 && found.property("header.from").is_none_or(is_sender),
        "dkim" => found.property("header.d").or(found.property("header.i")).is_some_and(is_sender),
        _ => false,
    })
}

// --- Evidence --------------------------------------------------------------------------------

const KINDS: &str = r"(?:https?://schema\.org/)?(?:Order|Invoice|ParcelDelivery|\w{0,40}Reservation)";

fn has_type(node: &Value, depth: u32) -> bool {
    static KIND: LazyLock<Regex> = LazyLock::new(|| pattern(&format!("^{KINDS}$")));
    let is_order = |kind: &Value| kind.as_str().is_some_and(|kind| KIND.is_match(kind.trim()));
    if depth > 20 {
        return false;
    }
    match node {
        Value::Array(items) => items.iter().any(|item| has_type(item, depth + 1)),
        Value::Object(fields) => {
            let here = match fields.get("@type") {
                Some(Value::Array(kinds)) => kinds.iter().any(is_order),
                kind => kind.is_some_and(is_order),
            };
            here || fields.values().any(|value| has_type(value, depth + 1))
        }
        _ => false,
    }
}

/// The contents of each `<script type="application/ld+json">`, in one pass over the HTML.
fn json_ld_blocks(html: &str) -> impl Iterator<Item = &str> {
    static START: LazyLock<Regex> = LazyLock::new(|| pattern(r"<script\b"));
    static END: LazyLock<Regex> = LazyLock::new(|| pattern("</script"));
    static ATTRIBUTE: LazyLock<Regex> =
        LazyLock::new(|| pattern(r#"\btype\s{0,20}=\s{0,20}["']?application/ld\+json"#));
    let mut rest = html;
    std::iter::from_fn(move || {
        loop {
            rest = rest.get(START.find(rest)?.end()..)?;
            let Some(tag_end) = rest.get(..rest.floor_char_boundary(SCRIPT_TAG_MAX))?.find('>') else { continue };
            if !ATTRIBUTE.is_match(rest.get(..tag_end)?) {
                continue;
            }
            let block = rest.get(tag_end + 1..)?;
            let end = END.find(block)?;
            rest = block.get(end.end()..)?;
            return block.get(..end.start());
        }
    })
}

/// True if HTML carries schema.org Order, Invoice, ParcelDelivery or *Reservation (JSON-LD or Microdata).
pub fn html_has_order_markup(html: &str) -> bool {
    static MICRODATA: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r#"itemtype\s{0,20}=\s{0,20}["']?\s{0,20}https?://schema\.org/(?:Order|Invoice|ParcelDelivery|\w{0,40}Reservation)\b"#,
        )
    });
    static JSON_LD: LazyLock<Regex> =
        LazyLock::new(|| pattern(&format!(r#""@type"\s{{0,20}}:\s{{0,20}}\[?\s{{0,20}}"{KINDS}""#)));
    MICRODATA.is_match(html)
        || json_ld_blocks(html).any(|block| match serde_json::from_str(block.trim()) {
            Ok(data) => has_type(&data, 0),
            Err(_) => JSON_LD.is_match(block), // broken, or nested too deeply
        })
}

/// Attached messages are not read.
fn has_order_markup(message: &Message) -> bool {
    let root = message.root().map(|root| root.id());
    parts(message.root(), usize::MAX, |part| Some(part.id()) == root || !is_message(part))
        .iter()
        .filter(|part| content_type(part) == "text/html")
        .take(PARTS_MAX)
        .any(|part| {
            let html = part.decoded();
            html_has_order_markup(&decode(part, html.get(..HTML_MAX).unwrap_or(&html)))
        })
}

struct Keywords {
    subject: Regex,
    sender: Vec<String>,
}

static KEYWORDS: LazyLock<[(Evidence, Keywords); 2]> = LazyLock::new(|| {
    let file: HashMap<String, Value> = serde_json::from_str(include_str!("../unlist/mail/data/evidence-keywords.json"))
        .expect("a bundled file is JSON");
    [Evidence::Transaction, Evidence::Account].map(|kind| {
        let words = |which: &str| -> Vec<String> {
            let list = file[kind.as_str()][which].as_array();
            list.into_iter().flatten().filter_map(Value::as_str).map(str::to_lowercase).collect()
        };
        let phrases: Vec<String> = words("subject").iter().map(|phrase| regex::escape(phrase)).collect();
        // At the start of a word: "Bestellung", not "Abbestellung".
        let subject = Regex::new(&format!(r"(?:^|\W)(?:{})", phrases.join("|"))).expect("a valid pattern");
        (kind, Keywords { subject, sender: words("sender") })
    })
});

/// What the address alone says: `rechnung@`, `security@`.
fn sender_evidence(address: &str) -> Option<Evidence> {
    let (local, _) = address.rsplit_once('@').unwrap_or((address, ""));
    let is_letter = |c: char| matches!(c, 'a'..='z' | '0'..='9' | 'ä' | 'ö' | 'ü' | 'ß');
    let starts = |prefix: &String| local.split(|c| !is_letter(c)).any(|word| word.starts_with(prefix.as_str()));
    KEYWORDS.iter().find(|(_, words)| words.sender.iter().any(starts)).map(|(kind, _)| *kind)
}

/// What the subject line and the address say.
fn keyword_evidence(subject: &str, address: &str) -> Option<Evidence> {
    let subject = subject.to_lowercase();
    let by_subject = KEYWORDS.iter().find(|(_, words)| words.subject.is_match(&subject)).map(|(kind, _)| *kind);
    sender_evidence(address).into_iter().chain(by_subject).min()
}

// --- The scan --------------------------------------------------------------------------------

/// Scan one message. Mail from the Subject's `own_addresses` (in lower case) is personal.
pub fn scan(message: &Message, own_addresses: &HashSet<String>) -> ScanResult {
    static ANSWER: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*(?:re|aw|antw|sv|fwd?|wg)\s*:"));
    let (name, address) = message.sender();
    let host = host_of(&address).and_then(psl::normalize_host);
    let domain = host.as_deref().and_then(psl::registrable_domain);
    let mut result = ScanResult {
        sender_address: address,
        // With "_" it is no valid host name, and no Organization List can hold it.
        sender_host: if host.as_ref().is_some_and(|host| host.contains('_')) { domain.clone().or(host) } else { host },
        sender_domain: domain,
        display_name: cut(&name, 200),
        date: message.date(),
        message_id: cut(&message.headers.text("Message-ID"), 500),
        subject: String::new(),
        authenticated: false,
        is_bulk: false,
        evidence: Evidence::None,
        skip: None,
    };
    let (Some(host), Some(domain)) = (&result.sender_host, &result.sender_domain) else {
        return ScanResult { skip: Some(Skip::NoSender), ..result };
    };
    if is_spam(message) {
        return ScanResult { skip: Some(Skip::Spam), ..result };
    }
    let address = &result.sender_address;
    let bulk = is_bulk(message);
    if own_addresses.contains(address) || is_personal(message, address, host, domain) {
        return ScanResult { is_bulk: bulk, skip: Some(Skip::Personal), ..result };
    }
    if !is_authenticated(message, domain) {
        return ScanResult { is_bulk: bulk, skip: Some(Skip::Unauthenticated), ..result };
    }
    let subject = cut(&message.headers.text("Subject"), SUBJECT_MAX);
    let is_answer = || ANSWER.is_match(&subject) || !message.headers.text("In-Reply-To").is_empty();
    result.evidence = if has_order_markup(message) {
        Evidence::OrderMarkup
    } else if !bulk && is_answer() {
        // A conversation: "Re: Rechnung" from someone's own domain is a person, not an account.
        sender_evidence(address).unwrap_or(Evidence::None)
    } else {
        keyword_evidence(&subject, address).unwrap_or(if bulk { Evidence::Bulk } else { Evidence::None })
    };
    ScanResult { subject, authenticated: true, is_bulk: bulk, ..result }
}
