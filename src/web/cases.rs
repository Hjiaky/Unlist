// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The list of Cases, a Case, its drafts, and the answers that came in.

use std::{collections::HashMap, fs, path::Path};

use axum::{
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::Response,
};

use minijinja::context;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

use super::{
    Ctx, Failure,
    backup::FileBody,
    complaints,
    fields::{Field, Fields, Kind, with},
    forms::encode,
    redirect,
    session::Say,
    view::{page, value},
};
use crate::{
    cases::{self, Answer, CaseError, EventKind, change, rechecks, sending},
    deadlines::Deadline,
    household::{self, NamedCase, draft_view, reply_view},
    i18n::{Text, local_date, read_said, today, tr, tr_fmt},
    letters,
    lifecycle::{Action, Given, Question, Request, State, transition},
    llm::{self, redaction::Redactor},
    mail_out,
    message::Message,
    model::{Attachment, Case, Channel, Draft, DraftStatus, Event, Organization, Record, Reply, Subject},
    organizations::{self, overrides},
    outgoing,
    replies::{self, Ingested, Matcher, Source, Why},
    stats,
    storage::{self, Content},
    subjects,
};

const SEARCH_LIMIT: i64 = 50;
const REPLIES: &str = "/cases/replies/";

/// The sentence in an error that the Operator can act on. Anything else becomes a failed page.
pub(super) fn sentence(error: CaseError) -> Result<String, Failure> {
    match error {
        CaseError::Broken(rusqlite::Error::QueryReturnedNoRows) => Err(Failure::NotFound),
        CaseError::Broken(_) | CaseError::Files(_) => Err(error.into()),
        said => Ok(said.to_string()),
    }
}

/// What a step gave; a refused one is said on the next page and gives None.
fn said<T>(ctx: &Ctx, result: Result<T, CaseError>) -> Result<Option<T>, Failure> {
    match result {
        Ok(done) => Ok(Some(done)),
        Err(error) => {
            ctx.say(Say::Error, sentence(error)?);
            Ok(None)
        }
    }
}

fn say_done(ctx: &Ctx, done: Option<()>, sentence: &str) {
    if done.is_some() {
        ctx.say(Say::Success, tr(sentence));
    }
}

fn to_case(case: i64) -> Response {
    redirect(&format!("/cases/{case}/"))
}

/// The Case in the address.
fn named(ctx: &Ctx) -> Result<NamedCase, Failure> {
    household::cases(&ctx.db, "WHERE c.id = ?1", [ctx.id(0)?])?.pop().ok_or(Failure::NotFound)
}

fn day_error(form: &mut Fields, name: &str) {
    if form.day(name).is_some_and(|day| day > today()) {
        form.wrong(name, tr("The date cannot be in the future."));
    }
}

fn with_id_warning(help: &str) -> String {
    let warning = "Never upload an ID document (passport, identity card, driving licence) or a message with one \
                   attached: Unlist cannot recognise one and would keep it. If the Subject sends ID, they attach it \
                   from their own device.";
    format!("{} {}", tr(help), tr(warning))
}

// --- The list ------------------------------------------------------------------------------------

/// Where the last answer stands, as the statistics count it.
const RESULTS: [(&str, &str); 5] = [
    ("removed", "Removed"),
    ("removed_suppression", "Removed, with a Suppression Record confirmed"),
    ("nothing_held", "Nothing held"),
    ("refused", "Refused or partly done"),
    ("kept", "Kept by choice"),
];

const ORDERS: [(&str, &str); 3] = [
    ("due", "c.due_date IS NULL, c.due_date, c.recheck_on IS NULL, c.recheck_on, o.name"),
    ("organization", "o.name, s.name"),
    ("newest", "c.updated_at DESC"),
];

/// Every Case, filtered by Subject, state, result, Organization (slug or number) and Broker (yes or no).
pub fn list(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (db, asked) = (&ctx.db, &ctx.query);
    let query = asked.get("q");
    let subject: Option<i64> = asked.get("subject").parse().ok().filter(|id| *id != 0);
    let state = State::parse(asked.get("state"));
    let result = RESULTS.iter().map(|(key, _)| *key).find(|key| *key == asked.get("result"));
    let broker = match asked.get("broker") {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    };
    let organization_key = asked.get("organization");
    let organization = match organization_key {
        "" => None,
        key => {
            let number: Option<i64> = key.parse().ok();
            let which = "WHERE slug = ?1 OR id = ?2 ORDER BY slug = ?1 DESC";
            Organization::first(db, which, params![key, number])?
        }
    };
    let organization_id = (!organization_key.is_empty()).then(|| organization.as_ref().map_or(0, |found| found.id));
    let order = ORDERS.iter().find(|(key, _)| *key == asked.get("order"));
    let which = format!(
        "WHERE (?1 = '' OR o.name LIKE ?2 ESCAPE '\\' OR lower(c.reference) = lower(?1)) \
         AND (?3 IS NULL OR c.subject_id = ?3) AND (?4 IS NULL OR c.state = ?4) \
         AND (?5 IS NULL OR c.organization_id = ?5) AND (?6 IS NULL OR o.broker = ?6) ORDER BY {}, c.id",
        order.map_or("s.name, o.name", |(_, by)| by)
    );
    let values = params![query, organizations::like(query), subject, state, organization_id, broker];
    let mut cases = household::cases(db, &which, values)?;
    if let Some(result) = result {
        let matching: HashMap<i64, bool> = stats::cases(db)?
            .iter()
            .map(|(case, events)| {
                let now = stats::case_standing(events);
                let (outcome, confirmed) = match result {
                    "removed_suppression" => ("removed", now.suppression_confirmed),
                    other => (other, true),
                };
                (case.id, confirmed && now.outcome.is_some_and(|found| found.as_str() == outcome))
            })
            .collect();
        cases.retain(|row| matching.get(&row.case.id) == Some(&true));
    }
    let filtered = !query.is_empty()
        || !organization_key.is_empty()
        || (subject.is_some() || state.is_some() || result.is_some() || broker.is_some());
    let states: Vec<_> = State::ALL.iter().map(|state| (state.as_str(), state.label())).collect();
    let results: Vec<_> = RESULTS.iter().map(|(key, label)| (*key, tr(label))).collect();
    let context = context!(
        cases => value(cases.iter().map(NamedCase::view).collect::<Vec<_>>()),
        subjects => value(subjects::all(db)?), states => value(states), results => value(results),
        selected_subject => subject, selected_state => state.map_or("", State::as_str),
        selected_result => result.unwrap_or_default(),
        selected_broker => broker.map_or("", |broker| if broker { "yes" } else { "no" }),
        organization => value(organization), organization_key, query,
        order => order.map_or("", |(key, _)| key), filtered,
    );
    page(ctx, "cases/list.html", context)
}

