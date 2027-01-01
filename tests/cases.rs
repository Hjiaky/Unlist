// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The promises of a Case: what may leave and when, what its history says, and who is reminded.
//! `cases_stories.rs` compares many random Cases with the Python build; these say what has to hold.

use std::path::Path;

use jiff::{
    ToSpan,
    civil::{Date, date},
};
use rusqlite::{Connection, params};
use unlist::{
    cases::{
        self, Answer, CaseError, EventKind, act, change, jobs, rechecks, record_outcome,
        sending::{self, Approved, Delivery, fingerprint, mark_sent},
    },
    db,
    i18n::today,
    lifecycle::{Action, DraftKind, Question, State},
    model::{Case, Draft, DraftStatus, Event, Organization, Record, Subject},
    storage, subjects,
};

/// A Monday in the past: nothing can be marked sent in the future.
const DAY0: Date = date(2025, 3, 3);

fn days(n: i64) -> Date {
    DAY0 + n.days()
}

/// One household with Alex, who agreed, and a mailbox that is not connected.
struct Home {
    db: Connection,
    alex: Subject,
    folder: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut db = db::open(&folder.path().join(db::FILE)).unwrap();
        let alex = subjects::add(&mut db, "Alex Example", "DE", "alex@example.org", None, "").unwrap();
        let alex = Subject::get(&db, alex).unwrap();
        subjects::record_consent(&mut db, &alex, "subject").unwrap();
        Self { db, alex, folder }
    }

    fn data(&self) -> &Path {
        self.folder.path()
    }

    fn live(self) -> Self {
        self.db.execute("UPDATE subjects_mailbox SET mode = 'live'", []).unwrap();
        self
    }

    fn organization(&self, slug: &str, more: impl FnOnce(&mut Organization)) -> i64 {
        let mut new = Organization::blank(slug, &slug.to_uppercase());
        new.email = format!("privacy@{slug}.example");
        new.relevant_countries = serde_json::json!(["de"]);
        new.request_language = "en".to_owned();
        more(&mut new);
        new.save(&self.db).unwrap();
        new.id
    }

    fn try_open(&mut self, organization: i64) -> Result<Case, CaseError> {
        let (data, alex) = (self.folder.path(), self.alex.id);
        change(&mut self.db, |db| cases::open_case(db, data, alex, organization, false, DAY0))
    }

    /// A Case whose Access Request waits for approval.
    fn open(&mut self, slug: &str, more: impl FnOnce(&mut Organization)) -> i64 {
        let organization = self.organization(slug, more);
        self.try_open(organization).unwrap().id
    }

    /// A Case whose Access Request was sent on the first day.
    fn sent(&mut self, slug: &str, more: impl FnOnce(&mut Organization)) -> i64 {
        let case = self.open(slug, more);
        self.send(case, 0);
        case
    }

    fn case(&self, case: i64) -> Case {
        Case::get(&self.db, case).unwrap()
    }

    fn state(&self, case: i64) -> State {
        self.case(case).state
    }

    fn pending(&self, case: i64) -> Option<Draft> {
        cases::pending_draft(&self.db, case).unwrap()
    }

    fn draft(&self, draft: i64) -> Draft {
        Draft::get(&self.db, draft).unwrap()
    }

    fn events(&self, case: i64, kind: EventKind) -> Vec<Event> {
        cases::events(&self.db, case).unwrap().into_iter().filter(|event| event.is(kind)).collect()
    }

    fn can(&self, case: i64, action: Action) -> bool {
        cases::available_actions(&self.db, &self.case(case)).unwrap().contains(&action)
    }

    fn approve(
        &mut self,
        draft: i64,
        send: impl FnOnce(&mut Connection, &Approved) -> Delivery,
    ) -> Result<Draft, CaseError> {
        let seen = fingerprint(&self.db, &self.draft(draft)).unwrap();
        sending::approve(&mut self.db, draft, &seen, DAY0, send)
    }

    /// Approve the pending draft and mark it sent by hand on the same day.
    fn send(&mut self, case: i64, n: i64) -> Draft {
        let draft = self.pending(case).unwrap();
        let seen = fingerprint(&self.db, &draft).unwrap();
        sending::approve(&mut self.db, draft.id, &seen, days(n), |_, _| panic!("sent by Unlist")).unwrap();
        change(&mut self.db, |db| mark_sent(db, draft.id, days(n))).unwrap();
        self.draft(draft.id)
    }

    fn try_act(&mut self, case: i64, action: Action, n: i64) -> Result<(), CaseError> {
        let data = self.folder.path();
        change(&mut self.db, |db| act(db, data, case, action, days(n)))
    }

    fn act(&mut self, case: i64, action: Action, n: i64) -> Option<Draft> {
        self.try_act(case, action, n).unwrap();
        self.pending(case)
    }

    fn answer(&mut self, case: i64, outcome: Action, n: i64) -> Event {
        change(&mut self.db, |db| record_outcome(db, case, outcome, days(n), &Answer::default())).unwrap()
    }

    /// One run of the background work on day n.
    fn tick(&mut self, n: i64) {
        jobs::mark_overdue(&mut self.db, self.folder.path(), days(n)).unwrap();
        jobs::prepare_due_rechecks(&mut self.db, self.folder.path(), days(n)).unwrap();
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, CaseError>, why: &str) {
    let error = result.unwrap_err().to_string();
    assert!(error.contains(why), "{error}");
}

