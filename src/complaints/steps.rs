// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What is recorded on a Case about its Complaint. Like the steps of `cases`, these take a transaction
//! and read the Case themselves. They return the number of the event they leave.

use std::path::Path;

use jiff::civil::Date;
use rusqlite::{Connection, Transaction};
use serde_json::{Value, json};

use super::{
    AUTHORITY, STAGE, Stage, UK_MESSAGE_ID, authority_name, build,
    facts::{CaseFile, since_drafted},
    progress, select_authority, uk, uk_letter,
};
use crate::{
    cases::{self, CaseError, add_note, add_to_event, refuse},
    deadlines::Jurisdiction,
    i18n::{Text, today},
    lifecycle::State,
    model::{Case, Organization, Record, Subject},
    outgoing::new_message_id,
    storage::{self, Content},
    web::forms::Upload,
};

/// Record where the Complaint starts, in the event that says it was drafted, and check that it can be
/// written.
pub fn on_drafted(db: &Transaction, data: &Path, case: i64, event: i64) -> Result<(), CaseError> {
    let case = Case::get(db, case)?;
    let complaint = build(db, data, &case)?;
    let (mut details, mut texts) = (json!({STAGE: Stage::Authority}), Vec::new());
    if complaint.law == Jurisdiction::Uk {
        details[STAGE] = json!(Stage::UkOrganization);
        details[UK_MESSAGE_ID] = json!(new_message_id(&CaseFile::read(db, data, &case)?.sender));
        texts.push(Text::new(
            "First step (UK): a short complaint to the Organization under DPA 2018 s.164A, which the Subject may skip.",
        ));
    }
    texts.push(match &complaint.choice.authority {
        Some(authority) => Text::new("Addressed to {authority}.").with("authority", authority_name(authority)),
        None => Text::new("Choose the Supervisory Authority on the Complaint page."),
    });
    Ok(add_to_event(db, event, &texts, details)?)
}

/// The Case, if it has a Complaint draft and no reply waits to be read: the text would say what the
/// reply may contradict.
fn drafted(db: &Connection, case: i64) -> Result<Case, CaseError> {
    let case = Case::get(db, case)?;
    if case.state != State::ComplaintDraft {
        return refuse("There is no Complaint draft.", &[]);
    }
    cases::read_first(db, &case)?;
    Ok(case)
}

/// The same, if the Complaint stands at this stage.
fn at_stage(db: &Connection, case: i64, stage: Stage) -> Result<Case, CaseError> {
    let case = drafted(db, case)?;
    if progress(&cases::events(db, case.id)?, today()).stage != stage {
        return refuse("This step does not fit where the Complaint stands.", &[]);
    }
    Ok(case)
}

fn not_in_future(on: Date, sentence: &str) -> Result<(), CaseError> {
    if on > today() { refuse(sentence, &[]) } else { Ok(()) }
}

/// Nothing happens to a Complaint before it is drafted. An earlier day would also put the event out of
/// the part of the history that is about this Complaint.
fn not_before_it_was_drafted(db: &Connection, case: &Case, on: Date) -> Result<(), CaseError> {
    let events = cases::events(db, case.id)?;
    match since_drafted(&events).first() {
        Some(event) if on < event.occurred_on => {
            refuse("This cannot have happened before the Complaint was drafted.", &[])
        }
        _ => Ok(()),
    }
}

/// The Operator picks the Supervisory Authority for this Complaint, from the candidates.
pub fn choose_authority(db: &Transaction, case: i64, slug: &str) -> Result<i64, CaseError> {
    let case = drafted(db, case)?;
    let (subject, organization) = (Subject::get(db, case.subject_id)?, Organization::get(db, case.organization_id)?);
    let choice = select_authority(db, &subject, &organization, "", cases::case_law(db, &case)?)?;
    let Some(authority) = choice.candidates.iter().find(|authority| authority.slug == slug) else {
        return refuse("Choose one of the Supervisory Authorities listed.", &[]);
    };
    let text = Text::new("Supervisory Authority chosen: {authority}.").with("authority", authority_name(authority));
    Ok(add_note(db, case.id, text, today(), json!({AUTHORITY: slug}))?)
}

/// Skip the s.164A complaint to the Organization and go straight to the Supervisory Authority.
pub fn skip_uk_step(db: &Transaction, case: i64) -> Result<i64, CaseError> {
    let case = at_stage(db, case, Stage::UkOrganization)?;
    let text = Text::new("The Subject skipped the complaint to the Organization (DPA 2018 s.164A).");
    Ok(add_note(db, case.id, text, today(), json!({STAGE: Stage::UkSkipped}))?)
}

/// The Subject sent the s.164A complaint. Its text is kept as it was.
pub fn uk_letter_sent(db: &Transaction, data: &Path, case: i64, on: Date) -> Result<i64, CaseError> {
    not_in_future(on, "The send date cannot be in the future.")?;
    let case = at_stage(db, case, Stage::UkOrganization)?;
    not_before_it_was_drafted(db, &case, on)?;
    let mut details = json!(uk_letter(db, data, &case)?);
    details[STAGE] = json!(Stage::UkSent);
    let text = Text::new(
        "The Subject sent the complaint to the Organization (DPA 2018 s.164A). The regulator draft follows after its \
         answer, or from {date}.",
    );
    Ok(add_note(db, case.id, text.with("date", uk::wait_until(on)), on, details)?)
}

/// The Organization answered the s.164A complaint: the Complaint to the regulator is offered now.
pub fn uk_letter_answered(
    db: &Transaction,
    data: &Path,
    case: i64,
    on: Date,
    upload: Option<&Upload>,
) -> Result<i64, CaseError> {
    not_in_future(on, "The date cannot be in the future.")?;
    let case = at_stage(db, case, Stage::UkSent)?;
    if progress(&cases::events(db, case.id)?, on).sent_on.is_some_and(|sent| on < sent) {
        return refuse("The answer cannot come before the complaint was sent.", &[]);
    }
    let text = Text::new("The Organization answered the complaint under DPA 2018 s.164A.");
    let event = add_note(db, case.id, text, on, json!({STAGE: Stage::UkAnswered}))?;
    if let Some(upload) = upload {
        storage::store(db, data, &case, Content::Upload(upload), Some(event), None)?;
    }
    Ok(event)
}

/// The Subject lodged the Complaint: record it, and keep the text that was lodged.
pub fn mark_lodged(db: &Transaction, data: &Path, case: i64, on: Date) -> Result<i64, CaseError> {
    not_in_future(on, "The date cannot be in the future.")?;
    let case = drafted(db, case)?;
    not_before_it_was_drafted(db, &case, on)?;
    if !progress(&cases::events(db, case.id)?, today()).authority_ready {
        let text = "The Complaint to the Supervisory Authority is not offered yet (UK: the s.164A step first).";
        return refuse(text, &[]);
    }
    let complaint = build(db, data, &case)?;
    let Some(authority) = &complaint.choice.authority else {
        return refuse("Choose the Supervisory Authority first.", &[]);
    };
    let event = cases::complaint_lodged(db, case.id, on)?;
    let name = authority_name(authority);
    let kept: Value = json!({"complaint": {
        "authority": authority.slug,
        "authority_name": name,
        "lang": complaint.lang,
        "subject_line": complaint.subject_line,
        "body": complaint.body,
    }});
    add_to_event(db, event, &[Text::new("Lodged with {authority}.").with("authority", name)], kept)?;
    Ok(event)
}
