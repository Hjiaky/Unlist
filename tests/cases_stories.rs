// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The same random households as `tools/golden/cases.py` played against the Python services: after
//! every step the answer and the whole state have to be the same. That file explains the steps.
#![cfg(debug_assertions)] // the clock the tests set does not exist in a release build

use std::path::Path;

use jiff::{SignedDuration, Timestamp, ToSpan};
use rusqlite::{Connection, params, types::ValueRef};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use unlist::{
    cases::{self, Answer, CaseError, change, jobs, rechecks, sending},
    db, hex,
    i18n::{Lang, now, set_clock, today, with_lang},
    lifecycle::{Action, Question},
    model::{Case, Draft, Event, Organization, Record, Subject},
    subjects,
};

#[derive(Deserialize)]
struct Golden {
    sentences: Vec<String>,
    stories: Vec<Story>,
}

#[derive(Deserialize)]
struct Story {
    lang: String,
    subjects: Vec<Value>,
    organizations: Vec<Map<String, Value>>,
    steps: Vec<Vec<Value>>,
}

fn set_fields(organization: &mut Organization, fields: &Map<String, Value>) {
    for (name, value) in fields {
        let text = || value.as_str().unwrap().to_owned();
        match name.as_str() {
            "name" => organization.name = text(),
            "email" => organization.email = text(),
            "webform" => organization.webform = text(),
            "address" => organization.address = text(),
            "quality" => organization.quality = text(),
            "preferred_channel" => organization.preferred_channel = text(),
            "request_language" => organization.request_language = text(),
            "supervisory_authority" => organization.supervisory_authority = text(),
            "relevant_countries" => organization.relevant_countries = value.clone(),
            "required_elements" => organization.required_elements = value.clone(),
            "field_sources" => organization.field_sources = value.clone(),
            "broker" => organization.broker = value.as_bool().unwrap(),
            "obsolete" => organization.obsolete = value.as_bool().unwrap(),
            "recheck_default" => organization.recheck_default = value.as_i64(),
            other => panic!("unknown field {other}"),
        }
    }
}

fn move_in(db: &mut Connection, story: &Story) {
    for (number, person) in story.subjects.iter().enumerate() {
        let id = number as i64 + 1;
        let word = |name: &str| person[name].as_str().unwrap();
        db.execute(
            "INSERT INTO subjects_subject VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, word("name"), word("country"), person["born"].as_i64(), word("parent"), now()],
        )
        .unwrap();
        for mailbox in person["mailboxes"].as_array().unwrap() {
            let insert = "INSERT INTO subjects_mailbox (email, mode, subject_id) VALUES (?1, ?2, ?3)";
            db.execute(insert, params![mailbox[0].as_str(), mailbox[1].as_str(), id]).unwrap();
        }
        for detail in person["details"].as_array().unwrap() {
            db.execute(
                "INSERT INTO subjects_identifyingdetail (kind, value, organization_label, subject_id) \
                 VALUES (?1, ?2, ?3, ?4)",
                params![detail[0].as_str(), detail[1].as_str(), detail[2].as_str(), id],
            )
            .unwrap();
        }
        if person["consent"] == true {
            let subject = Subject::get(db, id).unwrap();
            subjects::record_consent(db, &subject, "subject").unwrap();
        }
    }
    for (number, fields) in story.organizations.iter().enumerate() {
        let mut organization = Organization::blank(&format!("org{number}"), "");
        set_fields(&mut organization, fields);
        organization.save(db).unwrap();
    }
}

// --- The steps ------------------------------------------------------------------------------------

/// What a step returns; a refusal as its sentence. `step` is the name and the arguments.
fn run(db: &mut Connection, data: &Path, step: &[Value]) -> Value {
    take(db, data, step).unwrap_or_else(|error| match error {
        CaseError::Say(_) | CaseError::Exists(..) | CaseError::Consent(_) => json!(error.to_string()),
        broken => panic!("{broken} in {step:?}"),
    })
}

