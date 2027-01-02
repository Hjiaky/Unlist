// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Organizations: who they are, how to write to them, and which one a domain belongs to.
//!
//! What changes the database takes `&Connection` and expects the caller's `db::write`
//! transaction; what fetches or loads a whole list takes the connection and opens its own.

pub mod loading;
pub mod merge;
pub mod overrides;
pub mod validation;

use jiff::Timestamp;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::{
    domains,
    i18n::tr,
    model::{Channel, LocalOverride, Organization, PendingContactChange, Record},
};
use merge::{LOCAL, MAX_REDIRECTS};

/// What the reader can act on is a sentence; the rest is logged.
#[derive(Debug)]
pub enum Error {
    Said(String),
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Db(error)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Said(sentence) => f.write_str(sentence),
            Self::Db(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

/// Times are stored to the second.
pub(crate) fn now() -> Timestamp {
    let now = Timestamp::now();
    Timestamp::from_second(now.as_second()).unwrap_or(now)
}

impl Organization {
    /// One that is not stored yet, with every field empty.
    pub fn blank(slug: &str, name: &str) -> Self {
        Self {
            id: 0,
            slug: slug.to_owned(),
            name: name.to_owned(),
            runs: json!([]),
            domains: json!([]),
            email: String::new(),
            address: String::new(),
            webform: String::new(),
            phone: String::new(),
            web: String::new(),
            preferred_channel: String::new(),
            required_elements: json!([]),
            needs_id_document: false,
            request_language: String::new(),
            comments: json!([]),
            notes: json!([]),
            relevant_countries: json!([]),
            supervisory_authority: String::new(),
            categories: json!([]),
            broker: false,
            recognises_by: json!([]),
            recheck_default: None,
            last_checked: None,
            quality: "verified".to_owned(),
            sources: json!([]),
            field_sources: json!({}),
            conflicts: json!({}),
            aliases: json!([]),
            obsolete: false,
            redirect_to: String::new(),
            listed: true,
            updated_at: now(),
        }
    }

    pub fn is_stub(&self) -> bool {
        self.quality == "local"
    }

    /// (channel, recipient) of a letter: the preferred channel if its contact is known, else email,
    /// form, post.
    pub fn writes_to(&self) -> Option<(Channel, &str)> {
        let preferred = Channel::parse(&self.preferred_channel);
        preferred.into_iter().chain([Channel::Email, Channel::Webform, Channel::Letter]).find_map(|channel| {
            let contact = match channel {
                Channel::Email => &self.email,
                Channel::Webform => &self.webform,
                Channel::Letter => &self.address,
            };
            (!contact.is_empty()).then_some((channel, contact.trim()))
        })
    }

    pub fn has_contact(&self) -> bool {
        !(self.email.is_empty() && self.address.is_empty() && self.webform.is_empty())
    }

    /// Scraped records and local stubs need the Operator to confirm a contact first (spec section 4).
    pub fn contact_confirmed(&self) -> bool {
        if !matches!(self.quality.as_str(), "scraped" | "local") {
            return true;
        }
        merge::CONTACT_FIELDS.iter().any(|name| self.field_sources[*name] == LOCAL) && self.has_contact()
    }

    /// It files people only under numbers of their devices: a letter with a name finds nothing there, and
    /// tells it a name it did not have.
    pub fn knows_only_devices(&self) -> bool {
        let mut by = merge::strings(Some(&self.recognises_by)).peekable();
        by.peek().is_some() && !by.any(|by| matches!(by, "name" | "email"))
    }

    /// By what it recognises people, in words.
    pub fn recognises_people_by(&self) -> String {
        let words = merge::strings(Some(&self.recognises_by)).map(|by| match by {
            "name" => tr("name"),
            "email" => tr("email address"),
            "advertising-id" => tr("advertising ID of the phone"),
            "cookie" => tr("cookie in the browser"),
            "device" => tr("the device or its internet connection"),
            other => other.to_owned(),
        });
        words.collect::<Vec<_>>().join(", ")
    }

    /// The value of a list-format field.
    pub fn field(&self, name: &str) -> Value {
        match name {
            "name" => json!(self.name),
            "runs" => self.runs.clone(),
            "relevant-countries" => self.relevant_countries.clone(),
            "categories" => self.categories.clone(),
            "address" => json!(self.address),
            "phone" => json!(self.phone),
            "email" => json!(self.email),
            "webform" => json!(self.webform),
            "web" => json!(self.web),
            "suggested-transport-medium" => json!(self.preferred_channel),
            "required-elements" => self.required_elements.clone(),
            "needs-id-document" => json!(self.needs_id_document),
            "request-language" => json!(self.request_language),
            "comments" => self.comments.clone(),
            "notes" => self.notes.clone(),
            "sources" => self.sources.clone(),
            "quality" => json!(self.quality),
            "supervisory-authority" => json!(self.supervisory_authority),
            "broker" => json!(self.broker),
            "recognises-by" => self.recognises_by.clone(),
            "recheck-default" => json!(self.recheck_default),
            "last-checked" => json!(self.last_checked.map(|date| date.to_string())),
            merge::DOMAINS => self.domains.clone(),
            _ => Value::Null,
        }
    }

    /// Set a list-format field; `Value::Null` empties it.
    pub fn set_field(&mut self, name: &str, value: &Value) {
        let text = || match value {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let list = || if value.is_array() { value.clone() } else { json!([]) };
        let flag = || value.as_bool().unwrap_or_else(|| merge::has_value(value) && *value != json!(0));
        match name {
            "name" => self.name = text(),
            "runs" => self.runs = list(),
            "relevant-countries" => self.relevant_countries = list(),
            "categories" => self.categories = list(),
            "address" => self.address = text(),
            "phone" => self.phone = text(),
            "email" => self.email = text(),
            "webform" => self.webform = text(),
            "web" => self.web = text(),
            "suggested-transport-medium" => self.preferred_channel = text(),
            "required-elements" => self.required_elements = list(),
            "needs-id-document" => self.needs_id_document = flag(),
            "request-language" => self.request_language = text(),
            "comments" => self.comments = list(),
            "notes" => self.notes = list(),
            "sources" => self.sources = list(),
            "quality" => self.quality = text(),
            "supervisory-authority" => self.supervisory_authority = text(),
            "broker" => self.broker = flag(),
            "recognises-by" => self.recognises_by = list(),
            "recheck-default" => self.recheck_default = value.as_i64().filter(|&days| days > 0),
            "last-checked" => self.last_checked = value.as_str().and_then(validation::parse_date),
            merge::DOMAINS => self.domains = list(),
            _ => {}
        }
    }

    /// Insert it (`id` 0) or write every column.
    pub fn save(&mut self, db: &Connection) -> rusqlite::Result<()> {
        const COLUMNS: &str = "slug, name, runs, domains, email, address, webform, phone, web, preferred_channel, \
            required_elements, needs_id_document, request_language, comments, notes, relevant_countries, \
            supervisory_authority, categories, broker, recheck_default, last_checked, quality, sources, \
            field_sources, conflicts, aliases, obsolete, redirect_to, listed, updated_at, recognises_by";
        let numbers: Vec<String> = (1..=31).map(|n| format!("?{n}")).collect();
        let numbers = numbers.join(", ");
        let query = match self.id {
            0 => format!("INSERT INTO organizations_organization ({COLUMNS}) VALUES ({numbers})"),
            id => format!("UPDATE organizations_organization SET ({COLUMNS}) = ({numbers}) WHERE id = {id}"),
        };
        self.updated_at = now();
        db.prepare_cached(&query)?.execute(params![
            self.slug,
            self.name,
            self.runs,
            self.domains,
            self.email,
            self.address,
            self.webform,
            self.phone,
            self.web,
            self.preferred_channel,
            self.required_elements,
            self.needs_id_document,
            self.request_language,
            self.comments,
            self.notes,
            self.relevant_countries,
            self.supervisory_authority,
            self.categories,
            self.broker,
            self.recheck_default,
            self.last_checked,
            self.quality,
            self.sources,
            self.field_sources,
            self.conflicts,
            self.aliases,
            self.obsolete,
            self.redirect_to,
            self.listed,
            self.updated_at,
            self.recognises_by,
        ])?;
        if self.id == 0 {
            self.id = db.last_insert_rowid();
        }
        Ok(())
    }

    pub fn by_slug(db: &Connection, slug: &str) -> rusqlite::Result<Option<Self>> {
        Self::first(db, "WHERE slug = ?1", [slug])
    }
}

impl LocalOverride {
    /// Make or change the override of one field. The time it was first made stays.
    pub fn set(db: &Connection, slug: &str, field: &str, value: &Value, note: &str) -> rusqlite::Result<()> {
        db.prepare_cached(
            "INSERT INTO organizations_localoverride (organization_slug, field, value, note, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (organization_slug, field) \
             DO UPDATE SET value = excluded.value, note = excluded.note",
        )?
        .execute(params![slug, field, (!value.is_null()).then_some(value), note, now()])?;
        Ok(())
    }
}

impl PendingContactChange {
    /// (label, old, new) for each contact.
    pub fn rows(&self) -> Vec<(String, String, String)> {
        [("email", "Email address"), ("address", "Postal address"), ("webform", "Web form")]
            .map(|(name, label)| {
                let text = |side: &Value| side[name].as_str().unwrap_or_default().to_owned();
                (tr(label), text(&self.old), text(&self.new))
            })
            .into()
    }
}

/// True when any Case refers to this Organization.
pub fn has_case(db: &Connection, organization: i64) -> rusqlite::Result<bool> {
    db.query_row("SELECT EXISTS (SELECT 1 FROM cases_case WHERE organization_id = ?1)", [organization], |row| {
        row.get(0)
    })
}

/// Every Organization something refers to: it stays, as unlisted, when no list has it any more.
pub fn in_use(db: &Connection) -> rusqlite::Result<std::collections::HashSet<i64>> {
    db.prepare_cached(
        "SELECT organization_id FROM cases_case \
         UNION SELECT organization_id FROM mail_discovery \
         UNION SELECT organization_id FROM mail_unassignedsender WHERE organization_id IS NOT NULL \
         UNION SELECT organization_id FROM breaches_breachassignment",
    )?
    .query_map([], |row| row.get(0))?
    .collect()
}

// --- Lookups -----------------------------------------------------------------------------------

/// The Organization with this slug, following obsolete redirects. None if unknown or defunct.
pub fn get(db: &Connection, slug: &str) -> rusqlite::Result<Option<Organization>> {
    let mut found = Organization::by_slug(db, slug)?;
    for _ in 0..MAX_REDIRECTS {
        match &found {
            Some(organization) if organization.obsolete && !organization.redirect_to.is_empty() => {
                found = Organization::by_slug(db, &organization.redirect_to)?;
            }
            Some(organization) if organization.obsolete => return Ok(None),
            _ => return Ok(found),
        }
    }
    Ok(None)
}

/// The Organization a domain (or URL, or email address) belongs to.
///
/// Tries the domain, then its parent domains. None for shared mail and platform domains, for
/// domains claimed by more than one Organization (until a local override settles it), and for
/// unknown domains.
pub fn by_domain(db: &Connection, domain: &str) -> rusqlite::Result<Option<Organization>> {
    let Some(domain) = domains::normalize_domain(domain).filter(|d| !domains::is_ambiguous(d)) else { return Ok(None) };
    let mut query = db.prepare_cached(
        "SELECT d.source_id, o.slug FROM organizations_domain d \
         JOIN organizations_organization o ON o.id = d.organization_id WHERE d.domain = ?1",
    )?;
    for candidate in domains::candidates(&domain) {
        let claims: Vec<(Option<i64>, String)> =
            query.query_map([&candidate], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        if !claims.is_empty() {
            let claims = claims.iter().map(|(source, slug)| (candidate.as_str(), *source, slug.as_str()));
            return match merge::domain_owners(claims).remove(&candidate).flatten() {
                Some(owner) => get(db, &owner),
                None => Ok(None),
            };
        }
    }
    Ok(None)
}

/// `%text%` for LIKE, with the text's own `%` and `_` taken literally (`ESCAPE '\'`).
pub(crate) fn like(text: &str) -> String {
    format!("%{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
}

/// A page of the Organizations whose name, slug or domain holds `query`, and how many there are.
pub fn search(db: &Connection, query: &str, limit: i64, offset: i64) -> rusqlite::Result<(Vec<Organization>, i64)> {
    const FOUND: &str = "WHERE NOT obsolete AND (?1 = '' OR name LIKE ?2 ESCAPE '\\' OR slug LIKE ?2 ESCAPE '\\' \
        OR id IN (SELECT organization_id FROM organizations_domain WHERE domain LIKE ?2 ESCAPE '\\'))";
    let query = query.trim();
    let values = (query, like(query));
    let count = db.query_row(
        &format!("SELECT COUNT(*) FROM organizations_organization {FOUND}"),
        params![values.0, values.1],
        |row| row.get(0),
    )?;
    let which = format!("{FOUND} ORDER BY name, slug LIMIT ?3 OFFSET ?4");
    Ok((Organization::all(db, &which, params![values.0, values.1, limit, offset])?, count))
}
