// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The steps of a Case, apart from sending (`sending`) and re-checks (`rechecks`).

use std::path::Path;

use jiff::civil::Date;
use rusqlite::{Connection, Transaction, params};
use serde_json::{Value, json};

use super::{
    CaseError, EventKind, PORTAL_STATES, add_note, add_to_event, change, drafting, history, plus_days, rechecks,
    record, refuse, sending,
};
use crate::{
    complaints,
    deadlines::{self, Deadline},
    i18n::{self, Style, Text, now, today},
    lifecycle::{Action, Given, Request, State, transition},
    model::{Case, Draft, DraftStatus, Event, Record, Subject},
    storage,
    subjects::require_consent,
};

/// What a step needs to prepare a letter.
pub(super) struct Letter<'a> {
    /// The data folder: it may hold the Operator's own versions.
    pub data: &'a Path,
    /// For a details reply: what it gives. Empty: it says that the request covers all data.
    pub details: &'a [String],
}

pub(super) fn save(db: &Transaction, case: &Case) -> rusqlite::Result<()> {
    db.prepare_cached(
        "UPDATE cases_case SET state = ?2, request = ?3, result = ?4, recheck_override = ?5, recheck_on = ?6, \
         due_date = ?7, overdue_from = ?8, updated_at = ?9 WHERE id = ?1",
    )?
    .execute(params![
        case.id,
        case.state,
        case.request,
        case.result,
        case.recheck_override,
        case.recheck_on,
        case.due_date,
        case.overdue_from,
        now()
    ])?;
    Ok(())
}

/// Work the stored `due_date` and `overdue_from` out again from the events.
pub(super) fn refresh_deadline(db: &Transaction, case: &mut Case) -> rusqlite::Result<Option<Deadline>> {
    let events = history::events(db, case.id)?;
    let deadline = history::deadline_with(db, case, &events, None)?;
    let running = deadline.as_ref().filter(|_| case.state.has_clock());
    case.due_date = running.and_then(|deadline| deadline.due_date);
    case.overdue_from = running.and_then(|deadline| history::overdue_from(deadline, &events));
    save(db, case)?;
    Ok(deadline)
}

/// What `take_back` restores.
fn snapshot(db: &Connection, case: &Case) -> rusqlite::Result<Value> {
    let pending = history::pending_draft(db, case.id)?;
    Ok(json!({
        "state": case.state,
        "request": case.request,
        "result": case.result,
        "recheck_on": case.recheck_on,
        "draft": pending.as_ref().map(|draft| draft.id),
        "draft_status": pending.as_ref().map(|draft| draft.status),
    }))
}

/// Check and apply one step; returns the number of its event. Every change of a Case's state goes
/// through here. `letter` is for the steps that prepare one.
pub(super) fn step(
    db: &Transaction,
    case: i64,
    action: Action,
    on: Date,
    given: Given,
    mut details: Value,
    letter: Option<&Letter>,
) -> Result<i64, CaseError> {
    let mut case = Case::get(db, case)?;
    let before = history::case_state(db, &case)?;
    let mut next = transition(&before, action, given).map_err(CaseError::Say)?;
    if Action::OUTCOMES.contains(&action) || (action == Action::MarkSent && !given.sent) {
        details["before"] = snapshot(db, &case)?;
    }
    if next.discarded_draft.is_some() && action != Action::Discard {
        next.messages.extend(history::pending_draft(db, case.id)?.and_then(|draft| sending::may_have_left(&draft)));
    }
    if next.discarded_draft.is_some() {
        db.execute(
            "UPDATE cases_draft SET status = 'discarded' WHERE case_id = ?1 \
             AND status IN ('awaiting_approval', 'approved', 'handed_over')",
            [case.id],
        )?;
    }
    let after = next.case;
    case.state = after.state;
    case.request = after.request.map_or("", Request::as_str).to_owned();
    case.result = after.result;
    if let Some(days) = next.recheck_in_days {
        case.recheck_on = Some(plus_days(on, days));
    } else if after.state != State::Resting {
        case.recheck_on = None;
    }
    save(db, &case)?;
    if let Some(kind) = next.new_draft {
        let letter = letter.expect("a step that prepares a letter is given what it needs");
        let again = if action == Action::FixContact { bounced_follow_up(db, case.id)? } else { None };
        details["draft"] = json!(drafting::create(db, &case, kind, before.state, letter, again)?);
        details["draft_kind"] = json!(kind);
    }
    if let Some(was) = after.stopped_in.filter(|_| after.state == State::Closed) {
        details["was"] = json!(was);
        details["was_request"] = json!(after.stopped_request.map_or("", Request::as_str));
    }
    let event = record(db, &case, EventKind::of(action), on, &next.messages, details)?;
    refresh_deadline(db, &mut case)?;
    Ok(event)
}

