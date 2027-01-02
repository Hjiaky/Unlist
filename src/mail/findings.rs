// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What the messages of one import or scan say about who mailed the Subject, and how it is recorded.
//!
//! For each sender: a shared (ambiguous) domain becomes an unassigned sender for each display name,
//! unless the Operator assigned that sender before. Otherwise the domain belongs to an Organization
//! of the merged lists, or to a parent domain's. An unknown domain with account evidence or better
//! becomes a local stub; any other unknown domain becomes an unassigned sender. What was ignored
//! stays ignored, and a message counted once (by its Message-ID) is never counted again.

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    mem,
};

use jiff::Timestamp;
use rusqlite::{Connection, ToSql, params, params_from_iter};
use sha2::{Digest as _, Sha256};

use crate::{
    domains::is_ambiguous,
    hex,
    model::{ImportRun, Record, UnassignedSender},
    organizations::{Error, by_domain, now, overrides::create_stub},
    psl,
    reply_text::normalise_message_id,
    scanner::{Evidence, ScanResult, Skip},
};

/// The stronger the evidence, the smaller the number, as in `scanner::Evidence`.
pub const RANK: &str = "CASE evidence WHEN 'order_markup' THEN 0 WHEN 'transaction' THEN 1 WHEN 'account' THEN 2 \
                        WHEN 'bulk' THEN 3 ELSE 4 END";

/// What some messages say about one sender.
#[derive(Clone, Debug)]
pub struct Tally {
    count: i64,
    first_seen: Option<Timestamp>,
    last_seen: Option<Timestamp>,
    evidence: Evidence,
    /// The subject line of the strongest message, and when that came.
    subject: String,
    subject_date: Option<Timestamp>,
    /// The latest name, and when it was used.
    display_name: String,
    display_date: Option<Timestamp>,
}

impl Default for Tally {
    fn default() -> Self {
        Self {
            count: 0,
            first_seen: None,
            last_seen: None,
            evidence: Evidence::None,
            subject: String::new(),
            subject_date: None,
            display_name: String::new(),
            display_date: None,
        }
    }
}

impl Tally {
    /// What was recorded of a sender, to move it elsewhere.
    pub fn of(sender: &UnassignedSender) -> Self {
        Self {
            count: sender.email_count,
            first_seen: sender.first_seen,
            last_seen: sender.last_seen,
            evidence: Evidence::parse(&sender.evidence).unwrap_or(Evidence::None),
            subject: sender.strongest_subject.clone(),
            subject_date: sender.last_seen,
            ..Self::default()
        }
    }

    fn of_message(found: ScanResult) -> Self {
        Self {
            count: 1,
            first_seen: found.date,
            last_seen: found.date,
            evidence: found.evidence,
            subject: found.subject,
            subject_date: found.date,
            display_name: found.display_name,
            display_date: found.date,
        }
    }

    fn merge(&mut self, other: Self) {
        self.count += other.count;
        self.first_seen = self.first_seen.into_iter().chain(other.first_seen).min();
        self.last_seen = self.last_seen.max(other.last_seen);
        let same =
            other.evidence == self.evidence && (other.subject_date > self.subject_date || self.subject.is_empty());
        if other.evidence < self.evidence || same {
            (self.evidence, self.subject, self.subject_date) = (other.evidence, other.subject, other.subject_date);
        }
        let later = other.display_date > self.display_date || self.display_name.is_empty();
        if later && !other.display_name.is_empty() {
            (self.display_name, self.display_date) = (other.display_name, other.display_date);
        }
    }

    /// Add it to a row that is there already.
    fn add_to(&self, db: &Connection, table: &str, id: i64) -> rusqlite::Result<()> {
        let takes = format!("({RANK} > ?5 OR ({RANK} = ?5 AND strongest_subject = '' AND ?6 != ''))");
        db.prepare_cached(&format!(
            "UPDATE {table} SET email_count = email_count + ?2, \
             first_seen = COALESCE(MIN(first_seen, ?3), first_seen, ?3), \
             last_seen = COALESCE(MAX(last_seen, ?4), last_seen, ?4), \
             evidence = CASE WHEN {takes} THEN ?7 ELSE evidence END, \
             strongest_subject = CASE WHEN {takes} THEN ?6 ELSE strongest_subject END, \
             updated_at = ?8 WHERE id = ?1"
        ))?
        .execute(params![
            id,
            self.count,
            self.first_seen,
            self.last_seen,
            self.evidence as i64,
            self.subject,
            self.evidence,
            now(),
        ])?;
        Ok(())
    }

    /// Add it to what is known about the Subject and the Organization.
    pub fn add_to_discovery(&self, db: &Connection, subject: i64, organization: i64) -> rusqlite::Result<()> {
        let id = db
            .prepare_cached(
                "INSERT INTO mail_discovery (email_count, evidence, strongest_subject, status, updated_at, \
                 organization_id, subject_id) VALUES (0, 'none', '', 'new', ?3, ?2, ?1) \
                 ON CONFLICT (subject_id, organization_id) DO UPDATE SET updated_at = excluded.updated_at RETURNING id",
            )?
            .query_row(params![subject, organization, now()], |row| row.get(0))?;
        self.add_to(db, "mail_discovery", id)
    }
}