fn take(db: &mut Connection, data: &Path, step: &[Value]) -> Result<Value, CaseError> {
    let id = |at: usize| step[at].as_i64().unwrap();
    let text = |at: usize| step[at].as_str().unwrap();
    let flag = |at: usize| step[at].as_bool().unwrap();
    let day = |at: usize| today() + id(at).days();
    let action = |at: usize| Action::parse(text(at)).unwrap();
    let nothing = |()| Value::Null;
    match text(0) {
        "open" => change(db, |db| cases::open_case(db, data, id(1), id(2), flag(3), day(4))).map(|case| json!(case.id)),
        "act" => change(db, |db| cases::act(db, data, id(1), action(2), day(3))).map(nothing),
        "details" => {
            let chosen: Vec<i64> = step[2].as_array().unwrap().iter().map(|id| id.as_i64().unwrap()).collect();
            change(db, |db| cases::send_details(db, data, id(1), &chosen, day(3))).map(nothing)
        }
        "approve" => {
            let seen = if flag(2) { sending::fingerprint(db, &Draft::get(db, id(1))?)? } else { "stale".to_owned() };
            let delivery = match text(4) {
                "sent" => sending::Delivery::Sent,
                "not_sent" => sending::Delivery::NotSent,
                _ => sending::Delivery::Unknown,
            };
            let mut others = Vec::new();
            let done = sending::approve(db, id(1), &seen, day(3), |db, email| {
                assert_eq!(email.draft().status.as_str(), "approved");
                assert!(db.is_autocommit(), "sent inside a transaction");
                others.push(step[5].as_array().map_or(Value::Null, |step| run(db, data, step)));
                delivery
            });
            let done = match done {
                Ok(draft) => json!(draft.status),
                Err(error) if others.is_empty() => return Err(error),
                Err(error) => json!(error.to_string()),
            };
            others.insert(0, done);
            Ok(Value::Array(others))
        }
        "mark_sent" => change(db, |db| sending::mark_sent(db, id(1), day(2))).map(nothing),
        "was_not_sent" => change(db, |db| sending::was_not_sent(db, id(1))).map(nothing),
        "discard" => change(db, |db| sending::discard(db, id(1), day(2))).map(nothing),
        "edit" => {
            let case = Case::get(db, Draft::get(db, id(1))?.case_id)?;
            let subject_line = text(2).replace("{ref}", &case.reference);
            change(db, |db| cases::edit_draft(db, id(1), &subject_line, text(3), day(4))).map(nothing)
        }
        "outcome" => {
            let answer = Answer {
                suppression_confirmed: flag(4),
                exception: text(5),
                with_reasons: flag(6),
                note: text(7),
                reply: None,
            };
            let recorded = change(db, |db| cases::record_outcome(db, id(1), action(2), day(3), &answer));
            recorded.map(|event| json!(event.id))
        }
        "stop" => change(db, |db| cases::stop(db, id(1), text(2), day(3))).map(nothing),
        "lodged" => change(db, |db| cases::complaint_lodged(db, id(1), day(2))).map(|_| Value::Null),
        "portal" => change(db, |db| cases::hand_over_to_portal(db, id(1), text(2), day(3))).map(nothing),
        "authority" => {
            change(db, |db| cases::authority_letter(db, data, id(1), text(2), day(3))).map(|event| json!(event))
        }
        "take_back" => cases::take_back(db, data, id(1)).map(nothing),
        "override" => change(db, |db| rechecks::set_override(db, id(1), text(2))).map(nothing),
        "early" => change(db, |db| rechecks::early(db, data, id(1), text(2), day(3))).map(nothing),
        "overdue_job" => Ok(json!(jobs::mark_overdue(db, data, today())?)),
        "recheck_job" => Ok(json!(jobs::prepare_due_rechecks(db, data, today())?)),
        "withdraw" => subjects::withdraw_consent(db, &Subject::get(db, id(1))?).map(nothing),
        _ => {
            meanwhile(db, data, step)?;
            Ok(Value::Null)
        }
    }
}