// --- Opening one ---------------------------------------------------------------------------------

/// The Case whose answer named other Organizations, if the page was opened from there.
fn named_by(ctx: &Ctx) -> Result<Option<NamedCase>, Failure> {
    let asked = Some(ctx.query.get("named_by")).filter(|id| !id.is_empty()).unwrap_or(ctx.form.get("named_by"));
    let Ok(id) = asked.parse::<i64>() else { return Ok(None) };
    household::cases(&ctx.db, "WHERE c.id = ?1", [id])?.pop().map(Some).ok_or(Failure::NotFound)
}

pub fn new(ctx: &mut Ctx) -> Result<Response, Failure> {
    let asked = Some(ctx.query.get("subject")).filter(|id| !id.is_empty()).unwrap_or(ctx.form.get("subject"));
    let selected_subject: Option<i64> = asked.parse().ok();
    let query = ctx.query.get("q");
    let found = if query.is_empty() { Vec::new() } else { organizations::search(&ctx.db, query, SEARCH_LIMIT, 0)?.0 };
    let organizations: Vec<Json> =
        found.iter().map(|found| with(found, json!({"contact_confirmed": found.contact_confirmed()}))).collect();
    let context = context!(
        subjects => value(subjects::all(&ctx.db)?), selected_subject, query,
        organizations => value(organizations), limit => SEARCH_LIMIT,
        named_by => value(named_by(ctx)?.map(|row| row.view())),
    );
    page(ctx, "cases/new.html", context)
}

pub fn open(ctx: &mut Ctx) -> Result<Response, Failure> {
    let subject: Option<i64> = ctx.form.get("subject").parse().ok();
    let subject = subject.and_then(|id| Subject::get(&ctx.db, id).optional().transpose()).transpose()?;
    let slug = match ctx.form.has("web") {
        true => super::organizations::add(ctx)?,
        false => Some(ctx.form.get("organization").to_owned()),
    };
    let Some(slug) = slug else { return new(ctx) };
    let organization = Organization::by_slug(&ctx.db, &slug)?.filter(|found| !found.obsolete);
    let (Some(subject), Some(organization)) = (subject, organization) else {
        ctx.say(Say::Error, tr("Choose a Subject and an Organization."));
        return new(ctx);
    };
    let (data, direct) = (ctx.app.data.clone(), !ctx.form.get("direct_removal").is_empty());
    let named_by = named_by(ctx)?.filter(|row| row.case.subject_id == subject.id);
    let opened = change(&mut ctx.db, |db| {
        let case = cases::open_case(db, &data, subject.id, organization.id, direct, today())?;
        if let Some(row) = &named_by {
            let text = Text::new("{organization} named this Organization in its answer ({reference}).");
            let text = text
                .with("organization", row.names.organization.as_str())
                .with("reference", row.case.reference.as_str());
            cases::add_note(db, case.id, text, today(), json!({"case": row.case.id}))?;
        }
        Ok(case)
    });
    if let Err(CaseError::Exists(case, text)) = opened {
        ctx.say(Say::Error, text);
        return Ok(to_case(case));
    }
    let Some(case) = said(ctx, opened)? else { return new(ctx) };
    let text = "Case {reference} opened. Its first draft waits for approval.";
    ctx.say(Say::Success, tr_fmt(text, &[("reference", &case.reference)]));
    Ok(match named_by {
        Some(row) => redirect(&format!("/cases/new/?subject={}&named_by={}", subject.id, row.case.id)), // the next name
        None => to_case(case.id),
    })
}

// --- One Case ------------------------------------------------------------------------------------

/// Here the Organization answered already: the main button is the Subject's decision, not another answer.
const DECIDE: [State; 3] = [State::Paused, State::ListingFound, State::Refused];

fn sent_form() -> Fields {
    Fields::new(vec![Field::new("sent_on", Kind::Date, tr("Sent on")).value(today())])
}

fn recheck_form(now: &str) -> Fields {
    let help = tr("Days between re-checks, \"close\" to close instead, or empty for the default.");
    let field = Field::new("recheck_override", Kind::Text, tr("Re-check for this Case"));
    Fields::new(vec![field.optional().max(10).help(help).value(now)])
}

fn upload_form() -> Fields {
    let help = with_id_warning("The Organization's email, saved as .eml.");
    let kind = Kind::File { accept: ".eml,message/rfc822" };
    Fields::new(vec![Field::new("eml", kind, tr("Upload a reply (.eml)")).help(help)])
}

fn portal_form() -> Fields {
    let help = tr("Where the Organization wants the request.");
    Fields::new(vec![Field::new("url", Kind::Text, tr("Portal or web form link")).max(1000).help(help)])
}

fn early_form() -> Fields {
    let help = tr("Recorded on the Case. For example: new mail from the Organization since its last answer.");
    let field = Field::new("reason", Kind::Area { rows: 2 }, tr("Why re-check early"));
    Fields::new(vec![field.max(500).help(help)])
}

/// What approving this draft does, for its button.
fn approve_label(draft: &Draft, sends: bool) -> String {
    let lines = draft.recipient.lines().collect::<Vec<_>>().join(", ");
    let (text, name) = match draft.channel {
        _ if sends => ("Approve and send to {recipient} (Unlist sends it)", "recipient"),
        Channel::Email => ("Approve, then send it by hand to {recipient}", "recipient"),
        Channel::Webform => ("Approve, then submit it at {recipient}", "recipient"),
        Channel::Letter => ("Approve, then post it to {address}", "address"),
    };
    tr_fmt(text, &[(name, &lines)])
}

fn deadline_view(deadline: &Deadline) -> Json {
    let steps: Vec<Json> = deadline
        .steps
        .iter()
        .map(|step| json!({"on": step.on, "text": step.text, "moves_deadline": step.moves_deadline}))
        .collect();
    json!({
        "jurisdiction": deadline.jurisdiction,
        "country": deadline.country,
        "holidays_known": deadline.holidays_known,
        "due_date": deadline.due_date,
        "reminder_due_date": deadline.reminder_due_date,
        "paused_since": deadline.paused_since,
        "extended": deadline.extended,
        "steps": steps,
    })
}

fn event_view(event: &Event, attachments: &[Attachment]) -> Json {
    let attachments: Vec<&Attachment> =
        attachments.iter().filter(|attachment| attachment.event_id == Some(event.id)).collect();
    let label = EventKind::parse(&event.kind).map_or_else(|| event.kind.clone(), EventKind::label);
    let text = event.details.as_object().map(read_said).unwrap_or_default();
    with(event, json!({"kind_label": label, "text": text, "attachments": attachments}))
}

