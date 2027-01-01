// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Domains of Organizations, without the database.
//!
//! A domain here is a host in lower case without a leading "www.". Whoever looks a domain up also
//! tries its parents down to the registrable domain (see `candidates`).

use std::{collections::HashSet, sync::LazyLock};

use serde_json::Value;

use crate::psl::{self, with_parents};

/// The domain of a URL, bare host or email address, or None if it is not a plausible domain.
pub fn normalize_domain(value: &str) -> Option<String> {
    let value = value.trim();
    let host = match value.rsplit_once('@') {
        Some((_, host)) if !value.contains('/') => host,
        _ => url_host(value)?,
    };
    let host = psl::ascii(host)?.to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    let host = host.strip_prefix("www.").unwrap_or(host);
    is_domain(host).then(|| host.to_owned())
}

/// The host of a URL, or of what would be one with "//" in front.
fn url_host(value: &str) -> Option<&str> {
    let rest = match value.split_once("//") {
        Some(("", rest)) => rest,
        Some((scheme, rest)) => {
            let scheme = scheme.strip_suffix(':')?;
            let plain = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
            (scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(plain)).then_some(rest)?
        }
        None => value,
    };
    let server = rest.split(['/', '?', '#']).next()?;
    let host = server.rsplit('@').next()?;
    host.split(':').next()
}

fn is_domain(host: &str) -> bool {
    let plain = |label: &str| label.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'));
    let Some((labels, top)) = host.rsplit_once('.') else { return false };
    host.len() <= 253
        && (2..=63).contains(&top.len())
        && plain(top)
        && labels.split('.').all(|label| {
            (1..=63).contains(&label.len()) && plain(label) && !label.starts_with('-') && !label.ends_with('-')
        })
}

/// The registrable domain (Public Suffix List) of a URL, host or email address, or None.
pub fn registrable_domain(value: &str) -> Option<String> {
    psl::registrable_domain(&normalize_domain(value)?)
}

/// The domain and its parents down to its registrable domain, most specific first.
///
/// a.b.example.co.uk gives a.b.example.co.uk, b.example.co.uk, example.co.uk; a public suffix such
/// as co.uk is never a candidate. A domain that is itself a public suffix gives just itself.
pub fn candidates(domain: &str) -> Vec<String> {
    let last = psl::registrable_domain(domain)
        .map_or(0, |registrable| domain.split('.').count().saturating_sub(registrable.split('.').count()));
    with_parents(domain).take(last + 1).map(str::to_owned).collect()
}

/// A list of domains or names in a bundled JSON file.
pub(crate) fn bundled(file: &str, key: &str) -> HashSet<String> {
    let file: Value = serde_json::from_str(file).expect("a bundled file is JSON");
    file[key].as_array().into_iter().flatten().filter_map(|name| Some(name.as_str()?.to_owned())).collect()
}

/// True for shared mail and platform domains (and their subdomains), which identify no one Organization.
pub fn is_ambiguous(domain: &str) -> bool {
    static SHARED: LazyLock<HashSet<String>> =
        LazyLock::new(|| bundled(include_str!("../unlist/organizations/data/ambiguous-domains.json"), "domains"));
    // All parents, not just down to the registrable domain: the list names platform suffixes such
    // as github.io, and their subdomains are shared too.
    normalize_domain(domain).is_some_and(|domain| with_parents(&domain).any(|name| SHARED.contains(name)))
}
