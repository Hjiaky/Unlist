// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What the Python code read in the same messages (`tools/golden/mail.py`).

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use unlist::{
    domains, hex, mbox,
    message::Message,
    psl,
    reply_text::{self, Suggestion},
    scanner,
};

/// `UNLIST_GOLDEN` names another folder, for a larger comparison than the one in the repository.
fn golden(name: &str) -> Value {
    let folder = std::env::var("UNLIST_GOLDEN").unwrap_or_else(|_| "tests/golden".to_owned());
    serde_json::from_slice(&std::fs::read(format!("{folder}/{name}.json")).unwrap()).unwrap()
}

fn rows(value: &Value) -> impl Iterator<Item = &[Value]> {
    value.as_array().unwrap().iter().map(|row| row.as_array().unwrap().as_slice())
}

/// Bytes, written as one character each.
fn bytes(text: &Value) -> Vec<u8> {
    text.as_str().unwrap().chars().map(|c| u8::try_from(u32::from(c)).unwrap()).collect()
}

/// Without the fields that say nothing, as the Python tool writes them.
fn said(fields: Value) -> Map<String, Value> {
    let Value::Object(fields) = fields else { unreachable!() };
    fields.into_iter().filter(|(_, value)| ![json!(null), json!(""), json!(false), json!([])].contains(value)).collect()
}

fn scan(message: &Message) -> Map<String, Value> {
    let found = scanner::scan(message, &HashSet::from(["alex@own.example".to_owned()]));
    said(json!({
        "sender_address": found.sender_address,
        "sender_host": found.sender_host,
        "sender_domain": found.sender_domain,
        "display_name": found.display_name,
        "date": found.date.map(|date| date.to_string()),
        "message_id": found.message_id,
        "subject": found.subject,
        "authenticated": found.authenticated,
        "is_bulk": found.is_bulk,
        "evidence": Some(found.evidence.as_str()).filter(|kind| *kind != "none"),
        "skip": found.skip.map(|skip| skip.as_str()),
    }))
}

fn suggestion(found: Option<Suggestion>) -> Value {
    found.map_or(Value::Null, |s| json!([s.outcome, s.note, s.exception, s.suppression_confirmed, s.with_reasons]))
}

fn parse(message: &Message) -> Map<String, Value> {
    let found = reply_text::parse(message);
    let body = reply_text::body_text(message);
    let files: Vec<Value> = reply_text::file_parts(message)
        .into_iter()
        .map(|file| match file.content_type.as_str() {
            "message/rfc822" => json!([file.name, file.content_type]),
            _ => json!([file.name, file.content_type, &hex::encode(&Sha256::digest(&file.data))[..12]]),
        })
        .collect();
    said(json!({
        "from_address": found.from_address,
        "from_name": found.from_name,
        "sender_domain": found.sender_domain,
        "authenticated": found.authenticated,
        "bulk": found.bulk,
        "date": found.date.map(|date| date.to_string()),
        "message_id": found.message_id,
        "subject_line": found.subject_line,
        "thread_ids": found.thread_ids,
        "report": found.report.as_ref().map(|report| json!({
            "failed": report.failed,
            "original_ids": report.original_ids,
            "original_subjects": report.original_subjects,
        })),
        "auto_reply": found.auto_reply,
        "codes": found.codes(),
        "dedup_key": (!found.message_id.is_empty()).then(|| found.dedup_key()),
        "suggestion": suggestion(reply_text::rules_suggestion(&found.subject_line, &body, !files.is_empty())),
        "body": body,
        "files": files,
    }))
}

/// Without white space, the letters that are not ASCII, and what Python puts for those it cannot read.
fn letters_apart(value: Option<&Value>) -> String {
    let text = value.unwrap_or(&Value::Null).to_string().replace("\\\\ufffd", "");
    text.chars().filter(|c| c.is_ascii() && *c != ' ').collect()
}