pub fn detail(ctx: &mut Ctx) -> Result<Response, Failure> {
    let row = named(ctx)?;
    let (db, case, id) = (&ctx.db, &row.case, row.case.id);
    let subject = Subject::get(db, case.subject_id)?;
    let organization = Organization::get(db, case.organization_id)?;
    let events = cases::events(db, id)?;
    let attachments = Attachment::all(db, "WHERE case_id = ?1 ORDER BY uploaded_at, id", [id])?;
    let replies = Reply::all(db, "WHERE case_id = ?1 ORDER BY received_at DESC, id DESC", [id])?;
    let unread = replies.iter().rfind(|reply| reply.status == "to_confirm"); // the earliest

    let (asked, pushed_back) = cases::demands(&events);
    let paused = case.state == State::Paused;
    let available = cases::available_actions(db, case)?;
    // Stopping is at the bottom of the page, and a bounce has its own form for the new address.
    let actions: Vec<Json> = available
        .iter()
        .filter(|action| !matches!(action, Action::Stop | Action::FixContact))
        .map(|action| {
            let (label, url) = match action {
                Action::SendDetails if asked == Some(Question::Clarification) => {
                    (tr("Answer the question"), format!("/cases/{id}/details/"))
                }
                Action::SendDetails => (action.label(), format!("/cases/{id}/details/")),
                Action::SendId => (action.label(), format!("/cases/{id}/send-id/")),
                _ => (action.label(), String::new()),
            };
            json!([action, label, url])
        })
        .collect();
    let bounced = match available.contains(&Action::FixContact) {
        true => cases::bounced_address(db, case)?,
        false => String::new(),
    };

    let mailboxes = subject.mailboxes(db)?;
    let drafts = Draft::all(db, "WHERE case_id = ?1 ORDER BY created_at DESC, id DESC", [id])?;
    let drafts = drafts
        .iter()
        .map(|draft| {
            let sends = sending::sends(draft, &mailboxes);
            let waits = draft.status == DraftStatus::AwaitingApproval;
            Ok(json!({
                "draft": draft_view(draft),
                "seen": sending::digest(draft, sends),
                "approve_label": approve_label(draft, sends),
                "adapt_to": if waits { adapt_to(db, draft)? } else { None },
            }))
        })
        .collect::<Result<Vec<Json>, Failure>>()?;
    let pending = cases::pending_draft(db, id)?;
    let (to_approve, to_send) = match pending {
        Some(draft) if draft.status == DraftStatus::AwaitingApproval => (Some(draft), None),
        other => (None, other),
    };
    let mailto = to_send
        .as_ref()
        .filter(|draft| draft.channel == Channel::Email)
        .map(|draft| outgoing::mailto_link(draft, ctx.on_windows()));
    let (mailto, mailto_whole) = mailto.unzip();

    let deadline = cases::case_deadline(db, case)?;
    let answered = rechecks::answered_recently(db, case, today())?;
    let suggestion = rechecks::suggestion(db, case, today())?
        .map(|found| json!({"text": found.text, "answered_on": found.answered_on, "last_seen": found.last_seen}));
    let request = Request::parse(&case.request).map(|request| request.draft().name());
    let take_back = cases::can_take_back(db, id)?.map(|event| event_view(&event, &[]));
    let decide = DECIDE.contains(&case.state) && !actions.is_empty();
    let portal = cases::PORTAL_STATES.contains(&case.state).then(|| portal_form().view());
    let early = (case.state == State::Resting || answered.is_some()).then(|| early_form().view());
    let first = context!(
        case => value(row.view()), request_label => request, actions => value(actions), decide,
        bounced_address => bounced, unread => value(unread.map(reply_view)),
        to_approve => value(to_approve), to_send => value(&to_send), mailto, mailto_whole,
        being_sent => to_send.as_ref().is_some_and(sending::being_sent),
        mark_sent_form => sent_form().view(),
        answered => events.iter().any(|event| {
            use EventKind::{ListingFound, NothingHeld, Refused, Removed};
            matches!(EventKind::parse(&event.kind), Some(NothingHeld | ListingFound | Removed | Refused))
        }),
        can_record_outcome => !cases::available_outcomes(db, case)?.is_empty(),
        deadline_shown => deadline.is_some() && case.state.has_clock(),
        outside_gdpr => letters::outside_gdpr(&subject),
        asked => value(asked.filter(|_| paused).map(|asked| match asked {
            Question::Clarification => "clarification",
            Question::IdOrDetails => "id_or_details",
        })),
        persistent_demand => paused && pushed_back && asked == Some(Question::IdOrDetails),
        complaint => complaints::panel(db, case)?,
    );
    let rest = context!(
        returned_listing => value(rechecks::returned_listing(db, case)?), suggestion => value(suggestion),
        answered => value(answered), early_form => early,
        drafts => value(drafts), replies => value(replies.iter().map(reply_view).collect::<Vec<_>>()),
        upload_form => upload_form().view(),
        events => value(events.iter().map(|event| event_view(event, &attachments)).collect::<Vec<_>>()),
        attachments => value(attachments), take_back => value(take_back),
        deadline => value(deadline.as_ref().map(deadline_view)), portal_form => portal,
        recheck_intervals => value(cases::recheck_intervals(case, &organization)),
        recheck_form => recheck_form(&case.recheck_override).view(),
        can_stop => available.contains(&Action::Stop),
    );
    page(ctx, "cases/detail.html", context!(..first, ..rest))
}

/// The steps that are one button. Sending details or an ID have their own pages.
const BUTTONS: [Action; 11] = [
    Action::PrepareRequest,
    Action::RequestRemoval,
    Action::KeepListing,
    Action::PushBack,
    Action::FixContact,
    Action::SendReminder,
    Action::DraftComplaint,
    Action::AcceptRefusal,
    Action::AskReconsider,
    Action::Reopen,
    Action::Stop,
];

pub fn act(ctx: &mut Ctx) -> Result<Response, Failure> {
    let id = ctx.id(0)?;
    let action = Action::parse(&ctx.params[1]).filter(|action| BUTTONS.contains(action)).ok_or(Failure::NotFound)?;
    let data = ctx.app.data.clone();
    let done = change(&mut ctx.db, |db| {
        cases::act(db, &data, id, action, today())?;
        Ok(Case::get(db, id)?)
    });
    if let Some(case) = said(ctx, done)? {
        ctx.say(Say::Success, tr_fmt("Done. This Case is now: {state}.", &[("state", &case.state.label())]));
    }
    Ok(to_case(id))
}

