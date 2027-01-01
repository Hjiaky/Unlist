// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Re-checks (spec section 8): a resting Case asks again with a fresh Access Request.
//!
//! - `jobs::prepare_due_rechecks` drafts the fresh Access Request of every resting Case whose date has
//!   come. The draft waits for approval; nothing is sent.
//! - The intervals are `lifecycle::recheck_intervals`, overridable per Organization or Case.
//!   `set_override` moves the date of a resting Case.
//! - Never earlier than the interval, unless the Operator asks with a reason (`early`). The same holds
//!   for a Case reopened soon after an answer. An incomplete answer is not a re-check: it is followed
//!   up with a reply asking for the rest.
//! - `suggestion`: mail from the Organization newer than its "nothing held" or "removed" answer
//!   suggests an early re-check. It only suggests; the Operator decides.
//! - `returned_listing`: a Listing found at a Broker that had confirmed a Suppression Record. The rules
//!   then also offer a Complaint draft.

use std::path::Path;

use jiff::civil::Date;
use rusqlite::{Connection, Transaction, params};
use serde_json::json;

use super::{
    CaseError, EventKind, add_note, add_to_event, history, one_line, plus_days, refuse,
    steps::{Letter, draft_step, save, step, stop},
};
use crate::{
    i18n::{self, Style, Text, today, tr},
    lifecycle::{Action, Given, OTHER_RECHECK_DAYS, State},
    model::{Case, Discovery, Event, Organization, Record, Subject},
    subjects::require_consent,
};

const NO_RECHECK: &str = "no re-check: the re-check setting is “close”";

/// An answer that puts a Case to rest.
fn rests(event: &Event) -> bool {
    [EventKind::NothingHeld, EventKind::Removed, EventKind::RefusalAccepted].iter().any(|kind| event.is(*kind))
}

/// The answer that put a resting Case to rest; `None` if the Case is not resting.
pub fn resting_event(db: &Connection, case: &Case) -> rusqlite::Result<Option<Event>> {
    if case.state != State::Resting {
        return Ok(None);
    }
    let resting = |event: &Event| rests(event) && event.details["state"] == State::Resting.as_str();
    Ok(history::events(db, case.id)?.into_iter().rfind(resting))
}

/// Days from the resting event to the re-check, by the Case's current intervals; `None` closes.
fn interval_for(db: &Connection, case: &Case, event: &Event) -> rusqlite::Result<Option<i64>> {
    let organization = Organization::get(db, case.organization_id)?;
    let (after_nothing, after_removed) = history::recheck_intervals(case, &organization);
    Ok(if event.is(EventKind::NothingHeld) { after_nothing } else { after_removed })
}

/// Give a Case that came back to rest its next re-check date, so it is not forgotten: the planned date
/// if it is still ahead (an early re-check was discarded), else one interval from now (a due one was).
pub(super) fn plan_again(db: &Transaction, case: i64, on: Date) -> Result<(), CaseError> {
    let mut case = Case::get(db, case)?;
    let Some(event) = resting_event(db, &case)?.filter(|_| case.recheck_on.is_none()) else { return Ok(()) };
    let Some(days) = interval_for(db, &case, &event)? else { return stop(db, case.id, NO_RECHECK, on) };
    let planned = plus_days(event.occurred_on, days);
    case.recheck_on = Some(if planned > on { planned } else { plus_days(on, days) });
    Ok(save(db, &case)?)
}

/// Days between re-checks for this Case, `close`, or empty for the Organization's default.
///
/// For a resting Case the date is worked out again from the day it came to rest; with no re-check left,
/// the Case closes.
pub fn set_override(db: &Transaction, case: i64, value: &str) -> Result<(), CaseError> {
    let value = value.trim().to_lowercase();
    let days = (1..=5).contains(&value.len()) && !value.starts_with('0') && value.bytes().all(|b| b.is_ascii_digit());
    if !(days || value.is_empty() || value == "close") {
        return refuse("Enter a number of days, “close”, or leave it empty for the default.", &[]);
    }
    let mut case = Case::get(db, case)?;
    case.recheck_override = value;
    save(db, &case)?;
    let Some(event) = resting_event(db, &case)? else { return Ok(()) };
    let Some(days) = interval_for(db, &case, &event)? else { return stop(db, case.id, NO_RECHECK, today()) };
    let new = plus_days(event.occurred_on, days);
    let old = case.recheck_on.replace(new);
    if old == Some(new) {
        return Ok(());
    }
    save(db, &case)?;
    let text = match old {
        Some(old) => Text::new("Re-check setting changed: the re-check moves from {old} to {new}.").with("old", old),
        None => Text::new("Re-check setting changed: the re-check moves to {new}."),
    };
    add_note(db, case.id, text.with("new", new), today(), json!({"recheck_on": new}))?;
    Ok(())
}

