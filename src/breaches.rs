// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The Have I Been Pwned breach catalogue (spec section 10; breach data is CC BY 4.0), which
//! breaches belong to which Organization, and when one fell against a Subject's mail history.
//!
//! Nothing here sends anything about a Subject. The one request is a plain GET of the free,
//! keyless catalogue, made only from `update`, which only the "Update breach list" button calls.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    time::Duration,
};

use jiff::{Timestamp, civil::Date, tz::TimeZone};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::{
    db, domains, fetch,
    i18n::{tr, tr_fmt},
    model::{Breach, Case, Discovery, Organization, Record},
    organizations::{self, Error, like, validation::parse_date},
};

const BUNDLED: &str = include_str!("../unlist/breaches/data/hibp-breaches.json");
pub const SOURCE_URL: &str = "https://haveibeenpwned.com/api/v3/breaches";
const USER_AGENT: &str = "Unlist (+https://github.com/Hjiaky/Unlist)";
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BYTES: u64 = 20 * 1024 * 1024;
const MAX_RECORDS: usize = 100_000;
const MAX_CLASSES: usize = 200;

/// Where the loaded breaches came from.
#[derive(Debug)]
pub struct Catalogue {
    pub source: String,
    pub fetched_at: Timestamp,
    pub count: i64,
    /// False once the Operator pressed "Update breach list".
    pub bundled: bool,
}

pub fn catalogue(db: &Connection) -> rusqlite::Result<Option<Catalogue>> {
    db.query_row("SELECT source, fetched_at, count, bundled FROM breaches_breachcatalogue WHERE id = 1", [], |row| {
        Ok(Catalogue { source: row.get(0)?, fetched_at: row.get(1)?, count: row.get(2)?, bundled: row.get(3)? })
    })
    .optional()
}

impl Breach {
    /// Spam lists, malware and fabricated entries are never matched to an Organization.
    pub fn excluded(&self) -> bool {
        self.is_spam_list || self.is_malware || self.is_fabricated
    }

    /// The description as plain text: tags removed, the common entities decoded. Templates escape it again.
    pub fn plain_description(&self) -> String {
        plain(&self.description)
    }
}

// One pass each over text from outside.
fn plain(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        let tag = rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!');
        match tag.then(|| tag_end(rest)).flatten() {
            Some(end) => rest = &rest[end..],
            None if tag => rest = "", // a tag that never ends
            None => {
                text.push('<');
                rest = &rest[1..];
            }
        }
    }
    text.push_str(rest);
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // No entity name below is longer than this.
        let end = rest.bytes().take(12).position(|b| b == b';');
        match end.and_then(|end| Some((entity(&rest[1..end])?, end))) {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// Where the tag that starts here ends: the first `>` outside quotes.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    let mut before = ' ';
    for (at, c) in tag.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '>' => return Some(at + 1),
            None if (c == '"' || c == '\'') && before == '=' => quote = Some(c),
            None => {}
        }
        before = c;
    }
    None
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| *c != '\0');
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "ndash" => '–',
        "mdash" => '—',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "hellip" => '…',
        "euro" => '€',
        "pound" => '£',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        _ => return None,
    })
}

fn cut(value: &Value, limit: usize) -> String {
    value.as_str().unwrap_or_default().chars().take(limit).collect()
}

/// One catalogue record (HIBP spelling in, ours out). None if it has no Name.
pub fn breach_of(record: &Value) -> Option<Breach> {
    let name = record["Name"].as_str().filter(|name| !name.is_empty())?;
    let title = cut(&record["Title"], 300);
    let added = record["AddedDate"].as_str().and_then(|text| {
        text.parse::<Timestamp>().ok().or_else(|| {
            let local: jiff::civil::DateTime = text.parse().ok()?;
            Some(local.to_zoned_datetime(TimeZone::UTC).ok()?.timestamp())
        })
    });
    let flag = |key| record[key] == json!(true);
    let classes: Vec<String> = record["DataClasses"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|class| class.is_string())
        .take(MAX_CLASSES)
        .map(|class| cut(class, 200))
        .collect();
    Some(Breach {
        id: 0,
        name: name.chars().take(200).collect(),
        title: if title.is_empty() { name.chars().take(300).collect() } else { title },
        domain: cut(&record["Domain"], 253).trim().to_lowercase(),
        breach_date: record["BreachDate"].as_str().and_then(parse_date),
        added_date: added,
        data_classes: json!(classes),
        is_verified: flag("IsVerified"),
        is_spam_list: flag("IsSpamList"),
        is_malware: flag("IsMalware"),
        is_fabricated: flag("IsFabricated"),
        is_sensitive: flag("IsSensitive"),
        attribution: cut(&record["Attribution"], 500),
        description: record["Description"].as_str().unwrap_or_default().to_owned(),
    })
}

