// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What the household's pages show: the sidebar's counts, "Needs you", and the board. Read-only.
//!
//! "Needs you" counts what waits for the Operator: drafts to approve, replies to confirm, Cases that
//! are overdue or bounced. It also counts what waits for a Subject, letters to send by hand and
//! decisions to make: in a household the Operator often is the Subject, and what is approved but
//! never sent would otherwise look done.

use std::collections::{HashMap, HashSet};

use jiff::{Timestamp, civil::Date};
use rusqlite::{Connection, Params, Row, params};
use serde::Serialize;
use serde_json::{Value as Json, json};

use crate::{
    cases::sending,
    i18n::{today, tr, tr_fmt, trc},
    lifecycle::{Action, State},
    model::{Case, Channel, Draft, DraftStatus, Mailbox, Record, Reply, Subject},
    outgoing,
    stats::EVIDENCE,
    web::fields::with,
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

// --- Rows for the pages ---------------------------------------------------------------------------
// Read together with the names beside them, never one query for each row.

/// Whom and what a Case is about.
pub struct Names {
    pub subject_id: i64,
    pub subject: String,
    pub organization: String,
    pub slug: String,
    pub broker: bool,
}

const NAMES: &str = "c.subject_id AS subject_id, s.name AS subject_name, o.name AS organization_name, \
                     o.slug AS organization_slug, o.broker AS organization_broker";
const NAMED: &str = "JOIN subjects_subject s ON s.id = c.subject_id \
                     JOIN organizations_organization o ON o.id = c.organization_id";

impl Names {
    fn read(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            subject_id: row.get("subject_id")?,
            subject: row.get("subject_name")?,
            organization: row.get("organization_name")?,
            slug: row.get("organization_slug")?,
            broker: row.get("organization_broker")?,
        })
    }

    fn subject(&self) -> Json {
        json!({"id": self.subject_id, "name": self.subject})
    }

    fn organization(&self) -> Json {
        json!({"name": self.organization, "slug": self.slug, "broker": self.broker})
    }
}

pub struct NamedCase {
    pub case: Case,
    pub names: Names,
}

/// The Cases that fit, such as `"WHERE c.state = ?1 ORDER BY s.name, o.name"`.
pub fn cases(db: &Connection, which: &str, values: impl Params) -> rusqlite::Result<Vec<NamedCase>> {
    db.prepare_cached(&format!("SELECT c.*, {NAMES} FROM cases_case c {NAMED} {which}"))?
        .query_map(values, |row| Ok(NamedCase { case: Case::read(row)?, names: Names::read(row)? }))?
        .collect()
}

impl NamedCase {
    /// For a template, with the words for its state.
    pub fn view(&self) -> Json {
        let case = &self.case;
        let more = json!({
            "subject": self.names.subject(),
            "organization": self.names.organization(),
            "state_label": case.state.label(),
            "state_text": case.state.text(),
            // By name: the reader is the Operator, and often the Subject too.
            "next_actor": case.state.next_actor(&tr("You"), &self.names.subject),
            "result_label": if case.result.is_empty() { String::new() } else { tr(&case.result) },
        });
        with(case, more)
    }

    /// What the next date is, and the day: the answer's deadline, or the re-check.
    pub(crate) fn next_date(&self) -> Option<(String, Date)> {
        let case = &self.case;
        let recheck = case.recheck_on.filter(|_| case.state == State::Resting).map(|day| ("re-check", day));
        let overdue = case.overdue_from.filter(|_| case.state == State::Overdue).map(|day| ("overdue since", day));
        let (label, day) = recheck.or(overdue).or(case.due_date.map(|day| ("due", day)))?;
        Some((trc("next date", label), day))
    }
}

pub fn draft_view(draft: &Draft) -> Json {
    let status = match draft.status {
        DraftStatus::AwaitingApproval => "Awaiting approval",
        DraftStatus::Approved => "Approved",
        DraftStatus::HandedOver => "Approved, not sent yet",
        DraftStatus::Sent => "Sent",
        DraftStatus::Discarded => "Discarded",
    };
    let channel = match draft.channel {
        Channel::Email => "Email",
        Channel::Webform => "Web form",
        Channel::Letter => "Letter",
    };
    let more = json!({
        "kind_label": draft.kind.name(),
        "status_label": tr(status),
        "channel_label": tr(channel),
        "is_pending": draft.status.is_pending(),
    });
    with(draft, more)
}

