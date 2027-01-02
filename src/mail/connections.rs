// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Connecting and disconnecting a live mailbox, and testing its login.

use rusqlite::{Connection as Db, params};
use zeroize::Zeroizing;

use crate::{
    i18n::{self, Text},
    imap,
    model::{Connection, Record},
    organizations::Error,
    secrets, smtp,
};

/// What the Operator entered.
#[derive(Clone, Debug)]
pub struct Settings {
    pub imap_host: String,
    pub imap_port: i64,
    pub smtp_host: String,
    /// 465 (SSL/TLS) or 587 (STARTTLS).
    pub smtp_port: i64,
    pub username: String,
}

impl Settings {
    fn security(&self) -> &'static str {
        if self.smtp_port == 465 { "ssl" } else { "starttls" }
    }

    /// A connection with these settings that is not stored.
    pub fn unsaved(&self) -> Connection {
        Connection {
            id: 0,
            imap_host: self.imap_host.clone(),
            imap_port: self.imap_port,
            smtp_host: self.smtp_host.clone(),
            smtp_port: self.smtp_port,
            smtp_security: self.security().to_owned(),
            username: self.username.clone(),
            password_encrypted: String::new(),
            scheduled_rescans: false,
            folder: String::new(),
            uidvalidity: None,
            last_uid: 0,
            last_scan_at: None,
            last_attempt_at: None,
            last_error: String::new(),
            created_at: i18n::now(),
            mailbox_id: 0,
        }
    }
}

pub fn of_mailbox(db: &Db, mailbox: i64) -> rusqlite::Result<Option<Connection>> {
    Connection::first(db, "WHERE mailbox_id = ?1", [mailbox])
}

/// What a stored password is bound to: it opens for no other server.
fn place(mailbox: i64, imap_host: &str, smtp_host: &str) -> String {
    format!("mailbox {mailbox} at {imap_host} and {smtp_host}")
}

/// The stored app password. The error is for the Operator.
pub fn password(connection: &Connection) -> Result<Zeroizing<String>, Text> {
    match secrets::decrypt(
        &connection.password_encrypted,
        &place(connection.mailbox_id, &connection.imap_host, &connection.smtp_host),
    ) {
        Ok(password) => Ok(Zeroizing::new(password)),
        Err(error) => {
            let unreadable = Text::new("The stored app password cannot be read ({error}) Enter it again.");
            Err(unreadable.with("error", error.text()))
        }
    }
}

/// Create or change the mailbox's connection, and use the mailbox live. `password` may be empty
/// when one is stored already for these servers. Expects the caller's `db::write` transaction.
pub fn save(db: &Db, mailbox: i64, settings: &Settings, password: &str) -> Result<(), Error> {
    let Settings { imap_host, imap_port, smtp_host, smtp_port, username } = settings;
    let sealed = match password {
        "" => None,
        password => Some(
            secrets::encrypt(password, &place(mailbox, imap_host, smtp_host))
                .map_err(|error| Error::Said(error.to_string()))?,
        ),
    };
    db.execute(
        "UPDATE mail_mailboxconnection SET password_encrypted = '' \
         WHERE mailbox_id = ?1 AND (imap_host, smtp_host) != (?2, ?3)",
        params![mailbox, imap_host, smtp_host],
    )?;
    // Another server or user name means another mailbox: its message numbers mean nothing here.
    db.execute(
        "UPDATE mail_mailboxconnection SET folder = '', uidvalidity = NULL, last_uid = 0 \
         WHERE mailbox_id = ?1 AND (imap_host, imap_port, username) != (?2, ?3, ?4)",
        params![mailbox, imap_host, imap_port, username],
    )?;
    db.execute(
        "INSERT INTO mail_mailboxconnection (mailbox_id, imap_host, imap_port, smtp_host, smtp_port, smtp_security, \
         username, password_encrypted, scheduled_rescans, folder, last_uid, last_error, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, COALESCE(?8, ''), 0, '', 0, '', ?9) \
         ON CONFLICT (mailbox_id) DO UPDATE SET imap_host = ?2, imap_port = ?3, smtp_host = ?4, smtp_port = ?5, \
         smtp_security = ?6, username = ?7, password_encrypted = COALESCE(?8, password_encrypted), last_error = ''",
        params![
            mailbox,
            imap_host,
            imap_port,
            smtp_host,
            smtp_port,
            settings.security(),
            username,
            sealed,
            i18n::now()
        ],
    )?;
    db.execute("UPDATE subjects_mailbox SET mode = 'live' WHERE id = ?1", [mailbox])?;
    Ok(())
}

/// Forget the connection with its password, and use the mailbox only for imports again.
pub fn disconnect(db: &Db, mailbox: i64) -> rusqlite::Result<()> {
    db.execute("DELETE FROM mail_mailboxconnection WHERE mailbox_id = ?1", [mailbox])?;
    db.execute("UPDATE subjects_mailbox SET mode = 'import' WHERE id = ?1", [mailbox])?;
    Ok(())
}

/// Log in to IMAP and SMTP and out again: nothing is read, sent or stored. Gives for each its problem,
/// if it has one. `password`: as `password` gives it.
pub fn test(connection: &Connection, password: Result<Zeroizing<String>, Text>) -> Vec<(&'static str, Option<Text>)> {
    match password {
        Ok(password) => vec![
            ("IMAP", imap::test_login(connection, &password).err()),
            ("SMTP", smtp::test_login(connection, &password).err()),
        ],
        Err(unreadable) => vec![("IMAP", Some(unreadable))],
    }
}

/// Keep the last problem with a connection for its page; `None` if all is well. It may be gone by now.
pub fn record_problem(db: &Db, connection: i64, problem: Option<&Text>) -> rusqlite::Result<()> {
    let problem = problem.map(Text::keep).unwrap_or_default();
    db.execute("UPDATE mail_mailboxconnection SET last_error = ?2 WHERE id = ?1", params![connection, problem])?;
    Ok(())
}
