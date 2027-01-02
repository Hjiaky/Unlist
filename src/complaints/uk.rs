// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The step before a Complaint under UK law: a short complaint to the Organization itself (Data
//! Protection Act 2018 s.164A). Unlist never sends it, and the Subject may skip it. The Complaint to the
//! regulator follows once the Organization's answer is recorded, or 30 days after it was sent.

use std::path::Path;

use jiff::{Timestamp, ToSpan, civil::Date};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::json;

use super::{
    Ground, Stage, UK_MESSAGE_ID,
    facts::{CaseFile, Facts, since_drafted},
    parent,
    text::{Reader, reminder_words, story},
};
use crate::{
    cases::{CaseError, EventKind, refuse},
    i18n::today,
    letters,
    lifecycle::{DraftKind, Request, State},
    model::{Case, Channel, Draft, DraftStatus, Event},
    outgoing,
};

const WAIT_DAYS: i64 = 30;

pub(super) fn wait_until(sent: Date) -> Date {
    sent.saturating_add(WAIT_DAYS.days())
}

/// Where a Complaint stands.
#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
pub struct Progress {
    pub stage: Stage,
    /// When the s.164A complaint was sent.
    pub sent_on: Option<Date>,
    /// Until when the Complaint waits for the Organization's answer to it.
    pub wait_until: Option<Date>,
    /// Whether the Complaint to the Supervisory Authority is offered now.
    pub authority_ready: bool,
}

/// Where the Complaint of a Case with these events stands on this day.
pub fn progress(events: &[Event], today: Date) -> Progress {
    let (mut stage, mut sent_on) = (Stage::Authority, None);
    for event in since_drafted(events) {
        stage = Stage::of(event).unwrap_or(stage);
        if Stage::of(event) == Some(Stage::UkSent) {
            sent_on = Some(event.occurred_on);
        }
    }
    let wait_until = sent_on.map(wait_until).filter(|_| stage == Stage::UkSent);
    let authority_ready = stage != Stage::UkOrganization && wait_until.is_none_or(|until| today >= until);
    Progress { stage, sent_on, wait_until, authority_ready }
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct UkLetter {
    pub subject_line: String,
    pub body: String,
    pub sender: String,
    pub channel: Channel,
    pub recipient: String,
    pub message_id: String,
}

impl UkLetter {
    /// The letter as it was when the Subject marked it sent.
    pub(super) fn recorded(event: &Event) -> Self {
        let word = |name: &str| event.details[name].as_str().unwrap_or_default().to_owned();
        Self {
            subject_line: word("subject_line"),
            body: word("body"),
            sender: word("sender"),
            channel: Channel::parse(&word("channel")).unwrap_or(Channel::Email),
            recipient: word("recipient"),
            message_id: word("message_id"),
        }
    }

    /// As `outgoing` takes it; it is in no table.
    pub(super) fn draft(&self, at: Timestamp) -> Draft {
        Draft {
            id: 0,
            kind: DraftKind::AccessRequest,
            lang: "en".to_owned(),
            channel: self.channel,
            recipient: self.recipient.clone(),
            sender: self.sender.clone(),
            subject_line: self.subject_line.clone(),
            body: self.body.clone(),
            status: DraftStatus::HandedOver,
            return_state: State::ComplaintDraft,
            created_at: at,
            approved_at: Some(at),
            sent_on: None,
            message_id: self.message_id.clone(),
            case_id: 0,
            jurisdiction: "UK".to_owned(),
        }
    }

    /// As a file for the mail app; `name` is the Subject's.
    pub fn email(&self, name: &str, at: Timestamp) -> Vec<u8> {
        outgoing::email(&self.draft(at), name, false)
    }

    pub fn mailto(&self, on_windows: bool) -> (String, bool) {
        outgoing::mailto_link(&self.draft(Timestamp::UNIX_EPOCH), on_windows)
    }
}

/// The short complaint to the Organization, while it is offered.
pub fn uk_letter(db: &Connection, data: &Path, case: &Case) -> Result<UkLetter, CaseError> {
    let file = CaseFile::read(db, data, case)?;
    let offered =
        case.state == State::ComplaintDraft && progress(file.since_drafted(), today()).stage == Stage::UkOrganization;
    let Some(drafted) = file.since_drafted().first().filter(|_| offered) else {
        return refuse("This step does not fit where the Complaint stands.", &[]);
    };
    let facts = Facts::of(&file, false);
    let access = facts.request_kind() == Request::Access;
    let context = json!({
        "jurisdiction": "UK",
        "reference": case.reference,
        "subject_name": file.subject.name,
        "subject_email": facts.sender(),
        "organization_name": file.organization.name,
        "parent_name": parent(&file.subject, false),
        "original_kind": facts.request_kind().draft(),
        "original_date": facts.day_of(facts.request),
        "by_email": facts.request_draft().is_none_or(|draft| draft.channel == Channel::Email),
        "infringement": infringement(&facts),
        "remedy": match facts.ground {
            Some(Ground::Relisted) => {
                "Please erase my personal data again, keep only the minimal suppression record, and tell me how you \
                 came to hold my data."
            }
            _ if access => "Please answer my access request in full.",
            _ => "Please erase my personal data as I requested and confirm this to me.",
        },
    });
    let (subject_line, body) = letters::render(data, "uk_complaint_to_organization", "en", &context)?;
    let (channel, recipient) = file.organization.writes_to().unwrap_or((Channel::Email, ""));
    Ok(UkLetter {
        subject_line,
        body,
        sender: facts.sender().to_owned(),
        channel,
        recipient: recipient.to_owned(),
        message_id: drafted.details[UK_MESSAGE_ID].as_str().unwrap_or_default().to_owned(),
    })
}

/// What went wrong, addressed to the Organization.
fn infringement(facts: &Facts) -> String {
    match facts.ground {
        Some(Ground::Refusal) => {
            format!("{} I ask you to review your answer.", story(facts, Reader::Organization).trim())
        }
        Some(Ground::IdDemand) => format!(
            "{} Under Article 12(6) UK GDPR you may ask for additional information only where you have reasonable \
             doubts about my identity.",
            story(facts, Reader::Organization).trim()
        ),
        Some(Ground::Relisted) => {
            let found = facts.latest(|event| event.is(EventKind::ListingFound));
            let (removed, found) = (facts.day_of(facts.suppression()), facts.day_of(found));
            let sent = facts.day_of(facts.request);
            format!(
                "On {removed} I received your confirmation that you had erased my personal data and keep a suppression \
                 record, which is a note meant to keep my data from being collected and listed again. I made a new \
                 access request on {sent}, and the answer I received on {found} shows that you hold personal data \
                 about me."
            )
        }
        Some(Ground::MissedDeadline) | None => {
            let request = if facts.request_kind() == Request::Access { "access request" } else { "erasure request" };
            let ended = facts.due().map_or("has ended".to_owned(), |(_, due)| format!("ended on {due}"));
            format!(
                "I have not received an answer to my {request} itself. The period for it (Articles 12(3) and 12A UK \
                 GDPR) {ended}.{}",
                reminder_words(facts)
            )
        }
    }
}
