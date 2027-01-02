// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The optional language model (spec section 12): one row of settings, off by default, and where
//! its endpoint may be. Nothing is sent unless `usable` says so.

pub mod client;
pub mod jobs;
pub mod redaction;

use std::net::IpAddr;

use jiff::Timestamp;
use rusqlite::Connection;

use crate::{
    fetch,
    i18n::{tr, tr_fmt},
    model::{LlmSettings, Record},
    secrets::{self, SecretError},
};

pub use jobs::suggest;

/// What the stored API key is encrypted for.
pub const KEY_FOR: &str = "llm api key";

/// What each job sends, as the settings page and the remote notice list it.
pub const SENDS: [(&str, &str); 4] = [
    (
        "Sort leftover discovery mail",
        "Only when you click “Ask the LLM” on a sender the rules left unsorted: the sender's name and domain, and \
         one subject line in which the Subject's name, email addresses and identifying details are replaced by \
         placeholders.",
    ),
    (
        "Adapt a draft to another language",
        "Only when you click “Adapt to …” on a draft: its subject line and text, with the Subject's name, email \
         addresses, identifying details and the reference code replaced by placeholders, and the name of the \
         language.",
    ),
    (
        "Suggest reply outcomes",
        "For every reply Unlist takes in: the new text of the reply (without the quoted original), with the \
         Subject's name, email addresses and identifying details replaced by placeholders. Not the sender, the \
         subject line or any attachment.",
    ),
    (
        "Find a privacy contact",
        "Only when you click “Find privacy contact”: the text of the public privacy-policy page whose address you \
         paste. Unlist fetches the page itself.",
    ),
];
pub const COMMON: &str = "Every request also carries the model name and Unlist's fixed instructions for the job.";

/// Names that only a machine in the Operator's own network can have.
const LOCAL_SUFFIXES: [&str; 5] = [".localhost", ".local", ".lan", ".internal", ".home.arpa"];

/// Whether an address names the Operator's own machine or network: loopback, the private ranges,
/// `.local` and its like, and single-label names (a container such as `ollama`).
pub fn is_local_host(host: &str) -> bool {
    let host = host.to_lowercase();
    let host = host.trim_end_matches('.').trim_matches(['[', ']']);
    if host.is_empty() {
        return false;
    }
    let bare = if host.contains(':') { host.split('%').next().unwrap_or_default() } else { host };
    match bare.parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private(),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local(),
        Err(_) => {
            // 134744072 and 0x08080808 are 8.8.8.8 to the system, not names.
            let number = host.starts_with("0x") || host.bytes().all(|byte| byte.is_ascii_digit());
            host == "localhost"
                || LOCAL_SUFFIXES.iter().any(|suffix| host.ends_with(suffix))
                || (!host.contains('.') && !number)
        }
    }
}

/// The host of an http or https address, in lower case and without a trailing dot; "" if none.
pub fn host_of(url: &str) -> String {
    let uri = fetch::address(url.trim());
    let host = uri.as_ref().and_then(|uri| uri.host()).unwrap_or_default();
    host.to_lowercase().trim_end_matches('.').trim_matches(['[', ']']).to_owned()
}

/// `<base>/chat/completions` for an OpenAI-compatible base address.
pub fn chat_url(base_url: &str) -> String {
    format!("{}/chat/completions", base_url.trim().trim_end_matches('/'))
}

/// The one row; a switched-off one until the Operator first saves the settings.
pub fn settings(db: &Connection) -> rusqlite::Result<LlmSettings> {
    Ok(LlmSettings::first(db, "WHERE id = 1", [])?.unwrap_or(LlmSettings {
        id: 0,
        enabled: false,
        base_url: String::new(),
        model: String::new(),
        api_key_encrypted: String::new(),
        is_remote: None,
        remote_notice_accepted_at: None,
        updated_at: Timestamp::UNIX_EPOCH,
    }))
}

/// Whether any job may contact the endpoint now. Cheap: one row.
pub fn usable(db: &Connection) -> rusqlite::Result<bool> {
    Ok(settings(db)?.usable())
}

impl LlmSettings {
    pub fn host(&self) -> String {
        host_of(&self.base_url)
    }

    pub fn detected_remote(&self) -> bool {
        !is_local_host(&self.host())
    }

    /// The Operator's choice if made, else what the address looks like.
    pub fn remote(&self) -> bool {
        self.is_remote.unwrap_or_else(|| self.detected_remote())
    }

    pub fn needs_notice(&self) -> bool {
        self.remote() && self.remote_notice_accepted_at.is_none()
    }

    /// Plain http to somewhere that is, or is called, remote: the text and the key would be readable
    /// on the way.
    pub fn unprotected(&self) -> bool {
        let plain = fetch::address(self.base_url.trim()).is_some_and(|uri| uri.scheme_str() == Some("http"));
        plain && (self.remote() || self.detected_remote())
    }

    pub fn usable(&self) -> bool {
        self.enabled
            && !self.base_url.is_empty()
            && !self.model.is_empty()
            && !self.needs_notice()
            && !self.unprotected()
    }

    /// How every suggestion from this endpoint is marked.
    pub fn source_label(&self) -> String {
        if !self.remote() {
            return tr("Suggested by the local model");
        }
        let host = Some(self.host()).filter(|host| !host.is_empty()).unwrap_or_else(|| tr("a remote endpoint"));
        tr_fmt("Suggested by {host} — a remote, nonfree service", &[("host", &host)])
    }

    /// The key, or "".
    pub fn api_key(&self) -> Result<String, SecretError> {
        match self.api_key_encrypted.as_str() {
            "" => Ok(String::new()),
            stored => secrets::decrypt(stored, KEY_FOR),
        }
    }

    pub fn save(&self, db: &Connection) -> rusqlite::Result<()> {
        db.execute(
            "INSERT OR REPLACE INTO llm_llmsettings (id, enabled, base_url, model, api_key_encrypted, is_remote, \
             remote_notice_accepted_at, updated_at) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                self.enabled,
                self.base_url,
                self.model,
                self.api_key_encrypted,
                self.is_remote,
                self.remote_notice_accepted_at,
                Timestamp::now(),
            ],
        )?;
        Ok(())
    }
}
