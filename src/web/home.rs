// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! "Needs you": what waits for the Operator across the household, as a table or a board, and
//! approving or marking several drafts at once.

use axum::{
    http::{HeaderValue, header},
    response::Response,
};
use minijinja::context;
use rusqlite::OptionalExtension;
use serde_json::{Value as Json, json};

use super::{
    Ctx, Failure,
    cases::sentence,
    redirect,
    session::{self, Say},
    view::{page, value},
};
use crate::{
    cases::{CaseError, change, sending},
    household::{self, NamedCase, NamedDraft},
    i18n::{fill, today, tr, tr_fmt, trn},
    mail_out,
    model::{DraftStatus, Record, Subject},
};

const VIEW_COOKIE: &str = "unlist_view";

fn known_view(name: &str) -> Option<&'static str> {
    ["table", "board"].into_iter().find(|known| *known == name)
}

/// "table" or "board": what the address asks for, else this browser's last choice.
pub(super) fn chosen_view(ctx: &Ctx) -> &'static str {
    let remembered = || known_view(&session::named_cookie(&ctx.cookies, VIEW_COOKIE)?);
    known_view(ctx.query.get("view")).or_else(remembered).unwrap_or("table")
}

/// Remember the choice in this browser for a year, if the address made one. Not a setting: nothing is
/// stored by Unlist.
pub(super) fn remember_view(ctx: &Ctx, mut response: Response) -> Response {
    if let Some(view) = known_view(ctx.query.get("view")) {
        let cookie = match view {
            "board" => "unlist_view=board; Path=/; Max-Age=31536000; HttpOnly; SameSite=Lax",
            _ => "unlist_view=table; Path=/; Max-Age=31536000; HttpOnly; SameSite=Lax",
        };
        response.headers_mut().append(header::SET_COOKIE, HeaderValue::from_static(cookie));
    }
    response
}

pub fn home(ctx: &mut Ctx) -> Result<Response, Failure> {
    let db = &ctx.db;
    let view = chosen_view(ctx);
    let drafts = household::drafts_awaiting(db, None)?;
    let first_run = value(household::first_run(db)?);
    let common = context!(view, first_run, toggle_query => "", drafts => drafts.len());
    let context = if view == "board" {
        let cases = household::cases(db, "ORDER BY s.name, o.name, c.id", [])?;
        let found = household::new_discoveries(db, None)?;
        let lines = household::lines(db, &cases, &drafts)?;
        context!(columns => value(household::board(&lines, &found, "", "/cases/")), ..common)
    } else {
        let (to_confirm, unmatched): (Vec<_>, Vec<_>) =
            household::replies_to_confirm(db)?.into_iter().partition(|(_, case, _)| case.is_some());
        let replies: Vec<Json> = to_confirm.iter().chain(&unmatched).map(reply_row).collect();
        let to_send = household::to_send(db, ctx.on_windows())?;
        let attention: Vec<Json> = household::attention(db)?.iter().map(NamedCase::view).collect();
        let decisions: Vec<Json> = household::decisions(db)?.iter().map(NamedCase::view).collect();
        let (contact_changes, finds) = (household::contact_changes(db)?, household::finds(db)?);
        let empty = drafts.is_empty()
            && [&replies, &to_send, &attention, &decisions, &contact_changes, &finds]
                .iter()
                .all(|rows| rows.is_empty());
        context!(
            empty, draft_groups => value(household::by_subject(&drafts)), replies => value(replies),
            to_send => value(to_send), attention => value(attention), decisions => value(decisions),
            contact_changes => value(contact_changes), finds => value(finds), ..common
        )
    };
    Ok(remember_view(ctx, page(ctx, "unlist/home.html", context)?))
}

fn reply_row((reply, case, subject): &(crate::model::Reply, Option<NamedCase>, String)) -> Json {
    let mut view = household::reply_view(reply);
    view["case"] = json!(case.as_ref().map(NamedCase::view));
    view["subject"] = json!({"name": subject});
    view
}

// --- Several drafts at once -----------------------------------------------------------------------

fn ticked(ctx: &Ctx) -> Result<Vec<NamedDraft>, Failure> {
    let ids = json!(ctx.form.ids("draft"));
    let which = "WHERE d.id IN (SELECT value FROM json_each(?1)) ORDER BY s.name, o.name, d.id";
    Ok(household::drafts(&ctx.db, which, [ids])?)
}

/// The ticked drafts, or all of one Subject's that wait for approval ("Review all").
fn selected(ctx: &Ctx) -> Result<Vec<NamedDraft>, Failure> {
    let asked = ctx.form.get("subject");
    if asked.is_empty() {
        return ticked(ctx);
    }
    let id = asked.parse().map_err(|_| Failure::NotFound)?;
    let subject = Subject::get(&ctx.db, id).optional()?.ok_or(Failure::NotFound)?;
    Ok(household::drafts_awaiting(&ctx.db, Some(subject.id))?)
}

