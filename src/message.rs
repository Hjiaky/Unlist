// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Reading one message, which a stranger wrote.
//!
//! Whom a message is from, and whether that is proven, depends on the headers as they arrived: how
//! many there are of a name, and which is on top. So they are split and read here. The parts of the
//! body, their encodings and charsets are left to `mail-parser`, which limits how deep parts nest
//! and how many there are.

use std::{borrow::Cow, sync::LazyLock};

use jiff::{Timestamp, ToSpan, civil};
use mail_parser::{Charset, Encoding, MessageParser, MessagePart};
use regex::Regex;

const HEADER_MAX: usize = 20_000; // bytes of one header value that are read
const HEADERS_MAX: usize = 1024 * 1024; // bytes of all headers of a message that are read
const SENDERS_MAX: usize = 50; // From headers that are read
const GROUPS_MAX: u32 = 20; // address groups within one another

pub struct Message<'x> {
    pub headers: Headers<'x>,
    /// The parts; None for an empty message.
    parts: Option<mail_parser::Message<'x>>,
    /// The envelope line of an mbox file, without its "From ": a sender and when the message arrived.
    pub envelope: &'x [u8],
}

impl<'x> Message<'x> {
    pub fn read(raw: &'x [u8]) -> Self {
        let (headers, end) = Headers::split(raw);
        let (head, body) = raw.split_at_checked(end).unwrap_or((raw, b""));
        let line_ends = head.is_empty() || head.ends_with(b"\n");
        let parts = if body.is_empty() || line_ends && (body.starts_with(b"\n") || body.starts_with(b"\r\n")) {
            MessageParser::new().parse(raw)
        } else {
            // The body starts without an empty line: `mail-parser` would look for more headers in it.
            let empty_line: &[u8] = if line_ends { b"\n" } else { b"\n\n" };
            MessageParser::new().parse_owned([head, empty_line, body].concat())
        };
        Self { headers, parts, envelope: b"" }
    }

    pub fn root(&self) -> Option<MessagePart<'_>> {
        self.parts.as_ref().map(|parts| parts.root_part())
    }

    /// The display name and the address (in lower case) of the first From address; empty if it has
    /// none that is well-formed.
    pub fn sender(&self) -> (String, String) {
        let values: Vec<String> = self.headers.all("From").take(SENDERS_MAX).map(raw_text).collect();
        addresses(&values)
            .into_iter()
            .find(|(_, address)| address.contains('@'))
            // Only ASCII is trimmed: another byte at the end makes it another host, or none.
            .map(|(name, address)| {
                (readable(&name), address.trim_matches(|c: char| c.is_ascii() && is_space(c)).to_lowercase())
            })
            .unwrap_or_default()
    }

    /// When the message was sent: `Date`, or when that is missing or absurd, when it arrived (the
    /// topmost `Received`, the envelope line of an mbox). None if none of them is plausible.
    pub fn date(&self) -> Option<Timestamp> {
        let sent = self.headers.get("Date").map(plain);
        let received = self.headers.get("Received").map(plain);
        let received = received.as_deref().and_then(|value| value.rsplit(';').next());
        let envelope = plain(self.envelope);
        let arrived = envelope.split_once(' ').map(|(_, date)| date);
        [sent.as_deref(), received, arrived].into_iter().flatten().find_map(parse_date)
    }
}

// --- Headers ---------------------------------------------------------------------------------

/// The headers of a message in their order: names and values, still folded and encoded.
pub struct Headers<'x>(Vec<(&'x [u8], &'x [u8])>);

impl<'x> Headers<'x> {
    pub fn read(raw: &'x [u8]) -> Self {
        Self::split(raw).0
    }

