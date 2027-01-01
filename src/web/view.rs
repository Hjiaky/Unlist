// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Turning templates into pages. Every value a template shows is escaped.

use std::{fmt::Write, sync::LazyLock};

use axum::{
    body::Body,
    http::{HeaderValue, header},
    response::Response,
};
use jiff::{Timestamp, civil::Date};
use minijinja::{Environment, Error, ErrorKind, UndefinedBehavior, Value, value::Kwargs};

use super::{Ctx, Failure};
use crate::{
    VERSION,
    i18n::{self, Style},
};

static TEMPLATES: LazyLock<Environment<'static>> = LazyLock::new(|| {
    let mut env = Environment::new();
    minijinja_embed::load_templates!(&mut env);
    env.set_undefined_behavior(UndefinedBehavior::SemiStrict); // a misspelt name is an error, not a gap
    env.add_global("version", VERSION);
    env.add_function("t", |text: &str, values: Kwargs| sentence(&i18n::tr(text), &values));
    env.add_function("tc", |context: &str, text: &str, values: Kwargs| sentence(&i18n::trc(context, text), &values));
    env.add_function("tn", |one: &str, many: &str, n: i64, values: Kwargs| {
        let text = i18n::trn(one, many, n).replace("%(n)s", &n.to_string());
        sentence(&text, &values)
    });
    env.add_function("lang", || i18n::lang().code());
    for (name, style) in [
        ("day", Style::Day),
        ("short", Style::Short),
        ("weekday", Style::Weekday),
        ("day_month", Style::DayMonth),
        ("month", Style::Month),
    ] {
        env.add_filter(name, move |value: Value| date(&value).map(|day| i18n::show(day, style)).unwrap_or_default());
    }
    env.add_filter("time", |value: Value| moment(&value, Style::Day));
    env.add_filter("short_time", |value: Value| moment(&value, Style::Short));
    env.add_filter("lines", |text: &str| Value::from_safe_string(escape(text).replace('\n', "<br>")));
    env
});

pub fn escape(text: &str) -> String {
    text.chars().fold(String::with_capacity(text.len()), |mut out, char| {
        match char {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(char),
        }
        out
    })
}

/// A sentence of ours, which may hold tags, with values from anywhere, which are escaped.
fn sentence(text: &str, values: &Kwargs) -> Result<Value, Error> {
    let mut shown = Vec::new();
    for name in values.args() {
        let value: Value = values.get(name)?;
        shown.push((name, if value.is_safe() { value.to_string() } else { escape(&value.to_string()) }));
    }
    values.assert_all_used()?;
    let pairs: Vec<(&str, &dyn std::fmt::Display)> = shown.iter().map(|(name, value)| (*name, value as _)).collect();
    Ok(Value::from_safe_string(i18n::fill(text, &pairs)))
}

fn timestamp(value: &Value) -> Option<Timestamp> {
    value.as_str()?.parse().ok()
}

fn date(value: &Value) -> Option<Date> {
    let moment = timestamp(value).map(|at| at.to_zoned_datetime(jiff::tz::TimeZone::system()).date());
    moment.or_else(|| value.as_str()?.parse().ok())
}

fn moment(value: &Value, style: Style) -> String {
    timestamp(value).map(|at| i18n::show_time(at, style)).unwrap_or_default()
}

pub fn html(text: String) -> Response {
    let mut response = Response::new(Body::from(text));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    response
}

fn fill(template: &str, context: Value) -> Result<String, Failure> {
    TEMPLATES.get_template(template)?.render(context).map_err(|error| {
        // The chain says where: the template's name and line.
        let mut text = error.to_string();
        let mut cause = std::error::Error::source(&error);
        while let Some(next) = cause {
            let _ = write!(text, "; {next}");
            cause = next.source();
        }
        Error::new(ErrorKind::BadInclude, text).into()
    })
}

/// A page for somebody who is logged in, with the messages that wait for them.
pub fn page(ctx: &Ctx, template: &str, context: Value) -> Result<Response, Failure> {
    let said = ctx.session.as_ref().map(|key| ctx.app.sessions.take_said(key)).unwrap_or_default();
    let said: Vec<_> = said.iter().map(|(kind, text)| minijinja::context!(class => kind.class(), text)).collect();
    let common = minijinja::context!(said, path => ctx.path.clone(), logged_in => ctx.session.is_some());
    Ok(html(fill(template, minijinja::context!(..context, ..common))?))
}

pub fn error_page(text: &str) -> Result<Response, Failure> {
    Ok(html(fill("error.html", minijinja::context!(text))?))
}
