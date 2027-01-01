// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The same random households with mail as `tools/golden/replies.py` played against the Python build:
//! after every step the answer and the whole state have to be the same, the files on the disk too. That
//! file explains the steps, and what Rust does otherwise on purpose.
#![cfg(debug_assertions)] // the clock the tests set does not exist in a release build

#[path = "common/record.rs"]
mod record;

use std::{cell::Cell, fs, path::Path};

use jiff::{SignedDuration, Timestamp, ToSpan};
use record::Recorder;
use rusqlite::{Connection, params, types::ValueRef};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use unlist::{
    cases::{self, Answer, CaseError, change, jobs, sending},
    db, hex,
    i18n::{Lang, set_clock, today, with_lang},
    lifecycle::Action,
    message::Message,
    model::{Draft, Organization, Record, Reply, Subject},
    replies::{self, Ingested, Matcher, Source, Why},
    reply_text::Suggestion,
    subjects,
};

#[derive(Deserialize)]
struct Golden {
    sentences: Vec<String>,
    lines: Vec<String>,
    stories: Vec<Story>,
}

#[derive(Deserialize)]
struct Story {
    lang: String,
    subjects: Vec<Value>,
    organizations: Vec<Map<String, Value>>,
    steps: Vec<Vec<Value>>,
}

fn move_in(db: &mut Connection, story: &Story) {
    for person in &story.subjects {
        let boxes = person["mailboxes"].as_array().unwrap();
        let (name, first) = (person["name"].as_str().unwrap(), boxes[0][0].as_str().unwrap());
        let id = subjects::add(db, name, "DE", first, None, "").unwrap();
        db.execute("UPDATE subjects_mailbox SET email = ?2 WHERE subject_id = ?1", params![id, first]).unwrap();
        for more in &boxes[1..] {
            subjects::add_mailbox(db, id, more[0].as_str().unwrap()).unwrap();
        }
        subjects::record_consent(db, &Subject::get(db, id).unwrap(), "subject").unwrap();
    }
    for (number, fields) in story.organizations.iter().enumerate() {
        let text = |name: &str| fields.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        let mut organization = Organization::blank(&format!("org{number}"), &text("name"));
        organization.email = text("email");
        organization.address = text("address");
        organization.web = text("web");
        organization.request_language = text("request_language");
        organization.broker = fields.contains_key("broker");
        organization.domains = fields.get("domains").cloned().unwrap_or(json!([]));
        organization.relevant_countries = fields["relevant_countries"].clone();
        organization.save(db).unwrap();
        for domain in fields.get("claims").and_then(Value::as_array).into_iter().flatten() {
            let claim = "INSERT INTO organizations_domain (domain, organization_id) VALUES (?1, ?2)";
            db.execute(claim, params![domain.as_str(), organization.id]).unwrap();
        }
    }
}

// --- The steps ------------------------------------------------------------------------------------

/// A language model that is sure of itself. The same is in `tools/golden/replies.py`.
fn model(subject_line: &str, body: &str) -> Option<Suggestion> {
    let says = |outcome| Suggestion {
        outcome,
        source: "llm",
        note: format!("Model: {subject_line}"),
        exception: "§ 147 AO".to_owned(),
        suppression_confirmed: None,
        with_reasons: None,
    };
    match body {
        _ if body.contains("beep") => Some(says("refused")),
        _ if body.contains("boop") => Some(says("nonsense")),
        _ => None,
    }
}

fn run(db: &mut Connection, data: &Path, step: &[Value], lines: &[String]) -> Value {
    take(db, data, step, lines).unwrap_or_else(|error| match error {
        CaseError::Say(_) | CaseError::Exists(..) | CaseError::Consent(_) => json!(error.to_string()),
        broken => panic!("{broken} in {step:?}"),
    })
}

