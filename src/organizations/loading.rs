// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Loading Organization Lists into the database, and recomputing the merged Organizations.
//!
//! Nothing here runs on its own. Bundled lists load at start-up; subscribed lists are fetched
//! only when the Operator presses "Update lists" (spec section 4).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::{
    Error, has_case, in_use,
    merge::{self, CONTACT_FIELDS, DOMAINS, FIELDS, LOCAL, Merge, Merged},
    now, validation,
};
use crate::{
    db, domains, fetch,
    i18n::{self, Text, add_said, tr},
    model::{LocalOverride, Organization, OrganizationList, PendingContactChange, Record},
};

const BUNDLED: [(&str, &str, &str); 2] = [
    (
        "organizations.json",
        "Unlist official Organization List",
        include_str!("../../unlist/organizations/data/organizations.json"),
    ),
    ("jdm-domains.json", "JustDeleteMe domains", include_str!("../../unlist/organizations/data/jdm-domains.json")),
];
const AUTHORITIES: &str = include_str!("../../unlist/organizations/data/supervisory-authorities.json");
const USER_AGENT: &str = "Unlist (self-hosted; Organization List update requested by the Operator)";
const MAX_LIST_BYTES: u64 = 32 * 1024 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
// Lists come from strangers.
const MAX_RECORDS: usize = 50_000;
const MAX_RECORD_BYTES: usize = 64 * 1024;
const MAX_SLUG: usize = 200;
const MAX_NOTES: usize = 500;
const MAX_NOTE: usize = 300;
/// On the overrides Unlist makes itself for an Organization on no list. Stored and compared in English.
pub const STUB_NOTE: &str = "local stub";

fn said(sentence: impl Into<String>) -> Error {
    Error::Said(sentence.into()) // not translated: English, like all list file errors
}

/// Read a list file. A lone surrogate escape, which JSON allows and text does not, becomes a NUL
/// that validation refuses, so that it costs one record and not the whole file.
pub fn parse(bytes: &[u8]) -> Result<Value, Error> {
    let unit = |at: usize| {
        let hex = bytes.get(at..at + 6).filter(|hex| hex.starts_with(b"\\u"))?;
        u16::from_str_radix(std::str::from_utf8(&hex[2..]).ok()?, 16).ok()
    };
    let mut clean = bytes.to_vec();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' {
            at += 1;
            continue;
        }
        match unit(at) {
            Some(0xD800..=0xDBFF) if matches!(unit(at + 6), Some(0xDC00..=0xDFFF)) => at += 12,
            Some(0xD800..=0xDFFF) => {
                clean[at + 2..at + 6].copy_from_slice(b"0000");
                at += 6;
            }
            _ => at += 2,
        }
    }
    serde_json::from_slice(&clean).map_err(|error| said(error.to_string()))
}

fn normalized(record: &Value) -> Value {
    let mut record = record.clone();
    if let Some(list) = record.get_mut(DOMAINS) {
        let clean: BTreeSet<String> = merge::strings(Some(list)).filter_map(domains::normalize_domain).collect();
        *list = json!(clean);
    }
    record
}

