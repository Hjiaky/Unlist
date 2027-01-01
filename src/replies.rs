// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Replies: put incoming mail on a Case, suggest the outcome, let the Operator confirm (spec section 7).
//!
//! `ingest` takes in one message. Matching, in this order:
//!
//! 1. `In-Reply-To` or `References` (or, for a bounce, the `Message-ID` that came back) name a draft.
//! 2. The subject line holds a Case's reference code, as a ticket system answering in a new thread keeps it.
//! 3. The sender's authenticated domain belongs to an Organization with exactly one open Case of this
//!    Subject, whose first request was sent before. Newsletters never match this way.
//! 4. Otherwise it waits without a Case, but only if it is plausibly related: it carries something
//!    like a reference code, or comes (not as a newsletter, and after the first request was sent) from
//!    an Organization with a Case. Anything else is not stored at all: years of a shop's order mail
//!    must not flood the list.
//!
//! A message without a usable date is never matched by its sender, and a date in the future counts as
//! now. Mail from the Subject's own addresses (their requests, perhaps with an ID attached) and
//! Unlist's own drafts are never taken in, and no message is taken in twice.
//!
//! Then:
//!
//! - A bounce that returns the last email of the Case, by its Message-ID, which only the Subject and the
//!   recipient's side know, is recorded: the Case is undeliverable. One that returns an older email is
//!   not taken in, because the newer one counts. Any other bounce is only a suggestion.
//! - An automatic reply becomes a note on the Case. Nothing else changes.
//! - Everything else gets a suggested outcome and waits. Nothing changes on a guess: `confirm` records
//!   what the Operator chose, dated the day the reply came.
//!
//! The suggestion, the text and the files are worked out before the transaction. The language model is
//! asked once for each reply: neither matching it later nor assigning it changes what it says.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};

use jiff::civil::Date;
use rusqlite::{Connection, Transaction, params};
use serde::Serialize;
use serde_json::json;

use crate::{
    cases::{Answer, CaseError, add_note, change, record_outcome},
    domains,
    i18n::{Text, local_date, now, tr},
    lifecycle::{Action, State},
    message::Message,
    model::{Attachment, Case, Draft, DraftStatus, Organization, Record, Reply, Subject},
    reply_text::{
        DeliveryReport, FilePart, Parsed, Suggestion, body_text, delivery_report, file_parts, normalise_message_id,
        parse, rules_suggestion,
    },
    scanner::{self, cut},
    storage::{self, Content},
};

/// Asked before the keyword rules: what a reply says, by its subject line, its text, and whether files
/// came with it. Without a language model: `&|_, _, _| None`.
pub type Suggest<'a> = &'a dyn Fn(&str, &str, bool) -> Option<Suggestion>;

/// Where a message comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// The live mailbox.
    Imap,
    /// A file with a mailbox.
    Mbox,
    /// Uploaded by the Operator on the page of this Case, so nothing is matched.
    Upload { case: i64 },
}

/// What became of a message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ingested {
    /// The number of the new reply.
    Stored(i64),
    NotForUs(Why),
}

/// Why a message was not taken in, for good.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    NoConsent,
    /// From the Subject's own address, or one of Unlist's own drafts.
    Own,
    Unrelated,
    /// A bounce of an email after which another one was sent.
    Superseded,
    Duplicate,
}

// --- Matching ------------------------------------------------------------------------------------

struct Known {
    open: bool,
    first_sent: Option<Date>,
}

/// What matching has to know about one Subject's Cases. Build one for each upload, import or scan.
pub struct Matcher {
    subject: i64,
    consented: bool,
    own_addresses: HashSet<String>,
    cases: HashMap<i64, Known>,
    references: HashMap<String, i64>,
    /// By Message-ID: the Case, and whether the draft was sent.
    drafts: HashMap<String, (i64, bool)>,
    /// The Cases by the registrable domains their Organizations mail from, as far as Unlist knows them.
    domains: HashMap<String, BTreeSet<i64>>,
}