fn take(db: &mut Connection, data: &Path, step: &[Value], lines: &[String]) -> Result<Value, CaseError> {
    let id = |at: usize| step[at].as_i64().unwrap();
    let text = |at: usize| step[at].as_str().unwrap();
    let flag = |at: usize| step[at].as_bool().unwrap();
    let day = |at: usize| today() + id(at).days();
    let action = |at: usize| Action::parse(text(at)).unwrap();
    let nothing = |()| Value::Null;
    match text(0) {
        "open" => change(db, |db| {
            let case = cases::open_case(db, data, id(1), id(2), flag(3), today())?;
            db.execute("UPDATE cases_case SET reference = ?2 WHERE id = ?1", params![case.id, text(4)])?;
            db.execute(
                "UPDATE cases_draft SET subject_line = replace(subject_line, ?1, ?2), body = replace(body, ?1, ?2)",
                [&case.reference, text(4)],
            )?;
            let events = "UPDATE cases_caseevent SET details = replace(details, ?1, ?2)";
            db.execute(events, [&case.reference, text(4)])?;
            Ok(json!(case.id))
        }),
        "approve" => {
            let seen = sending::fingerprint(db, &Draft::get(db, id(1))?)?;
            sending::approve(db, id(1), &seen, today(), |_, _| panic!("no mailbox here is live"))?;
            let rename = "UPDATE cases_draft SET message_id = ?2 WHERE id = ?1 AND message_id != ''";
            db.execute(rename, params![id(1), text(2)])?;
            Ok(Value::Null)
        }
        "mark_sent" => change(db, |db| sending::mark_sent(db, id(1), day(2))).map(nothing),
        "act" if text(2) == "stop" => change(db, |db| cases::stop(db, id(1), "", day(3))).map(nothing),
        "act" => change(db, |db| cases::act(db, data, id(1), action(2), day(3))).map(nothing),
        "outcome" => change(db, |db| cases::record_outcome(db, id(1), action(2), day(3), &Answer::default()))
            .map(|_| Value::Null),
        "take_back" => cases::take_back(db, data, id(1)).map(nothing),
        "overdue_job" => {
            jobs::mark_overdue(db, data, today())?;
            Ok(Value::Null)
        }
        "withdraw" => subjects::withdraw_consent(db, &Subject::get(db, id(1))?).map(nothing),
        "consent" => {
            subjects::record_consent(db, &Subject::get(db, id(1))?, "subject")?;
            Ok(Value::Null)
        }
        "ingest" => {
            let source = match text(2) {
                "imap" => Source::Imap,
                "mbox" => Source::Mbox,
                _ => Source::Upload { case: id(3) },
            };
            let matcher = Matcher::new(db, id(1))?;
            Ok(json!(ingest(db, data, &matcher, &bytes(&step[4], lines), source)?))
        }
        "import" => {
            let matcher = Matcher::new(db, id(1))?;
            for message in step[2].as_array().unwrap() {
                let raw = bytes(message, lines);
                let ask: replies::Suggest = &|subject_line, body, _| model(subject_line, body);
                let stored = replies::ingest(db, data, &matcher, &Message::read(&raw), &raw, Source::Mbox, ask);
                assert!(stored.is_ok());
            }
            Ok(Value::Null)
        }
        "confirm" => {
            let on = if step[3].is_null() { Reply::get(db, id(1))?.received_on() } else { day(3) };
            let answer = Answer {
                suppression_confirmed: flag(4),
                exception: text(5),
                with_reasons: flag(6),
                note: text(7),
                reply: None,
            };
            let outcome = step[2].as_str().map(|word| Action::parse(word).unwrap());
            change(db, |db| replies::confirm(db, id(1), outcome, on, &answer)).map(|event| json!(event))
        }
        "assign" => replies::assign(db, data, id(1), id(2)).map(nothing),
        "dismiss" => replies::dismiss(db, data, id(1)).map(nothing),
        other => panic!("unknown step {other}"),
    }
}

/// A message, as the numbers of its lines.
fn bytes(message: &Value, lines: &[String]) -> Vec<u8> {
    let message: Vec<&str> =
        message.as_array().unwrap().iter().map(|line| lines[line.as_u64().unwrap() as usize].as_str()).collect();
    message.join("\n").chars().map(|c| u8::try_from(u32::from(c)).unwrap()).collect()
}

fn ingest(
    db: &mut Connection,
    data: &Path,
    matcher: &Matcher,
    raw: &[u8],
    source: Source,
) -> Result<&'static str, CaseError> {
    let asked = Cell::new(0);
    let ask: replies::Suggest = &|subject_line, body, _| {
        asked.set(asked.get() + 1);
        model(subject_line, body)
    };
    let message = Message::read(raw);
    let done = replies::ingest(db, data, matcher, &message, raw, source, ask)?;
    let reply = match done {
        Ingested::Stored(id) => Some(Reply::get(db, id)?),
        Ingested::NotForUs(_) => None,
    };
    assert_eq!(asked.get(), i32::from(reply.as_ref().is_some_and(|reply| reply.kind == "reply")));
    if !matches!(source, Source::Upload { .. }) && reply.is_some() {
        let end = raw.windows(2).position(|two| two == b"\n\n").unwrap();
        let headers = unlist::reply_text::parse(&Message::read(&raw[..end + 2]));
        assert!(matcher.wants(&headers), "a scan would not have fetched it");
    }
    Ok(match done {
        Ingested::Stored(_) if reply.is_some_and(|reply| reply.case_id.is_some()) => "matched",
        Ingested::Stored(_) => "unmatched",
        Ingested::NotForUs(Why::NoConsent) => "no_consent",
        Ingested::NotForUs(Why::Own) => "own",
        Ingested::NotForUs(Why::Unrelated) => "unrelated",
        Ingested::NotForUs(Why::Superseded) => "superseded",
        Ingested::NotForUs(Why::Duplicate) => "duplicate",
    })
}

// --- What has to be the same ----------------------------------------------------------------------

/// Folder and name of a stored file, without what is random.
fn place(path: &str) -> Value {
    let (folder, name) = path.rsplit_once('/').unwrap();
    json!([folder, name.split_once('-').unwrap().1])
}

