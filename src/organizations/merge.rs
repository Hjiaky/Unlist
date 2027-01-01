// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Merging Organization Lists into Organizations (spec section 4, "Organization List").
//!
//! Pure functions, no database:
//!
//! - The Operator orders the lists. Per field, the highest list with a value wins, and a
//!   local override beats every list. Two lists with different values for a field are a
//!   conflict, recorded for the Organization page.
//! - Domains are the exception: an Organization's domains are the union of every list's
//!   domains for it (a domain-only list such as JustDeleteMe adds domains to records it
//!   shares a slug with). A local override of `domains` replaces the union; local
//!   `extra-domains` are added to it, so later list updates still count.
//! - Records are matched by slug, or, when slugs differ, by a shared domain. One Organization
//!   takes at most one record from each list.
//! - A domain claimed by two Organizations matches neither, until a local override settles
//!   it: the Organization whose overridden `domains` names it wins.
//! - Obsolete records redirect: a record whose slug a list marks obsolete joins the
//!   redirect target, and so do its local overrides. The target's own overrides win, and
//!   domains the old record had are added to the target's, never put in their place.
//! - A local stub (made from mail, its domain not edited since) joins the one Organization
//!   that a list gives its domain to.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Map, Value, json};

/// Stored in English, translated where shown.
pub const LOCAL: &str = "local override";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Text,
    List,
    Json,
    Bool,
    Int,
    Date,
}

/// The list-format fields, in the order they are shown. `domains` is handled separately.
pub const FIELDS: &[(&str, Kind)] = &[
    ("name", Kind::Text),
    ("runs", Kind::List),
    ("relevant-countries", Kind::List),
    ("categories", Kind::List),
    ("address", Kind::Text),
    ("phone", Kind::Text),
    ("email", Kind::Text),
    ("webform", Kind::Text),
    ("web", Kind::Text),
    ("suggested-transport-medium", Kind::Text),
    ("required-elements", Kind::Json),
    ("needs-id-document", Kind::Bool),
    ("request-language", Kind::Text),
    ("comments", Kind::List),
    ("notes", Kind::List),
    ("sources", Kind::List),
    ("quality", Kind::Text),
    ("supervisory-authority", Kind::Text),
    ("broker", Kind::Bool),
    ("recognises-by", Kind::List),
    ("recheck-default", Kind::Int),
    ("last-checked", Kind::Date),
];
pub const DOMAINS: &str = "domains";
/// Local only: added to the domains the lists give.
pub const EXTRA_DOMAINS: &str = "extra-domains";
pub const CONTACT_FIELDS: [&str; 3] = ["email", "address", "webform"];
pub const MAX_REDIRECTS: usize = 20;

pub fn kind(field: &str) -> Option<Kind> {
    FIELDS.iter().find(|(name, _)| *name == field).map(|(_, kind)| *kind)
}

/// Every field a local override can set.
pub fn overridable() -> impl Iterator<Item = &'static str> {
    FIELDS.iter().map(|(name, _)| *name).chain([DOMAINS, EXTRA_DOMAINS])
}

pub fn has_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
        _ => true,
    }
}

/// The texts of a list value; nothing else is in it.
pub fn strings(value: Option<&Value>) -> impl Iterator<Item = &str> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
}

/// Stub slug -> the names of its overrides that Unlist made and the Operator never changed.
pub type Stubs = BTreeMap<String, BTreeSet<String>>;

/// One enabled list, in the Operator's order (first = highest).
#[derive(Debug, Default)]
pub struct ListInput {
    pub key: i64,
    pub name: String,
    /// slug -> record (list format)
    pub records: BTreeMap<String, Value>,
    /// slug -> {"name", "reason", "redirect-to"}
    pub obsolete: BTreeMap<String, Value>,
}