impl Matcher {
    pub fn new(db: &Connection, subject: i64) -> rusqlite::Result<Self> {
        let mut first_sent: HashMap<i64, Date> = db
            .prepare(
                "SELECT e.case_id, MIN(e.occurred_on) FROM cases_caseevent e JOIN cases_case c ON c.id = e.case_id \
                 WHERE c.subject_id = ?1 AND e.kind = 'sent' GROUP BY e.case_id",
            )?
            .query_map([subject], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let (mut cases, mut references) = (HashMap::new(), HashMap::new());
        for case in Case::all(db, "WHERE subject_id = ?1", [subject])? {
            let open = !matches!(case.state, State::Resting | State::Closed);
            cases.insert(case.id, Known { open, first_sent: first_sent.remove(&case.id) });
            references.insert(case.reference, case.id);
        }
        let drafts = "WHERE message_id != '' AND case_id IN (SELECT id FROM cases_case WHERE subject_id = ?1)";
        let drafts = Draft::all(db, drafts, [subject])?
            .into_iter()
            .map(|draft| (normalise_message_id(&draft.message_id), (draft.case_id, draft.status == DraftStatus::Sent)))
            .collect();
        let mut domains: HashMap<String, BTreeSet<i64>> = HashMap::new();
        let mut places = db.prepare(
            "WITH o AS (SELECT c.id AS case_id, o.* FROM cases_case c \
                 JOIN organizations_organization o ON o.id = c.organization_id WHERE c.subject_id = ?1) \
             SELECT case_id, email FROM o UNION SELECT case_id, web FROM o \
             UNION SELECT case_id, CAST(value AS TEXT) FROM o, json_each(o.domains) \
             UNION SELECT case_id, d.domain FROM o JOIN organizations_domain d ON d.organization_id = o.id",
        )?;
        let mut places = places.query([subject])?;
        while let Some(place) = places.next()? {
            let (case, place): (i64, String) = (place.get(0)?, place.get(1)?);
            let domain = domains::registrable_domain(&place)
                .filter(|domain| !domains::is_ambiguous(domain) && !scanner::is_personal_domain(domain));
            if let Some(domain) = domain {
                domains.entry(domain).or_default().insert(case);
            }
        }
        let own_addresses = db
            .prepare("SELECT email FROM subjects_mailbox WHERE subject_id = ?1")?
            .query_map([subject], |row| row.get::<_, String>(0))?
            .map(|email| Ok(email?.to_lowercase()))
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self { subject, consented: consents(db, subject)?, own_addresses, cases, references, drafts, domains })
    }

    /// For a scan that reads the headers first: whether the whole message has to be fetched. A
    /// delivery report says only in its parts what came back.
    pub fn wants(&self, headers: &Parsed) -> bool {
        self.consented
            && !self.is_own(headers)
            && (headers.report.is_some() || self.find(headers).is_some() || self.is_plausible(headers))
    }

    fn is_own(&self, parsed: &Parsed) -> bool {
        self.own_addresses.contains(&parsed.from_address)
            || self.drafts.contains_key(&normalise_message_id(&parsed.message_id))
    }

    /// The Case a message belongs to, and how that is known.
    fn find(&self, parsed: &Parsed) -> Option<(i64, &'static str)> {
        let returned = parsed.report.iter().flat_map(|report| &report.original_ids);
        if let Some((case, _)) = parsed.thread_ids.iter().chain(returned).find_map(|id| self.drafts.get(id)) {
            return Some((*case, "in_reply_to"));
        }
        if let Some(case) = parsed.codes().iter().find_map(|code| self.references.get(code)) {
            return Some((*case, "reference"));
        }
        if !parsed.authenticated || parsed.bulk || parsed.report.is_some() {
            return None;
        }
        let mut open = self.cases_at(parsed).filter(|(_, case)| case.open);
        match (open.next(), open.next()) {
            (Some((id, case)), None) if case.first_sent_before(parsed) => Some((id, "sender_domain")),
            _ => None,
        }
    }

