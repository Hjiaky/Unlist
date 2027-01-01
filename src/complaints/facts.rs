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
    model::{Attachment, Case, Draft, DraftStatus, Event, Organization, Record, Subject},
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
const REPLIES: [EventKind; 7] = [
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

pub(super) struct Facts<'a> {
    pub file: &'a CaseFile,
    /// Written in German, else in English.
    pub de: bool,
    /// How the texts cite the law the request invoked.
    pub law: &'static str,
    pub ground: Option<Ground>,
    /// The request the Complaint is about.
    pub request: Option<&'a Event>,
    /// The events since that request was sent.
    pub current: &'a [Event],
    pub uk_sent: Option<&'a Event>,
    pub uk_answered: Option<&'a Event>,
}

impl<'a> Facts<'a> {
    pub fn of(file: &'a CaseFile, de: bool) -> Self {
        let history = file.history();
        let requested = history.iter().rposition(|event| sent_kind(event).is_some_and(|kind| kind.request().is_some()));
        let stage = |stage| file.since_drafted().iter().rfind(|event| Stage::of(event) == Some(stage));
        Self {
            file,
            de,
            law: match file.law {
                Jurisdiction::Uk => "UK GDPR",
                Jurisdiction::Eu if de => "DSGVO",
                Jurisdiction::Eu => "GDPR",
            },
            ground: ground(history),
            request: requested.and_then(|at| history.get(at)),
            current: history.get(requested.unwrap_or_default()..).unwrap_or_default(),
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

    /// What was sent of these kinds since the request, by the day.
    pub fn sent(&self, kinds: &[DraftKind]) -> Vec<&'a Event> {
        self.current.iter().filter(|event| sent_kind(event).is_some_and(|kind| kinds.contains(&kind))).collect()
    }

    /// The events of this kind since the request, by the day.
    pub fn all(&self, kind: EventKind) -> Vec<&'a Event> {
        self.current.iter().filter(|event| event.is(kind)).collect()
    }

    /// The one that became known last.
    pub fn latest(&self, kind: EventKind) -> Option<&'a Event> {
        self.all(kind).into_iter().max_by_key(|event| event.id)
    }

    pub fn replies(&self) -> impl Iterator<Item = &'a Event> {
        self.current.iter().filter(|event| REPLIES.iter().any(|kind| event.is(*kind)))
    }

    /// The latest removal with which the Organization confirmed a Suppression Record.
    pub fn suppression(&self) -> Option<&'a Event> {
        self.file.history().iter().rfind(|event| event.suppression_confirmed == Some(true))
    }

    /// Whether the Organization said anything after `event`, by the day or by the order recorded.
    pub fn replied_since(&self, event: &Event) -> bool {
        self.replies().any(|later| later.id > event.id || later.occurred_on > event.occurred_on)
    }
}
