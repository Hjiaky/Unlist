// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Opening a Case, and preparing its letters: who it goes to, under which law, and what it says.
//! Nothing here leaves; `sending` does that after the approval.

use std::path::Path;

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::json;

use super::{
    CaseError, EventKind, add_note, history, one_line, rechecks, record, refuse,
    steps::{Letter, draft_step},
};
use crate::{
    deadlines::Jurisdiction,
    i18n::{Lang, Text, now, tr, tr_fmt, with_lang},
    letters,
    lifecycle::{Action, DraftKind, Request, State},
    model::{Case, Channel, Detail, Draft, DraftStatus, Event, Organization, Record, Subject},
    secrets,
    subjects::require_consent,
};

// No 0/O, 1/I: the code is read and typed by people.
pub const REFERENCE_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

/// A short unique code such as `U-7KQ3`; longer if the short ones run out.
fn new_reference(db: &Connection) -> Result<String, CaseError> {
    for attempt in 0..40 {
        let random = secrets::random::<7>();
        let letters = random.iter().take(4 + attempt / 10).map(|byte| REFERENCE_ALPHABET[usize::from(byte % 32)]);
        let code = format!("U-{}", letters.map(char::from).collect::<String>());
        let taken = db.query_row("SELECT 1 FROM cases_case WHERE reference = ?1", [&code], |_| Ok(())).optional()?;
        if taken.is_none() {
            return Ok(code);
        }
    }
    refuse("Could not find a free reference code.", &[])
}

/// The address a Subject's letters are sent from.
pub fn sender(db: &Connection, subject: &Subject) -> Result<String, CaseError> {
    match subject.mailboxes(db)?.into_iter().next() {
        Some(mailbox) => Ok(mailbox.email),
        None => {
            let text = "{subject} has no email address yet. Add one before anything is drafted.";
            refuse(text, &[("subject", &subject.name)])
        }
    }
}

/// How and where to write to an Organization, if that is settled.
fn check_contact(organization: &Organization) -> Result<(Channel, &str), CaseError> {
    let name: &[(&str, &dyn std::fmt::Display)] = &[("organization", &organization.name)];
    if !organization.contact_confirmed() {
        return refuse(
            "The contact of {organization} has not been confirmed. Confirm it on the Organization's page (add it as a \
             local override) before the first request.",
            name,
        );
    }
    match organization.writes_to() {
        Some(contact) => Ok(contact),
        None => {
            refuse("Unlist knows no email address, web form or postal address for {organization}. Add one first.", name)
        }
    }
}

/// Refuse where the letters' law plainly does not apply.
fn check_law(subject: &Subject, organization: &Organization) -> Result<(), CaseError> {
    if letters::swiss_only(organization, subject) {
        return refuse(
            "{organization} is only relevant in Switzerland, where Swiss law applies between it and {subject}. \
             Unlist's letters rest on the GDPR, so it does not write this one.",
            &[("organization", &organization.name), ("subject", &subject.name)],
        );
    }
    Ok(())
}

/// (law, language) of a letter of this kind. A new request is made under today's rules.
fn letter_rules(db: &Connection, data: &Path, case: &Case, kind: &str) -> rusqlite::Result<(Jurisdiction, String)> {
    let subject = Subject::get(db, case.subject_id)?;
    let organization = Organization::get(db, case.organization_id)?;
    let request = DraftKind::parse(kind).and_then(DraftKind::request);
    let law = if request.is_some() { history::law_now(&organization, &subject) } else { history::case_law(db, case)? };
    let lang = letters::request_language(&organization, &subject);
    Ok((law, letters::template_language(data, kind, &lang, law.as_str())))
}