    /// Whether a message without a Case is worth showing.
    fn is_plausible(&self, parsed: &Parsed) -> bool {
        !parsed.codes().is_empty()
            || !parsed.bulk
                && parsed.report.is_none()
                && self.cases_at(parsed).any(|(_, case)| case.first_sent_before(parsed))
    }

    /// The Cases at the Organizations the sender's domain belongs to.
    fn cases_at(&self, parsed: &Parsed) -> impl Iterator<Item = (i64, &Known)> {
        let cases = parsed.sender_domain.as_ref().and_then(|domain| self.domains.get(domain));
        cases.into_iter().flatten().filter_map(|id| Some((*id, self.cases.get(id)?)))
    }

    /// A bounce of a sent draft, but not of the last one of its Case. A bounce of a letter nobody marked
    /// sent yet does not count as one: it says that the letter did leave.
    fn is_superseded(&self, db: &Connection, report: &DeliveryReport) -> rusqlite::Result<bool> {
        let drafts = report.original_ids.iter().filter_map(|id| self.drafts.get(id));
        let cases: Vec<i64> = drafts.filter(|(_, sent)| *sent).map(|(case, _)| *case).collect();
        for case in &cases {
            if returns_latest_draft(db, *case, report)? {
                return Ok(false);
            }
        }
        Ok(!cases.is_empty())
    }
}

impl Known {
    /// A message without a date may be years old.
    fn first_sent_before(&self, parsed: &Parsed) -> bool {
        self.first_sent.zip(parsed.date).is_some_and(|(sent, date)| sent <= local_date(date.min(now())))
    }
}

fn returns_latest_draft(db: &Connection, case: i64, report: &DeliveryReport) -> rusqlite::Result<bool> {
    let latest = Draft::first(db, "WHERE case_id = ?1 AND status = 'sent' ORDER BY sent_on DESC, id DESC", [case])?;
    let id = latest.map(|draft| normalise_message_id(&draft.message_id)).filter(|id| !id.is_empty());
    Ok(id.is_some_and(|id| report.original_ids.contains(&id)))
}

/// False too if the Subject was deleted meanwhile.
fn consents(db: &Connection, subject: i64) -> rusqlite::Result<bool> {
    Subject::first(db, "WHERE id = ?1", [subject])?.map_or(Ok(false), |subject| subject.has_active_consent(db))
}

// --- Taking a message in -------------------------------------------------------------------------

