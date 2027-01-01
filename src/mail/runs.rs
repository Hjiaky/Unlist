// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Imports and live scans: one at a time for each Subject, each on a thread of its own.
//!
//! Nothing is read without the Subject's active consent. Messages are read outside any transaction;
//! the run's counts are saved as it goes, for the page that shows them, and what was found is
//! written in one transaction at the end. So a program that ends in the middle leaves only an
//! unfinished run and the uploaded file behind, and the next start cleans up both (`clean_up`).

use std::{
    fs::{self, File},
    io::BufReader,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::Arc,
    thread,
    time::Duration,
};

use rusqlite::{Connection as Db, params};

use super::{connections, findings::Findings};
use crate::{
    cases::CaseError,
    db,
    i18n::{self, Text, tr_fmt},
    llm::{self, redaction::Redactor},
    mbox,
    message::Message,
    model::{Connection, ImportRun, Record, Subject},
    replies::{Matcher, Source, ingest},
    reply_text::parse,
    scanner::{self, ScanResult, cut},
    subjects::require_consent,
    web::{
        App,
        forms::{INCOMING, Upload},
    },
};

const PROGRESS: i64 = 500; // messages between two looks at the database
const AGAIN: Duration = Duration::from_secs(5); // before trying again to say that a run failed

/// The page shows these to whoever reads it, so they are stored with their values.
fn stopped(error: impl std::fmt::Display) -> Text {
    Text::new("Reading the mail stopped: {error}").with("error", cut(&error.to_string(), 500))
}

impl ImportRun {
    pub fn is_running(&self) -> bool {
        self.finished_at.is_none() && self.failure.is_empty()
    }

    pub fn latest(db: &Db, subject: i64) -> rusqlite::Result<Option<Self>> {
        Self::first(db, "WHERE subject_id = ?1 ORDER BY started_at DESC, id DESC", [subject])
    }
}

/// Why a run ends before its time.
#[derive(Debug)]
pub enum Stop {
    /// Its Subject was deleted: there is nobody to tell.
    Gone,
    Because(Text),
}

impl From<Text> for Stop {
    fn from(text: Text) -> Self {
        Self::Because(text)
    }
}

impl From<rusqlite::Error> for Stop {
    fn from(error: rusqlite::Error) -> Self {
        Self::Because(stopped(error))
    }
}

impl From<std::io::Error> for Stop {
    fn from(error: std::io::Error) -> Self {
        Self::Because(stopped(error))
    }
}

/// Note down a new run. Refused without consent, and while another one of the Subject's is running.
/// Expects the caller's `db::write` transaction.
pub fn start(
    db: &Db,
    subject: &Subject,
    source: &str,
    mailbox: Option<i64>,
    filename: &str,
) -> Result<ImportRun, CaseError> {
    require_consent(db, subject)?;
    let another = "WHERE subject_id = ?1 AND finished_at IS NULL AND failure = ''";
    if ImportRun::first(db, another, [subject.id])?.is_some() {
        let running = "An import or scan of {name}'s mail is still running. Wait until it has finished.";
        return Err(CaseError::Say(tr_fmt(running, &[("name", &subject.name)])));
    }
    Ok(db.query_row(
        "INSERT INTO mail_importrun (source, filename, started_at, total, authenticated, personal_skipped, \
         unauthenticated_skipped, spam_skipped, duplicates, errors, failure, mailbox_id, subject_id) \
         VALUES (?1, ?2, ?3, 0, 0, 0, 0, 0, 0, 0, '', ?4, ?5) RETURNING *",
        params![source, filename, i18n::now(), mailbox, subject.id],
        ImportRun::read,
    )?)
}

/// Import an uploaded mbox file on a thread of its own, which deletes the file at the end.
pub fn import(
    app: &Arc<App>,
    db: &mut Db,
    subject: &Subject,
    mailbox: Option<i64>,
    mut upload: Upload,
) -> Result<ImportRun, CaseError> {
    // Named after the Subject, so that deleting the Subject finds it; not copied, it can be huge.
    let name = upload.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let path = upload.path.with_file_name(format!("{}-{name}", subject.id));
    fs::rename(&upload.path, &path)?;
    upload.path = path;
    let filename = upload.name.rsplit(['/', '\\']).next().unwrap_or_default();
    let change = db::write(db)?;
    let run = start(&change, subject, "mbox", mailbox, &cut(filename, 255))?;
    change.commit()?;
    let take = replies(app, subject.id, Source::Mbox);
    Run::new(app, run.clone(), subject.clone(), None).on_a_thread(db, move |run| run.read_mbox(&upload.path, take))?;
    Ok(run)
}

