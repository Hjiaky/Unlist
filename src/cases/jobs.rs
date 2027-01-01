// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What the background work does with Cases. It prepares; it never sends anything.
//!
//! Each Case has transactions of its own, and one that fails does not stop the others: it is logged,
//! shown under "Needs you", and tried again on the next run.

use std::path::Path;

use jiff::civil::Date;
use rusqlite::Connection;

use super::{CaseError, act, change, events, has_unread_reply, mark_overdue_if_due, rechecks, reminders_sent};
use crate::{
    lifecycle::Action,
    model::{Case, Record, Subject},
};

/// Mark waiting Cases overdue once their deadline plus grace has passed, and suggest a reminder.
/// Returns how many of each.
///
/// A reminder is suggested (a draft awaiting approval) only for the first missed deadline of a request;
/// after a reminder, the next step is the Operator's (a Complaint draft).
pub fn mark_overdue(db: &mut Connection, data: &Path, today: Date) -> rusqlite::Result<(usize, usize)> {
    let (mut marked, mut suggested) = (0, 0);
    for case in
        Case::all(db, "WHERE state = 'waiting' AND overdue_from <= ?1 ORDER BY updated_at DESC, id DESC", [today])?
    {
        match change(db, |db| mark_overdue_if_due(db, case.id, today)) {
            Ok(true) => marked += 1,
            Ok(false) => continue,
            Err(error) => {
                failed(&case, &error);
                continue;
            }
        }
        let reminder = change(db, |db| {
            let wanted = reminders_sent(&events(db, case.id)?) == 0
                && Subject::get(db, case.subject_id)?.has_active_consent(db)?
                && !has_unread_reply(db, case.id)?;
            if wanted {
                act(db, data, case.id, Action::SendReminder, today)?;
            }
            Ok(wanted)
        });
        match reminder {
            Ok(wanted) => suggested += usize::from(wanted),
            Err(error) => failed(&case, &error), // the Operator can still prepare it
        }
    }
    Ok((marked, suggested))
}

/// Draft the fresh Access Request of every resting Case whose re-check date has come. Returns how many
/// were prepared, and how many could not be.
///
/// Cases of a Subject without consent are skipped (they are stopped when it is withdrawn anyway).
pub fn prepare_due_rechecks(db: &mut Connection, data: &Path, today: Date) -> rusqlite::Result<(usize, usize)> {
    let (mut prepared, mut not) = (0, 0);
    for case in
        Case::all(db, "WHERE state = 'resting' AND recheck_on <= ?1 ORDER BY updated_at DESC, id DESC", [today])?
    {
        let ready = change(db, |db| {
            let agreed = Subject::get(db, case.subject_id)?.has_active_consent(db)?;
            if agreed {
                rechecks::prepare(db, data, case.id, "", today)?;
            }
            Ok(agreed)
        });
        match ready {
            Ok(agreed) => prepared += usize::from(agreed),
            Err(error) => {
                not += 1;
                failed(&case, &error);
            }
        }
    }
    Ok((prepared, not))
}

fn failed(case: &Case, error: &CaseError) {
    eprintln!("Unlist: the next step of Case {} could not be prepared: {error}", case.reference);
}
