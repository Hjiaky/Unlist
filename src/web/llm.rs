// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The settings of the optional model, and the pages where the Operator sees, edits and applies a
//! suggestion.
//!
//! A job runs only on a click (except the reply job, which runs as replies come in). Its result is
//! shown, never applied: applying is a second button. No page holds a transaction while it asks.

use axum::response::Response;
use jiff::Timestamp;
use minijinja::context;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use super::{
    Ctx, Failure,
    fields::{Field, Fields, Kind, with},
    organizations::{said, write},
    redirect,
    session::Say,
    view::{page, value},
};
use crate::{
    cases::CaseError,
    db, fetch,
    i18n::{tr, tr_fmt},
    llm::{self, KEY_FOR, jobs, redaction::Redactor},
    model::{Case, Discovery, Draft, LlmSettings, Organization, Record, Subject, UnassignedSender},
    organizations::{merge, overrides},
    scanner::Evidence,
    secrets,
};

const SETTINGS: &str = "/llm/";

const NO_ANSWER: &str = "No suggestion: the LLM gave no usable answer (the log says why). Nothing changed.";
const NO_CONTACT: &str =
    "No contact found: No suggestion: the LLM gave no usable answer (the log says why). Nothing changed.";
const OFF: &str = "The LLM is not switched on. Set it up on the LLM page, or carry on without it.";
const ADDRESS: &str = "Enter an http:// or https:// address.";
const UNPROTECTED: &str =
    "A remote service must be reached over https://. Plain http:// is only for a model on your own machine or network.";

fn say_errors(ctx: &Ctx, form: &Fields) {
    for field in form.fields.iter().filter(|field| !field.error.is_empty()) {
        ctx.say(Say::Error, field.error.clone());
    }
}

// --- Settings --------------------------------------------------------------------------------

fn settings_form(settings: &LlmSettings) -> Fields {
    let enabled = if settings.enabled { "on" } else { "" };
    let help = "OpenAI-compatible base address, for example http://localhost:11434/v1 for Ollama or \
                http://localhost:8080/v1 for llama.cpp's server.";
    let key_help = "Optional; local models need none. Leave empty to keep the stored key. Stored encrypted.";
    Fields::new(vec![
        Field::new("enabled", Kind::Check, tr("Use the LLM")).optional().value(enabled),
        Field::new("base_url", Kind::Text, tr("Endpoint address"))
            .optional()
            .max(500)
            .help(tr(help))
            .value(&settings.base_url),
        Field::new("model", Kind::Text, tr("Model name"))
            .optional()
            .max(200)
            .help(tr("For example llama3.1."))
            .value(&settings.model),
        // "new-password", so that no browser fills the Operator's own password in and it is sent out.
        Field::new("api_key", Kind::Password { new: true }, tr("API key")).optional().max(1000).help(tr(key_help)),
        Field::new("forget_api_key", Kind::Check, tr("Forget the stored API key")).optional(),
    ])
}

fn location_of(settings: &LlmSettings) -> &'static str {
    match settings.is_remote {
        None => "detect",
        Some(false) => "local",
        Some(true) => "remote",
    }
}

fn show_settings(ctx: &Ctx, form: Fields, location: &str) -> Result<Response, Failure> {
    let settings = llm::settings(&ctx.db)?;
    let seen = with(
        &settings,
        json!({
            "api_key_encrypted": "",
            "has_api_key": !settings.api_key_encrypted.is_empty(),
            "usable": settings.usable(),
            "remote": settings.remote(),
            "needs_notice": settings.needs_notice(),
            "unprotected": settings.unprotected(),
            "host": settings.host(),
            "source_label": settings.source_label(),
        }),
    );
    let sends: Vec<(String, String)> = llm::SENDS.iter().map(|(job, sent)| (tr(job), tr(sent))).collect();
    let locations = [
        ("detect", tr("Detect from the address")),
        ("local", tr("Local: a model you run yourself (this machine or your own network)")),
        ("remote", tr("Remote: someone else's service")),
    ];
    let context = context!(
        settings => value(seen), form => form.view(), sends => value(sends), common => tr(llm::COMMON),
        locations => value(locations), location,
    );
    page(ctx, "llm/settings.html", context)
}

