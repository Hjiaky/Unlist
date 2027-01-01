// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Complaint drafts (spec section 9, https://github.com/Hjiaky/Unlist/issues/52). Unlist drafts; the
//! Subject lodges. Nothing here opens a connection.
//!
//! `cases::act` moves a Case to "Complaint draft", where the rules allow it (gentle first), and calls
//! `on_drafted`, which records where the Complaint starts. The text itself is written afresh by `build`
//! from the Case's history, so it always matches the events; when the Subject marks it lodged
//! (`mark_lodged`), the text is kept in the "Complaint lodged" event. A Complaint is true in every
//! sentence, or it is not written: what a sentence claims has to follow from the events.
//!
//! - Which law: the one the request invoked (`cases::case_law`). An authority only enforces its own.
//! - `authority`: which Supervisory Authority, and which language.
//! - `facts`: what the history says. `text`: the sentences. `evidence`: the files that go with them.
//! - `uk`: the complaint to the Organization that comes first under UK law.
//! - `steps`: what the Subject did, recorded on the Case.
//!
//! There is no PDF: the page prints cleanly (`complaints.css`), so the browser can save it as one.

mod authority;
mod evidence;
mod facts;
mod steps;
mod text;
mod uk;

use std::path::Path;

use rusqlite::Connection;
use serde_json::json;

pub use authority::{AuthorityChoice, authority_name, language, select_authority};
pub use evidence::{Content, EvidenceItem, bundle};
pub use facts::{Ground, check_allowed, lodged};
pub use steps::{choose_authority, mark_lodged, on_drafted, skip_uk_step, uk_letter_answered, uk_letter_sent};
pub use uk::{Progress, UkLetter, progress, uk_letter};

use crate::{
    cases::CaseError,
    deadlines::Jurisdiction,
    letters,
    lifecycle::State,
    model::{Case, Event},
    text_enum,
};
use facts::{CaseFile, Facts};

pub const COMPLAINT_STATES: [State; 2] = [State::ComplaintDraft, State::ComplaintLodged];

// Names in the details of an event.
const STAGE: &str = "complaint_stage";
const AUTHORITY: &str = "complaint_authority";
const UK_MESSAGE_ID: &str = "uk_message_id";

text_enum!(
    /// Where a Complaint stands.
    Stage {
        /// The s.164A complaint to the Organization is offered.
        UkOrganization = "uk_organization",
        UkSkipped = "uk_organization_skipped",
        UkSent = "uk_organization_sent",
        UkAnswered = "uk_organization_answered",
        /// Straight to the Supervisory Authority.
        Authority = "authority",
    }
);

impl Stage {
    fn of(event: &Event) -> Option<Self> {
        Self::parse(event.details[STAGE].as_str()?)
    }
}

pub struct Complaint {
    pub ground: Option<Ground>,
    pub lang: String,
    pub law: Jurisdiction,
    pub choice: AuthorityChoice,
    pub subject_line: String,
    pub body: String,
    pub timeline: Vec<String>,
    /// In the order the Complaint lists them.
    pub evidence: Vec<EvidenceItem>,
}

/// The Complaint and its evidence, from the Case's history. Refuses unless allowed (gentle first).
pub fn build(db: &Connection, data: &Path, case: &Case) -> Result<Complaint, CaseError> {
    check_allowed(db, case)?;
    let file = CaseFile::read(db, data, case)?;
    let (subject, organization, law) = (&file.subject, &file.organization, file.law);
    let chosen = file.since_drafted().iter().rev().find_map(|event| event.details[AUTHORITY].as_str());
    let choice = select_authority(db, subject, organization, chosen.unwrap_or_default(), law)?;
    let lang = letters::template_language(data, "complaint", language(subject), law.as_str());
    let facts = Facts::of(&file, lang == "de");
    let (evidence, timeline) = (evidence::evidence(&facts), text::timeline(&facts));
    let missing = if facts.de { "[Aufsichtsbehörde auswählen]" } else { "[choose the Supervisory Authority]" };
    let attachments: Vec<String> =
        evidence.iter().map(|item| format!("{}: {}", item.filename, item.description)).collect();
    let context = json!({
        "jurisdiction": law,
        "reference": case.reference,
        "subject_name": subject.name,
        "subject_email": facts.sender(),
        "organization_name": organization.name,
        "supervisory_authority_name": choice.authority.as_ref().map_or(missing, authority_name),
        "parent_name": if subject.is_child() { subject.parental_responsibility.as_str() } else { "" },
        "organization_contacts": text::organization_contacts(&facts),
        "timeline": timeline,
        "infringement": text::infringement(&facts),
        "remedy": text::remedy(&facts),
        "prior_contact": text::prior_contact(&facts),
        "attachments": attachments,
    });
    let (subject_line, body) = letters::render(data, "complaint", &lang, &context)?;
    Ok(Complaint { ground: facts.ground, lang, law, choice, subject_line, body, timeline, evidence })
}
