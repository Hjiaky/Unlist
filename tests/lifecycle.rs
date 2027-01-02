// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The rules of a Case against what the Python ones answered (`tools/golden/lifecycle.py`).

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use unlist::{
    i18n::{Lang, add_said, read_said, with_lang},
    lifecycle::{
        Action, CaseState, DraftKind, Given, Pending, Question, Request, State, allowed, recheck_intervals, transition,
    },
};

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/lifecycle.json")).unwrap()
}

/// A text in both languages, as the examples have it.
fn both(text: impl Fn() -> String) -> Value {
    json!([text(), with_lang(Lang::De, &text)])
}

fn read_case(fields: &Value) -> CaseState {
    let state = |at: usize| fields[at].as_str().map(|word| State::parse(word).unwrap());
    let request = |at: usize| fields[at].as_str().map(|word| Request::parse(word).unwrap());
    let kind = |at: usize| fields[at].as_str().map(|word| DraftKind::parse(word).unwrap());
    let flag = |at: usize| fields[at].as_bool().unwrap();
    CaseState {
        state: state(0).unwrap(),
        request: request(1),
        draft: kind(2).zip(state(3)).map(|(kind, back)| Pending { kind, back }),
        reminders: fields[4].as_u64().unwrap().try_into().unwrap(),
        broker: flag(5),
        direct_removal: flag(6),
        recheck_after_nothing: fields[7].as_i64(),
        recheck_after_removed: fields[8].as_i64(),
        result: fields[9].as_str().unwrap().to_owned(),
        suppression_record: flag(10),
        asked: fields[11].as_str().map(|word| match word {
            "id_or_details" => Question::IdOrDetails,
            "clarification" => Question::Clarification,
            other => panic!("no such question: {other}"),
        }),
        pushed_back: flag(12),
        last_sent: kind(13),
        stopped_in: state(14),
        stopped_request: request(15),
    }
}

fn write_case(case: &CaseState) -> Value {
    json!([
        case.state.as_str(),
        case.request.map(Request::as_str),
        case.draft.map(|draft| draft.kind.as_str()),
        case.draft.map(|draft| draft.back.as_str()),
        case.reminders,
        case.broker,
        case.direct_removal,
        case.recheck_after_nothing,
        case.recheck_after_removed,
        case.result,
        case.suppression_record,
        case.asked.map(|asked| match asked {
            Question::IdOrDetails => "id_or_details",
            Question::Clarification => "clarification",
        }),
        case.pushed_back,
        case.last_sent.map(DraftKind::as_str),
        case.stopped_in.map(State::as_str),
        case.stopped_request.map(Request::as_str),
    ])
}

