// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Everything that changes a Case. Pages, the background jobs, replies and Complaints call this.
//!
//! Each step is checked against the rules (`lifecycle`), leaves a dated event, prepares the draft it
//! needs, and works the Case's stored deadline out again. A step that is not allowed says why.
//!
//! The steps take a `&Transaction`, so that several can be combined, and read the Case themselves:
//! the background jobs, another tab or a long import may have moved it since a page was shown. Never
//! commit after an error. A page that takes one step uses `change`. Only `sending::approve` and
//! `steps::take_back` open their own transactions, because they do something between or after them.
//!
//! `on` is the day a step happened (for an answer: the day it arrived).
//!
//! Nothing here sends anything by itself. A draft leaves only through `sending::approve`, and is
//! marked sent only after it was approved.

mod drafting;
mod history;
pub mod jobs;
pub mod rechecks;
pub mod sending;
mod steps;

pub use drafting::{
    REFERENCE_ALPHABET, authority_letter, detail_line, details_language, edit_draft, open_case, send_details, sender,
    suggested_details,
};
pub use history::{
    PORTAL_STATES, available_actions, available_outcomes, bounced_address, can_take_back, case_deadline, case_law,
    case_state, demands, events, has_unread_reply, pending_draft, read_first, recheck_intervals, reminders_sent,
    sent_kind,
};
pub(crate) use history::{recorded, starts_round, without_bounced};
pub use steps::{
    Answer, act, complaint_lodged, hand_over_to_portal, mark_overdue_if_due, record_outcome, stop, stop_all, take_back,
};

use jiff::{Span, civil::Date};
use rusqlite::{Connection, Transaction, params};
use serde_json::{Map, Value};

use crate::{
    db,
    i18n::{Text, add_said, now, tr, tr_fmt},
    letters::LetterError,
    lifecycle::Action,
    model::{Case, Record},
    subjects::ConsentRequired,
    text_enum,
};

/// Why a step was not taken.
#[derive(Debug)]
pub enum CaseError {
    /// A sentence for the Operator.
    Say(String),
    /// The Subject has a Case at this Organization already. Its number, and a sentence that says so.
    Exists(i64, String),
    Consent(ConsentRequired),
    /// The Subject's mailbox could not be used now, for no email at all. Nothing left.
    Unreachable(String),
    Broken(rusqlite::Error),
    Files(std::io::Error),
}

impl From<ConsentRequired> for CaseError {
    fn from(error: ConsentRequired) -> Self {
        Self::Consent(error)
    }
}

impl From<rusqlite::Error> for CaseError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Broken(error)
    }
}

impl From<std::io::Error> for CaseError {
    fn from(error: std::io::Error) -> Self {
        Self::Files(error)
    }
}

impl From<LetterError> for CaseError {
    fn from(error: LetterError) -> Self {
        Self::Say(error.to_string()) // the Operator's own version of a letter is wrong, and they can mend it
    }
}

impl std::fmt::Display for CaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Say(text) | Self::Exists(_, text) | Self::Unreachable(text) => f.write_str(text),
            Self::Consent(error) => error.fmt(f),
            Self::Broken(error) => error.fmt(f),
            Self::Files(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for CaseError {}

/// Refuse with a sentence for the Operator.
pub(crate) fn refuse<T>(sentence: &str, values: &[(&str, &dyn std::fmt::Display)]) -> Result<T, CaseError> {
    Err(CaseError::Say(tr_fmt(sentence, values)))
}

/// Do `work` in one transaction: all of it, or nothing.
pub fn change<R>(db: &mut Connection, work: impl FnOnce(&Transaction) -> Result<R, CaseError>) -> Result<R, CaseError> {
    let change = db::write(db)?;
    let done = work(&change)?;
    change.commit()?;
    Ok(done)
}

/// One line of text, whatever was pasted: it may become part of a mail header.
pub(crate) fn one_line(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|word| !word.is_empty());
    words.collect::<Vec<_>>().join(" ")
}

/// A number of days may come from a list or a form: one at the end of the calendar must not panic.
fn plus_days(day: Date, days: i64) -> Date {
    Span::new().try_days(days).map_or(Date::MAX, |span| day.saturating_add(span))
}

// --- The history of a Case -----------------------------------------------------------------------

text_enum!(
    /// What an event in a Case's history says happened.
    EventKind {
        Opened = "opened",
        Drafted = "drafted",
        Approved = "approved",
        Discarded = "discarded",
        Sent = "sent",
        NothingHeld = "nothing_held",
        ListingFound = "listing_found",
        Removed = "removed",
        Refused = "refused",
        IdOrDetailsAsked = "id_or_details_asked",
        ClarificationAsked = "clarification_asked",
        IdSent = "id_sent",
        PortalHandedOver = "portal_handed_over",
        AuthorityLetter = "authority_letter",
        ExtensionAnnounced = "extension_announced",
        Bounce = "bounce",
        ListingKept = "listing_kept",
        RefusalAccepted = "refusal_accepted",
        Overdue = "overdue",
        ComplaintDrafted = "complaint_drafted",
        ComplaintLodged = "complaint_lodged",
        Stopped = "stopped",
        Reopened = "reopened",
        RecheckDue = "recheck_due",
        Note = "note",
    }
);

