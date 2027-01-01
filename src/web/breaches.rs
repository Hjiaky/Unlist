// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Pages about the breach catalogue. Only the "Update breach list" button fetches anything.

use axum::response::Response;
use minijinja::context;
use rusqlite::Connection;
use serde_json::{Value as Json, json};

use super::{
    Ctx, Failure,
    fields::with,
    forms,
    organizations::{said, write},
    redirect,
    session::Say,
    subjects,
    view::{page, paged, value},
};
use crate::{
    breaches::{self, NOT_A_CLAIM},
    i18n::{tr, trn},
    model::{Breach, Organization, Record},
};

const PAGE_SIZE: i64 = 50;
const SEARCH_LIMIT: i64 = 20;

fn catalogue(db: &Connection) -> rusqlite::Result<Option<Json>> {
    Ok(breaches::catalogue(db)?
        .map(|c| json!({"bundled": c.bundled, "count": c.count, "fetched_at": c.fetched_at.to_string()})))
}

fn shown(breach: &Breach) -> Json {
    with(breach, json!({"plain_description": breach.plain_description(), "excluded": breach.excluded()}))
}

pub fn index(ctx: &mut Ctx) -> Result<Response, Failure> {
    let assignments: i64 = ctx.db.query_row("SELECT COUNT(*) FROM breaches_breachassignment", [], |row| row.get(0))?;
    let subjects = crate::subjects::all(&ctx.db)?;
    let context = context!(catalogue => value(catalogue(&ctx.db)?), subjects => value(subjects), assignments);
    page(ctx, "breaches/index.html", context)
}

pub fn update(ctx: &mut Ctx) -> Result<Response, Failure> {
    let fetched = breaches::update(&mut ctx.db);
    if let Some(count) = said(ctx, fetched)? {
        let text = "Breach list updated from Have I Been Pwned: {count} breaches.";
        ctx.say(Say::Success, trn(text, text, count as i64).replace("{count}", &count.to_string()));
    }
    Ok(redirect("/breaches/"))
}

pub fn subject(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subjects::subject(ctx, 0)?;
    let rows: Vec<Json> = breaches::rows_for_subject(&ctx.db, subject.id)?
        .iter()
        .map(|row| {
            json!({
                "organization": row.organization, "breach": shown(&row.breach), "case": row.case,
                "timing": row.timing.key(), "timing_text": row.timing.text(),
            })
        })
        .collect();
    let context = context!(
        subject => value(subject), rows => value(rows), catalogue => value(catalogue(&ctx.db)?),
        not_a_claim => tr(NOT_A_CLAIM),
    );
    page(ctx, "breaches/subject.html", context)
}

/// Breaches without a domain, which no Organization can claim by domain, with their hand assignments.
pub fn assign_list(ctx: &mut Ctx) -> Result<Response, Failure> {
    let query = ctx.query.get("q").to_owned();
    let found = paged(ctx.query.get("page"), PAGE_SIZE, |limit, offset| {
        let (found, count) = breaches::without_domain(&ctx.db, &query, limit, offset)?;
        let rows = found
            .iter()
            .map(|breach| Ok(with(breach, json!({"assigned_to": breaches::assigned_to(&ctx.db, &breach.name)?}))))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((rows, count))
    })?;
    page(ctx, "breaches/assign_list.html", context!(page => found, query))
}

fn breach(ctx: &Ctx) -> Result<Breach, Failure> {
    let name = forms::decode_part(&ctx.params[0]);
    Breach::first(&ctx.db, "WHERE name = ?1", [name])?.ok_or(Failure::NotFound)
}

fn show_assign(ctx: &Ctx, breach: &Breach) -> Result<Response, Failure> {
    let query = ctx.query.get("q");
    let organizations: Vec<Organization> = breaches::search_organizations(&ctx.db, query, SEARCH_LIMIT)?;
    let assignment = breaches::assigned_to(&ctx.db, &breach.name)?.map(|to| json!({"organization": to}));
    let context = context!(
        breach => value(shown(breach)), assignment => value(assignment), query,
        organizations => value(organizations), limit => SEARCH_LIMIT,
    );
    page(ctx, "breaches/assign.html", context)
}

pub fn assign(ctx: &mut Ctx) -> Result<Response, Failure> {
    show_assign(ctx, &breach(ctx)?)
}

pub fn assign_post(ctx: &mut Ctx) -> Result<Response, Failure> {
    let breach = breach(ctx)?;
    let slug = ctx.form.get("organization").to_owned();
    let done = write(&mut ctx.db, |db| breaches::assign(db, &breach, &slug));
    match said(ctx, done)? {
        Some(done) => {
            ctx.say(Say::Success, done);
            Ok(redirect(&format!("/breaches/assign/{}/", forms::encode(&breach.name))))
        }
        None => show_assign(ctx, &breach),
    }
}

pub fn assign_remove(ctx: &mut Ctx) -> Result<Response, Failure> {
    let name = forms::decode_part(&ctx.params[0]);
    breaches::unassign(&ctx.db, &name)?;
    ctx.say(Say::Success, tr("Assignment removed."));
    Ok(redirect(&format!("/breaches/assign/{}/", forms::encode(&name))))
}
