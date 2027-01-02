// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Form fields as HTML: a label, the input, its help, and what is wrong with it.

use std::fmt::Write;

use minijinja::Value;
use serde_json::{Map, Value as Json, json};

use super::{forms::Form, view::escape};
use crate::{files, i18n::tr};

pub enum Kind {
    Text,
    Email,
    Url,
    Number,
    Password {
        new: bool,
    },
    Date,
    Area {
        rows: u32,
    },
    Check,
    File {
        accept: &'static str,
    },
    /// (value, label), in order.
    Select(Vec<(String, String)>),
}

pub struct Field {
    pub name: &'static str,
    /// Put before the name, for a page with the same form more than once.
    prefix: String,
    pub label: String,
    pub help: String,
    pub kind: Kind,
    pub value: String,
    pub required: bool,
    pub error: String,
    pub max: u32,
}

impl Field {
    pub fn new(name: &'static str, kind: Kind, label: impl Into<String>) -> Self {
        let (label, help, value, error) = (label.into(), String::new(), String::new(), String::new());
        Self { name, prefix: String::new(), label, help, kind, value, required: true, error, max: 0 }
    }

    pub fn optional(mut self) -> Self {
        self.required = false;
        self
    }

    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    pub fn max(mut self, max: u32) -> Self {
        self.max = max;
        self
    }

    pub fn value(mut self, value: impl ToString) -> Self {
        self.value = value.to_string();
        self
    }

    /// The name in the page and in what the browser sends.
    fn key(&self) -> String {
        format!("{}{}", self.prefix, self.name)
    }