/// After a bounce: keep the new privacy address (or try the old one again) and prepare the email again.
pub fn contact(ctx: &mut Ctx) -> Result<Response, Failure> {
    let id = ctx.id(0)?;
    let (new, again) = (ctx.form.get("email").to_owned(), ctx.form.get("again") == "yes");
    let data = ctx.app.data.clone();
    let plain = |error| match error {
        organizations::Error::Said(text) => CaseError::Say(text),
        organizations::Error::Db(error) => error.into(),
    };
    let done = change(&mut ctx.db, |db| {
        let case = Case::get(db, id)?;
        let organization = Organization::get(db, case.organization_id)?;
        if organization.obsolete {
            let gone = "{organization} no longer exists, so nothing can be sent to it. Stop this Case.";
            return Err(CaseError::Say(tr_fmt(gone, &[("organization", &organization.name)])));
        }
        if !again {
            let old = cases::bounced_address(db, &case)?;
            if new.is_empty() || new.to_lowercase() == old.to_lowercase() {
                return Err(CaseError::Say(tr("Enter another address than the one that bounced.")));
            }
            let address = overrides::parse_override("email", &new).map_err(plain)?;
            let note = format!("after {old} bounced");
            overrides::set_override(db, &organization.slug, "email", &address, &note).map_err(plain)?;
        }
        cases::act(db, &data, id, Action::FixContact, today())
    });
    say_done(ctx, said(ctx, done)?, "The email is prepared again. It waits for your approval.");
    Ok(to_case(id))
}

pub fn take_back(ctx: &mut Ctx) -> Result<Response, Failure> {
    let id = ctx.id(0)?;
    let data = ctx.app.data.clone();
    let done = cases::take_back(&mut ctx.db, &data, id);
    say_done(ctx, said(ctx, done)?, "Taken back. The Case is as it was before.");
    Ok(to_case(id))
}

pub fn recheck(ctx: &mut Ctx) -> Result<Response, Failure> {
    let id = ctx.id(0)?;
    let days = ctx.form.get("recheck_override").to_owned();
    let saved = change(&mut ctx.db, |db| {
        rechecks::set_override(db, id, &days)?;
        Ok(Case::get(db, id)?.state)
    });
    if let Some(state) = said(ctx, saved)? {
        ctx.say(
            Say::Success,
            tr(match state {
                State::Closed => "Saved. The Case is closed: it counts once the Case is reopened and answered.",
                _ => "Saved.",
            }),
        );
    }
    Ok(to_case(id))
}

pub fn early_recheck(ctx: &mut Ctx) -> Result<Response, Failure> {
    let id = ctx.id(0)?;
    let form = early_form().fill(&ctx.form);
    if !form.is_valid() {
        ctx.say(Say::Error, tr("Say why the re-check should come early."));
        return Ok(to_case(id));
    }
    let data = ctx.app.data.clone();
    let done = change(&mut ctx.db, |db| rechecks::early(db, &data, id, form.get("reason"), today()));
    say_done(ctx, said(ctx, done)?, "Early re-check prepared: a fresh Access Request waits for approval.");
    Ok(to_case(id))
}

// --- The Organization's answer -------------------------------------------------------------------

/// The answers that can be recorded now, for a choice.
fn outcomes(db: &Connection, case: &Case) -> Result<Vec<(String, String)>, Failure> {
    let outcomes = cases::available_outcomes(db, case)?;
    Ok(outcomes.into_iter().map(|outcome| (outcome.as_str().to_owned(), outcome.label())).collect())
}

fn outcome_form(mut choices: Vec<(String, String)>) -> Fields {
    choices.insert(0, (String::new(), tr("Choose what happened…")));
    let help = "For a refusal: the reason or legal duty the Organization names, in its own words.";
    let confirmed = tr("The Broker confirmed it keeps a Suppression Record");
    Fields::new(vec![
        Field::new("outcome", Kind::Select(choices), tr("What happened")),
        Field::new("occurred_on", Kind::Date, tr("On")).value(today()).help(tr("The day the answer arrived.")),
        Field::new("suppression_confirmed", Kind::Check, confirmed).optional().help(tr("For a removal.")),
        Field::new("exception", Kind::Area { rows: 3 }, tr("Exception cited")).optional().help(tr(help)),
        Field::new("with_reasons", Kind::Check, tr("The extension notice gives reasons"))
            .optional()
            .help(tr("For an extension.")),
        Field::new("note", Kind::Area { rows: 2 }, tr("Note")).optional(),
        Field::new("file", Kind::File { accept: "" }, tr("The reply (.eml) or another file"))
            .optional()
            .help(with_id_warning("Kept as evidence.")),
    ])
}

/// The Case and its form, or the way back when no answer can be recorded.
fn answerable(ctx: &Ctx) -> Result<Result<(NamedCase, Fields), Response>, Failure> {
    let row = named(ctx)?;
    let choices = outcomes(&ctx.db, &row.case)?;
    if choices.is_empty() {
        ctx.say(Say::Error, tr("No answer from the Organization can be recorded in this state."));
        return Ok(Err(to_case(row.case.id)));
    }
    Ok(Ok((row, outcome_form(choices))))
}

fn show_outcome(ctx: &Ctx, row: &NamedCase, form: &Fields) -> Result<Response, Failure> {
    page(ctx, "cases/outcome.html", context!(case => value(row.view()), form => form.view()))
}

pub fn outcome(ctx: &mut Ctx) -> Result<Response, Failure> {
    match answerable(ctx)? {
        Ok((row, form)) => show_outcome(ctx, &row, &form),
        Err(back) => Ok(back),
    }
}

/// What a form says about an answer. `record_outcome` takes what concerns the outcome.
fn answer(form: &Fields, reply: Option<i64>) -> Answer<'_> {
    Answer {
        suppression_confirmed: !form.get("suppression_confirmed").is_empty(),
        exception: form.get("exception"),
        with_reasons: !form.get("with_reasons").is_empty(),
        note: form.get("note"),
        reply,
    }
}