/// What others do to a household.
fn meanwhile(db: &mut Connection, data: &Path, step: &[Value]) -> rusqlite::Result<()> {
    let id = step[1].as_i64().unwrap();
    match step[0].as_str().unwrap() {
        "organization" => {
            let mut organization = Organization::get(db, id)?;
            set_fields(&mut organization, step[2].as_object().unwrap());
            organization.save(db)?;
        }
        "move" => {
            db.execute("UPDATE cases_case SET organization_id = ?2 WHERE id = ?1", params![id, step[2].as_i64()])?;
        }
        "mailbox" => {
            db.execute("UPDATE subjects_mailbox SET mode = ?2 WHERE id = ?1", params![id, step[2].as_str()])?;
        }
        "consent" => subjects::record_consent(db, &Subject::get(db, id)?, "subject")?,
        "reply" => {
            let confirmed = step[2].as_bool().unwrap();
            let subject = Case::get(db, id)?.subject_id;
            let count: i64 = db.query_row("SELECT COUNT(*) FROM cases_reply", [], |row| row.get(0))?;
            let latest = Event::first(db, "WHERE case_id = ?1 ORDER BY id DESC", [id])?.unwrap().id;
            db.execute(
                "INSERT INTO cases_reply VALUES (NULL, 'reply', 'mbox', '', ?1, '', '', '', 0, ?2, '', '', '', '', '', \
                 '', '', '', '', NULL, NULL, ?3, ?2, ?4, ?5, ?6, NULL, ?7)",
                params![
                    format!("k{}", count + 1),
                    now(),
                    if confirmed { "confirmed" } else { "to_confirm" },
                    confirmed.then(now),
                    id,
                    confirmed.then_some(latest),
                    subject
                ],
            )?;
        }
        "read" => {
            db.execute(
                "UPDATE cases_reply SET status = 'dismissed' WHERE case_id = ?1 AND status = 'to_confirm'",
                [id],
            )?;
        }
        "mail" => {
            let case = Case::get(db, id)?;
            db.execute(
                "INSERT INTO mail_discovery (last_seen, email_count, evidence, strongest_subject, status, updated_at, \
                 organization_id, subject_id) VALUES (?1, 1, 'none', '', 'new', ?1, ?2, ?3) \
                 ON CONFLICT (subject_id, organization_id) DO UPDATE SET last_seen = ?1",
                params![now(), case.organization_id, case.subject_id],
            )?;
        }
        "forget" => {
            let subject = Subject::get(db, id)?;
            subjects::delete(db, data, &subject)?;
        }
        other => panic!("unknown step {other}"),
    }
    Ok(())
}

// --- What has to be the same ----------------------------------------------------------------------

fn rows(db: &Connection, query: &str) -> Value {
    let mut query = db.prepare(query).unwrap();
    let names: Vec<String> = query.column_names().map(str::to_owned).collect();
    let read = |row: &rusqlite::Row| {
        let fields = names.iter().enumerate().map(|(at, name)| {
            let value = match row.get_ref(at)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(number) if ["direct_removal", "suppression_confirmed"].contains(&name.as_str()) => {
                    json!(number != 0)
                }
                ValueRef::Integer(number) => json!(number),
                ValueRef::Text(text) if name == "details" => serde_json::from_slice(text).unwrap(),
                ValueRef::Text(text) => json!(std::str::from_utf8(text).unwrap()),
                other => panic!("{other:?}"),
            };
            Ok((name.clone(), value))
        });
        fields.collect::<rusqlite::Result<Map<_, _>>>().map(Value::Object)
    };
    query.query_map([], read).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

fn asks(db: &Connection, data: &Path, case: &Case) -> rusqlite::Result<Value> {
    let events = cases::events(db, case.id)?;
    let (asked, pushed_back) = cases::demands(&events);
    let asked = asked.map(|question| match question {
        Question::IdOrDetails => "id_or_details",
        Question::Clarification => "clarification",
    });
    let organization = Organization::get(db, case.organization_id)?;
    let pending = cases::pending_draft(db, case.id)?;
    let pending = match pending {
        Some(draft) => json!([draft.id, sending::will_send(db, &draft)?, sending::being_sent(&draft)]),
        None => Value::Null,
    };
    let deadline = cases::case_deadline(db, case)?;
    let suggestion = rechecks::suggestion(db, case, today())?;
    let number = |event: Option<Event>| event.map(|event| event.id);
    Ok(json!({
        "actions": cases::available_actions(db, case)?,
        "outcomes": cases::available_outcomes(db, case)?,
        "demands": [asked, pushed_back],
        "reminders": cases::reminders_sent(&events),
        "law": cases::case_law(db, case)?,
        "deadline": deadline.map(|d| [d.due_date, d.overdue_from, d.reminder_due_date, d.paused_since]),
        "intervals": cases::recheck_intervals(case, &organization),
        "take_back": number(cases::can_take_back(db, case.id)?),
        "bounced": cases::bounced_address(db, case)?,
        "suggestion": suggestion.map(|found| json!([found.last_seen, found.answered_on, found.text])),
        "returned": number(rechecks::returned_listing(db, case)?),
        "answered": number(rechecks::answered_recently(db, case, today())?),
        "suggested_details": cases::suggested_details(db, data, case)?,
        "pending": pending,
    }))
}

