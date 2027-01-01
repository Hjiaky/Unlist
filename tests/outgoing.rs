// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! `message`: what the email says is what Python's says, for the examples of
//! tools/golden/outgoing.py.
//!
//! The reader of emails here is small and knows only what `message` writes. To let Python read
//! them too: `UNLIST_WRITE_EMAILS=<folder> cargo test --test message`, then
//! `python tools/golden/outgoing.py <folder>`.

use std::{collections::HashMap, fs, path::Path};

use jiff::Timestamp;
use serde_json::Value;
use unlist::{
    lifecycle::{DraftKind, State},
    model::{Channel, Draft, DraftStatus},
    outgoing::{email, mailto_link, new_message_id},
};

fn draft(values: &Value) -> Draft {
    let text = |name: &str| values[name].as_str().unwrap_or_default().to_owned();
    Draft {
        id: 1,
        kind: DraftKind::AccessRequest,
        lang: "en".into(),
        channel: Channel::Email,
        recipient: text("recipient"),
        sender: text("sender"),
        subject_line: text("subject_line"),
        body: text("body"),
        status: DraftStatus::Approved,
        return_state: State::Found,
        created_at: Timestamp::UNIX_EPOCH,
        approved_at: text("approved_at").parse().ok(),
        sent_on: None,
        message_id: text("message_id"),
        case_id: 1,
        jurisdiction: "GDPR".into(),
    }
}

fn base64(text: &str) -> Vec<u8> {
    let letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bits = text.trim_end_matches('=').chars().map(|char| letters.find(char).expect("a letter of base64"));
    let bits: Vec<bool> = bits.flat_map(|six| (0..6).rev().map(move |bit| six >> bit & 1 == 1)).collect();
    bits.as_chunks::<8>().0.iter().map(|eight| eight.iter().fold(0, |byte, bit| byte << 1 | u8::from(*bit))).collect()
}

/// Headers, unfolded and decoded, and the body.
fn read(raw: &[u8]) -> (HashMap<String, String>, String) {
    let raw = str::from_utf8(raw).expect("ASCII, but for addresses");
    for line in raw.split("\r\n") {
        assert!(line.len() <= 998 && !line.contains(['\r', '\n']), "{line:?}");
    }
    let (head, body) = raw.split_once("\r\n\r\n").expect("an empty line");
    let mut headers = HashMap::new();
    for line in head.replace("\r\n ", " ").split("\r\n") {
        let (name, value) = line.split_once(": ").expect("a header");
        let mut decoded = Vec::new();
        for (at, piece) in value.split("=?utf-8?b?").enumerate() {
            let (word, rest) = if at == 0 { ("", piece) } else { piece.split_once("?=").expect("the end of a word") };
            decoded.extend(base64(word));
            decoded.extend(rest.bytes().filter(|byte| rest != " " || *byte != b' '));
        }
        let before = headers.insert(name.to_owned(), String::from_utf8(decoded).expect("UTF-8"));
        assert_eq!(before, None, "{name} twice");
    }
    if headers["Content-Transfer-Encoding"] == "7bit" {
        return (headers, body.replace("\r\n", "\n"));
    }
    let mut decoded = Vec::new();
    let body = body.replace("=\r\n", "");
    let mut bytes = body.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(match byte {
            b'=' => {
                let digits = [bytes.next(), bytes.next()].map(|digit| char::from(digit.expect("a digit")));
                u8::from_str_radix(&digits.iter().collect::<String>(), 16).expect("two hexadecimal digits")
            }
            byte => byte,
        });
    }
    (headers, String::from_utf8(decoded).expect("UTF-8").replace("\r\n", "\n"))
}