pub fn record_outcome(ctx: &mut Ctx) -> Result<Response, Failure> {
    let (row, form) = match answerable(ctx)? {
        Ok(found) => found,
        Err(back) => return Ok(back),
    };
    let mut form = form.fill(&ctx.form);
    day_error(&mut form, "occurred_on");
    let (Some(outcome), Some(on), true) =
        (Action::parse(form.get("outcome")), form.day("occurred_on"), form.is_valid())
    else {
        return show_outcome(ctx, &row, &form);
    };
    // The answer and its file are recorded together, or neither is.
    let (upload, data) = (ctx.form.take_file("file"), ctx.app.data.clone());
    let mut stored = None;
    let recorded = change(&mut ctx.db, |db| {
        let event = cases::record_outcome(db, row.case.id, outcome, on, &answer(&form, None))?;
        if let Some(upload) = &upload {
            let file = storage::store(db, &data, &row.case, Content::Upload(upload), Some(event.id), None)?;
            stored = Some(file.stored_path);
        }
        Ok(Case::get(db, row.case.id)?)
    });
    if let (Err(_), Some(path)) = (&recorded, stored)
        && let Err(error) = storage::delete_file(&data, &path)
    {
        crate::log!("could not delete {path}: {error}");
    }
    let Some(case) = said(ctx, recorded)? else { return show_outcome(ctx, &row, &form) };
    let mut text = tr_fmt("Recorded. This Case is now: {state}.", &[("state", &case.state.label())]);
    if cases::can_take_back(&ctx.db, case.id)?.is_some() {
        text = format!("{text} {}", tr("A mistake? Take it back below."));
    }
    ctx.say(Say::Success, text);
    Ok(to_case(case.id))
}

// --- Drafts --------------------------------------------------------------------------------------

/// The draft in the address.
fn draft(ctx: &Ctx) -> Result<Draft, Failure> {
    Draft::get(&ctx.db, ctx.id(0)?).optional()?.ok_or(Failure::NotFound)
}

fn case_of(ctx: &Ctx, draft: &Draft) -> Result<NamedCase, Failure> {
    household::cases(&ctx.db, "WHERE c.id = ?1", [draft.case_id])?.pop().ok_or(Failure::NotFound)
}

pub fn draft_approve(ctx: &mut Ctx) -> Result<Response, Failure> {
    let draft = draft(ctx)?;
    let seen = ctx.form.get("seen").to_owned();
    let sends = sending::will_send(&ctx.db, &draft)?;
    let approved = sending::approve(&mut ctx.db, draft.id, &seen, today(), mail_out::send);
    match said(ctx, approved)?.map(|draft| draft.status) {
        Some(DraftStatus::Sent) => {
            let text = tr_fmt("Approved and sent to {recipient}.", &[("recipient", &draft.recipient)]);
            ctx.say(Say::Success, text);
        }
        Some(DraftStatus::HandedOver) => {
            if sends {
                ctx.say(Say::Error, mail_out::last_problem(&ctx.db, &draft)?);
            }
            ctx.say(Say::Success, tr("Approved, but not sent yet. Send it as shown here."));
        }
        _ => {} // the Case's page says that nobody knows whether it left
    }
    Ok(to_case(draft.case_id))
}

pub fn draft_discard(ctx: &mut Ctx) -> Result<Response, Failure> {
    let draft = draft(ctx)?;
    let done = change(&mut ctx.db, |db| sending::discard(db, draft.id, today()));
    say_done(ctx, said(ctx, done)?, "Draft discarded.");
    Ok(to_case(draft.case_id))
}

pub fn draft_sent(ctx: &mut Ctx) -> Result<Response, Failure> {
    let draft = draft(ctx)?;
    let Some(on) = sent_form().fill(&ctx.form).day("sent_on") else {
        ctx.say(Say::Error, tr("Enter the day it was sent."));
        return Ok(to_case(draft.case_id));
    };
    let done = change(&mut ctx.db, |db| sending::mark_sent(db, draft.id, on));
    say_done(ctx, said(ctx, done)?, "Marked sent. Unlist keeps the deadline from here.");
    Ok(to_case(draft.case_id))
}

pub fn draft_not_sent(ctx: &mut Ctx) -> Result<Response, Failure> {
    let draft = draft(ctx)?;
    let done = change(&mut ctx.db, |db| sending::was_not_sent(db, draft.id));
    say_done(ctx, said(ctx, done)?, "Noted. Send it by hand as shown here.");
    Ok(to_case(draft.case_id))
}

fn edit_form() -> Fields {
    Fields::new(vec![
        Field::new("subject_line", Kind::Text, tr("Subject line")).max(500),
        Field::new("body", Kind::Area { rows: 24 }, tr("Body")),
    ])
}

fn show_edit(ctx: &Ctx, draft: &Draft, form: &Fields) -> Result<Response, Failure> {
    let case = case_of(ctx, draft)?.view();
    let context = context!(draft => value(draft_view(draft)), case => value(case), form => form.view());
    page(ctx, "cases/draft_edit.html", context)
}

pub fn draft_edit(ctx: &mut Ctx) -> Result<Response, Failure> {
    let draft = draft(ctx)?;
    if draft.status != DraftStatus::AwaitingApproval {
        ctx.say(Say::Error, tr("Only a draft awaiting approval can be changed."));
        return Ok(to_case(draft.case_id));
    }
    let mut form = edit_form();
    form.fields[0].value.clone_from(&draft.subject_line);
    form.fields[1].value.clone_from(&draft.body);
    show_edit(ctx, &draft, &form)
}

pub fn draft_save(ctx: &mut Ctx) -> Result<Response, Failure> {
    let draft = draft(ctx)?;
    let form = edit_form().fill(&ctx.form);
    if !form.is_valid() {
        return show_edit(ctx, &draft, &form);
    }
    let (subject_line, body) = (form.get("subject_line"), form.get("body"));
    let saved = change(&mut ctx.db, |db| cases::edit_draft(db, draft.id, subject_line, body, today()));
    match said(ctx, saved)? {
        None if draft.status == DraftStatus::AwaitingApproval => show_edit(ctx, &draft, &form),
        _ => Ok(to_case(draft.case_id)),
    }
}

/// The draft in the address, if it was approved: nothing else can be taken along.
fn approved(ctx: &Ctx) -> Result<Draft, Failure> {
    let fits = |draft: &Draft| !matches!(draft.status, DraftStatus::AwaitingApproval | DraftStatus::Discarded);
    Some(draft(ctx)?).filter(fits).ok_or(Failure::NotFound)
}

/// A file to save, whatever its sender called it.
fn download(body: Body, content_type: &'static str, name: &str) -> Result<Response, Failure> {
    let plain = name.chars().all(|char| matches!(char, ' '..='~') && char != '"' && char != '\\');
    let disposition = match plain {
        true => format!("attachment; filename=\"{name}\""),
        false => format!("attachment; filename*=utf-8''{}", encode(name)),
    };
    let mut response = Response::new(body);
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&disposition)?);
    Ok(response)
}

pub fn draft_eml(ctx: &mut Ctx) -> Result<Response, Failure> {
    let draft = approved(ctx)?;
    let row = case_of(ctx, &draft)?;
    let email = outgoing::email(&draft, &row.names.subject, draft.status != DraftStatus::Sent);
    download(Body::from(email), "message/rfc822", &format!("{}-{}.eml", row.case.reference, draft.kind))
}