fn short(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Load a parsed list file into the list with number `list`.
///
/// Invalid records are skipped with a note on the list, and their previous version (if any) is
/// kept. An error changes nothing: the file as a whole is unusable.
pub fn apply_list_document(db: &Connection, list: i64, document: &Value) -> Result<Vec<String>, Error> {
    let Some(entries) = document.get("records").and_then(Value::as_array) else {
        return Err(said("not an Organization List file (no records)"));
    };
    let header = document.get("header").unwrap_or(&Value::Null);
    let problems =
        if header.is_object() { validation::header_errors(header) } else { vec!["header missing".to_owned()] };
    if let Some(problem) = problems.first() {
        return Err(said(format!("invalid header: {}", short(problem, MAX_NOTE))));
    }
    let obsolete_entries = match document.get("obsolete") {
        None => &[][..],
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err(said("obsolete must be a list")),
    };
    if entries.len() + obsolete_entries.len() > MAX_RECORDS {
        return Err(said(format!("the list has more than {MAX_RECORDS} records")));
    }

    let previous: HashMap<String, (Value, bool)> = db
        .prepare("SELECT slug, data, obsolete FROM organizations_listrecord WHERE organization_list_id = ?1")?
        .query_map([list], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?
        .collect::<rusqlite::Result<_>>()?;
    let mut notes = Vec::new();
    let mut skipped = 0;
    let mut note = |text: String| match notes.len() < MAX_NOTES {
        true => notes.push(text),
        false => skipped += 1,
    };
    let (mut active, mut obsolete) = (Map::new(), Map::new());
    let active_entries = entries.iter().enumerate().map(|(index, entry)| ("record", index, entry));
    let gone = obsolete_entries.iter().enumerate().map(|(index, entry)| ("obsolete record", index, entry));
    for (kind, index, entry) in active_entries.chain(gone) {
        let slug = entry.get("slug").and_then(Value::as_str);
        let label = slug.map_or_else(|| format!("{kind} {}", index + 1), |slug| short(slug, MAX_SLUG));
        let mut errors = if !entry.is_object() {
            vec![format!("{kind} is not an object")]
        } else if entry.to_string().len() > MAX_RECORD_BYTES || slug.is_some_and(|s| s.len() > MAX_SLUG) {
            vec![format!("{kind} is too large")]
        } else if kind == "record" {
            validation::record_errors(entry)
        } else {
            validation::obsolete_errors(entry)
        };
        if let Some(error) = errors.drain(..).next() {
            let kept = slug.and_then(|slug| Some((slug, previous.get(slug)?)));
            let and = if kept.is_some() { "; previous version kept" } else { "" };
            note(format!("{label}: skipped ({}){and}", short(&error, MAX_NOTE)));
            if let Some((slug, (data, was_obsolete))) = kept {
                let target = if *was_obsolete { &mut obsolete } else { &mut active };
                target.insert(slug.to_owned(), data.clone());
            }
            continue;
        }
        let Some(slug) = slug else { continue };
        if active.contains_key(slug) || obsolete.contains_key(slug) {
            note(format!("{label}: skipped (slug appears twice)"));
            continue;
        }
        let target = if kind == "record" { &mut active } else { &mut obsolete };
        target.insert(slug.to_owned(), normalized(entry));
    }

    // A domain claimed by two records of the same list belongs to neither.
    let mut claimed: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (slug, record) in &active {
        for domain in merge::strings(record.get(DOMAINS)) {
            claimed.entry(domain).or_default().push(slug);
        }
    }
    let mut twice = HashSet::new();
    for (domain, mut slugs) in claimed {
        if slugs.len() > 1 {
            slugs.sort_unstable();
            note(format!("{domain}: claimed by {} in this list; ignored", short(&slugs.join(", "), MAX_NOTE)));
            twice.insert(domain.to_owned());
        }
    }
    if !twice.is_empty() {
        for record in active.values_mut() {
            if let Some(list) = record.get_mut(DOMAINS).and_then(Value::as_array_mut) {
                list.retain(|domain| domain.as_str().is_none_or(|d| !twice.contains(d)));
            }
        }
    }
    if skipped > 0 {
        notes.push(format!("... and {skipped} more"));
    }

    for slug in previous.keys().filter(|slug| !active.contains_key(*slug) && !obsolete.contains_key(*slug)) {
        db.prepare_cached("DELETE FROM organizations_listrecord WHERE organization_list_id = ?1 AND slug = ?2")?
            .execute(params![list, slug])?;
    }
    let mut wanted: BTreeMap<&str, (&Value, bool)> = active.iter().map(|(s, d)| (s.as_str(), (d, false))).collect();
    wanted.extend(obsolete.iter().map(|(s, d)| (s.as_str(), (d, true))));
    for (slug, (data, is_obsolete)) in wanted {
        if previous.get(slug).is_some_and(|(old, was)| old == data && *was == is_obsolete) {
            continue;
        }
        db.prepare_cached(
            "INSERT INTO organizations_listrecord (organization_list_id, slug, data, obsolete) \
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT (organization_list_id, slug) \
             DO UPDATE SET data = excluded.data, obsolete = excluded.obsolete",
        )?
        .execute(params![list, slug, data, is_obsolete])?;
    }

    let text = |key| header[key].as_str().unwrap_or_default();
    // A bundled list keeps the name Unlist gave it.
    db.execute(
        "UPDATE organizations_organizationlist SET licence = ?2, homepage = ?3, version = ?4, date = ?5, \
         name = CASE WHEN bundled AND name != '' THEN name ELSE ?6 END, \
         last_updated = ?7, notes = ?8, last_error = '' WHERE id = ?1",
        params![
            list,
            text("licence"),
            text("homepage"),
            text("version"),
            validation::parse_date(text("date")),
            short(text("name"), 200),
            now(),
            json!(notes),
        ],
    )?;
    Ok(notes)
}

fn set_last_error(db: &Connection, list: i64, format: &str, error: &str) -> rusqlite::Result<()> {
    let when = jiff::Timestamp::now().strftime(format).to_string();
    db.execute(
        "UPDATE organizations_organizationlist SET last_error = ?2 WHERE id = ?1",
        params![list, format!("{when}: {error}")],
    )?;
    Ok(())
}

fn add_list_row(db: &Connection, name: &str, url: &str, bundled_file: &str) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO organizations_organizationlist (name, url, position, licence, homepage, version, enabled, \
         bundled, bundled_file, notes, last_error) \
         SELECT ?1, ?2, COALESCE(MAX(position) + 1, 0), '', '', '', 1, ?3 != '', ?3, '[]', '' \
         FROM organizations_organizationlist",
        params![name, url, bundled_file],
    )?;
    Ok(db.last_insert_rowid())
}

