// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! A draft's way out: approved on its page, then sent by Unlist (a live mailbox) or handed over to
//! the Subject, who sends it and marks it sent.
//!
//! An email must never leave twice, never without approval, and never with another text than the one
//! on screen. `approve` is the only way to an `Approved`, and only an `Approved` is given to the
//! mail server.

use std::panic::{AssertUnwindSafe, catch_unwind};

use jiff::{SignedDuration, civil::Date};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    CaseError, EventKind, add_note, change, history, rechecks, record, refuse,
    steps::{refresh_deadline, save, step},
};
use crate::{
    hex,
    i18n::{Text, local_date, now, today},
    lifecycle::{Action, DraftKind, Given, State},
    model::{Case, Channel, Draft, DraftStatus, Event, Mailbox, Record, Subject},
    outgoing::new_message_id,
    subjects::require_consent,
};

/// Far longer than a mail server may take to answer.
pub const SENDING_TAKES: SignedDuration = SignedDuration::from_mins(10);

/// An email the Operator approved, as it was on screen. Only `approve` can make one, and only after
/// the approval is stored.
pub struct Approved(Draft);

impl Approved {
    pub fn draft(&self) -> &Draft {
        &self.0
    }
}

/// What the mail server did with an email.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Delivery {
    /// The server took it.
    Sent,
    /// The mailbox cannot be used now, and why: no server, no login. It can be approved again later.
    NotNow(String),
    /// It certainly did not leave.
    NotSent,
    /// The connection was lost before the server answered: it may have left.
    Unknown,
}

/// Whether Unlist sends this draft once it is approved. If not, the Subject does: from a mailbox that
/// is not live, by web form or post, or with their ID attached, which Unlist never holds.
pub fn will_send(db: &Connection, draft: &Draft) -> rusqlite::Result<bool> {
    let subject = Subject::get(db, Case::get(db, draft.case_id)?.subject_id)?;
    Ok(sends(draft, &subject.mailboxes(db)?))
}

/// The same for a page with many drafts, which has read the mailboxes of the draft's Subject.
pub fn sends(draft: &Draft, mailboxes: &[Mailbox]) -> bool {
    let by_email = draft.channel == Channel::Email && draft.kind != DraftKind::IdCopyReply;
    by_email && mailbox_of(draft, mailboxes).is_some_and(|mailbox| mailbox.mode == "live")
}

/// The Subject's mailbox the draft is sent from.
pub fn mailbox_of<'a>(draft: &Draft, mailboxes: &'a [Mailbox]) -> Option<&'a Mailbox> {
    mailboxes.iter().find(|mailbox| mailbox.email.eq_ignore_ascii_case(&draft.sender))
}

/// A digest of exactly what an approval covers: who, to whom, how it leaves, and the text.
pub fn fingerprint(db: &Connection, draft: &Draft) -> rusqlite::Result<String> {
    Ok(digest(draft, will_send(db, draft)?))
}

/// `fingerprint`, when `will_send` is known.
pub fn digest(draft: &Draft, will_send: bool) -> String {
    let covered = json!([draft.channel, draft.sender, draft.recipient, draft.subject_line, draft.body, will_send]);
    hex::encode(&Sha256::digest(covered.to_string()))
}