/// Make the Breach table match `records` (a list of catalogue objects). Returns the count.
///
/// Breaches missing from a newer catalogue are removed; hand assignments are keyed by name and
/// stay. Refuses, changing nothing, when there is nothing usable.
pub fn store(
    db: &Connection,
    records: &[Value],
    source: &str,
    fetched_at: Timestamp,
    bundled: bool,
) -> Result<usize, Error> {
    let parsed: HashMap<String, Breach> = match records.len() <= MAX_RECORDS {
        true => records.iter().filter_map(breach_of).map(|breach| (breach.name.clone(), breach)).collect(),
        false => HashMap::new(),
    };
    if parsed.is_empty() {
        return Err(Error::Said(tr("The catalogue holds no breaches.")));
    }
    let existing: HashMap<String, Breach> =
        Breach::all(db, "", [])?.into_iter().map(|breach| (breach.name.clone(), breach)).collect();
    // In the catalogue's order, each name once: the row numbers do not depend on chance.
    let mut names = HashSet::new();
    for name in records.iter().filter_map(breach_of).map(|breach| breach.name) {
        let Some(breach) = parsed.get(&name).filter(|_| names.insert(name.clone())) else { continue };
        let old = existing.get(&name);
        if old.is_some_and(|old| Breach { id: 0, ..old.clone() } == *breach) {
            continue;
        }
        db.prepare_cached(
            "INSERT INTO breaches_breach (name, title, domain, breach_date, added_date, data_classes, is_verified, \
             is_spam_list, is_malware, is_fabricated, is_sensitive, attribution, description) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
             ON CONFLICT (name) DO UPDATE SET title = ?2, domain = ?3, breach_date = ?4, added_date = ?5, \
             data_classes = ?6, is_verified = ?7, is_spam_list = ?8, is_malware = ?9, is_fabricated = ?10, \
             is_sensitive = ?11, attribution = ?12, description = ?13",
        )?
        .execute(params![
            breach.name,
            breach.title,
            breach.domain,
            breach.breach_date,
            breach.added_date,
            breach.data_classes,
            breach.is_verified,
            breach.is_spam_list,
            breach.is_malware,
            breach.is_fabricated,
            breach.is_sensitive,
            breach.attribution,
            breach.description,
        ])?;
    }
    for name in existing.keys().filter(|name| !parsed.contains_key(*name)) {
        db.execute("DELETE FROM breaches_breach WHERE name = ?1", [name])?;
    }
    db.execute(
        "INSERT INTO breaches_breachcatalogue (id, source, fetched_at, count, bundled) VALUES (1, ?1, ?2, ?3, ?4) \
         ON CONFLICT (id) DO UPDATE SET source = ?1, fetched_at = ?2, count = ?3, bundled = ?4",
        params![source, fetched_at, parsed.len() as i64, bundled],
    )?;
    Ok(parsed.len())
}

/// Load the bundled snapshot. Returns the count, or None if it (or a newer one) is there.
pub fn load_bundled(db: &mut Connection, force: bool) -> Result<Option<usize>, Error> {
    let document: Value = serde_json::from_str(BUNDLED).map_err(|error| Error::Said(error.to_string()))?;
    let fetched = document["fetched"].as_str().and_then(parse_date);
    let fetched_at = fetched
        .and_then(|day| day.to_zoned_datetime(TimeZone::UTC).ok())
        .ok_or_else(|| Error::Said("the bundled breach list has no date".to_owned()))?
        .timestamp();
    let source = document["source"].as_str().unwrap_or_default();
    let db = db::write(db)?;
    if let Some(current) = catalogue(&db)?.filter(|_| !force) {
        let rows: i64 = db.query_row("SELECT COUNT(*) FROM breaches_breach", [], |row| row.get(0))?;
        let same = current.bundled && current.source == source && current.fetched_at == fetched_at;
        // The Operator's newer list stays until a release brings a newer one.
        if same && current.count == rows || !current.bundled && current.fetched_at >= fetched_at {
            return Ok(None);
        }
    }
    let records = document["breaches"].as_array().map(Vec::as_slice).unwrap_or_default();
    let count = store(&db, records, source, fetched_at, true)?;
    db.commit()?;
    Ok(Some(count))
}

