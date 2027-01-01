// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Registrable domains from the bundled Public Suffix List.
//!
//! The list (MPL-2.0, shipped unmodified) is read once, with both its ICANN and PRIVATE sections:
//! with the PRIVATE section, `shop-a.myshopify.com` and `shop-b.myshopify.com` stay apart, which is
//! what discovery wants (docs/research/mailbox-discovery-signals.md).
//!
//! The algorithm is the one in the list's `docs/format.md`: an exception rule (`!`) wins; otherwise
//! the matching rule with the most labels wins, a wildcard (`*.`) matching any one label; with no
//! match the rule is `*`. The registrable domain is the public suffix plus one more label.

use std::{borrow::Cow, collections::HashSet, sync::LazyLock};

use crate::message::is_space;

const HOST_MAX: usize = 253; // characters; longer names cannot exist in the DNS

struct Rules {
    normal: HashSet<Cow<'static, str>>,
    /// The parents of `*.` rules.
    wildcard: HashSet<Cow<'static, str>>,
    exception: HashSet<Cow<'static, str>>,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let mut rules = Rules { normal: HashSet::new(), wildcard: HashSet::new(), exception: HashSet::new() };
    for line in include_str!("../unlist/mail/data/public_suffix_list.dat").lines() {
        let Some(rule) = line.split_whitespace().next().filter(|rule| !rule.starts_with("//")) else { continue };
        let (target, name) = if let Some(name) = rule.strip_prefix('!') {
            (&mut rules.exception, name)
        } else if let Some(name) = rule.strip_prefix("*.") {
            (&mut rules.wildcard, name)
        } else {
            (&mut rules.normal, rule)
        };
        target.extend(ascii(name));
    }
    rules
});

/// A name as the DNS has it: Punycode for what is not ASCII. None if it cannot be a name.
pub(crate) fn ascii(name: &str) -> Option<Cow<'_, str>> {
    if name.is_ascii() { Some(Cow::Borrowed(name)) } else { idna::domain_to_ascii(name).ok().map(Cow::Owned) }
}

/// The host in lower case and Punycode, without a trailing dot; None if it is not a host name.
pub fn normalize_host(host: &str) -> Option<String> {
    let host = host.trim_matches(is_space).trim_end_matches('.');
    if host.is_empty() || host.len() > 4 * HOST_MAX || host.chars().count() > HOST_MAX {
        return None;
    }
    let host = ascii(host)?.to_ascii_lowercase();
    (!host.split('.').any(str::is_empty)).then_some(host)
}

/// A name and its parents, the longest first.
pub(crate) fn with_parents(name: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(name), |name| name.split_once('.').map(|(_, parent)| parent))
}

/// The registrable domain of a host, in lower case and Punycode; None if it is no host name, or
/// itself a public suffix.
pub fn registrable_domain(host: &str) -> Option<String> {
    let host = normalize_host(host)?;
    let names: Vec<&str> = with_parents(&host).collect();
    let rules = &*RULES;
    let suffix = match names.iter().position(|name| rules.exception.contains(*name)) {
        Some(exception) => exception + 1,
        None => names
            .iter()
            .enumerate()
            .position(|(i, name)| {
                rules.normal.contains(*name) || names.get(i + 1).is_some_and(|parent| rules.wildcard.contains(*parent))
            })
            .unwrap_or(names.len() - 1),
    };
    names.get(suffix.checked_sub(1)?).map(|name| (*name).to_owned())
}