fn plain(_: &mut Organization) {}

// --- What leaves, and when ------------------------------------------------------------------------

#[test]
fn nothing_leaves_without_approval() {
    let mut home = Home::new().live();
    let case = home.open("acme", plain);
    let draft = home.pending(case).unwrap();
    refused(change(&mut home.db, |db| mark_sent(db, draft.id, DAY0)), "approved and handed over");
    assert!(home.events(case, EventKind::Sent).is_empty());

    let path = home.data().join(db::FILE);
    let sent = home.approve(draft.id, |db, email| {
        // The approval is on the disk before the email leaves: if Unlist dies now, it is not offered again.
        assert_eq!(db.pragma_query_value(None, "synchronous", |row| row.get::<_, i64>(0)).unwrap(), 2);
        let stored = Draft::get(&db::connect(&path).unwrap(), draft.id).unwrap();
        assert_eq!((stored.status, stored.approved_at.is_some()), (DraftStatus::Approved, true));
        assert_eq!((&stored, email.draft().body == draft.body), (email.draft(), true));
        assert!(stored.message_id.ends_with("@example.org>"), "{}", stored.message_id);
        // The database is free meanwhile.
        db::write(&mut db::connect(&path).unwrap()).unwrap();
        Delivery::Sent
    });
    assert_eq!(sent.unwrap().sent_on, Some(DAY0));
    assert_eq!((home.state(case), home.case(case).due_date), (State::Waiting, Some(date(2025, 4, 3))));
    // And never twice.
    refused(home.approve(draft.id, |_, _| panic!("sent again")), "awaiting approval");
}

#[test]
fn only_a_live_mailbox_sends() {
    let never = |_: &mut Connection, _: &Approved| -> Delivery { panic!("sent by Unlist") };
    let mut home = Home::new();
    let case = home.open("acme", plain);
    let draft = home.approve(home.pending(case).unwrap().id, never).unwrap();
    assert_eq!((draft.status, home.state(case)), (DraftStatus::HandedOver, State::HandedOver));
    assert_eq!((draft.message_id.is_empty(), home.case(case).due_date), (false, None));

    let mut home = home.live();
    let case = home.open("form", |new| (new.email, new.webform) = (String::new(), "https://form.example/".into()));
    let draft = home.approve(home.pending(case).unwrap().id, never).unwrap();
    assert_eq!((draft.status, draft.message_id.as_str()), (DraftStatus::HandedOver, ""));

    // ID is attached by the Subject. Unlist never holds it, so it never sends that reply.
    let case = home.open("id", plain);
    home.approve(home.pending(case).unwrap().id, |_, _| Delivery::Sent).unwrap();
    home.answer(case, Action::IdOrDetailsAsked, 7);
    let reply = home.act(case, Action::SendId, 8).unwrap();
    let seen = fingerprint(&home.db, &reply).unwrap();
    let reply = sending::approve(&mut home.db, reply.id, &seen, days(9), never).unwrap();
    assert_eq!(reply.status, DraftStatus::HandedOver);
    change(&mut home.db, |db| mark_sent(db, reply.id, days(10))).unwrap();
    assert_eq!(home.events(case, EventKind::IdSent)[0].occurred_on, days(10));
    assert_eq!(home.case(case).due_date, Some(date(2025, 4, 7))); // paused for three days, then a weekend
}

#[test]
fn a_draft_is_approved_only_as_it_was_on_screen() {
    let mut home = Home::new().live();
    let case = home.open("acme", plain);
    let draft = home.pending(case).unwrap();
    let on_screen = fingerprint(&home.db, &draft).unwrap();
    let line = format!("New\r\nBcc: all@example.org [Ref {}]", home.case(case).reference);
    change(&mut home.db, |db| cases::edit_draft(db, draft.id, &line, "The newer text", DAY0)).unwrap();
    let no_reference = change(&mut home.db, |db| cases::edit_draft(db, draft.id, "Hello", "Hi", DAY0));
    refused(no_reference, "Keep the reference");

    let never = |_: &mut Connection, _: &Approved| -> Delivery { panic!("sent by Unlist") };
    refused(sending::approve(&mut home.db, draft.id, &on_screen, DAY0, never), "changed after this page was loaded");
    refused(sending::approve(&mut home.db, draft.id, "", DAY0, never), "changed after this page was loaded");
    assert_eq!(home.draft(draft.id).status, DraftStatus::AwaitingApproval);
    // Who sends it is part of what was on screen.
    let now = fingerprint(&home.db, &home.draft(draft.id)).unwrap();
    home.db.execute("UPDATE subjects_mailbox SET mode = 'import'", []).unwrap();
    refused(sending::approve(&mut home.db, draft.id, &now, DAY0, never), "changed after this page was loaded");
    home.db.execute("UPDATE subjects_mailbox SET mode = 'live'", []).unwrap();
    home.approve(draft.id, |_, email| {
        assert_eq!(email.draft().body, "The newer text");
        assert!(!email.draft().subject_line.contains(['\r', '\n']));
        Delivery::Sent
    })
    .unwrap();
}