/// Store what fetching the catalogue gave. Anything wrong changes nothing.
pub fn store_fetched(db: &mut Connection, fetched: Result<Vec<u8>, fetch::Error>) -> Result<usize, Error> {
    let body = fetched.map_err(|error| {
        Error::Said(match error {
            fetch::Error::TooLarge(_) => tr("The answer from Have I Been Pwned was too large; nothing was changed."),
            fetch::Error::Failed(why) => tr_fmt("Could not reach Have I Been Pwned: {error}", &[("error", &why)]),
        })
    })?;
    let Ok(Value::Array(records)) = serde_json::from_slice(&body) else {
        return Err(Error::Said(tr("Have I Been Pwned did not return a catalogue; nothing was changed.")));
    };
    let db = db::write(db)?;
    let count = store(&db, &records, SOURCE_URL, organizations::now(), false)?;
    db.commit()?;
    Ok(count)
}

/// Fetch the free catalogue from Have I Been Pwned and store it. Only the Update button calls this.
pub fn update(db: &mut Connection) -> Result<usize, Error> {
    let fetched = fetch::get(SOURCE_URL, USER_AGENT, MAX_BYTES, TIMEOUT);
    store_fetched(db, fetched)
}

// --- Matching ------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Timing {
    While,
    Before,
    After,
    Unknown,
}

pub const NOT_A_CLAIM: &str = "This does not mean the Subject's own address was in the breach. Unlist never checks \
    an address; it only shows breaches at Organizations that hold or held the Subject's data.";

impl Timing {
    pub fn key(self) -> &'static str {
        match self {
            Self::While => "while",
            Self::Before => "before",
            Self::After => "after",
            Self::Unknown => "unknown",
        }
    }

    pub fn text(self) -> String {
        tr(match self {
            Self::While => "While the Subject was known to them",
            Self::Before => "Before the Subject was known to them",
            Self::After => "After the Subject was last seen there",
            Self::Unknown => "Cannot compare: no breach date or no mail dates",
        })
    }
}

/// Where the breach date falls within first_seen..last_seen (by day, in UTC).
pub fn timing(breach_date: Option<Date>, first_seen: Option<Timestamp>, last_seen: Option<Timestamp>) -> Timing {
    let day = |moment: Timestamp| moment.to_zoned_datetime(TimeZone::UTC).date();
    match breach_date {
        Some(_) if first_seen.is_none() && last_seen.is_none() => Timing::Unknown,
        Some(date) if first_seen.is_some_and(|first| date < day(first)) => Timing::Before,
        Some(date) if last_seen.is_some_and(|last| date > day(last)) => Timing::After,
        Some(_) => Timing::While,
        None => Timing::Unknown,
    }
}

const USABLE: &str = "NOT is_spam_list AND NOT is_malware AND NOT is_fabricated";

/// Breaches that may be matched: not spam lists, malware or fabricated.
pub fn usable_breaches(db: &Connection) -> rusqlite::Result<Vec<Breach>> {
    Breach::all(db, &format!("WHERE {USABLE} ORDER BY title, name"), [])
}

/// The Organization a breach was assigned to by hand.
pub fn assigned_to(db: &Connection, breach: &str) -> rusqlite::Result<Option<Organization>> {
    Organization::first(
        db,
        "WHERE id = (SELECT organization_id FROM breaches_breachassignment WHERE breach_name = ?1)",
        [breach],
    )
}

/// The Organization a breach belongs to: a hand assignment, else its domain. None if neither.
pub fn organization_for(db: &Connection, breach: &Breach) -> rusqlite::Result<Option<Organization>> {
    if breach.excluded() {
        return Ok(None);
    }
    match assigned_to(db, &breach.name)? {
        Some(organization) => Ok(Some(organization)),
        None => organizations::by_domain(db, &breach.domain),
    }
}

