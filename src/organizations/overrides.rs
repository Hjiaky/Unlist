// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Operator actions on Organizations: overrides, stubs, contact review, contributions, and what
//! an Organization's page shows. Everything here expects the caller's `db::write` transaction.

use std::collections::BTreeSet;

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};

use super::{
    Error, by_domain, in_use,
    loading::{STUB_NOTE, recompute},
    merge::{self, CONTACT_FIELDS, DOMAINS, EXTRA_DOMAINS, FIELDS, Kind, LOCAL},
    validation,
};
use crate::{
    domains,
    i18n::{self, Style, tr, tr_fmt},
    model::{Channel, LocalOverride, Organization, PendingContactChange, Record},
};

const NOT_A_DATE: &str = "enter a date as YYYY-MM-DD";
const MOVED: &str = "moved from ";
const KEPT: &str = "kept after a list update on ";

fn say(sentence: &str) -> Error {
    Error::Said(tr(sentence))
}

/// Turn the Operator's text for `field` into a list-format value.
pub fn parse_override(field: &str, text: &str) -> Result<Value, Error> {
    let text = text.trim();
    if field == DOMAINS || field == EXTRA_DOMAINS {
        let mut found = BTreeSet::new();
        for line in text.split_whitespace() {
            let Some(domain) = domains::normalize_domain(line) else {
                let line = validation::repr_str(line);
                return Err(Error::Said(tr_fmt("{line} is not a domain", &[("line", &line)])));
            };
            if domains::is_ambiguous(&domain) {
                let shared = "{domain} is a shared mail or platform domain and cannot belong to one Organization";
                return Err(Error::Said(tr_fmt(shared, &[("domain", &domain)])));
            }
            found.insert(domain);
        }
        return Ok(json!(found));
    }
    let Some(kind) = merge::kind(field) else {
        let field = validation::repr_str(field);
        return Err(Error::Said(tr_fmt("{field} cannot be overridden", &[("field", &field)])));
    };
    let value = match kind {
        Kind::Text => json!(text.replace("\r\n", "\n")),
        Kind::List => json!(text.split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>()),
        Kind::Bool => match text.to_lowercase().as_str() {
            "yes" | "true" | "ja" => json!(true),
            "no" | "false" | "nein" => json!(false),
            _ => return Err(say("enter yes or no")),
        },
        Kind::Int if text.is_empty() => Value::Null,
        Kind::Int if text.bytes().all(|b| b.is_ascii_digit()) => json!(text.parse().unwrap_or(i64::MAX)),
        Kind::Int => return Err(say("enter a number of days, or leave it empty")),
        Kind::Date if text.is_empty() => json!(""),
        Kind::Date => json!(validation::parse_date(text).ok_or_else(|| say(NOT_A_DATE))?.to_string()),
        Kind::Json if text.is_empty() => json!([]),
        Kind::Json => serde_json::from_str(text).map_err(|_| say("enter valid JSON"))?,
    };
    if merge::has_value(&value)
        && let Some(error) = validation::field_errors(field, &value).into_iter().next()
    {
        return Err(Error::Said(error));
    }
    Ok(value)
}

pub fn set_override(db: &Connection, slug: &str, field: &str, value: &Value, note: &str) -> Result<(), Error> {
    LocalOverride::set(db, slug, field, value, note)?;
    recompute(db)
}

/// The override form of an Organization's page: returns what to say when it was saved.
pub fn add_override(db: &Connection, slug: &str, field: &str, text: &str, note: &str) -> Result<String, Error> {
    let organization = Organization::by_slug(db, slug)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    if organization.obsolete {
        let gone = "{name} no longer exists, so there is nothing to change.";
        return Err(Error::Said(tr_fmt(gone, &[("name", &organization.name)])));
    }
    let value = parse_override(field, text)?;
    set_override(db, slug, field, &value, note)?;
    let organization = Organization::by_slug(db, slug)?.unwrap_or(organization);
    match value.as_str() {
        Some(address) if field == "email" && !address.is_empty() => {
            // Entering an address means: write there.
            if !matches!(organization.writes_to(), Some((Channel::Email, _))) {
                set_override(db, slug, "suggested-transport-medium", &json!("email"), "")?;
            }
            let saved = "Saved. Unlist writes to {name} at {address}.";
            Ok(tr_fmt(saved, &[("name", &organization.name), ("address", &address)]))
        }
        _ => Ok(tr_fmt("Local override for {field} saved.", &[("field", &field)])),
    }
}

/// Add one domain to an Organization, locally. Its other domains keep coming from the lists.
pub fn add_domain(db: &Connection, organization: &Organization, domain: &str) -> Result<(), Error> {
    let known =
        LocalOverride::first(db, "WHERE organization_slug = ?1 AND field = ?2", [&organization.slug, EXTRA_DOMAINS])?;
    let known = known.and_then(|row| row.value);
    let all: Vec<&str> = merge::strings(known.as_ref()).chain([domain]).collect();
    let value = parse_override(EXTRA_DOMAINS, &all.join("\n"))?;
    set_override(db, &organization.slug, EXTRA_DOMAINS, &value, "assigned from mail discovery")
}