#[derive(Debug, Default)]
pub struct Merged {
    pub slug: String,
    /// list-format field -> value
    pub values: Map<String, Value>,
    /// field -> list name or `LOCAL`
    pub sources: Map<String, Value>,
    /// field -> [[list name, value], ...] (every list with a value)
    pub conflicts: Map<String, Value>,
    pub domains: Vec<String>,
    pub domain_sources: BTreeMap<String, Vec<String>>,
    /// list index -> record slug
    pub members: BTreeMap<usize, String>,
    /// Other slugs this Organization goes by.
    pub aliases: Vec<String>,
    pub local_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Claim {
    pub domain: String,
    /// The list, or None for a local override.
    pub source: Option<i64>,
    pub slug: String,
}

#[derive(Debug)]
pub struct Obsolete {
    pub slug: String,
    pub name: String,
    pub redirect_to: Option<String>,
}

#[derive(Debug, Default)]
pub struct Merge {
    /// In the order they were made.
    pub organizations: Vec<Merged>,
    index: HashMap<String, usize>,
    pub obsolete: Vec<Obsolete>,
    pub claims: Vec<Claim>,
    /// domain -> owning Organization slug, or None while conflicted
    pub owners: BTreeMap<String, Option<String>>,
    /// domain -> claiming slugs
    pub domain_conflicts: BTreeMap<String, Vec<String>>,
    /// A slug that is no Organization of its own any more -> the slug it goes by now.
    pub moved: Map<String, Value>,
    /// Organization slug -> {field: value}, as applied.
    pub overrides: BTreeMap<String, Map<String, Value>>,
}

impl Merge {
    pub fn get(&self, slug: &str) -> Option<&Merged> {
        self.index.get(slug).map(|&at| &self.organizations[at])
    }

    fn add(&mut self, slug: &str, local_only: bool) {
        self.index.insert(slug.to_owned(), self.organizations.len());
        self.organizations.push(Merged { slug: slug.to_owned(), local_only, ..Merged::default() });
    }
}

/// {domain: owner slug or None}. Local claims settle a conflict; otherwise one claimant must remain.
pub fn domain_owners<'a>(
    claims: impl IntoIterator<Item = (&'a str, Option<i64>, &'a str)>,
) -> BTreeMap<String, Option<String>> {
    let mut claimants: BTreeMap<&str, (BTreeSet<&str>, BTreeSet<&str>)> = BTreeMap::new();
    for (domain, source, slug) in claims {
        let (all, local) = claimants.entry(domain).or_default();
        all.insert(slug);
        if source.is_none() {
            local.insert(slug);
        }
    }
    let only = |slugs: &BTreeSet<&str>| slugs.first().filter(|_| slugs.len() == 1).map(|s| s.to_string());
    claimants
        .into_iter()
        .map(|(domain, (all, local))| (domain.to_owned(), only(&local).or_else(|| only(&all))))
        .collect()
}

type Redirects = BTreeMap<String, (String, Option<String>)>;

/// {obsolete slug: (name, target or None)}. A list marking a slug obsolete is ignored when
/// a higher list still has the slug as an active record.
fn redirects(lists: &[ListInput]) -> Redirects {
    let mut rank = HashMap::new();
    for (index, list) in lists.iter().enumerate() {
        for slug in list.records.keys() {
            rank.entry(slug.as_str()).or_insert(index);
        }
    }
    let mut found = Redirects::new();
    for (index, list) in lists.iter().enumerate() {
        for (slug, entry) in &list.obsolete {
            if found.contains_key(slug) || rank.get(slug.as_str()).is_some_and(|&at| at < index) {
                continue;
            }
            let text = |key| entry.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned);
            found.insert(slug.clone(), (text("name").unwrap_or_else(|| slug.clone()), text("redirect-to")));
        }
    }
    found
}

/// Follow redirects to an active slug. Returns (final slug or None, was redirected).
fn resolve(slug: &str, redirects: &Redirects) -> (Option<String>, bool) {
    let mut seen = HashSet::new();
    let mut current = slug;
    while let Some((_, target)) = redirects.get(current) {
        if seen.len() > MAX_REDIRECTS || !seen.insert(current) {
            return (None, true);
        }
        match target {
            Some(target) => current = target,
            None => return (None, true),
        }
    }
    (Some(current.to_owned()), current != slug)
}

