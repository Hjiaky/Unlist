// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Pages about the people Unlist acts for.

use std::path::Path;

use axum::response::Response;
use jiff::Timestamp;
use minijinja::context;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

use super::{
    Ctx, Failure,
    cases::sentence,
    fields::{Field, Fields, Kind, with},
    home::{chosen_view, remember_view},
    redirect,
    session::Say,
    view::{page, value},
};
use crate::{
    backup,
    cases::{CaseError, change, open_case},
    countries::COUNTRIES,
    household::{self, Line},
    i18n::{fill, today, tr, tr_fmt, trc, trn},
    model::{self, Consent, ImportRun, Organization, Record, Subject},
    subjects::{self, DETAIL_KINDS},
};

pub fn subject(ctx: &Ctx, index: usize) -> Result<Subject, Failure> {
    Subject::get(&ctx.db, ctx.id(index)?).optional()?.ok_or(Failure::NotFound)
}

fn describe(ctx: &Ctx, subject: &Subject) -> Result<Json, Failure> {
    Ok(with(
        subject,
        json!({
            "is_child": subject.is_child(),
            "needs_own_involvement": subject.needs_own_involvement(),
            "has_active_consent": subject.has_active_consent(&ctx.db)?,
        }),
    ))
}

pub fn list(ctx: &mut Ctx) -> Result<Response, Failure> {
    let all = subjects::all(&ctx.db)?;
    let subjects = all.iter().map(|subject| describe(ctx, subject)).collect::<Result<Vec<_>, _>>()?;
    page(ctx, "subjects/list.html", context!(subjects => value(subjects)))
}

// --- One Subject -----------------------------------------------------------------------------------

/// Which columns of the board each tab of a Subject's page shows.
fn tab_columns(tab: &str) -> &'static [&'static str] {
    match tab {
        "needs" => &["you"],
        "open" => &["found", "you", "subject", "waiting"],
        "done" => &["done"],
        _ => &["found", "you", "subject", "waiting", "done"],
    }
}

/// The Subject's mail: a live mailbox or imports, and when it was last read.
fn mail_status(db: &Connection, subject: i64) -> rusqlite::Result<Json> {
    let live = "WHERE mailbox_id IN (SELECT id FROM subjects_mailbox WHERE subject_id = ?1 AND mode = 'live') \
                ORDER BY id";
    let live = model::Connection::first(db, live, [subject])?;
    let run = ImportRun::first(db, "WHERE subject_id = ?1 ORDER BY started_at DESC, id DESC", [subject])?;
    let imported = run.as_ref().map(|run| run.finished_at.unwrap_or(run.started_at));
    let scanned = live.as_ref().and_then(|live| live.last_scan_at);
    Ok(json!({
        "mode_label": subjects::mode_label(if live.is_some() { "live" } else { "import" }),
        "live": live.map(|live| live.mailbox_id),
        "last": imported.max(scanned),
        "scanned": scanned.is_some() && scanned >= imported,
        "imported": imported.is_some(),
    }))
}

