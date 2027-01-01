// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What a person sees on a page, as lines of text. The same reduction as `tools/golden/pages.py`;
//! both reduce the samples in `tests/golden/pages.json`. Only for the HTML of Unlist's own pages.

use std::collections::HashMap;

const BLOCKS: &str = " address article aside blockquote body br caption dd details dialog div dl dt fieldset figure \
    footer form h1 h2 h3 h4 h5 h6 head header hr html li main nav ol option p pre section summary table tbody td th \
    thead title tr ul ";

type Attributes = HashMap<String, String>;

enum Token {
    Start(String, Attributes),
    End(String),
    Text(String),
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(10).position(|byte| byte == b';');
        let char = end.and_then(|end| {
            let name = &rest[1..end];
            match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => match name.strip_prefix("#x") {
                    Some(hex) => u32::from_str_radix(hex, 16).ok().and_then(char::from_u32),
                    None => name.strip_prefix('#')?.parse().ok().and_then(char::from_u32),
                },
            }
        });
        match (char, end) {
            (Some(char), Some(end)) => {
                out.push(char);
                rest = &rest[end + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// The tag that starts `text` (after its `<`): name, attributes, and what follows its `>`.
fn tag(text: &str) -> (String, Attributes, &str) {
    let stop = |char: char| char.is_whitespace() || char == '>' || char == '/';
    let end = text.find(stop).unwrap_or(text.len());
    let (name, mut rest) = text.split_at(end);
    let mut attributes = Attributes::new();
    loop {
        rest = rest.trim_start_matches(|char: char| char.is_whitespace() || char == '/');
        if rest.is_empty() || rest.starts_with('>') {
            return (name.to_lowercase(), attributes, rest.get(1..).unwrap_or_default());
        }
        let end = rest.find(|char: char| stop(char) || char == '=').unwrap_or(rest.len()).max(1);
        let (key, after) = rest.split_at(end);
        rest = after.trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|char| *char == '"' || *char == '\'');
            (value, rest) = match quote {
                Some(quote) => after[1..].split_once(quote).unwrap_or((&after[1..], "")),
                None => after.split_at(after.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(after.len())),
            };
        }
        attributes.insert(key.to_lowercase(), unescape(value));
    }
}

fn tokens(page: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut text = String::new();
    let mut rest = page;
    while !rest.is_empty() {
        let at = rest.find('<').unwrap_or(rest.len());
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(after) = rest.strip_prefix('<') else { break };
        if !after.starts_with(|char: char| char.is_ascii_alphabetic() || char == '/' || char == '!') {
            text.push('<');
            rest = after;
            continue;
        }
        if !text.is_empty() {
            tokens.push(Token::Text(unescape(&std::mem::take(&mut text))));
        }
        if let Some(comment) = after.strip_prefix("!--") {
            rest = comment.split_once("-->").map_or("", |(_, rest)| rest);
        } else if after.starts_with('!') {
            rest = after.split_once('>').map_or("", |(_, rest)| rest);
        } else if let Some(end) = after.strip_prefix('/') {
            let (name, _, following) = tag(end);
            tokens.push(Token::End(name));
            rest = following;
        } else {
            let (name, attributes, following) = tag(after);
            rest = following;
            let raw = name == "script" || name == "style";
            tokens.push(Token::Start(name.clone(), attributes));
            if raw {
                rest = rest.find(&format!("</{name}")).map_or("", |at| &rest[at..]);
            }
        }
    }
    if !text.is_empty() {
        tokens.push(Token::Text(unescape(&text)));
    }
    tokens
}

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn address(url: &str) -> String {
    match url.starts_with("/static/") {
        true => format!("/static/{}", url.rsplit('/').next().unwrap_or_default()),
        false => url.to_owned(),
    }
}

/// The text of each label, by the id it is for and by the controls inside it.
fn labels(tokens: &[Token]) -> (HashMap<String, String>, HashMap<usize, String>) {
    let (mut by_id, mut inside) = (HashMap::new(), HashMap::new());
    let mut current: Option<(String, String, Vec<usize>)> = None; // for, text, controls
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Start(name, attributes) if name == "label" => {
                current = Some((attributes.get("for").cloned().unwrap_or_default(), String::new(), Vec::new()));
            }
            Token::Start(name, _) if ["input", "select", "textarea"].contains(&name.as_str()) => {
                if let Some((_, _, controls)) = &mut current {
                    controls.push(index);
                }
            }
            Token::Text(text) => {
                if let Some((_, label, _)) = &mut current {
                    label.push_str(text);
                }
            }
            Token::End(name) if name == "label" => {
                if let Some((target, text, controls)) = current.take() {
                    inside.extend(controls.into_iter().map(|control| (control, squeeze(&text))));
                    by_id.insert(target, squeeze(&text));
                }
            }
            _ => {}
        }
    }
    (by_id, inside)
}