/// What the suggestion rests on, stored as the keyword rules wrote it: a quotation, or a sentence of
/// ours. What the model wrote stays as it is.
fn seen_by_the_rules(note: &str) -> String {
    let quoted = note.strip_prefix('“').and_then(|note| note.strip_suffix('”'));
    quoted.map_or_else(|| tr(note), |words| tr_fmt("“{line}”", &[("line", &words)]))
}

pub fn reply_view(reply: &Reply) -> Json {
    let label = |words: &[(&str, &str)], word: &str| {
        words.iter().find(|(key, _)| *key == word).map_or(String::new(), |(_, label)| tr(label))
    };
    let suggested = Action::parse(&reply.suggested_outcome).filter(|action| Action::OUTCOMES.contains(action));
    let kinds =
        [("reply", "Reply"), ("bounce", "Bounce (delivery status notification)"), ("auto_reply", "Automatic reply")];
    let states = [
        ("to_confirm", "To confirm"),
        ("confirmed", "Confirmed"),
        ("dismissed", "Dismissed"),
        ("auto_recorded", "Recorded automatically"),
    ];
    let matches = [
        ("in_reply_to", "It answers Unlist's email"),
        ("reference", "Its subject line has the reference code"),
        ("sender_domain", "It comes from this Organization's domain"),
        ("operator", "You put it on this Case"),
    ];
    let more = json!({
        "kind_label": label(&kinds, &reply.kind),
        "status_label": label(&states, &reply.status),
        "matched_by_label": label(&matches, &reply.matched_by),
        "suggested_label": suggested.map_or(String::new(), Action::label),
        "suggestion_note": seen_by_the_rules(&reply.suggestion_note),
        "suggestion_source_label": label(&[("rules", "Keyword rules"), ("llm", "LLM")], &reply.suggestion_source),
    });
    with(reply, more)
}

// --- Drafts: who receives them and how they leave ---------------------------------------------------

pub struct NamedDraft {
    pub draft: Draft,
    pub reference: String,
    pub names: Names,
    /// Unlist sends it once it is approved; else the Subject does.
    pub sends: bool,
}

/// The drafts that fit, such as `"WHERE d.status = 'sent' ORDER BY d.id"`.
pub fn drafts(db: &Connection, which: &str, values: impl Params) -> rusqlite::Result<Vec<NamedDraft>> {
    let mut mailboxes: HashMap<i64, Vec<Mailbox>> = HashMap::new();
    for mailbox in Mailbox::all(db, "ORDER BY id", [])? {
        mailboxes.entry(mailbox.subject_id).or_default().push(mailbox);
    }
    let query = format!(
        "SELECT d.*, c.reference AS reference, {NAMES} FROM cases_draft d JOIN cases_case c ON c.id = d.case_id \
         {NAMED} {which}"
    );
    db.prepare_cached(&query)?
        .query_map(values, |row| {
            let (draft, names) = (Draft::read(row)?, Names::read(row)?);
            let sends = mailboxes.get(&names.subject_id).is_some_and(|mailboxes| sending::sends(&draft, mailboxes));
            Ok(NamedDraft { draft, reference: row.get("reference")?, names, sends })
        })?
        .collect()
}

pub fn drafts_awaiting(db: &Connection, subject: Option<i64>) -> rusqlite::Result<Vec<NamedDraft>> {
    let which = "WHERE d.status = 'awaiting_approval' AND (?1 IS NULL OR c.subject_id = ?1) \
                 ORDER BY s.name, c.subject_id, d.created_at, d.id";
    drafts(db, which, [subject])
}