/// Remove an override of this Organization; returns its field.
pub fn delete_override(db: &Connection, slug: &str, id: i64) -> Result<String, Error> {
    let row = LocalOverride::first(db, "WHERE id = ?1 AND organization_slug = ?2", params![id, slug])?
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    db.execute("DELETE FROM organizations_localoverride WHERE id = ?1", [id])?;
    recompute(db)?;
    Ok(row.field)
}

/// Forget the local stubs that nothing refers to any more and the Operator never added anything to.
pub fn remove_unused_stubs(db: &Connection) -> rusqlite::Result<()> {
    let used = in_use(db)?;
    let unused = Organization::all(
        db,
        "WHERE quality = 'local' AND slug NOT IN \
         (SELECT organization_slug FROM organizations_localoverride WHERE note != ?1)",
        [STUB_NOTE],
    )?;
    for organization in unused.into_iter().filter(|organization| !used.contains(&organization.id)) {
        db.execute("DELETE FROM organizations_localoverride WHERE organization_slug = ?1", [&organization.slug])?;
        db.execute("DELETE FROM organizations_pendingcontactchange WHERE organization_id = ?1", [organization.id])?;
        db.execute("DELETE FROM organizations_domain WHERE organization_id = ?1", [organization.id])?;
        db.execute("DELETE FROM organizations_organization WHERE id = ?1", [organization.id])?;
    }
    Ok(())
}

/// A local Organization for a domain that no list knows. It has no contact until the Operator adds one.
///
/// Returns the known Organization instead when the domain already belongs to one. Refuses shared
/// mail or platform domains and domains that are in conflict.
pub fn create_stub(db: &Connection, domain: &str, name: &str) -> Result<Organization, Error> {
    let domain = domains::normalize_domain(domain)
        .ok_or_else(|| say("Enter the address of its website, such as example.com."))?;
    if domains::is_ambiguous(&domain) {
        let shared = "{domain} is a shared mail or platform domain";
        return Err(Error::Said(tr_fmt(shared, &[("domain", &domain)])));
    }
    if let Some(known) = by_domain(db, &domain)? {
        return Ok(known);
    }
    let claimed: bool =
        db.query_row("SELECT EXISTS (SELECT 1 FROM organizations_domain WHERE domain = ?1)", [&domain], |row| {
            row.get(0)
        })?;
    if claimed {
        let claimed = "{domain} is claimed by more than one Organization; resolve that first";
        return Err(Error::Said(tr_fmt(claimed, &[("domain", &domain)])));
    }
    // A normalized domain holds only letters, digits, hyphens and dots.
    let words: Vec<&str> = domain.split(['.', '-']).filter(|word| !word.is_empty()).collect();
    let base = format!("local-{}", words.join("-"));
    let (mut slug, mut number) = (base.clone(), 1);
    while db.query_row(
        "SELECT EXISTS (SELECT 1 FROM organizations_organization WHERE slug = ?1) \
         OR EXISTS (SELECT 1 FROM organizations_localoverride WHERE organization_slug = ?1)",
        [&slug],
        |row| row.get::<_, bool>(0),
    )? {
        number += 1;
        slug = format!("{base}-{number}");
    }
    let name = Some(name.trim()).filter(|name| !name.is_empty()).unwrap_or(&domain);
    LocalOverride::set(db, &slug, "name", &json!(name), STUB_NOTE)?;
    LocalOverride::set(db, &slug, DOMAINS, &json!([domain]), STUB_NOTE)?;
    let mut organization = Organization::blank(&slug, name);
    organization.domains = json!([domain]);
    organization.quality = "local".to_owned();
    organization.field_sources = json!({"name": LOCAL, "domains": LOCAL, "quality": LOCAL});
    organization.save(db)?;
    db.execute(
        "INSERT INTO organizations_domain (domain, organization_id) VALUES (?1, ?2)",
        params![domain, organization.id],
    )?;
    Ok(organization)
}

fn change_of(db: &Connection, id: i64) -> rusqlite::Result<(PendingContactChange, Organization)> {
    let change = PendingContactChange::get(db, id)?;
    let organization = Organization::get(db, change.organization_id)?;
    Ok((change, organization))
}

fn forget_change(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute("DELETE FROM organizations_pendingcontactchange WHERE id = ?1", [id])?;
    Ok(())
}

/// Take the contact a list proposed. Returns the Organization's name.
pub fn accept_contact_change(db: &Connection, id: i64) -> rusqlite::Result<String> {
    let (change, mut organization) = change_of(db, id)?;
    let mut sources: Map<String, Value> = organization.field_sources.as_object().cloned().unwrap_or_default();
    for name in CONTACT_FIELDS {
        organization.set_field(name, &change.new[name]);
        match change.new_sources[name].as_str().filter(|source| !source.is_empty()) {
            Some(source) => sources.insert(name.to_owned(), json!(source)),
            None => sources.shift_remove(name),
        };
    }
    organization.field_sources = Value::Object(sources);
    organization.save(db)?;
    forget_change(db, id)?;
    Ok(organization.name)
}

