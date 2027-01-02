// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Pages about Organizations and the Organization Lists.

use axum::{
    body::Body,
    http::{HeaderValue, header},
    response::Response,
};
use minijinja::context;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value as Json, json};

use super::{
    Ctx, Failure,
    fields::{Field, Fields, Kind, with},
    redirect,
    session::Say,
    view::{page, paged, value},
};
use crate::{
    db,
    i18n::{tr, tr_fmt},
    llm,
    model::{LocalOverride, Organization, OrganizationList, PendingContactChange, Record},
    organizations::{self, Error, loading, merge, overrides},
};

const PAGE_SIZE: i64 = 50;

/// What a change gave: the reader's sentence is said on the next page and gives None.
pub(super) fn said<T>(ctx: &Ctx, result: Result<T, Error>) -> Result<Option<T>, Failure> {
    match result {
        Ok(done) => Ok(Some(done)),
        Err(Error::Said(sentence)) => {
            ctx.say(Say::Error, sentence);
            Ok(None)
        }
        Err(Error::Db(rusqlite::Error::QueryReturnedNoRows)) => Err(Failure::NotFound),
        Err(Error::Db(error)) => Err(error.into()),
    }
}

/// `work` inside one transaction, which is kept only if it went well.
pub(super) fn write<T>(db: &mut Connection, work: impl FnOnce(&Connection) -> Result<T, Error>) -> Result<T, Error> {
    let db = db::write(db)?;
    let done = work(&db)?;
    db.commit()?;
    Ok(done)
}

fn organization(ctx: &Ctx) -> Result<Organization, Failure> {
    Organization::by_slug(&ctx.db, &ctx.params[0])?.ok_or(Failure::NotFound)
}

fn to_page(slug: &str) -> Response {
    redirect(&format!("/organizations/o/{slug}/"))
}

fn quality_label(quality: &str) -> String {
    match quality {
        "tested" => tr("tested"),
        "verified" => tr("verified"),
        "imported" => tr("imported"),
        "scraped" => tr("scraped"),
        "local" => crate::i18n::trc("quality", "local"),
        other => other.to_owned(),
    }
}

pub fn index(ctx: &mut Ctx) -> Result<Response, Failure> {
    let query = ctx.query.get("q").to_owned();
    let found = paged(ctx.query.get("page"), PAGE_SIZE, |limit, offset| {
        let (found, count) = organizations::search(&ctx.db, &query, limit, offset)?;
        let rows = found.iter().map(|row| with(row, json!({"quality_label": quality_label(&row.quality)})));
        Ok((rows.collect::<Vec<_>>(), count))
    })?;
    let pending: i64 =
        ctx.db.query_row("SELECT COUNT(*) FROM organizations_pendingcontactchange", [], |row| row.get(0))?;
    page(ctx, "organizations/list.html", context!(page => found, query, pending))
}

fn override_form() -> Fields {
    let fields = merge::overridable().map(|name| (String::from(name), String::from(name))).collect();
    Fields::new(vec![
        Field::new("field", Kind::Select(fields), tr("Field")),
        Field::new("value", Kind::Area { rows: 3 }, tr("Value"))
            .optional()
            .help(tr("Lists and domains: one per line. Yes/no fields: yes or no. Empty clears the value.")),
        Field::new("note", Kind::Text, tr("Note")).optional().max(500),
    ])
}