    /// The headers at the start of `raw`, and where they end: at an empty line, or at one that is no
    /// header.
    fn split(raw: &'x [u8]) -> (Self, usize) {
        let raw = raw.get(..HEADERS_MAX).unwrap_or(raw);
        let mut found: Vec<(&[u8], usize, usize)> = Vec::new(); // a name, and where its value starts and ends
        let mut open = false; // whether a folded line belongs to the last header
        let mut start = 0;
        while let Some(rest) = raw.get(start..).filter(|rest| !rest.is_empty()) {
            let line = first_line(rest);
            let end = start + line.len();
            let name = line.iter().position(|byte| !matches!(byte, b'!'..=b'9' | b';'..=b'~')).unwrap_or(line.len());
            if matches!(line.first(), Some(b' ' | b'\t')) {
                if let Some(header) = found.last_mut().filter(|_| open) {
                    header.2 = end;
                }
            } else if line.get(name) == Some(&b':') {
                open = name > 0;
                found.extend(line.get(..name).filter(|_| open).map(|name| (name, start + name.len() + 1, end)));
            } else if line.starts_with(b"From ") {
                open = false; // the envelope line of an mbox
            } else {
                break;
            }
            start = end;
        }
        (Self(found.into_iter().filter_map(|(name, start, end)| Some((name, raw.get(start..end)?))).collect()), start)
    }

    pub fn names(&self) -> impl Iterator<Item = &'x [u8]> {
        self.0.iter().map(|(name, _)| *name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'x [u8]> + 'a {
        self.0.iter().filter(|(other, _)| other.eq_ignore_ascii_case(name.as_bytes())).map(|(_, value)| *value)
    }

    /// The first, which is the topmost, header of this name.
    pub fn get(&self, name: &str) -> Option<&'x [u8]> {
        self.all(name).next()
    }

    /// The topmost header of this name as people read it; empty if there is none.
    pub fn text(&self, name: &str) -> String {
        self.get(name).map(text).unwrap_or_default()
    }

    /// The first word, in lower case, of a header such as `Auto-Submitted: auto-replied; owner=…`.
    pub fn keyword(&self, name: &str) -> String {
        let value = self.get(name).map(plain).unwrap_or_default();
        value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase()
    }
}

/// The first line with its end: a line feed, a carriage return, or both.
fn first_line(bytes: &[u8]) -> &[u8] {
    let end = bytes
        .iter()
        .position(|byte| matches!(byte, b'\n' | b'\r'))
        .map_or(bytes.len(), |at| if bytes.get(at..at + 2) == Some(b"\r\n") { at + 2 } else { at + 1 });
    bytes.get(..end).unwrap_or(bytes)
}

/// The part of a value that is read. A space at its end stays: it can belong to an open quote.
fn trimmed(value: &[u8]) -> &[u8] {
    let mut value = value.trim_ascii_start();
    while let Some(start) = value.strip_suffix(b"\n").or_else(|| value.strip_suffix(b"\r")) {
        value = start;
    }
    let mut end = HEADER_MAX;
    while matches!(value.get(end), Some(0x80..0xC0)) {
        end -= 1; // not within a letter
    }
    value.get(..end).unwrap_or(value)
}

/// A header value for machines. What is not ASCII means nothing there and is replaced.
pub fn plain(value: &[u8]) -> String {
    trimmed(value).iter().map(|byte| if byte.is_ascii() { char::from(*byte) } else { '\u{FFFD}' }).collect()
}

/// A header value for people: encoded words decoded, white space collapsed.
pub fn text(value: &[u8]) -> String {
    readable(&raw_text(value))
}

/// Many shops send letters without saying in which charset: UTF-8, else Latin-1.
fn raw_text(value: &[u8]) -> String {
    let value = trimmed(value);
    str::from_utf8(value).map_or_else(|_| value.iter().copied().map(char::from).collect(), str::to_owned)
}

/// Decode what is encoded (RFC 2047); if a part of it is broken, all stays as it came.
fn readable(raw: &str) -> String {
    collapse(&decode_words(raw).map_or(Cow::Borrowed(raw), Cow::Owned))
}

