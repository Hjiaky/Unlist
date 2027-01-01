// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Registrable domains from the bundled Public Suffix List (MPL-2.0, unmodified).
//! shortcut: a stand-in without Punycode; the full module replaces it at the merge.

use std::{collections::HashSet, sync::LazyLock};

static RULES: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    include_str!("../unlist/mail/data/public_suffix_list.dat")
        .lines()
        .filter(|line| !line.starts_with("//"))
        .filter_map(|line| line.split_whitespace().next())
        .collect()
});

pub fn normalize_host(host: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.');
    let fits = !host.is_empty() && host.len() <= 253 && !host.starts_with('.') && !host.contains("..");
    (fits && host.is_ascii()).then(|| host.to_ascii_lowercase())
}

pub fn registrable_domain(host: &str) -> Option<String> {
    let host = normalize_host(host)?;
    let labels: Vec<&str> = host.split('.').collect();
    let count = labels.len();
    let tail = |i: usize| labels[i..].join(".");
    let exception = (0..count).find(|i| RULES.contains(format!("!{}", tail(*i)).as_str()));
    let suffix = exception.map(|i| count - i - 1).unwrap_or_else(|| {
        (0..count)
            .find(|&i| {
                RULES.contains(tail(i).as_str())
                    || i + 1 < count && RULES.contains(format!("*.{}", tail(i + 1)).as_str())
            })
            .map_or(1, |i| count - i)
    });
    (count > suffix).then(|| tail(count - suffix - 1))
}