pub fn detail(ctx: &mut Ctx) -> Result<Response, Failure> {
    let organization = organization(ctx)?;
    if organization.obsolete && !organization.redirect_to.is_empty() {
        let moved = "{name} ({slug}) is obsolete; showing the record it moved to.";
        ctx.say(Say::Info, tr_fmt(moved, &[("name", &organization.name), ("slug", &organization.slug)]));
        return Ok(to_page(&organization.redirect_to));
    }
    let rows: Vec<Json> = overrides::field_rows(&organization)
        .into_iter()
        .map(|row| json!({"field": row.field, "value": row.value, "source": row.source, "conflicts": row.conflicts}))
        .collect();
    let domain_conflicts: Vec<Json> = overrides::domain_conflicts(&ctx.db, &organization)?
        .into_iter()
        .map(|(domain, other, source)| json!({"domain": domain, "organization": other, "source": source}))
        .collect();
    let shown: Vec<Json> =
        LocalOverride::all(&ctx.db, "WHERE organization_slug = ?1 ORDER BY field", [&organization.slug])?
            .iter()
            .map(|row| {
                let value = row.value.as_ref().map(overrides::display);
                with(row, json!({"value": value, "shown_note": overrides::shown_note(&row.note)}))
            })
            .collect();
    let pending = PendingContactChange::first(&ctx.db, "WHERE organization_id = ?1", [organization.id])?.is_some();
    let cases: i64 =
        ctx.db.query_row("SELECT COUNT(*) FROM cases_case WHERE organization_id = ?1", [organization.id], |row| {
            row.get(0)
        })?;
    let writes_to = organization.writes_to().map(|(channel, to)| (channel.as_str(), to));
    let seen = with(
        &organization,
        json!({
            "is_stub": organization.is_stub(),
            "has_contact": organization.has_contact(),
            "contact_confirmed": organization.contact_confirmed(),
            "writes_to": writes_to,
        }),
    );
    let context = context!(
        organization => value(seen), rows => value(rows), domain_conflicts => value(domain_conflicts),
        overrides => value(shown), form => override_form().view(), pending, cases,
        shown => llm::usable(&ctx.db)?,
    );
    page(ctx, "organizations/detail.html", context)
}

pub fn add_override(ctx: &mut Ctx) -> Result<Response, Failure> {
    let organization = organization(ctx)?;
    let form = override_form().fill(&ctx.form);
    if !organization.obsolete && !form.is_valid() {
        for field in form.fields.iter().filter(|field| !field.error.is_empty()) {
            ctx.say(Say::Error, field.error.clone());
        }
        return Ok(to_page(&organization.slug));
    }
    // An Organization that is gone is refused in there.
    let (slug, field, note) = (&organization.slug, form.get("field"), form.get("note"));
    let text = ctx.form.raw("value").to_owned();
    let saved = write(&mut ctx.db, |db| overrides::add_override(db, slug, field, &text, note));
    if let Some(saved) = said(ctx, saved)? {
        ctx.say(Say::Success, saved);
    }
    Ok(to_page(slug))
}

/// An Organization on no list, from "Open a Case": its slug, or None when something was wrong with it.
pub fn add(ctx: &mut Ctx) -> Result<Option<String>, Failure> {
    let [web, name, email] = ["web", "name", "email"].map(|field| ctx.form.get(field).to_owned());
    let added = write(&mut ctx.db, |db| {
        let new = overrides::create_stub(db, &web, &name)?;
        if let Some((_, known)) = new.writes_to().filter(|_| new.contact_confirmed() && !new.knows_only_devices()) {
            let text = "{web} belongs to {name}, which Unlist knows already. It writes to {address}.";
            let values: &[(&str, &dyn std::fmt::Display)] = &[("web", &web), ("name", &new.name), ("address", &known)];
            return Ok((new.slug.clone(), Some(tr_fmt(text, values))));
        }
        if !(new.contact_confirmed() && new.has_contact()) {
            overrides::add_override(db, &new.slug, "email", &email, "")?;
        }
        Ok((new.slug, None))
    });
    let Some((slug, known)) = said(ctx, added)? else { return Ok(None) };
    if let Some(known) = known {
        ctx.say(Say::Info, known);
    }
    Ok(Some(slug))
}

pub fn delete_override(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (slug, id) = (ctx.params[0].clone(), ctx.id(1)?);
    let removed = write(&mut ctx.db, |db| overrides::delete_override(db, &slug, id));
    if let Some(field) = said(ctx, removed)? {
        ctx.say(Say::Success, tr_fmt("Local override for {field} removed.", &[("field", &field)]));
    }
    Ok(to_page(&slug))
}

pub fn export(ctx: &mut Ctx) -> Result<Response, Failure> {
    let organization = organization(ctx)?;
    let record = overrides::contribution(&ctx.db, &organization)?;
    let mut response = Response::new(Body::from(serde_json::to_string_pretty(&record)? + "\n"));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json; charset=utf-8"));
    let name = format!("attachment; filename=\"{}.json\"", organization.slug);
    headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&name)?);
    Ok(response)
}

// --- The Organization Lists ----------------------------------------------------------------------

const LISTS: &str = "/organizations/lists/";

fn add_list_form() -> Fields {
    Fields::new(vec![Field::new("url", Kind::Url, tr("List URL")).max(500)])
}

