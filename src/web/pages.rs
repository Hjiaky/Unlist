// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The first pages: opening the window, logging in to a server, and its first setup.

use std::sync::{Mutex, PoisonError};

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::{
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::Response,
};
use minijinja::context;
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;

use super::{
    Ctx, Failure, Mode,
    fields::{Field, Fields, Kind, with},
    redirect,
    session::{self, Say},
    view,
};
use crate::{
    i18n::{tr, tr_fmt},
    subjects, updates,
};

const PASSWORD_MIN: usize = 12;

/// The few files a page loads. All come from inside the program.
pub fn asset(path: &str) -> Option<Response> {
    let (kind, content) = match path {
        "/static/unlist.css" => ("text/css; charset=utf-8", include_str!("../../static/unlist.css")),
        "/static/complaints.css" => ("text/css; charset=utf-8", include_str!("../../static/complaints.css")),
        "/static/stats.css" => ("text/css; charset=utf-8", include_str!("../../static/stats.css")),
        "/static/copy.js" => ("text/javascript; charset=utf-8", include_str!("../../static/copy.js")),
        _ => return None,
    };
    let mut response = Response::new(Body::from(content));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    Some(response)
}

fn logged_in(ctx: &Ctx, to: &str) -> Response {
    let secure = matches!(ctx.app.mode, Mode::Server { origin: Some(_) });
    let mut response = redirect(to);
    response.headers_mut().insert(header::SET_COOKIE, session::set_cookie(&ctx.app.sessions.start(), secure));
    response
}

/// The window's first address. It works once, so a copy of it opens nothing.
pub fn open(ctx: &mut Ctx) -> Result<Response, Failure> {
    if matches!(ctx.app.mode, Mode::App { .. }) && ctx.app.sessions.use_once(&ctx.params[0]) {
        return Ok(logged_in(ctx, "/"));
    }
    Err(Failure::Refused(StatusCode::FORBIDDEN, "Open Unlist from its own window."))
}

fn hash(password: &str) -> Result<String, Failure> {
    Ok(Argon2::default().hash_password(password.as_bytes())?.to_string())
}

/// Create the Operator, or change their password.
pub fn set_operator(db: &Connection, username: &str, password: &str) -> Result<(), Failure> {
    db.execute(
        "INSERT INTO operator VALUES (1, ?1, ?2) ON CONFLICT (id) DO UPDATE SET username = ?1, password_hash = ?2",
        (username, hash(password)?),
    )?;
    Ok(())
}

pub fn has_operator(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row("SELECT EXISTS (SELECT 1 FROM operator)", [], |row| row.get(0))
}

/// Why this password cannot be used; None if it can.
pub fn password_problem(username: &str, password: &str) -> Option<String> {
    let simple = password.to_lowercase();
    let few = password.chars().collect::<std::collections::HashSet<_>>().len() < 5;
    if password.chars().count() < PASSWORD_MIN {
        Some(tr("Use at least 12 characters."))
    } else if few || (username.len() > 2 && simple.contains(&username.to_lowercase())) {
        Some(tr("This password is too easy to guess."))
    } else {
        None
    }
}

fn login_form() -> Fields {
    Fields::new(vec![
        Field::new("username", Kind::Text, tr("Username")),
        Field::new("password", Kind::Password { new: false }, tr("Password")),
    ])
}

fn setup_form() -> Fields {
    let help = tr("Use at least 12 characters.");
    Fields::new(vec![
        Field::new("username", Kind::Text, tr("Username")).max(150),
        Field::new("password", Kind::Password { new: true }, tr("Password")).help(help),
        Field::new("again", Kind::Password { new: true }, tr("Password again")),
    ])
}

pub fn login(ctx: &mut Ctx) -> Result<Response, Failure> {
    server_only(ctx)?;
    if ctx.session.is_some() {
        return Ok(redirect("/"));
    }
    if !has_operator(&ctx.db)? {
        return view::page(ctx, "unlist/setup_first.html", context!());
    }
    view::page(ctx, "unlist/login.html", context!(form => login_form().view()))
}

fn server_only(ctx: &Ctx) -> Result<(), Failure> {
    if matches!(ctx.app.mode, Mode::App { .. }) { Err(Failure::NotFound) } else { Ok(()) }
}