/// Open a Case for a Subject at an Organization and draft its first request: an Access Request (ask,
/// then delete), or a Removal Request when `direct_removal`.
pub fn open_case(
    db: &Transaction,
    data: &Path,
    subject: i64,
    organization: i64,
    direct_removal: bool,
    on: Date,
) -> Result<Case, CaseError> {
    let (subject, organization) = (Subject::get(db, subject)?, Organization::get(db, organization)?);
    require_consent(db, &subject)?;
    check_law(&subject, &organization)?;
    if organization.obsolete {
        let text = "{organization} no longer exists. Use the Organization that took it over.";
        return refuse(text, &[("organization", &organization.name)]);
    }
    let existing = Case::first(db, "WHERE subject_id = ?1 AND organization_id = ?2", [subject.id, organization.id])?;
    if let Some(case) = existing {
        let text = "{subject} already has a Case at {organization} ({case}). Reopen it instead.";
        let values: &[(&str, &dyn std::fmt::Display)] =
            &[("subject", &subject.name), ("organization", &organization.name), ("case", &case.reference)];
        return Err(CaseError::Exists(case.id, tr_fmt(text, values)));
    }
    // Who wrote to the Subject does know the address.
    let wrote = "SELECT EXISTS (SELECT 1 FROM mail_discovery WHERE subject_id = ?1 AND organization_id = ?2)";
    if organization.knows_only_devices()
        && !db.query_row(wrote, [subject.id, organization.id], |row| row.get::<_, bool>(0))?
    {
        let text = "{organization} knows people only by: {by}. A letter would find nothing there, and tell it the name \
                    and email address. Use its own page on the phone or in the browser instead. If you know better, \
                    change “recognises-by” on the Organization's page.";
        let values: &[(&str, &dyn std::fmt::Display)] =
            &[("organization", &organization.name), ("by", &organization.recognises_people_by())];
        return refuse(text, values);
    }
    check_contact(&organization)?;
    sender(db, &subject)?;
    db.execute(
        "INSERT INTO cases_case (reference, state, request, result, direct_removal, recheck_override, created_at, \
         updated_at, organization_id, subject_id) VALUES (?1, ?2, '', '', ?3, '', ?4, ?4, ?5, ?6)",
        params![new_reference(db)?, State::Found, direct_removal, now(), organization.id, subject.id],
    )?;
    let case = Case::get(db, db.last_insert_rowid())?;
    let text = if direct_removal {
        "Case opened for {subject} at {organization}, asking removal directly."
    } else {
        "Case opened for {subject} at {organization}, asking an Access Request first."
    };
    let text = Text::new(text).with("subject", subject.name).with("organization", organization.name);
    record(db, &case, EventKind::Opened, on, &[text], json!({}))?;
    rechecks::prepare_request(db, data, case.id, "", on)?;
    Ok(Case::get(db, case.id)?)
}

/// The draft the send with this event was about.
pub(super) fn draft_of(db: &Connection, event: &Event) -> rusqlite::Result<Option<Draft>> {
    Draft::first(db, "WHERE id = ?1 AND case_id = ?2", params![event.details["draft"].as_i64(), event.case_id])
}

/// What the letter's template needs.
fn context(
    db: &Connection,
    case: &Case,
    kind: DraftKind,
    law: Jurisdiction,
    lang: &str,
    given: &[String],
) -> Result<serde_json::Value, CaseError> {
    let subject = Subject::get(db, case.subject_id)?;
    let organization = Organization::get(db, case.organization_id)?;
    let events = history::events(db, case.id)?;
    let sent = events.iter().rfind(|event| history::starts_round(event));
    let original = sent.map(|event| draft_of(db, event)).transpose()?.flatten();
    let request = Request::parse(&case.request);
    let mut context = json!({
        "jurisdiction": law,
        "reference": case.reference,
        "subject_name": subject.name,
        "subject_email": sender(db, &subject)?,
        "organization_name": organization.name,
        "is_broker": organization.broker,
        "by_email": original.as_ref().is_none_or(|draft| draft.channel == Channel::Email),
    });
    if kind.request().is_some() {
        context["identifying_details"] = json!(letters::identifying_lines(&organization, &subject.details(db)?, lang));
    }
    match kind {
        DraftKind::RemovalRequest => {
            context["erasure_grounds"] = json!(letters::default_erasure_grounds(&organization));
        }
        DraftKind::Reminder => {
            let due = history::case_deadline(db, case)?.and_then(|deadline| deadline.due_date);
            context["original_kind"] = json!(request.unwrap_or(Request::Access).draft());
            context["asked_again"] = json!(original.as_ref().is_some_and(|draft| draft.kind == DraftKind::Reconsider));
            context["original_date"] = json!(letters::format_date(sent.map(|event| event.occurred_on), lang));
            context["deadline_date"] = json!(letters::format_date(due, lang));
            context["original_body"] = json!(original.map_or(String::new(), |draft| draft.body));
        }
        DraftKind::Reconsider => {
            context["original_kind"] = json!(request.map(Request::draft));
            let answer =
                events.iter().filter(|event| event.is(EventKind::Refused) || event.is(EventKind::ListingFound));
            if let Some(answer) = answer.max_by_key(|event| (event.occurred_on, event.id)) {
                context["refusal_date"] = json!(letters::format_date(Some(answer.occurred_on), lang));
                // The letters end the sentence.
                context["cited_exception"] = json!(answer.exception_text.trim().trim_end_matches('.'));
            }
        }
        // Without details the question was which data is meant, and the answer is: all of it.
        DraftKind::DetailsReply if given.is_empty() => context["covers_all_data"] = json!(true),
        DraftKind::DetailsReply => context["details"] = json!(given),
        _ => {}
    }
    Ok(context)
}