/// Make sure the bundled lists and Supervisory Authorities are loaded. True if anything changed.
pub fn load_bundled_lists(db: &mut Connection, force: bool) -> Result<bool, Error> {
    let db = db::write(db)?;
    let mut changed = false;
    for (file, name, content) in BUNDLED {
        let document = parse(content.as_bytes())?;
        let found = OrganizationList::first(&db, "WHERE bundled AND bundled_file = ?1", [file])?;
        let list = match &found {
            Some(list) => list.id,
            None => add_list_row(&db, name, "", file)?,
        };
        let loaded = found.is_some_and(|list| list.version == document["header"]["version"].as_str().unwrap_or(""))
            && db.query_row(
                "SELECT EXISTS (SELECT 1 FROM organizations_listrecord WHERE organization_list_id = ?1)",
                [list],
                |row| row.get(0),
            )?;
        if force || !loaded {
            match apply_list_document(&db, list, &document) {
                Ok(_) => changed = true,
                Err(Error::Said(error)) => {
                    set_last_error(&db, list, "%Y-%m-%d", &error)?;
                    eprintln!("Unlist: bundled list {file} not loaded: {error}");
                }
                Err(error) => return Err(error),
            }
        }
    }
    load_supervisory_authorities(&db)?;
    let empty: bool =
        db.query_row("SELECT NOT EXISTS (SELECT 1 FROM organizations_organization)", [], |row| row.get(0))?;
    if changed || empty {
        recompute(&db)?;
        changed = true;
    }
    db.commit()?;
    Ok(changed)
}