/// The Subject's hub: their mail, five counts, and their Cases as a table or a board.
pub fn detail(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let (db, id) = (&ctx.db, subject.id);
    let view = chosen_view(ctx);
    let tabs = [
        ("all", trc("Cases", "All")),
        ("needs", tr("Needs you")),
        ("open", trc("Cases", "Open")),
        ("done", trc("Cases", "Done")),
    ];
    let tab = tabs.iter().map(|(key, _)| *key).find(|key| *key == ctx.query.get("tab")).unwrap_or("all");

    let cases = household::cases(db, "WHERE c.subject_id = ?1 ORDER BY o.name, c.id", [id])?;
    let drafts = household::drafts_awaiting(db, Some(id))?;
    let mut lines = household::lines(db, &cases, &drafts)?;
    let count = |column: &str| lines.iter().filter(|line| line.column == column).count() as i64;
    // Every Organization known to hold this Subject's data: with a Case, or found in the mail.
    let (organizations, brokers): (i64, i64) = db.query_row(
        "SELECT count(*), total(broker) FROM organizations_organization WHERE id IN (SELECT organization_id FROM \
         cases_case WHERE subject_id = ?1 UNION SELECT organization_id FROM mail_discovery WHERE subject_id = ?1 \
         AND status != 'ignored')",
        [id],
        |row| Ok((row.get(0)?, row.get::<_, f64>(1)? as i64)),
    )?;
    let discoveries = format!("/mail/subjects/{id}/discoveries/");
    let counts = [
        (tr("Organizations"), organizations, discoveries.clone()),
        (tr("Brokers"), brokers, format!("{discoveries}?broker=yes")),
        (tr("Need you"), count("you"), format!("/subjects/{id}/?tab=needs")),
        (tr("Waiting"), count("waiting"), format!("/cases/?subject={id}&state=waiting")),
        (trc("Cases", "Done"), count("done"), format!("/subjects/{id}/?tab=done")),
    ];
    let columns = tab_columns(tab);
    lines.retain(|line| columns.contains(&line.column));
    let found = if columns.contains(&"found") { household::new_discoveries(db, Some(id))? } else { Vec::new() };
    let unassigned: i64 = db.query_row(
        "SELECT count(*) FROM mail_unassignedsender WHERE subject_id = ?1 AND status = 'open'",
        [id],
        |row| row.get(0),
    )?;
    let withdrawn =
        Consent::first(db, "WHERE subject_id = ?1 AND withdrawn_at IS NOT NULL ORDER BY withdrawn_at DESC", [id])?;
    let consent = subject.consent(db)?.map(|consent| with(&consent, json!({"scope_text": consent.scope_text()})));
    let details: Vec<Json> =
        subject.details(db)?.iter().map(|detail| with(detail, json!({"kind_label": detail.kind_label()}))).collect();
    let context = context!(
        subject => value(describe(ctx, &subject)?), mail => value(mail_status(db, id)?), counts => value(counts),
        tabs => value(tabs), tab, view, has_drafts => !drafts.is_empty(), found => found.len(), unassigned,
        toggle_query => if tab == "all" { String::new() } else { format!("tab={tab}&") },
        mailboxes => value(subject.mailboxes(db)?), details => value(details),
        consent => value(consent), last_withdrawn => value(withdrawn),
    );
    let cases = match view {
        "board" => {
            let all = format!("/cases/?subject={id}");
            context!(columns => value(household::board(&lines, &found, &discoveries, &all)))
        }
        _ => context!(rows => value(lines.iter().map(Line::view).collect::<Vec<_>>())),
    };
    Ok(remember_view(ctx, page(ctx, "subjects/detail.html", context!(..context, ..cases))?))
}

// --- Brokers --------------------------------------------------------------------------------------

/// What no mail shows: the Brokers of the Subject's country, and the companies that know only devices.
/// Without those that have a Case already.
fn possible_brokers(db: &Connection, subject: &Subject) -> rusqlite::Result<Vec<Organization>> {
    let which = "WHERE NOT obsolete AND (broker OR recognises_by != '[]') \
                 AND (relevant_countries = '[]' OR EXISTS (SELECT 1 FROM json_each(relevant_countries) \
                      WHERE value IN ('all', lower(?2)))) \
                 AND id NOT IN (SELECT organization_id FROM cases_case WHERE subject_id = ?1) \
                 ORDER BY name COLLATE NOCASE, id";
    let mut found = Organization::all(db, which, params![subject.id, subject.country])?;
    found.retain(|organization| organization.broker || organization.knows_only_devices());
    Ok(found)
}

/// What a Broker of these categories deals in.
fn deals_in(organization: &Organization) -> String {
    let kinds = [
        ("addresses", tr("names and addresses")),
        ("credit agency", tr("payment history and credit scores")),
        ("ads", tr("profiles for advertising")),
    ];
    let has = |kind: &str| organization.categories.as_array().is_some_and(|all| all.iter().any(|one| one == kind));
    kinds.into_iter().filter(|(kind, _)| has(kind)).map(|(_, text)| text).collect::<Vec<_>>().join(", ")
}

pub fn brokers(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let (devices, named): (Vec<_>, Vec<_>) =
        possible_brokers(&ctx.db, &subject)?.into_iter().partition(Organization::knows_only_devices);
    let show = |organization: &Organization| {
        json!({
            "id": organization.id, "slug": organization.slug, "name": organization.name,
            "deals_in": deals_in(organization), "recognises_by": organization.recognises_people_by(),
            "ready": organization.contact_confirmed() && organization.has_contact(),
            "page": Some(&organization.webform).filter(|form| !form.is_empty()).unwrap_or(&organization.web),
        })
    };
    let context = context!(
        subject => value(describe(ctx, &subject)?),
        named => value(named.iter().map(show).collect::<Vec<_>>()),
        devices => value(devices.iter().map(show).collect::<Vec<_>>()),
        has_address => subject.details(&ctx.db)?.iter().any(|detail| detail.kind == "address"),
    );
    page(ctx, "subjects/brokers.html", context)
}