/// The letter as a page to print.
pub fn draft_letter(ctx: &mut Ctx) -> Result<Response, Failure> {
    let draft = approved(ctx)?;
    let row = case_of(ctx, &draft)?;
    let address = match draft.channel {
        Channel::Letter => draft.recipient.clone(),
        _ => Organization::get(&ctx.db, row.case.organization_id)?.address,
    };
    let date = letters::format_date(Some(today()), &draft.lang);
    let context = context!(case => value(row.view()), draft => value(draft), address, date);
    page(ctx, "cases/letter.html", context)
}

pub fn attachment(ctx: &mut Ctx) -> Result<Response, Failure> {
    let attachment = Attachment::get(&ctx.db, ctx.id(0)?).optional()?.ok_or(Failure::NotFound)?;
    let path = storage::stored_file(&ctx.app.data, &attachment.stored_path).ok().filter(|path| path.is_file());
    let file = fs::File::open(path.ok_or(Failure::NotFound)?)?;
    download(Body::new(FileBody(file)), "application/octet-stream", &attachment.original_name)
}

// --- Replies -------------------------------------------------------------------------------------

/// The choice that keeps a reply on its Case without recording an answer.
const ATTACH_ONLY: &str = "attach_only";

/// The Operator's decision on one reply: the suggested outcome is pre-selected, never applied.
fn confirm_form(db: &Connection, reply: &Reply, case: &Case) -> Result<Fields, Failure> {
    let mut choices = outcomes(db, case)?;
    choices.push((ATTACH_ONLY.into(), tr("Keep it on the Case, no outcome (for example an acknowledgement)")));
    let suggested = choices.iter().find(|(key, _)| *key == reply.suggested_outcome);
    let suggested = suggested.map_or(ATTACH_ONLY, |(key, _)| key).to_owned();
    let tick = |ticked: Option<bool>| if ticked == Some(true) { "on" } else { "" };
    let confirmed = tr("The Broker confirmed it keeps a Suppression Record");
    let form = Fields::new(vec![
        Field::new("outcome", Kind::Select(choices), tr("What the reply says")).value(suggested),
        Field::new("occurred_on", Kind::Date, tr("Arrived on")).value(local_date(reply.received_at)),
        Field::new("suppression_confirmed", Kind::Check, confirmed).optional().value(tick(reply.suggested_suppression)),
        Field::new("exception", Kind::Area { rows: 2 }, tr("Exception cited"))
            .optional()
            .value(&reply.suggested_exception),
        Field::new("with_reasons", Kind::Check, tr("The extension notice gives reasons"))
            .optional()
            .value(tick(reply.suggested_with_reasons)),
        Field::new("note", Kind::Area { rows: 2 }, tr("Note")).optional(),
    ]);
    Ok(form.prefix(&format!("r{}-", reply.id)))
}

/// `cases`: (number, label) of the Subject's.
fn assign_form(reply: &Reply, cases: impl Iterator<Item = (String, String)>) -> Fields {
    let mut choices = vec![(String::new(), String::from("---------"))];
    choices.extend(cases);
    Fields::new(vec![Field::new("case", Kind::Select(choices), tr("Case"))]).prefix(&format!("r{}-", reply.id))
}

fn cases_to_assign(rows: &[NamedCase], subject: i64) -> impl Iterator<Item = (String, String)> {
    rows.iter()
        .filter(move |row| row.case.subject_id == subject)
        .map(|row| (row.case.id.to_string(), format!("{}: {}", row.case.reference, row.names.organization)))
}

pub fn replies(ctx: &mut Ctx) -> Result<Response, Failure> {
    show_replies(ctx, None)
}

/// Replies to confirm, the nearest deadline first, and those without a Case.
///
/// `refused` is a reply whose form was not accepted: it is shown again as it was filled in.
fn show_replies(ctx: &Ctx, mut refused: Option<(&Reply, Fields)>) -> Result<Response, Failure> {
    let db = &ctx.db;
    let waiting = "WHERE reply_id IN (SELECT id FROM cases_reply WHERE status = 'to_confirm') ORDER BY uploaded_at, id";
    let files = Attachment::all(db, waiting, [])?;
    let all_cases = household::cases(db, "ORDER BY c.updated_at DESC, c.id DESC", [])?;
    let (mut to_confirm, mut unmatched, mut not_recorded) = (Vec::new(), Vec::new(), None);
    for (reply, case, subject) in household::replies_to_confirm(db)? {
        let mut view = reply_view(&reply);
        view["subject"] = json!({"name": subject});
        let Some(row) = case else {
            let form = assign_form(&reply, cases_to_assign(&all_cases, reply.subject_id));
            unmatched.push(context!(reply => value(view), form => form.view()));
            continue;
        };
        view["case"] = row.view();
        let form = match refused.take_if(|(refused, _)| refused.id == reply.id) {
            Some((_, form)) => {
                not_recorded = Some(context!(organization => &row.names.organization, id => reply.id));
                form
            }
            None => confirm_form(db, &reply, &row.case)?,
        };
        // Without its .eml, which has its own link.
        let files =
            files.iter().filter(|file| file.reply_id == Some(reply.id) && Some(file.id) != reply.raw_attachment_id);
        let files: Vec<&Attachment> = files.collect();
        let due = (row.case.due_date.is_none(), row.case.due_date);
        to_confirm.push((due, context!(reply => value(view), form => form.view(), files => value(files))));
    }
    to_confirm.sort_by_key(|(due, _)| *due);
    let to_confirm: Vec<_> = to_confirm.into_iter().map(|(_, item)| item).collect();
    let wrong = not_recorded.is_some();
    if let Some((_, form)) = refused {
        ctx.say(Say::Error, form.error); // somebody else dealt with it meanwhile
    }
    let mut response = page(ctx, "cases/replies.html", context!(to_confirm, unmatched, not_recorded))?;
    if wrong {
        *response.status_mut() = StatusCode::BAD_REQUEST;
    }
    Ok(response)
}

/// The reply in the address.
fn reply(ctx: &Ctx) -> Result<Reply, Failure> {
    Reply::get(&ctx.db, ctx.id(0)?).optional()?.ok_or(Failure::NotFound)
}

/// Back to where the button was: the Case's page or the queue.
fn after_reply(ctx: &Ctx, case: Option<i64>) -> Response {
    match case.filter(|_| ctx.form.get("next") == "case") {
        Some(case) => to_case(case),
        None => redirect(REPLIES),
    }
}

