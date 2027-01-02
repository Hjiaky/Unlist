// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Pages about a Subject's mail: importing it, what was found, and connected mailboxes.

use std::collections::HashMap;

use axum::response::Response;
use minijinja::context;
use rusqlite::OptionalExtension;
use serde_json::{Value as Json, json};

use super::{
    Ctx, Failure,
    fields::{Field, Fields, Kind, with},
    forms,
    organizations::{said, write},
    redirect,
    session::Say,
    subjects::subject,
    view::{page, value},
};
use crate::{
    cases::{self, CaseError},
    i18n::{self, Text, tr, tr_fmt, trn},
    llm,
    mail::{
        connections::{self, Settings},
        discovery,
        findings::RANK,
        live::{self, RESCAN_HOURS},
        runs,
    },
    model::{Connection, ImportRun, Mailbox, Record, Subject, UnassignedSender},
    organizations::{self, Error, overrides},
    providers::{self, Provider},
    stats::EVIDENCE,
    subjects::mode_label,
};

const SEARCH_LIMIT: i64 = 30;

fn discoveries_of(subject: i64) -> String {
    format!("/mail/subjects/{subject}/discoveries/")
}

/// `text` with its number, in the right form.
fn counted(one: &str, many: &str, n: usize) -> String {
    trn(one, many, n as i64).replace("{n}", &n.to_string())
}

/// Nobody's mail is read without consent: say so, and lead to where it is recorded.
fn no_consent(ctx: &Ctx, subject: &Subject) -> Response {
    let text = "{name} has no active consent, so Unlist does not read their mail. Record the consent first.";
    ctx.say(Say::Error, tr_fmt(text, &[("name", &subject.name)]));
    redirect(&format!("/subjects/{}/consent/", subject.id))
}

/// Say that a run started, or why not.
fn started(
    ctx: &Ctx,
    subject: &Subject,
    run: Result<ImportRun, CaseError>,
    text: &str,
    to: &str,
) -> Result<Response, Failure> {
    match run {
        Ok(_) => ctx.say(Say::Info, tr(text)),
        Err(CaseError::Say(sentence)) => ctx.say(Say::Error, sentence),
        Err(CaseError::Consent(_)) => return Ok(no_consent(ctx, subject)),
        Err(error) => return Err(error.into()),
    }
    Ok(redirect(to))
}

// --- Importing a file ----------------------------------------------------------------------------

fn upload_form(ctx: &Ctx, subject: &Subject) -> Result<Fields, Failure> {
    let mut mailboxes = vec![(String::new(), tr("(not recorded)"))];
    mailboxes.extend(subject.mailboxes(&ctx.db)?.into_iter().map(|mailbox| (mailbox.id.to_string(), mailbox.email)));
    Ok(Fields::new(vec![
        Field::new("file", Kind::File { accept: "" }, tr("mbox file")),
        Field::new("mailbox", Kind::Select(mailboxes), tr("Email address it came from"))
            .optional()
            .help(tr("Optional. Which of the Subject's addresses this export is from.")),
    ]))
}

fn show_upload(ctx: &Ctx, subject: &Subject, form: Fields) -> Result<Response, Failure> {
    page(ctx, "mail/upload.html", context!(subject => value(subject), form => form.view()))
}

pub fn upload(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    if !subject.has_active_consent(&ctx.db)? {
        return Ok(no_consent(ctx, &subject));
    }
    let form = upload_form(ctx, &subject)?;
    show_upload(ctx, &subject, form)
}

pub fn upload_post(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let form = upload_form(ctx, &subject)?.fill(&ctx.form);
    let (true, Some(file)) = (form.is_valid(), ctx.form.take_file("file")) else {
        return show_upload(ctx, &subject, form);
    };
    let run = runs::import(&ctx.app, &mut ctx.db, &subject, form.get("mailbox").parse().ok(), file);
    let text = "The import has started. Large files take a while: reload to see it finish.";
    started(ctx, &subject, run, text, &discoveries_of(subject.id))
}

// --- What was found ------------------------------------------------------------------------------

fn evidence_label(evidence: &str) -> String {
    EVIDENCE.iter().find(|(kind, _)| *kind == evidence).map_or(String::new(), |(_, label)| tr(label))
}

fn shown_run(run: &ImportRun) -> Json {
    with(run, json!({"running": run.is_running(), "failure": i18n::kept(&run.failure)}))
}

