// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Every address and its page. `*` stands for one part of the address, given to the page in order.

use super::{Page, about, backup, breaches, complaints, organizations, pages, stats, subjects};

/// (a change?, address, page)
pub const ROUTES: &[(bool, &str, Page)] = &[
    (false, "/", pages::home),
    (false, "/settings/", pages::settings),
    (false, "/statistics/", stats::index),
    (false, "/backup/", backup::overview),
    (true, "/backup/download/", backup::download),
    (true, backup::RESTORE, backup::restore),
    (true, "/logout/", pages::log_out),
    (false, "/subjects/", subjects::list),
    (false, "/subjects/add/", subjects::add),
    (true, "/subjects/add/", subjects::add_post),
    (false, "/subjects/*/consent/", subjects::consent),
    (true, "/subjects/*/consent/", subjects::consent_post),
    (true, "/subjects/*/consent/withdraw/", subjects::consent_withdraw),
    (false, "/subjects/*/details/add/", subjects::detail_add),
    (true, "/subjects/*/details/add/", subjects::detail_add_post),
    (true, "/subjects/*/details/*/remove/", subjects::detail_remove),
    (false, "/subjects/*/mailboxes/add/", subjects::mailbox_add),
    (true, "/subjects/*/mailboxes/add/", subjects::mailbox_add_post),
    (false, "/subjects/*/delete/", subjects::delete),
    (true, "/subjects/*/delete/", subjects::delete_post),
    (false, "/organizations/", organizations::index),
    (false, "/organizations/o/*/", organizations::detail),
    (true, "/organizations/o/*/override/", organizations::add_override),
    (true, "/organizations/o/*/override/*/delete/", organizations::delete_override),
    (false, "/organizations/o/*/export/", organizations::export),
    (false, "/organizations/lists/", organizations::lists),
    (true, "/organizations/lists/add/", organizations::add_list),
    (true, "/organizations/lists/update/", organizations::update_lists),
    (true, "/organizations/lists/*/remove/", organizations::remove_list),
    (true, "/organizations/lists/*/move/", organizations::move_list),
    (true, "/organizations/lists/*/toggle/", organizations::toggle_list),
    (false, "/organizations/pending/", organizations::pending),
    (true, "/organizations/pending/*/", organizations::decide),
    (false, "/cases/*/complaint/", complaints::show),
    (true, "/cases/*/complaint/authority/", complaints::authority),
    (true, "/cases/*/complaint/uk/skip/", complaints::uk_skip),
    (true, "/cases/*/complaint/uk/sent/", complaints::uk_sent),
    (true, "/cases/*/complaint/uk/answered/", complaints::uk_answered),
    (false, "/cases/*/complaint/uk-complaint.eml", complaints::uk_email),
    (false, "/cases/*/complaint/evidence.zip", complaints::evidence),
    (true, "/cases/*/complaint/lodged/", complaints::mark_lodged),
    (false, "/breaches/", breaches::index),
    (true, "/breaches/update/", breaches::update),
    (false, "/breaches/subjects/*/", breaches::subject),
    (false, "/breaches/assign/", breaches::assign_list),
    (false, "/breaches/assign/*/", breaches::assign),
    (true, "/breaches/assign/*/", breaches::assign_post),
    (true, "/breaches/assign/*/remove/", breaches::assign_remove),
];

/// Pages that need no login.
pub const OPEN: &[(bool, &str, Page)] = &[
    (false, "/open/*/", pages::open),
    (false, "/login/", pages::login),
    (true, "/login/", pages::log_in),
    (false, "/setup/*/", pages::setup),
    (true, "/setup/*/", pages::set_up),
    // The legal notices must always be reachable.
    (false, "/about/", about::about),
    (false, "/about/licence/", about::licence),
    (false, "/about/notices/", about::notices),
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