/// Prepare a letter for approval. `again` is a follow-up that bounced: its text goes out once more as
/// it was approved.
pub(super) fn create(
    db: &Transaction,
    case: &Case,
    kind: DraftKind,
    back: State,
    letter: &Letter,
    again: Option<Draft>,
) -> Result<i64, CaseError> {
    let subject = Subject::get(db, case.subject_id)?;
    let organization = Organization::get(db, case.organization_id)?;
    require_consent(db, &subject)?;
    let sender = sender(db, &subject)?;
    check_law(&subject, &organization)?;
    let (channel, recipient) = check_contact(&organization)?;
    let (law, lang, subject_line, body) = match again {
        Some(draft) => (draft.jurisdiction, draft.lang, draft.subject_line, draft.body),
        None => {
            let (law, lang) = letter_rules(db, letter.data, case, kind.as_str())?;
            let context = context(db, case, kind, law, &lang, letter.details)?;
            let (subject_line, body) = letters::render(letter.data, kind.as_str(), &lang, &context)?;
            (law.as_str().to_owned(), lang, subject_line, body)
        }
    };
    db.execute(
        "INSERT INTO cases_draft (kind, lang, channel, recipient, sender, subject_line, body, status, return_state, \
         created_at, message_id, case_id, jurisdiction) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, '', ?11, ?12)",
        params![
            kind,
            lang,
            channel,
            recipient,
            sender,
            subject_line,
            body,
            DraftStatus::AwaitingApproval,
            back,
            now(),
            case.id,
            law
        ],
    )?;
    Ok(db.last_insert_rowid())
}

/// Change the text of a draft awaiting approval. The reference code must stay in the subject line.
pub fn edit_draft(db: &Transaction, draft: i64, subject_line: &str, body: &str, on: Date) -> Result<(), CaseError> {
    let draft = Draft::get(db, draft)?;
    let case = Case::get(db, draft.case_id)?;
    let subject_line = one_line(subject_line);
    if draft.status != DraftStatus::AwaitingApproval {
        return refuse("Only a draft awaiting approval can be changed.", &[]);
    }
    if !subject_line.contains(&case.reference) {
        let text = "Keep the reference code {case} in the subject line, so replies can be matched.";
        return refuse(text, &[("case", &case.reference)]);
    }
    db.execute(
        "UPDATE cases_draft SET subject_line = ?2, body = ?3 WHERE id = ?1",
        params![draft.id, subject_line, body.replace("\r\n", "\n")],
    )?;
    add_note(db, case.id, Text::new("The Operator edited the draft."), on, json!({"draft": draft.id}))?;
    Ok(())
}

// --- Identifying details -------------------------------------------------------------------------

/// The language a details reply for this Case is written in.
pub fn details_language(db: &Connection, data: &Path, case: &Case) -> rusqlite::Result<String> {
    Ok(letter_rules(db, data, case, DraftKind::DetailsReply.as_str())?.1)
}