#[test]
fn an_email_that_did_not_leave_is_handed_over() {
    let mut home = Home::new().live();
    let case = home.open("acme", plain);
    let draft = home.approve(home.pending(case).unwrap().id, |_, _| Delivery::NotSent).unwrap();
    assert_eq!((draft.status, home.state(case)), (DraftStatus::HandedOver, State::HandedOver));
    assert!(home.events(case, EventKind::Sent).is_empty());
}

#[test]
fn a_lost_answer_is_left_to_the_operator() {
    let faults: [fn() -> Delivery; 2] = [|| Delivery::Unknown, || panic!("a fault in the mail code")];
    for lost in faults {
        let mut home = Home::new().live();
        let case = home.open("acme", plain);
        let draft = home.approve(home.pending(case).unwrap().id, |_, _| lost()).unwrap();
        assert_eq!(draft.status, DraftStatus::Approved);
        assert!(home.events(case, EventKind::Sent).is_empty() && sending::being_sent(&draft));
        refused(home.approve(draft.id, |_, _| panic!("sent again")), "awaiting approval");
        refused(change(&mut home.db, |db| sending::discard(db, draft.id, DAY0)), "right now");
        refused(change(&mut home.db, |db| sending::was_not_sent(db, draft.id)), "not waiting");

        // Later, the Operator looks into the mailbox.
        home.db.execute("UPDATE cases_draft SET approved_at = '2025-03-03T00:00:00Z'", []).unwrap();
        change(&mut home.db, |db| sending::was_not_sent(db, draft.id)).unwrap();
        assert_eq!(home.draft(draft.id).status, DraftStatus::HandedOver);
        assert_eq!(home.draft(draft.id).message_id, draft.message_id);
        change(&mut home.db, |db| mark_sent(db, draft.id, DAY0)).unwrap();
        assert_eq!(home.state(case), State::Waiting);
    }
}

#[test]
fn a_result_that_cannot_be_stored_leaves_the_draft_to_be_checked() {
    let mut home = Home::new().live();
    let case = home.open("acme", plain);
    let draft = home.approve(home.pending(case).unwrap().id, |db, _| {
        let broken = "CREATE TRIGGER no BEFORE UPDATE ON cases_draft BEGIN SELECT RAISE(ABORT, 'disk full'); END";
        db.execute_batch(broken).unwrap();
        Delivery::Sent
    });
    assert_eq!(draft.unwrap().status, DraftStatus::Approved);
    assert_eq!((home.state(case), home.events(case, EventKind::Sent).len()), (State::HandedOver, 0));
}

#[test]
fn consent_withdrawn_while_it_leaves() {
    let mut home = Home::new().live();
    let case = home.open("acme", plain);
    let alex = home.alex.clone();
    let draft = home.approve(home.pending(case).unwrap().id, |db, _| {
        subjects::withdraw_consent(db, &alex).unwrap();
        Delivery::Sent
    });
    assert_eq!((draft.unwrap().status, home.state(case)), (DraftStatus::Sent, State::Closed));
    assert_eq!(home.events(case, EventKind::Sent).len(), 1);
    assert!(matches!(home.try_act(case, Action::Reopen, 1), Err(CaseError::Consent(_))));
    subjects::record_consent(&mut home.db, &alex, "subject").unwrap();
    home.act(case, Action::Reopen, 1);
    assert_eq!((home.state(case), home.case(case).due_date), (State::Waiting, Some(date(2025, 4, 3))));
}

#[test]
fn an_answer_recorded_while_the_reminder_leaves() {
    for (delivery, status, sends) in
        [(Delivery::Sent, DraftStatus::Sent, 2), (Delivery::NotSent, DraftStatus::Discarded, 1)]
    {
        let mut home = Home::new();
        let case = home.sent("acme", plain);
        home.tick(40);
        let mut home = home.live();
        let draft = home.approve(home.pending(case).unwrap().id, |db, _| {
            change(db, |db| record_outcome(db, case, Action::Refused, days(39), &Answer::default())).unwrap();
            delivery
        });
        assert_eq!(draft.unwrap().status, status);
        assert_eq!((home.state(case), home.events(case, EventKind::Sent).len()), (State::Refused, sends));
    }
}

#[test]
fn neither_discarded_nor_doubled_while_it_leaves() {
    let mut home = Home::new().live();
    let case = home.open("acme", plain);
    let pending = home.pending(case).unwrap().id;
    let draft = home.approve(pending, |db, _| {
        refused(change(db, |db| sending::discard(db, pending, DAY0)), "sending this email right now");
        let again = fingerprint(db, &Draft::get(db, pending).unwrap()).unwrap();
        refused(sending::approve(db, pending, &again, DAY0, |_, _| panic!("sent again")), "awaiting approval");
        change(db, |db| mark_sent(db, pending, DAY0)).unwrap(); // the Operator was faster
        Delivery::Sent
    });
    assert_eq!((draft.unwrap().status, home.events(case, EventKind::Sent).len()), (DraftStatus::Sent, 1));
}

