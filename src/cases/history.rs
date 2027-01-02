// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What a Case's history says: what was sent and arrived, what is asked, when an answer is due, and
//! so which steps are possible. Changes nothing.

use jiff::civil::Date;
use rusqlite::Connection;
use serde_json::Value;

use super::{CaseError, EventKind, plus_days, refuse};
use crate::{
    deadlines::{self, Deadline, Jurisdiction},
    letters,
    lifecycle::{self, Action, CaseState, DraftKind, Pending, Question, Request, State, allowed},
    model::{Case, Draft, Event, Organization, Record, Subject},
};

/// By the day they happened.
pub fn events(db: &Connection, case: i64) -> rusqlite::Result<Vec<Event>> {
    Event::all(db, "WHERE case_id = ?1 ORDER BY occurred_on, recorded_at, id", [case])
}

/// The draft that waits for approval, or to be sent.
pub fn pending_draft(db: &Connection, case: i64) -> rusqlite::Result<Option<Draft>> {
    let pending = "WHERE case_id = ?1 AND status IN ('awaiting_approval', 'approved', 'handed_over') ORDER BY id DESC";
    Draft::first(db, pending, [case])
}

impl Event {
    pub fn is(&self, kind: EventKind) -> bool {
        self.kind == kind.as_str()
    }
}

fn word<'a>(details: &'a Value, name: &str) -> &'a str {
    details.get(name).and_then(Value::as_str).unwrap_or_default()
}

/// What was sent, if the event is a send.
pub fn sent_kind(event: &Event) -> Option<DraftKind> {
    DraftKind::parse(word(&event.details, "draft_kind")).filter(|_| event.is(EventKind::Sent))
}

fn sent_request(event: &Event) -> Option<Request> {
    sent_kind(event).and_then(DraftKind::request)
}

/// A request, or a reconsider reply, which asks for an answer within one month: a deadline starts.
pub(crate) fn starts_round(event: &Event) -> bool {
    sent_kind(event).is_some_and(|kind| kind.request().is_some() || kind == DraftKind::Reconsider)
}

/// The numbers of the events in the order they were recorded. `events` has them by the day they
/// happened, which for an imported answer, a bounce or a missed deadline can lie before what was
/// already known.
pub(crate) fn recorded<'a>(events: impl IntoIterator<Item = &'a Event>) -> Vec<&'a Event> {
    let mut sorted: Vec<&Event> = events.into_iter().collect();
    sorted.sort_by_key(|event| event.id);
    sorted
}

/// The events without the bounces, and without the sends that bounced: for each the latest known then.
pub(crate) fn without_bounced(events: &[Event]) -> Vec<&Event> {
    let mut dropped: Vec<i64> = Vec::new();
    for bounce in recorded(events).into_iter().filter(|event| event.is(EventKind::Bounce)) {
        let before = |event: &&Event| event.is(EventKind::Sent) && event.id < bounce.id && !dropped.contains(&event.id);
        let sent = events.iter().filter(before).map(|event| event.id).max();
        dropped.extend(sent);
        dropped.push(bounce.id);
    }
    events.iter().filter(|event| !dropped.contains(&event.id)).collect()
}

/// Reminders that arrived since the current request (an Access or Removal Request) was sent.
pub fn reminders_sent(events: &[Event]) -> u32 {
    without_bounced(events).into_iter().filter_map(sent_kind).fold(0, |count, kind| match kind {
        DraftKind::Reminder => count + 1,
        _ if kind.request().is_some() => 0,
        _ => count,
    })
}

/// The events from the latest send of a request (or reconsider reply) on.
///
/// Empty if none was sent, or if it bounced: the Organization never received it. A follow-up that
/// bounced is left out, since only the follow-up did not arrive.
fn current_round(events: &[Event]) -> Vec<&Event> {
    let arrived = without_bounced(events);
    let Some(first) = events.iter().rfind(|event| starts_round(event)) else { return Vec::new() };
    let Some(at) = arrived.iter().position(|event| event.id == first.id) else { return Vec::new() };
    // What was recorded after it belongs to it too, even when it happened a little earlier.
    let earlier = arrived[..at].iter().filter(|event| event.id > first.id);
    std::iter::once(&first).chain(earlier).chain(&arrived[at + 1..]).copied().collect()
}

/// How many extensions of the current round were announced up to `on`.
pub(super) fn extensions_until(db: &Connection, case: i64, on: Date) -> rusqlite::Result<usize> {
    let events = events(db, case)?;
    let round = current_round(&events);
    Ok(round.iter().filter(|event| event.is(EventKind::ExtensionAnnounced) && event.occurred_on <= on).count())
}

fn question(event: &Event) -> Option<Question> {
    if event.is(EventKind::IdOrDetailsAsked) {
        Some(Question::IdOrDetails)
    } else if event.is(EventKind::ClarificationAsked) {
        Some(Question::Clarification)
    } else {
        None
    }
}

