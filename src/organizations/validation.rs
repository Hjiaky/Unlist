// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Validation of Organization List files against the bundled JSON Schema (spec section 4).
//!
//! The validator knows the subset schema.json uses, and gives the same sentences as the one in
//! tools/organization-list/build.py, so the list build and the instance agree on what a valid
//! record is. The patterns are written out here; a test fails if the schema gets a new one.

use std::{collections::HashSet, net::Ipv6Addr, sync::LazyLock};

use jiff::civil::Date;
use serde_json::Value;

/// More than this says nothing new: only the first is shown.
const MAX_ERRORS: usize = 20;

static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../unlist/organizations/data/schema.json")).unwrap_or_default()
});

pub fn record_errors(record: &Value) -> Vec<String> {
    errors_of(record, "record")
}

pub fn obsolete_errors(record: &Value) -> Vec<String> {
    errors_of(record, "obsolete")
}

pub fn header_errors(header: &Value) -> Vec<String> {
    errors_of(header, "header")
}

fn errors_of(value: &Value, definition: &str) -> Vec<String> {
    let mut errors = Vec::new();
    validate(value, &SCHEMA["definitions"][definition], definition, &mut errors);
    errors
}

/// The errors of one field of a record, as a local override gives it.
pub fn field_errors(field: &str, value: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    match SCHEMA["definitions"]["record"]["properties"].get(field) {
        Some(schema) => validate(value, schema, field, &mut errors),
        None => errors.push(format!("{field}: unexpected field {}", repr_str(field))),
    }
    errors
}

/// A date as the schema wants it: YYYY-MM-DD, and one that exists.
pub fn parse_date(text: &str) -> Option<Date> {
    let bytes = text.as_bytes();
    let shaped = bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| if i == 4 || i == 7 { *b == b'-' } else { b.is_ascii_digit() });
    text.parse::<Date>().ok().filter(|date| shaped && date.year() > 0)
}

fn matches(pattern: &str, text: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let lower = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let two = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_lowercase());
    match pattern {
        "^[a-z0-9][a-z0-9-]*$" => text.bytes().next().is_some_and(lower) && text.bytes().all(|b| lower(b) || b == b'-'),
        r"^\S(.*\S)?$" => !text.is_empty() && text.trim() == text && !text.contains('\n'),
        "^([a-z]{2}|all)$" => two(text) || text == "all",
        "^[a-z]{2}$" => two(text),
        "^[0-9a-f]{7,40}$" => {
            (7..=40).contains(&text.len()) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }
        r"^\+\d+ \d+ (?:\d+ )*\d+(?: ext\. \d+)?$" => {
            let (number, extension) = match text.split_once(" ext. ") {
                Some((number, extension)) => (number, Some(extension)),
                None => (text, None),
            };
            extension.is_none_or(digits)
                && number.strip_prefix('+').is_some_and(|n| n.split(' ').count() >= 3 && n.split(' ').all(digits))
        }
        _ => false,
    }
}

/// An http or https address with a host, and no control characters.
pub fn is_web_address(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once("://") else { return false };
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let brackets = match (netloc.split_once('['), netloc.contains(']')) {
        (None, false) => true,
        (Some((_, after)), true) => after.split_once(']').is_some_and(|(host, _)| {
            host.starts_with('v') || host.split('%').next().is_some_and(|h| h.parse::<Ipv6Addr>().is_ok())
        }),
        _ => false,
    };
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !netloc.is_empty()
        && brackets
        && !text.chars().any(char::is_control)
}

fn format_ok(text: &str, format: &str) -> bool {
    match format {
        "date" => parse_date(text).is_some(),
        "uri" => is_web_address(text),
        "email" => {
            let clean = !text.chars().any(|c| c.is_whitespace() || c.is_control());
            clean
                && text.split_once('@').is_some_and(|(local, host)| {
                    !local.is_empty()
                        && !host.contains('@')
                        && host.char_indices().any(|(at, c)| c == '.' && at > 0 && at + 1 < host.len())
                })
        }
        "domain" => is_domain(text),
        _ => true,
    }
}

/// Lowercase labels, no scheme, port or path.
fn is_domain(host: &str) -> bool {
    let plain = |label: &str| label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let inner = |label: &str| {
        (1..=63).contains(&label.len()) && plain(label) && !label.starts_with('-') && !label.ends_with('-')
    };
    host.len() <= 253
        && host
            .rsplit_once('.')
            .is_some_and(|(first, last)| (2..=63).contains(&last.len()) && plain(last) && first.split('.').all(inner))
}