/// White space, with the four separators that Unicode counts as controls.
pub(crate) fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// The words of a text with one space between them.
pub fn collapse(text: &str) -> String {
    text.split(is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The lines of a text, whatever ends them.
pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    const ENDS: [char; 10] = ['\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}'];
    let mut rest = text;
    std::iter::from_fn(move || {
        let end = rest.find(ENDS).unwrap_or(rest.len());
        let (line, tail) = rest.split_at_checked(end).filter(|_| !rest.is_empty())?;
        rest = tail
            .strip_prefix("\r\n")
            .unwrap_or_else(|| tail.get(tail.chars().next().map_or(0, char::len_utf8)..).unwrap_or_default());
        Some(line)
    })
}

/// None if nothing is encoded, or something is that cannot be read.
fn decode_words(text: &str) -> Option<String> {
    static WORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"=\?([^?]*)\?([qQbB])\?(.*?)\?=").expect("a valid pattern"));
    if !WORD.is_match(text) {
        return None;
    }
    // Pieces with their charset, None for what is not encoded. Neighbours in the same charset are
    // joined before they are decoded: some mailers cut in the middle of a letter.
    let mut pieces: Vec<(Option<String>, Vec<u8>)> = Vec::new();
    let mut add = |charset: Option<String>, bytes: &[u8]| match pieces.last_mut() {
        Some((last, joined)) if *last == charset => {
            if charset.is_none() {
                joined.push(b' '); // two lines
            }
            joined.extend_from_slice(bytes);
        }
        _ => pieces.push((charset, bytes.to_vec())),
    };
    let mut after_word = false;
    for line in lines(text) {
        let mut rest = line.trim_start_matches(is_space);
        while let Some(word) = WORD.captures(rest) {
            let (_, [charset, encoding, encoded]) = word.extract();
            let (before, tail) = rest.split_once(word.get(0)?.as_str())?;
            // White space between two encoded words does not count.
            if !before.is_empty() && !(after_word && before.chars().all(is_space)) {
                add(None, before.as_bytes());
            }
            let decoded = if encoding.eq_ignore_ascii_case("q") {
                decode_q(encoded)
            } else {
                Encoding::Base64.decode(encoded.as_bytes())
            };
            add(Some(charset.to_ascii_lowercase()), &decoded);
            (rest, after_word) = (tail, true);
        }
        if !rest.is_empty() {
            add(None, rest.as_bytes());
            after_word = false;
        }
    }
    let mut out = String::new();
    let mut last_was_word = None;
    for (charset, bytes) in pieces {
        let piece = match &charset {
            Some(label) => match charset_of(label)?.decode_checked(&bytes) {
                (_, true) => return None,
                (piece, false) => piece.into_owned(),
            },
            None => String::from_utf8(bytes).ok()?,
        };
        // Where a word meets plain text there is a space, unless there is one or a bracket.
        let apart = |c: Option<char>| c.is_some_and(|c| is_space(c) || "()\\".contains(c));
        let plain_side = if charset.is_some() { out.chars().last() } else { piece.chars().next() };
        if text.is_ascii() && last_was_word.is_some_and(|last| last != charset.is_some()) && !apart(plain_side) {
            out.push(' ');
        }
        last_was_word = Some(charset.is_some());
        out.push_str(&piece);
    }
    Some(out)
}

/// "us-ascii" is what programs write that do not think about charsets; the letters in it are UTF-8
/// more often than not.
pub(crate) fn charset_of(label: &str) -> Option<Charset> {
    let unset = ["", "us-ascii", "ascii"].iter().any(|ascii| label.eq_ignore_ascii_case(ascii));
    if unset { Some(Charset::Utf8) } else { Charset::from_label(label.as_bytes()) }
}

fn decode_q(encoded: &str) -> Cow<'_, [u8]> {
    let mut out = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.as_bytes();
    while let Some((&byte, rest)) = bytes.split_first() {
        let pair = rest.first_chunk::<2>().and_then(|pair| crate::hex::decode(str::from_utf8(pair).ok()?));
        bytes = match (byte, pair) {
            (b'=', Some(decoded)) => {
                out.extend(decoded);
                rest.get(2..).unwrap_or_default()
            }
            _ => {
                out.push(if byte == b'_' { b' ' } else { byte });
                rest
            }
        };
    }
    Cow::Owned(out)
}

// --- Addresses -------------------------------------------------------------------------------

/// The host of an address. None if it has letters that are not ASCII: nobody can say in which
/// charset they are, and the host decides whom a message is from.
pub fn host_of(address: &str) -> Option<&str> {
    address.rsplit_once('@').map(|(_, host)| host).filter(|host| host.is_ascii())
}