/// Takes in one message, if it answers one of the Subject's Cases. An error means that it could not
/// be stored now and should be tried again; a message that makes no sense is no error.
pub trait TakeReply: FnMut(&Matcher, &Message, &[u8]) -> Result<(), CaseError> {}
impl<F: FnMut(&Matcher, &Message, &[u8]) -> Result<(), CaseError>> TakeReply for F {}

/// What is called with every message of an import, and with each one of a live scan that may be an
/// answer. The language model, if there is one, is asked before anything is written.
pub fn replies(app: &Arc<App>, subject: i64, source: Source) -> impl TakeReply + use<> {
    let app = app.clone();
    move |matcher: &Matcher, message: &Message, raw: &[u8]| {
        if !matcher.wants(&parse(message)) {
            return Ok(()); // almost every message of an import: the database is not even opened
        }
        app.with_db(|db| {
            let (settings, subject) = (llm::settings(db)?, Subject::get(db, subject)?);
            let redactor = Redactor::for_subject(db, &subject, &[], "")?;
            let suggest = |_: &str, body: &str, _: bool| llm::suggest(&settings, &redactor, body);
            ingest(db, &app.data, matcher, message, raw, source, &suggest).map(drop)
        })
    }
}

/// Work on a message that a stranger wrote. Should it ever panic, the message counts as unreadable
/// and the run goes on.
pub fn attempt<T>(work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work)).ok()
}

/// A run as its thread sees it.
pub struct Run {
    pub app: Arc<App>,
    pub row: ImportRun,
    pub subject: Subject,
    /// Of a live scan.
    pub connection: Option<Connection>,
}

impl Run {
    pub fn new(app: &Arc<App>, row: ImportRun, subject: Subject, connection: Option<Connection>) -> Self {
        Self { app: app.clone(), row, subject, connection }
    }

    pub fn on_a_thread(
        self,
        db: &mut Db,
        work: impl FnOnce(&mut Self) -> Result<(), Stop> + Send + 'static,
    ) -> rusqlite::Result<()> {
        let row = self.row.clone();
        let thread = thread::Builder::new().name(format!("mail-run-{}", row.id));
        match thread.spawn(move || self.work(work)) {
            Ok(_) => Ok(()),
            Err(error) => note_failure(db, &row, None, &stopped(error)),
        }
    }

    /// Do the work, and note down why if it ends early.
    pub fn work(mut self, work: impl FnOnce(&mut Self) -> Result<(), Stop>) {
        let ended = catch_unwind(AssertUnwindSafe(|| work(&mut self)));
        let ended = ended.unwrap_or_else(|_| Err(stopped("a fault in Unlist").into())); // it is in the log
        if let Err(Stop::Because(problem)) = ended {
            // For as long as it takes: until then the run counts as running, and no other can start.
            while let Err(error) =
                self.app.with_db(|db| note_failure(db, &self.row, self.connection.as_ref(), &problem))
            {
                eprintln!("Unlist: could not note down that an import ended: {error}");
                thread::sleep(AGAIN);
            }
        }
    }

    /// What is known before the first message.
    pub fn begin(&self) -> Result<(Findings, Matcher), Stop> {
        self.app.with_db(|db| {
            self.check(db)?;
            Ok((Findings::new(db, self.subject.id)?, Matcher::new(db, self.subject.id)?))
        })
    }

    /// Whether the run may go on: its Subject and the mailbox are still there, and so is consent.
    pub fn check(&self, db: &Db) -> Result<(), Stop> {
        // By its time as well: after a restored backup the same number can be another run.
        let which = "WHERE id = ?1 AND started_at = ?2 AND finished_at IS NULL AND failure = ''";
        if ImportRun::first(db, which, params![self.row.id, self.row.started_at])?.is_none() {
            return Err(Stop::Gone);
        }
        if !self.subject.has_active_consent(db)? {
            let text = "{name} has no active consent; nothing may be drafted until it is recorded.";
            return Err(Text::new(text).with("name", self.subject.name.as_str()).into());
        }
        if let Some(connection) = &self.connection
            && Connection::first(db, "WHERE id = ?1", [connection.id])?.is_none()
        {
            return Err(Text::new("The mailbox was disconnected.").into());
        }
        Ok(())
    }

