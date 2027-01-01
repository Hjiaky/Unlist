// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! A draft as an email: the message that is sent, the `.eml` file and the `mailto:` link.
//!
//! The message is plain ASCII whatever the draft says (only an address may hold other letters),
//! so every mail server passes it on unchanged.

use jiff::Timestamp;

use crate::{hex, model::Draft, secrets};

const LINE: usize = 76; // what a line should not exceed; 998 is what it must not

/// A fresh Message-ID on the sender's own domain, so that replies can be matched (spec section 7).
/// Random, and nothing about the computer, the program or the time.
pub fn new_message_id(sender: &str) -> String {
    let domain = sender.rsplit('@').next().unwrap_or_default();
    let usual = |char: char| char.is_ascii_alphanumeric() || ".-".contains(char);
    let domain = if !domain.is_empty() && domain.chars().all(usual) { domain } else { "localhost" };
    format!("<{}@{domain}>", hex::encode(&secrets::random::<16>()))
}

/// The draft as an RFC 5322 message, from the Subject (`name`) to the recipient.
///
/// The same draft always gives the same bytes, so the file is exactly what was sent. `to_send`
/// asks mail apps that know it (Outlook) to open the file for sending.
pub fn email(draft: &Draft, name: &str, to_send: bool) -> Vec<u8> {
    let mut out = String::with_capacity(draft.body.len() + 1024);
    out += &format!("From: {}\r\n", from(name, &clean(&draft.sender)));
    out += &format!("To: {}\r\n", clean(&draft.recipient));
    out += &format!("Subject: {}\r\n", text(&clean(&draft.subject_line)));
    let moment = draft.approved_at.unwrap_or_else(Timestamp::now);
    out += &format!("Date: {}\r\n", moment.strftime("%a, %d %b %Y %H:%M:%S +0000"));
    if !draft.message_id.is_empty() {
        out += &format!("Message-ID: {}\r\n", clean(&draft.message_id));
    }
    if to_send {
        out += "X-Unsent: 1\r\n";
    }
    let body = draft.body.replace("\r\n", "\n").replace('\r', "\n");
    let lines = || body.strip_suffix('\n').unwrap_or(&body).split('\n');
    let plain = lines().all(|line| line.len() <= 998 && line.bytes().all(|byte| matches!(byte, b'\t' | b' '..=b'~')));
    let encoding = if plain { "7bit" } else { "quoted-printable" };
    out += "MIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"utf-8\"\r\n";
    out += &format!("Content-Transfer-Encoding: {encoding}\r\n\r\n");
    for line in lines() {
        if plain {
            out.push_str(line)
        } else {
            quoted_printable(&mut out, line)
        }
        out += "\r\n";
    }
    out.into_bytes()
}

/// Windows cuts a longer link off at 2083 characters without a word, and with it the letter.
const LINK: usize = 2000;

/// A `mailto:` link with the recipient, subject line and body filled in, and whether the body is in it:
/// `on_windows`, a long one is left out.
pub fn mailto_link(draft: &Draft, on_windows: bool) -> (String, bool) {
    let body = draft.body.replace("\r\n", "\n").replace('\n', "\r\n");
    let (to, subject) = (percent(&draft.recipient, b'@'), percent(&draft.subject_line, b'/'));
    let link = format!("mailto:{to}?subject={subject}");
    let whole = format!("{link}&body={}", percent(&body, b'/'));
    if on_windows && whole.len() > LINK { (link, false) } else { (whole, true) }
}

fn percent(text: &str, safe: u8) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"_.-~".contains(&byte) || byte == safe {
            out.push(byte.into());
        } else {
            out += &format!("%{byte:02X}");
        }
    }
    out
}

/// A header value cannot start a new line, and with it a header of its own.
fn clean(value: &str) -> String {
    let breaks = |char: char| (char.is_control() && char != '\t') || matches!(char, '\u{2028}' | '\u{2029}');
    value.replace(breaks, " ")
}

fn from(name: &str, address: &str) -> String {
    let name = clean(name);
    let name = match name.trim() {
        "" => return address.to_owned(),
        name if name.len() > LINE || name.contains("=?") || !name.bytes().all(|byte| matches!(byte, b' '..=b'~')) => {
            encoded_words(name)
        }
        name => format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\"")),
    };
    let space = if name.len() + address.len() > LINE { "\r\n " } else { " " };
    format!("{name}{space}<{address}>")
}

/// The value of a header that holds free text, folded into short lines.
fn text(value: &str) -> String {
    let plain = |word: &str| (1..=900).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_graphic());
    if value.contains("=?") || !value.split(' ').all(plain) {
        return encoded_words(value);
    }
    let (mut out, mut width) = (String::with_capacity(value.len() + 32), "Subject:".len());
    for word in value.split(' ') {
        if width + 1 + word.len() > LINE && !out.is_empty() {
            out += "\r\n ";
            width = 1;
        } else if !out.is_empty() {
            out.push(' ');
            width += 1;
        }
        out += word;
        width += word.len();
    }
    out
}

/// RFC 2047: text that is not plain ASCII, in pieces that fit a line.
fn encoded_words(value: &str) -> String {
    let mut words = Vec::new();
    let mut piece = String::new();
    for char in value.chars() {
        if piece.len() + char.len_utf8() > 39 {
            words.push(std::mem::take(&mut piece));
        }
        piece.push(char);
    }
    if !piece.is_empty() {
        words.push(piece);
    }
    let encoded: Vec<String> = words.iter().map(|word| format!("=?utf-8?b?{}?=", base64(word.as_bytes()))).collect();
    encoded.join("\r\n ")
}

fn quoted_printable(out: &mut String, line: &str) {
    let mut width = 0;
    let last = line.len().saturating_sub(1);
    for (at, byte) in line.bytes().enumerate() {
        let plain = matches!(byte, b'!'..=b'<' | b'>'..=b'~') || (matches!(byte, b' ' | b'\t') && at != last);
        let needs = if plain { 1 } else { 3 };
        if width + needs >= LINE {
            out.push_str("=\r\n");
            width = 0;
        }
        if plain {
            out.push(byte.into())
        } else {
            *out += &format!("={byte:02X}")
        }
        width += needs;
    }
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len() / 3 * 4 + 4);
    for three in bytes.chunks(3) {
        let bits = three.iter().enumerate().fold(0_u32, |bits, (at, byte)| bits | u32::from(*byte) << (16 - 8 * at));
        for at in 0..4 {
            let letter = LETTERS[(bits >> (18 - 6 * at) & 63) as usize];
            out.push(if at > three.len() { '=' } else { letter.into() });
        }
    }
    out
}