/// Take in one message if it belongs, or plausibly relates, to a Case of the matcher's Subject.
///
/// An error says nothing about the message: the database was locked, the disk full. Nothing is stored
/// then, and a scan has to stop there and start with the same message next time.
pub fn ingest(
    db: &mut Connection,
    data: &Path,
    matcher: &Matcher,
    message: &Message,
    raw: &[u8],
    source: Source,
    suggest: Suggest,
) -> Result<Ingested, CaseError> {
    use Ingested::{NotForUs, Stored};
    if !matcher.consented {
        return Ok(NotForUs(Why::NoConsent));
    }
    let parsed = parse(message);
    if matcher.is_own(&parsed) {
        return Ok(NotForUs(Why::Own));
    }
    let (case, matched_by) = match source {
        Source::Upload { case } if matcher.cases.contains_key(&case) => (Some(case), "operator"),
        Source::Upload { .. } => return Err(rusqlite::Error::QueryReturnedNoRows.into()), // another Subject's
        _ => match matcher.find(&parsed) {
            Some((case, how)) => (Some(case), how),
            None if matcher.is_plausible(&parsed) => (None, ""),
            None => return Ok(NotForUs(Why::Unrelated)),
        },
    };
    let uploaded = matches!(source, Source::Upload { .. });
    if let Some(report) = parsed.report.as_ref().filter(|_| !uploaded)
        && matcher.is_superseded(db, report)?
    {
        return Ok(NotForUs(Why::Superseded));
    }
    let key = parsed.dedup_key();
    if is_known(db, matcher.subject, &key)? {
        return Ok(NotForUs(Why::Duplicate)); // before anybody reads it
    }
    let kind = match &parsed.report {
        Some(report) if report.failed => "bounce",
        Some(_) => "auto_reply",
        None if parsed.auto_reply => "auto_reply",
        None => "reply",
    };
    let body = body_text(message);
    let files = files_of(kind, message);
    let suggestion = match kind {
        "reply" => suggest(&parsed.subject_line, &body, !files.is_empty())
            .filter(|found| Action::OUTCOMES.iter().any(|outcome| outcome.as_str() == found.outcome))
            .or_else(|| rules_suggestion(&parsed.subject_line, &body, !files.is_empty())),
        "bounce" => Some(bounce("Delivery status notification")),
        _ => None,
    };
    store(db, data, |db, written| {
        // Both may have changed while the language model thought.
        if !consents(db, matcher.subject)? {
            return Ok(NotForUs(Why::NoConsent));
        }
        if is_known(db, matcher.subject, &key)? {
            return Ok(NotForUs(Why::Duplicate));
        }
        let source = match source {
            Source::Imap => "imap",
            Source::Mbox => "mbox",
            Source::Upload { .. } => "upload",
        };
        db.prepare_cached(
            "INSERT INTO cases_reply (subject_id, case_id, matched_by, kind, source, message_id, dedup_key, \
             from_address, from_name, sender_domain, authenticated, received_at, subject_line, body, created_at, \
             status, raw_path, raw_sha256, suggested_outcome, suggestion_source, suggestion_note, \
             suggested_exception) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, \
             'to_confirm', '', '', '', '', '', '')",
        )?
        .execute(params![
            matcher.subject,
            case,
            matched_by,
            kind,
            source,
            parsed.message_id,
            key,
            cut(&parsed.from_address, 320),
            parsed.from_name,
            parsed.sender_domain.as_deref().unwrap_or_default(),
            parsed.authenticated,
            parsed.date.map_or_else(now, |date| date.min(now())),
            parsed.subject_line,
            body,
            now(),
        ])?;
        let mut reply = Reply::get(db, db.last_insert_rowid())?;
        set_suggestion(&mut reply, suggestion);
        if case.is_some() {
            put_on_case(db, data, &mut reply, raw, parsed.report.as_ref(), &files, written)?;
        } else {
            let name = format!("reply-{}.eml", reply.id);
            (reply.raw_path, reply.raw_sha256) = storage::store_unmatched(data, reply.subject_id, &name, raw)?;
            written.push(reply.raw_path.clone());
            save(db, &reply)?;
        }
        Ok(Stored(reply.id))
    })
}

/// For an import from a file, which goes on whatever happens: false if a reply could not be stored. The
/// Operator has to import the file again then.
pub fn ingest_imported(
    db: &mut Connection,
    data: &Path,
    matcher: &Matcher,
    message: &Message,
    raw: &[u8],
    suggest: Suggest,
) -> bool {
    let done = ingest(db, data, matcher, message, raw, Source::Mbox, suggest);
    if let Err(error) = &done {
        eprintln!("Unlist: could not take in a reply during an import: {error}");
    }
    done.is_ok()
}

fn is_known(db: &Connection, subject: i64, key: &str) -> rusqlite::Result<bool> {
    let query = "SELECT EXISTS (SELECT 1 FROM cases_reply WHERE subject_id = ?1 AND dedup_key = ?2)";
    db.prepare_cached(query)?.query_row(params![subject, key], |row| row.get(0))
}

/// What comes back with a bounce is Unlist's own email, and it is in the `.eml`.
fn files_of(kind: &str, message: &Message) -> Vec<FilePart> {
    if kind == "bounce" { Vec::new() } else { file_parts(message) }
}