/// Approve a draft. `send` sends it if the mailbox is live; otherwise it is handed over to the Subject.
/// Returns the draft as it is then: sent, handed over, or still "approved" if nobody knows. If the
/// mailbox cannot be used at all, the draft waits for approval again (`CaseError::Unreachable`).
///
/// `seen` is the `fingerprint` of what the Operator had on screen: if the draft was changed since,
/// nothing is approved.
///
/// An email is sent in three steps, so it can never go out twice and a slow mail server does not hold
/// the database: the approval is stored (the draft is "approved": being sent), then the email is sent
/// outside any transaction, then the result is stored. If the last step is lost, or the mail server's
/// answer is, the draft stays "approved" and the Operator is asked to check (`mark_sent` or
/// `was_not_sent`).
pub fn approve(
    db: &mut Connection,
    draft: i64,
    seen: &str,
    on: Date,
    send: impl FnOnce(&mut Connection, &Approved) -> Delivery,
) -> Result<Draft, CaseError> {
    // A lost power supply must not take the approval back either, or the email could be approved twice.
    db.pragma_update(None, "synchronous", "FULL")?;
    let (draft, live) = change(db, |db| store_approval(db, draft, seen, on))?;
    if !live {
        return Ok(draft);
    }
    let email = Approved(draft);
    // A fault in `send` says nothing about what the server did; never offer it for approval again.
    let delivery = catch_unwind(AssertUnwindSafe(|| send(db, &email))).unwrap_or(Delivery::Unknown);
    let Approved(draft) = email;
    let deleted = match delivery {
        Delivery::Sent => "The Case was deleted while its email was being sent. The email had already left.",
        Delivery::NotSent | Delivery::NotNow(_) => {
            "The Case was deleted while its email was being sent. The email was not sent."
        }
        Delivery::Unknown => {
            crate::log!("the mail server's answer was lost while sending draft {}", draft.id);
            let Ok(now) = Draft::get(db, draft.id) else { return Ok(draft) };
            if now.status == DraftStatus::Discarded {
                change(db, |db| Ok(add_note(db, now.case_id, unknown(&now), on, json!({"draft": now.id}))?))?;
            }
            return Ok(now);
        }
    };
    let stored = change(db, |db| {
        match delivery {
            Delivery::Sent => sent_by_unlist(db, draft.id, on),
            Delivery::NotNow(_) => wait_again(db, draft.id, on),
            _ => not_sent(db, draft.id),
        }?;
        Ok(Draft::get(db, draft.id)?)
    });
    match stored {
        Err(CaseError::Broken(rusqlite::Error::QueryReturnedNoRows)) => refuse(deleted, &[]),
        // An error page would say that nothing was sent. The draft is still "approved", to be checked.
        Err(error) => {
            crate::log!("could not store the result of sending draft {} ({delivery:?}): {error}", draft.id);
            Ok(draft)
        }
        stored => match delivery {
            Delivery::NotNow(why) => stored.and(Err(CaseError::Unreachable(why))),
            _ => stored,
        },
    }
}

/// The first step of `approve`: everything is read again here, under the lock. Returns the draft as
/// it was approved, and whether Unlist sends it.
fn store_approval(db: &Transaction, draft: i64, seen: &str, on: Date) -> Result<(Draft, bool), CaseError> {
    let draft = Draft::get(db, draft)?;
    let case = Case::get(db, draft.case_id)?;
    require_consent(db, &Subject::get(db, case.subject_id)?)?;
    if draft.status != DraftStatus::AwaitingApproval {
        return refuse("Only a draft awaiting approval can be approved.", &[]);
    }
    check_pending(db, &draft)?;
    if seen != fingerprint(db, &draft)? {
        return refuse("The draft was changed after this page was loaded. Read it again, then approve it.", &[]);
    }
    let live = will_send(db, &draft)?;
    let status = if live { DraftStatus::Approved } else { DraftStatus::HandedOver };
    let message_id = if draft.channel == Channel::Email { new_message_id(&draft.sender) } else { String::new() };
    db.execute(
        "UPDATE cases_draft SET status = ?2, approved_at = ?3, message_id = ?4 WHERE id = ?1",
        params![draft.id, status, now(), message_id],
    )?;
    let given = Given { live, ..Given::default() };
    step(db, case.id, Action::Approve, on, given, json!({"draft": draft.id}), None)?;
    Ok((Draft::get(db, draft.id)?, live))
}