/// Open a Case at each ticked Broker, each in a transaction of its own; what went wrong is said.
pub fn brokers_post(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let here = format!("/subjects/{}/brokers/", subject.id);
    let (ticked, data) = (ctx.form.ids("organization"), ctx.app.data.clone());
    if ticked.is_empty() {
        ctx.say(Say::Error, tr("Tick the Organizations first."));
        return Ok(redirect(&here));
    }
    let mut opened = 0;
    for organization in possible_brokers(&ctx.db, &subject)?.iter().filter(|broker| ticked.contains(&broker.id)) {
        match change(&mut ctx.db, |db| open_case(db, &data, subject.id, organization.id, false, today())) {
            Ok(_) => opened += 1,
            Err(error) => {
                let stop = matches!(error, CaseError::Consent(_)); // the same for each
                ctx.say(Say::Error, sentence(error)?);
                if stop {
                    break;
                }
            }
        }
    }
    if opened == 0 {
        return Ok(redirect(&here));
    }
    let text = trn(
        "{n} Case opened. Its draft waits for your approval under “Needs you”.",
        "{n} Cases opened. Their drafts wait for your approval under “Needs you”.",
        opened,
    );
    ctx.say(Say::Success, fill(&text, &[("n", &opened)]));
    Ok(redirect("/"))
}

// --- Adding one ------------------------------------------------------------------------------------

/// Letters without their accents, so that Ägypten comes before Albanien.
fn plain(name: &str) -> String {
    let base = |char| match char {
        'Ä' | 'Å' | 'ä' | 'å' | 'á' | 'ã' => 'a',
        'Ç' | 'ç' => 'c',
        'é' | 'è' => 'e',
        'í' => 'i',
        'Ö' | 'ö' | 'ô' | 'ó' | 'õ' => 'o',
        'Ü' | 'ü' => 'u',
        other => other,
    };
    name.chars().map(base).collect::<String>().to_lowercase()
}

fn subject_form() -> Fields {
    let mut countries: Vec<_> = COUNTRIES.iter().map(|(code, name)| (String::from(*code), tr(name))).collect();
    countries.sort_by_cached_key(|(_, name)| plain(name));
    countries.insert(0, (String::new(), tr("Choose a country")));
    Fields::new(vec![
        Field::new("name", Kind::Text, tr("Name")).max(200),
        Field::new("country", Kind::Select(countries), tr("Country")),
        Field::new("email", Kind::Email, tr("Email address")).max(254),
        Field::new("year_of_birth", Kind::Number, tr("Year of birth (optional)")).optional(),
        Field::new("parental_responsibility", Kind::Text, tr("Parental responsibility"))
            .optional()
            .max(200)
            .help(tr("Who holds parental responsibility, for a child.")),
    ])
}

pub fn add(ctx: &mut Ctx) -> Result<Response, Failure> {
    show_add(ctx, subject_form())
}

fn show_add(ctx: &Ctx, form: Fields) -> Result<Response, Failure> {
    let first = subjects::all(&ctx.db)?.is_empty();
    page(ctx, "subjects/add.html", context!(form => form.view(), first))
}

pub fn add_post(ctx: &mut Ctx) -> Result<Response, Failure> {
    let mut form = subject_form().fill(&ctx.form);
    let born = form.get("year_of_birth").parse::<i64>().ok();
    if born.is_some_and(|year| !(1900..=i64::from(today().year())).contains(&year)) {
        form.wrong("year_of_birth", tr("Enter a plausible year of birth."));
    }
    if !form.is_valid() {
        return show_add(ctx, form);
    }
    let (name, country, email) = (form.get("name"), form.get("country"), form.get("email"));
    let id = subjects::add(&mut ctx.db, name, country, email, born, form.get("parental_responsibility"))?;
    Ok(redirect(&format!("/subjects/{id}/consent/"))) // the next step of the first run
}

// --- Consent -----------------------------------------------------------------------------------

fn consent_form(subject: &Subject) -> Fields {
    let (who, name) = match subject.is_child() {
        true => ("parent", &subject.parental_responsibility),
        false => ("subject", &subject.name),
    };
    let confirm = if name.is_empty() {
        tr("A parent knows this and agrees")
    } else {
        tr_fmt("{name} knows this and agrees", &[("name", name)])
    };
    let who_agreed = Kind::Select(vec![(who.to_owned(), subjects::given_by_label(who))]);
    Fields::new(vec![Field::new("given_by", who_agreed, tr("Who agreed")), Field::new("confirm", Kind::Check, confirm)])
}

fn show_consent(ctx: &Ctx, subject: &Subject, form: Fields) -> Result<Response, Failure> {
    let scope = tr(subjects::SCOPE);
    page(ctx, "subjects/consent.html", context!(subject => value(subject), form => form.view(), scope))
}

pub fn consent(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    if subject.has_active_consent(&ctx.db)? {
        return Ok(redirect(&format!("/subjects/{}/", subject.id)));
    }
    show_consent(ctx, &subject, consent_form(&subject))
}