/// Approved drafts that still have to leave: the Subject sends them, or Unlist was interrupted sending.
pub fn to_send(db: &Connection, on_windows: bool) -> rusqlite::Result<Vec<Json>> {
    let which = "WHERE d.status IN ('handed_over', 'approved') ORDER BY s.name, c.subject_id, d.approved_at, d.id";
    let drafts = drafts(db, which, [])?;
    let view = |item: &NamedDraft| {
        let mut view = item.view();
        view["interrupted"] = json!(item.draft.status == DraftStatus::Approved);
        if item.draft.channel == Channel::Email {
            (view["mailto"], view["mailto_whole"]) = {
                let (link, whole) = outgoing::mailto_link(&item.draft, on_windows);
                (json!(link), json!(whole))
            };
        }
        view
    };
    Ok(drafts.iter().map(view).collect())
}

impl NamedDraft {
    /// For a template: the draft, and how it leaves once it is approved.
    pub fn view(&self) -> Json {
        let (draft, subject) = (&self.draft, &self.names.subject);
        let hand = tr("Sent by hand");
        let (label, short, text) = match draft.channel {
            _ if self.sends => {
                let text = tr_fmt("from {sender}", &[("sender", &draft.sender)]);
                (tr("Unlist sends it"), tr("Unlist sends it"), text)
            }
            Channel::Webform => (hand, tr("web form"), tr("paste it into the web form")),
            Channel::Letter => (hand, tr("by post"), tr_fmt("signed by {subject}, by post", &[("subject", subject)])),
            Channel::Email => {
                let text = "from {sender}, {subject}'s own mail app";
                (hand, tr("email, by hand"), tr_fmt(text, &[("sender", &draft.sender), ("subject", subject)]))
            }
        };
        let mut shown = draft_view(draft);
        shown["case"] = json!({
            "id": draft.case_id,
            "reference": self.reference,
            "subject": self.names.subject(),
            "organization": self.names.organization(),
        });
        let mode = if self.sends { "send" } else { "hand" };
        json!({"draft": shown, "mode": mode, "label": label, "short": short, "text": text})
    }
}

/// Drafts sorted by Subject, as one group for each, for "Review all".
pub fn by_subject(drafts: &[NamedDraft]) -> Vec<Json> {
    drafts
        .chunk_by(|one, next| one.names.subject_id == next.names.subject_id)
        .map(|group| {
            let drafts: Vec<Json> = group.iter().map(NamedDraft::view).collect();
            json!({"subject": group[0].names.subject(), "drafts": drafts})
        })
        .collect()
}

// --- Needs you ------------------------------------------------------------------------------------

/// Replies to confirm, the latest first, each with its Case (if Unlist found one) and its Subject.
pub fn replies_to_confirm(db: &Connection) -> rusqlite::Result<Vec<(Reply, Option<NamedCase>, String)>> {
    let replies = Reply::all(db, "WHERE status = 'to_confirm' ORDER BY received_at DESC, id DESC", [])?;
    let subjects: HashMap<i64, String> =
        Subject::all(db, "", [])?.into_iter().map(|subject| (subject.id, subject.name)).collect();
    let mut found: HashMap<i64, Vec<NamedCase>> = HashMap::new();
    for case in cases(db, "JOIN cases_reply r ON r.case_id = c.id AND r.status = 'to_confirm'", [])? {
        found.entry(case.case.id).or_default().push(case); // one for each of its replies
    }
    let with_case = |reply: Reply| {
        let case = reply.case_id.and_then(|case| found.get_mut(&case)?.pop());
        let subject = subjects.get(&reply.subject_id).cloned().unwrap_or_default();
        (reply, case, subject)
    };
    Ok(replies.into_iter().map(with_case).collect())
}

/// Cases only the Operator can move on, and re-checks that are due but could not be drafted.
pub fn attention(db: &Connection) -> rusqlite::Result<Vec<NamedCase>> {
    let which = format!(
        "WHERE (c.state IN ({ATTENTION}) OR (c.state = 'resting' AND c.recheck_on < ?1)) AND c.id NOT IN ({UNREAD}) \
         ORDER BY c.overdue_from, c.id"
    );
    cases(db, &which, [today()])
}