pub fn seen(page: &str) -> Vec<String> {
    let tokens = tokens(page);
    let (by_id, inside) = labels(&tokens);
    let empty = String::new();
    let get = |attributes: &Attributes, name: &str| attributes.get(name).cloned().unwrap_or_default();
    let field = |index: usize, kind: &str, attributes: &Attributes, value: &str| {
        let label = attributes.get("id").and_then(|id| by_id.get(id)).or(inside.get(&index)).unwrap_or(&empty);
        let checked = if attributes.contains_key("checked") { " checked" } else { "" };
        format!("{{{kind} {}={}{checked} label={label}}}", get(attributes, "name"), squeeze(value))
    };
    let (mut out, mut links, mut form) = (String::new(), Vec::new(), String::new());
    let (mut button, mut area, mut select, mut skip) = (None::<String>, None, false, false);
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Text(text) => match &mut area {
                Some((_, _, value)) => String::push_str(value, text),
                None if !skip => out.push_str(&text.replace('\n', " ")),
                None => {}
            },
            Token::Start(tag, _) | Token::End(tag) if tag == "script" || tag == "style" => {
                skip = matches!(token, Token::Start(..));
            }
            Token::Start(tag, attributes) => {
                if BLOCKS.contains(&format!(" {tag} ")) {
                    out.push('\n');
                }
                for name in ["aria-label", "title"] {
                    if let Some(value) = attributes.get(name) {
                        out.push_str(&format!("{{{name} {value}}}"));
                    }
                }
                match tag.as_str() {
                    "a" if attributes.contains_key("href") => {
                        out.push('[');
                        links.push(address(&attributes["href"]));
                    }
                    "form" => form = get(attributes, "action"),
                    "img" => out.push_str(&format!("{{image {}}}", get(attributes, "alt"))),
                    "button" => {
                        let value = match attributes.get("name") {
                            Some(name) => format!(" {name}={}", get(attributes, "value")),
                            None => String::new(),
                        };
                        let to = attributes.get("formaction").unwrap_or(&form);
                        button = Some(format!("{value} -> {to}}}"));
                        out.push_str("{button ");
                    }
                    "input" if get(attributes, "name") != "csrfmiddlewaretoken" => {
                        let kind = attributes.get("type").map_or("text", String::as_str);
                        out.push_str(&field(index, kind, attributes, &get(attributes, "value")));
                    }
                    "textarea" => area = Some((index, attributes, String::new())),
                    "select" => {
                        select = true;
                        out.push_str(&field(index, "select", attributes, ""));
                    }
                    "option" if select => {
                        let selected = if attributes.contains_key("selected") { " selected" } else { "" };
                        out.push_str(&format!("{{option {}{selected}}} ", get(attributes, "value")));
                    }
                    _ => {}
                }
            }
            Token::End(tag) => {
                if BLOCKS.contains(&format!(" {tag} ")) {
                    out.push('\n');
                }
                match tag.as_str() {
                    "a" => {
                        if let Some(to) = links.pop() {
                            out.push_str(&format!("]({to})"));
                        }
                    }
                    "form" => form.clear(),
                    "button" => out.push_str(&button.take().unwrap_or_default()),
                    "textarea" => {
                        if let Some((index, attributes, value)) = area.take() {
                            // A browser drops the newline right after the tag; so does squeezing.
                            out.push_str(&field(index, "textarea", attributes, &value));
                        }
                    }
                    "select" => select = false,
                    _ => {}
                }
            }
        }
    }
    out.split('\n').map(squeeze).filter(|line| !line.is_empty()).collect()
}