pub fn reply_confirm(ctx: &mut Ctx) -> Result<Response, Failure> {
    let reply = reply(ctx)?;
    let Some(case) = reply.case_id else {
        ctx.say(Say::Error, tr("Assign the reply to a Case first."));
        return Ok(redirect(REPLIES));
    };
    if reply.status != "to_confirm" {
        ctx.say(Say::Error, tr("This reply was already dealt with.")); // a second click
        return Ok(after_reply(ctx, reply.case_id));
    }
    let mut form = confirm_form(&ctx.db, &reply, &Case::get(&ctx.db, case)?)?.fill(&ctx.form);
    day_error(&mut form, "occurred_on");
    let (Some(on), true) = (form.day("occurred_on"), form.is_valid()) else {
        return show_replies(ctx, Some((&reply, form)));
    };
    let outcome = Action::parse(form.get("outcome"));
    let given = answer(&form, Some(reply.id));
    if let Err(error) = change(&mut ctx.db, |db| replies::confirm(db, reply.id, outcome, on, &given)) {
        form.error = sentence(error)?;
        return show_replies(ctx, Some((&reply, form)));
    }
    let row = household::cases(&ctx.db, "WHERE c.id = ?1", [case])?.pop().ok_or(Failure::NotFound)?;
    let actor = row.case.state.next_actor(&tr("You"), &row.names.subject);
    let (organization, state) = (&row.names.organization, row.case.state.label());
    let text = "{organization}: recorded. {state}. Next: {actor}.";
    ctx.say(Say::Success, tr_fmt(text, &[("organization", organization), ("state", &state), ("actor", &actor)]));
    Ok(after_reply(ctx, Some(case)))
}

pub fn reply_dismiss(ctx: &mut Ctx) -> Result<Response, Failure> {
    let reply = reply(ctx)?;
    let data = ctx.app.data.clone();
    let done = replies::dismiss(&mut ctx.db, &data, reply.id);
    say_done(ctx, said(ctx, done)?, "Reply dismissed. Its text and files were deleted.");
    Ok(after_reply(ctx, reply.case_id))
}

pub fn reply_assign(ctx: &mut Ctx) -> Result<Response, Failure> {
    let reply = reply(ctx)?;
    let rows = household::cases(&ctx.db, "WHERE c.subject_id = ?1", [reply.subject_id])?;
    let form = assign_form(&reply, cases_to_assign(&rows, reply.subject_id)).fill(&ctx.form);
    let chosen = rows.iter().find(|row| form.is_valid() && row.case.id.to_string() == form.get("case"));
    let Some(row) = chosen else {
        ctx.say(Say::Error, tr("Choose a Case of this Subject."));
        return Ok(redirect(REPLIES));
    };
    let data = ctx.app.data.clone();
    let done = replies::assign(&mut ctx.db, &data, reply.id, row.case.id);
    if said(ctx, done)?.is_none() {
        return Ok(redirect(REPLIES));
    }
    let text = "Reply assigned to Case {reference}.";
    ctx.say(Say::Success, tr_fmt(text, &[("reference", &row.case.reference)]));
    Ok(redirect(&format!("{REPLIES}#reply-{}", reply.id)))
}

/// An email the Organization sent, saved as a file and uploaded on the page of its Case.
pub fn reply_upload(ctx: &mut Ctx) -> Result<Response, Failure> {
    let row = named(ctx)?;
    let back = to_case(row.case.id);
    let Some(upload) = ctx.form.take_file("eml") else {
        ctx.say(Say::Error, tr("Choose an .eml file."));
        return Ok(back);
    };
    let raw = fs::read(&upload.path)?;
    let headers = Message::read(&raw).headers;
    if headers.text("From").is_empty() && headers.text("Subject").is_empty() {
        ctx.say(Say::Error, tr("This does not look like an email (.eml) file."));
        return Ok(back);
    }
    let data = ctx.app.data.clone();
    let taken = take_in(&mut ctx.db, &data, &row.case, &raw);
    let why = match said(ctx, taken)? {
        None => return Ok(back),
        Some(Ingested::Stored(id)) => {
            let reply = Reply::get(&ctx.db, id)?;
            ctx.say(
                Say::Success,
                if reply.status == "auto_recorded" {
                    let kind = reply_view(&reply)["kind_label"].as_str().unwrap_or_default().to_owned();
                    tr_fmt("Reply taken in and recorded: {kind}.", &[("kind", &kind)])
                } else {
                    tr("Reply taken in. Confirm what it says under Replies.")
                },
            );
            return Ok(back);
        }
        Some(Ingested::NotForUs(why)) => why,
    };
    let text = match why {
        Why::Own => {
            "Not taken in: it was sent from the Subject's own address. Only the Organization's replies are kept."
        }
        Why::Duplicate => "Not taken in: this message was taken in before.",
        Why::NoConsent => "Not taken in: the Subject has no active consent. Record it on the Subject's page first.",
        Why::Superseded => "Not taken in: this bounce is about an earlier email. The one sent after it is what counts.",
        Why::Unrelated => "Not taken in: it does not belong to this Case.", // never for an upload to a Case
    };
    ctx.say(Say::Error, tr(text));
    Ok(back)
}

// --- ID and details demands ----------------------------------------------------------------------

/// The Case in the address, or the way back with the reason when `action` is not possible now.
fn possible(ctx: &Ctx, action: Action) -> Result<Result<NamedCase, Response>, Failure> {
    let row = named(ctx)?;
    if cases::available_actions(&ctx.db, &row.case)?.contains(&action) {
        return Ok(Ok(row));
    }
    let refused = transition(&cases::case_state(&ctx.db, &row.case)?, action, Given::default()).err();
    ctx.say(Say::Error, refused.unwrap_or_else(|| tr("Not possible now.")));
    Ok(Err(to_case(row.case.id)))
}

/// Pick exactly which of the Subject's identifying details the reply gives.
fn show_details(ctx: &Ctx, row: &NamedCase, ticked: &[i64]) -> Result<Response, Failure> {
    let (db, data) = (&ctx.db, &ctx.app.data);
    let covers_all_data = cases::demands(&cases::events(db, row.case.id)?).0 == Some(Question::Clarification);
    let lang = cases::details_language(db, data, &row.case)?;
    let details: Vec<Json> = Subject::get(db, row.case.subject_id)?
        .details(db)?
        .iter()
        .map(|detail| {
            let line = cases::detail_line(detail, &lang);
            json!({"id": detail.id, "line": line, "ticked": ticked.contains(&detail.id)})
        })
        .collect();
    let context = context!(
        case => value(row.view()), covers_all_data, details => value(details), number => ctx.form.get("number"),
    );
    page(ctx, "cases/details.html", context)
}