/// Cases where somebody has to decide.
pub fn decisions(db: &Connection) -> rusqlite::Result<Vec<NamedCase>> {
    let which = format!("WHERE c.state IN ({DECISIONS}) AND c.id NOT IN ({UNREAD}) ORDER BY s.name, o.name, c.id");
    cases(db, &which, [])
}

/// The Organizations whose contact a list changed.
pub fn contact_changes(db: &Connection) -> rusqlite::Result<Vec<Json>> {
    db.prepare_cached(
        "SELECT o.slug, o.name, o.broker FROM organizations_pendingcontactchange p \
         JOIN organizations_organization o ON o.id = p.organization_id ORDER BY p.created_at, p.id",
    )?
    .query_map([], |row| {
        let (slug, name, broker): (String, String, bool) = (row.get(0)?, row.get(1)?, row.get(2)?);
        Ok(json!({"slug": slug, "name": name, "broker": broker}))
    })?
    .collect()
}

/// For each Subject whose mail was read: how many Organizations in it nobody decided about.
pub fn finds(db: &Connection) -> rusqlite::Result<Vec<Json>> {
    db.prepare_cached(
        "SELECT s.id, s.name, n.new, r.source, r.finished_at FROM subjects_subject s \
         JOIN (SELECT d.subject_id, count(*) AS new FROM mail_discovery d WHERE d.status = 'new' AND NOT EXISTS \
            (SELECT 1 FROM cases_case c WHERE c.subject_id = d.subject_id AND c.organization_id = d.organization_id) \
            GROUP BY d.subject_id) n ON n.subject_id = s.id \
         JOIN mail_importrun r ON r.id = (SELECT id FROM mail_importrun WHERE subject_id = s.id \
            AND finished_at IS NOT NULL ORDER BY started_at DESC, id DESC LIMIT 1) \
         ORDER BY s.name, s.id",
    )?
    .query_map([], |row| {
        let (id, name, new): (i64, String, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let (source, finished_at): (String, Timestamp) = (row.get(3)?, row.get(4)?);
        Ok(json!({"subject": {"id": id, "name": name}, "new": new, "source": source, "finished_at": finished_at}))
    })?
    .collect()
}

/// The guided first steps, while any of them is missing; `None` once the household is set up.
pub fn first_run(db: &Connection) -> rusqlite::Result<Option<Json>> {
    let Some(subject) = Subject::first(db, "ORDER BY created_at, id", [])? else {
        return Ok(Some(json!({"has_subject": false, "consent": false, "mail": false})));
    };
    let consent = subject.has_active_consent(db)?;
    let mail: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM mail_importrun WHERE subject_id = ?1) OR EXISTS (SELECT 1 FROM \
         mail_mailboxconnection c JOIN subjects_mailbox m ON m.id = c.mailbox_id WHERE m.subject_id = ?1)",
        [subject.id],
        |row| row.get(0),
    )?;
    Ok((!consent || !mail).then(|| json!({"subject": subject, "has_subject": true, "consent": consent, "mail": mail})))
}

// --- The board ------------------------------------------------------------------------------------

/// Cards in each column; the rest are one link away.
const BOARD_LIMIT: usize = 12;

/// One row of the table, or one card of the board.
pub struct Line<'a> {
    case: &'a NamedCase,
    pub column: &'static str,
    reply_waits: bool,
    /// Its draft that waits for approval.
    awaiting: Option<&'a NamedDraft>,
}

pub fn lines<'a>(db: &Connection, cases: &'a [NamedCase], drafts: &'a [NamedDraft]) -> rusqlite::Result<Vec<Line<'a>>> {
    let unread: HashSet<i64> =
        db.prepare_cached(UNREAD)?.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    let awaiting: HashMap<i64, &NamedDraft> = drafts.iter().map(|item| (item.draft.case_id, item)).collect();
    let line = |case: &'a NamedCase| {
        let reply_waits = unread.contains(&case.case.id);
        let column = column(case.case.state, reply_waits);
        Line { case, column, reply_waits, awaiting: awaiting.get(&case.case.id).copied() }
    };
    Ok(cases.iter().map(line).collect())
}