/// Keep the old contact by pinning it as local overrides, so later updates do not raise it again.
/// Returns the Organization's name.
pub fn reject_contact_change(db: &Connection, id: i64) -> Result<String, Error> {
    let (change, organization) = change_of(db, id)?;
    let note = format!("{KEPT}{}", i18n::today());
    for name in CONTACT_FIELDS {
        if change.old[name] != change.new[name] {
            let old = change.old.get(name).cloned().unwrap_or_else(|| json!(""));
            LocalOverride::set(db, &organization.slug, name, &old, &note)?;
        }
    }
    forget_change(db, id)?;
    recompute(db)?;
    Ok(organization.name)
}

/// The Operator's overrides for one Organization as a record in the list format, ready to propose.
pub fn contribution(db: &Connection, organization: &Organization) -> rusqlite::Result<Value> {
    let mut record = Map::new();
    record.insert("slug".to_owned(), json!(organization.slug));
    record.insert("name".to_owned(), json!(organization.name));
    for row in LocalOverride::all(db, "WHERE organization_slug = ?1 ORDER BY field", [&organization.slug])? {
        if row.field == EXTRA_DOMAINS {
            record.insert(DOMAINS.to_owned(), organization.domains.clone()); // in a record they are plain domains
        } else if let Some(value) = row.value.filter(merge::has_value) {
            record.insert(row.field, value); // a cleared value cannot be expressed in a record
        }
    }
    Ok(Value::Object(record))
}

// --- What the page shows -----------------------------------------------------------------------

/// An override's note for this reader: Unlist's own are stored in English, the Operator's stay.
pub fn shown_note(note: &str) -> String {
    if let Some(date) = note.strip_prefix(KEPT).and_then(validation::parse_date) {
        let date = i18n::show(date, Style::Day);
        return tr_fmt("kept after a list update on {date}", &[("date", &date)]);
    }
    if let Some(slug) = note.strip_prefix(MOVED).filter(|slug| !slug.is_empty() && !slug.contains(char::is_whitespace))
    {
        return tr_fmt("moved from {slug}", &[("slug", &slug)]);
    }
    if note.is_empty() { String::new() } else { tr(note) }
}

/// Where a field comes from: list names stay, "local override" is said in the reader's language.
pub fn shown_source(source: &str) -> String {
    source.replace(LOCAL, &tr(LOCAL))
}

pub fn display(value: &Value) -> String {
    let plain = |value: &Value| value.as_str().map_or_else(|| value.to_string(), str::to_owned);
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(yes) => tr(if *yes { "yes" } else { "no" }),
        Value::Array(items) if items.iter().all(Value::is_string) => {
            items.iter().map(plain).collect::<Vec<_>>().join(", ")
        }
        // required-elements
        Value::Array(items) if items.iter().all(|item| item.get("desc").is_some()) => items
            .iter()
            .map(|item| {
                let optional = if item["optional"] == json!(true) { tr(" (optional)") } else { String::new() };
                plain(&item["desc"]) + &optional
            })
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

pub struct FieldRow {
    pub field: &'static str,
    pub value: String,
    pub source: String,
    /// (list name, value)
    pub conflicts: Vec<(String, String)>,
}

/// One row per field, `domains` second.
pub fn field_rows(organization: &Organization) -> Vec<FieldRow> {
    let row = |field: &'static str| FieldRow {
        field,
        value: display(&organization.field(field)),
        source: shown_source(organization.field_sources[field].as_str().unwrap_or_default()),
        conflicts: organization.conflicts[field]
            .as_array()
            .into_iter()
            .flatten()
            .map(|pair| (display(&pair[0]), display(&pair[1])))
            .collect(),
    };
    let mut rows: Vec<FieldRow> = FIELDS.iter().map(|(name, _)| row(name)).collect();
    rows.insert(1, row(DOMAINS));
    rows
}

/// (domain, the other Organization that claims it, the list that says so; None for a local override)
pub fn domain_conflicts(
    db: &Connection,
    organization: &Organization,
) -> rusqlite::Result<Vec<(String, Organization, Option<String>)>> {
    let mut claims = db.prepare(
        "SELECT d.domain, d.organization_id, l.name FROM organizations_domain d \
         LEFT JOIN organizations_organizationlist l ON l.id = d.source_id \
         WHERE d.organization_id != ?1 AND d.domain IN (SELECT value FROM json_each(?2)) ORDER BY d.domain, d.id",
    )?;
    let claims = claims.query_map(params![organization.id, organization.domains], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get(2)?))
    })?;
    claims.map(|claim| claim.and_then(|(domain, id, list)| Ok((domain, Organization::get(db, id)?, list)))).collect()
}