#[test]
fn the_subject_deleted_while_it_leaves() {
    for (delivery, why) in [(Delivery::Sent, "had already left"), (Delivery::NotSent, "was not sent")] {
        let mut home = Home::new().live();
        let case = home.open("acme", plain);
        let (alex, data) = (home.alex.clone(), home.data().to_owned());
        let result = home.approve(home.pending(case).unwrap().id, |db, _| {
            subjects::delete(db, &data, &alex).unwrap();
            delivery
        });
        refused(result, why);
    }
}

#[test]
fn nothing_goes_on_without_consent() {
    let mut home = Home::new().live();
    let case = home.open("acme", plain);
    home.db.execute("UPDATE subjects_consent SET withdrawn_at = given_at", []).unwrap(); // the Case was not stopped
    let result = home.approve(home.pending(case).unwrap().id, |_, _| panic!("sent"));
    assert!(matches!(result, Err(CaseError::Consent(_))));
    let organization = home.organization("other", plain);
    assert!(matches!(home.try_open(organization), Err(CaseError::Consent(_))));
    assert_eq!(Case::all(&home.db, "", []).unwrap().len(), 1);
}

// --- Opening a Case -------------------------------------------------------------------------------

#[test]
fn a_case_opens_with_an_access_request() {
    let mut home = Home::new();
    let organization = home.organization("acme", plain);
    let case = home.try_open(organization).unwrap();
    let code = case.reference.strip_prefix("U-").unwrap();
    assert!(code.len() == 4 && code.chars().all(|c| "23456789ABCDEFGHJKLMNPQRSTUVWXYZ".contains(c)), "{code}");
    let draft = home.pending(case.id).unwrap();
    assert_eq!((draft.kind, draft.recipient.as_str()), (DraftKind::AccessRequest, "privacy@acme.example"));
    assert!(draft.subject_line.contains(&format!("[Ref {}]", case.reference)) && draft.body.contains("Alex Example"));
    assert!(matches!(home.try_open(organization), Err(CaseError::Exists(id, _)) if id == case.id));
}

#[test]
fn a_case_that_cannot_be_opened_leaves_nothing() {
    let mut home = Home::new();
    let scraped = home.organization("scraped", |new| new.quality = "scraped".into());
    refused(home.try_open(scraped), "has not been confirmed");
    let nowhere = home.organization("nowhere", |new| new.email.clear());
    refused(home.try_open(nowhere), "knows no email address");
    let gone = home.organization("gone", |new| new.obsolete = true);
    refused(home.try_open(gone), "no longer exists");
    // The Operator's own version of a letter is wrong: they see why, and no half-made Case stays.
    let own = home.data().join("mail_templates/en");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("access_request.txt"), "Subject: {{ referenc }}\n\nHello\n").unwrap();
    let organization = home.organization("acme", plain);
    refused(home.try_open(organization), "missing referenc");
    for table in ["cases_case", "cases_caseevent", "cases_draft"] {
        let rows: i64 = home.db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0)).unwrap();
        assert_eq!(rows, 0, "{table}");
    }
}

// --- The eight walkthroughs of docs/prototypes/request-lifecycle.html -------------------------------

fn broker(new: &mut Organization) {
    new.broker = true;
}

#[test]
fn walkthrough_happy_path() {
    let mut home = Home::new();
    let case = home.sent("acme", broker);
    home.answer(case, Action::ListingFound, 12);
    assert_eq!((home.state(case), home.case(case).due_date), (State::ListingFound, None));
    let draft = home.act(case, Action::RequestRemoval, 12).unwrap();
    assert_eq!(draft.kind, DraftKind::RemovalRequest);
    assert!(draft.body.contains("suppression record"));
    home.send(case, 12);
    let confirmed = Answer { suppression_confirmed: true, ..Answer::default() };
    change(&mut home.db, |db| record_outcome(db, case, Action::Removed, days(32), &confirmed)).unwrap();
    let now = home.case(case);
    assert_eq!((now.state, now.recheck_on), (State::Resting, Some(days(32 + 90))));
    assert_eq!(now.result, "Removed, Suppression Record confirmed");
    home.tick(121);
    assert_eq!(home.pending(case), None);
    home.tick(122);
    let fresh = home.pending(case).unwrap();
    assert_eq!((fresh.kind, fresh.status), (DraftKind::AccessRequest, DraftStatus::AwaitingApproval));
    // The Listing returned although a Suppression Record was confirmed: a Complaint is offered.
    home.send(case, 122);
    home.answer(case, Action::ListingFound, 130);
    assert_eq!(rechecks::returned_listing(&home.db, &home.case(case)).unwrap().unwrap().occurred_on, days(32));
    home.act(case, Action::DraftComplaint, 131);
    assert_eq!(home.state(case), State::ComplaintDraft);
}