impl Line<'_> {
    pub fn view(&self) -> Json {
        let (label, day) = self.case.next_date().unzip();
        json!({
            "case": self.case.view(),
            "column": self.column,
            "reply_waiting": self.reply_waits,
            "date_label": label,
            "date": day,
            "awaiting": self.awaiting.map(NamedDraft::view),
        })
    }
}

/// An Organization in the mail nobody decided about yet.
pub struct Find {
    pub(crate) id: i64,
    evidence: String,
    names: Names,
}

/// Discoveries not pursued, not ignored and without a Case, the strongest evidence first.
pub fn new_discoveries(db: &Connection, subject: Option<i64>) -> rusqlite::Result<Vec<Find>> {
    // `c` is the Discovery: `NAMED` joins whatever names a Subject and an Organization.
    let query = format!(
        "SELECT c.id AS id, c.evidence AS evidence, {NAMES} FROM mail_discovery c {NAMED} \
         WHERE c.status = 'new' AND (?1 IS NULL OR c.subject_id = ?1) AND NOT EXISTS (SELECT 1 FROM cases_case k \
         WHERE k.subject_id = c.subject_id AND k.organization_id = c.organization_id) ORDER BY c.id"
    );
    let read = |row: &Row| Ok(Find { id: row.get("id")?, evidence: row.get("evidence")?, names: Names::read(row)? });
    let mut found: Vec<Find> = db.prepare_cached(&query)?.query_map([subject], read)?.collect::<Result<_, _>>()?;
    found.sort_by_cached_key(|find| {
        let rank = EVIDENCE.iter().position(|(kind, _)| *kind == find.evidence).unwrap_or(EVIDENCE.len());
        (rank, find.names.organization.to_lowercase())
    });
    Ok(found)
}

impl Find {
    fn view(&self) -> Json {
        let label =
            EVIDENCE.iter().find(|(kind, _)| *kind == self.evidence).map_or(String::new(), |(_, label)| tr(label));
        json!({
            "id": self.id,
            "subject_id": self.names.subject_id,
            "subject": self.names.subject(),
            "organization": self.names.organization(),
            "evidence_label": label,
        })
    }
}

/// The five columns. New Discoveries stand in "Found"; without a `found_url` it says in words where the
/// rest of them is.
pub fn board(lines: &[Line], found: &[Find], found_url: &str, cases_url: &str) -> Vec<Json> {
    let columns = [
        ("found", tr("Found"), tr("Found in the mail. Pick what to pursue.")),
        ("you", tr("Needs you"), tr("Approve, confirm, remind.")),
        ("subject", tr("With the Subject"), tr("To send by hand, or to decide.")),
        ("waiting", tr("Waiting"), tr("On the Organization.")),
        ("done", trc("Cases", "Done"), tr("Closed, or resting until a re-check.")),
    ];
    let column = |(key, heading, text): &(&str, String, String)| {
        let (found, more_url) = if *key == "found" { (found, found_url) } else { (&[][..], cases_url) };
        let all: Vec<&Line> = lines.iter().filter(|line| line.column == *key).collect();
        let total = all.len() + found.len();
        let rows: Vec<Json> = all.iter().take(BOARD_LIMIT).map(|line| line.view()).collect();
        let found: Vec<Json> = found.iter().take(BOARD_LIMIT - rows.len()).map(Find::view).collect();
        let more = total - rows.len() - found.len();
        json!({
            "key": key, "heading": heading, "text": text, "total": total, "rows": rows, "found": found,
            "more": more, "more_url": more_url,
        })
    };
    columns.iter().map(column).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    #[test]
    fn what_the_rules_saw_is_said_in_the_readers_language() {
        for (stored, german) in [("“nichts da”", "„nichts da“"), ("Files are attached", "Mit Dateianhang"), ("", "")]
        {
            assert_eq!(with_lang(Lang::De, || seen_by_the_rules(stored)), german);
            assert_eq!(with_lang(Lang::En, || seen_by_the_rules(stored)), stored);
        }
    }
}