/// The names and addresses of address headers (RFC 5322, with the old forms still in use).
///
/// Strict, because the result says who sent a message: if there are more or fewer addresses than
/// the commas say, such as in `alice@example.com <bob@example.net>`, there are none.
fn addresses(values: &[String]) -> Vec<(String, String)> {
    let mut expected = 0;
    let mut fields = Vec::new();
    for value in values {
        let bare = without_quoted(value);
        let balanced = is_balanced(&bare);
        expected += if balanced { 1 + bare.matches(',').count() } else { 2 };
        fields.push(if balanced { value } else { "('', '')" });
    }
    let mut parser = AddressParser {
        text: fields.join(", ").chars().collect(),
        at: 0,
        comments: Vec::new(),
        depth: 0,
        hostile: false,
    };
    let mut found = Vec::new();
    while parser.at < parser.text.len() {
        let some = parser.address();
        if some.is_empty() {
            found.push(Default::default());
        }
        found.extend(some);
    }
    if parser.hostile || found.len() != expected {
        return Vec::new();
    }
    found.retain(|(_, address)| !address.contains('[')); // a number for a domain
    found
}

/// A header value without what is in quotation marks.
fn without_quoted(value: &str) -> String {
    let (mut out, mut start, mut open, mut escaped) = (String::new(), 0, None, false);
    for (at, c) in value.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => match open.take() {
                None => open = Some(at),
                Some(from) => {
                    out.push_str(value.get(start..from).unwrap_or_default());
                    start = at + 1;
                }
            },
            _ => {}
        }
    }
    out + value.get(start..).unwrap_or_default()
}

fn is_balanced(value: &str) -> bool {
    let (mut depth, mut escaped) = (0_i32, false);
    for c in value.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return false;
        }
    }
    depth == 0
}

struct AddressParser {
    text: Vec<char>,
    at: usize,
    comments: Vec<String>,
    /// How many groups are open.
    depth: u32,
    hostile: bool,
}

const ATOM_ENDS: &str = "()<>@,:;.\"[] \t\r\n";
const PHRASE_ENDS: &str = "()<>@,:;\"[] \t\r\n"; // names may have dots

impl AddressParser {
    fn peek(&self) -> Option<char> {
        self.text.get(self.at).copied()
    }

