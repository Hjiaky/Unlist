// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The Complaint page: the text to paste, the files that go with it, and how the authority can be
//! reached. Unlist never submits a Complaint.

use axum::{
    body::Body,
    http::{HeaderValue, header},
    response::Response,
};
use minijinja::{Value, context};
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde_json::json;

use super::{
    Ctx, Failure,
    fields::{Field, Fields, Kind, with},
    redirect,
    session::Say,
    view::{page, value},
};
use crate::{
    cases::{self, CaseError, change, read_first},
    complaints::{self, COMPLAINT_STATES, Complaint, Stage, authority_name},
    i18n::{now, today, tr},
    model::{Case, Organization, Record, Subject},
};

fn case(ctx: &Ctx) -> Result<Case, Failure> {
    Case::get(&ctx.db, ctx.id(0)?).optional()?.ok_or(Failure::NotFound)
}

/// What came of a step; a refusal is said on the next page.
fn told<T>(ctx: &Ctx, result: Result<T, CaseError>) -> Result<Option<T>, Failure> {
    match result {
        Ok(done) => Ok(Some(done)),
        Err(CaseError::Broken(error)) => Err(error.into()),
        Err(CaseError::Files(error)) => Err(error.into()),
        Err(refused) => {
            ctx.say(Say::Error, refused.to_string());
            Ok(None)
        }
    }
}

fn day_field() -> Field {
    Field::new("on", Kind::Date, tr("On")).value(today())
}

fn day_form() -> Fields {
    Fields::new(vec![day_field()])
}

fn answer_form() -> Fields {
    let file = Field::new("file", Kind::File { accept: "" }, tr("The answer (.eml) or another file"));
    Fields::new(vec![day_field(), file.optional().help(tr("Kept as evidence."))])
}

/// For `cases/_complaint_panel.html` on the page of a Case: `shown`, and the `progress` if it is.
pub fn panel(db: &Connection, case: &Case) -> rusqlite::Result<Value> {
    let shown = COMPLAINT_STATES.contains(&case.state);
    let progress = complaints::progress(&cases::events(db, case.id)?, today());
    Ok(context!(shown, progress => value(progress)))
}

fn describe(complaint: &Complaint) -> Value {
    let choice = &complaint.choice;
    let options: Vec<_> =
        choice.candidates.iter().map(|authority| (&authority.slug, authority_name(authority))).collect();
    value(json!({
        "authority": choice.authority,
        "choice": {
            "name": choice.authority.as_ref().map(authority_name),
            "rule": choice.rule,
            "candidates": options,
            "options": options,
        },
        "lang": complaint.lang,
        "subject_line": complaint.subject_line,
        "body": complaint.body,
    }))
}

pub fn show(ctx: &mut Ctx) -> Result<Response, Failure> {
    let case = case(ctx)?;
    if !COMPLAINT_STATES.contains(&case.state) {
        if told(ctx, complaints::check_allowed(&ctx.db, &case))?.is_some() {
            ctx.say(Say::Error, tr("Draft the Complaint first (“Draft a Complaint” on the Case page)."));
        }
        return Ok(redirect(&format!("/cases/{}/", case.id)));
    }
    let data = &ctx.app.data;
    let lodged = complaints::lodged(&ctx.db, &case)?;
    let progress = complaints::progress(&cases::events(&ctx.db, case.id)?, today());
    let (mut uk_letter, mut complaint, mut checks) = (None, None, None);
    // While a reply waits to be read, the text would say what the reply may contradict.
    if lodged.is_none() && told(ctx, read_first(&ctx.db, &case))?.is_some() {
        if progress.stage == Stage::UkOrganization {
            uk_letter = told(ctx, complaints::uk_letter(&ctx.db, data, &case))?;
        }
        if progress.authority_ready {
            complaint = told(ctx, complaints::build(&ctx.db, data, &case))?;
        }
        if uk_letter.is_some() || complaint.is_some() {
            checks = told(ctx, complaints::checks(&ctx.db, data, &case))?;
        }
    }
    let about = json!({
        "subject": Subject::get(&ctx.db, case.subject_id)?,
        "organization": Organization::get(&ctx.db, case.organization_id)?,
    });
    let (uk_mailto, uk_mailto_whole) = uk_letter.as_ref().map(|letter| letter.mailto(ctx.on_windows())).unzip();
    let context = context!(
        case => value(with(&case, about)),
        lodged_text => value(lodged.as_ref().map(|event| &event.details["complaint"])),
        lodged => value(&lodged),
        progress => value(progress),
        uk_mailto, uk_mailto_whole,
        uk_letter => value(&uk_letter),
        checks => value(&checks),
        complaint => complaint.as_ref().map(describe),
        day_form => day_form().view(),
        answer_form => answer_form().view(),
    );
    page(ctx, "cases/complaint.html", context)
}