impl EventKind {
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Opened => "Case opened",
            Self::Drafted => "Draft prepared",
            Self::Approved => "Draft approved",
            Self::Discarded => "Draft discarded",
            Self::Sent => "Sent",
            Self::NothingHeld => "Nothing held",
            Self::ListingFound => "Listing found",
            Self::Removed => "Removed",
            Self::Refused => "Refused or partly done",
            Self::IdOrDetailsAsked => "ID or details asked",
            Self::ClarificationAsked => "Clarification asked",
            Self::IdSent => "ID sent",
            Self::PortalHandedOver => "Portal handed over",
            Self::AuthorityLetter => "Letter of authority",
            Self::ExtensionAnnounced => "Extension announced",
            Self::Bounce => "Bounced",
            Self::ListingKept => "Listing kept",
            Self::RefusalAccepted => "Refusal accepted",
            Self::Overdue => "Overdue",
            Self::ComplaintDrafted => "Complaint drafted",
            Self::ComplaintLodged => "Complaint lodged",
            Self::Stopped => "Stopped",
            Self::Reopened => "Reopened",
            Self::RecheckDue => "Re-check due",
            Self::Note => "Note",
        }
    }

    pub fn label(self) -> String {
        tr(self.label_en())
    }

    /// What a step leaves in the history.
    fn of(action: Action) -> Self {
        match action {
            Action::Approve => Self::Approved,
            Action::MarkSent => Self::Sent,
            Action::Discard => Self::Discarded,
            Action::NothingHeld => Self::NothingHeld,
            Action::ListingFound => Self::ListingFound,
            Action::Removed => Self::Removed,
            Action::Refused => Self::Refused,
            Action::IdOrDetailsAsked => Self::IdOrDetailsAsked,
            Action::ClarificationAsked => Self::ClarificationAsked,
            Action::ExtensionAnnounced => Self::ExtensionAnnounced,
            Action::Bounce => Self::Bounce,
            Action::KeepListing => Self::ListingKept,
            Action::AcceptRefusal => Self::RefusalAccepted,
            Action::MarkOverdue => Self::Overdue,
            Action::DraftComplaint => Self::ComplaintDrafted,
            Action::ComplaintLodged => Self::ComplaintLodged,
            Action::Stop => Self::Stopped,
            Action::Reopen => Self::Reopened,
            Action::RecheckDue => Self::RecheckDue,
            Action::PrepareRequest
            | Action::RequestRemoval
            | Action::SendDetails
            | Action::PushBack
            | Action::SendId
            | Action::FixContact
            | Action::SendReminder
            | Action::AskReconsider => Self::Drafted,
        }
    }
}

/// Add an event to the history and return its number. `details` is a JSON object.
pub fn record(
    db: &Transaction,
    case: &Case,
    kind: EventKind,
    on: Date,
    texts: &[Text],
    details: Value,
) -> rusqlite::Result<i64> {
    let Value::Object(given) = details else { unreachable!("details are an object") };
    let mut details =
        Map::from_iter([("text".to_owned(), "".into()), ("state".to_owned(), case.state.as_str().into())]);
    details.extend(given);
    add_said(&mut details, texts);
    db.prepare_cached(
        "INSERT INTO cases_caseevent (kind, occurred_on, recorded_at, details, exception_text, case_id) \
         VALUES (?1, ?2, ?3, ?4, '', ?5)",
    )?
    .execute(params![kind, on, now(), Value::Object(details), case.id])?;
    Ok(db.last_insert_rowid())
}

/// Say more in an event that was just recorded, and keep what `more` adds to its details.
pub(crate) fn add_to_event(db: &Transaction, event: i64, texts: &[Text], more: Value) -> rusqlite::Result<()> {
    let mut details = crate::model::Event::get(db, event)?.details;
    if let (Value::Object(details), Value::Object(more)) = (&mut details, more) {
        details.extend(more);
        add_said(details, texts);
    }
    db.execute("UPDATE cases_caseevent SET details = ?2 WHERE id = ?1", params![event, details])?;
    Ok(())
}

/// Record a dated note on the Case. Changes nothing else (no state, no clock).
pub fn add_note(db: &Transaction, case: i64, text: Text, on: Date, details: Value) -> rusqlite::Result<i64> {
    record(db, &Case::get(db, case)?, EventKind::Note, on, &[text], details)
}