/// What bounced, if it was not a request: a new request is written afresh.
fn bounced_follow_up(db: &Connection, case: i64) -> rusqlite::Result<Option<Draft>> {
    let Some(sent) = history::last_sent(db, case)? else { return Ok(None) };
    Ok(drafting::draft_of(db, &sent)?.filter(|draft| draft.kind.request().is_none()))
}

fn consent_for(db: &Connection, case: i64) -> Result<(), CaseError> {
    require_consent(db, &Subject::get(db, Case::get(db, case)?.subject_id)?)
}

/// A step that prepares a letter.
pub(super) fn draft_step(
    db: &Transaction,
    case: i64,
    action: Action,
    on: Date,
    letter: &Letter,
) -> Result<(), CaseError> {
    consent_for(db, case)?;
    step(db, case, action, on, Given::default(), json!({}), Some(letter))?;
    Ok(())
}

/// Take one of the steps that need nothing but the day: the buttons on the page of a Case.
///
/// Others have their own functions: `send_details`, `sending::approve` and the rest of a draft's way,
/// `record_outcome`, `complaint_lodged`, `stop` with a reason.
pub fn act(db: &Transaction, data: &Path, case: i64, action: Action, on: Date) -> Result<(), CaseError> {
    match action {
        Action::PrepareRequest => rechecks::prepare_request(db, data, case, "", on),
        Action::RequestRemoval | Action::AskReconsider | Action::PushBack | Action::SendId | Action::FixContact => {
            draft_step(db, case, action, on, &Letter { data, details: &[] })
        }
        Action::SendReminder => {
            history::read_first(db, &Case::get(db, case)?)?;
            draft_step(db, case, action, on, &Letter { data, details: &[] })
        }
        Action::DraftComplaint => draft_complaint(db, data, case, on),
        Action::KeepListing | Action::AcceptRefusal => {
            step(db, case, action, on, Given::default(), json!({}), None).map(drop)
        }
        Action::Reopen => {
            consent_for(db, case)?;
            step(db, case, action, on, Given::default(), json!({}), None).map(drop)
        }
        Action::Stop => stop(db, case, "", on),
        _ => refuse("Not possible now.", &[]),
    }
}

/// Move to "Complaint draft": after overdue plus a reminder, after a refusal, after an ID demand
/// repeated despite a pushback, or after a returned Listing (a Suppression Record was confirmed).
fn draft_complaint(db: &Transaction, data: &Path, case: i64, on: Date) -> Result<(), CaseError> {
    history::read_first(db, &Case::get(db, case)?)?;
    consent_for(db, case)?;
    let event = step(db, case, Action::DraftComplaint, on, Given::default(), json!({}), None)?;
    complaints::on_drafted(db, data, case, event)
}

/// The Subject lodged the Complaint. Returns the event's number.
pub fn complaint_lodged(db: &Transaction, case: i64, on: Date) -> Result<i64, CaseError> {
    step(db, case, Action::ComplaintLodged, on, Given::default(), json!({}), None)
}

/// Close the Case and discard any pending draft. `reason` is in English; empty means by choice.
pub fn stop(db: &Transaction, case: i64, reason: &str, on: Date) -> Result<(), CaseError> {
    let given = Given { reason, ..Given::default() };
    step(db, case, Action::Stop, on, given, json!({"reason": reason}), None).map(drop)
}

/// Close every Case of a Subject that is not closed yet, and drop its drafts. Resting ones too: a
/// re-check would act in the Subject's name.
pub fn stop_all(db: &Transaction, subject: i64, reason: &str) -> Result<(), CaseError> {
    for case in
        Case::all(db, "WHERE subject_id = ?1 AND state != 'closed' ORDER BY updated_at DESC, id DESC", [subject])?
    {
        stop(db, case.id, reason, today())?;
    }
    Ok(())
}

// --- Answers -------------------------------------------------------------------------------------

/// What came with an answer. Each outcome takes what concerns it, and leaves the rest.
#[derive(Clone, Copy, Default, Debug)]
pub struct Answer<'a> {
    /// Removed: the Broker confirmed a Suppression Record.
    pub suppression_confirmed: bool,
    /// Refused: the exception the Organization cites.
    pub exception: &'a str,
    /// An extension: the notice gives reasons.
    pub with_reasons: bool,
    pub note: &'a str,
    /// The number of the reply that said it.
    pub reply: Option<i64>,
}