#[test]
fn walkthrough_nothing_held_and_import_only() {
    let mut home = Home::new();
    let shop = home.sent("shop", plain);
    home.answer(shop, Action::NothingHeld, 7);
    let now = home.case(shop);
    assert_eq!((now.state, now.result.as_str(), now.recheck_on), (State::Closed, "Nothing held", None));

    let case = home.open("acme", broker);
    let draft = home.pending(case).unwrap();
    home.approve(draft.id, |_, _| panic!("sent by Unlist")).unwrap();
    assert_eq!(cases::case_deadline(&home.db, &home.case(case)).unwrap(), None);
    refused(change(&mut home.db, |db| mark_sent(db, draft.id, days(-1))), "before the day");
    refused(change(&mut home.db, |db| mark_sent(db, draft.id, today() + 1.day())), "future");
    change(&mut home.db, |db| mark_sent(db, draft.id, days(3))).unwrap();
    home.answer(case, Action::NothingHeld, 13);
    assert_eq!(home.case(case).recheck_on, Some(days(13 + 90)));
}

#[test]
fn walkthrough_silence() {
    let mut home = Home::new();
    let case = home.sent("acme", broker);
    assert_eq!(home.case(case).due_date, Some(date(2025, 4, 3)));
    home.tick(33); // within the grace days
    assert_eq!(home.state(case), State::Waiting);
    assert_eq!(jobs::mark_overdue(&mut home.db, home.folder.path(), days(38)).unwrap(), (1, 1));
    assert_eq!(home.events(case, EventKind::Overdue)[0].occurred_on, date(2025, 4, 6));
    let reminder = home.pending(case).unwrap();
    assert_eq!((reminder.kind, reminder.return_state), (DraftKind::Reminder, State::Overdue));
    assert!(reminder.body.contains("3 April 2025") && reminder.body.contains("3 March 2025"));
    assert_eq!(jobs::mark_overdue(&mut home.db, home.folder.path(), days(39)).unwrap(), (0, 0));
    refused(home.try_act(case, Action::DraftComplaint, 39), "only drafted after a missed deadline");
    home.send(case, 40);
    assert_eq!(home.case(case).overdue_from, Some(days(40 + 14 + 3)));
    home.tick(70); // no second reminder: the next step is the Operator's
    assert_eq!((home.state(case), home.pending(case)), (State::Overdue, None));
    home.act(case, Action::DraftComplaint, 70);
    change(&mut home.db, |db| cases::complaint_lodged(db, case, days(72))).unwrap();
    home.answer(case, Action::ListingFound, 80);
    assert_eq!(home.state(case), State::ListingFound);
}

#[test]
fn walkthrough_id_demand_and_extension() {
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    home.answer(case, Action::IdOrDetailsAsked, 7);
    home.tick(200);
    assert_eq!((home.state(case), home.case(case).due_date), (State::Paused, None));
    let pushback = home.act(case, Action::PushBack, 14).unwrap();
    assert!(pushback.body.contains("Article 12(6)"));
    home.send(case, 14);
    assert_eq!(home.case(case).due_date, Some(date(2025, 4, 10)));
    let reasons = Answer { with_reasons: true, ..Answer::default() };
    let extend = |db: &mut Connection, n| {
        change(db, |db| record_outcome(db, case, Action::ExtensionAnnounced, days(n), &reasons)).unwrap()
    };
    assert_eq!(extend(&mut home.db, 14).details["extension"], "accepted");
    assert_eq!(home.case(case).due_date, Some(date(2025, 6, 10)));
    assert_eq!(extend(&mut home.db, 15).details["extension"], "ignored: second_extension");
    assert_eq!(home.case(case).due_date, Some(date(2025, 6, 10)));
    // Only an Organization that insists after the pushback is complained about.
    home.answer(case, Action::IdOrDetailsAsked, 16);
    assert!(!home.can(case, Action::PushBack) && home.can(case, Action::SendId));
    home.act(case, Action::DraftComplaint, 17);
}

#[test]
fn walkthrough_refusal_and_still_a_customer() {
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    home.answer(case, Action::ListingFound, 4);
    home.act(case, Action::KeepListing, 5);
    assert_eq!((home.state(case), home.case(case).recheck_on), (State::Closed, None));
    home.act(case, Action::Reopen, 6);
    assert_eq!(home.state(case), State::ListingFound); // the Subject may change their mind
    home.act(case, Action::RequestRemoval, 7);
    home.send(case, 7);
    let why = Answer { exception: " Retention duty under tax law. ", ..Answer::default() };
    let event = change(&mut home.db, |db| record_outcome(db, case, Action::Refused, days(20), &why)).unwrap();
    assert_eq!(event.exception_text, "Retention duty under tax law.");
    assert!(home.can(case, Action::DraftComplaint) && !home.can(case, Action::RequestRemoval));
    let again = home.act(case, Action::AskReconsider, 20).unwrap();
    assert!(again.body.contains("Retention duty under tax law") && !again.body.contains(".."));
    change(&mut home.db, |db| sending::discard(db, again.id, days(20))).unwrap();
    home.act(case, Action::AcceptRefusal, 21);
    assert_eq!((home.state(case), home.case(case).recheck_on), (State::Resting, Some(days(21 + 365))));
}

