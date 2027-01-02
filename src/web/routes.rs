// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Every address and its page. `*` stands for one part of the address, given to the page in order.

use super::{Page, about, backup, breaches, cases, complaints, home, llm, mail, organizations, pages, stats, subjects};

/// (a change?, address, page)
pub const ROUTES: &[(bool, &str, Page)] = &[
    (false, "/", home::home),
    (true, "/approve/", home::approve),
    (true, "/sent/", home::mark_sent),
    (false, "/settings/", pages::settings),
    (true, "/settings/updates/", pages::look_for_updates),
    (false, "/statistics/", stats::index),
    (false, "/backup/", backup::overview),
    (true, "/backup/download/", backup::download),
    (true, backup::RESTORE, backup::restore),
    (true, "/logout/", pages::log_out),
    (false, "/subjects/", subjects::list),
    (false, "/subjects/add/", subjects::add),
    (true, "/subjects/add/", subjects::add_post),
    (false, "/subjects/*/", subjects::detail),
    (false, "/subjects/*/brokers/", subjects::brokers),
    (true, "/subjects/*/brokers/", subjects::brokers_post),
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
    (false, "/cases/", cases::list),
    (false, "/cases/new/", cases::new),
    (true, "/cases/new/", cases::open),
    (false, "/cases/replies/", cases::replies),
    (true, "/cases/replies/*/confirm/", cases::reply_confirm),
    (true, "/cases/replies/*/dismiss/", cases::reply_dismiss),
    (true, "/cases/replies/*/assign/", cases::reply_assign),
    (true, "/cases/drafts/*/approve/", cases::draft_approve),
    (true, "/cases/drafts/*/discard/", cases::draft_discard),
    (true, "/cases/drafts/*/sent/", cases::draft_sent),
    (true, "/cases/drafts/*/not-sent/", cases::draft_not_sent),
    (false, "/cases/drafts/*/edit/", cases::draft_edit),
    (true, "/cases/drafts/*/edit/", cases::draft_save),
    (false, "/cases/drafts/*/eml/", cases::draft_eml),
    (false, "/cases/drafts/*/letter/", cases::draft_letter),
    (false, "/cases/attachments/*/", cases::attachment),
    (false, "/cases/authority-letters/*/", cases::authority_letter),
    (false, "/cases/*/", cases::detail),
    (true, "/cases/*/action/*/", cases::act),
    (true, "/cases/*/contact/", cases::contact),
    (true, "/cases/*/take-back/", cases::take_back),
    (false, "/cases/*/outcome/", cases::outcome),
    (true, "/cases/*/outcome/", cases::record_outcome),
    (true, "/cases/*/recheck/", cases::recheck),
    (true, "/cases/*/early-recheck/", cases::early_recheck),
    (true, "/cases/*/reply-upload/", cases::reply_upload),
    (false, "/cases/*/details/", cases::details),
    (true, "/cases/*/details/", cases::send_details),
    (false, "/cases/*/send-id/", cases::send_id),
    (true, "/cases/*/send-id/", cases::draft_id_reply),
    (true, "/cases/*/portal/", cases::portal),
    (false, "/cases/*/authority-letter/", cases::authority),
    (true, "/cases/*/authority-letter/", cases::write_authority),
    (false, "/mail/subjects/*/import/", mail::upload),
    (true, "/mail/subjects/*/import/", mail::upload_post),
    (false, "/mail/subjects/*/discoveries/", mail::discoveries),
    (true, "/mail/subjects/*/discoveries/decide/", mail::decide),
    (true, "/mail/subjects/*/discoveries/pursue-all/", mail::pursue_all),
    (true, "/mail/subjects/*/discoveries/*/pursue/", mail::pursue),
    (true, "/mail/subjects/*/discoveries/*/ignore/", mail::ignore),
    (false, "/mail/subjects/*/unassigned/", mail::unassigned),
    (false, "/mail/subjects/*/unassigned/*/assign/", mail::assign),
    (true, "/mail/subjects/*/unassigned/*/assign/", mail::assign_post),
    (true, "/mail/subjects/*/unassigned/*/ignore/", mail::ignore_sender),
    (true, "/mail/subjects/*/unassigned/*/unignore/", mail::unignore_sender),
    (false, "/mail/subjects/*/connections/", mail::connections),
    (false, "/mail/subjects/*/mailboxes/*/connect/", mail::connect),
    (true, "/mail/subjects/*/mailboxes/*/connect/", mail::connect_post),
    (false, "/mail/subjects/*/mailboxes/*/connection/", mail::connection),
    (true, "/mail/subjects/*/mailboxes/*/connection/test/", mail::test_connection),
    (true, "/mail/subjects/*/mailboxes/*/connection/scan/", mail::scan_now),
    (true, "/mail/subjects/*/mailboxes/*/connection/rescans/", mail::scheduled_rescans),
    (true, "/mail/subjects/*/mailboxes/*/connection/disconnect/", mail::disconnect),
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
    (false, "/llm/", llm::settings),
    (true, "/llm/", llm::save),
    (true, "/llm/accept-notice/", llm::accept_notice),
    (true, "/llm/sort/*/*/", llm::sort),
    (true, "/llm/sort/*/*/apply/", llm::apply_evidence),
    (true, "/llm/drafts/*/adapt/", llm::adapt_draft),
    (true, "/llm/drafts/*/accept/", llm::accept_draft),
    (false, "/llm/organizations/*/contact/", llm::contact),
    (true, "/llm/organizations/*/contact/", llm::find_contact),
    (true, "/llm/organizations/*/contact/confirm/", llm::confirm_contact),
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