/// Do `work` in one transaction. The files it says it has written go again if it fails.
fn store<R>(
    db: &mut Connection,
    data: &Path,
    work: impl FnOnce(&Transaction, &mut Vec<String>) -> Result<R, CaseError>,
) -> Result<R, CaseError> {
    let mut written = Vec::new();
    let done = change(db, |db| work(db, &mut written));
    if done.is_err() {
        delete_files(data, &written);
    }
    done
}

fn delete_files(data: &Path, paths: &[String]) {
    for path in paths {
        if let Err(error) = storage::delete_file(data, path) {
            eprintln!("Unlist: could not delete {path}: {error}");
        }
    }
}

/// A reply got its Case: store its files there, and record what needs no decision.
fn put_on_case(
    db: &Transaction,
    data: &Path,
    reply: &mut Reply,
    raw: &[u8],
    report: Option<&DeliveryReport>,
    files: &[FilePart],
    written: &mut Vec<String>,
) -> Result<(), CaseError> {
    let case = Case::get(db, reply.case_id.ok_or(rusqlite::Error::QueryReturnedNoRows)?)?;
    let eml = format!("{}-reply-{}.eml", case.reference, reply.id);
    let files = files.iter().map(|file| (base_name(&file.name), file.content_type.as_str(), file.data.as_slice()));
    for (name, content_type, content) in [(eml.as_str(), "message/rfc822", raw)].into_iter().chain(files) {
        let content = Content::Bytes { name, content_type, data: content };
        let file = storage::store(db, data, &case, content, None, Some(reply.id))?;
        written.push(file.stored_path);
        reply.raw_attachment_id.get_or_insert(file.id);
    }
    let on = reply.received_on();
    match reply.kind.as_str() {
        "bounce" => {
            let latest = report.map_or(Ok(false), |report| returns_latest_draft(db, case.id, report))?;
            let why = if latest {
                let answer = Answer { reply: Some(reply.id), ..Answer::default() };
                match record_outcome(db, case.id, Action::Bounce, on, &answer) {
                    Ok(event) => {
                        set_suggestion(reply, None);
                        return Ok(finish(db, reply, event.id, "auto_recorded")?);
                    }
                    Err(CaseError::Say(_)) => "Delivery status notification that did not fit this Case at the time",
                    Err(error) => return Err(error),
                }
            } else {
                "Delivery status notification, but not clearly for the last request sent"
            };
            set_suggestion(reply, Some(bounce(why)));
        }
        "auto_reply" => {
            let text = Text::new("Automatic reply from {sender} ({subject}). Nothing changes.")
                .with("sender", sender(db, reply, &case)?)
                .with("subject", reply.subject_line.as_str());
            let event = add_note(db, case.id, text, on, json!({"reply": reply.id}))?;
            return Ok(finish(db, reply, event, "auto_recorded")?);
        }
        _ => {}
    }
    Ok(save(db, reply)?)
}

/// The name of a file as people see it: without the folders a stranger wrote in front.
fn base_name(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or_default()
}

/// The address of a reply's sender, for the history of its Case.
fn sender(db: &Connection, reply: &Reply, case: &Case) -> rusqlite::Result<String> {
    if reply.from_address.is_empty() {
        return Ok(Organization::get(db, case.organization_id)?.name);
    }
    Ok(reply.from_address.clone())
}

/// `note` is stored as the code has it, and translated when it is shown.
fn bounce(note: &str) -> Suggestion {
    Suggestion {
        outcome: Action::Bounce.as_str(),
        source: "rules",
        note: note.to_owned(),
        exception: String::new(),
        suppression_confirmed: None,
        with_reasons: None,
    }
}

fn set_suggestion(reply: &mut Reply, found: Option<Suggestion>) {
    let found = found.unwrap_or(Suggestion { outcome: "", source: "", ..bounce("") });
    reply.suggested_outcome = found.outcome.to_owned();
    reply.suggestion_source = found.source.to_owned();
    reply.suggestion_note = cut(&found.note, 500);
    reply.suggested_exception = found.exception;
    reply.suggested_suppression = found.suppression_confirmed;
    reply.suggested_with_reasons = found.with_reasons;
}