pub fn load_supervisory_authorities(db: &Connection) -> Result<(), Error> {
    let document = parse(AUTHORITIES.as_bytes())?;
    let mut seen = Vec::new();
    for record in document["records"].as_array().into_iter().flatten() {
        let text = |key| record[key].as_str().unwrap_or_default();
        let list = |key| record.get(key).cloned().unwrap_or_else(|| json!([]));
        // Only what differs is written, so that a second start changes nothing.
        db.prepare_cached(
            "INSERT INTO organizations_supervisoryauthority (slug, name, countries, address, email, phone, \
             webform, web, complaint_language, preferred_channel, sources, comments) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
             ON CONFLICT (slug) DO UPDATE SET name = ?2, countries = ?3, address = ?4, email = ?5, phone = ?6, \
             webform = ?7, web = ?8, complaint_language = ?9, preferred_channel = ?10, sources = ?11, comments = ?12 \
             WHERE (name, countries, address, email, phone, webform, web, complaint_language, preferred_channel, \
             sources, comments) IS NOT (?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?
        .execute(params![
            text("slug"),
            text("name"),
            list("relevant-countries"),
            text("address"),
            text("email"),
            text("phone"),
            text("webform"),
            text("web"),
            text("complaint-language"),
            text("suggested-transport-medium"),
            list("sources"),
            list("comments"),
        ])?;
        seen.push(text("slug"));
    }
    db.execute(
        "DELETE FROM organizations_supervisoryauthority WHERE slug NOT IN (SELECT value FROM json_each(?1))",
        [json!(seen)],
    )?;
    Ok(())
}

// --- Merging what is stored --------------------------------------------------------------------

fn defaults_for(organization: &mut Organization, merged: &Merged) {
    for &(name, _) in FIELDS {
        organization.set_field(name, merged.values.get(name).unwrap_or(&Value::Null));
    }
    if organization.name.is_empty() {
        organization.name = merged.slug.clone();
    }
    if organization.quality.is_empty() {
        organization.quality = "verified".to_owned();
    }
    let mut sources = merged.sources.clone();
    if !merged.domains.is_empty() {
        let mut names: Vec<&str> = Vec::new();
        for name in merged.domain_sources.values().flatten() {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
        sources.insert(DOMAINS.to_owned(), json!(names.join(", ")));
    }
    organization.domains = json!(merged.domains);
    organization.field_sources = Value::Object(sources);
    organization.conflicts = Value::Object(merged.conflicts.clone());
    organization.aliases = json!(merged.aliases);
    organization.obsolete = false;
    organization.redirect_to.clear();
    organization.listed = true;
}

fn source_of(organization: &Organization, field: &str) -> Option<Value> {
    organization.field_sources.get(field).cloned()
}

fn set_source(organization: &mut Organization, field: &str, source: Option<Value>) {
    if let Some(sources) = organization.field_sources.as_object_mut() {
        match source {
            Some(source) => sources.insert(field.to_owned(), source),
            None => sources.shift_remove(field),
        };
    }
}

/// An Organization no list has any more, but the Operator has overrides for: keep what is known.
///
/// Only what the lists said stays; an override the Operator has removed since does not.
fn keep_unlisted(organization: &mut Organization, merged: &Merged, overrides: Option<&Map<String, Value>>) {
    let local = |source: Option<&Value>| source.is_some_and(|source| source == LOCAL);
    let replaced =
        overrides.is_some_and(|fields| fields.contains_key(DOMAINS)) || local(organization.field_sources.get(DOMAINS));
    for &(name, _) in FIELDS {
        if let Some(value) = merged.values.get(name).filter(|_| local(merged.sources.get(name)) && name != "quality") {
            organization.set_field(name, value);
        } else if local(organization.field_sources.get(name)) && name != "name" {
            organization.set_field(name, &Value::Null);
        }
    }
    let mut sources = organization.field_sources.as_object().cloned().unwrap_or_default();
    sources.retain(|_, source| source != LOCAL);
    sources.extend(merged.sources.keys().filter(|name| *name != "quality").map(|name| (name.clone(), json!(LOCAL))));
    let mut domains: BTreeSet<&str> = merged.domains.iter().map(String::as_str).collect();
    if replaced {
        sources.insert(DOMAINS.to_owned(), json!(LOCAL));
    } else {
        domains.extend(merge::strings(Some(&organization.domains)));
    }
    organization.domains = json!(domains);
    organization.field_sources = Value::Object(sources);
    organization.obsolete = false;
    organization.redirect_to.clear();
    organization.listed = false;
}

fn list_inputs(db: &Connection) -> rusqlite::Result<Vec<merge::ListInput>> {
    let mut records =
        db.prepare("SELECT slug, data, obsolete FROM organizations_listrecord WHERE organization_list_id = ?1")?;
    let mut inputs = Vec::new();
    for list in OrganizationList::all(db, "WHERE enabled ORDER BY position, id", [])? {
        let mut input = merge::ListInput { key: list.id, name: list.name, ..Default::default() };
        let mut rows = records.query([list.id])?;
        while let Some(row) = rows.next()? {
            let target = if row.get(2)? { &mut input.obsolete } else { &mut input.records };
            target.insert(row.get(0)?, row.get(1)?);
        }
        inputs.push(input);
    }
    Ok(inputs)
}

/// ({slug: {field: value}}, the stubs).
fn override_map(db: &Connection) -> rusqlite::Result<(Map<String, Value>, merge::Stubs)> {
    let (mut overrides, mut stubs) = (Map::new(), merge::Stubs::new());
    for row in LocalOverride::all(db, "ORDER BY id", [])? {
        if row.note == STUB_NOTE {
            stubs.entry(row.organization_slug.clone()).or_default().insert(row.field.clone());
        }
        if let Value::Object(fields) = overrides.entry(row.organization_slug).or_insert_with(|| json!({})) {
            fields.insert(row.field, row.value.unwrap_or_default());
        }
    }
    Ok((overrides, stubs))
}

fn contacts(organization: &Organization) -> Map<String, Value> {
    CONTACT_FIELDS.iter().map(|name| (name.to_string(), organization.field(name))).collect()
}

fn sources_of(merged: &Merged) -> Value {
    let of = |name: &&str| (name.to_string(), merged.sources.get(*name).cloned().unwrap_or_else(|| json!("")));
    Value::Object(CONTACT_FIELDS.iter().map(of).collect())
}

fn hold_change(db: &Connection, organization: i64, old: &Value, new: &Value, sources: &Value) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO organizations_pendingcontactchange (organization_id, old, new, new_sources, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (organization_id) \
         DO UPDATE SET old = excluded.old, new = excluded.new, new_sources = excluded.new_sources",
        params![organization, old, new, sources, now()],
    )?;
    Ok(())
}

fn drop_change(db: &Connection, organization: i64) -> rusqlite::Result<()> {
    db.prepare_cached("DELETE FROM organizations_pendingcontactchange WHERE organization_id = ?1")?
        .execute([organization])?;
    Ok(())
}

/// A Case is about to follow its Organization to another slug: a changed contact still waits for review.
fn hold_contact(db: &Connection, old: &Organization, new: &mut Organization, merged: &Merged) -> rusqlite::Result<()> {
    if !old.has_contact() || !has_case(db, old.id)? || has_case(db, new.id)? {
        return Ok(());
    }
    let held = |name: &str| merged.sources.get(name).is_none_or(|source| source != LOCAL);
    let after = contacts(new);
    let before: Map<String, Value> = CONTACT_FIELDS
        .iter()
        .map(|&name| (name.to_owned(), if held(name) { old.field(name) } else { new.field(name) }))
        .collect();
    if before == after {
        return Ok(());
    }
    for name in CONTACT_FIELDS.into_iter().filter(|name| held(name)) {
        new.set_field(name, &before[name]);
        set_source(new, name, source_of(old, name));
    }
    hold_change(db, new.id, &Value::Object(before), &Value::Object(after), &sources_of(merged))?;
    new.save(db)
}

/// A dated note on a Case, written once for each move. Changes nothing else.
fn note_move(
    db: &Connection,
    case: i64,
    state: &str,
    (from, to): (&str, &str),
    texts: &[Text],
) -> rusqlite::Result<()> {
    let noted: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM cases_caseevent WHERE case_id = ?1 AND kind = 'note' \
         AND json_extract(details, '$.moved_from') = ?2 AND json_extract(details, '$.moved_to') = ?3)",
        params![case, from, to],
        |row| row.get(0),
    )?;
    if noted {
        return Ok(());
    }
    let mut details = Map::new();
    for (key, value) in [("text", ""), ("state", state), ("moved_from", from), ("moved_to", to)] {
        details.insert(key.to_owned(), json!(value));
    }
    add_said(&mut details, texts);
    db.execute(
        "INSERT INTO cases_caseevent (kind, occurred_on, recorded_at, details, exception_text, case_id) \
         VALUES ('note', ?1, ?2, ?3, '', ?4)",
        params![i18n::today(), now(), Value::Object(details), case],
    )?;
    Ok(())
}