    /// Count a message (`None`: nobody can read it), and look at the database now and then.
    pub fn add(&mut self, findings: &mut Findings, found: Option<ScanResult>) -> Result<(), Stop> {
        findings.add(&mut self.row, found);
        if self.row.total % PROGRESS != 0 {
            return Ok(());
        }
        self.app.with_db(|db| {
            self.check(db)?;
            Ok(self.save_counts(db)?)
        })
    }

    fn save_counts(&self, db: &Db) -> rusqlite::Result<()> {
        let row = &self.row;
        db.execute(
            "UPDATE mail_importrun SET total = ?2, authenticated = ?3, personal_skipped = ?4, \
             unauthenticated_skipped = ?5, spam_skipped = ?6, duplicates = ?7, errors = ?8 WHERE id = ?1",
            params![
                row.id,
                row.total,
                row.authenticated,
                row.personal_skipped,
                row.unauthenticated_skipped,
                row.spam_skipped,
                row.duplicates,
                row.errors,
            ],
        )?;
        Ok(())
    }

    /// Write down everything that was found, together with what `also` adds. `problem`: what the
    /// Operator has to know although the run came to its end.
    pub fn finish(
        &self,
        findings: &mut Findings,
        problem: Option<&Text>,
        also: impl FnOnce(&Db) -> rusqlite::Result<()>,
    ) -> Result<(), Stop> {
        self.app.with_db(|db| {
            let change = db::write(db)?;
            self.check(&change)?;
            findings.record(&change, self.subject.id)?;
            self.save_counts(&change)?;
            change.execute(
                "UPDATE mail_importrun SET finished_at = ?2, filename = ?3, failure = ?4 WHERE id = ?1",
                params![self.row.id, i18n::now(), self.row.filename, problem.map(Text::keep).unwrap_or_default()],
            )?;
            also(&change)?;
            Ok(change.commit()?)
        })
    }

    /// Read an mbox file, which can be larger than the memory.
    pub fn read_mbox(&mut self, path: &Path, mut take: impl TakeReply) -> Result<(), Stop> {
        let (mut findings, matcher) = self.begin()?;
        let mut lost = None;
        for raw in mbox::messages(BufReader::with_capacity(256 * 1024, File::open(path)?)) {
            let found = raw?.and_then(|raw| {
                attempt(|| {
                    let message = raw.read();
                    (scanner::scan(&message, &findings.own), take(&matcher, &message, &raw.bytes))
                })
            });
            let found = found.map(|(found, taken)| {
                lost = lost.take().or(taken.err());
                found
            });
            self.add(&mut findings, found)?;
        }
        let problem = lost.map(|error| {
            let text = "Some replies could not be stored ({error}). Import the file again: nothing is counted twice.";
            Text::new(text).with("error", cut(&error.to_string(), 500))
        });
        self.finish(&mut findings, problem.as_ref(), |_| Ok(()))
    }
}

/// Say why a run ended. Does nothing if the run is gone.
fn note_failure(db: &mut Db, run: &ImportRun, connection: Option<&Connection>, problem: &Text) -> rusqlite::Result<()> {
    let change = db::write(db)?;
    let query = "UPDATE mail_importrun SET failure = ?3 WHERE id = ?1 AND started_at = ?2 AND finished_at IS NULL \
                 AND failure = ''";
    if change.execute(query, params![run.id, run.started_at, problem.keep()])? > 0
        && let Some(connection) = connection
    {
        connections::record_problem(&change, connection.id, Some(problem))?;
    }
    change.commit()
}

/// Mark every run that is still open as interrupted: the program ended in the middle of it, or the
/// backup it comes from was made meanwhile.
pub fn mark_interrupted(db: &Db) -> rusqlite::Result<()> {
    for (source, text) in [
        ("mbox", "The import was interrupted (Unlist restarted). Import the file again."),
        ("imap", "The scan was interrupted (Unlist restarted). Scan the mailbox again."),
    ] {
        db.execute(
            "UPDATE mail_importrun SET failure = ?2 WHERE finished_at IS NULL AND failure = '' AND source = ?1",
            params![source, Text::new(text).keep()],
        )?;
    }
    Ok(())
}

/// Once, at the start of the program, when no import can be running: mark what was interrupted, and
/// remove the uploaded files it left behind.
pub fn clean_up(db: &Db, data: &Path) -> rusqlite::Result<()> {
    for entry in fs::read_dir(data.join(INCOMING)).into_iter().flatten().flatten() {
        if let Err(error) = fs::remove_file(entry.path()) {
            eprintln!("Unlist: could not remove the upload {}: {error}", entry.path().display());
        }
    }
    mark_interrupted(db)
}