fn rows(db: &Connection, table: &str) -> Value {
    const YES_OR_NO: [&str; 5] =
        ["direct_removal", "suppression_confirmed", "suggested_suppression", "suggested_with_reasons", "authenticated"];
    let mut query = db.prepare(&format!("SELECT * FROM cases_{table} ORDER BY id")).unwrap();
    let names: Vec<String> = query.column_names().map(str::to_owned).collect();
    let read = |row: &rusqlite::Row| {
        let fields = names.iter().enumerate().map(|(at, name)| {
            let value = match row.get_ref(at)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(number) if YES_OR_NO.contains(&name.as_str()) => json!(number != 0),
                ValueRef::Integer(number) => json!(number),
                ValueRef::Text(text) if name == "details" => serde_json::from_slice(text).unwrap(),
                ValueRef::Text(text) => {
                    let text = std::str::from_utf8(text).unwrap();
                    let path = ["raw_path", "stored_path"].contains(&name.as_str()) && !text.is_empty();
                    if path { place(text) } else { json!(text) }
                }
                other => panic!("{other:?}"),
            };
            Ok((name.clone(), value))
        });
        let mut row = fields.collect::<rusqlite::Result<Map<_, _>>>()?;
        row.remove("uploaded_at");
        if row.get("message_id").is_some_and(|id| id == "") {
            row.remove("dedup_key"); // made from a date, which Python wrote otherwise
        }
        Ok(Value::Object(row))
    };
    query.query_map([], read).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

/// Every stored file with its SHA-256.
fn files(data: &Path) -> Vec<Value> {
    let (mut found, mut folders) = (Vec::new(), vec![data.join("attachments")]);
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let mut file =
                    place(&path.strip_prefix(data).unwrap().to_str().unwrap().replace(std::path::MAIN_SEPARATOR, "/"));
                file.as_array_mut().unwrap().push(json!(hex::encode(&Sha256::digest(fs::read(&path).unwrap()))));
                found.push(file);
            }
        }
    }
    found.sort_by_key(|file| [0, 1, 2].map(|at| file[at].as_str().unwrap().to_owned()));
    found
}

fn state(db: &Connection, data: &Path) -> String {
    let tables = ["case", "caseevent", "draft", "reply", "attachment"];
    let mut all = Map::from_iter(tables.map(|table| (table.to_owned(), rows(db, table))));
    all.insert("files".to_owned(), json!(files(data)));
    let mut all = Value::Object(all);
    all.sort_all_objects();
    all.to_string()
}

fn play(number: usize, story: &Story, golden: &Golden, recorder: Option<&Recorder>) {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path();
    let mut db = db::open(&data.join(db::FILE)).unwrap();
    let mut clock: Timestamp = "2025-01-07T09:00:00Z".parse().unwrap();
    set_clock(Some(clock));
    move_in(&mut db, story);
    let mut before = String::new();
    for (at, step) in story.steps.iter().enumerate() {
        let [minutes, step @ .., result, digest] = step.as_slice() else { panic!("a broken step") };
        clock += SignedDuration::from_mins(minutes.as_i64().unwrap());
        set_clock(Some(clock));
        let found = run(&mut db, data, step, &golden.lines);
        let after = state(&db, data);
        let found_digest = &hex::encode(&Sha256::digest(&after))[..10];
        if let Some(recorder) = recorder {
            recorder.note(number, at, &found, found_digest);
            continue;
        }
        let same = found_digest == digest.as_str().unwrap();
        let wanted = match result.as_str() {
            Some(sentence) => json!(golden.sentences[sentence[1..].parse::<usize>().unwrap()]),
            None => result.clone(),
        };
        if !same || found != wanted {
            let all: Vec<&Value> = match step[0].as_str() {
                Some("ingest") => vec![&step[4]],
                Some("import") => step[2].as_array().unwrap().iter().collect(),
                _ => vec![],
            };
            let mail: Vec<_> =
                all.iter().map(|one| String::from_utf8_lossy(&bytes(one, &golden.lines)).into_owned()).collect();
            panic!(
                "story {number}, step {at} on {}: {}\n{}\n\nPython: {wanted}\nRust:   {found}\n\nThe state {}.\n\
                 Python's: python tools/golden/replies.py --show {number} {at}\nRust's:\n{after}\n\nBefore:\n{before}",
                clock.strftime("%F %R"),
                json!(step),
                mail.join("\n=====\n"),
                if same { "is the same" } else { "differs" },
            );
        }
        before = after;
    }
    set_clock(None);
}

#[test]
fn every_story_goes_as_in_python() {
    // `UNLIST_STORIES`: a larger comparison, made with `--out`.
    let path = std::env::var("UNLIST_STORIES").unwrap_or_else(|_| "tests/golden/replies.json".to_owned());
    let golden: Golden = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let recorder = Recorder::of(&path);
    let workers = std::thread::available_parallelism().map_or(2, usize::from);
    std::thread::scope(|scope| {
        for worker in 0..workers {
            let (golden, recorder) = (&golden, recorder.as_ref());
            scope.spawn(move || {
                for (number, story) in golden.stories.iter().enumerate().skip(worker).step_by(workers) {
                    with_lang(Lang::from_code(&story.lang), || play(number, story, golden, recorder));
                }
            });
        }
    });
    if let Some(recorder) = recorder {
        recorder.write();
    }
}