pub fn settings(ctx: &mut Ctx) -> Result<Response, Failure> {
    let settings = llm::settings(&ctx.db)?;
    show_settings(ctx, settings_form(&settings), location_of(&settings))
}

pub fn save(ctx: &mut Ctx) -> Result<Response, Failure> {
    let mut form = settings_form(&llm::settings(&ctx.db)?).fill(&ctx.form);
    let (enabled, url, model) =
        (ctx.form.has("enabled"), form.get("base_url").to_owned(), form.get("model").to_owned());
    let is_remote = match ctx.form.get("location") {
        "local" => Some(false),
        "remote" => Some(true),
        _ => None,
    };
    let new = LlmSettings { base_url: url.clone(), is_remote, ..llm::settings(&ctx.db)? };
    if !url.is_empty() && fetch::address(&url).is_none() {
        form.wrong("base_url", tr(ADDRESS));
    } else if new.unprotected() {
        form.wrong("base_url", tr(UNPROTECTED));
    } else if enabled && url.is_empty() {
        form.wrong("base_url", tr("Enter the endpoint address to use the LLM."));
    }
    if enabled && model.is_empty() {
        form.wrong("model", tr("Enter the model name to use the LLM."));
    }
    if !form.is_valid() {
        return show_settings(ctx, form, location_of(&new));
    }
    let key = form.get("api_key").to_owned();
    // Encrypting reads the key file: before the transaction.
    let sealed = match key.as_str() {
        "" => None,
        key => match secrets::encrypt(key, KEY_FOR) {
            Ok(sealed) => Some(sealed),
            Err(error) => {
                ctx.say(Say::Error, error.to_string());
                return show_settings(ctx, form, location_of(&new));
            }
        },
    };
    let forget = ctx.form.has("forget_api_key");
    let change = db::write(&mut ctx.db)?;
    let mut settings = llm::settings(&change)?;
    let old_host = settings.host();
    (settings.enabled, settings.base_url, settings.model, settings.is_remote) = (enabled, url, model, is_remote);
    let moved = settings.host() != old_host;
    let mut forgotten = false;
    if moved {
        settings.remote_notice_accepted_at = None;
    }
    if forget {
        settings.api_key_encrypted = String::new();
    } else if let Some(sealed) = sealed {
        settings.api_key_encrypted = sealed;
    } else if moved {
        // The key was given for the old host; the new one must not get it.
        forgotten = !settings.api_key_encrypted.is_empty();
        settings.api_key_encrypted = String::new();
    }
    settings.save(&change)?;
    change.commit()?;
    ctx.say(Say::Success, tr("LLM settings saved."));
    if forgotten {
        let text = "The address changed, so the stored API key was forgotten. Enter it again if the new one needs it.";
        ctx.say(Say::Warning, tr(text));
    }
    Ok(redirect(SETTINGS))
}

pub fn accept_notice(ctx: &mut Ctx) -> Result<Response, Failure> {
    let change = db::write(&mut ctx.db)?;
    let mut settings = llm::settings(&change)?;
    // The host the page named: what was accepted is not whatever the address has become since.
    let host = settings.host();
    let accepted = !host.is_empty() && settings.remote() && ctx.form.get("host") == host;
    if accepted {
        settings.remote_notice_accepted_at = Some(Timestamp::now());
        settings.save(&change)?;
    }
    change.commit()?;
    if accepted {
        ctx.say(Say::Success, tr_fmt("Notice accepted for {host}.", &[("host", &host)]));
    } else {
        ctx.say(Say::Error, tr("There is no remote endpoint to accept."));
    }
    Ok(redirect(SETTINGS))
}