/// Store what can change in a reply after it came.
fn save(db: &Transaction, reply: &Reply) -> rusqlite::Result<()> {
    db.prepare_cached(
        "UPDATE cases_reply SET case_id = ?2, matched_by = ?3, body = ?4, raw_path = ?5, raw_sha256 = ?6, \
         suggested_outcome = ?7, suggestion_source = ?8, suggestion_note = ?9, suggested_exception = ?10, \
         suggested_suppression = ?11, suggested_with_reasons = ?12, status = ?13, decided_at = ?14, event_id = ?15, \
         raw_attachment_id = ?16 WHERE id = ?1",
    )?
    .execute(params![
        reply.id,
        reply.case_id,
        reply.matched_by,
        reply.body,
        reply.raw_path,
        reply.raw_sha256,
        reply.suggested_outcome,
        reply.suggestion_source,
        reply.suggestion_note,
        reply.suggested_exception,
        reply.suggested_suppression,
        reply.suggested_with_reasons,
        reply.status,
        reply.decided_at,
        reply.event_id,
        reply.raw_attachment_id,
    ])?;
    Ok(())
}

/// A reply was dealt with: `event` in the Case's history says how, and its files hang there too.
fn finish(db: &Transaction, reply: &mut Reply, event: i64, status: &str) -> rusqlite::Result<()> {
    db.execute("UPDATE cases_attachment SET event_id = ?2 WHERE reply_id = ?1", [reply.id, event])?;
    (reply.event_id, reply.status, reply.decided_at) = (Some(event), status.to_owned(), Some(now()));
    save(db, reply)
}

// --- The Operator decides ------------------------------------------------------------------------

impl Reply {
    /// The day it came, where this computer is.
    pub fn received_on(&self) -> Date {
        local_date(self.received_at)
    }
}

/// The reply, if the Operator has not dealt with it yet.
fn waiting_reply(db: &Connection, reply: i64) -> Result<Reply, CaseError> {
    let reply = Reply::get(db, reply)?;
    if reply.status != "to_confirm" {
        return Err(CaseError::Say(tr("This reply was already dealt with.")));
    }
    Ok(reply)
}

/// Record what the Operator read in a reply; returns the number of the event. `outcome` is one of
/// `Action::OUTCOMES`, or None to keep the reply on the Case without one. `on` is the day it came.
pub fn confirm(
    db: &Transaction,
    reply: i64,
    outcome: Option<Action>,
    on: Date,
    answer: &Answer,
) -> Result<i64, CaseError> {
    let mut reply = waiting_reply(db, reply)?;
    let Some(case) = reply.case_id else {
        return Err(CaseError::Say(tr("Assign the reply to a Case first.")));
    };
    let event = if let Some(outcome) = outcome {
        record_outcome(db, case, outcome, on, &Answer { reply: Some(reply.id), ..*answer })?.id
    } else {
        let text = Text::new("Reply from {sender} attached ({subject}).")
            .with("sender", sender(db, &reply, &Case::get(db, case)?)?)
            .with("subject", reply.subject_line.as_str());
        let mut details = json!({"reply": reply.id});
        if !answer.note.is_empty() {
            details["note"] = json!(answer.note);
        }
        add_note(db, case, text, on, details)?
    };
    finish(db, &mut reply, event, "confirmed")?;
    Ok(event)
}