/// Cases follow the Organization, with their history and deadlines.
///
/// A Case keeps its events, cached deadline and drafts as they are; a dated note says where it
/// went. A Subject has at most one Case per Organization, so where they already have one at
/// `new` both stay, and a note on each names the other.
fn move_cases(db: &Connection, old: &Organization, new: &Organization) -> rusqlite::Result<()> {
    struct Moving {
        id: i64,
        reference: String,
        state: String,
        subject: i64,
        name: String,
    }
    let cases: Vec<Moving> = db
        .prepare(
            "SELECT c.id, c.reference, c.state, c.subject_id, s.name FROM cases_case c \
             JOIN subjects_subject s ON s.id = c.subject_id WHERE c.organization_id = ?1 \
             ORDER BY c.updated_at DESC, c.id DESC",
        )?
        .query_map([old.id], |row| {
            Ok(Moving {
                id: row.get(0)?,
                reference: row.get(1)?,
                state: row.get(2)?,
                subject: row.get(3)?,
                name: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let slugs = (old.slug.as_str(), new.slug.as_str());
    let named = |sentence: &str| Text::new(sentence).with("new", new.name.as_str()).with("new_slug", new.slug.as_str());
    for case in cases {
        let other: Option<(i64, String, String)> = db
            .query_row(
                "SELECT id, reference, state FROM cases_case WHERE subject_id = ?1 AND organization_id = ?2",
                params![case.subject, new.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((other, reference, state)) = other {
            let moved = named("The Organization Lists say that {old} ({old_slug}) moved to {new} ({new_slug}).")
                .with("old", old.name.as_str())
                .with("old_slug", old.slug.as_str());
            let stays = Text::new("This Case stays here, because {subject} already has Case {case} there.")
                .with("subject", case.name.as_str())
                .with("case", reference.as_str());
            note_move(db, case.id, &case.state, slugs, &[moved.clone(), stays])?;
            let separate = Text::new("Case {case} there stays separate.").with("case", case.reference.as_str());
            note_move(db, other, &state, slugs, &[moved, separate])?;
            continue;
        }
        db.execute(
            "UPDATE cases_case SET organization_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![case.id, new.id, now()],
        )?;
        let now_as = if old.name == new.name {
            named("The Organization Lists now have this Organization as {new} ({new_slug}).")
        } else {
            named("The Organization Lists now have this Organization as {new} ({new_slug}), formerly {old}.")
                .with("old", old.name.as_str())
        };
        let went =
            Text::new("The Case moved with its history and deadline. A new draft goes to the contact listed there.");
        note_move(db, case.id, &case.state, slugs, &[now_as, went])?;
    }
    Ok(())
}

/// Discoveries and sender assignments follow the Organization. Where the Subject has a discovery
/// at both, they become one: the counts add up, and the decision taken at either stays (pursued
/// before ignored before new).
fn move_discoveries(db: &Connection, old: i64, new: i64) -> rusqlite::Result<()> {
    // Strongest evidence first, as in the mail scanner.
    let rank = "CASE {} WHEN 'order_markup' THEN 0 WHEN 'transaction' THEN 1 WHEN 'account' THEN 2 \
                WHEN 'bulk' THEN 3 WHEN 'none' THEN 4 ELSE 5 END";
    let (theirs, mine) = (rank.replace("{}", "excluded.evidence"), rank.replace("{}", "mail_discovery.evidence"));
    let takes = format!(
        "({theirs} < {mine} OR ({theirs} = {mine} AND excluded.strongest_subject != '' \
         AND mail_discovery.strongest_subject = ''))"
    );
    let status = "CASE WHEN 'pursued' IN (mail_discovery.status, excluded.status) THEN 'pursued' \
                  WHEN 'ignored' IN (mail_discovery.status, excluded.status) THEN 'ignored' ELSE 'new' END";
    db.execute(
        &format!(
            "INSERT INTO mail_discovery (first_seen, last_seen, email_count, evidence, strongest_subject, status, \
             updated_at, organization_id, subject_id) \
             SELECT first_seen, last_seen, email_count, evidence, strongest_subject, status, ?3, ?2, subject_id \
             FROM mail_discovery WHERE organization_id = ?1 \
             ON CONFLICT (subject_id, organization_id) DO UPDATE SET \
             email_count = mail_discovery.email_count + excluded.email_count, \
             first_seen = COALESCE(MIN(mail_discovery.first_seen, excluded.first_seen), mail_discovery.first_seen, \
             excluded.first_seen), \
             last_seen = COALESCE(MAX(mail_discovery.last_seen, excluded.last_seen), mail_discovery.last_seen, \
             excluded.last_seen), \
             evidence = CASE WHEN {takes} THEN excluded.evidence ELSE mail_discovery.evidence END, \
             strongest_subject = CASE WHEN {takes} THEN excluded.strongest_subject \
             ELSE mail_discovery.strongest_subject END, \
             status = {status}, updated_at = excluded.updated_at"
        ),
        params![old, new, now()],
    )?;
    db.execute("DELETE FROM mail_discovery WHERE organization_id = ?1", [old])?;
    db.execute("UPDATE mail_unassignedsender SET organization_id = ?2 WHERE organization_id = ?1", [old, new])?;
    Ok(())
}

/// Move local overrides and everything else kept about an Organization to its new slug.
fn follow_moves(db: &Connection, result: &Merge) -> rusqlite::Result<()> {
    let moves: Vec<(&str, &str)> =
        result.moved.iter().filter_map(|(old, new)| Some((old.as_str(), new.as_str()?))).collect();
    for &(old, new) in &moves {
        let rows = LocalOverride::all(db, "WHERE organization_slug = ?1 ORDER BY field", [old])?;
        if rows.is_empty() {
            continue;
        }
        let current: HashMap<String, Value> = LocalOverride::all(db, "WHERE organization_slug = ?1", [new])?
            .into_iter()
            .map(|row| (row.field, row.value.unwrap_or_default()))
            .collect();
        for (field, value) in result.overrides.get(new).into_iter().flatten() {
            if current.get(field) != Some(value) {
                let kept = rows.iter().find(|row| row.field == *field && row.note != STUB_NOTE);
                let note = kept.map(|row| row.note.clone()).filter(|note| !note.is_empty());
                LocalOverride::set(db, new, field, value, &note.unwrap_or_else(|| format!("moved from {old}")))?;
            }
        }
        db.execute("DELETE FROM organizations_localoverride WHERE organization_slug = ?1", [old])?;
    }

    let used = in_use(db)?;
    for (from, to) in moves {
        let (Some(old), Some(mut new)) = (Organization::by_slug(db, from)?, Organization::by_slug(db, to)?) else {
            continue;
        };
        if !used.contains(&old.id) {
            continue;
        }
        // The same Organization under another slug, not a redirect.
        if !result.obsolete.iter().any(|entry| entry.slug == from)
            && let Some(merged) = result.get(to)
        {
            hold_contact(db, &old, &mut new, merged)?;
        }
        move_cases(db, &old, &new)?;
        move_discoveries(db, old.id, new.id)?;
        db.execute(
            "UPDATE breaches_breachassignment SET organization_id = ?2 WHERE organization_id = ?1",
            [old.id, new.id],
        )?;
        drop_change(db, old.id)?;
    }
    Ok(())
}

/// Recompute every Organization from the enabled lists and the local overrides.
///
/// What is kept about an Organization follows it when a list redirects it or its slug changes.
/// An Organization that is on no list any more stays while anything refers to it.
pub fn recompute(db: &Connection) -> Result<(), Error> {
    let (overrides, stubs) = override_map(db)?;
    let result = merge::merge(&list_inputs(db)?, &overrides, &stubs);
    let mut existing: HashMap<String, Organization> =
        Organization::all(db, "", [])?.into_iter().map(|o| (o.slug.clone(), o)).collect();
    let pending: HashMap<i64, PendingContactChange> =
        PendingContactChange::all(db, "", [])?.into_iter().map(|p| (p.organization_id, p)).collect();

    for merged in &result.organizations {
        let Some(before) = existing.remove(&merged.slug) else {
            let mut organization = Organization::blank(&merged.slug, "");
            defaults_for(&mut organization, merged);
            organization.save(db)?;
            continue;
        };
        let mut after = before.clone();
        if merged.local_only && !before.is_stub() && !before.obsolete {
            keep_unlisted(&mut after, merged, result.overrides.get(&merged.slug));
        } else {
            defaults_for(&mut after, merged);
            // Fields a list wants to change. The Operator's own overrides always apply at once.
            let held: Vec<&str> = CONTACT_FIELDS
                .into_iter()
                .filter(|name| before.field(name) != after.field(name))
                .filter(|name| merged.sources.get(*name).is_none_or(|source| source != LOCAL))
                .collect();
            let change = pending.get(&before.id);
            if !held.is_empty() && (change.is_some() || has_case(db, before.id)?) {
                // Keep the contact the Case was started with until the Operator accepts the change.
                let new = contacts(&after);
                let mut kept = new.clone();
                for &name in &held {
                    kept.insert(name.to_owned(), before.field(name));
                    after.set_field(name, &before.field(name));
                    set_source(&mut after, name, source_of(&before, name));
                }
                let (kept, new) = (Value::Object(kept), Value::Object(new));
                if change.is_none_or(|change| change.old != kept || change.new != new) {
                    hold_change(db, before.id, &kept, &new, &sources_of(merged))?;
                }
            } else if change.is_some() {
                drop_change(db, before.id)?;
            }
        }
        if after != before {
            after.save(db)?;
        }
    }

    for entry in &result.obsolete {
        let before = existing.remove(&entry.slug);
        let mut after = before.clone().unwrap_or_else(|| Organization::blank(&entry.slug, &entry.name));
        after.obsolete = true;
        after.redirect_to = entry.redirect_to.clone().unwrap_or_default();
        after.listed = true;
        if Some(&after) != before.as_ref() {
            after.save(db)?;
        }
    }

    follow_moves(db, &result)?;

    // What is left of `existing` is on no list and has no override.
    let used = in_use(db)?;
    for organization in existing.into_values() {
        if !used.contains(&organization.id) {
            drop_change(db, organization.id)?;
            db.execute("DELETE FROM organizations_domain WHERE organization_id = ?1", [organization.id])?;
            db.execute("DELETE FROM organizations_organization WHERE id = ?1", [organization.id])?;
        } else if organization.listed {
            db.execute("UPDATE organizations_organization SET listed = 0 WHERE id = ?1", [organization.id])?;
        }
    }

    db.execute("DELETE FROM organizations_domain", [])?;
    let mut claim = db.prepare(
        "INSERT INTO organizations_domain (domain, source_id, organization_id) \
         SELECT ?1, ?2, id FROM organizations_organization WHERE slug = ?3",
    )?;
    for c in &result.claims {
        claim.execute(params![c.domain, c.source, c.slug])?;
    }
    Ok(())
}

// --- The Operator's lists ----------------------------------------------------------------------

/// Store what fetching a subscribed list gave: load and merge it, or note on the list why not.
/// Loading and merging succeed or fail together, so a list whose records cannot be merged never
/// stays behind to break every later recompute.
pub fn store_fetched(db: &mut Connection, list: i64, fetched: Result<Vec<u8>, String>) -> rusqlite::Result<bool> {
    let loaded = fetched.map_err(Error::Said).and_then(|body| {
        let document = parse(&body)?;
        let db = db::write(db)?;
        apply_list_document(&db, list, &document)?;
        recompute(&db)?;
        db.commit()?;
        Ok(())
    });
    match loaded {
        Ok(()) => Ok(true),
        Err(error) => {
            set_last_error(db, list, "%Y-%m-%d %H:%M", &error.to_string())?;
            Ok(false)
        }
    }
}

/// Fetch, load and merge one subscribed list. Only the Operator's buttons call this.
pub fn update_list(db: &mut Connection, list: i64) -> rusqlite::Result<bool> {
    let url = OrganizationList::get(db, list)?.url;
    let fetched = fetch::get(&url, USER_AGENT, MAX_LIST_BYTES, FETCH_TIMEOUT).map_err(|error| error.to_string());
    store_fetched(db, list, fetched)
}

/// The "Update lists" button: every enabled subscribed list, and whether it worked.
///
/// Bundled lists are not fetched; they change only with a new Unlist release.
pub fn update_lists(db: &mut Connection) -> rusqlite::Result<Vec<(i64, bool)>> {
    let lists = OrganizationList::all(db, "WHERE enabled AND NOT bundled AND url != '' ORDER BY position, id", [])?;
    lists.into_iter().map(|list| Ok((list.id, update_list(db, list.id)?))).collect()
}

/// Subscribe to a list by its address, lowest in priority. The caller then fetches it once.
pub fn subscribe(db: &mut Connection, url: &str) -> Result<i64, Error> {
    let url = url.trim();
    if url.len() > 500 || !validation::is_web_address(url) {
        return Err(Error::Said(tr("Enter an http or https address.")));
    }
    let db = db::write(db)?;
    if OrganizationList::first(&db, "WHERE url = ?1", [url])?.is_some() {
        return Err(Error::Said(tr("That list is already subscribed.")));
    }
    let list = add_list_row(&db, &short(url, 200), url, "")?;
    db.commit()?;
    Ok(list)
}

/// Subscribe to a list and fetch it once, as the Operator asked.
pub fn add_list(db: &mut Connection, url: &str) -> Result<i64, Error> {
    let list = subscribe(db, url)?;
    update_list(db, list)?;
    Ok(list)
}

/// Bundled lists can be disabled, not removed.
pub fn remove_list(db: &Connection, list: i64) -> Result<(), Error> {
    if OrganizationList::get(db, list)?.bundled {
        return Err(said("bundled lists can be disabled, not removed"));
    }
    for table in ["organizations_domain WHERE source_id", "organizations_listrecord WHERE organization_list_id"] {
        db.execute(&format!("DELETE FROM {table} = ?1"), [list])?;
    }
    db.execute("DELETE FROM organizations_organizationlist WHERE id = ?1", [list])?;
    recompute(db)
}

/// Move a list one place up (higher priority) or down.
pub fn move_list(db: &Connection, list: i64, up: bool) -> Result<(), Error> {
    let mut ordered = OrganizationList::all(db, "ORDER BY position, id", [])?;
    let Some(index) = ordered.iter().position(|item| item.id == list) else { return Ok(()) };
    let other = if up { index.checked_sub(1) } else { Some(index + 1) };
    if let Some(other) = other.filter(|&other| other < ordered.len()) {
        ordered.swap(index, other);
    }
    for (position, item) in ordered.iter().enumerate() {
        db.execute(
            "UPDATE organizations_organizationlist SET position = ?2 WHERE id = ?1",
            [item.id, position as i64],
        )?;
    }
    recompute(db)
}

pub fn set_list_enabled(db: &Connection, list: i64, enabled: bool) -> Result<(), Error> {
    db.execute("UPDATE organizations_organizationlist SET enabled = ?2 WHERE id = ?1", params![list, enabled])?;
    recompute(db)
}
