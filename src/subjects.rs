// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The people Unlist acts for, what they agreed to, and forgetting them.

use std::{fs, path::Path};

use jiff::Timestamp;
use rusqlite::{Connection, params};

use crate::{
    db,
    i18n::{self, tr, tr_fmt, trc},
    model::{Consent, Detail, Mailbox, Record, Subject},
    organizations::overrides,
    web::forms::INCOMING,
};

const ADULT_AGE: i64 = 18;
const OWN_INVOLVEMENT_AGE: i64 = 12;

const SCOPE_VERSION: &str = "1";
/// Stored with each consent in English, as agreed to; only shown translated.
pub const SCOPE: &str = "Import the Subject's mail; send Access Requests and Removal Requests from the Subject's address \
                         (each approved by the Operator first); read and store the replies; draft Complaints.";

/// Nothing may be drafted, sent or read for a Subject who did not agree, or not any more.
#[derive(Debug)]
pub struct ConsentRequired(pub String);

impl std::fmt::Display for ConsentRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let text = "{name} has no active consent; nothing may be drafted until it is recorded.";
        f.write_str(&tr_fmt(text, &[("name", &self.0)]))
    }
}

impl std::error::Error for ConsentRequired {}

impl Subject {
    /// From the year of birth alone: this year minus that year.
    pub fn age(&self) -> Option<i64> {
        Some(i64::from(i18n::today().year()) - self.year_of_birth?)
    }

    pub fn is_child(&self) -> bool {
        self.age().is_some_and(|age| age < ADULT_AGE)
    }

    pub fn needs_own_involvement(&self) -> bool {
        self.is_child() && self.age().is_some_and(|age| age >= OWN_INVOLVEMENT_AGE)
    }

    pub fn consent(&self, db: &Connection) -> rusqlite::Result<Option<Consent>> {
        Consent::first(db, "WHERE subject_id = ?1 AND withdrawn_at IS NULL ORDER BY given_at DESC, id DESC", [self.id])
    }

    pub fn has_active_consent(&self, db: &Connection) -> rusqlite::Result<bool> {
        Ok(self.consent(db)?.is_some())
    }

    pub fn mailboxes(&self, db: &Connection) -> rusqlite::Result<Vec<Mailbox>> {
        Mailbox::all(db, "WHERE subject_id = ?1 ORDER BY id", [self.id])
    }

    pub fn details(&self, db: &Connection) -> rusqlite::Result<Vec<Detail>> {
        Detail::all(db, "WHERE subject_id = ?1 ORDER BY kind, id", [self.id])
    }
}

impl Consent {
    /// The scope without its version number, in the reader's language if it is a current text.
    pub fn scope_text(&self) -> String {
        tr(self.scope.split_once(": ").map_or(self.scope.as_str(), |(_, text)| text))
    }
}

pub const DETAIL_KINDS: [(&str, &str); 4] = [
    ("customer_number", "Customer number"),
    ("previous_address", "Previous address"),
    ("date_of_birth", "Date of birth"),
    ("other", "Other"),
];

impl Detail {
    pub fn kind_label(&self) -> String {
        DETAIL_KINDS.iter().find(|(kind, _)| *kind == self.kind).map_or(String::new(), |(_, label)| tr(label))
    }
}

pub fn all(db: &Connection) -> rusqlite::Result<Vec<Subject>> {
    Subject::all(db, "ORDER BY name, id", [])
}

pub fn add(
    db: &mut Connection,
    name: &str,
    country: &str,
    email: &str,
    born: Option<i64>,
    parent: &str,
) -> rusqlite::Result<i64> {
    let change = db::write(db)?;
    change.execute(
        "INSERT INTO subjects_subject (name, country, year_of_birth, parental_responsibility, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![name, country, born, parent, Timestamp::now()],
    )?;
    let id = change.last_insert_rowid();
    add_mailbox(&change, id, email)?;
    change.commit()?;
    Ok(id)
}

/// False if the address is listed already.
pub fn add_mailbox(db: &Connection, subject: i64, email: &str) -> rusqlite::Result<bool> {
    let added = db.execute(
        "INSERT INTO subjects_mailbox (email, mode, subject_id) SELECT ?1, 'import', ?2 WHERE NOT EXISTS \
         (SELECT 1 FROM subjects_mailbox WHERE subject_id = ?2 AND lower(email) = lower(?1))",
        params![email, subject],
    )?;
    Ok(added > 0)
}

pub fn require_consent(db: &Connection, subject: &Subject) -> Result<(), crate::cases::CaseError> {
    if subject.has_active_consent(db)? { Ok(()) } else { Err(ConsentRequired(subject.name.clone()).into()) }
}