/// As text without what is random.
fn tidy(db: &Connection, mut text: String) -> String {
    for case in Case::all(db, "", []).unwrap() {
        text = text.replace(&case.reference, &format!("U-case{}", case.id));
    }
    for draft in Draft::all(db, "WHERE message_id != ''", []).unwrap() {
        // Python puts a domain with umlauts into the Message-ID as it is; `outgoing` says "localhost" then.
        let domain = draft.sender.rsplit('@').next().filter(|domain| !domain.is_empty()).unwrap_or("localhost");
        text = text.replace(&draft.message_id, &format!("<draft{}@{domain}>", draft.id));
    }
    text
}

fn state(db: &Connection, data: &Path, case: Option<i64>) -> String {
    let case = case.and_then(|id| Case::first(db, "WHERE id = ?1", [id]).unwrap());
    let mut all = json!({
        "cases": rows(db, "SELECT * FROM cases_case ORDER BY id"),
        "events": rows(db, "SELECT * FROM cases_caseevent ORDER BY id"),
        "drafts": rows(db, "SELECT * FROM cases_draft ORDER BY id"),
        "replies": rows(db, "SELECT id, status, event_id, decided_at FROM cases_reply ORDER BY id"),
        "asks": case.map(|case| asks(db, data, &case).unwrap()),
    });
    all.sort_all_objects();
    tidy(db, all.to_string())
}

/// The Case a step was about.
fn case_touched(db: &Connection, step: &[Value]) -> Option<i64> {
    match step[0].as_str().unwrap() {
        "approve" | "mark_sent" | "was_not_sent" | "discard" | "edit" => {
            Draft::first(db, "WHERE id = ?1", [step[1].as_i64()]).unwrap().map(|draft| draft.case_id)
        }
        "open" => Case::first(db, "ORDER BY id DESC", []).unwrap().map(|case| case.id),
        "organization" | "mailbox" | "withdraw" | "consent" | "overdue_job" | "recheck_job" | "forget" => None,
        _ => step[1].as_i64(),
    }
}

/// A result with its sentences in place of their numbers.
fn in_words(result: &Value, sentences: &[String]) -> Value {
    match result {
        Value::String(number) => json!(sentences[number[1..].parse::<usize>().unwrap()]),
        Value::Array(parts) => parts.iter().map(|part| in_words(part, sentences)).collect(),
        other => other.clone(),
    }
}

fn play(number: usize, story: &Story, sentences: &[String]) {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path();
    let mut db = db::open(&data.join(db::FILE)).unwrap();
    db.pragma_update(None, "synchronous", "OFF").unwrap();
    let mut clock: Timestamp = "2025-01-07T09:00:00Z".parse().unwrap();
    set_clock(Some(clock));
    move_in(&mut db, story);
    let mut before = String::new();
    for (at, step) in story.steps.iter().enumerate() {
        let [minutes, step @ .., result, digest] = step.as_slice() else { panic!("a broken step") };
        clock += SignedDuration::from_mins(minutes.as_i64().unwrap());
        set_clock(Some(clock));
        let found = run(&mut db, data, step);
        let found: Value = serde_json::from_str(&tidy(&db, found.to_string())).unwrap();
        let after = state(&db, data, case_touched(&db, step));
        let same = &hex::encode(&Sha256::digest(&after))[..12] == digest.as_str().unwrap();
        let wanted = in_words(result, sentences);
        assert!(
            same && found == wanted,
            "story {number}, step {at} on {}: {}\n\nPython: {wanted}\nRust:   {found}\n\nThe state {}.\nPython's: \
             python tools/golden/cases.py --show {number} {at}\nRust's:\n{after}\n\nBefore the step:\n{before}",
            clock.strftime("%F %R"),
            json!(step),
            if same { "is the same" } else { "differs" },
        );
        before = after;
    }
    set_clock(None);
}

#[test]
fn every_story_goes_as_in_python() {
    let golden: Golden = serde_json::from_str(include_str!("golden/cases.json")).unwrap();
    let workers = std::thread::available_parallelism().map_or(2, usize::from);
    std::thread::scope(|scope| {
        for worker in 0..workers {
            let golden = &golden;
            scope.spawn(move || {
                for (number, story) in golden.stories.iter().enumerate().skip(worker).step_by(workers) {
                    with_lang(Lang::from_code(&story.lang), || play(number, story, &golden.sentences));
                }
            });
        }
    });
}