/// The settings if a job may run; else the reader is told.
fn ready(ctx: &Ctx) -> Result<Option<LlmSettings>, Failure> {
    let settings = llm::settings(&ctx.db)?;
    if !settings.usable() {
        ctx.say(Say::Error, tr(OFF));
        return Ok(None);
    }
    Ok(Some(settings))
}

// --- 1. Discovery leftovers ------------------------------------------------------------------

/// A Discovery or an unassigned sender, as the sorting pages need it.
struct Leftover {
    table: &'static str,
    id: i64,
    subject: Subject,
    /// Name and domain, for the model.
    sender: String,
    /// As a message names it.
    name: String,
    evidence: String,
    strongest_subject: String,
    shown: serde_json::Value,
    back: String,
}

fn leftover(ctx: &Ctx) -> Result<Leftover, Failure> {
    let id = ctx.id(1)?;
    match ctx.params[0].as_str() {
        "discovery" => {
            let item = Discovery::get(&ctx.db, id).optional()?.ok_or(Failure::NotFound)?;
            let subject = Subject::get(&ctx.db, item.subject_id)?;
            let organization = Organization::get(&ctx.db, item.organization_id)?;
            let domain = merge::strings(Some(&organization.domains)).next().unwrap_or_default();
            let values: [(&str, &dyn std::fmt::Display); 2] =
                [("organization", &organization.name), ("subject", &subject.name)];
            Ok(Leftover {
                table: "mail_discovery",
                id,
                sender: jobs::sender_of(&organization.name, domain),
                name: tr_fmt("{organization} for {subject}", &values),
                shown: with(&item, json!({"organization": {"name": organization.name}})),
                back: format!("/mail/subjects/{}/discoveries/", subject.id),
                evidence: item.evidence,
                strongest_subject: item.strongest_subject,
                subject,
            })
        }
        "sender" => {
            let item = UnassignedSender::get(&ctx.db, id).optional()?.ok_or(Failure::NotFound)?;
            let subject = Subject::get(&ctx.db, item.subject_id)?;
            let name = match item.display_name.as_str() {
                "" => item.domain.clone(),
                display => format!("{display} <{}>", item.domain),
            };
            Ok(Leftover {
                table: "mail_unassignedsender",
                id,
                sender: jobs::sender_of(&item.display_name, &item.domain),
                name,
                shown: with(&item, json!({})),
                back: format!("/mail/subjects/{}/unassigned/", subject.id),
                evidence: item.evidence,
                strongest_subject: item.strongest_subject,
                subject,
            })
        }
        _ => Err(Failure::NotFound),
    }
}

fn evidence_label(evidence: Evidence) -> String {
    tr(match evidence {
        Evidence::OrderMarkup => "Order or booking confirmation",
        Evidence::Transaction => "Order, receipt, invoice or shipping",
        Evidence::Account => "Account notice",
        Evidence::Bulk => "Newsletter or other bulk mail",
        Evidence::None => "Unsorted",
    })
}

pub fn sort(ctx: &mut Ctx) -> Result<Response, Failure> {
    let item = leftover(ctx)?;
    let Some(settings) = ready(ctx)? else { return Ok(redirect(&item.back)) };
    if item.evidence != Evidence::None.as_str() {
        ctx.say(Say::Info, tr("The rules have already sorted this sender."));
        return Ok(redirect(&item.back));
    }
    let redactor = Redactor::for_subject(&ctx.db, &item.subject, &[], "")?;
    let Some(suggestion) = jobs::sort(&settings, &redactor, &item.sender, &item.strongest_subject) else {
        ctx.say(Say::Info, tr(NO_ANSWER));
        return Ok(redirect(&item.back));
    };
    let context = context!(
        item => value(item.shown), kind => ctx.params[0].as_str(), subject => value(item.subject),
        suggestion => context!(
            evidence => suggestion.evidence.as_str(), reason => suggestion.reason, label => settings.source_label(),
        ),
        label => evidence_label(suggestion.evidence), applicable => jobs::SORTABLE.contains(&suggestion.evidence),
    );
    page(ctx, "llm/sort.html", context)
}