/// Python's way of writing a text in a message.
pub fn repr_str(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::from(quote);
    for c in text.chars().take(200) {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => out.extend(['\\', c]),
            c if c.is_control() => out.push_str(&format!("\\x{:02x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn repr(value: &Value) -> String {
    match value {
        Value::String(text) => repr_str(text),
        Value::Array(items) => format!("[{}]", items.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        other => other.to_string(),
    }
}

fn type_ok(value: &Value, name: &str) -> bool {
    match name {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => false,
    }
}

// Goes only as deep as the schema does, however deep the value is nested.
fn validate(value: &Value, schema: &Value, path: &str, errors: &mut Vec<String>) {
    if errors.len() >= MAX_ERRORS {
        return;
    }
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let node = reference.trim_start_matches("#/").split('/').fold(&*SCHEMA, |node, part| &node[part]);
        return validate(value, node, path, errors);
    }
    if let Some(types) = schema.get("type") {
        let types: Vec<&str> = match types {
            Value::String(one) => vec![one],
            many => many.as_array().into_iter().flatten().filter_map(Value::as_str).collect(),
        };
        if !types.iter().any(|name| type_ok(value, name)) {
            errors.push(format!("{path}: expected {}", types.join(" or ")));
            return;
        }
    }
    let mut say = |text: String| errors.push(format!("{path}: {text}"));
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.contains(value)
    {
        say(format!("{} is not one of [{}]", repr(value), allowed.iter().map(repr).collect::<Vec<_>>().join(", ")));
    }
    let number = |key: &str| schema.get(key).and_then(Value::as_i64);
    if let Some(text) = value.as_str() {
        // What a lone surrogate escape becomes (see `loading::parse`); it cannot be stored as text.
        if text.contains('\0') {
            say("contains an invalid character".to_owned());
            return;
        }
        if text.chars().count() < number("minLength").unwrap_or(0) as usize {
            say("too short".to_owned());
        }
        if let Some(pattern) = schema.get("pattern").and_then(Value::as_str)
            && !matches(pattern, text)
        {
            say(format!("{} does not match {pattern}", repr(value)));
        }
        if let Some(format) = schema.get("format").and_then(Value::as_str)
            && !format_ok(text, format)
        {
            say(format!("{} is not a valid {format}", repr(value)));
        }
    }
    if let Some(n) = value.as_f64() {
        if let Some(low) = number("minimum").filter(|&low| n < low as f64) {
            say(format!("{value} is below {low}"));
        }
        if let Some(high) = number("maximum").filter(|&high| n > high as f64) {
            say(format!("larger than {high}"));
        }
    }
    if let Some(items) = value.as_array() {
        if let Some(low) = number("minItems").filter(|&low| items.len() < low as usize) {
            say(format!("needs at least {low} items"));
        }
        if schema.get("uniqueItems").and_then(Value::as_bool) == Some(true) {
            let mut seen = HashSet::new();
            if !items.iter().all(|item| seen.insert(item.to_string())) {
                say("items are not unique".to_owned());
            }
        }
        if let Some(each) = schema.get("items") {
            for (index, item) in items.iter().enumerate() {
                if errors.len() >= MAX_ERRORS {
                    break;
                }
                validate(item, each, &format!("{path}[{index}]"), errors);
            }
        }
    }
    if let Some(object) = value.as_object() {
        for key in schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if !object.contains_key(key) {
                errors.push(format!("{path}: missing {}", repr_str(key)));
            }
        }
        let properties = schema.get("properties");
        for (key, item) in object {
            if errors.len() >= MAX_ERRORS {
                break;
            }
            match properties.and_then(|p| p.get(key)) {
                Some(schema) => validate(item, schema, &format!("{path}.{key}"), errors),
                None if schema.get("additionalProperties") == Some(&Value::Bool(false)) => {
                    errors.push(format!("{path}: unexpected field {}", repr_str(key)));
                }
                None => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_of_the_schema_is_known() {
        fn patterns<'a>(node: &'a Value, found: &mut Vec<&'a str>) {
            if let Some(pattern) = node.get("pattern").and_then(Value::as_str) {
                found.push(pattern);
            }
            match node {
                Value::Object(object) => object.values().for_each(|node| patterns(node, found)),
                Value::Array(items) => items.iter().for_each(|node| patterns(node, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        patterns(&SCHEMA, &mut found);
        let examples = ["a-1", "a b", "all", "de", "abcdef0", "+49 30 1 ext. 2"];
        for pattern in found {
            assert!(examples.iter().any(|text| matches(pattern, text)), "no rule for {pattern}");
        }
    }
}
