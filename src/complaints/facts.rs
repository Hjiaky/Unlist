// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What the history of a Case says, as the texts of a Complaint need it.

use std::path::{Path, PathBuf};

use jiff::civil::Date;
use rusqlite::Connection;

use super::{COMPLAINT_STATES, Stage};
use crate::{
    cases::{self, CaseError, EventKind, sent_kind},
    deadlines::{Deadline, Jurisdiction},
    letters,
    lifecycle::{Action, DraftKind, Given, Request, State, transition},
    model::{Attachment, Case, Channel, Draft, DraftStatus, Event, Organization, Record, Subject},
    storage, text_enum,
};

text_enum!(
    /// What a Complaint is about.
    Ground {
        MissedDeadline = "missed_deadline",
        Refusal = "refusal",
        IdDemand = "id_demand",
        Relisted = "relisted",
    }
);

/// Answers, whatever they said.
pub(super) const REPLIES: [EventKind; 7] = [
    EventKind::NothingHeld,
    EventKind::ListingFound,
    EventKind::Removed,
    EventKind::Refused,
    EventKind::IdOrDetailsAsked,
    EventKind::ClarificationAsked,
    EventKind::ExtensionAnnounced,
];

/// Gentle first: refuse unless the Case has, or may now have, a Complaint.
pub fn check_allowed(db: &Connection, case: &Case) -> Result<(), CaseError> {
    if !COMPLAINT_STATES.contains(&case.state) {
        let state = cases::case_state(db, case)?;
        transition(&state, Action::DraftComplaint, Given::default()).map_err(CaseError::Say)?;
    }
    Ok(())
}

/// The events from the latest "Complaint drafted" on.
pub(super) fn since_drafted(events: &[Event]) -> &[Event] {
    let drafted = events.iter().rposition(|event| event.is(EventKind::ComplaintDrafted));
    drafted.and_then(|at| events.get(at..)).unwrap_or_default()
}

/// The "Complaint lodged" event of the current Complaint, with the text that was lodged.
pub fn lodged(db: &Connection, case: &Case) -> rusqlite::Result<Option<Event>> {
    if case.state != State::ComplaintLodged {
        return Ok(None);
    }
    Event::first(db, "WHERE case_id = ?1 AND kind = 'complaint_lodged' ORDER BY occurred_on DESC, id DESC", [case.id])
}

/// Everything about a Case that a Complaint is written from.
pub(super) struct CaseFile {
    pub case: Case,
    pub subject: Subject,
    pub organization: Organization,
    pub law: Jurisdiction,
    pub deadline: Option<Deadline>,
    events: Vec<Event>,
    /// By number.
    pub drafts: Vec<Draft>,
    /// Those whose file is there, oldest first; for a lodged Complaint, those that were there then.
    pub files: Vec<(Attachment, PathBuf)>,
    /// The address the latest letter was sent from.
    pub sender: String,
}

impl CaseFile {
    pub fn read(db: &Connection, data: &Path, case: &Case) -> Result<Self, CaseError> {
        let subject = Subject::get(db, case.subject_id)?;
        let drafts = Draft::all(db, "WHERE case_id = ?1 ORDER BY id", [case.id])?;
        let sender = match drafts.iter().rfind(|draft| draft.status == DraftStatus::Sent) {
            Some(draft) => draft.sender.clone(),
            None => cases::sender(db, &subject)?,
        };
        let files = Attachment::all(db, "WHERE case_id = ?1 ORDER BY uploaded_at, id", [case.id])?;
        let lodged = lodged(db, case)?.map(|event| event.recorded_at);
        let files = files.into_iter().filter(|file| lodged.is_none_or(|then| file.uploaded_at <= then));
        let files = files.filter_map(|attachment| {
            let path = storage::stored_file(data, &attachment.stored_path).ok()?;
            path.is_file().then_some((attachment, path))
        });
        Ok(Self {
            case: case.clone(),
            subject,
            organization: Organization::get(db, case.organization_id)?,
            law: cases::case_law(db, case)?,
            deadline: cases::case_deadline(db, case)?,
            events: cases::events(db, case.id)?,
            drafts,
            files: files.collect(),
            sender,
        })
    }

    pub fn since_drafted(&self) -> &[Event] {
        since_drafted(&self.events)
    }

    /// The events the Complaint is about: those before it was drafted.
    pub fn history(&self) -> &[Event] {
        let after = if COMPLAINT_STATES.contains(&self.case.state) { self.since_drafted().len() } else { 0 };
        self.events.get(..self.events.len() - after).unwrap_or_default()
    }

    pub fn event(&self, id: i64) -> Option<&Event> {
        self.events.iter().find(|event| event.id == id)
    }

    /// Whether Unlist itself sent this draft, so that `outgoing::email` is what left. A step taken by hand
    /// can be taken back, and its event says to what.
    pub fn sent_by_unlist(&self, draft: &Draft) -> bool {
        let about = |event: &&Event| event.is(EventKind::Sent) && event.details["draft"].as_i64() == Some(draft.id);
        self.events.iter().find(about).is_some_and(|event| event.details["before"].is_null())
    }

    pub fn draft(&self, sent: &Event) -> Option<&Draft> {
        let id = sent.details["draft"].as_i64()?;
        self.drafts.iter().find(|draft| draft.id == id)
    }
}