/// Record an answer from the Organization, or a bounce: one of `Action::OUTCOMES`.
///
/// A refusal to record it (`CaseError::Say`) comes before anything is written, so the caller's
/// transaction can go on.
pub fn record_outcome(
    db: &Transaction,
    case: i64,
    outcome: Action,
    on: Date,
    answer: &Answer,
) -> Result<Event, CaseError> {
    if !Action::OUTCOMES.contains(&outcome) {
        return refuse("No answer from the Organization can be recorded in this state.", &[]);
    }
    let case = Case::get(db, case)?;
    check_answer_day(db, &case, outcome, on)?;
    let mut details = json!({});
    if !answer.note.is_empty() {
        details["note"] = json!(answer.note);
    }
    if let Some(reply) = answer.reply {
        details["reply"] = json!(reply);
    }
    // It may be recorded after a later one.
    let earlier = history::extensions_until(db, case.id, on)?;
    if outcome == Action::ExtensionAnnounced {
        details["with_reasons"] = json!(answer.with_reasons);
        if is_overdue(db, &case)? && !extension_counts(db, &case, on, answer.with_reasons, earlier)? {
            details["before"] = snapshot(db, &case)?;
            let text = "The Organization announced an extension. It does not count, so the Case stays overdue.";
            let event = record(db, &case, EventKind::ExtensionAnnounced, on, &[Text::new(text)], details)?;
            return Ok(Event::get(db, event)?);
        }
    }
    let given = Given { suppression_confirmed: answer.suppression_confirmed, ..Given::default() };
    let event = step(db, case.id, outcome, on, given, details, None)?;
    match outcome {
        Action::Removed => {
            let values = params![event, answer.suppression_confirmed];
            db.execute("UPDATE cases_caseevent SET suppression_confirmed = ?2 WHERE id = ?1", values)?;
        }
        Action::Refused => {
            let values = params![event, answer.exception.trim()];
            db.execute("UPDATE cases_caseevent SET exception_text = ?2 WHERE id = ?1", values)?;
        }
        Action::ExtensionAnnounced => {
            let deadline = history::case_deadline(db, &case)?;
            match deadline.as_ref().and_then(|deadline| deadline.extensions.get(earlier)) {
                Some(Ok(())) => {
                    let day = deadline.as_ref().and_then(|deadline| deadline.due_date);
                    let text = day.map(|day| Text::new("It counts: the deadline is now {date}.").with("date", day));
                    add_to_event(db, event, text.as_slice(), json!({"extension": "accepted"}))?;
                }
                Some(Err(why)) => {
                    let text = Text::new("It does not count, so the deadline stays as it was.");
                    add_to_event(db, event, &[text], json!({"extension": format!("ignored: {why}")}))?;
                }
                None => {}
            }
        }
        _ => {}
    }
    Ok(Event::get(db, event)?)
}

/// An answer comes after the request, and not in the future: the deadline is worked out from these days.
///
/// A bounce may be older than the day the email was marked sent: it proves that it left earlier.
fn check_answer_day(db: &Connection, case: &Case, outcome: Action, on: Date) -> Result<(), CaseError> {
    if on > today() {
        return refuse("The day an answer arrived cannot be in the future.", &[]);
    }
    let events = history::events(db, case.id)?;
    let requested = events.iter().rfind(|event| history::sent_kind(event).is_some_and(|kind| kind.request().is_some()));
    if let Some(sent) = requested.filter(|sent| on < sent.occurred_on && outcome != Action::Bounce) {
        return refuse(
            "The request was sent on {date}, so this answer cannot have arrived before. If it was sent earlier, take \
             back “Sent” on the Case page and enter the right day.",
            &[("date", &i18n::show(sent.occurred_on, Style::Weekday))],
        );
    }
    Ok(())
}

/// Overdue, also while the reminder about it waits for approval or to be sent.
fn is_overdue(db: &Connection, case: &Case) -> rusqlite::Result<bool> {
    let pending = history::pending_draft(db, case.id)?;
    Ok(case.state == State::Overdue || pending.is_some_and(|draft| draft.return_state == State::Overdue))
}

/// Whether an extension announced on `on`, after so many `earlier` ones, would move the deadline (in time,
/// and with reasons).
fn extension_counts(
    db: &Connection,
    case: &Case,
    on: Date,
    with_reasons: bool,
    earlier: usize,
) -> rusqlite::Result<bool> {
    let announced = deadlines::Event { kind: deadlines::EventKind::ExtensionAnnounced { with_reasons }, on };
    let deadline = history::deadline_with(db, case, &history::events(db, case.id)?, Some(announced))?;
    Ok(deadline.is_some_and(|deadline| deadline.extensions.get(earlier).is_some_and(Result::is_ok)))
}