/// Tallies in the order their keys first came, so that the same mail always gives the same result.
struct Tallies<K>(HashMap<K, (usize, Tally)>);

impl<K: Eq + Hash> Tallies<K> {
    fn new() -> Self {
        Self(HashMap::new())
    }

    fn merge(&mut self, key: K, tally: Tally) {
        let next = self.0.len();
        self.0.entry(key).or_insert_with(|| (next, Tally::default())).1.merge(tally);
    }

    fn in_order(self) -> impl Iterator<Item = (K, Tally)> {
        let mut all: Vec<_> = self.0.into_iter().collect();
        all.sort_unstable_by_key(|(_, (number, _))| *number);
        all.into_iter().map(|(key, (_, tally))| (key, tally))
    }
}

/// What stays of a message, so that no later import counts it again.
type Digest = [u8; 16];

/// Of its Message-ID, else of its sender, date and subject.
fn digest(found: &ScanResult) -> Digest {
    let id = normalise_message_id(&found.message_id);
    let key = if id.is_empty() {
        let date = found.date.map(|date| date.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string());
        format!("hdr:{}\n{}\n{}", found.sender_address, date.unwrap_or_default(), found.subject)
    } else {
        format!("id:{id}")
    };
    let mut digest = Digest::default();
    digest.copy_from_slice(&Sha256::digest(key)[..16]);
    digest
}

/// Everything an import or scan remembers until it is recorded: 16 bytes for a message, and one
/// tally for a sender.
pub struct Findings {
    /// The Subject's own addresses, in lower case.
    pub own: HashSet<String>,
    seen: HashSet<Digest>,
    new: Vec<Digest>,
    /// By host, and by display name too on a shared domain.
    senders: Tallies<(String, Option<String>)>,
    shared: HashMap<String, bool>,
}