/// The Organizations found in the Subject's mail, filtered by evidence and Broker (yes/no).
pub fn discoveries(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let found = discovery::found(&ctx.db, subject.id)?;
    let (ready, without_contact): (Vec<_>, Vec<_>) =
        found.iter().filter(|row| row.is_likely()).partition(|row| row.is_ready());

    let evidence = EVIDENCE.iter().map(|(kind, _)| *kind).find(|kind| *kind == ctx.query.get("evidence"));
    let broker = ["yes", "no"].into_iter().find(|broker| *broker == ctx.query.get("broker"));
    let mut rows: Vec<(u8, Json)> = found
        .iter()
        .filter(|row| evidence.is_none_or(|kind| row.discovery.evidence == kind))
        .filter(|row| broker.is_none_or(|broker| row.organization.broker == (broker == "yes")))
        .map(|row| {
            let (place, marker) = match row.discovery.status.as_str() {
                "ignored" => (2, "ignored"),
                _ if row.has_case => (1, "case"),
                _ => (0, "new"), // what needs a decision comes first
            };
            let organization = &row.organization;
            let shown = json!({
                "slug": organization.slug, "name": organization.name, "broker": organization.broker,
                "is_stub": organization.is_stub(), "contact_confirmed": organization.contact_confirmed(),
            });
            let evidence = evidence_label(&row.discovery.evidence);
            let discovery = with(&row.discovery, json!({"organization": shown, "evidence_label": evidence}));
            (place, json!({"marker": marker, "discovery": discovery}))
        })
        .collect();
    rows.sort_by_key(|(place, _)| *place);

    let run = ImportRun::latest(&ctx.db, subject.id)?;
    let waiting = "SELECT COUNT(*) FROM mail_unassignedsender WHERE subject_id = ?1 AND status = 'open'";
    let unassigned: i64 = ctx.db.query_row(waiting, [subject.id], |row| row.get(0))?;
    let context = context!(
        subject => value(&subject),
        any_ignored => rows.iter().any(|(place, _)| *place == 2),
        rows => value(rows.into_iter().map(|(_, row)| row).collect::<Vec<_>>()),
        run => value(run.as_ref().map(shown_run)),
        pursuable => ready.len(),
        without_contact => without_contact.len(),
        unassigned,
        evidence_choices => EVIDENCE.map(|(kind, label)| (kind, tr(label))).to_vec(),
        selected_evidence => evidence.unwrap_or_default(),
        selected_broker => broker.unwrap_or_default(),
        filtered => evidence.is_some() || broker.is_some(),
        llm_usable => llm::usable(&ctx.db)?,
    );
    page(ctx, "mail/discoveries.html", context)
}

/// The board the button was on, else the Subject's list.
fn back(ctx: &Ctx, subject: i64) -> Response {
    match ctx.form.get("next") {
        "home" => redirect("/"),
        "subject" => redirect(&format!("/subjects/{subject}/")),
        _ => redirect(&discoveries_of(subject)),
    }
}

