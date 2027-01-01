// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What the household's pages show: the sidebar's counts, "Needs you", and the board. Read-only.
//!
//! "Needs you" counts what waits for the Operator: drafts to approve, replies to confirm, Cases that
//! are overdue or bounced. It also counts what waits for a Subject, letters to send by hand and
//! decisions to make: in a household the Operator often is the Subject, and what is approved but
//! never sent would otherwise look done.

use std::collections::HashMap;

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::{
    i18n::today,
    lifecycle::State,
    model::{Record, Subject},
};

/// "Found" is a Case without a request: its draft was discarded, or could not be prepared.
pub const ATTENTION: &str = "'overdue', 'undeliverable', 'found'";
/// Somebody has to decide.
pub const DECISIONS: &str = "'paused', 'listing_found', 'refused', 'complaint_draft'";
/// Cases with a reply nobody read yet: reading it comes before anything else there.
pub const UNREAD: &str = "SELECT case_id FROM cases_reply WHERE status = 'to_confirm' AND case_id IS NOT NULL";

#[derive(Serialize)]
pub struct Sidebar {
    pub subjects: Vec<SidebarSubject>,
    pub needs_you: i64,
}

#[derive(Serialize)]
pub struct SidebarSubject {
    pub id: i64,
    pub name: String,
    pub needs_you: i64,
}

/// What waits for the Operator or a Subject, by Subject. A Case with an unread reply counts once.
fn needs_you_counts(db: &Connection) -> rusqlite::Result<HashMap<i64, i64>> {
    let query = format!(
        "SELECT subject_id, count(*) FROM (
            SELECT c.subject_id FROM cases_draft d JOIN cases_case c ON c.id = d.case_id
                WHERE d.status = 'awaiting_approval'
            UNION ALL SELECT subject_id FROM cases_reply WHERE status = 'to_confirm'
            UNION ALL SELECT subject_id FROM cases_case WHERE id NOT IN ({UNREAD}) AND (
                state IN ({ATTENTION}, {DECISIONS}, 'handed_over') OR (state = 'resting' AND recheck_on < ?1))
        ) GROUP BY subject_id"
    );
    db.prepare_cached(&query)?.query_map(params![today()], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()
}

pub fn sidebar(db: &Connection) -> rusqlite::Result<Sidebar> {
    let counts = needs_you_counts(db)?;
    let subjects: Vec<_> = Subject::all(db, "ORDER BY name, id", [])?
        .into_iter()
        .map(|subject| SidebarSubject {
            needs_you: counts.get(&subject.id).copied().unwrap_or(0),
            id: subject.id,
            name: subject.name,
        })
        .collect();
    Ok(Sidebar { needs_you: subjects.iter().map(|subject| subject.needs_you).sum(), subjects })
}

/// The board's column of a Case.
pub fn column(state: State, reply_waits: bool) -> &'static str {
    use State::*;
    match state {
        _ if reply_waits => "you",
        AwaitingApproval | Overdue | Undeliverable | Found => "you",
        HandedOver | Paused | ListingFound | Refused | ComplaintDraft => "subject",
        Waiting | ComplaintLodged => "waiting",
        Resting | Closed => "done",
    }
}
