// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The deadline engine against what the Python one answered (`tools/golden/deadlines.py`).

use jiff::{ToSpan, civil::Date};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unlist::{
    deadlines::{Deadline, Event, EventKind, Jurisdiction, compute_deadline},
    hex,
    i18n::{self, Lang, with_lang},
    lifecycle::{Question, Request},
};

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/deadlines.json")).unwrap()
}

/// `S2026-03-02 I2026-03-10`; the letters are in `tools/golden/deadlines.py`.
fn events(words: &str) -> Vec<Event> {
    let event = |word: &str| {
        let kind = match &word[..1] {
            "S" => EventKind::Sent,
            "I" => EventKind::Asked(Question::IdOrDetails),
            "i" => EventKind::Answered(Question::IdOrDetails),
            "C" => EventKind::Asked(Question::Clarification),
            "c" => EventKind::Answered(Question::Clarification),
            "E" => EventKind::ExtensionAnnounced { with_reasons: true },
            "e" => EventKind::ExtensionAnnounced { with_reasons: false },
            "R" => EventKind::ReminderSent,
            other => panic!("no such event: {other}"),
        };
        Event { kind, on: word[1..].parse().unwrap() }
    };
    words.split_whitespace().map(event).collect()
}

fn texts(deadline: &Deadline, like: &Value) -> Value {
    let lines: Vec<&str> = deadline.steps.iter().map(|step| step.text.as_str()).collect();
    if like.is_array() { json!(lines) } else { json!(hex::encode(&Sha256::digest(lines.join("\n")))[..16]) }
}

#[test]
fn every_recorded_request_has_the_same_deadline() {
    let golden = golden();
    let cases = golden["cases"].as_array().unwrap();
    assert!(cases.len() > 4000);
    // Recorded again after a rule was changed on purpose, as in tests/common/record.rs.
    let mut new = std::env::var_os("UNLIST_RECORD").map(|_| golden.clone());
    let mut changed = Vec::new();
    for (number, case) in cases.iter().enumerate() {
        let law = Jurisdiction::parse(case[0].as_str().unwrap()).unwrap();
        let request = Request::parse(case[2].as_str().unwrap()).unwrap();
        let events = events(case[3].as_str().unwrap());
        let compute = || compute_deadline(law, case[1].as_str(), request, &events);
        let wanted = &case[4];
        let (Some(found), Some(german)) = (compute(), with_lang(Lang::De, compute)) else {
            assert_eq!(*wanted, Value::Null, "{case}");
            continue;
        };
        let extensions = found.extensions.iter().map(|decision| match decision {
            Ok(()) => "counts",
            Err(ignored) => ignored.as_str(),
        });
        let steps = found.steps.iter().map(|step| format!("{}{}", step.on, if step.moves_deadline { "!" } else { "" }));
        let day = |day: Option<Date>| day.map(|day| day.to_string());
        let answer = json!([
            found.jurisdiction.as_str(),
            found.country,
            found.holidays_known,
            day(found.due_date),
            day(found.overdue_from),
            day(found.reminder_due_date),
            day(found.paused_since),
            found.extended,
            extensions.collect::<Vec<_>>(),
            steps.collect::<Vec<_>>().join(" "),
            texts(&found, &wanted[10]),
            texts(&german, &wanted[11]),
        ]);
        if let Some(new) = &mut new {
            changed.extend((answer != *wanted).then_some(number));
            new["cases"][number][4] = answer;
            continue;
        }
        assert_eq!(answer, *wanted, "{} {} {} {}\n{found:#?}", case[0], case[1], case[2], case[3]);
    }
    if let Some(new) = new {
        println!("{} cases changed: {changed:?}", changed.len());
        std::fs::write("tests/golden/deadlines.json", new.to_string()).unwrap();
    }
}

#[test]
fn every_day_of_sixteen_years_in_every_country() {
    let golden = golden();
    let first: Date = golden["first_day"].as_str().unwrap().parse().unwrap();
    let countries = golden["days"].as_object().unwrap();
    assert_eq!(countries.len(), 18); // 17 with holidays, and "unknown"
    std::thread::scope(|threads| {
        for (country, letters) in countries {
            threads.spawn(move || {
                for (letter, on) in letters.as_str().unwrap().bytes().zip(first.series(1.day())) {
                    let sent = [Event { kind: EventKind::Sent, on }];
                    let found = compute_deadline(Jurisdiction::Eu, Some(country), Request::Access, &sent).unwrap();
                    let wanted = on + (i64::from(letter - b'A') + 28).days();
                    assert_eq!(found.due_date, Some(wanted), "{country}, sent {on}");
                }
            });
        }
    });
}

#[test]
fn the_ends_of_the_calendar_do_not_panic() {
    for law in Jurisdiction::ALL {
        for country in [None, Some("SE"), Some("GB")] {
            for (sent, later) in [(Date::MIN, Date::MAX), (Date::MIN, Date::MIN), (Date::MAX, Date::MAX)] {
                for kind in "IiCcEeR".chars() {
                    let words = format!("S{sent} {kind}{later} i{later} C{later} c{later} R{later}");
                    let found = compute_deadline(*law, country, Request::Access, &events(&words)).unwrap();
                    assert!(found.due_date.is_some());
                }
            }
        }
    }
}

#[test]
fn every_holiday_and_country_has_a_german_name() {
    let file: Value = serde_json::from_str(include_str!("../unlist/cases/data/holidays.json")).unwrap();
    for country in file["countries"].as_object().unwrap().values() {
        for named in country["holidays"].as_array().unwrap().iter().chain([country]) {
            let name = named["name"].as_str().unwrap();
            assert!(i18n::catalogue().contains_key(&(String::new(), name.to_owned())), "{name}");
        }
    }
}
