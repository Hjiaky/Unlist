// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The one database file.

use std::{path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::files;

pub const FILE: &str = "unlist.sqlite3";

/// Each step takes the database from its index to the next version. Only ever add to the end.
const STEPS: &[&str] = &[
    include_str!("schema.sql"),
    "ALTER TABLE organizations_organization ADD COLUMN recognises_by text NOT NULL DEFAULT '[]'",
    "DROP TABLE IF EXISTS core_loginfailure", // in the first databases; a backup must have exactly these tables
];

/// The version of the database this program works with.
pub const VERSION: usize = STEPS.len();

#[derive(Debug)]
pub enum OpenError {
    Sqlite(rusqlite::Error),
    /// Written by a newer Unlist: this one could damage it.
    Newer(usize),
}

impl From<rusqlite::Error> for OpenError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Sqlite(error) => error.fmt(f),
            Self::Newer(version) => {
                write!(f, "This data was written by a newer Unlist (version {version} of the database). Update Unlist.")
            }
        }
    }
}

impl std::error::Error for OpenError {}

/// The database that is there. Only `open` makes one.
pub fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::default() - OpenFlags::SQLITE_OPEN_CREATE)?;
    db.busy_timeout(Duration::from_secs(20))?;
    // secure_delete: overwrite deleted rows, so a deleted Subject leaves no text in free pages.
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON; \
         PRAGMA trusted_schema=OFF;",
    )?;
    Ok(db)
}

pub fn version(db: &Connection) -> rusqlite::Result<usize> {
    db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0)).map(|version| version as usize)
}

/// Open the database and bring it up to this version. Once, at the start.
pub fn open(path: &Path) -> Result<Connection, OpenError> {
    let _ = files::create_private(path); // SQLite would make it readable for everybody; it may exist
    let mut db = connect(path)?;
    let version = version(&db)?;
    if version > VERSION {
        return Err(OpenError::Newer(version));
    }
    for (index, step) in STEPS.iter().enumerate().skip(version) {
        let change = write(&mut db)?;
        change.execute_batch(step)?;
        change.pragma_update(None, "user_version", (index + 1) as u32)?;
        change.commit()?;
    }
    Ok(db)
}

/// A transaction that holds the write lock from its start, so what it reads stays true until it
/// commits. Never talk to the network inside one.
pub fn write(db: &mut Connection) -> rusqlite::Result<Transaction<'_>> {
    db.transaction_with_behavior(TransactionBehavior::Immediate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_database_is_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(FILE);
        let db = open(&path).unwrap();
        db.execute("INSERT INTO operator VALUES (1, 'jana', 'x')", []).unwrap();
        drop(db);
        drop(open(&path).unwrap()); // opening again changes nothing
        connect(&path).unwrap().pragma_update(None, "user_version", 99).unwrap();
        assert!(matches!(open(&path), Err(OpenError::Newer(99))));
    }
}