/// (what the open question asks for, whether an ID pushback was sent) in the current round.
pub fn demands(events: &[Event]) -> (Option<Question>, bool) {
    let (mut asked, mut pushed_back) = (None, false);
    for event in recorded(current_round(events)) {
        if let Some(question) = question(event) {
            asked = Some(question);
        } else if let Some(kind) = sent_kind(event).filter(|kind| kind.is_answer()) {
            asked = None;
            pushed_back |= kind == DraftKind::IdPushback;
        }
    }
    (asked, pushed_back)
}

/// Days until the re-check after (nothing held, removed); `None` closes the Case instead.
pub fn recheck_intervals(case: &Case, organization: &Organization) -> (Option<i64>, Option<i64>) {
    lifecycle::recheck_intervals(organization.broker, organization.recheck_default, &case.recheck_override)
}

/// The Case as the rules see it.
pub fn case_state(db: &Connection, case: &Case) -> rusqlite::Result<CaseState> {
    let organization = Organization::get(db, case.organization_id)?;
    let events = events(db, case.id)?;
    let (recheck_after_nothing, recheck_after_removed) = recheck_intervals(case, &organization);
    let (asked, pushed_back) = demands(&events);
    let (stopped_in, stopped_request) = closed_from(case, &events);
    Ok(CaseState {
        state: case.state,
        request: Request::parse(&case.request),
        draft: pending_draft(db, case.id)?.map(|draft| Pending { kind: draft.kind, back: draft.return_state }),
        reminders: reminders_sent(&events),
        broker: organization.broker,
        direct_removal: case.direct_removal,
        recheck_after_nothing,
        recheck_after_removed,
        result: case.result.clone(),
        suppression_record: events.iter().any(|event| event.suppression_confirmed == Some(true)),
        asked,
        pushed_back,
        last_sent: recorded(&events).into_iter().rev().find_map(sent_kind),
        stopped_in,
        stopped_request,
    })
}

/// (state, request) a closed Case had when a decision closed it; nothing if an answer did.
fn closed_from(case: &Case, events: &[Event]) -> (Option<State>, Option<Request>) {
    // A decision records the state it was made in ("was"); an answer does not.
    const CLOSING: [EventKind; 5] = [
        EventKind::Stopped,
        EventKind::ListingKept,
        EventKind::RefusalAccepted,
        EventKind::NothingHeld,
        EventKind::Removed,
    ];
    let closing = events.iter().filter(|event| CLOSING.iter().any(|kind| event.is(*kind))).max_by_key(|event| event.id);
    match closing.filter(|_| case.state == State::Closed) {
        Some(event) => match State::parse(word(&event.details, "was")) {
            Some(state) => (Some(state), Request::parse(word(&event.details, "was_request"))),
            None => (None, None),
        },
        None => (None, None),
    }
}

const CASE_ACTIONS: [Action; 13] = [
    Action::PrepareRequest,
    Action::RequestRemoval,
    Action::KeepListing,
    Action::SendDetails,
    Action::PushBack,
    Action::SendId,
    Action::FixContact,
    Action::SendReminder,
    Action::DraftComplaint,
    Action::AcceptRefusal,
    Action::AskReconsider,
    Action::Reopen,
    Action::Stop,
];

/// The steps (buttons) of a Case that are possible right now.
pub fn available_actions(db: &Connection, case: &Case) -> rusqlite::Result<Vec<Action>> {
    let mut actions = allowed(&case_state(db, case)?, &CASE_ACTIONS);
    if has_unread_reply(db, case.id)? {
        // Both say that no (proper) answer came, so a reply that waits has to be read first.
        actions.retain(|action| !matches!(action, Action::SendReminder | Action::DraftComplaint));
    }
    Ok(actions)
}

/// The answers from the Organization that can be recorded right now.
pub fn available_outcomes(db: &Connection, case: &Case) -> rusqlite::Result<Vec<Action>> {
    Ok(allowed(&case_state(db, case)?, &Action::OUTCOMES))
}

pub fn has_unread_reply(db: &Connection, case: i64) -> rusqlite::Result<bool> {
    let query = "SELECT EXISTS (SELECT 1 FROM cases_reply WHERE case_id = ?1 AND status = 'to_confirm')";
    db.prepare_cached(query)?.query_row([case], |row| row.get(0))
}

/// Refuse while a reply waits to be confirmed.
pub fn read_first(db: &Connection, case: &Case) -> Result<(), CaseError> {
    if has_unread_reply(db, case.id)? {
        let organization = Organization::get(db, case.organization_id)?.name;
        let text = "A reply from {organization} waits to be confirmed. Read it before this step.";
        return refuse(text, &[("organization", &organization)]);
    }
    Ok(())
}

/// States in which the Organization may insist on its own portal or web form.
pub const PORTAL_STATES: [State; 3] = [State::Waiting, State::Paused, State::Overdue];