/// Record that the Subject (or a parent) agreed to the current scope. Once: a second click changes nothing.
pub fn record_consent(db: &mut Connection, subject: &Subject, given_by: &str) -> rusqlite::Result<()> {
    let change = db::write(db)?;
    if !subject.has_active_consent(&change)? {
        change.execute(
            "INSERT INTO subjects_consent (given_by, given_at, scope, subject_id) VALUES (?1, ?2, ?3, ?4)",
            params![given_by, Timestamp::now(), format!("v{SCOPE_VERSION}: {SCOPE}"), subject.id],
        )?;
    }
    change.commit()
}

/// Withdraw consent, stop every Case of the Subject and scan their mailboxes no more, together or not
/// at all.
pub fn withdraw_consent(db: &mut Connection, subject: &Subject) -> Result<(), crate::cases::CaseError> {
    let change = db::write(db)?;
    change.execute(
        "UPDATE subjects_consent SET withdrawn_at = ?1 WHERE subject_id = ?2 AND withdrawn_at IS NULL",
        params![Timestamp::now(), subject.id],
    )?;
    change.execute(
        "UPDATE mail_mailboxconnection SET scheduled_rescans = 0 \
         WHERE mailbox_id IN (SELECT id FROM subjects_mailbox WHERE subject_id = ?1)",
        [subject.id],
    )?;
    crate::cases::stop_all(&change, subject.id, "consent withdrawn")?;
    change.commit()?;
    Ok(())
}

// --- Forgetting a Subject ------------------------------------------------------------------------

/// Erase everything about a Subject that Unlist holds, apart from backups. Returns one sentence for
/// each thing that could not be erased.
pub fn delete(db: &mut Connection, data: &Path, subject: &Subject) -> rusqlite::Result<Vec<String>> {
    let change = db::write(db)?;
    let id = subject.id;
    // From the leaves to the root: the tables do not delete each other's rows by themselves.
    for statement in [
        "UPDATE cases_reply SET raw_attachment_id = NULL WHERE subject_id = ?1",
        "DELETE FROM cases_attachment WHERE case_id IN (SELECT id FROM cases_case WHERE subject_id = ?1)",
        "DELETE FROM cases_reply WHERE subject_id = ?1",
        "DELETE FROM cases_draft WHERE case_id IN (SELECT id FROM cases_case WHERE subject_id = ?1)",
        "DELETE FROM cases_caseevent WHERE case_id IN (SELECT id FROM cases_case WHERE subject_id = ?1)",
        "DELETE FROM cases_case WHERE subject_id = ?1",
        "DELETE FROM mail_discovery WHERE subject_id = ?1",
        "DELETE FROM mail_unassignedsender WHERE subject_id = ?1",
        "DELETE FROM mail_seenmessage WHERE subject_id = ?1",
        "DELETE FROM mail_importrun WHERE subject_id = ?1",
        "DELETE FROM mail_mailboxconnection WHERE mailbox_id IN (SELECT id FROM subjects_mailbox WHERE subject_id = ?1)",
        "DELETE FROM stats_monthlysnapshot WHERE subject_id = ?1",
        "DELETE FROM subjects_mailbox WHERE subject_id = ?1",
        "DELETE FROM subjects_identifyingdetail WHERE subject_id = ?1",
        "DELETE FROM subjects_consent WHERE subject_id = ?1",
        "DELETE FROM subjects_subject WHERE id = ?1",
    ] {
        change.execute(statement, [id])?;
    }
    overrides::remove_unused_stubs(&change)?; // Organizations known only from this Subject's mail
    change.commit()?; // files only now: the delete might still have failed
    let mut problems = Vec::new();
    remove(&data.join("attachments").join(id.to_string()), &mut problems);
    for entry in fs::read_dir(data.join(INCOMING)).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(&format!("{id}-")) {
            remove(&entry.path(), &mut problems);
        }
    }
    // The write-ahead log still holds the rows as they were: copy it into the database and empty it.
    if db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get::<_, bool>(0))? {
        problems.push(tr("Unlist was busy, so traces may stay in unlist.sqlite3-wal until Unlist is restarted."));
    }
    Ok(problems)
}

fn remove(path: &Path, problems: &mut Vec<String>) {
    let done = if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
    if let Err(error) = done
        && error.kind() != std::io::ErrorKind::NotFound
    {
        let text = "Some files could not be removed. Delete {path} by hand ({error}).";
        problems.push(tr_fmt(text, &[("path", &path.display()), ("error", &error)]));
    }
}

pub fn mode_label(mode: &str) -> String {
    if mode == "live" { tr("Live connection") } else { tr("Import only") }
}

pub fn given_by_label(given_by: &str) -> String {
    if given_by == "parent" { tr("A parent (for a child)") } else { tr("The Subject") }
}

/// "All", "Open" and "Done" for Cases, which German says differently than for other things.
pub fn cases_word(word: &str) -> String {
    trc("Cases", word)
}