/// What the Complaint is about, from the latest decisive event before it.
///
/// Latest as recorded: an answer imported late lies before the missed deadline by its date, but it was
/// the last thing that became known, and the Complaint may not deny it.
fn ground(history: &[Event]) -> Option<Ground> {
    let history = cases::recorded(history);
    history.iter().enumerate().rev().find_map(|(at, event)| {
        let before = history.get(..at)?;
        match EventKind::parse(&event.kind)? {
            EventKind::Refused => Some(Ground::Refusal),
            EventKind::IdOrDetailsAsked => Some(Ground::IdDemand),
            EventKind::ListingFound if before.iter().any(|event| event.suppression_confirmed == Some(true)) => {
                Some(Ground::Relisted)
            }
            // Silence after a reconsider reply: the Organization did answer the request itself, so the
            // Complaint is about that answer.
            EventKind::Overdue => {
                let round = before.iter().rfind(|event| cases::starts_round(event));
                let reconsidered = round.is_some_and(|event| sent_kind(event) == Some(DraftKind::Reconsider));
                Some(if reconsidered { Ground::Refusal } else { Ground::MissedDeadline })
            }
            _ => None,
        }
    })
}

pub(super) fn law_name(law: Jurisdiction, de: bool) -> &'static str {
    match law {
        Jurisdiction::Uk => "UK GDPR",
        Jurisdiction::Eu if de => "DSGVO",
        Jurisdiction::Eu => "GDPR",
    }
}

pub(super) struct Facts<'a> {
    pub file: &'a CaseFile,
    /// Written in German, else in English.
    pub de: bool,
    /// How the texts cite the law the request invoked.
    pub law: &'static str,
    pub ground: Option<Ground>,
    /// The request the Complaint is about.
    pub request: Option<&'a Event>,
    /// The events since that request was sent, by the day; without the follow-ups that came back as
    /// undeliverable.
    pub current: Vec<&'a Event>,
    pub uk_sent: Option<&'a Event>,
    pub uk_answered: Option<&'a Event>,
}

impl<'a> Facts<'a> {
    pub fn of(file: &'a CaseFile, de: bool) -> Self {
        let history = file.history();
        let requested = history.iter().rposition(|event| sent_kind(event).is_some_and(|kind| kind.request().is_some()));
        let request = requested.and_then(|at| history.get(at));
        let since = history.get(requested.unwrap_or_default()..).unwrap_or_default();
        let arrived: Vec<i64> = cases::without_bounced(history).iter().map(|event| event.id).collect();
        let came = |event: &&Event| arrived.contains(&event.id) || request.is_some_and(|sent| sent.id == event.id);
        let stage = |stage| file.since_drafted().iter().rfind(|event| Stage::of(event) == Some(stage));
        Self {
            file,
            de,
            law: law_name(file.law, de),
            ground: ground(history),
            request,
            current: since.iter().filter(came).collect(),
            uk_sent: stage(Stage::UkSent),
            uk_answered: stage(Stage::UkAnswered),
        }
    }

    pub fn organization(&self) -> &'a str {
        &self.file.organization.name
    }

    pub fn day(&self, day: Date) -> String {
        letters::format_date(Some(day), if self.de { "de" } else { "en" })
    }

    pub fn day_of(&self, event: Option<&Event>) -> String {
        event.map_or(String::new(), |event| self.day(event.occurred_on))
    }

    pub fn request_kind(&self) -> Request {
        self.request.and_then(sent_kind).and_then(DraftKind::request).unwrap_or(Request::Access)
    }

    pub fn request_draft(&self) -> Option<&'a Draft> {
        self.request.and_then(|event| self.file.draft(event))
    }

    /// The Subject's address the request was sent from.
    pub fn sender(&self) -> &'a str {
        self.request_draft().map_or(&self.file.sender, |draft| &draft.sender)
    }

    /// What of these became known last since the request.
    pub fn latest(&self, which: impl Fn(&Event) -> bool) -> Option<&'a Event> {
        self.current.iter().copied().filter(|event| which(event)).max_by_key(|event| event.id)
    }

    pub fn reminder(&self) -> Option<&'a Event> {
        self.latest(|event| sent_kind(event) == Some(DraftKind::Reminder))
    }

    /// The latest removal with which the Organization confirmed a Suppression Record.
    pub fn suppression(&self) -> Option<&'a Event> {
        self.file.history().iter().rfind(|event| event.suppression_confirmed == Some(true))
    }

    /// Whether the Complaint is about an answer that did not come: to the request, or to the question to
    /// look at the answer again.
    pub fn silent(&self) -> bool {
        let asked_again = |event: &Event| sent_kind(event) == Some(DraftKind::Reconsider);
        let last = self.latest(|event| answered(event) || asked_again(event));
        match self.ground {
            Some(Ground::MissedDeadline) | None => true,
            Some(Ground::Refusal) => last.is_some_and(asked_again),
            Some(Ground::IdDemand | Ground::Relisted) => false,
        }
    }

    /// The deadline, where its day can be told. For a letter nobody knows the day it arrived, and the
    /// period starts there.
    pub fn due(&self) -> Option<(&'a Deadline, String)> {
        let posted = |event: &&Event| event.details["channel"] == Channel::Letter.as_str();
        let deadline = self.file.deadline.as_ref().filter(|_| !self.current.iter().any(posted))?;
        Some((deadline, self.day(deadline.due_date?)))
    }
}

/// An answer to the request itself, good or bad, as far as a Complaint can follow it.
pub(super) fn answered(event: &Event) -> bool {
    event.is(EventKind::Refused) || event.is(EventKind::ListingFound)
}