#[test]
fn walkthrough_should_be_impossible() {
    let mut home = Home::new();
    let case = home.open("acme", broker);
    let events = |home: &Home| cases::events(&home.db, case).unwrap();
    let before = (home.case(case), events(&home));
    refused(home.try_act(case, Action::RequestRemoval, 0), "Ask, then delete");
    let answer = Answer::default();
    let early = change(&mut home.db, |db| record_outcome(db, case, Action::ListingFound, DAY0, &answer));
    refused(early, "has not been asked anything");
    // Steps with functions of their own cannot be taken through the buttons.
    for action in [Action::Approve, Action::MarkSent, Action::Discard, Action::ComplaintLodged, Action::SendDetails] {
        refused(home.try_act(case, action, 0), "Not possible now");
    }
    let not_an_answer = change(&mut home.db, |db| record_outcome(db, case, Action::Approve, DAY0, &answer));
    refused(not_an_answer, "No answer from the Organization");
    assert_eq!((home.case(case), events(&home)), before);
    home.send(case, 0);
    refused(home.try_act(case, Action::SendReminder, 1), "missed its deadline");
    for day in [days(-1), today() + 1.day()] {
        assert!(change(&mut home.db, |db| record_outcome(db, case, Action::NothingHeld, day, &answer)).is_err());
    }
}

// --- Late, out of order, or bounced -----------------------------------------------------------------

#[test]
fn mail_imported_long_after_it_came_still_counts() {
    let mut home = Home::new();
    let case = home.sent("asked", plain);
    home.tick(40);
    home.answer(case, Action::ClarificationAsked, 5); // the reminder said that no answer came
    assert_eq!((home.state(case), home.pending(case)), (State::Paused, None));
    let data = home.folder.path();
    change(&mut home.db, |db| cases::send_details(db, data, case, &[], "", days(41))).unwrap();
    assert!(home.pending(case).unwrap().body.contains("covers all personal data concerning me"));
    home.send(case, 41);
    assert!(home.case(case).overdue_from.unwrap() > days(41 + 28));

    let case = home.sent("bounced", plain);
    home.tick(40);
    home.answer(case, Action::Bounce, 0);
    assert_eq!((home.state(case), home.case(case).due_date), (State::Undeliverable, None));
    assert_eq!(home.act(case, Action::FixContact, 41).unwrap().kind, DraftKind::AccessRequest);

    let case = home.sent("extended", plain);
    home.tick(40);
    let late = home.answer(case, Action::ExtensionAnnounced, 39);
    assert!(late.details["text"].as_str().unwrap().contains("does not count"));
    assert_eq!(home.pending(case).unwrap().kind, DraftKind::Reminder); // the one that was there, still right
    let case = home.sent("in-time", plain);
    home.tick(40);
    let reasons = Answer { with_reasons: true, ..Answer::default() };
    change(&mut home.db, |db| record_outcome(db, case, Action::ExtensionAnnounced, days(20), &reasons)).unwrap();
    assert_eq!((home.state(case), home.pending(case)), (State::Waiting, None));
}

#[test]
fn a_bounced_follow_up_keeps_the_clock_and_goes_out_again_as_approved() {
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    home.db
        .execute("INSERT INTO subjects_identifyingdetail VALUES (1, 'customer_number', '77', 'acme', 1)", [])
        .unwrap();
    home.answer(case, Action::IdOrDetailsAsked, 5);
    let data = home.folder.path();
    refused(change(&mut home.db, |db| cases::send_details(db, data, case, &[], "", days(6))), "at least one");
    refused(change(&mut home.db, |db| cases::send_details(db, data, case, &[9], "", days(6))), "own details");
    change(&mut home.db, |db| cases::send_details(db, data, case, &[1], "", days(6))).unwrap();
    home.send(case, 6);
    home.answer(case, Action::Bounce, 6);
    let events = cases::events(&home.db, case).unwrap();
    assert_eq!(cases::demands(&events), (Some(Question::IdOrDetails), false));
    assert!(cases::case_deadline(&home.db, &home.case(case)).unwrap().unwrap().paused_since.is_some());
    assert_eq!(cases::bounced_address(&home.db, &home.case(case)).unwrap(), "privacy@acme.example");
    home.db.execute("UPDATE organizations_organization SET email = 'new@acme.example'", []).unwrap();
    let again = home.act(case, Action::FixContact, 7).unwrap();
    assert_eq!((again.kind, again.recipient.as_str()), (DraftKind::DetailsReply, "new@acme.example"));
    assert!(again.body.contains("Customer number: 77"));
}

#[test]
fn never_overdue_before_the_legal_deadline() {
    // UK law starts the month again after an ID demand, also in the 14 days after a reminder.
    let mut home = Home::new();
    home.db.execute("UPDATE subjects_subject SET country = 'GB'", []).unwrap();
    let case = home.sent("acme", |new| new.relevant_countries = serde_json::json!(["gb"]));
    home.tick(40);
    home.send(case, 40);
    home.answer(case, Action::IdOrDetailsAsked, 45);
    home.act(case, Action::PushBack, 46);
    home.send(case, 46);
    let now = home.case(case);
    assert_eq!(now.overdue_from, cases::case_deadline(&home.db, &now).unwrap().unwrap().overdue_from);
    assert!(now.overdue_from.unwrap() > days(46 + 28));
}

