// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The one client for the model's endpoint: a plain POST in the OpenAI chat format. It refuses
//! unless the settings are usable, follows no redirect (the API key must never reach another host),
//! and limits what it sends, reads and waits.

use std::{io::Read, net::IpAddr, time::Duration};

use serde_json::{Value, json};
use ureq::unversioned::resolver::DefaultResolver;

use crate::{fetch, model::LlmSettings};

use super::chat_url;

pub const TIMEOUT: Duration = Duration::from_secs(60); // local models on modest hardware are slow
const REQUEST_MAX: usize = 128 * 1024; // bytes of JSON sent
const RESPONSE_MAX: u64 = 256 * 1024; // bytes of JSON read
const ANSWER_MAX: usize = 32_000; // characters of answer kept
/// How many braces of an answer are tried: every try may read the whole rest of it.
const OBJECT_TRIES: usize = 64;

pub fn user_agent() -> String {
    format!("Unlist/{} (self-hosted personal-data removal; LLM client)", crate::VERSION)
}

/// Why there is no answer. For the log, never for a page; it never holds the key or the request.
#[derive(Debug)]
pub struct LlmError(pub String);

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn error(why: impl Into<String>) -> LlmError {
    LlmError(why.into())
}

/// The endpoint's answer to `messages`, a list of `{"role", "content"}`.
pub fn chat(settings: &LlmSettings, messages: &Value, timeout: Duration) -> Result<String, LlmError> {
    if !settings.usable() {
        return Err(error("The LLM is not switched on."));
    }
    let url = chat_url(&settings.base_url);
    let uri = fetch::address(&url).ok_or_else(|| error("The LLM address must start with http:// or https://."))?;
    let data = json!({"model": settings.model, "messages": messages, "temperature": 0}).to_string();
    if data.len() > REQUEST_MAX {
        return Err(error("The request to the LLM is too large."));
    }
    // Without the key it needs, nothing is sent.
    let key = settings.api_key().map_err(|why| error(format!("The stored API key cannot be read: {why}")))?;
    // Plain http goes only to addresses that are not public, whatever the name says.
    let (allowed, direct): (fn(IpAddr) -> bool, bool) = match uri.scheme_str() {
        Some("http") => (|ip| !fetch::is_public(ip), true),
        _ => (|_| true, !settings.remote()),
    };
    let resolver = fetch::Checked { inner: DefaultResolver::default(), allowed };
    let mut config = fetch::config(&user_agent(), timeout).max_redirects(0).max_redirects_will_error(false);
    if direct {
        config = config.proxy(None); // a proxy would read what is meant to stay in the house
    }
    let agent = fetch::agent(config.http_status_as_error(false).build(), resolver);
    let mut request = agent.post(uri).header("Content-Type", "application/json").header("Accept", "application/json");
    if !key.is_empty() {
        request = request.header("Authorization", format!("Bearer {key}"));
    }
    let unreachable = |why: &dyn std::fmt::Display| error(format!("The LLM endpoint could not be reached: {why}"));
    let response = request.send(data).map_err(|why| unreachable(&why))?;
    if !response.status().is_success() {
        return Err(error(format!("The LLM endpoint answered HTTP {}.", response.status().as_u16())));
    }
    let mut body = Vec::new();
    let mut reader = response.into_body().into_reader().take(RESPONSE_MAX + 1);
    reader.read_to_end(&mut body).map_err(|why| unreachable(&why))?;
    if body.len() as u64 > RESPONSE_MAX {
        return Err(error("The LLM's answer is too large."));
    }
    content_of(&body)
}

/// The text of an answer in the OpenAI chat format.
pub fn content_of(body: &[u8]) -> Result<String, LlmError> {
    let found: Value = serde_json::from_str(&String::from_utf8_lossy(body))
        .map_err(|_| error("The LLM's answer is not in the OpenAI chat format."))?;
    let content = found.pointer("/choices/0/message/content");
    let content = content.ok_or_else(|| error("The LLM's answer is not in the OpenAI chat format."))?;
    let content = content.as_str().ok_or_else(|| error("The LLM's answer has no text."))?;
    Ok(content.chars().take(ANSWER_MAX).collect())
}

/// The first JSON object in a model's answer (models like to wrap it in prose or code fences).
pub fn parse_json_object(text: &str) -> Result<Value, LlmError> {
    for (start, _) in text.match_indices('{').take(OBJECT_TRIES) {
        let rest = text.get(start..).unwrap_or_default();
        match serde_json::Deserializer::from_str(rest).into_iter::<Value>().next() {
            Some(Ok(found)) => return Ok(found),
            // serde_json stops at 128 levels; what is inside such a heap is not an answer.
            Some(Err(why)) if why.to_string().starts_with("recursion limit") => {
                return Err(error("The LLM's answer is nested too deeply."));
            }
            _ => {}
        }
    }
    Err(error("The LLM's answer holds no JSON object."))
}
