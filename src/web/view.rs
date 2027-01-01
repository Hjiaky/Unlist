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
use minijinja::{
    AutoEscape, Environment, Error, ErrorKind, UndefinedBehavior, Value,
    value::{Kwargs, Serde},
};

use super::{Ctx, Failure, about, forms};
use crate::{
    VERSION, household,
    i18n::{self, Style},
};

static TEMPLATES: LazyLock<Environment<'static>> = LazyLock::new(|| {
    let mut env = Environment::new();
    minijinja_embed::load_templates!(&mut env);
    env.set_auto_escape_callback(|_| AutoEscape::Html); // always, whatever a template is called
    // A misspelt name is an error while Unlist is built and tested, and a gap for the people who use it.
    env.set_undefined_behavior(if cfg!(debug_assertions) {
        UndefinedBehavior::SemiStrict
    } else {
        UndefinedBehavior::Lenient
    });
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
    env.add_filter("iso", |value: Value| date(&value).map(|day| day.to_string()).unwrap_or_default());
    env.add_filter("iso_time", |value: Value| timestamp(&value).map(|at| at.to_string()).unwrap_or_default());
    env.add_filter("iso_minute", |value: Value| local(&value, "%Y-%m-%d %H:%M"));
    env.add_filter("clock", |value: Value| local(&value, "%H:%M"));
    env.add_filter("filesize", |size: u64| filesize(size));
    env.add_function("copy_button", |id: &str, label: &str| {
        let (done, select) = (i18n::tr("Copied"), i18n::tr("Selected: press Ctrl+C"));
        let [id, label, done, select] = [id, label, &done, &select].map(escape);
        Value::from_safe_string(format!(
            r#"<button type="button" class="small copy" data-copy="{id}" data-done="{done}" data-select="{select}">{label}</button>"#
        ))
    });
    env.add_global("source_url", about::source_url());
    env.add_filter("urlencode", |text: &str| forms::encode(text));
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
    let moment = timestamp(value).map(|at| at.to_zoned_datetime(i18n::zone()).date());
    moment.or_else(|| value.as_str()?.parse().ok())
}

fn local(value: &Value, format: &str) -> String {
    let at = timestamp(value).map(|at| at.to_zoned_datetime(i18n::zone()));
    at.map(|at| at.strftime(format).to_string()).unwrap_or_default()
}

fn filesize(size: u64) -> String {
    let point = if i18n::lang() == i18n::Lang::De { "," } else { "." };
    let (divisor, unit) = match size {
        0..1024 => {
            return i18n::trn("%(size)d byte", "%(size)d bytes", size as i64).replace("%(size)d", &size.to_string());
        }
        1024..1_048_576 => (1024.0, "KB"),
        _ => (1_048_576.0, "MB"),
    };
    format!("{:.1} {unit}", size as f64 / divisor).replace('.', point)
}

fn moment(value: &Value, style: Style) -> String {
    timestamp(value).map(|at| i18n::show_time(at, style)).unwrap_or_default()
}

/// One page of a long list, as Django numbers them: what is not a number is the first page, and a
/// number out of range the last. `find` takes limit and offset and gives the rows and their number.
pub fn paged<T: serde::Serialize>(
    asked: &str,
    size: i64,
    find: impl Fn(i64, i64) -> rusqlite::Result<(Vec<T>, i64)>,
) -> rusqlite::Result<Value> {
    let asked: i64 = asked.parse().unwrap_or(1);
    let (mut items, count) = find(size, asked.saturating_sub(1).max(0).saturating_mul(size))?;
    let pages = (count.saturating_add(size - 1) / size).max(1);
    let number = if (1..=pages).contains(&asked) { asked } else { pages };
    if number != asked {
        items = find(size, (number - 1) * size)?.0;
    }
    Ok(minijinja::context!(
        items => value(items), number, paginator => minijinja::context!(count, num_pages => pages),
        has_previous => number > 1, previous_page_number => number - 1,
        has_next => number < pages, next_page_number => number + 1, has_other_pages => pages > 1,
    ))
}

/// A row, or anything else that can be serialized, for a template.
pub fn value(data: impl serde::Serialize) -> Value {
    Value::from(Serde(data))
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

/// The sidebar's entry a page belongs to, and the Subject it is about, by its address.
fn place(path: &str) -> (&'static str, Option<i64>) {
    let parts: Vec<&str> = path.split('/').skip(1).collect();
    let id = |at: usize| parts.get(at).and_then(|part| part.parse().ok());
    match parts[..] {
        ["subjects", _, ..] if id(1).is_some() => ("", id(1)),
        ["mail" | "breaches", "subjects", _, ..] if id(2).is_some() => ("", id(2)),
        ["" | "approve", ..] | ["cases", "replies", ..] => ("needs", None),
        ["statistics", ..] => ("stats", None),
        ["cases", ..] => ("cases", None),
        ["organizations", "lists", ..] => ("lists", None),
        ["organizations", ..] => ("organizations", None),
        ["breaches", ..] => ("breaches", None),
        ["settings" | "llm" | "backup", ..] => ("settings", None),
        _ => ("", None),
    }
}

/// A page, with the sidebar and the messages that wait, if somebody is logged in.
pub fn page(ctx: &Ctx, template: &str, context: Value) -> Result<Response, Failure> {
    let mut common = minijinja::context!(logged_in => ctx.session.is_some(), window => ctx.app.is_window());
    if let Some(key) = &ctx.session {
        let said = ctx.app.sessions.take_said(key);
        let messages: Vec<_> =
            said.iter().map(|(kind, text)| minijinja::context!(class => kind.class(), text => text)).collect();
        let (nav_section, current_subject_id) = place(&ctx.path);
        let sidebar = value(household::sidebar(&ctx.db)?);
        common = minijinja::context!(messages, nav_section, current_subject_id, sidebar, ..common);
    }
    Ok(html(fill(template, minijinja::context!(..context, ..common))?))
}

pub fn error_page(text: &str) -> Result<Response, Failure> {
    Ok(html(fill("unlist/error.html", minijinja::context!(text))?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_can_be_read() {
        let names: Vec<String> = TEMPLATES.templates().map(|(name, _)| name.to_owned()).collect();
        assert!(names.len() > 60, "{}", names.len());
    }

    #[test]
    fn values_in_a_sentence_are_escaped_and_its_own_tags_are_not() {
        let page = TEMPLATES
            .render_str(
                r#"{{ t("<b>%(n)s</b> to approve", n=name) }}|{{ tn("%(n)s email", "%(n)s emails", 3) }}|{{ name }}"#,
                minijinja::context!(name => "<script>"),
            )
            .unwrap();
        assert!(page.starts_with("<b>&lt;script&gt;</b> to approve|3 emails|"), "{page}");
        assert!(!page.contains("<script>"));
    }
}