/// For a reopened Case: the answer whose re-check interval has not passed yet.
///
/// Where the interval is "none", the ordinary 365 days count: a second Access Request soon after an
/// answer may be called excessive (Art. 12(5) GDPR).
pub fn answered_recently(db: &Connection, case: &Case, on: Date) -> rusqlite::Result<Option<Event>> {
    if case.state != State::Found {
        return Ok(None);
    }
    let Some(answer) = history::events(db, case.id)?.into_iter().rfind(rests) else { return Ok(None) };
    let days = interval_for(db, case, &answer)?.unwrap_or(OTHER_RECHECK_DAYS);
    Ok(Some(answer).filter(|answer| on < plus_days(answer.occurred_on, days)))
}

/// Draft the Case's request (Access, or Removal for direct removal) when nothing is in flight.
///
/// Soon after an answer (`answered_recently`) it needs a reason, like an early re-check.
pub(super) fn prepare_request(
    db: &Transaction,
    data: &Path,
    case: i64,
    reason: &str,
    on: Date,
) -> Result<(), CaseError> {
    let reason = one_line(reason);
    let recent = answered_recently(db, &Case::get(db, case)?, on)?;
    if let Some(answer) = recent.as_ref().filter(|_| reason.is_empty()) {
        return refuse(
            "The Organization answered on {date}. Asking again so soon needs a reason (use “Early re-check” on the \
             Case page).",
            &[("date", &i18n::show(answer.occurred_on, Style::Weekday))],
        );
    }
    draft_step(db, case, Action::PrepareRequest, on, &Letter { data, details: &[] })?;
    if recent.is_some() {
        let text = Text::new("Asked again early, by the Operator: {reason}").with("reason", reason);
        add_note(db, case, text, on, json!({"early": true}))?;
    }
    Ok(())
}

/// For a resting Case: draft the fresh Access Request of a re-check.
///
/// Never before `recheck_on`, unless the Operator asks with a `reason`, which the history keeps.
pub(super) fn prepare(db: &Transaction, data: &Path, case: i64, reason: &str, on: Date) -> Result<(), CaseError> {
    let (case, reason) = (Case::get(db, case)?, one_line(reason));
    let early = case.state == State::Resting && case.recheck_on.is_none_or(|due| on < due);
    if early && reason.is_empty() {
        return match case.recheck_on {
            Some(due) => refuse(
                "Too early: the re-check is on {date}. A fresh Access Request before then needs a reason (use “Early \
                 re-check” on the Case page).",
                &[("date", &i18n::show(due, Style::Weekday))],
            ),
            None => refuse(
                "Too early: the re-check is not planned. A fresh Access Request before then needs a reason (use \
                 “Early re-check” on the Case page).",
                &[],
            ),
        };
    }
    require_consent(db, &Subject::get(db, case.subject_id)?)?;
    let letter = Letter { data, details: &[] };
    let event = step(db, case.id, Action::RecheckDue, on, Given::default(), json!({}), Some(&letter))?;
    if early {
        let text = Text::new("Early re-check, asked by the Operator: {reason}").with("reason", reason.as_str());
        add_to_event(db, event, &[text], json!({"early": true, "reason": reason}))?;
    }
    Ok(())
}

/// The Operator asks for a re-check before its date, with a reason.
pub fn early(db: &Transaction, data: &Path, case: i64, reason: &str, on: Date) -> Result<(), CaseError> {
    if one_line(reason).is_empty() {
        return refuse("Say why the re-check should come early.", &[]);
    }
    if Case::get(db, case)?.state == State::Found {
        return prepare_request(db, data, case, reason, on);
    }
    prepare(db, data, case, reason, on)
}

/// New mail from an Organization whose Case rests.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Suggestion {
    pub last_seen: Date,
    pub answered_on: Date,
    pub text: String,
}

/// Mail from the Organization newer than the answer that put the Case to rest, if any.
pub fn suggestion(db: &Connection, case: &Case, today: Date) -> rusqlite::Result<Option<Suggestion>> {
    let Some(event) = resting_event(db, case)?.filter(|_| case.recheck_on.is_none_or(|due| due > today)) else {
        return Ok(None);
    };
    let from = params![case.subject_id, case.organization_id];
    let discovery = Discovery::first(db, "WHERE subject_id = ?1 AND organization_id = ?2", from)?;
    let last_seen = discovery.and_then(|found| found.last_seen).map(i18n::local_date);
    Ok(last_seen.filter(|seen| *seen > event.occurred_on).map(|last_seen| Suggestion {
        last_seen,
        answered_on: event.occurred_on,
        text: tr(if event.is(EventKind::NothingHeld) {
            "New mail from this Organization since it said it holds nothing. Re-check early?"
        } else if event.is(EventKind::Removed) {
            "New mail from this Organization since it said it removed the Subject's data. Re-check early?"
        } else {
            "New mail from this Organization since it said it removed part of the Subject's data. Re-check early?"
        }),
    }))
}

/// For a Listing found after a confirmed Suppression Record: that confirmation.
pub fn returned_listing(db: &Connection, case: &Case) -> rusqlite::Result<Option<Event>> {
    if case.state != State::ListingFound {
        return Ok(None);
    }
    Event::first(db, "WHERE case_id = ?1 AND suppression_confirmed ORDER BY occurred_on DESC, id DESC", [case.id])
}