/// One identifying detail as a line of a details reply, such as `Customer number: 12345`.
pub fn detail_line(detail: &Detail, lang: &str) -> String {
    let label = match letters::detail_label(&detail.kind, lang) {
        Some(label) => label.to_owned(),
        None => with_lang(Lang::from_code(lang), || detail.kind_label()), // the letter's language, not the reader's
    };
    format!("{label}: {}", detail.value)
}

/// The Subject's details the Organization is known to ask for (pre-selected in the picker).
pub fn suggested_details(db: &Connection, data: &Path, case: &Case) -> rusqlite::Result<Vec<i64>> {
    let details = Subject::get(db, case.subject_id)?.details(db)?;
    let organization = Organization::get(db, case.organization_id)?;
    let lang = details_language(db, data, case)?;
    let wanted = letters::identifying_lines(&organization, &details, &lang);
    Ok(details.iter().filter(|detail| wanted.contains(&detail_line(detail, &lang))).map(|detail| detail.id).collect())
}

/// Draft the reply to a paused Case's question: exactly the chosen details of the Case's Subject. A
/// question about which data is meant is answered with "all of it", without details.
///
/// `number` is an advertising ID or a cookie number for this one reply. It is stored nowhere else.
pub fn send_details(
    db: &Transaction,
    data: &Path,
    case: i64,
    chosen: &[i64],
    number: &str,
    on: Date,
) -> Result<(), CaseError> {
    use crate::lifecycle::Question::Clarification;
    let now = Case::get(db, case)?;
    let mut lines = Vec::new();
    if history::demands(&history::events(db, case)?).0 != Some(Clarification) {
        let details = Subject::get(db, now.subject_id)?.details(db)?;
        let lang = details_language(db, data, &now)?;
        let number = one_line(number);
        if chosen.is_empty() && number.is_empty() {
            return refuse("Choose at least one detail to send.", &[]);
        }
        if chosen.iter().any(|id| details.iter().all(|detail| detail.id != *id)) {
            return refuse("Only the Subject's own details can be sent.", &[]);
        }
        let chosen = details.iter().filter(|detail| chosen.contains(&detail.id));
        lines.extend(chosen.map(|detail| detail_line(detail, &lang)));
        lines.extend(Some(number).filter(|number| !number.is_empty()));
    }
    draft_step(db, case, Action::SendDetails, on, &Letter { data, details: &lines })
}

// --- Letter of authority -------------------------------------------------------------------------

/// Write a dated letter of authority for this Case's Organization only, and record it. Returns the
/// event's number.
///
/// A fresh letter each time: never reused for another Organization or a later date. The text is kept in
/// the event so it can be printed again for this Case.
pub fn authority_letter(
    db: &Transaction,
    data: &Path,
    case: i64,
    operator_name: &str,
    on: Date,
) -> Result<i64, CaseError> {
    const KIND: &str = "authority_letter";
    let operator_name = one_line(operator_name);
    if operator_name.is_empty() {
        return Err(CaseError::Say(tr("Enter the Operator's name for the letter.")));
    }
    let case = Case::get(db, case)?;
    let subject = Subject::get(db, case.subject_id)?;
    let organization = Organization::get(db, case.organization_id)?;
    require_consent(db, &subject)?;
    let (law, lang) = letter_rules(db, data, &case, KIND)?;
    let mut context = json!({
        "jurisdiction": law,
        "reference": case.reference,
        "subject_name": subject.name,
        "subject_email": sender(db, &subject)?,
        "organization_name": organization.name,
        "operator_name": operator_name,
        "letter_date": letters::format_date(Some(on), &lang),
    });
    if subject.is_child() && !subject.parental_responsibility.is_empty() {
        context["parent_name"] = json!(subject.parental_responsibility);
    }
    let (subject_line, letter) = letters::render(data, KIND, &lang, &context)?;
    let text = Text::new("Letter of authority for {organization} written, dated {date}.")
        .with("organization", organization.name)
        .with("date", on);
    let details = json!({
        "organization": organization.slug,
        "operator_name": operator_name,
        "lang": lang,
        "subject_line": subject_line,
        "letter": letter,
    });
    Ok(record(db, &case, EventKind::AuthorityLetter, on, &[text], details)?)
}