/// Add the overrides `values` of another slug to `target`; what `target` has already wins.
fn join_overrides(target: &mut Map<String, Value>, values: Map<String, Value>, redirected: bool) {
    let mut extra: BTreeSet<String> = strings(target.get(EXTRA_DOMAINS)).map(str::to_owned).collect();
    for (name, value) in values {
        // A redirect is another legal entity: its domains come along, they do not replace the target's.
        if name == EXTRA_DOMAINS || (redirected && name == DOMAINS) {
            extra.extend(strings(Some(&value)).map(str::to_owned));
        } else {
            target.entry(name).or_insert(value);
        }
    }
    if !extra.is_empty() {
        target.insert(EXTRA_DOMAINS.to_owned(), json!(extra));
    }
}

/// Merge ordered `lists` and `overrides` ({slug: {field: value}}, oldest first).
pub fn merge(lists: &[ListInput], overrides: &Map<String, Value>, stubs: &Stubs) -> Merge {
    let redirects = redirects(lists);
    let mut out = Merge::default();
    let mut slug_index: HashMap<String, String> = HashMap::new(); // any slug -> cluster slug
    let mut domain_index: HashMap<&str, BTreeSet<String>> = HashMap::new(); // domain -> cluster slugs

    for (index, list) in lists.iter().enumerate() {
        for (slug, record) in &list.records {
            let (Some(canonical), redirected) = resolve(slug, &redirects) else {
                continue; // a higher list says this Organization is gone
            };
            let taken = |out: &Merge, key: &str| out.get(key).is_some_and(|m| m.members.contains_key(&index));
            let mut key = slug_index.get(&canonical).filter(|key| !taken(&out, key)).cloned();
            let domains: BTreeSet<&str> = strings(record.get(DOMAINS)).collect();
            if key.is_none() && !redirected {
                let found: BTreeSet<&String> = domains.iter().filter_map(|d| domain_index.get(d)).flatten().collect();
                if found.len() == 1 {
                    key = found.first().filter(|key| !taken(&out, key)).map(|key| key.to_string());
                }
            }
            let key = match key {
                Some(key) => key,
                None => {
                    let key = if out.get(&canonical).is_none() { &canonical } else { slug };
                    if out.get(key).is_some() {
                        continue; // two records of one list resolve to the same slug; the first stays
                    }
                    out.add(key, false);
                    key.clone()
                }
            };
            let at = out.index[&key];
            out.organizations[at].members.insert(index, slug.clone());
            slug_index.entry(canonical).or_insert_with(|| key.clone());
            slug_index.entry(slug.clone()).or_insert_with(|| key.clone());
            for domain in domains {
                domain_index.entry(domain).or_default().insert(key.clone());
            }
        }
    }

    // Local overrides for slugs that no list has make local-only Organizations (stubs).
    let mut placed = Vec::new(); // (key != slug, key, whether another legal entity's, values)
    for (slug, values) in overrides {
        let Some(values) = values.as_object() else { continue };
        let mut values = values.clone();
        let (canonical, redirected) = resolve(slug, &redirects);
        let canonical = canonical.unwrap_or_else(|| slug.clone());
        let mut key = slug_index.get(&canonical).cloned().unwrap_or(canonical);
        if out.get(&key).is_none()
            && let Some(made) = stubs.get(slug).filter(|made| made.contains(DOMAINS))
        {
            // Not an Organization whose domains the Operator set without this one.
            let mut owners = BTreeSet::new();
            for domain in strings(values.get(DOMAINS)) {
                for owner in domain_index.get(domain).into_iter().flatten() {
                    let set = overrides.get(owner).and_then(|fields| fields.get(DOMAINS));
                    if set.is_none() || strings(set).any(|d| d == domain) {
                        owners.insert(owner);
                    }
                }
            }
            if owners.len() == 1 {
                // a list knows this Organization now
                key = owners.first().map(|owner| owner.to_string()).unwrap_or(key);
                values.retain(|name, _| !made.contains(name));
            }
        }
        if redirected && key != *slug {
            // What the Operator knows about it comes along, but not who it is or where to write to:
            // that was entered for another legal entity, and must not send this one's letters astray.
            values.retain(|name, _| name != "name" && !CONTACT_FIELDS.contains(&name.as_str()));
            if out.get(&key).is_none() && values.is_empty() {
                continue;
            }
        }
        if out.get(&key).is_none() {
            out.add(&key, true);
        }
        if key != *slug {
            out.moved.insert(slug.clone(), json!(key));
        }
        placed.push((key != *slug, key, redirected, values));
    }
    placed.sort_by_key(|item| item.0); // an Organization's own come first
    for (_, key, redirected, values) in placed {
        join_overrides(out.overrides.entry(key).or_default(), values, redirected);
    }

    let nothing = Map::new();
    for cluster in &mut out.organizations {
        let key = cluster.slug.clone();
        let members: Vec<(&ListInput, &Value)> =
            cluster.members.iter().filter_map(|(&i, slug)| Some((&lists[i], lists[i].records.get(slug)?))).collect();
        for &(name, _) in FIELDS {
            let found: Vec<(&str, &Value)> = members
                .iter()
                .filter_map(|(list, record)| Some((list.name.as_str(), record.get(name).filter(|v| has_value(v))?)))
                .collect();
            let Some(&(first_name, first)) = found.first() else { continue };
            cluster.values.insert(name.to_owned(), first.clone());
            cluster.sources.insert(name.to_owned(), json!(first_name));
            if found.iter().any(|(_, value)| *value != first) {
                cluster.conflicts.insert(name.to_owned(), json!(found));
            }
        }
        let local = out.overrides.get(&key).unwrap_or(&nothing);
        let mut domain_sources: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (list, record) in &members {
            for domain in strings(record.get(DOMAINS)) {
                domain_sources.entry(domain.to_owned()).or_default().push(list.name.clone());
                if !local.contains_key(DOMAINS) {
                    out.claims.push(Claim { domain: domain.to_owned(), source: Some(list.key), slug: key.clone() });
                }
            }
        }
        for (name, value) in local {
            if name != DOMAINS && name != EXTRA_DOMAINS {
                cluster.values.insert(name.clone(), value.clone());
                cluster.sources.insert(name.clone(), json!(LOCAL));
            }
        }
        // Which domains a local override claims; a list's own name never counts as one.
        let mut claimed: BTreeSet<&str> = BTreeSet::new();
        if local.contains_key(DOMAINS) {
            domain_sources.clear();
            for domain in strings(local.get(DOMAINS)) {
                domain_sources.insert(domain.to_owned(), vec![LOCAL.to_owned()]);
                claimed.insert(domain);
            }
        }
        for domain in strings(local.get(EXTRA_DOMAINS)) {
            domain_sources.entry(domain.to_owned()).or_default().push(LOCAL.to_owned());
            claimed.insert(domain);
        }
        out.claims.extend(claimed.iter().map(|d| Claim { domain: d.to_string(), source: None, slug: key.clone() }));
        cluster.domains = domain_sources.keys().cloned().collect();
        cluster.domain_sources = domain_sources;
        if cluster.local_only {
            cluster.values.entry("name").or_insert_with(|| json!(key));
            cluster.values.insert("quality".to_owned(), json!("local"));
            cluster.sources.entry("quality").or_insert_with(|| json!(LOCAL));
        }
        let aliases: BTreeSet<&String> = cluster.members.values().filter(|slug| **slug != key).collect();
        cluster.aliases = aliases.into_iter().cloned().collect();
        for alias in &cluster.aliases {
            out.moved.insert(alias.clone(), json!(key));
        }
    }

    out.owners = domain_owners(out.claims.iter().map(|c| (c.domain.as_str(), c.source, c.slug.as_str())));
    let mut claimants: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for claim in &out.claims {
        claimants.entry(&claim.domain).or_default().insert(&claim.slug);
    }
    out.domain_conflicts = out
        .owners
        .iter()
        .filter(|(_, owner)| owner.is_none())
        .map(|(domain, _)| (domain.clone(), claimants[domain.as_str()].iter().map(|s| s.to_string()).collect()))
        .collect();

    for (slug, (name, _)) in &redirects {
        if out.get(slug).is_some() {
            continue;
        }
        let (target, _) = resolve(slug, &redirects);
        // Another list may know it by another slug.
        let target = target.map(|t| slug_index.get(&t).cloned().unwrap_or(t)).filter(|t| out.get(t).is_some());
        if let Some(target) = &target {
            out.moved.insert(slug.clone(), json!(target));
        }
        out.obsolete.push(Obsolete { slug: slug.clone(), name: name.clone(), redirect_to: target });
    }
    let index = &out.index;
    out.moved.retain(|slug, _| !index.contains_key(slug));
    out
}