pub fn lists(ctx: &mut Ctx) -> Result<Response, Failure> {
    let lists = OrganizationList::all(&ctx.db, "ORDER BY position, id", [])?;
    page(ctx, "organizations/lists.html", context!(lists => value(lists), form => add_list_form().view()))
}

fn list(ctx: &Ctx) -> Result<OrganizationList, Failure> {
    OrganizationList::get(&ctx.db, ctx.id(0)?).optional()?.ok_or(Failure::NotFound)
}

/// Subscribes and fetches once; the fetch is outside every transaction.
pub fn add_list(ctx: &mut Ctx) -> Result<Response, Failure> {
    let form = add_list_form().fill(&ctx.form);
    if !form.is_valid() {
        for field in form.fields.iter().filter(|field| !field.error.is_empty()) {
            ctx.say(Say::Error, field.error.clone());
        }
        return Ok(redirect(LISTS));
    }
    let added = loading::add_list(&mut ctx.db, form.get("url"));
    if let Some(id) = said(ctx, added)? {
        let added = OrganizationList::get(&ctx.db, id)?;
        if added.last_error.is_empty() {
            ctx.say(Say::Success, tr_fmt("Added {name}.", &[("name", &added.name)]));
        } else {
            let failed = "Added, but it could not be loaded: {error}";
            ctx.say(Say::Error, tr_fmt(failed, &[("error", &added.last_error)]));
        }
    }
    Ok(redirect(LISTS))
}

pub fn remove_list(ctx: &mut Ctx) -> Result<Response, Failure> {
    let list = list(ctx)?;
    if list.bundled {
        return Err(Failure::NotFound);
    }
    let removed = write(&mut ctx.db, |db| loading::remove_list(db, list.id));
    if said(ctx, removed)?.is_some() {
        ctx.say(Say::Success, tr_fmt("Removed {name}.", &[("name", &list.name)]));
    }
    Ok(redirect(LISTS))
}

pub fn move_list(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (id, up) = (list(ctx)?.id, ctx.form.get("direction") == "up");
    let moved = write(&mut ctx.db, |db| loading::move_list(db, id, up));
    said(ctx, moved)?;
    Ok(redirect(LISTS))
}

pub fn toggle_list(ctx: &mut Ctx) -> Result<Response, Failure> {
    let list = list(ctx)?;
    let changed = write(&mut ctx.db, |db| loading::set_list_enabled(db, list.id, !list.enabled));
    said(ctx, changed)?;
    Ok(redirect(LISTS))
}

pub fn update_lists(ctx: &mut Ctx) -> Result<Response, Failure> {
    let results = loading::update_lists(&mut ctx.db)?;
    let (total, failed) = (results.len(), results.iter().filter(|(_, ok)| !ok).count());
    if total == 0 {
        let nothing = "No subscribed lists to update. Bundled lists change only with a new Unlist release.";
        ctx.say(Say::Info, tr(nothing));
    } else if failed > 0 {
        let kept = "{failed} of {total} lists could not be updated; their previous version is kept.";
        ctx.say(Say::Error, tr_fmt(kept, &[("failed", &failed), ("total", &total)]));
    } else {
        ctx.say(Say::Success, tr_fmt("Updated {n} lists.", &[("n", &total)]));
    }
    Ok(redirect(LISTS))
}

// --- Contact changes -------------------------------------------------------------------------------

pub fn pending(ctx: &mut Ctx) -> Result<Response, Failure> {
    let changes = PendingContactChange::all(&ctx.db, "ORDER BY id", [])?
        .iter()
        .map(|change| {
            let organization = Organization::get(&ctx.db, change.organization_id)?;
            Ok(with(change, json!({"organization": organization, "rows": change.rows()})))
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    page(ctx, "organizations/pending.html", context!(changes => value(changes)))
}

pub fn decide(ctx: &mut Ctx) -> Result<Response, Failure> {
    let id = ctx.id(0)?;
    let accept = ctx.form.get("decision") == "accept";
    let decided = write(&mut ctx.db, |db| match accept {
        true => Ok(overrides::accept_contact_change(db, id)?),
        false => overrides::reject_contact_change(db, id),
    });
    if let Some(name) = said(ctx, decided)? {
        let text = match accept {
            true => "New contact for {name} accepted.",
            false => "Kept the old contact for {name} as a local override.",
        };
        ctx.say(Say::Success, tr_fmt(text, &[("name", &name)]));
    }
    Ok(redirect("/organizations/pending/"))
}