pub fn apply_evidence(ctx: &mut Ctx) -> Result<Response, Failure> {
    let item = leftover(ctx)?;
    let word = ctx.form.get("evidence");
    let Some(evidence) = jobs::SORTABLE.into_iter().find(|evidence| evidence.as_str() == word) else {
        ctx.say(Say::Error, tr("That is not an evidence kind the LLM may suggest."));
        return Ok(redirect(&item.back));
    };
    let update = format!("UPDATE {} SET evidence = ?1 WHERE id = ?2 AND evidence = 'none'", item.table);
    let change = db::write(&mut ctx.db)?;
    let changed = change.execute(&update, params![evidence, item.id])?;
    change.commit()?;
    if changed == 0 {
        ctx.say(Say::Info, tr("The rules have sorted this sender in the meantime; nothing changed."));
    } else {
        let values: [(&str, &dyn std::fmt::Display); 2] = [("item", &item.name), ("label", &evidence_label(evidence))];
        ctx.say(Say::Success, tr_fmt("Evidence for {item} set to “{label}”.", &values));
    }
    Ok(redirect(&item.back))
}

// --- 2. Drafts in another language -----------------------------------------------------------

struct About {
    draft: Draft,
    case: Case,
    subject: Subject,
    organization: Organization,
}

fn about(ctx: &Ctx) -> Result<About, Failure> {
    let draft = Draft::get(&ctx.db, ctx.id(0)?).optional()?.ok_or(Failure::NotFound)?;
    let case = Case::get(&ctx.db, draft.case_id)?;
    let subject = Subject::get(&ctx.db, case.subject_id)?;
    let organization = Organization::get(&ctx.db, case.organization_id)?;
    Ok(About { draft, case, subject, organization })
}

fn to_case(about: &About) -> Response {
    redirect(&format!("/cases/{}/", about.case.id))
}

fn proposal_form(subject_line: &str, body: &str) -> Fields {
    Fields::new(vec![
        Field::new("subject_line", Kind::Text, tr("Subject line")).max(500).value(subject_line),
        Field::new("body", Kind::Area { rows: 24 }, tr("Body")).value(body),
    ])
}

/// The translation to review; without `source`, the text the Operator tried to use.
fn show_adapted(
    ctx: &Ctx,
    about: &About,
    form: Fields,
    lang: &str,
    source: Option<String>,
) -> Result<Response, Failure> {
    let case = with(&about.case, json!({"subject": about.subject, "organization": about.organization}));
    let draft = with(&about.draft, json!({"kind_label": about.draft.kind.name()}));
    let context = context!(
        draft => value(draft), case => value(case), form => form.view(),
        proposal => source.map(|label| context!(label)), language => jobs::language_name(lang),
    );
    page(ctx, "llm/adapt.html", context)
}

pub fn adapt_draft(ctx: &mut Ctx) -> Result<Response, Failure> {
    let about = about(ctx)?;
    let Some(settings) = ready(ctx)? else { return Ok(to_case(&about)) };
    let Some(lang) = jobs::adapt_target(&about.draft, &about.organization, &about.subject) else {
        ctx.say(Say::Info, tr("This draft is already in the Organization's language, or no longer awaits approval."));
        return Ok(to_case(&about));
    };
    let draft = &about.draft;
    let redactor = Redactor::for_subject(&ctx.db, &about.subject, &[&draft.sender], &about.case.reference)?;
    let Some((subject_line, body)) = jobs::adapt(&settings, &redactor, &lang, &draft.subject_line, &draft.body) else {
        ctx.say(Say::Info, tr(NO_ANSWER));
        return Ok(to_case(&about));
    };
    let form = proposal_form(&subject_line, &body);
    show_adapted(ctx, &about, form, &lang, Some(settings.source_label()))
}

