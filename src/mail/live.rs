// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Live scans (spec section 5): read-only, headers only, and only what is new since the last scan.
//!
//! The connection keeps the folder, its UIDVALIDITY and the highest message number (UID) up to which
//! everything was handled; the next scan goes on behind it. Another folder or UIDVALIDITY means that
//! the numbers mean other messages now, so the folder is read from its start; no message counts
//! twice (`findings`).
//!
//! A message that may answer one of the Subject's Cases, by its headers (`Matcher::wants`), is read in
//! full and taken in (`crate::replies`). If it cannot be stored, the next scan starts again at it.
//!
//! Nothing here runs unless the Operator pressed "Scan now" or switched scheduled re-scans on.

use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection as Db, params};

use super::{
    connections,
    runs::{Run, Stop, TakeReply, attempt, replies, start},
};
use crate::{
    background::Outcome,
    cases::CaseError,
    db,
    i18n::{self, Text},
    imap,
    message::Message,
    model::{Connection, ImportRun, Mailbox, Record, Subject},
    replies::Source,
    reply_text::parse,
    scanner::{self, cut},
    web::App,
};

pub const RESCAN_HOURS: i64 = 6;

/// Scan a connected mailbox on a thread of its own.
pub fn scan(app: &Arc<App>, db: &mut Db, connection: Connection) -> Result<ImportRun, CaseError> {
    let change = db::write(db)?;
    let mailbox = Mailbox::get(&change, connection.mailbox_id)?;
    let subject = Subject::get(&change, mailbox.subject_id)?;
    let run = start(&change, &subject, "imap", Some(mailbox.id), "")?;
    change.execute(
        "UPDATE mail_mailboxconnection SET last_attempt_at = ?2 WHERE id = ?1",
        params![connection.id, run.started_at],
    )?;
    change.commit()?;
    let take = replies(app, subject.id, Source::Imap);
    Run::new(app, run.clone(), subject, Some(connection)).on_a_thread(db, |run| read_mailbox(run, take))?;
    Ok(run)
}

/// Read what is new in the mailbox of the run.
pub(super) fn read_mailbox(run: &mut Run, mut take: impl TakeReply) -> Result<(), Stop> {
    let Some(connection) = run.connection.clone() else { return Ok(()) };
    let (mut findings, matcher) = run.begin()?;
    let mut mailbox = imap::open(&connection, &connections::password(&connection)?)?;
    let (folder, validity) = (mailbox.folder.clone(), mailbox.uid_validity);
    run.row.filename = cut(&folder, 255);
    let known = folder == connection.folder && validity.is_some() && validity == connection.uidvalidity;
    let mut handled = if known { connection.last_uid } else { 0 };

    let (mut answers, mut problem) = (Vec::new(), None);
    let mut headers = mailbox.headers_after(handled);
    while let Some(found) = headers.next() {
        let found = match found {
            Ok(found) => found,
            Err(broke) if run.row.total == 0 => return Err(broke.into()),
            // A large mailbox over a poor line: what was read stays, and the next scan goes on there.
            Err(broke) => {
                handled = headers.complete;
                problem = Some(Text::new("{problem} The next scan continues from there.").with("problem", broke));
                break;
            }
        };
        let read = attempt(|| {
            let message = Message::read(&found.raw);
            (scanner::scan(&message, &findings.own), matcher.wants(&parse(&message)))
        });
        if read.as_ref().is_some_and(|(_, may_be_answer)| *may_be_answer) {
            answers.push(found.uid);
        }
        handled = handled.max(found.uid);
        run.add(&mut findings, read.map(|(found, _)| found))?;
    }

    answers.sort_unstable();
    for uid in answers {
        run.app.with_db(|db| run.check(db))?;
        let answer = match mailbox.message(uid) {
            Ok(Some(answer)) => answer,
            Ok(None) => continue, // deleted since
            Err(error) => {
                crate::log!("the connection failed while fetching replies: {error}");
                let broke = "The connection failed while fetching replies; the next scan continues from there.";
                problem.get_or_insert(Text::new(broke));
                handled = handled.min(uid - 1);
                break;
            }
        };
        match attempt(|| take(&matcher, &Message::read(&answer.raw), &answer.raw)) {
            Some(Ok(())) => {}
            Some(Err(error)) => {
                // The others are still taken in; the next scan starts again at the first that was not.
                let text = "Some replies could not be stored ({error}). The next scan tries again.";
                problem.get_or_insert(Text::new(text).with("error", cut(&error.to_string(), 500)));
                handled = handled.min(uid - 1);
            }
            None => run.row.errors += 1,
        }
    }
    drop(mailbox); // log out before the database is locked
    run.finish(&mut findings, problem.as_ref(), |db| {
        // Not if another mailbox was entered meanwhile: the numbers are not that one's.
        let Connection { id, imap_host, imap_port, username, .. } = &connection;
        db.execute(
            "UPDATE mail_mailboxconnection SET folder = ?5, uidvalidity = ?6, last_uid = ?7, last_error = ?8, \
             last_scan_at = CASE ?8 WHEN '' THEN ?9 ELSE last_scan_at END \
             WHERE id = ?1 AND (imap_host, imap_port, username) = (?2, ?3, ?4)",
            params![
                id,
                imap_host,
                imap_port,
                username,
                cut(&folder, 500),
                validity,
                handled,
                problem.as_ref().map(Text::keep).unwrap_or_default(),
                i18n::now(),
            ],
        )?;
        Ok(())
    })
}

// --- Scheduled re-scans --------------------------------------------------------------------------

/// The connections to scan now: those the Operator switched re-scans on for, of Subjects with
/// consent, each at most once in 6 hours (since the last attempt, so one that fails is not asked
/// more often).
pub fn due_connections(db: &Db, now: Timestamp) -> rusqlite::Result<Vec<Connection>> {
    Connection::all(
        db,
        "WHERE scheduled_rescans AND mailbox_id IN (SELECT m.id FROM subjects_mailbox m \
         JOIN subjects_consent c ON c.subject_id = m.subject_id AND c.withdrawn_at IS NULL WHERE m.mode = 'live') \
         AND (last_attempt_at IS NULL OR last_attempt_at <= ?1) ORDER BY last_attempt_at, id",
        [now - SignedDuration::from_hours(RESCAN_HOURS)],
    )
}

/// Start a scan of every mailbox that is due. Each runs on its own thread, so a slow server holds
/// nothing up. Reads mail; never sends anything.
pub fn rescan_live_mailboxes(app: &Arc<App>) -> Outcome {
    app.with_db(|db| {
        for connection in due_connections(db, i18n::now())? {
            match scan(app, db, connection) {
                // Still due at the next minute, or consent was withdrawn just now.
                Ok(_) | Err(CaseError::Say(_) | CaseError::Consent(_)) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    })
}