fn check_pending(db: &Connection, draft: &Draft) -> Result<(), CaseError> {
    if history::pending_draft(db, draft.case_id)?.is_some_and(|pending| pending.id == draft.id) {
        return Ok(());
    }
    refuse("This draft is no longer the Case's pending draft.", &[])
}

fn unknown(draft: &Draft) -> Text {
    Text::new("Sending was interrupted, and nobody knows whether this email left: {draft}.")
        .with("draft", Text::new(draft.kind.name_en()))
}

/// For the history, when a draft is dropped that may have left. While it is being sent, `approve` says
/// what became of it.
pub(super) fn may_have_left(draft: &Draft) -> Option<Text> {
    (draft.status == DraftStatus::Approved && !being_sent(draft)).then(|| unknown(draft))
}

/// The email left: record it, whatever happened to its Case meanwhile.
fn sent_by_unlist(db: &Transaction, draft: i64, on: Date) -> Result<(), CaseError> {
    let draft = Draft::get(db, draft)?;
    match draft.status {
        DraftStatus::Discarded => sent_after_all(db, &draft, on),
        DraftStatus::Approved | DraftStatus::HandedOver => settle(db, &draft, on, true),
        DraftStatus::Sent | DraftStatus::AwaitingApproval => Ok(()), // the Operator settled it meanwhile
    }
}

/// An answer or a withdrawn consent dropped the draft while the mail server was taking it.
///
/// The email did leave, so the history has to say so. A Case that was closed meanwhile stays closed;
/// reopened, it waits for the answer to this email.
fn sent_after_all(db: &Transaction, draft: &Draft, on: Date) -> Result<(), CaseError> {
    let mut case = Case::get(db, draft.case_id)?;
    store_sent(db, draft, on)?;
    let text = Text::new("This had already left when the Case was changed: {draft}.")
        .with("draft", Text::new(draft.kind.name_en()));
    record(db, &case, EventKind::Sent, on, &[text], sent_details(draft))?;
    // The stop that dropped this draft, not one of an earlier round.
    let stopped = "WHERE case_id = ?1 AND kind = 'stopped' AND recorded_at >= ?2 ORDER BY id DESC";
    let closing = Event::first(db, stopped, params![case.id, draft.approved_at])?;
    if let Some(mut closing) = closing.filter(|_| case.state == State::Closed) {
        closing.details["was"] = json!(State::Waiting);
        if let Some(request) = draft.kind.request() {
            closing.details["was_request"] = json!(request);
        }
        let values = params![closing.id, closing.details];
        db.execute("UPDATE cases_caseevent SET details = ?2 WHERE id = ?1", values)?;
    }
    refresh_deadline(db, &mut case)?;
    Ok(())
}

fn store_sent(db: &Transaction, draft: &Draft, on: Date) -> rusqlite::Result<()> {
    db.execute("UPDATE cases_draft SET status = 'sent', sent_on = ?2 WHERE id = ?1", params![draft.id, on])?;
    Ok(())
}

fn sent_details(draft: &Draft) -> Value {
    let mut details = json!({
        "draft": draft.id,
        "draft_kind": draft.kind,
        "channel": draft.channel,
        "recipient": draft.recipient,
        "message_id": draft.message_id,
        "jurisdiction": draft.jurisdiction,
    });
    if let Some(request) = draft.kind.request() {
        details["request"] = json!(request);
    }
    details
}

/// Whether Unlist may be handing this email to the mail server at this moment.
pub fn being_sent(draft: &Draft) -> bool {
    let recent = |approved_at| now().saturating_sub(SENDING_TAKES).is_ok_and(|then| approved_at > then);
    draft.status == DraftStatus::Approved && draft.approved_at.is_some_and(recent)
}

/// An approved email that Unlist could not send: hand it over, with the same Message-ID.
fn not_sent(db: &Transaction, draft: i64) -> Result<(), CaseError> {
    db.execute("UPDATE cases_draft SET status = 'handed_over' WHERE id = ?1 AND status = 'approved'", [draft])?;
    Ok(())
}