/// Changing a draft is a step of its Case.
fn edit_draft(_db: &mut Connection, _draft: i64, _subject_line: &str, _body: &str) -> Result<(), CaseError> {
    // TODO(join): call crate::cases::edit_draft once the steps of a Case are there.
    Err(CaseError::Say(tr("Something went wrong. Nothing was sent.")))
}

pub fn accept_draft(ctx: &mut Ctx) -> Result<Response, Failure> {
    let about = about(ctx)?;
    let form = proposal_form("", "").fill(&ctx.form);
    if !form.is_valid() {
        ctx.say(Say::Error, tr("The adapted text was incomplete; the draft is unchanged."));
        return Ok(to_case(&about));
    }
    // The body as typed: its first lines may be indented.
    match edit_draft(&mut ctx.db, about.draft.id, form.get("subject_line"), &ctx.form.raw("body").replace("\r\n", "\n"))
    {
        Ok(()) => {
            ctx.say(Say::Success, tr("The draft now holds the adapted text. It still waits for your approval."));
            Ok(to_case(&about))
        }
        Err(CaseError::Broken(error)) => Err(error.into()),
        Err(error) => {
            ctx.say(Say::Error, error.to_string());
            show_adapted(ctx, &about, form, "", None)
        }
    }
}

// --- 4. Privacy contact ----------------------------------------------------------------------

fn organization(ctx: &Ctx) -> Result<Organization, Failure> {
    Organization::by_slug(&ctx.db, &ctx.params[0])?.ok_or(Failure::NotFound)
}

fn url_form(url: &str) -> Fields {
    Fields::new(vec![
        Field::new("url", Kind::Text, tr("Privacy-policy address"))
            .max(1000)
            .help(tr("The page's https:// address."))
            .value(url),
    ])
}

fn show_contact(
    ctx: &Ctx,
    organization: Organization,
    form: Fields,
    proposal: Option<(jobs::Contact, String, String)>,
) -> Result<Response, Failure> {
    let (proposal, fields) = match proposal {
        None => (None, None),
        Some((contact, url, label)) => {
            let fields = Fields::new(vec![
                Field::new("email", Kind::Text, tr("Email address")).optional().max(300).value(&contact.email),
                Field::new("address", Kind::Area { rows: 4 }, tr("Postal address"))
                    .optional()
                    .max(1000)
                    .value(&contact.address),
                Field::new("webform", Kind::Text, tr("Web form")).optional().max(1000).value(&contact.webform),
            ]);
            (Some(context!(url, label, reason => contact.reason)), Some(fields.view()))
        }
    };
    let context = context!(
        organization => value(organization), form => form.view(), proposal, proposal_form => fields,
    );
    page(ctx, "llm/contact.html", context)
}

pub fn contact(ctx: &mut Ctx) -> Result<Response, Failure> {
    let organization = organization(ctx)?;
    if ready(ctx)?.is_none() {
        return Ok(redirect(&format!("/organizations/o/{}/", organization.slug)));
    }
    let form = url_form(&organization.web);
    show_contact(ctx, organization, form, None)
}

pub fn find_contact(ctx: &mut Ctx) -> Result<Response, Failure> {
    let organization = organization(ctx)?;
    let Some(settings) = ready(ctx)? else {
        return Ok(redirect(&format!("/organizations/o/{}/", organization.slug)));
    };
    let mut form = url_form("").fill(&ctx.form);
    let url = form.get("url").to_owned();
    if form.is_valid() && fetch::address(&url).is_none() {
        form.wrong("url", tr(ADDRESS));
    }
    let mut proposal = None;
    if form.is_valid() {
        match jobs::find_contact(&settings, &url, fetch::public()) {
            Err(sentence) => ctx.say(Say::Error, sentence),
            Ok(None) => ctx.say(Say::Info, tr(NO_CONTACT)),
            Ok(Some(found)) => proposal = Some((found, url, settings.source_label())),
        }
    }
    show_contact(ctx, organization, form, proposal)
}