#[test]
fn every_recorded_email_says_the_same() {
    let examples: Vec<Value> = serde_json::from_str(include_str!("golden/outgoing.json")).expect("golden file");
    assert!(examples.len() >= 300);
    let mut long = 0;
    for (number, example) in examples.iter().enumerate() {
        let (means, name) = (&example["means"], example["draft"]["name"].as_str().expect("name"));
        let draft = draft(&example["draft"]);
        let raw = email(&draft, name, false);
        if let Ok(folder) = std::env::var("UNLIST_WRITE_EMAILS") {
            fs::write(Path::new(&folder).join(format!("{number}.eml")), &raw).expect("written");
        }
        let (headers, body) = read(&raw);
        let (shown, address) = headers["From"].rsplit_once('<').unwrap_or(("", &headers["From"]));
        let shown = shown.strip_suffix(' ').unwrap_or(shown);
        let shown = shown.strip_prefix('"').and_then(|name| name.strip_suffix('"')).unwrap_or(shown);
        let shown = shown.replace("\\\\", "\0").replace('\\', "").replace('\0', "\\");
        assert_eq!(means["from"], serde_json::json!([shown, address.trim_end_matches('>')]), "{number}");
        assert_eq!(means["to"], headers["To"].as_str(), "{number}");
        assert_eq!(means["subject"], headers["Subject"].as_str(), "{number}");
        assert_eq!(means["message_id"], headers.get("Message-ID").map_or("", String::as_str), "{number}");
        assert_eq!(means["body"], body.as_str(), "{number}");
        let day = Timestamp::strptime("%a, %d %b %Y %H:%M:%S %z", &headers["Date"]).expect("a date");
        assert_eq!(means["date"].as_str().and_then(|date| date.parse().ok()), Some(day), "{number}");
        assert_eq!(headers["Content-Type"], "text/plain; charset=\"utf-8\"");
        assert!(!headers.contains_key("X-Unsent"));
        let (link, whole) = mailto_link(&draft, false);
        assert!(whole && example["mailto"] == link, "{number}");
        // On Windows a long link would be cut off somewhere in the letter.
        let (short, whole) = mailto_link(&draft, true);
        assert!(if whole { short == link } else { link.len() > 2000 && link.starts_with(&format!("{short}&body=")) });
        long += usize::from(!whole);
        assert_eq!(raw, email(&draft, name, false));
    }
    assert!(long > 0);
}

#[test]
fn the_file_can_ask_to_be_opened_for_sending() {
    let (headers, _) = read(&email(&draft(&Value::Null), "Alex", true));
    assert_eq!(headers["X-Unsent"], "1");
}

#[test]
fn no_value_can_add_a_header() {
    let hostile = "x\r\nBcc: eve@example.com\n\nbody\rX: y\u{2028}Z: z\u{85}\u{b}=?utf-8?b?DQpYOiB5?=";
    let mut draft = draft(&Value::Null);
    draft.body = "Hello".into();
    for name in ["Alex", hostile] {
        draft.subject_line = hostile.into();
        draft.message_id = hostile.into();
        draft.sender = hostile.into();
        draft.recipient = hostile.into();
        let raw = email(&draft, name, false);
        let names: Vec<&str> = str::from_utf8(&raw)
            .expect("text")
            .split("\r\n")
            .take_while(|line| !line.is_empty())
            .filter(|line| !line.starts_with(' '))
            .map(|line| line.split(':').next().unwrap_or_default())
            .collect();
        let wanted = ["From", "To", "Subject", "Date", "Message-ID", "MIME-Version", "Content-Type"];
        assert_eq!(names[..7], wanted);
        assert_eq!(names[7..], ["Content-Transfer-Encoding"]);
    }
}

#[test]
fn a_message_id_is_fresh_and_says_nothing() {
    let (first, second) = (new_message_id("alex@example.org"), new_message_id("alex@example.org"));
    assert_ne!(first, second);
    let random = first.strip_prefix('<').and_then(|id| id.strip_suffix("@example.org>")).expect("the sender's domain");
    assert!(random.len() == 32 && random.bytes().all(|byte| byte.is_ascii_hexdigit()));
    for sender in ["", "alex@", "alex@a b", "alex@x>\r\nBcc: y", "alex@müller.example"] {
        assert!(new_message_id(sender).ends_with("@localhost>"), "{sender}");
    }
}