    fn input(&self) -> String {
        let (name, value) = (self.key(), escape(&self.value));
        let mut more = format!(r#" name="{name}" id="id_{name}""#);
        if self.required && !matches!(self.kind, Kind::Password { new: false }) {
            more.push_str(" required");
        }
        if self.max > 0 {
            let _ = write!(more, r#" maxlength="{}""#, self.max);
        }
        if !self.help.is_empty() {
            let _ = write!(more, r#" aria-describedby="id_{name}_helptext""#);
        }
        if !self.error.is_empty() {
            let _ = write!(more, r#" aria-invalid="true" aria-errormessage="id_{name}_error""#);
        }
        let plain = |kind: &str| format!(r#"<input type="{kind}" value="{value}"{more}>"#);
        match &self.kind {
            Kind::Text => plain("text"),
            Kind::Email => plain("email"),
            Kind::Url => plain("url"),
            Kind::Number => plain("number"),
            Kind::Date => plain("date"),
            Kind::Password { new } => {
                let fill = if *new { "new-password" } else { "current-password" };
                format!(r#"<input type="password" autocomplete="{fill}"{more}>"#)
            }
            Kind::Area { rows } => format!("<textarea rows=\"{rows}\" cols=\"40\"{more}>\n{value}</textarea>"),
            Kind::Check => {
                let checked = if self.value.is_empty() { "" } else { " checked" };
                format!(r#"<input type="checkbox"{more}{checked}>"#)
            }
            Kind::File { accept } => format!(r#"<input type="file" accept="{accept}"{more}>"#),
            Kind::Select(options) => {
                let options = options.iter().fold(String::new(), |mut html, (key, label)| {
                    let selected = if *key == self.value { " selected" } else { "" };
                    let _ = write!(html, r#"<option value="{}"{selected}>{}</option>"#, escape(key), escape(label));
                    html
                });
                format!("<select{more}>{options}</select>")
            }
        }
    }

    fn label_tag(&self) -> String {
        format!(r#"<label for="id_{}">{}:</label>"#, self.key(), escape(self.label.trim_end_matches(':')))
    }

    fn errors(&self) -> String {
        if self.error.is_empty() {
            return String::new();
        }
        format!(r#"<ul class="errorlist" id="id_{}_error"><li>{}</li></ul>"#, self.key(), escape(&self.error))
    }

    fn paragraph(&self) -> String {
        let help = match self.help.as_str() {
            "" => String::new(),
            help => format!(r#" <span class="helptext" id="id_{}_helptext">{}</span>"#, self.key(), escape(help)),
        };
        format!("{}<p>{} {}{help}</p>\n", self.errors(), self.label_tag(), self.input())
    }
}

/// A form with what was typed into it, and what is wrong with it.
#[derive(Default)]
pub struct Fields {
    pub fields: Vec<Field>,
    pub error: String,
}

impl Fields {
    pub fn new(fields: Vec<Field>) -> Self {
        Self { fields, error: String::new() }
    }

    pub fn prefix(mut self, prefix: &str) -> Self {
        self.fields.iter_mut().for_each(|field| field.prefix = prefix.to_owned());
        self
    }

    /// Put in what was sent, and say what is missing or not one of the choices.
    pub fn fill(mut self, form: &Form) -> Self {
        for field in &mut self.fields {
            let key = field.key();
            field.value = match field.kind {
                Kind::Area { .. } => form.raw(&key).replace("\r\n", "\n"),
                Kind::Password { .. } => form.raw(&key).to_owned(),
                Kind::File { .. } => {
                    let given = form.files.iter().any(|(name, _)| *name == key);
                    String::from(if given { "given" } else { "" })
                }
                _ => form.get(&key).to_owned(),
            };
            field.error = if field.value.trim().is_empty() {
                if field.required { tr("This field is required.") } else { String::new() }
            } else if field.max > 0 && field.value.chars().count() > field.max as usize {
                tr("This is too long.")
            } else {
                match &field.kind {
                    Kind::Select(options) if !options.iter().any(|(key, _)| *key == field.value) => {
                        tr("Choose one of the options.")
                    }
                    Kind::Date if field.value.parse::<jiff::civil::Date>().is_err() => tr("Enter a date."),
                    Kind::Number if field.value.parse::<i64>().is_err() => tr("Enter a whole number."),
                    Kind::Email if !is_address(&field.value) => tr("Enter an email address."),
                    _ => String::new(),
                }
            };
        }
        self
    }

    pub fn is_valid(&self) -> bool {
        self.error.is_empty() && self.fields.iter().all(|field| field.error.is_empty())
    }

    pub fn get(&self, name: &str) -> &str {
        self.fields.iter().find(|field| field.name == name).map_or("", |field| field.value.trim())
    }

    pub fn day(&self, name: &str) -> Option<jiff::civil::Date> {
        self.get(name).parse().ok()
    }

    pub fn wrong(&mut self, name: &str, error: String) {
        match self.fields.iter_mut().find(|field| field.name == name) {
            Some(field) => field.error = error,
            None => self.error = error,
        }
    }

    /// For the templates: each field by its name, `fields` in order, and `as_p` with all of them.
    pub fn view(&self) -> Value {
        let safe = |html: String| Value::from_safe_string(html);
        let one = |field: &Field| {
            minijinja::context! {
                name => field.name, label => &field.label, help_text => &field.help,
                value => &field.value,
                input => safe(field.input()), label_tag => safe(field.label_tag()), errors => safe(field.errors()),
                is_checkbox => matches!(field.kind, Kind::Check),
            }
        };
        let all: Vec<Value> = self.fields.iter().map(one).collect();
        let named = Value::from_pairs(self.fields.iter().map(|field| (field.name, one(field))));
        let error = match self.error.as_str() {
            "" => String::new(),
            error => format!(r#"<ul class="errorlist"><li>{}</li></ul>"#, escape(error)),
        };
        let paragraphs = self.fields.iter().map(Field::paragraph).collect::<String>();
        let as_p = safe(format!("{error}{paragraphs}"));
        minijinja::context!(..minijinja::context!(fields => all, as_p, error => safe(error)), ..named)
    }
}

/// Good enough to write to: one @, a name before it and a domain with a dot after it.
pub fn is_address(text: &str) -> bool {
    let plain = text.chars().all(|char| !char.is_whitespace() && !char.is_control() && !"<>,;:\"()[]\\".contains(char));
    let Some((name, domain)) = text.split_once('@') else { return false };
    let parts_ok = domain.split('.').all(|part| !part.is_empty() && !part.starts_with('-') && !part.ends_with('-'));
    let plain = plain && files::visible(text, "") == text;
    plain && !name.is_empty() && text.len() <= 254 && !domain.contains('@') && domain.contains('.') && parts_ok
}

/// A row with a few more values for a template beside its columns.
pub fn with(row: &impl serde::Serialize, more: Json) -> Json {
    let mut all = match serde_json::to_value(row) {
        Ok(Json::Object(columns)) => columns,
        _ => Map::new(),
    };
    if let Json::Object(more) = more {
        all.extend(more);
    }
    json!(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_typed_is_checked_and_escaped() {
        let fields = || {
            Fields::new(vec![
                Field::new("name", Kind::Text, "Name").max(5),
                Field::new("email", Kind::Email, "Email address"),
                Field::new("on", Kind::Date, "On").optional(),
                Field::new("who", Kind::Select(vec![("a".into(), "A & B".into())]), "Who"),
            ])
        };
        let good = fields().fill(&Form::parse("name=%22%3E&email=a%40b.example&who=a"));
        assert!(good.is_valid());
        let html = good.view().get_attr("as_p").unwrap().to_string();
        assert!(html.contains(r#"value="&quot;&gt;""#) && html.contains("A &amp; B"), "{html}");
        let on = good.view().get_attr("on").unwrap().get_attr("label_tag").unwrap();
        assert!(on.to_string().contains("On:"), "{on}");
        for bad in ["", "name=abcdef&email=a%40b.example&who=a", "name=a&email=ab&who=a", "name=a&email=a%40b.de&who=x"]
        {
            assert!(!fields().fill(&Form::parse(bad)).is_valid(), "{bad}");
        }
    }

    #[test]
    fn addresses() {
        for good in ["jana@example.org", "a.b+c@mail.example.co.uk", "ä@bücher.example"] {
            assert!(is_address(good), "{good}");
        }
        for bad in
            ["jana", "@b.de", "a@b", "a@b..de", "a b@c.de", "a@b.de\r\nBcc: x@y.de", "a@b@c.de", "<a@b.de>", "a@-b.de"]
        {
            assert!(!is_address(bad), "{bad:?}");
        }
    }
}