/// Open a Case for each, in a transaction of its own; what went wrong is said. Returns their names.
fn pursue_each(ctx: &mut Ctx, subject: &Subject, discoveries: &[i64]) -> Result<Vec<String>, Failure> {
    let mut opened = Vec::new();
    for id in discoveries {
        match cases::change(&mut ctx.db, |db| discovery::pursue(db, &ctx.app.data, subject.id, *id)) {
            Ok(name) => opened.push(name),
            Err(CaseError::Say(sentence)) => ctx.say(Say::Error, sentence),
            Err(CaseError::Broken(rusqlite::Error::QueryReturnedNoRows)) => return Err(Failure::NotFound),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(opened)
}

pub fn pursue(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (subject, id) = (subject(ctx, 0)?, ctx.id(1)?);
    for name in pursue_each(ctx, &subject, &[id])? {
        ctx.say(Say::Success, tr_fmt("Case opened for {name}.", &[("name", &name)]));
    }
    Ok(back(ctx, subject.id))
}

/// Every new Organization with account evidence or better that Unlist can write to.
pub fn pursue_all(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let mut ready: Vec<_> = discovery::found(&ctx.db, subject.id)?;
    ready.retain(|row| row.is_likely() && row.is_ready());
    ready.sort_by(|a, b| a.organization.name.cmp(&b.organization.name));
    let ready: Vec<i64> = ready.iter().map(|row| row.discovery.id).collect();
    let opened = pursue_each(ctx, &subject, &ready)?.len();
    if opened > 0 {
        ctx.say(Say::Success, counted("{n} Case opened.", "{n} Cases opened.", opened));
    }
    if ready.is_empty() {
        ctx.say(Say::Info, tr("Nothing to pursue: no new Organization with account evidence."));
    }
    Ok(redirect(&discoveries_of(subject.id)))
}

/// Pursue, ignore or un-ignore the ticked Organizations, then back to the list as it was filtered.
pub fn decide(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let mut ticked = ctx.form.ids("discovery");
    let mine = discovery::found(&ctx.db, subject.id)?;
    ticked.retain(|id| mine.iter().any(|row| row.discovery.id == *id));
    let (done, one, many) = match ctx.form.get("decision") {
        "pursue" => (
            pursue_each(ctx, &subject, &ticked)?.len(),
            "{n} Case opened. Its draft waits for your approval under “Needs you”.",
            "{n} Cases opened. Their drafts wait for your approval under “Needs you”.",
        ),
        decision @ ("ignore" | "unignore") => {
            let ignored = decision == "ignore";
            let done = write(&mut ctx.db, |db| {
                let changed = ticked.iter().map(|id| discovery::ignore(db, subject.id, *id, ignored));
                Ok(changed.collect::<Result<Vec<bool>, _>>()?.into_iter().filter(|changed| *changed).count())
            })?;
            match ignored {
                true => (done, "{n} Organization ignored.", "{n} Organizations ignored."),
                false => (done, "{n} Organization back on the list.", "{n} Organizations back on the list."),
            }
        }
        _ => return Err(Failure::NotFound),
    };
    if ticked.is_empty() {
        ctx.say(Say::Error, tr("Tick the Organizations first."));
    } else if done > 0 {
        ctx.say(Say::Success, counted(one, many, done));
    }
    let kept: Vec<String> = ["evidence", "broker"]
        .iter()
        .filter(|name| !ctx.form.get(name).is_empty())
        .map(|name| format!("{name}={}", forms::encode(ctx.form.get(name))))
        .collect();
    let filter = if kept.is_empty() { String::new() } else { format!("?{}", kept.join("&")) };
    Ok(redirect(&(discoveries_of(subject.id) + &filter)))
}

pub fn ignore(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (subject, id) = (subject(ctx, 0)?, ctx.id(1)?);
    let name: Option<String> = ctx
        .db
        .query_row(
            "SELECT o.name FROM mail_discovery d JOIN organizations_organization o ON o.id = d.organization_id \
             WHERE d.id = ?1 AND d.subject_id = ?2",
            [id, subject.id],
            |row| row.get(0),
        )
        .optional()?;
    let name = name.ok_or(Failure::NotFound)?;
    discovery::ignore(&ctx.db, subject.id, id, true)?;
    ctx.say(Say::Success, tr_fmt("{name} ignored. The discovery list keeps it.", &[("name", &name)]));
    Ok(back(ctx, subject.id))
}

// --- Senders that belong to no Organization yet --------------------------------------------------

fn shown_sender(sender: &UnassignedSender) -> Json {
    with(sender, json!({"evidence_label": evidence_label(&sender.evidence)}))
}

pub fn unassigned(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let senders = |status: &str| -> rusqlite::Result<Vec<Json>> {
        let which = format!("WHERE subject_id = ?1 AND status = ?2 ORDER BY {RANK}, last_seen DESC, domain, id");
        Ok(UnassignedSender::all(&ctx.db, &which, (subject.id, status))?.iter().map(shown_sender).collect())
    };
    let (open, ignored) = (senders("open")?, senders("ignored")?);
    let llm_usable = llm::usable(&ctx.db)?;
    let context = context!(subject => value(&subject), open => value(open), ignored => value(ignored), llm_usable);
    page(ctx, "mail/unassigned.html", context)
}

fn sender(ctx: &Ctx) -> Result<(Subject, UnassignedSender), Failure> {
    let subject = subject(ctx, 0)?;
    let which = "WHERE id = ?1 AND subject_id = ?2";
    let sender = UnassignedSender::first(&ctx.db, which, [ctx.id(1)?, subject.id])?.ok_or(Failure::NotFound)?;
    Ok((subject, sender))
}

pub fn assign(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (subject, sender) = sender(ctx)?;
    let query = ctx.query.get("q");
    let results = match query {
        "" => Vec::new(),
        query => organizations::search(&ctx.db, query, SEARCH_LIMIT, 0)?.0,
    };
    let context = context!(
        subject => value(&subject), sender => value(shown_sender(&sender)), query, results => value(results),
    );
    page(ctx, "mail/assign.html", context)
}

pub fn assign_post(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (subject, sender) = sender(ctx)?;
    let stub = ctx.form.has("create_stub") && !sender.ambiguous;
    let slug = ctx.form.get("organization").to_owned();
    let done = write(&mut ctx.db, |db| {
        let organization = match stub {
            true => overrides::create_stub(db, &sender.domain, "")?,
            false => {
                organizations::get(db, &slug)?.ok_or_else(|| Error::Said(tr("That Organization does not exist.")))?
            }
        };
        discovery::assign_sender(db, sender.id, &organization)?;
        Ok(organization.name)
    });
    let senders = format!("/mail/subjects/{}/unassigned/", subject.id);
    let Some(name) = said(ctx, done)? else { return Ok(redirect(&format!("{senders}{}/assign/", sender.id))) };
    let values: [(&str, &dyn std::fmt::Display); 2] = [("sender", &sender.label()), ("name", &name)];
    ctx.say(Say::Success, tr_fmt("{sender} assigned to {name}.", &values));
    Ok(redirect(&senders))
}

fn set_ignored(ctx: &Ctx, ignored: bool) -> Result<Response, Failure> {
    let (subject, sender) = sender(ctx)?;
    discovery::ignore_sender(&ctx.db, &sender, ignored)?;
    Ok(redirect(&format!("/mail/subjects/{}/unassigned/", subject.id)))
}

pub fn ignore_sender(ctx: &mut Ctx) -> Result<Response, Failure> {
    set_ignored(ctx, true)
}

pub fn unignore_sender(ctx: &mut Ctx) -> Result<Response, Failure> {
    set_ignored(ctx, false)
}

// --- Connected mailboxes -------------------------------------------------------------------------

/// One of a Subject's mailboxes, and its connection if it has one.
struct Place {
    subject: Subject,
    mailbox: Mailbox,
    connection: Option<Connection>,
}

impl Place {
    fn url(&self, page: &str) -> String {
        format!("/mail/subjects/{}/mailboxes/{}/{page}/", self.subject.id, self.mailbox.id)
    }
}

fn place(ctx: &Ctx) -> Result<Place, Failure> {
    let subject = subject(ctx, 0)?;
    let which = "WHERE id = ?1 AND subject_id = ?2";
    let mailbox = Mailbox::first(&ctx.db, which, [ctx.id(1)?, subject.id])?.ok_or(Failure::NotFound)?;
    let connection = connections::of_mailbox(&ctx.db, mailbox.id)?;
    Ok(Place { subject, mailbox, connection })
}

fn connected(ctx: &Ctx) -> Result<(Place, Connection), Failure> {
    let place = place(ctx)?;
    let connection = place.connection.clone().ok_or(Failure::NotFound)?;
    Ok((place, connection))
}

fn shown_mailbox(mailbox: &Mailbox) -> Json {
    with(mailbox, json!({"mode_label": mode_label(&mailbox.mode)}))
}

pub fn connections(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject = subject(ctx, 0)?;
    let which = "WHERE mailbox_id IN (SELECT id FROM subjects_mailbox WHERE subject_id = ?1)";
    let connections: HashMap<i64, Connection> =
        Connection::all(&ctx.db, which, [subject.id])?.into_iter().map(|row| (row.mailbox_id, row)).collect();
    let rows: Vec<Json> = subject
        .mailboxes(&ctx.db)?
        .iter()
        .map(|mailbox| json!({"mailbox": shown_mailbox(mailbox), "connection": connections.get(&mailbox.id)}))
        .collect();
    page(ctx, "mail/connections.html", context!(subject => value(&subject), rows => value(rows)))
}

fn is_host(text: &str) -> bool {
    let is_label = |label: &str| {
        (1..=63).contains(&label.len())
            && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    text.len() <= 253 && text.split('.').all(is_label)
}

/// The form, with the values of what is connected, else of the provider.
fn connection_form(connected: Option<&Connection>, preset: Option<&Provider>, address: &str) -> Fields {
    let (imap_host, imap_port, smtp_host, smtp_port, username) = match (connected, preset) {
        (Some(c), _) => (&*c.imap_host, c.imap_port, &*c.smtp_host, c.smtp_port, &*c.username),
        (None, Some(p)) => (&*p.imap_host, p.imap_port, &*p.smtp_host, p.smtp_port, address),
        (None, None) => ("", 993, "", 465, address),
    };
    let smtp = [("465", "465, SSL/TLS"), ("587", "587, STARTTLS")];
    let smtp = smtp.map(|(port, label)| (port.to_owned(), label.to_owned())).into();
    let smtp_port = if smtp_port == 587 { "587" } else { "465" };
    Fields::new(vec![
        Field::new("imap_host", Kind::Text, tr("IMAP server")).max(253).value(imap_host),
        Field::new("imap_port", Kind::Number, tr("IMAP port (always TLS)")).value(imap_port),
        Field::new("smtp_host", Kind::Text, tr("SMTP server")).max(253).value(smtp_host),
        Field::new("smtp", Kind::Select(smtp), tr("SMTP port and security")).value(smtp_port),
        Field::new("username", Kind::Text, tr("User name"))
            .max(320)
            .value(username)
            .help(tr("Usually the full email address.")),
        Field::new("password", Kind::Password { new: true }, tr("App password")).optional().max(500),
    ])
}

fn has_password(place: &Place) -> bool {
    place.connection.as_ref().is_some_and(|connection| !connection.password_encrypted.is_empty())
}

fn show_connect(
    ctx: &Ctx,
    place: &Place,
    mut form: Fields,
    preset: Option<&Provider>,
    results: &[(&str, Option<Text>)],
) -> Result<Response, Failure> {
    if has_password(place)
        && let Some(field) = form.fields.iter_mut().find(|field| field.name == "password")
    {
        field.help = tr("Leave empty to keep the stored app password.");
    }
    let typed = [form.get("imap_host"), form.get("smtp_host")];
    let microsoft = providers::looks_like_microsoft(&place.mailbox.email, &typed);
    let results: Vec<Json> = results
        .iter()
        .map(|(what, problem)| json!({"ok": problem.is_none(), "text": tested(what, problem.as_ref())}))
        .collect();
    let context = context!(
        subject => value(&place.subject),
        mailbox => value(&place.mailbox),
        connected => place.connection.is_some(),
        has_password => has_password(place),
        form => form.view(),
        preset => value(preset.map(|preset| with(preset, json!({"app_password": tr(preset.app_password())})))),
        presets => value(providers::presets()),
        results => value(results),
        microsoft,
    );
    page(ctx, "mail/connect.html", context)
}

/// The provider chosen on the page, else, for a new connection, the one of the address.
fn preset(ctx: &Ctx, place: &Place) -> Option<&'static Provider> {
    let chosen = providers::get(ctx.query.get("provider"));
    chosen.or_else(|| providers::for_address(&place.mailbox.email).filter(|_| place.connection.is_none()))
}

pub fn connect(ctx: &mut Ctx) -> Result<Response, Failure> {
    let place = place(ctx)?;
    let preset = preset(ctx, &place);
    let connected = place.connection.as_ref().filter(|_| ctx.query.get("provider").is_empty());
    let form = connection_form(connected, preset, &place.mailbox.email);
    show_connect(ctx, &place, form, preset, &[])
}

fn tested(what: &str, problem: Option<&Text>) -> String {
    problem.map_or_else(|| tr_fmt("{what}: logged in and out.", &[("what", &what)]), Text::to_string)
}

pub fn connect_post(ctx: &mut Ctx) -> Result<Response, Failure> {
    let place = place(ctx)?;
    let preset = preset(ctx, &place);
    let mut form = connection_form(None, None, "").fill(&ctx.form);
    for name in ["imap_host", "smtp_host"] {
        if !form.get(name).is_empty() && !is_host(form.get(name)) {
            form.wrong(name, tr("Enter the name of a server, such as imap.example.org."));
        }
    }
    let port = form.get("imap_port").parse().unwrap_or(993); // what is no number has its error already
    if !(1..=65535).contains(&port) {
        form.wrong("imap_port", tr("Enter a number from 1 to 65535."));
    }
    let password = ctx.form.raw("password").to_owned();
    let servers = [form.get("imap_host").to_ascii_lowercase(), form.get("smtp_host").to_ascii_lowercase()];
    let moved = place.connection.as_ref().is_some_and(|old| [&old.imap_host, &old.smtp_host] != servers.each_ref());
    if password.is_empty() && !has_password(&place) {
        form.wrong("password", tr("Enter the app password."));
    } else if password.is_empty() && moved {
        form.wrong("password", tr("Enter the app password again: the stored one is for another server."));
    }
    if !form.is_valid() {
        return show_connect(ctx, &place, form, preset, &[]);
    }
    let settings = Settings {
        imap_host: form.get("imap_host").to_ascii_lowercase(),
        imap_port: port,
        smtp_host: form.get("smtp_host").to_ascii_lowercase(),
        smtp_port: if form.get("smtp") == "587" { 587 } else { 465 },
        username: form.get("username").to_owned(),
    };
    if ctx.form.get("action") == "test" {
        let password = match &place.connection {
            Some(connection) if password.is_empty() => connections::password(connection),
            _ => Ok(password.into()),
        };
        let results = connections::test(&settings.unsaved(), password);
        return show_connect(ctx, &place, form, preset, &results);
    }
    let saved = write(&mut ctx.db, |db| connections::save(db, place.mailbox.id, &settings, &password));
    if said(ctx, saved)?.is_none() {
        return show_connect(ctx, &place, form, preset, &[]);
    }
    let text = "{email} is connected. Test the connection, then scan it.";
    ctx.say(Say::Success, tr_fmt(text, &[("email", &place.mailbox.email)]));
    Ok(redirect(&place.url("connection")))
}

pub fn connection(ctx: &mut Ctx) -> Result<Response, Failure> {
    let place = place(ctx)?;
    let Some(connection) = &place.connection else { return Ok(redirect(&place.url("connect"))) };
    let which = "WHERE mailbox_id = ?1 AND source = 'imap' ORDER BY started_at DESC, id DESC";
    let run = ImportRun::first(&ctx.db, which, [place.mailbox.id])?;
    let security = if connection.smtp_security == "ssl" { "SSL/TLS" } else { "STARTTLS" };
    let last_error = i18n::kept(&connection.last_error);
    let shown = with(connection, json!({"smtp_security_label": security, "last_error": last_error}));
    let context = context!(
        subject => value(&place.subject),
        mailbox => value(shown_mailbox(&place.mailbox)),
        connection => value(shown),
        running => run.as_ref().is_some_and(ImportRun::is_running),
        run => value(run),
        rescan_hours => RESCAN_HOURS,
    );
    page(ctx, "mail/connection.html", context)
}

pub fn test_connection(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (place, connection) = connected(ctx)?;
    let results = connections::test(&connection, connections::password(&connection));
    for (what, problem) in &results {
        ctx.say(if problem.is_none() { Say::Success } else { Say::Error }, tested(what, problem.as_ref()));
    }
    let problem = results
        .into_iter()
        .filter_map(|(_, problem)| problem)
        .reduce(|first, second| Text::new("{first} {second}").with("first", first).with("second", second));
    connections::record_problem(&ctx.db, connection.id, problem.as_ref())?;
    Ok(redirect(&place.url("connection")))
}

pub fn scan_now(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (place, connection) = connected(ctx)?;
    let run = live::scan(&ctx.app, &mut ctx.db, connection);
    let text = "The scan has started. A first scan of a large mailbox takes a while: reload to see it.";
    started(ctx, &place.subject, run, text, &place.url("connection"))
}

pub fn scheduled_rescans(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (place, connection) = connected(ctx)?;
    let on = ctx.form.get("enabled") == "1";
    ctx.db.execute("UPDATE mail_mailboxconnection SET scheduled_rescans = ?2 WHERE id = ?1", (connection.id, on))?;
    ctx.say(
        Say::Success,
        if on {
            tr_fmt("Scheduled re-scans are on: at most every {hours} hours.", &[("hours", &RESCAN_HOURS)])
        } else {
            tr("Scheduled re-scans are off. Scan with the button when you want.")
        },
    );
    Ok(redirect(&place.url("connection")))
}

pub fn disconnect(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (place, _) = connected(ctx)?;
    write(&mut ctx.db, |db| Ok(connections::disconnect(db, place.mailbox.id)?))?;
    let gone = "{email} is disconnected and import-only again. Its app password is deleted.";
    ctx.say(Say::Success, tr_fmt(gone, &[("email", &place.mailbox.email)]));
    Ok(redirect(&format!("/mail/subjects/{}/connections/", place.subject.id)))
}
