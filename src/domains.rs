// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Domain helpers without the database.
//! shortcut: a stand-in without IDNA; the full module replaces it at the merge.

use std::{collections::HashSet, sync::LazyLock};

use crate::psl;

fn is_domain(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let Some((last, first)) = labels.split_last() else { return false };
    let plain = |label: &str| label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    host.len() <= 253
        && !first.is_empty()
        && (2..=63).contains(&last.len())
        && plain(last)
        && first.iter().all(|l| (1..=63).contains(&l.len()) && plain(l) && !l.starts_with('-') && !l.ends_with('-'))
}

pub fn normalize_domain(value: &str) -> Option<String> {
    let value = value.trim();
    let host = match value.rsplit_once('@') {
        Some((_, host)) if !value.contains('/') => host,
        _ => {
            let rest = value.split_once("//").map_or(value, |(_, rest)| rest);
            let netloc = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let netloc = netloc.rsplit_once('@').map_or(netloc, |(_, host)| host);
            netloc.split(':').next().unwrap_or_default()
        }
    };
    let host = host.to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    let host = host.strip_prefix("www.").unwrap_or(host);
    is_domain(host).then(|| host.to_owned())
}

pub fn registrable_domain(value: &str) -> Option<String> {
    psl::registrable_domain(&normalize_domain(value)?)
}

pub fn candidates(domain: &str) -> Vec<String> {
    let labels: Vec<&str> = domain.split('.').collect();
    let Some(registrable) = psl::registrable_domain(domain) else { return vec![domain.to_owned()] };
    let dots = registrable.matches('.').count();
    (0..labels.len().saturating_sub(dots)).map(|i| labels[i..].join(".")).collect()
}

static AMBIGUOUS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("../unlist/organizations/data/ambiguous-domains.json")).unwrap_or_default();
    data["domains"].as_array().into_iter().flatten().filter_map(|d| Some(d.as_str()?.to_owned())).collect()
});

pub fn is_ambiguous(domain: &str) -> bool {
    let Some(domain) = normalize_domain(domain) else { return false };
    let labels: Vec<&str> = domain.split('.').collect();
    (0..labels.len() - 1).any(|i| AMBIGUOUS.contains(&labels[i..].join(".")))
}