#[test]
fn messages_are_read_as_in_python() {
    const PARTS: [&str; 6] = ["report", "auto_reply", "codes", "body", "files", "suggestion"];
    const FOR_PEOPLE: [&str; 5] = ["display_name", "from_name", "subject", "subject_line", "evidence"];
    let (messages, scans, parses) = (golden("messages"), golden("scanner"), golden("reply_text"));
    let (mut wrong, mut letters, mut of_damaged, mut by_subject_line) = (0, 0, 0, 0);
    for (number, row) in rows(&messages).enumerate() {
        let raw = mbox::Raw { bytes: bytes(&row[0]), envelope: row[1].as_str().unwrap_or_default().into() };
        let damaged = row[2] == true;
        let message = raw.read();
        let mut parsed = parse(&message);
        if damaged {
            parsed.retain(|field, _| !PARTS.contains(&field.as_str())); // nobody can say what its parts are
        }
        for (kind, python, rust) in [("scan", &scans[number], scan(&message)), ("parse", &parses[number], parsed)] {
            let Some(python) = python.as_object() else {
                assert!(damaged, "#{number}: Python failed");
                continue;
            };
            for field in python.keys().chain(rust.keys()).collect::<HashSet<_>>() {
                let (python, rust) = (python.get(field), rust.get(field));
                if python == rust {
                    continue;
                }
                if field == "auto_reply" && rust.is_none() {
                    by_subject_line += 1; // Python also went by words like "holiday" in the subject line
                    continue;
                }
                if letters_apart(python) == letters_apart(rust) {
                    letters += 1;
                    continue;
                }
                println!("#{number} {kind}.{field}\n  py {python:?}\n  rs {rust:?}");
                *if damaged && FOR_PEOPLE.contains(&field.as_str()) { &mut of_damaged } else { &mut wrong } += 1;
            }
        }
    }
    println!("{letters} fields differ in letters only, {of_damaged} of damaged messages otherwise");
    assert!(wrong == 0 && by_subject_line < 150);
    assert!(of_damaged * 100 < scans.as_array().unwrap().len());
}

#[test]
fn texts_are_read_as_in_python() {
    let texts = golden("mail_texts");
    let mut wrong = 0;
    let mut same = |what: &str, text: &str, python: &Value, rust: Value| {
        if *python != rust {
            wrong += 1;
            println!("{what} {text:?}\n  py {python}\n  rs {rust}");
        }
    };
    for row in rows(&texts["suggestions"]) {
        let (subject, body) = (row[0].as_str().unwrap(), row[1].as_str().unwrap());
        let found = reply_text::rules_suggestion(subject, body, row[2].as_bool().unwrap());
        same("suggestion", body, &row[3], suggestion(found));
    }
    for (name, read) in [
        ("strip_quoted", reply_text::strip_quoted as fn(&str) -> String),
        ("cited_exception", reply_text::cited_exception),
        ("html_to_text", reply_text::html_to_text),
    ] {
        for row in rows(&texts[name]) {
            let text = row[0].as_str().unwrap();
            same(name, text, &row[1], read(text).into());
        }
    }
    for row in rows(&texts["html_to_text"]) {
        let text = row[0].as_str().unwrap();
        same("markup", text, &row[2], scanner::html_has_order_markup(text).into());
    }
    for row in rows(&texts["reference_codes"]) {
        let text = row[0].as_str().unwrap();
        same("codes", text, &row[1], reply_text::reference_codes(text).into());
    }
    for row in rows(&texts["authentication_results"]) {
        let text = row[0].as_str().unwrap();
        let found = scanner::parse_authentication_results(text).into_iter().map(|result| {
            let mut properties = Map::new();
            for (key, value) in result.properties {
                properties.entry(key).or_insert(value.into());
            }
            json!([result.method, result.result, properties])
        });
        same("auth", text, &row[1], found.collect());
    }
    assert_eq!(wrong, 0);
}

#[test]
fn domains_are_read_as_in_python() {
    let examples = golden("domains");
    for row in rows(&examples["hosts"]) {
        let host = row[0].as_str().unwrap();
        let found =
            json!([host, psl::normalize_host(host), psl::registrable_domain(host), scanner::is_personal_domain(host)]);
        assert_eq!(found.as_array().unwrap(), row);
    }
    for row in rows(&examples["values"]) {
        let value = row[0].as_str().unwrap();
        let (domain, registrable) = (domains::normalize_domain(value), domains::registrable_domain(value));
        assert_eq!(json!([value, domain, registrable, domains::is_ambiguous(value)]).as_array().unwrap(), row);
    }
    for row in rows(&examples["candidates"]) {
        assert_eq!(json!(domains::candidates(row[0].as_str().unwrap())), row[1]);
    }
}

#[test]
fn mbox_files_are_split_as_in_python() {
    for row in rows(&golden("mbox")) {
        let found: Vec<Value> = mbox::messages(bytes(&row[0]).as_slice())
            .map(|raw| raw.unwrap().unwrap())
            .map(|raw| json!([String::from_utf8(raw.envelope).unwrap(), String::from_utf8(raw.bytes).unwrap()]))
            .collect();
        let python = row[1].to_string().replace(r#"x\r""#, r#"x""#);
        assert_eq!(json!(found).to_string(), python, "{}", row[0]);
    }
}