pub fn details(ctx: &mut Ctx) -> Result<Response, Failure> {
    match possible(ctx, Action::SendDetails)? {
        Ok(row) => {
            let suggested = cases::suggested_details(&ctx.db, &ctx.app.data, &row.case)?;
            show_details(ctx, &row, &suggested)
        }
        Err(back) => Ok(back),
    }
}

pub fn send_details(ctx: &mut Ctx) -> Result<Response, Failure> {
    let row = match possible(ctx, Action::SendDetails)? {
        Ok(row) => row,
        Err(back) => return Ok(back),
    };
    let (chosen, data) = (ctx.form.ids("details"), ctx.app.data.clone());
    let number = ctx.form.get("number").to_owned();
    if !number.is_empty() && !ctx.form.has("linked") {
        ctx.say(Say::Error, tr("Tick the box under the number first: it links the name to the number."));
        return show_details(ctx, &row, &chosen);
    }
    let drafted = change(&mut ctx.db, |db| cases::send_details(db, &data, row.case.id, &chosen, &number, today()));
    match said(ctx, drafted)? {
        Some(()) => Ok(to_case(row.case.id)),
        None => show_details(ctx, &row, &chosen),
    }
}

/// The Subject's decision. Without a file: the document never reaches Unlist.
fn id_form() -> Fields {
    let label = "The Subject decided to send a copy of their ID and will attach it from their own device";
    Fields::new(vec![Field::new("decided", Kind::Check, tr(label))])
}

fn show_send_id(ctx: &Ctx, row: &NamedCase, form: &Fields) -> Result<Response, Failure> {
    page(ctx, "cases/send_id.html", context!(case => value(row.view()), form => form.view()))
}

pub fn send_id(ctx: &mut Ctx) -> Result<Response, Failure> {
    match possible(ctx, Action::SendId)? {
        Ok(row) => show_send_id(ctx, &row, &id_form()),
        Err(back) => Ok(back),
    }
}

pub fn draft_id_reply(ctx: &mut Ctx) -> Result<Response, Failure> {
    let row = match possible(ctx, Action::SendId)? {
        Ok(row) => row,
        Err(back) => return Ok(back),
    };
    let mut form = id_form().fill(&ctx.form);
    if !form.is_valid() {
        form.wrong("decided", tr("Tick the box to confirm the Subject's decision."));
        return show_send_id(ctx, &row, &form);
    }
    let data = ctx.app.data.clone();
    let drafted = change(&mut ctx.db, |db| cases::act(db, &data, row.case.id, Action::SendId, today()));
    let Some(()) = said(ctx, drafted)? else { return show_send_id(ctx, &row, &form) };
    ctx.say(Say::Success, tr("Reply drafted. After approval the Subject attaches their ID and sends it."));
    Ok(to_case(row.case.id))
}

pub fn portal(ctx: &mut Ctx) -> Result<Response, Failure> {
    let id = ctx.id(0)?;
    let form = portal_form().fill(&ctx.form);
    if !form.is_valid() {
        ctx.say(Say::Error, tr("Enter the link to the Organization's portal or web form."));
        return Ok(to_case(id));
    }
    let done = change(&mut ctx.db, |db| cases::hand_over_to_portal(db, id, form.get("url"), today()));
    say_done(ctx, said(ctx, done)?, "Handed over to the Subject: they use the Organization's portal.");
    Ok(to_case(id))
}

fn authority_form() -> Fields {
    let help = tr("The person the letter authorises (you).");
    Fields::new(vec![Field::new("operator_name", Kind::Text, tr("Operator's name")).max(200).help(help)])
}

fn show_authority(ctx: &Ctx, form: &Fields) -> Result<Response, Failure> {
    let row = named(ctx)?;
    let is_child = Subject::get(&ctx.db, row.case.subject_id)?.is_child();
    let context = context!(case => value(row.view()), is_child, form => form.view());
    page(ctx, "cases/authority_letter_form.html", context)
}

pub fn authority(ctx: &mut Ctx) -> Result<Response, Failure> {
    let name: Option<String> = ctx.db.query_row("SELECT username FROM operator", [], |row| row.get(0)).optional()?;
    let mut form = authority_form();
    form.fields[0].value = name.unwrap_or_default(); // the app's window has no account
    show_authority(ctx, &form)
}

/// Write a fresh, dated letter of authority for this Case's Organization.
pub fn write_authority(ctx: &mut Ctx) -> Result<Response, Failure> {
    let id = ctx.id(0)?;
    let form = authority_form().fill(&ctx.form);
    if !form.is_valid() {
        return show_authority(ctx, &form);
    }
    let data = ctx.app.data.clone();
    let name = form.get("operator_name");
    let written = change(&mut ctx.db, |db| cases::authority_letter(db, &data, id, name, today()));
    match said(ctx, written)? {
        Some(event) => Ok(redirect(&format!("/cases/authority-letters/{event}/"))),
        None => show_authority(ctx, &form),
    }
}

pub fn authority_letter(ctx: &mut Ctx) -> Result<Response, Failure> {
    let event = Event::first(&ctx.db, "WHERE id = ?1 AND kind = 'authority_letter'", [ctx.id(0)?])?;
    let event = event.ok_or(Failure::NotFound)?;
    let row = household::cases(&ctx.db, "WHERE c.id = ?1", [event.case_id])?.pop().ok_or(Failure::NotFound)?;
    page(ctx, "cases/authority_letter.html", context!(case => value(row.view()), event => value(event)))
}

// --- What others build ---------------------------------------------------------------------------

/// Take in an email for a Case. The language model is asked before anything is written, if it is on.
fn take_in(db: &mut Connection, data: &Path, case: &Case, raw: &[u8]) -> Result<Ingested, CaseError> {
    let (settings, subject) = (llm::settings(db)?, Subject::get(db, case.subject_id)?);
    let redactor = Redactor::for_subject(db, &subject, &[], "")?;
    let matcher = Matcher::new(db, subject.id)?;
    let suggest = |_: &str, body: &str, _: bool| llm::suggest(&settings, &redactor, body);
    replies::ingest(db, data, &matcher, &Message::read(raw), raw, Source::Upload { case: case.id }, &suggest)
}

/// The language that the language model could put a draft into, because there is no template for it.
/// None while the model is off.
fn adapt_to(db: &Connection, draft: &Draft) -> Result<Option<String>, Failure> {
    if draft.status != DraftStatus::AwaitingApproval || !llm::usable(db)? {
        return Ok(None);
    }
    let case = Case::get(db, draft.case_id)?;
    let (organization, subject) = (Organization::get(db, case.organization_id)?, Subject::get(db, case.subject_id)?);
    Ok(llm::jobs::adapt_target(draft, &organization, &subject).map(|code| tr(&llm::jobs::language_name(&code))))
}