pub fn log_in(ctx: &mut Ctx) -> Result<Response, Failure> {
    server_only(ctx)?;
    if !ctx.app.sessions.may_try(&ctx.address) {
        let text = "Too many failed logins. Wait 15 minutes, then try again.";
        return Err(Failure::Refused(StatusCode::TOO_MANY_REQUESTS, text));
    }
    let username = ctx.form.get("username").to_owned();
    let known: Option<(String, String)> = ctx
        .db
        .query_row("SELECT username, password_hash FROM operator", [], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    // One at a time: each check takes 19 MB of memory, and anybody may ask for one.
    static ONE: Mutex<()> = Mutex::new(());
    let alone = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let right = known.is_some_and(|(name, stored)| {
        // The password is always checked, so the answer takes as long for an unknown name.
        let password = ctx.form.raw("password").as_bytes();
        let same =
            PasswordHash::new(&stored).is_ok_and(|stored| Argon2::default().verify_password(password, &stored).is_ok());
        same & (name == username)
    });
    drop(alone);
    if right {
        ctx.app.sessions.forget_tries(&ctx.address);
        return Ok(logged_in(ctx, "/"));
    }
    let mut form = login_form().fill(&ctx.form);
    form.error = tr("The user name or the password is wrong.");
    view::page(ctx, "unlist/login.html", context!(form => form.view()))
}

/// A server's first page. Its address holds a key from the server's log, so nobody else in the
/// network can take the instance first.
pub fn setup(ctx: &mut Ctx) -> Result<Response, Failure> {
    setup_allowed(ctx)?;
    view::page(ctx, "unlist/setup.html", context!(form => setup_form().view()))
}

fn setup_allowed(ctx: &Ctx) -> Result<(), Failure> {
    server_only(ctx)?;
    if has_operator(&ctx.db)? || !ctx.app.sessions.is_once(&ctx.params[0]) {
        return Err(Failure::NotFound);
    }
    Ok(())
}

pub fn set_up(ctx: &mut Ctx) -> Result<Response, Failure> {
    setup_allowed(ctx)?;
    let username = ctx.form.get("username").to_owned();
    let password = ctx.form.raw("password").to_owned();
    let mut form = setup_form().fill(&ctx.form);
    if password != ctx.form.raw("again") {
        form.wrong("again", tr("The two passwords are not the same."));
    } else if let Some(problem) = password_problem(&username, &password) {
        form.wrong("password", problem);
    }
    if !form.is_valid() {
        return view::page(ctx, "unlist/setup.html", context!(form => form.view()));
    }
    if !ctx.app.sessions.use_once(&ctx.params[0]) {
        return Err(Failure::NotFound); // somebody used it meanwhile
    }
    set_operator(&ctx.db, &username, &password)?;
    Ok(logged_in(ctx, "/"))
}

pub fn log_out(ctx: &mut Ctx) -> Result<Response, Failure> {
    server_only(ctx)?;
    if let Some(key) = &ctx.session {
        ctx.app.sessions.end(key);
    }
    let mut response = redirect("/login/");
    response.headers_mut().insert(header::SET_COOKIE, session::set_cookie("", false));
    Ok(response)
}

pub fn settings(ctx: &mut Ctx) -> Result<Response, Failure> {
    show_settings(ctx, None)
}

pub fn look_for_updates(ctx: &mut Ctx) -> Result<Response, Failure> {
    let newer = match updates::look() {
        Ok(Some(version)) => Some(version),
        Ok(None) => {
            ctx.say(Say::Success, tr("No newer version is out."));
            None
        }
        Err(why) => {
            ctx.say(Say::Error, tr_fmt("Could not look for updates: {why}", &[("why", &why)]));
            None
        }
    };
    show_settings(ctx, newer)
}

fn show_settings(ctx: &mut Ctx, newer: Option<String>) -> Result<Response, Failure> {
    let subjects = subjects::all(&ctx.db)?
        .iter()
        .map(|subject| Ok(with(subject, json!({"mailboxes": subject.mailboxes(&ctx.db)?}))))
        .collect::<Result<Vec<_>, Failure>>()?;
    view::page(
        ctx,
        "unlist/settings.html",
        context!(
            subjects => view::value(subjects), newer_url => newer.as_deref().map(updates::page_of), newer,
        ),
    )
}