#[test]
fn a_request_stays_under_the_law_it_was_made_under() {
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    home.db.execute("UPDATE organizations_organization SET supervisory_authority = 'gbico'", []).unwrap();
    home.tick(40);
    assert!(!home.pending(case).unwrap().body.contains("UK GDPR"));
    home.answer(case, Action::ListingFound, 40);
    assert!(home.act(case, Action::RequestRemoval, 41).unwrap().subject_line.contains("UK GDPR"));
}

#[test]
fn nobody_is_reminded_while_their_reply_lies_unread() {
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    home.db
        .execute(
            "INSERT INTO cases_reply VALUES (1, 'reply', 'mbox', '', 'k', '', '', '', 0, ?1, '', '', '', '', '', '', \
             '', '', '', NULL, NULL, 'to_confirm', ?1, NULL, ?2, NULL, NULL, 1)",
            params![unlist::i18n::now(), case],
        )
        .unwrap();
    home.tick(40);
    assert_eq!((home.state(case), home.pending(case)), (State::Overdue, None));
    assert!(!home.can(case, Action::SendReminder));
    for action in [Action::SendReminder, Action::DraftComplaint] {
        refused(home.try_act(case, action, 41), "waits to be confirmed");
    }
    home.db.execute("UPDATE cases_reply SET status = 'dismissed'", []).unwrap();
    home.act(case, Action::SendReminder, 41);
}

// --- Re-checks ------------------------------------------------------------------------------------

#[test]
fn asking_again_early_needs_a_reason() {
    let mut home = Home::new();
    let case = home.sent("acme", broker);
    home.answer(case, Action::NothingHeld, 5);
    let data = home.folder.path().to_owned();
    let early =
        |home: &mut Home, reason: &str, n| change(&mut home.db, |db| rechecks::early(db, &data, case, reason, days(n)));
    refused(early(&mut home, "  \n", 10), "Say why");
    early(&mut home, "New\nmail", 10).unwrap();
    let event = home.events(case, EventKind::RecheckDue).remove(0);
    assert_eq!((&event.details["early"], &event.details["reason"]), (&true.into(), &"New mail".into()));
    // Discarded, the planned date stays; a due one comes back after the interval.
    let draft = home.pending(case).unwrap();
    change(&mut home.db, |db| sending::discard(db, draft.id, days(10))).unwrap();
    assert_eq!(home.case(case).recheck_on, Some(days(95)));
    home.tick(95);
    let draft = home.pending(case).unwrap();
    change(&mut home.db, |db| sending::discard(db, draft.id, days(95))).unwrap();
    assert_eq!(home.case(case).recheck_on, Some(days(95 + 90)));

    // The same for a Case that was closed by an answer and reopened.
    let case = home.sent("shop", plain);
    home.answer(case, Action::NothingHeld, 5);
    home.act(case, Action::Reopen, 6);
    refused(home.try_act(case, Action::PrepareRequest, 6), "needs a reason");
    home.act(case, Action::PrepareRequest, 5 + 365);
}

#[test]
fn the_override_moves_or_ends_the_recheck() {
    let mut home = Home::new();
    let case = home.sent("acme", broker);
    home.answer(case, Action::NothingHeld, 10);
    let set = |home: &mut Home, value: &str| change(&mut home.db, |db| rechecks::set_override(db, case, value));
    set(&mut home, " 30 ").unwrap();
    assert_eq!(home.case(case).recheck_on, Some(days(40)));
    for wrong in ["0", "-1", "123456", "1.5", "soon", "１"] {
        refused(set(&mut home, wrong), "Enter a number of days");
    }
    set(&mut home, "").unwrap();
    assert_eq!(home.case(case).recheck_on, Some(days(100)));
    set(&mut home, "Close").unwrap();
    assert_eq!((home.state(case), home.case(case).recheck_on), (State::Closed, None));
    // A list could hold any number of days.
    let case = home.sent("forever", |new| new.recheck_default = Some(i64::MAX));
    home.answer(case, Action::NothingHeld, 10);
    assert_eq!(home.case(case).recheck_on, Some(Date::MAX));
}

#[test]
fn one_case_that_fails_does_not_stop_the_others() {
    let mut home = Home::new();
    let cases: Vec<i64> = ["a", "b", "c"].map(|slug| home.sent(slug, broker)).into();
    for case in &cases {
        home.answer(*case, Action::NothingHeld, 5);
    }
    home.db.execute("UPDATE organizations_organization SET email = '' WHERE slug = 'b'", []).unwrap();
    let data = home.folder.path();
    assert_eq!(jobs::prepare_due_rechecks(&mut home.db, data, days(95)).unwrap(), (2, 1));
    assert_eq!(home.state(cases[1]), State::Resting);
}

// --- Taking a step back ---------------------------------------------------------------------------