pub fn confirm_contact(ctx: &mut Ctx) -> Result<Response, Failure> {
    let organization = organization(ctx)?;
    let slug = organization.slug;
    let back = format!("/llm/organizations/{slug}/contact/");
    let form = Fields::new(vec![
        Field::new("email", Kind::Text, tr("Email address")).optional().max(300),
        Field::new("address", Kind::Area { rows: 4 }, tr("Postal address")).optional().max(1000),
        Field::new("webform", Kind::Text, tr("Web form")).optional().max(1000),
        Field::new("url", Kind::Text, tr("Privacy-policy address")).max(1000),
    ])
    .fill(&ctx.form);
    if !form.is_valid() {
        say_errors(ctx, &form);
        return Ok(redirect(&back));
    }
    let names = [("email", tr("email")), ("address", tr("address")), ("webform", tr("webform"))];
    let mut values = Vec::new();
    for (field, name) in &names {
        let text = form.get(field);
        if text.is_empty() {
            continue;
        }
        match overrides::parse_override(field, text) {
            Ok(parsed) => values.push((*field, name.as_str(), parsed)),
            Err(crate::organizations::Error::Said(sentence)) => {
                ctx.say(Say::Error, format!("{name}: {sentence}"));
                return Ok(redirect(&back));
            }
            Err(crate::organizations::Error::Db(error)) => return Err(error.into()),
        }
    }
    if values.is_empty() {
        ctx.say(Say::Error, tr("Keep at least one contact, or go back without saving."));
        return Ok(redirect(&back));
    }
    let note: String = format!("found with the LLM in {}", form.get("url")).chars().take(500).collect();
    let saved = write(&mut ctx.db, |db| {
        values.iter().try_for_each(|(field, _, parsed)| overrides::set_override(db, &slug, field, parsed, &note))
    });
    if said(ctx, saved)?.is_some() {
        let fields = values.iter().map(|(_, name, _)| *name).collect::<Vec<_>>().join(", ");
        let text = "Contact saved as a local override ({fields}) and confirmed.";
        ctx.say(Say::Success, tr_fmt(text, &[("fields", &fields)]));
    }
    Ok(redirect(&format!("/organizations/o/{slug}/")))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use http_body_util::BodyExt;

    use super::*;
    use crate::web::{App, Mode};

    /// A found contact needs a public page, so no request in a test can bring the form up.
    #[test]
    fn a_proposed_contact_is_a_form_to_confirm() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(db::FILE);
        std::fs::copy("tests/golden/household.sqlite3", &file).unwrap();
        let app = Arc::new(App::new(Mode::Server { origin: None }, folder.path().to_owned()));
        let session = Some(app.sessions.start());
        let ctx = Ctx {
            app,
            db: db::connect(&file).unwrap(),
            path: String::new(),
            params: vec!["acme".to_owned()],
            query: Default::default(),
            form: Default::default(),
            cookies: Default::default(),
            address: String::new(),
            session,
        };
        let found = jobs::Contact {
            email: "dpo@acme.example".into(),
            address: "<b>".into(),
            webform: String::new(),
            reason: "<i>".into(),
        };
        let proposal = Some((found, "https://acme.example/p".to_owned(), "Label".to_owned()));
        let response = show_contact(&ctx, organization(&ctx).unwrap(), url_form(""), proposal).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let body = runtime.block_on(response.into_body().collect()).unwrap().to_bytes();
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains("value=\"dpo@acme.example\"") && html.contains("&lt;b&gt;"), "{html}");
        assert!(html.contains("name=\"url\" value=\"https:") && !html.contains("<i>"));
    }
}