/// The Organization insists on its own portal or web form: hand that step to the Subject.
///
/// Records the link on the Case. Nothing else changes: the Subject uses the portal, and the
/// Organization's answer is recorded as usual.
pub fn hand_over_to_portal(db: &Transaction, case: i64, url: &str, on: Date) -> Result<(), CaseError> {
    let (case, url) = (Case::get(db, case)?, url.trim());
    if url.is_empty() {
        return refuse("Enter the link to the Organization's portal or web form.", &[]);
    }
    if !PORTAL_STATES.contains(&case.state) {
        return refuse("A portal demand only matters while a request is open.", &[]);
    }
    let text = Text::new(
        "The Organization insists on its own portal or web form. Handed over to the Subject to use it: {url}",
    );
    record(db, &case, EventKind::PortalHandedOver, on, &[text.with("url", url)], json!({"url": url}))?;
    Ok(())
}

/// Mark a waiting Case overdue once `overdue_from` has come. True if it was marked.
pub fn mark_overdue_if_due(db: &Transaction, case: i64, today: Date) -> Result<bool, CaseError> {
    let mut case = Case::get(db, case)?;
    refresh_deadline(db, &mut case)?;
    let Some(from) = case.overdue_from.filter(|from| case.state == State::Waiting && *from <= today) else {
        return Ok(false);
    };
    step(db, case.id, Action::MarkOverdue, from, Given::default(), json!({}), None)?;
    Ok(true)
}

// --- Taking a step back --------------------------------------------------------------------------

/// Undo the latest step because it was entered by mistake. The Case is as before; a note says so.
///
/// Files that came with the mistaken entry go too, once the database has let go of them.
pub fn take_back(db: &mut Connection, data: &Path, case: i64) -> Result<(), CaseError> {
    for path in change(db, |db| undo(db, case))? {
        if let Err(error) = storage::delete_file(data, &path) {
            crate::log!("could not delete {path}: {error}");
        }
    }
    Ok(())
}

/// Returns the paths of the files nothing names any more.
fn undo(db: &Transaction, case: i64) -> Result<Vec<String>, CaseError> {
    consent_for(db, case)?;
    let mut case = Case::get(db, case)?;
    let latest = history::can_take_back(db, case.id)?;
    let earlier = latest.as_ref().and_then(|event| {
        let before = &event.details["before"];
        Some((event, before, State::parse(before["state"].as_str()?)?, EventKind::parse(&event.kind)?))
    });
    let Some((event, before, state, kind)) = earlier else {
        return refuse("There is no step to take back: something happened after it.", &[]);
    };
    let text = |name: &str| before[name].as_str().unwrap_or_default().to_owned();
    (case.state, case.request, case.result) = (state, text("request"), text("result"));
    case.recheck_on = text("recheck_on").parse().ok();
    save(db, &case)?;
    if let Some((draft, status)) = before["draft"].as_i64().zip(DraftStatus::parse(&text("draft_status"))) {
        db.execute(
            "UPDATE cases_draft SET status = ?3, sent_on = NULL WHERE id = ?1 AND case_id = ?2",
            params![draft, case.id, status],
        )?;
        db.execute(
            "DELETE FROM cases_caseevent WHERE case_id = ?1 AND kind = 'id_sent' \
             AND json_extract(details, '$.draft') = ?2",
            [case.id, draft],
        )?;
    }
    db.execute(
        "UPDATE cases_reply SET status = 'to_confirm', event_id = NULL, decided_at = NULL WHERE event_id = ?1",
        [event.id],
    )?;
    // A reply keeps its own files; an upload came with the mistaken entry.
    let uploads = db
        .prepare("DELETE FROM cases_attachment WHERE event_id = ?1 AND reply_id IS NULL RETURNING stored_path")?
        .query_map([event.id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    db.execute("UPDATE cases_attachment SET event_id = NULL WHERE event_id = ?1", [event.id])?;
    db.execute("DELETE FROM cases_caseevent WHERE id = ?1", [event.id])?;
    let text = Text::new("Taken back: “{what}” of {date} was entered by mistake.")
        .with("what", Text::new(kind.label_en()))
        .with("date", event.occurred_on);
    add_note(db, case.id, text, today(), json!({}))?;
    refresh_deadline(db, &mut case)?;
    Ok(uploads)
}
