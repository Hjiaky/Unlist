// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Every address and its page. `*` stands for one part of the address, given to the page in order.

use super::{Page, pages};

/// (a change?, address, page)
pub const ROUTES: &[(bool, &str, Page)] = &[(false, "/", pages::home)];

/// Pages that need no login.
pub const OPEN: &[(bool, &str, Page)] = &[
    (false, "/open/*/", pages::open),
    (false, "/login/", pages::login),
    (true, "/login/", pages::log_in),
    (false, "/setup/*/", pages::setup),
    (true, "/setup/*/", pages::set_up),
];

fn matches(pattern: &str, path: &str) -> Option<Vec<String>> {
    let (mut wanted, mut given) = (pattern.split('/'), path.split('/'));
    let mut params = Vec::new();
    loop {
        match (wanted.next(), given.next()) {
            (None, None) => return Some(params),
            (Some("*"), Some(part)) if !part.is_empty() => params.push(part.to_owned()),
            (Some(want), Some(part)) if want == part => {}
            _ => return None,
        }
    }
}

/// The page of an address, the parts for it, and whether it needs no login.
pub fn find(change: bool, path: &str) -> Option<(Page, Vec<String>, bool)> {
    let all = ROUTES.iter().map(|route| (route, false)).chain(OPEN.iter().map(|route| (route, true)));
    all.filter(|((is_change, _, _), _)| *is_change == change)
        .find_map(|((_, pattern, page), open)| Some((*page, matches(pattern, path)?, open)))
}