/// Put a reply without a Case on one of its Subject's Cases; it then gets the usual treatment.
pub fn assign(db: &mut Connection, data: &Path, reply: i64, case: i64) -> Result<(), CaseError> {
    let before = Reply::get(db, reply)?;
    let raw = if before.raw_path.is_empty() { Vec::new() } else { storage::read_file(data, &before.raw_path)? };
    let message = Message::read(&raw);
    let report = delivery_report(&message, &before.from_address);
    let files = files_of(&before.kind, &message);
    store(db, data, |db, written| {
        let (mut reply, case) = (Reply::get(db, reply)?, Case::get(db, case)?);
        if case.subject_id != reply.subject_id {
            return Err(CaseError::Say(tr("A reply can only go to a Case of the same Subject.")));
        }
        if reply.case_id.is_some() || reply.status != "to_confirm" {
            return Err(CaseError::Say(tr("Only a reply in the unmatched queue can be assigned.")));
        }
        (reply.case_id, reply.matched_by) = (Some(case.id), "operator".to_owned());
        (reply.raw_path, reply.raw_sha256) = Default::default();
        put_on_case(db, data, &mut reply, &raw, report.as_ref(), &files, written)
    })?;
    delete_files(data, &[before.raw_path]);
    Ok(())
}

/// Drop a reply: its text and files are deleted. The headers stay, so that it is not taken in again.
pub fn dismiss(db: &mut Connection, data: &Path, reply: i64) -> Result<(), CaseError> {
    let files = change(db, |db| {
        let mut reply = waiting_reply(db, reply)?;
        let mut files = db
            .prepare("DELETE FROM cases_attachment WHERE reply_id = ?1 RETURNING stored_path")?
            .query_map([reply.id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        files.push(std::mem::take(&mut reply.raw_path));
        (reply.raw_sha256, reply.body, reply.raw_attachment_id) = Default::default();
        set_suggestion(&mut reply, None); // it quotes the text
        (reply.status, reply.decided_at) = ("dismissed".to_owned(), Some(now()));
        save(db, &reply)?;
        Ok(files)
    })?;
    delete_files(data, &files);
    Ok(())
}

/// A reply the Operator has to read.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Waiting {
    pub reply: Reply,
    pub subject: String,
    /// None until the Operator assigns it.
    pub case: Option<WaitingCase>,
    /// What came with it, without its `.eml`. None are known before it has a Case.
    pub files: Vec<Attachment>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WaitingCase {
    pub reference: String,
    pub state: State,
    pub due_date: Option<Date>,
    pub organization: String,
    pub broker: bool,
}

/// The replies to confirm, the one whose Case is due first on top, then those without a Case.
pub fn waiting(db: &Connection) -> rusqlite::Result<Vec<Waiting>> {
    let mut files: HashMap<Option<i64>, Vec<Attachment>> = HashMap::new();
    let which = "WHERE reply_id IN (SELECT id FROM cases_reply WHERE status = 'to_confirm') \
                 AND id NOT IN (SELECT raw_attachment_id FROM cases_reply WHERE raw_attachment_id IS NOT NULL) \
                 ORDER BY id";
    for file in Attachment::all(db, which, [])? {
        files.entry(file.reply_id).or_default().push(file);
    }
    db.prepare(
        "SELECT r.*, s.name AS subject_name, c.reference, c.state, c.due_date, o.name AS organization, o.broker \
         FROM cases_reply r JOIN subjects_subject s ON s.id = r.subject_id \
         LEFT JOIN cases_case c ON c.id = r.case_id LEFT JOIN organizations_organization o ON o.id = c.organization_id \
         WHERE r.status = 'to_confirm' \
         ORDER BY c.id IS NULL, c.due_date IS NULL, c.due_date, r.received_at DESC, r.id DESC",
    )?
    .query_map([], |row| {
        let reply = Reply::read(row)?;
        let case = reply.case_id.map(|_| {
            Ok::<_, rusqlite::Error>(WaitingCase {
                reference: row.get("reference")?,
                state: row.get("state")?,
                due_date: row.get("due_date")?,
                organization: row.get("organization")?,
                broker: row.get("broker")?,
            })
        });
        let files = files.remove(&Some(reply.id)).unwrap_or_default();
        Ok(Waiting { subject: row.get("subject_name")?, case: case.transpose()?, files, reply })
    })?
    .collect()
}