/// (the request, what happened to it) in the current round, or `None` when no clock runs.
fn deadline_input(events: &[Event]) -> Option<(Request, Vec<deadlines::Event>)> {
    use deadlines::EventKind::{Answered, Asked, ExtensionAnnounced, ReminderSent, Sent};
    let current = current_round(events);
    let first = current.first()?;
    // A reconsider reply is about the request before it.
    let start = events.iter().position(|event| event.id == first.id)?;
    let request = events[..=start].iter().rev().find_map(sent_request).unwrap_or(Request::Removal);
    let mut open = None; // the question an answer replies to
    let replayed = current.iter().filter_map(|event| {
        let kind = match sent_kind(event) {
            _ if event.id == first.id => Sent,
            Some(DraftKind::Reminder) => ReminderSent,
            Some(kind) if kind.is_answer() => Answered(open.take().unwrap_or(Question::IdOrDetails)),
            _ if event.is(EventKind::ExtensionAnnounced) => ExtensionAnnounced {
                with_reasons: event.details.get("with_reasons").and_then(Value::as_bool).unwrap_or(false),
            },
            _ => {
                open = Some(question(event)?);
                Asked(question(event)?)
            }
        };
        Some(deadlines::Event { kind, on: event.occurred_on })
    });
    Some((request, replayed.collect()))
}

/// The law the current request invoked; before one was sent, the law a new request would invoke.
///
/// Lists change and Cases move between records, but a request that was made under one law stays
/// under it, with its reminders, its deadline and its Complaint.
pub fn case_law(db: &Connection, case: &Case) -> rusqlite::Result<Jurisdiction> {
    let requests = "WHERE case_id = ?1 AND kind IN ('access_request', 'removal_request') AND status = 'sent' \
                    ORDER BY id DESC";
    let known = Draft::first(db, requests, [case.id])?.and_then(|draft| Jurisdiction::parse(&draft.jurisdiction));
    Ok(match known {
        Some(law) => law,
        None => law_now(&Organization::get(db, case.organization_id)?, &Subject::get(db, case.subject_id)?),
    })
}

/// The law a new request invokes.
pub(super) fn law_now(organization: &Organization, subject: &Subject) -> Jurisdiction {
    Jurisdiction::parse(letters::jurisdiction_for(organization, subject)).unwrap_or(Jurisdiction::Eu)
}

/// The deadline of the Case's current request, worked out from its events; `None` if nothing was sent.
pub fn case_deadline(db: &Connection, case: &Case) -> rusqlite::Result<Option<Deadline>> {
    deadline_with(db, case, &events(db, case.id)?, None)
}

/// The same, with one more thing that happened.
pub(super) fn deadline_with(
    db: &Connection,
    case: &Case,
    events: &[Event],
    more: Option<deadlines::Event>,
) -> rusqlite::Result<Option<Deadline>> {
    let Some((request, mut happened)) = deadline_input(events) else { return Ok(None) };
    happened.extend(more);
    let country = letters::country_for(&Organization::get(db, case.organization_id)?);
    Ok(deadlines::compute_deadline(case_law(db, case)?, country.as_deref(), request, &happened))
}

/// When the Case counts as overdue: the latest of the dates below, each plus the grace days.
///
/// Never before the legal deadline. After a reminder, its 14 days run too; after the Subject answered
/// a question, the Organization also gets 14 days to work with it.
pub(super) fn overdue_from(deadline: &Deadline, events: &[Event]) -> Option<Date> {
    let round = current_round(events);
    let answers = round.iter().filter(|event| sent_kind(event).is_some_and(DraftKind::is_answer));
    let last_answer = answers.map(|event| event.occurred_on).max();
    let reminder = deadline.reminder_due_date.map(|day| plus_days(day, deadlines::GRACE_DAYS));
    let answer = last_answer.map(|day| plus_days(day, deadlines::REMINDER_DAYS + deadlines::GRACE_DAYS));
    // Without a deadline the clock is paused.
    deadline.overdue_from.into_iter().chain(reminder).chain(answer).max().filter(|_| deadline.overdue_from.is_some())
}

/// The send recorded last: after a bounce, what did not arrive.
pub(super) fn last_sent(db: &Connection, case: i64) -> rusqlite::Result<Option<Event>> {
    Event::first(db, "WHERE case_id = ?1 AND kind = 'sent' ORDER BY id DESC", [case])
}

/// Where the email went that came back, for a Case whose email bounced.
pub fn bounced_address(db: &Connection, case: &Case) -> rusqlite::Result<String> {
    let sent = if case.state == State::Undeliverable { last_sent(db, case.id)? } else { None };
    Ok(sent.map_or(String::new(), |event| word(&event.details, "recipient").to_owned()))
}

/// The latest step, if the Operator entered it by hand (an answer, or "sent") and nothing followed it.
pub fn can_take_back(db: &Connection, case: i64) -> rusqlite::Result<Option<Event>> {
    // The others say something about a Case without moving it.
    let steps = "WHERE case_id = ?1 AND kind NOT IN ('note', 'id_sent', 'authority_letter', 'portal_handed_over') \
                 ORDER BY id DESC";
    Ok(Event::first(db, steps, [case])?.filter(|event| event.details.get("before").is_some_and(Value::is_object)))
}