pub fn consent_post(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let mut form = consent_form(&subject).fill(&ctx.form);
    if form.get("confirm").is_empty() {
        form.wrong("confirm", tr("Confirm that consent was given."));
    }
    if !form.is_valid() {
        return show_consent(ctx, &subject, form);
    }
    subjects::record_consent(&mut ctx.db, &subject, form.get("given_by"))?;
    let query = "SELECT EXISTS (SELECT 1 FROM mail_importrun WHERE subject_id = ?1)";
    let imported: bool = ctx.db.query_row(query, [subject.id], |row| row.get(0))?;
    Ok(redirect(&match imported {
        true => format!("/subjects/{}/", subject.id),
        false => format!("/mail/subjects/{}/import/", subject.id), // the first run goes on with the mail
    }))
}

pub fn consent_withdraw(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    subjects::withdraw_consent(&mut ctx.db, &subject)?;
    Ok(redirect(&format!("/subjects/{}/", subject.id)))
}

// --- Details and addresses ----------------------------------------------------------------------

fn detail_form() -> Fields {
    let mut kinds = vec![(String::new(), String::from("---------"))]; // nobody sends a kind they did not choose
    kinds.extend(DETAIL_KINDS.iter().map(|(kind, label)| (String::from(*kind), tr(label))));
    Fields::new(vec![
        Field::new("kind", Kind::Select(kinds), tr("Kind")),
        Field::new("value", Kind::Text, trc("detail", "Value")).max(500),
        Field::new("organization_label", Kind::Text, tr("Organization (optional)")).optional().max(200),
    ])
}

fn mailbox_form() -> Fields {
    Fields::new(vec![Field::new("email", Kind::Email, tr("Email address")).max(254)])
}

fn show_form(ctx: &Ctx, template: &str, subject: &Subject, form: Fields) -> Result<Response, Failure> {
    page(ctx, template, context!(subject => value(subject), form => form.view()))
}

pub fn detail_add(ctx: &mut Ctx) -> Result<Response, Failure> {
    show_form(ctx, "subjects/detail_add.html", &subject(ctx, 0)?, detail_form())
}

pub fn detail_add_post(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let form = detail_form().fill(&ctx.form);
    if !form.is_valid() {
        return show_form(ctx, "subjects/detail_add.html", &subject, form);
    }
    ctx.db.execute(
        "INSERT INTO subjects_identifyingdetail (kind, value, organization_label, subject_id) VALUES (?1, ?2, ?3, ?4)",
        params![form.get("kind"), form.get("value"), form.get("organization_label"), subject.id],
    )?;
    Ok(redirect(&format!("/subjects/{}/", subject.id)))
}

pub fn detail_remove(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let query = "DELETE FROM subjects_identifyingdetail WHERE id = ?1 AND subject_id = ?2";
    if ctx.db.execute(query, [ctx.id(1)?, subject.id])? == 0 {
        return Err(Failure::NotFound);
    }
    Ok(redirect(&format!("/subjects/{}/", subject.id)))
}

pub fn mailbox_add(ctx: &mut Ctx) -> Result<Response, Failure> {
    show_form(ctx, "subjects/mailbox_add.html", &subject(ctx, 0)?, mailbox_form())
}

pub fn mailbox_add_post(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let mut form = mailbox_form().fill(&ctx.form);
    if form.is_valid() && !subjects::add_mailbox(&ctx.db, subject.id, form.get("email"))? {
        form.wrong("email", tr("This address is already listed."));
    }
    if !form.is_valid() {
        return show_form(ctx, "subjects/mailbox_add.html", &subject, form);
    }
    Ok(redirect(&format!("/subjects/{}/", subject.id)))
}

// --- Forgetting ----------------------------------------------------------------------------------

pub fn delete(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let archives: Vec<_> = backup::archives_since(&ctx.app.data, subject.created_at)
        .iter()
        .map(|path| json!({"name": file_name(path)}))
        .collect();
    let unreadable = !backup::backups_readable(&ctx.app.data);
    page(ctx, "subjects/delete.html", context!(subject => value(subject), archives => value(archives), unreadable))
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

pub fn delete_post(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let archives = backup::archives_since(&ctx.app.data, subject.created_at); // these hold a copy of the Subject
    let mut problems = subjects::delete(&mut ctx.db, &ctx.app.data, &subject)?;
    backup::clean_up_stale(&ctx.app.data, Timestamp::now(), false);
    let kept = if ctx.form.get("delete_backups") == "yes" {
        let (kept, more) = backup::delete_archives(&archives);
        problems.extend(more);
        kept
    } else {
        archives
    };
    ctx.say(Say::Success, tr_fmt("{name} is deleted.", &[("name", &subject.name)]));
    if !kept.is_empty() {
        let names = kept.iter().map(|path| file_name(path)).collect::<Vec<_>>().join(", ");
        let text = "Backups that still contain {name}: {names}.";
        ctx.say(Say::Warning, tr_fmt(text, &[("name", &subject.name), ("names", &names)]));
    }
    for problem in problems {
        ctx.say(Say::Error, problem);
    }
    Ok(redirect("/subjects/"))
}