#[test]
fn a_mistake_is_taken_back_with_its_upload() {
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    let data = home.folder.path().to_owned();
    let event = home.answer(case, Action::Refused, 5);
    let file = |home: &Home, name, event| {
        let content = storage::Content::Bytes { name, content_type: "", data: b"x" };
        storage::store(&home.db, &data, &home.case(case), content, event, None).unwrap().stored_path
    };
    let (wrong, kept) = (file(&home, "wrong.pdf", Some(event.id)), file(&home, "right.pdf", None));
    cases::take_back(&mut home.db, &data, case).unwrap();
    assert_eq!((data.join(wrong).exists(), data.join(kept).exists()), (false, true));
    let now = home.case(case);
    assert_eq!((now.state, now.request.as_str(), now.due_date), (State::Waiting, "access", Some(date(2025, 4, 3))));
    assert!(home.events(case, EventKind::Refused).is_empty());

    // "Sent" can be taken back too, but nothing that something else followed.
    cases::take_back(&mut home.db, &data, case).unwrap();
    assert_eq!(home.pending(case).unwrap().status, DraftStatus::HandedOver);
    refused(cases::take_back(&mut home.db, &data, case), "something happened after it");
}

// --- Where the Python build was wrong ---------------------------------------------------------------

#[test]
fn a_paused_case_hears_more_from_the_organization() {
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    home.answer(case, Action::IdOrDetailsAsked, 5);
    home.answer(case, Action::IdOrDetailsAsked, 7); // the same question again
    let reasons = Answer { with_reasons: true, ..Answer::default() };
    change(&mut home.db, |db| record_outcome(db, case, Action::ExtensionAnnounced, days(8), &reasons)).unwrap();
    assert_eq!((home.state(case), home.case(case).due_date), (State::Paused, None)); // the question is still open
    home.act(case, Action::PushBack, 9);
    home.send(case, 9);
    let three_months = date(2025, 6, 3);
    assert!(home.case(case).due_date.unwrap() >= three_months, "{:?}", home.case(case).due_date);
}

#[test]
fn an_answer_that_comes_before_the_removal_request_left() {
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    home.answer(case, Action::ListingFound, 5);
    let draft = home.act(case, Action::RequestRemoval, 6).unwrap();
    home.answer(case, Action::Removed, 7);
    assert_eq!((home.state(case), home.draft(draft.id).status), (State::Resting, DraftStatus::Discarded));
    // The first request has no answer before it was sent.
    let other = home.open("other", plain);
    let early = change(&mut home.db, |db| record_outcome(db, other, Action::Removed, days(1), &Answer::default()));
    refused(early, "not been asked anything");
}

#[test]
fn an_extension_recorded_after_a_later_one_is_judged_by_its_own_day() {
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    home.tick(50);
    let reasons = Answer { with_reasons: true, ..Answer::default() };
    for (day, state) in [(45, State::Overdue), (10, State::Waiting)] {
        change(&mut home.db, |db| record_outcome(db, case, Action::ExtensionAnnounced, days(day), &reasons)).unwrap();
        let pending = home.pending(case).map_or(home.state(case), |draft| draft.return_state);
        assert_eq!(pending, state, "day {day}");
    }
    assert_eq!(home.case(case).due_date, Some(date(2025, 6, 3)));
}

#[test]
fn a_dropped_draft_that_may_have_left_stays_in_the_history() {
    let said = |home: &Home, case: i64| {
        let events = cases::events(&home.db, case).unwrap();
        events.iter().filter(|event| format!("{:?}", event.details).contains("nobody knows whether")).count()
    };
    // Nobody knows yet when the answer comes.
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    home.tick(40);
    let mut home = home.live();
    let reminder = home.pending(case).unwrap().id;
    home.approve(reminder, |db, _| {
        change(db, |db| record_outcome(db, case, Action::Refused, days(39), &Answer::default())).unwrap();
        Delivery::Unknown
    })
    .unwrap();
    assert_eq!((home.draft(reminder).status, said(&home, case)), (DraftStatus::Discarded, 1));
    // It was known to be lost before.
    let mut home = Home::new();
    let case = home.sent("acme", plain);
    home.tick(40);
    let mut home = home.live();
    home.approve(home.pending(case).unwrap().id, |_, _| Delivery::Unknown).unwrap();
    home.db.execute("UPDATE cases_draft SET approved_at = '2025-04-12T00:00:00Z'", []).unwrap();
    home.answer(case, Action::Refused, 41);
    assert_eq!((home.state(case), said(&home, case)), (State::Refused, 1));
}

#[test]
fn an_earlier_stop_is_not_rewritten() {
    let mut home = Home::new().live();
    let case = home.open("acme", plain);
    change(&mut home.db, |db| cases::stop(db, case, "", DAY0)).unwrap();
    home.db.execute("UPDATE cases_caseevent SET recorded_at = '2025-03-03T00:00:00Z'", []).unwrap();
    let stop = home.events(case, EventKind::Stopped)[0].details.clone();
    home.act(case, Action::Reopen, 1);
    let draft = match home.pending(case) {
        Some(draft) => draft,
        None => home.act(case, Action::PrepareRequest, 1).unwrap(),
    };
    home.approve(draft.id, |db, _| {
        let closed = "UPDATE cases_case SET state = 'closed'; UPDATE cases_draft SET status = 'discarded'";
        db.execute_batch(closed).unwrap(); // closed by something else than a stop
        Delivery::Sent
    })
    .unwrap();
    assert_eq!(home.events(case, EventKind::Stopped)[0].details, stop);
}