#[test]
fn every_recorded_step_does_the_same() {
    let golden = golden();
    let fields: Vec<&str> = golden["fields"].as_array().unwrap().iter().map(|name| name.as_str().unwrap()).collect();
    let words: Vec<&str> = golden["actions"].as_array().unwrap().iter().map(|word| word.as_str().unwrap()).collect();
    assert_eq!(words, Action::ALL.iter().map(|action| action.as_str()).collect::<Vec<_>>());
    let cases = golden["cases"].as_array().unwrap();
    assert!(cases.len() >= 4000);
    // Recorded again after a rule was changed on purpose, as in tests/common/record.rs.
    let mut new = std::env::var_os("UNLIST_RECORD").map(|_| golden.clone());
    let mut changed = 0;
    for (number, example) in cases.iter().enumerate() {
        let (before, flags) = (&example[0], &example[1]);
        let case = read_case(before);
        let given = Given {
            live: flags[0].as_bool().unwrap(),
            sent: flags[1].as_bool().unwrap(),
            suppression_confirmed: flags[2].as_bool().unwrap(),
            reason: flags[3].as_str().unwrap(),
        };
        for (at, action) in Action::ALL.iter().enumerate() {
            let wanted = &golden["outcomes"][example[2][at].as_u64().unwrap() as usize];
            let take = || transition(&case, *action, given);
            let found = match take() {
                // Python failed with an exception where a draft is due but there is none; here it is an error.
                Err(_) if wanted.is_null() => Value::Null,
                Err(_) => json!({"error": both(|| take().unwrap_err())}),
                Ok(found) => {
                    let after = write_case(&found.case);
                    let changed = fields.iter().enumerate().filter(|(field, _)| after[field] != before[field]);
                    let mut details = Map::new();
                    add_said(&mut details, &found.messages);
                    json!({
                        "changed": changed.map(|(field, name)| (*name, &after[field])).collect::<BTreeMap<_, _>>(),
                        "said": details["said"],
                        "text": both(|| read_said(&details)),
                        "new_draft": found.new_draft.map(DraftKind::as_str),
                        "discarded_draft": found.discarded_draft.map(DraftKind::as_str),
                        "recheck_in_days": found.recheck_in_days,
                    })
                }
            };
            if let Some(new) = &mut new {
                let outcomes = new["outcomes"].as_array_mut().unwrap();
                let known = outcomes.iter().position(|outcome| *outcome == found).unwrap_or_else(|| {
                    outcomes.push(found);
                    outcomes.len() - 1
                });
                changed += usize::from(json!(known) != example[2][at]);
                new["cases"][number][2][at] = json!(known);
                continue;
            }
            assert_eq!(found, *wanted, "{action}: {case:?}");
        }
    }
    if let Some(new) = new {
        println!("{changed} steps changed");
        std::fs::write("tests/golden/lifecycle.json", new.to_string()).unwrap();
    }
}

#[test]
fn labels_and_intervals_are_the_same() {
    let golden = golden();
    for state in State::ALL {
        let found = json!([both(|| state.label()), both(|| state.text()), both(|| state.next_actor("Ada", "Björn"))]);
        assert_eq!(found, golden["states"][state.as_str()]);
        assert_eq!(state.label_en(), found[0][0]);
    }
    for kind in DraftKind::ALL {
        assert_eq!(both(|| kind.name()), golden["drafts"][kind.as_str()]);
    }
    let labels = golden["labels"].as_object().unwrap();
    assert_eq!(labels.len(), 22);
    for (word, label) in labels {
        assert_eq!(both(|| Action::parse(word).unwrap().label()), *label);
    }
    assert_eq!(json!(Action::OUTCOMES.map(Action::as_str)), golden["outcome_actions"]);
    for example in golden["recheck_intervals"].as_array().unwrap() {
        let found = recheck_intervals(example[0].as_bool().unwrap(), example[1].as_i64(), example[2].as_str().unwrap());
        assert_eq!(json!([found.0, found.1]), example[3], "{example}");
    }
}

#[test]
fn a_gentle_case_from_the_request_to_the_complaint() {
    let (nothing, removed) = recheck_intervals(false, None, "");
    let mut case = read_case(&json!([
        "found", null, null, null, 0, false, false, nothing, removed, "", false, null, false, null, null, null
    ]));
    let mut take = |action| {
        let found = transition(&case, action, Given::default());
        if let Ok(found) = &found {
            case = found.case.clone();
        }
        (case.state, found.is_ok(), allowed(&case, &[Action::SendReminder, Action::DraftComplaint]))
    };
    for (action, state) in [
        (Action::PrepareRequest, State::AwaitingApproval),
        (Action::Approve, State::HandedOver),
        (Action::MarkSent, State::Waiting),
        (Action::MarkOverdue, State::Overdue),
    ] {
        assert_eq!(
            take(action),
            (state, true, vec![Action::SendReminder][usize::from(state != State::Overdue)..].into())
        );
    }
    assert!(!take(Action::DraftComplaint).1); // a reminder comes first
    for action in [Action::SendReminder, Action::Approve, Action::MarkSent, Action::MarkOverdue] {
        assert!(take(action).1);
    }
    assert_eq!(take(Action::DraftComplaint).0, State::ComplaintDraft);
}