fn assignments(db: &Connection) -> rusqlite::Result<HashMap<String, i64>> {
    db.prepare("SELECT breach_name, organization_id FROM breaches_breachassignment")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// {organization id: its breaches} for these Organizations.
pub fn breaches_for_organizations(db: &Connection, wanted: &[i64]) -> rusqlite::Result<HashMap<i64, Vec<Breach>>> {
    let mut found: HashMap<i64, Vec<Breach>> = wanted.iter().map(|&id| (id, Vec::new())).collect();
    if found.is_empty() {
        return Ok(found);
    }
    // A hand assignment wins over the domain, so a breach assigned elsewhere is not looked up.
    let assigned = assignments(db)?;
    // Only breaches whose registrable domain some wanted Organization claims need the full lookup.
    let claimed: HashSet<String> = db
        .prepare("SELECT domain FROM organizations_domain WHERE organization_id IN (SELECT value FROM json_each(?1))")?
        .query_map([json!(wanted)], |row| row.get::<_, String>(0))?
        .filter_map(|domain| domain.map(|d| domains::registrable_domain(&d)).transpose())
        .collect::<rusqlite::Result<_>>()?;
    for breach in usable_breaches(db)? {
        let owner = match assigned.get(&breach.name) {
            Some(&id) => Some(id),
            None if domains::registrable_domain(&breach.domain).is_some_and(|d| claimed.contains(&d)) => {
                organizations::by_domain(db, &breach.domain)?.map(|organization| organization.id)
            }
            None => None,
        };
        if let Some(list) = owner.and_then(|id| found.get_mut(&id)) {
            list.push(breach);
        }
    }
    Ok(found)
}

pub struct Row {
    pub breach: Breach,
    pub organization: Organization,
    pub case: Option<Case>,
    pub timing: Timing,
}

/// One row per (Organization, breach) for the Organizations the Subject deals with, ordered by
/// Organization name, then newest breach first.
pub fn rows_for_subject(db: &Connection, subject: i64) -> rusqlite::Result<Vec<Row>> {
    let discoveries = Discovery::all(db, "WHERE subject_id = ?1", [subject])?;
    let cases = Case::all(db, "WHERE subject_id = ?1", [subject])?;
    let organizations = Organization::all(
        db,
        "WHERE id IN (SELECT organization_id FROM mail_discovery WHERE subject_id = ?1 \
         UNION SELECT organization_id FROM cases_case WHERE subject_id = ?1)",
        [subject],
    )?;
    let ids: Vec<i64> = organizations.iter().map(|o| o.id).collect();
    let mut breaches = breaches_for_organizations(db, &ids)?;
    let mut ordered = organizations;
    ordered.sort_by_cached_key(|o| (o.name.to_lowercase(), o.id));
    let mut rows = Vec::new();
    for organization in ordered {
        let discovery = discoveries.iter().find(|d| d.organization_id == organization.id);
        let mut list = breaches.remove(&organization.id).unwrap_or_default();
        list.sort_by_key(|breach| Reverse(breach.breach_date));
        for breach in list {
            rows.push(Row {
                timing: timing(
                    breach.breach_date,
                    discovery.and_then(|d| d.first_seen),
                    discovery.and_then(|d| d.last_seen),
                ),
                case: cases.iter().find(|c| c.organization_id == organization.id).cloned(),
                organization: organization.clone(),
                breach,
            });
        }
    }
    Ok(rows)
}

// --- Assigning by hand ---------------------------------------------------------------------------

/// A page of the breaches without a domain, which no Organization can claim by domain, and how many there are.
pub fn without_domain(db: &Connection, query: &str, limit: i64, offset: i64) -> rusqlite::Result<(Vec<Breach>, i64)> {
    let query = query.trim();
    let found = format!(
        "WHERE {USABLE} AND domain = '' AND (?1 = '' OR title LIKE ?2 ESCAPE '\\' OR name LIKE ?2 ESCAPE '\\')"
    );
    let count =
        db.query_row(&format!("SELECT COUNT(*) FROM breaches_breach {found}"), params![query, like(query)], |row| {
            row.get(0)
        })?;
    let which = format!("{found} ORDER BY title, name LIMIT ?3 OFFSET ?4");
    Ok((Breach::all(db, &which, params![query, like(query), limit, offset])?, count))
}

/// Organizations to assign a breach to, by name, slug or domain. None for an empty search.
pub fn search_organizations(db: &Connection, query: &str, limit: i64) -> rusqlite::Result<Vec<Organization>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    Organization::all(
        db,
        "WHERE NOT obsolete AND (name LIKE ?1 ESCAPE '\\' OR slug LIKE ?1 ESCAPE '\\' OR domains LIKE ?1 ESCAPE '\\') \
         ORDER BY name LIMIT ?2",
        params![like(query), limit],
    )
}

/// Assign a breach to an Organization; returns what to say. Expects the caller's `db::write`.
pub fn assign(db: &Connection, breach: &Breach, slug: &str) -> Result<String, Error> {
    if breach.excluded() {
        return Err(Error::Said(tr("Spam lists, malware and fabricated breaches are never matched.")));
    }
    let organization = Organization::first(db, "WHERE slug = ?1 AND NOT obsolete", [slug])?
        .ok_or_else(|| Error::Said(tr("Choose an Organization.")))?;
    db.execute(
        "INSERT INTO breaches_breachassignment (breach_name, organization_id, created_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT (breach_name) DO UPDATE SET organization_id = excluded.organization_id",
        params![breach.name, organization.id, organizations::now()],
    )?;
    let done = "{title} is now assigned to {organization}.";
    Ok(tr_fmt(done, &[("title", &breach.title), ("organization", &organization.name)]))
}

pub fn unassign(db: &Connection, breach: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM breaches_breachassignment WHERE breach_name = ?1", [breach])?;
    Ok(())
}