    /// Skip white space and comments; returns the spaces.
    fn skip(&mut self) -> String {
        let mut spaces = String::new();
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' => spaces.push(c),
                '\r' | '\n' => {}
                '(' => {
                    self.comment();
                    continue;
                }
                _ => break,
            }
            self.at += 1;
        }
        spaces
    }

    /// What is between the delimiter here and the next `end`, or the end of the line.
    fn delimited(&mut self, end: char) -> String {
        let (mut out, mut depth, mut escaped) = (String::new(), 1, false);
        self.at += 1;
        while let Some(c) = self.peek() {
            self.at += 1;
            if escaped {
                escaped = false;
                out.push(c);
            } else if c == end || c == '\r' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            } else if c == '(' && end == ')' {
                depth += 1;
            } else if c == '\\' {
                escaped = true;
            } else {
                out.push(c);
            }
        }
        out
    }

    fn comment(&mut self) {
        let comment = self.delimited(')');
        self.comments.push(comment);
    }

    fn atom(&mut self, ends: &str) -> String {
        let atom: String = self.text.iter().skip(self.at).take_while(|c| !ends.contains(**c)).collect();
        self.at += atom.chars().count();
        atom
    }

    fn phrases(&mut self) -> Vec<String> {
        let mut found = Vec::new();
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\r' | '\n' => self.at += 1,
                '"' => found.push(self.delimited('"')),
                '(' => self.comment(),
                _ if PHRASE_ENDS.contains(c) => break,
                _ => found.push(self.atom(PHRASE_ENDS)),
            }
        }
        found
    }

    fn address(&mut self) -> Vec<(String, String)> {
        self.comments.clear();
        self.skip();
        let start = self.at;
        let before = self.comments.len();
        let phrases = self.phrases();
        self.skip();
        let mut found = Vec::new();
        match self.peek() {
            Some('.' | '@') => {
                self.at = start;
                self.comments.truncate(before);
                let address = self.address_spec();
                found.push((self.comments.join(" "), address));
            }
            Some(':') => {
                self.at += 1;
                self.depth += 1;
                if self.depth > GROUPS_MAX {
                    self.hostile = true;
                    self.at = self.text.len();
                }
                while self.at < self.text.len() {
                    self.skip();
                    if self.peek() == Some(';') {
                        self.at += 1;
                        break;
                    }
                    found.extend(self.address());
                }
                self.depth = self.depth.saturating_sub(1);
            }
            Some('<') => {
                let address = self.route_address();
                let mut name = phrases.join(" ");
                if !self.comments.is_empty() {
                    name = format!("{name} ({})", self.comments.join(" "));
                }
                found.push((name, address));
            }
            other => match phrases.into_iter().next() {
                Some(phrase) => found.push((self.comments.join(" "), phrase)),
                None => self.at += usize::from(other.is_some()),
            },
        }
        self.skip();
        if self.peek() == Some(',') {
            self.at += 1;
        }
        found
    }

    /// The address in angle brackets, without an old route in front (`<@relay.example:ann@example.org>`).
    fn route_address(&mut self) -> String {
        self.at += 1;
        self.skip();
        while let Some(c) = self.peek() {
            match c {
                '>' => {
                    self.at += 1;
                    break;
                }
                '@' => {
                    self.at += 1;
                    self.skip();
                    if self.at < self.text.len() {
                        self.domain();
                    }
                }
                ':' => self.at += 1,
                _ => {
                    let address = self.address_spec();
                    self.at += 1;
                    return address;
                }
            }
            self.skip();
        }
        String::new()
    }

    fn address_spec(&mut self) -> String {
        let mut local: Vec<String> = Vec::new();
        let drop_space = |local: &mut Vec<String>| {
            local.pop_if(|last| last.chars().all(is_space));
        };
        self.skip();
        while let Some(c) = self.peek() {
            match c {
                '.' => {
                    drop_space(&mut local);
                    local.push(".".to_owned());
                    self.at += 1;
                    self.skip();
                    continue;
                }
                '"' => {
                    let quoted = self.delimited('"').replace('\\', "\\\\").replace('"', "\\\"");
                    local.push(format!("\"{quoted}\""));
                }
                _ if ATOM_ENDS.contains(c) => {
                    drop_space(&mut local);
                    break;
                }
                _ => local.push(self.atom(ATOM_ENDS)),
            }
            let spaces = self.skip();
            if !spaces.is_empty() {
                local.push(spaces);
            }
        }
        if self.peek() != Some('@') {
            return local.concat();
        }
        self.at += 1;
        self.skip();
        let domain = self.domain();
        if domain.is_empty() { domain } else { format!("{}@{domain}", local.concat()) }
    }

    fn domain(&mut self) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' => self.at += 1,
                '(' => self.comment(),
                '[' => {
                    let literal = self.delimited(']');
                    out.push_str(&format!("[{literal}]"));
                }
                '.' => {
                    out.push(c);
                    self.at += 1;
                }
                '@' => return String::new(), // a@evil.example@shop.example
                _ if ATOM_ENDS.contains(c) => break,
                _ => out.push_str(&self.atom(ATOM_ENDS)),
            }
        }
        out
    }
}

// --- Dates -----------------------------------------------------------------------------------

/// A date header; None if it is unreadable, before 1990 (a broken clock) or in the future.
fn parse_date(value: &str) -> Option<Timestamp> {
    let value: String = value.chars().take(200).collect();
    let mut words: Vec<&str> = value.split(is_space).filter(|word| !word.is_empty()).collect();
    let first = *words.first()?;
    const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    if first.ends_with(',') || DAYS.iter().any(|day| first.eq_ignore_ascii_case(day)) {
        words.remove(0);
    } else if let Some((_, rest)) = first.rsplit_once(',') {
        *words.first_mut()? = rest; // "Mon,03 Mar"
    }
    if words.len() == 3 {
        let parts: Vec<&str> = words.first()?.split('-').collect(); // 03-Mar-2025, as in RFC 850
        if parts.len() == 3 {
            words.splice(..1, parts);
        }
    }
    if words.len() == 4 {
        // "10:15:00+0100", or no time zone at all
        let time = words.pop()?;
        let zone = time.find('+').or_else(|| time.find('-')).filter(|at| *at > 0).unwrap_or(time.len());
        let (time, zone) = time.split_at_checked(zone)?;
        words.extend([time, zone]);
    }
    let [mut day, mut month, mut year, mut time, mut zone, ..] = words[..] else { return None };
    if month_number(month).is_none() {
        (day, month) = (month, day);
    }
    let month = month_number(month)?;
    if year.find(':').is_some_and(|at| at > 0) {
        (year, time) = (time, year);
    }
    year = year.strip_suffix(',').unwrap_or(year);
    if !year.starts_with(|c: char| c.is_ascii_digit()) {
        (year, zone) = (zone, year);
    }
    let day: i8 = day.strip_suffix(',').unwrap_or(day).parse().ok()?;
    let year: i16 = match year.parse().ok()? {
        short @ ..=68 => short + 2000,
        short @ 69..=99 => short + 1900,
        long => long,
    };
    let time = time.strip_suffix(',').unwrap_or(time);
    let time: Vec<i8> =
        time.split(if time.contains(':') { ':' } else { '.' }).map(str::parse).collect::<Result<_, _>>().ok()?;
    let (hour, minute, second) = match time[..] {
        [hour, minute] => (hour, minute, 0),
        [hour, minute, second] => (hour, minute, second),
        _ => return None,
    };
    let local = civil::DateTime::new(year, month, day, hour, minute, second, 0).ok()?;
    let minutes = zone_minutes(zone).filter(|minutes| minutes.abs() < 24 * 60)?;
    let date = local.in_tz("UTC").ok()?.timestamp().checked_sub(minutes.minutes()).ok()?;
    let earliest = civil::date(1990, 1, 1).in_tz("UTC").ok()?.timestamp();
    let latest = Timestamp::now().checked_add(24.hours()).ok()?; // clocks differ a little
    (earliest..=latest).contains(&date).then_some(date)
}