/// The approval came to nothing: the draft waits for it again, as it was.
fn wait_again(db: &Transaction, draft: i64, on: Date) -> Result<(), CaseError> {
    let waits = "UPDATE cases_draft SET status = 'awaiting_approval', approved_at = NULL, message_id = '' \
                 WHERE id = ?1 AND status = 'approved' RETURNING case_id";
    let Some(case) = db.query_row(waits, [draft], |row| row.get::<_, i64>(0)).optional()? else {
        return Ok(()); // dropped or settled meanwhile
    };
    let mut row = Case::get(db, case)?;
    row.state = State::AwaitingApproval;
    save(db, &row)?;
    let text = Text::new("Nothing left: the mailbox could not be used. The draft waits for approval again.");
    add_note(db, case, text, on, json!({"draft": draft}))?;
    Ok(())
}

/// The Operator looked: an email whose sending was interrupted did not leave. The Subject sends it.
pub fn was_not_sent(db: &Transaction, draft: i64) -> Result<(), CaseError> {
    let draft = Draft::get(db, draft)?;
    if draft.status != DraftStatus::Approved || being_sent(&draft) {
        return refuse("This email is not waiting for that answer.", &[]);
    }
    not_sent(db, draft.id)?;
    let text = Text::new("Sending was interrupted, and the Operator found that the email had not left.");
    add_note(db, draft.case_id, text, today(), json!({"draft": draft.id}))?;
    Ok(())
}

/// Drop a pending draft; the Case goes back to where it was before the draft.
pub fn discard(db: &Transaction, draft: i64, on: Date) -> Result<(), CaseError> {
    let draft = Draft::get(db, draft)?;
    if !draft.status.is_pending() {
        return refuse("This draft is not pending.", &[]);
    }
    if being_sent(&draft) {
        return refuse("Unlist is sending this email right now. Look again in a few minutes.", &[]);
    }
    check_pending(db, &draft)?;
    step(db, draft.case_id, Action::Discard, on, Given::default(), json!({"draft": draft.id}), None)?;
    rechecks::plan_again(db, draft.case_id, on)
}

/// An approved draft was sent by the Subject on `on`: record it and start (or move) the clock.
pub fn mark_sent(db: &Transaction, draft: i64, on: Date) -> Result<(), CaseError> {
    settle(db, &Draft::get(db, draft)?, on, false)
}

fn settle(db: &Transaction, draft: &Draft, on: Date, by_unlist: bool) -> Result<(), CaseError> {
    let approved = matches!(draft.status, DraftStatus::HandedOver | DraftStatus::Approved);
    let Some(approved_at) = draft.approved_at.filter(|_| approved) else {
        return refuse("Only a draft that was approved and handed over can be marked sent.", &[]);
    };
    check_pending(db, draft)?;
    if on > today() {
        return refuse("The send date cannot be in the future.", &[]);
    }
    let events = history::events(db, draft.case_id)?;
    let approval =
        events.iter().rfind(|event| event.is(EventKind::Approved) && event.details["draft"].as_i64() == Some(draft.id));
    let approved_on = approval.map_or(local_date(approved_at), |event| event.occurred_on);
    if on < approved_on {
        return refuse("The send date cannot be before the day the draft was approved.", &[]);
    }
    let given = Given { sent: by_unlist, ..Given::default() };
    step(db, draft.case_id, Action::MarkSent, on, given, sent_details(draft), None)?;
    store_sent(db, draft, on)?;
    if draft.kind == DraftKind::IdCopyReply {
        let text = Text::new("ID sent on {date}. The Subject attached it from their own device; Unlist keeps no copy.");
        let case = Case::get(db, draft.case_id)?;
        record(db, &case, EventKind::IdSent, on, &[text.with("date", on)], json!({"draft": draft.id}))?;
    }
    Ok(())
}