impl Findings {
    pub fn new(db: &Connection, subject: i64) -> rusqlite::Result<Self> {
        let own = db
            .prepare("SELECT email FROM subjects_mailbox WHERE subject_id = ?1")?
            .query_map([subject], |row| Ok(row.get::<_, String>(0)?.to_lowercase()))?
            .collect::<Result<_, _>>()?;
        let seen = db
            .prepare("SELECT unhex(digest) FROM mail_seenmessage WHERE subject_id = ?1")?
            .query_map([subject], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(Self { own, seen, new: Vec::new(), senders: Tallies::new(), shared: HashMap::new() })
    }

    /// Count a message in the run; `None` for one that could not be read.
    pub fn add(&mut self, run: &mut ImportRun, found: Option<ScanResult>) {
        run.total += 1;
        let Some(mut found) = found else {
            run.errors += 1;
            return;
        };
        match found.skip {
            Some(Skip::Personal) => run.personal_skipped += 1,
            Some(Skip::Unauthenticated) => run.unauthenticated_skipped += 1,
            Some(Skip::Spam) => run.spam_skipped += 1,
            Some(Skip::NoSender) => run.errors += 1,
            None => {
                run.authenticated += 1;
                let digest = digest(&found);
                if !self.seen.insert(digest) {
                    run.duplicates += 1;
                    return;
                }
                self.new.push(digest);
                let host = mem::take(&mut found.sender_host).unwrap_or_default();
                let shared = match self.shared.get(&host) {
                    Some(shared) => *shared,
                    None => *self.shared.entry(host.clone()).or_insert(is_ambiguous(&host)),
                };
                let name = shared.then(|| found.display_name.clone());
                self.senders.merge((host, name), Tally::of_message(found));
            }
        }
    }

    /// Write it all down. Expects the caller's `db::write` transaction.
    pub fn record(&mut self, db: &Connection, subject: i64) -> rusqlite::Result<()> {
        let senders = mem::replace(&mut self.senders, Tallies::new());
        record_senders(db, subject, senders)?;
        settle_senders(db)?;
        self.new.sort_unstable(); // the index is then written from its start to its end
        for some in self.new.chunks(200) {
            let rows = vec!["(?, ?)"; some.len()].join(", ");
            let values = some.iter().flat_map(|digest| {
                let digest: Box<dyn ToSql> = Box::new(hex::encode(digest));
                [digest, Box::new(subject)]
            });
            db.prepare_cached(&format!("INSERT OR IGNORE INTO mail_seenmessage (digest, subject_id) VALUES {rows}"))?
                .execute(params_from_iter(values))?;
        }
        Ok(())
    }
}

/// The row of a sender. One that has the same name from a time when its domain was not (or was)
/// known as a shared one is used for it.
fn sender_row(
    db: &Connection,
    subject: i64,
    domain: &str,
    display_name: &str,
    ambiguous: bool,
) -> rusqlite::Result<UnassignedSender> {
    db.prepare_cached(
        "INSERT INTO mail_unassignedsender (domain, display_name, ambiguous, email_count, evidence, \
         strongest_subject, status, updated_at, subject_id) VALUES (?2, ?3, ?4, 0, 'none', '', 'open', ?5, ?1) \
         ON CONFLICT (subject_id, domain, display_name) DO UPDATE SET ambiguous = excluded.ambiguous RETURNING *",
    )?
    .query_row(params![subject, domain, display_name, ambiguous, now()], UnassignedSender::read)
}

fn record_senders(db: &Connection, subject: i64, senders: Tallies<(String, Option<String>)>) -> rusqlite::Result<()> {
    const SENDERS: &str = UnassignedSender::TABLE;
    let mut found = Tallies::new(); // by Organization
    let mut unknown = Tallies::new(); // by registrable domain
    let mut on_shared = Tallies::new(); // by registrable domain and display name
    for ((host, name), tally) in senders.in_order() {
        let domain = psl::registrable_domain(&host).unwrap_or_else(|| host.clone());
        if let Some(name) = name {
            on_shared.merge((domain, name), tally);
        } else if let Some(organization) = by_domain(db, &host)? {
            found.merge(organization.id, tally);
        } else {
            unknown.merge(domain, tally);
        }
    }
    let assigned_to = |sender: &UnassignedSender| sender.organization_id.filter(|_| sender.status == "assigned");
    // One that is "assigned" without an Organization lost it, and waits again.
    let reopen = "UPDATE mail_unassignedsender SET status = 'open' \
                  WHERE id = ?1 AND status = 'assigned' AND organization_id IS NULL";

    for ((domain, name), tally) in on_shared.in_order() {
        let sender = sender_row(db, subject, &domain, &name, true)?;
        db.prepare_cached(reopen)?.execute([sender.id])?;
        tally.add_to(db, SENDERS, sender.id)?;
        if let Some(organization) = assigned_to(&sender) {
            found.merge(organization, tally);
        }
    }
    for (domain, mut tally) in unknown.in_order() {
        let which = "WHERE subject_id = ?1 AND domain = ?2 AND NOT ambiguous ORDER BY display_name";
        let sender = UnassignedSender::first(db, which, params![subject, domain])?;
        if let Some(organization) = sender.as_ref().and_then(assigned_to) {
            found.merge(organization, tally);
            continue;
        }
        let ignored = sender.as_ref().is_some_and(|sender| sender.status == "ignored");
        if tally.evidence.is_account_or_better() && !ignored {
            match create_stub(db, &domain, "") {
                Ok(organization) => {
                    if let Some(sender) = &sender {
                        tally.merge(Tally::of(sender)); // what earlier imports recorded for it
                        assign(db, sender.id, organization.id)?;
                    }
                    found.merge(organization.id, tally);
                    continue;
                }
                Err(Error::Said(_)) => {} // more than one Organization claims the domain
                Err(Error::Db(error)) => return Err(error),
            }
        }
        let id = match sender {
            Some(sender) => {
                db.prepare_cached(reopen)?.execute([sender.id])?;
                if !ignored && !tally.display_name.is_empty() {
                    // Ignored: another row may have that name, from when the domain was a shared one.
                    db.prepare_cached("UPDATE OR IGNORE mail_unassignedsender SET display_name = ?2 WHERE id = ?1")?
                        .execute(params![sender.id, tally.display_name])?;
                }
                sender.id
            }
            None => sender_row(db, subject, &domain, &tally.display_name, false)?.id,
        };
        tally.add_to(db, SENDERS, id)?;
    }
    for (organization, tally) in found.in_order() {
        tally.add_to_discovery(db, subject, organization)?;
    }
    Ok(())
}

fn assign(db: &Connection, sender: i64, organization: i64) -> rusqlite::Result<()> {
    db.prepare_cached(
        "UPDATE mail_unassignedsender SET status = 'assigned', organization_id = ?2, updated_at = ?3 WHERE id = ?1",
    )?
    .execute(params![sender, organization, now()])?;
    Ok(())
}

/// Move what was recorded of a sender to the Organization, and mark the sender as assigned.
pub fn assign_to(db: &Connection, sender: &UnassignedSender, organization: i64) -> rusqlite::Result<()> {
    Tally::of(sender).add_to_discovery(db, sender.subject_id, organization)?;
    assign(db, sender.id, organization)
}

/// Assign every open sender, of any Subject, whose domain belongs to an Organization by now: another
/// Subject's mail made a local stub, or a list gained the domain.
pub fn settle_senders(db: &Connection) -> rusqlite::Result<()> {
    let waiting = "WHERE NOT ambiguous AND status = 'open' ORDER BY domain, display_name";
    for sender in UnassignedSender::all(db, waiting, [])? {
        if let Some(organization) = by_domain(db, &sender.domain)? {
            assign_to(db, &sender, organization.id)?;
        }
    }
    Ok(())
}