fn month_number(name: &str) -> Option<i8> {
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let name = name.to_ascii_lowercase();
    (1..).zip(MONTHS).find(|(_, month)| name == *month || month.get(..3) == Some(&name)).map(|(number, _)| number)
}

/// Minutes east of UTC; 0 for a zone nobody knows.
fn zone_minutes(zone: &str) -> Option<i64> {
    let number = match zone.to_ascii_uppercase().as_str() {
        "AST" | "EDT" => -400,
        "ADT" => -300,
        "EST" | "CDT" => -500,
        "CST" | "MDT" => -600,
        "MST" | "PDT" => -700,
        "PST" => -800,
        other => match other.parse::<i64>() {
            Ok(number) => number,
            Err(error)
                if matches!(
                    error.kind(),
                    std::num::IntErrorKind::PosOverflow | std::num::IntErrorKind::NegOverflow
                ) =>
            {
                return None;
            }
            Err(_) => 0,
        },
    };
    Some(number / 100 * 60 + number % 100)
}

// --- Parts -----------------------------------------------------------------------------------

/// `text/plain` and the like, in lower case; what a part is without a header that says so.
pub fn content_type(part: &MessagePart) -> String {
    let Some(header) = part.content_type() else {
        let in_digest = part.parent().is_some_and(|parent| parent.is_content_type("multipart", "digest"));
        return if in_digest { "message/rfc822" } else { "text/plain" }.to_owned();
    };
    match header.subtype() {
        Some(subtype) if !subtype.contains('/') => format!("{}/{subtype}", header.ctype()).to_ascii_lowercase(),
        _ => "text/plain".to_owned(), // broken (RFC 2045, section 5.2)
    }
}

/// The parts of a multipart, or the message in a `message/rfc822` part.
fn children<'m>(part: &MessagePart<'m>) -> Vec<MessagePart<'m>> {
    match part.nested() {
        Some(message) => vec![message.root_part()],
        None => part.children().collect(),
    }
}

/// A part and the parts in it, in their order, at most `max`. `open` says whether to look into one.
pub fn parts<'m>(
    root: Option<MessagePart<'m>>,
    max: usize,
    open: impl Fn(&MessagePart) -> bool,
) -> Vec<MessagePart<'m>> {
    let mut found = Vec::new();
    let mut waiting = Vec::from_iter(root);
    while let Some(part) = waiting.pop().filter(|_| found.len() < max) {
        if open(&part) {
            waiting.extend(children(&part).into_iter().rev());
        }
        found.push(part);
    }
    found
}

/// Whether this is an attached message, or a part of a delivery report.
pub fn is_message(part: &MessagePart) -> bool {
    content_type(part).starts_with("message/")
}

/// A part as text, in its charset or UTF-8.
pub fn decode(part: &MessagePart, bytes: &[u8]) -> String {
    let header = part.content_type();
    let label = header.as_ref().and_then(|header| header.attribute("charset"));
    label.and_then(charset_of).unwrap_or_default().decode(bytes).into_owned()
}