/// Take one step in a transaction of its own, and go back to the page of the Complaint.
fn step(
    ctx: &mut Ctx,
    work: impl FnOnce(&Transaction, i64) -> Result<i64, CaseError>,
    done: Option<&str>,
) -> Result<Response, Failure> {
    let case = case(ctx)?.id;
    let taken = change(&mut ctx.db, |db| work(db, case));
    if let (Some(_), Some(done)) = (told(ctx, taken)?, done) {
        ctx.say(Say::Success, tr(done));
    }
    Ok(redirect(&format!("/cases/{case}/complaint/")))
}

pub fn authority(ctx: &mut Ctx) -> Result<Response, Failure> {
    let slug = ctx.form.get("authority").to_owned();
    step(ctx, |db, case| complaints::choose_authority(db, case, &slug), None)
}

pub fn uk_skip(ctx: &mut Ctx) -> Result<Response, Failure> {
    step(ctx, complaints::skip_uk_step, None)
}

pub fn uk_sent(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (data, on) = (ctx.app.data.clone(), day_form().fill(&ctx.form).day("on"));
    step(ctx, |db, case| complaints::uk_letter_sent(db, &data, case, day(on, "Enter a date.")?), None)
}

pub fn uk_answered(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (data, on) = (ctx.app.data.clone(), answer_form().fill(&ctx.form).day("on"));
    let upload = ctx.form.take_file("file");
    let work = |db: &Transaction, case| {
        complaints::uk_letter_answered(db, &data, case, day(on, "Enter a date.")?, upload.as_ref())
    };
    step(ctx, work, None)
}

pub fn mark_lodged(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (data, on) = (ctx.app.data.clone(), day_form().fill(&ctx.form).day("on"));
    let work = |db: &Transaction, case| {
        complaints::mark_lodged(db, &data, case, day(on, "Enter the day the Complaint was lodged.")?)
    };
    step(ctx, work, Some("Marked as lodged. The Supervisory Authority takes it from here."))
}

fn day(on: Option<jiff::civil::Date>, missing: &str) -> Result<jiff::civil::Date, CaseError> {
    on.ok_or_else(|| CaseError::Say(tr(missing)))
}

// --- Files ---------------------------------------------------------------------------------------

/// A file to download, or back to the Case with the reason why there is none. Like the page, it is not
/// made while a reply waits to be read.
fn download(
    ctx: &Ctx,
    case: &Case,
    content: Result<Vec<u8>, CaseError>,
    (kind, name): (&'static str, &str),
) -> Result<Response, Failure> {
    let Some(content) = told(ctx, content)? else {
        return Ok(redirect(&format!("/cases/{}/", case.id)));
    };
    let mut response = Response::new(Body::from(content));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    let name = format!("attachment; filename=\"{}-{name}\"", case.reference); // letters and digits of ours
    headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&name)?);
    Ok(response)
}

/// The UK letter for the mail app.
pub fn uk_email(ctx: &mut Ctx) -> Result<Response, Failure> {
    let case = case(ctx)?;
    let letter = read_first(&ctx.db, &case).and_then(|()| complaints::uk_letter(&ctx.db, &ctx.app.data, &case));
    let name = Subject::get(&ctx.db, case.subject_id)?.name;
    let email = letter.map(|letter| letter.email(&name, now()));
    download(ctx, &case, email, ("message/rfc822", "uk-complaint-to-organization.eml"))
}

pub fn evidence(ctx: &mut Ctx) -> Result<Response, Failure> {
    let case = case(ctx)?;
    // What was lodged does not change any more.
    let read = if complaints::lodged(&ctx.db, &case)?.is_some() { Ok(()) } else { read_first(&ctx.db, &case) };
    let bundle = read.and_then(|()| complaints::bundle(&ctx.db, &ctx.app.data, &case));
    download(ctx, &case, bundle, ("application/zip", "complaint-evidence.zip"))
}