/// Why one of several was left out. An error is logged, and does not stop the others.
fn why(error: CaseError) -> String {
    sentence(error).unwrap_or_else(|failure| {
        crate::log!("one of several drafts failed: {failure:?}");
        tr("Something went wrong. Nothing was sent.")
    })
}

/// Approve several drafts: first a page with every recipient, then, from there, each for itself.
pub fn approve(ctx: &mut Ctx) -> Result<Response, Failure> {
    let drafts = selected(ctx)?;
    if drafts.is_empty() {
        ctx.say(Say::Error, tr("Tick the drafts to approve first."));
        return Ok(redirect("/"));
    }
    if ctx.form.get("confirm") != "yes" {
        let item = |item: &NamedDraft| {
            let mut view = item.view();
            view["seen"] = json!(sending::digest(&item.draft, item.sends));
            view
        };
        let items: Vec<Json> = drafts.iter().map(item).collect();
        return page(ctx, "unlist/approve_summary.html", context!(items => value(items)));
    }
    let (mut sent, mut by_hand) = (0, 0);
    let mut unreachable: Vec<(String, i64)> = Vec::new(); // the address, and its emails not tried
    for NamedDraft { draft, reference, names, sends, .. } in drafts {
        if let Some((_, left)) = unreachable.iter_mut().find(|(sender, _)| sends && *sender == draft.sender) {
            *left += 1; // each would wait for the same server
            continue;
        }
        let organization: &dyn std::fmt::Display = &names.organization;
        let seen = ctx.form.get(&format!("seen-{}", draft.id)).to_owned();
        match sending::approve(&mut ctx.db, draft.id, &seen, today(), mail_out::send) {
            Ok(draft) => match draft.status {
                DraftStatus::Sent => sent += 1,
                DraftStatus::HandedOver => {
                    by_hand += 1;
                    if sends {
                        let problem = mail_out::last_problem(&ctx.db, &draft)?;
                        let values = [("organization", organization), ("reference", &reference), ("error", &problem)];
                        ctx.say(Say::Error, tr_fmt("{organization} ({reference}): not sent. {error}", &values));
                    }
                }
                _ => {
                    let text = "{organization}: sending was interrupted. See “still to send”.";
                    ctx.say(Say::Error, tr_fmt(text, &[("organization", organization)]));
                }
            },
            Err(error) => {
                if matches!(error, CaseError::Unreachable(_)) {
                    unreachable.push((draft.sender.clone(), 0));
                }
                let text = "{organization} ({reference}): not approved. {error}";
                let values = [("organization", organization), ("reference", &reference), ("error", &why(error))];
                ctx.say(Say::Error, tr_fmt(text, &values));
            }
        }
    }
    for (sender, left) in unreachable.into_iter().filter(|(_, left)| *left > 0) {
        let text = trn(
            "{n} more email from {sender} was not tried. It still waits for your approval.",
            "{n} more emails from {sender} were not tried. They still wait for your approval.",
            left,
        );
        ctx.say(Say::Warning, fill(&text, &[("n", &left), ("sender", &sender)]));
    }
    if sent > 0 {
        ctx.say(Say::Success, trn("{n} email sent.", "{n} emails sent.", sent).replace("{n}", &sent.to_string()));
    }
    if by_hand > 0 {
        let text = trn(
            "{n} letter is approved, but not sent yet. Send from the Subject's own mail app, as listed below.",
            "{n} letters are approved, but not sent yet. Send from the Subject's own mail app, as listed below.",
            by_hand,
        );
        ctx.say(Say::Success, text.replace("{n}", &by_hand.to_string()));
        return Ok(redirect("/#h-send"));
    }
    Ok(redirect("/"))
}

/// The ticked letters were sent by hand today. Another day is entered on the Case's page.
pub fn mark_sent(ctx: &mut Ctx) -> Result<Response, Failure> {
    let drafts = ticked(ctx)?;
    if drafts.is_empty() {
        ctx.say(Say::Error, tr("Tick the letters you sent first."));
    }
    for NamedDraft { draft, reference, names, .. } in drafts {
        let organization = ("organization", &names.organization as &dyn std::fmt::Display);
        match change(&mut ctx.db, |db| sending::mark_sent(db, draft.id, today())) {
            Ok(()) => {
                let text = "{organization}: marked as sent today. The deadline runs now.";
                ctx.say(Say::Success, tr_fmt(text, &[organization]));
            }
            Err(error) => {
                let text = "{reference} ({organization}): not marked. {error}";
                ctx.say(Say::Error, tr_fmt(text, &[organization, ("reference", &reference), ("error", &why(error))]));
            }
        }
    }
    Ok(redirect("/"))
}
