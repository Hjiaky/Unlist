// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The promises about replies: none is lost, none is taken in twice, and nothing changes on a guess.
//! `replies_stories.rs` compares many random households with the Python build; these say what has to hold.

use std::{cell::RefCell, fs, path::Path, time::Instant};

use jiff::{
    SignedDuration, Timestamp, ToSpan,
    civil::{Date, date},
};
use rusqlite::{Connection, params};
use unlist::{
    cases::{self, Answer, CaseError, act, change, has_unread_reply, jobs, sending, take_back},
    db,
    i18n::{Lang, now, read_said, with_lang},
    lifecycle::{Action, State},
    mbox,
    message::Message,
    model::{Attachment, Case, Draft, Event, Organization, Record, Reply, Subject},
    replies::{self, Ingested, Matcher, Source, Waiting, Why, assign, confirm, dismiss, waiting},
    reply_text::Suggestion,
    storage, subjects,
};

/// A Monday in the past: nothing can be marked sent in the future.
const DAY0: Date = date(2025, 3, 3);
const ARRIVED: &str = "Mon, 10 Mar 2025 12:00:00 +0000";

fn days(n: i64) -> Date {
    DAY0 + n.days()
}

struct Home {
    db: Connection,
    alex: i64,
    folder: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let db = db::open(&folder.path().join(db::FILE)).unwrap();
        let mut home = Self { db, alex: 0, folder };
        home.alex = home.subject("Alex Example", "alex@example.org");
        home
    }

    fn subject(&mut self, name: &str, email: &str) -> i64 {
        let id = subjects::add(&mut self.db, name, "DE", email, None, "").unwrap();
        let subject = Subject::get(&self.db, id).unwrap();
        subjects::record_consent(&mut self.db, &subject, "subject").unwrap();
        id
    }

    fn data(&self) -> &Path {
        self.folder.path()
    }

    /// A Case at an Organization of this name, whose Access Request waits for approval.
    fn open(&mut self, subject: i64, slug: &str) -> i64 {
        let mut new = Organization::blank(slug, &slug.to_uppercase());
        new.email = format!("privacy@{slug}.example");
        new.relevant_countries = serde_json::json!(["de"]);
        new.request_language = "en".to_owned();
        new.save(&self.db).unwrap();
        let data = self.folder.path();
        change(&mut self.db, |db| cases::open_case(db, data, subject, new.id, false, DAY0)).unwrap().id
    }

    fn approve(&mut self, case: i64) -> Draft {
        let draft = cases::pending_draft(&self.db, case).unwrap().unwrap();
        let seen = sending::fingerprint(&self.db, &draft).unwrap();
        sending::approve(&mut self.db, draft.id, &seen, DAY0, |_, _| panic!("sent by Unlist")).unwrap()
    }

    fn send(&mut self, case: i64, n: i64) -> Draft {
        let draft = self.approve(case);
        change(&mut self.db, |db| sending::mark_sent(db, draft.id, days(n))).unwrap();
        draft
    }

    /// A Case of Alex at acme.example whose Access Request was sent on the first day.
    fn sent(&mut self) -> (i64, Draft) {
        let case = self.open(self.alex, "acme");
        let draft = self.send(case, 0);
        (case, draft)
    }

    fn ingest(&mut self, raw: impl AsRef<[u8]>) -> Result<Ingested, CaseError> {
        self.ingest_with(raw, Source::Imap, &|_, _, _| None)
    }

    fn ingest_with(
        &mut self,
        raw: impl AsRef<[u8]>,
        source: Source,
        ask: replies::Suggest,
    ) -> Result<Ingested, CaseError> {
        let matcher = Matcher::new(&self.db, self.alex).unwrap();
        let raw = raw.as_ref();
        replies::ingest(&mut self.db, self.folder.path(), &matcher, &Message::read(raw), raw, source, ask)
    }

    /// Take in a message that has to be stored.
    fn reply(&mut self, raw: impl AsRef<[u8]>) -> Reply {
        match self.ingest(raw).unwrap() {
            Ingested::Stored(id) => self.again(id),
            other => panic!("{other:?}"),
        }
    }

    fn again(&self, reply: i64) -> Reply {
        Reply::get(&self.db, reply).unwrap()
    }

    fn confirm(&mut self, reply: &Reply, outcome: Option<Action>, answer: &Answer) -> Result<Event, CaseError> {
        let event = change(&mut self.db, |db| confirm(db, reply.id, outcome, reply.received_on(), answer))?;
        Ok(Event::get(&self.db, event)?)
    }

    fn state(&self, case: i64) -> State {
        Case::get(&self.db, case).unwrap().state
    }

    fn count(&self, table: &str) -> i64 {
        self.db.query_row(&format!("SELECT COUNT(*) FROM cases_{table}"), [], |row| row.get(0)).unwrap()
    }

    /// Every file below `attachments`, and how large they are together.
    fn files(&self) -> (Vec<String>, u64) {
        let (mut found, mut size, mut folders) = (Vec::new(), 0, vec![self.data().join("attachments")]);
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    size += path.metadata().unwrap().len();
                    found.push(path.strip_prefix(self.data()).unwrap().to_str().unwrap().to_owned());
                }
            }
        }
        (found, size)
    }

    fn attachments(&self, reply: i64) -> Vec<Attachment> {
        Attachment::all(&self.db, "WHERE reply_id = ?1 ORDER BY id", [reply]).unwrap()
    }
}

/// A message of ACME. `more` are further headers, each with its line feed.
fn mail(id: &str, more: &str, body: &str) -> String {
    format!(
        "From: Privacy Team <privacy@acme.example>\nTo: alex@example.org\nSubject: Your request\nDate: {ARRIVED}\n\
         Message-ID: <{id}@mail.acme.example>\n{more}\n{body}\n"
    )
}

fn answer(draft: &Draft, id: &str, body: &str) -> String {
    mail(id, &format!("In-Reply-To: {}\n", draft.message_id), body)
}

/// Each file as its headers, an empty line and its content.
fn with_files(draft: &Draft, id: &str, files: &[String]) -> String {
    let more = format!("In-Reply-To: {}\nContent-Type: multipart/mixed; boundary=BB\n", draft.message_id);
    mail(id, &more, &format!("--BB\n\nHello\n--BB\n{}\n--BB--", files.join("\n--BB\n")))
}

fn file(name: &str) -> String {
    format!("Content-Type: text/csv\nContent-Disposition: attachment; filename=\"{name}\"\n\na,b")
}

fn bounce(draft: &str, subject_line: &str) -> String {
    format!(
        "From: MAILER-DAEMON@mail.example.org\nSubject: Undelivered Mail\nDate: {ARRIVED}\nMessage-ID: <b{}\n\
         Content-Type: multipart/report; report-type=delivery-status; boundary=BB\n\n--BB\n\nNot delivered.\n--BB\n\
         Content-Type: message/delivery-status\n\nReporting-MTA: dns; mail.example.org\n\nAction: failed\n\n--BB\n\
         Content-Type: message/rfc822\n\nSubject: {subject_line}\nMessage-ID: {draft}\n\nThe request.\n--BB--\n",
        &draft[1..]
    )
}

fn refused<T: std::fmt::Debug>(result: Result<T, CaseError>, why: &str) {
    match result {
        Err(CaseError::Say(sentence)) if sentence.contains(why) => {}
        other => panic!("{other:?}"),
    }
}

// --- None is lost, and none is taken in twice ------------------------------------------------------

#[test]
fn what_could_not_be_stored_can_be_stored_later() {
    let mut home = Home::new();
    let (_, draft) = home.sent();
    let raw = with_files(&draft, "1", &[file("a.csv"), file("b.csv")]);

    // Somebody else writes.
    home.db.busy_timeout(std::time::Duration::ZERO).unwrap();
    let mut other = db::connect(&home.data().join(db::FILE)).unwrap();
    let lock = db::write(&mut other).unwrap();
    assert!(matches!(home.ingest(&raw), Err(CaseError::Broken(_))));
    drop(lock);

    // No file can be written.
    fs::write(home.data().join("attachments"), "in the way").unwrap();
    assert!(matches!(home.ingest(&raw), Err(CaseError::Files(_))));
    fs::remove_file(home.data().join("attachments")).unwrap();

    // It fails after the first files are there, or at the very end.
    for when in [
        "BEFORE INSERT ON cases_attachment WHEN NEW.original_name = 'b.csv'",
        "BEFORE UPDATE ON cases_reply WHEN NEW.raw_attachment_id IS NOT NULL",
    ] {
        home.db
            .execute_batch(&format!("CREATE TRIGGER no {when} BEGIN SELECT RAISE(ABORT, 'disk full'); END"))
            .unwrap();
        assert!(matches!(home.ingest(&raw), Err(CaseError::Broken(_))));
        home.db.execute_batch("DROP TRIGGER no").unwrap();
    }
    assert_eq!((home.count("reply"), home.count("attachment"), home.files().0.len()), (0, 0, 0));

    let reply = home.reply(&raw);
    assert_eq!((home.attachments(reply.id).len(), home.files().0.len()), (3, 3));
    assert_eq!(storage::integrity_check(&home.db, home.data()).unwrap(), Vec::<String>::new());
}

#[test]
fn a_message_is_taken_in_once() {
    let mut home = Home::new();
    let (_, draft) = home.sent();
    let raw = answer(&draft, "Same", "Hello");
    home.reply(&raw);
    for again in [raw.clone(), raw.replace("<Same@mail", "<SAME@MAIL")] {
        assert_eq!(home.ingest_with(again, Source::Mbox, &|_, _, _| None).unwrap(), Ingested::NotForUs(Why::Duplicate));
    }
    // Two at the same moment: the other one is stored while the language model thinks about this one.
    let path = home.data().join(db::FILE);
    let data = home.data().to_owned();
    let raw = answer(&draft, "2", "Hello");
    let alex = home.alex;
    let done = home.ingest_with(&raw, Source::Imap, &|_, _, _| {
        let mut other = db::connect(&path).unwrap();
        let matcher = Matcher::new(&other, alex).unwrap();
        let message = Message::read(raw.as_bytes());
        assert!(replies::ingest_imported(&mut other, &data, &matcher, &message, raw.as_bytes(), &|_, _, _| None));
        None
    });
    assert_eq!(done.unwrap(), Ingested::NotForUs(Why::Duplicate));
    assert_eq!((home.count("reply"), home.files().0.len()), (2, 2));
}

#[test]
fn nothing_is_taken_in_without_consent() {
    let mut home = Home::new();
    let (case, draft) = home.sent();
    let raw = answer(&draft, "1", "Hello");
    let withdraw = |path: &Path, alex| {
        let mut db = db::connect(path).unwrap();
        let alex = Subject::get(&db, alex).unwrap();
        subjects::withdraw_consent(&mut db, &alex).unwrap();
    };
    // Withdrawn while the language model thinks.
    let (path, alex) = (home.data().join(db::FILE), home.alex);
    let done = home.ingest_with(&raw, Source::Imap, &|_, _, _| {
        withdraw(&path, alex);
        None
    });
    assert_eq!(done.unwrap(), Ingested::NotForUs(Why::NoConsent));
    for source in [Source::Imap, Source::Upload { case }] {
        let done = home.ingest_with(&raw, source, &|_, _, _| panic!("nobody may read it")).unwrap();
        assert_eq!(done, Ingested::NotForUs(Why::NoConsent));
    }
    assert_eq!((home.count("reply"), home.files().0.len()), (0, 0));
}

#[test]
fn a_reply_in_an_mbox_file_finds_its_case() {
    let mut home = Home::new();
    let (case, draft) = home.sent();
    let (bad, good) = (answer(&draft, "1", "Hello"), answer(&draft, "2", "We hold no personal data about you."));
    let sale = "From: news@unrelated.example\nSubject: Sale\n\nx\n";
    let file = format!("From x Mon Mar 10 12:00:00 2025\n{bad}\nFrom x\n{sale}\nFrom x\n{good}\n");
    let stop = "CREATE TRIGGER no BEFORE INSERT ON cases_reply WHEN NEW.message_id LIKE '<1@%' \
                BEGIN SELECT RAISE(ABORT, 'no'); END";
    home.db.execute_batch(stop).unwrap();
    let matcher = Matcher::new(&home.db, home.alex).unwrap();
    let data = home.folder.path();
    let mut done = Vec::new();
    for raw in mbox::messages(file.as_bytes()) {
        let raw = raw.unwrap().unwrap();
        let (message, ask): (_, replies::Suggest) = (raw.read(), &|_, _, _| None);
        done.push(replies::ingest_imported(&mut home.db, data, &matcher, &message, &raw.bytes, ask));
    }
    assert_eq!(done, [false, true, true]); // one that fails does not stop the import
    let replies = Reply::all(&home.db, "", []).unwrap();
    let [reply] = replies.as_slice() else { panic!("{replies:?}") };
    assert_eq!((reply.case_id, reply.matched_by.as_str(), reply.source.as_str()), (Some(case), "in_reply_to", "mbox"));
    assert_eq!(reply.suggested_outcome, "nothing_held");
}

// --- The language model ---------------------------------------------------------------------------

#[test]
fn the_language_model_is_asked_once_and_holds_nobody_up() {
    let mut home = Home::new();
    let (case, draft) = home.sent();
    let path = home.data().join(db::FILE);
    let asked = RefCell::new(Vec::new());
    let ask = |subject_line: &str, body: &str, has_files: bool| {
        asked.borrow_mut().push((subject_line.to_owned(), body.to_owned(), has_files));
        // The database is free meanwhile.
        let mut other = db::connect(&path).unwrap();
        other.busy_timeout(std::time::Duration::ZERO).unwrap();
        db::write(&mut other).unwrap();
        (body == "Hello").then(|| Suggestion {
            outcome: "refused",
            source: "llm",
            note: "x".repeat(600),
            exception: "§ 147 AO".to_owned(),
            suppression_confirmed: None,
            with_reasons: None,
        })
    };
    // From ACME, but not proven, so nobody knows the Case.
    let raw = with_files(&draft, "1", &[file("a.csv")]).replace("In-Reply-To", "X-Other");
    let Ingested::Stored(id) = home.ingest_with(raw, Source::Imap, &ask).unwrap() else { panic!() };
    let reply = home.again(id);
    assert_eq!((reply.case_id, reply.suggested_outcome.as_str(), reply.suggestion_note.len()), (None, "refused", 500));
    let data = home.folder.path();
    assign(&mut home.db, data, id, case).unwrap();
    let assigned = home.again(id);
    assert_eq!((assigned.case_id, assigned.suggested_exception.as_str()), (Some(case), "§ 147 AO"));
    assert_eq!((home.files().0.len(), home.attachments(id).len()), (2, 2));
    // Without an answer the keyword rules decide.
    home.ingest_with(answer(&draft, "2", "Keine Daten gespeichert."), Source::Imap, &ask).unwrap();
    assert_eq!(home.again(2).suggested_outcome, "nothing_held");
    // What needs no suggestion, or is not stored, is not read by it.
    for raw in [
        bounce(&draft.message_id, "x"),
        answer(&draft, "2", "again"),
        mail("3", "Auto-Submitted: auto-replied\n", &draft.subject_line)
            .replace("Subject: Your request", &format!("Subject: {}", draft.subject_line)),
        "From: news@unrelated.example\nSubject: Sale\n\nx".to_owned(),
        answer(&draft, "4", "x").replace("privacy@acme.example", "alex@example.org"),
    ] {
        home.ingest_with(raw, Source::Imap, &ask).unwrap();
    }
    assert_eq!(home.count("reply"), 4);
    let asked = asked.into_inner();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0], ("Your request".to_owned(), "Hello".to_owned(), true));
}

// --- Nothing changes on a guess --------------------------------------------------------------------

#[test]
fn only_a_bounce_of_the_last_email_is_recorded() {
    let mut home = Home::new();
    let (case, first) = home.sent();
    // A reference code is easy to copy.
    let forged = home.reply(bounce("<unknown@example.org>", &first.subject_line));
    assert_eq!((forged.case_id, forged.status.as_str()), (Some(case), "to_confirm"));
    assert_eq!((forged.suggested_outcome.as_str(), home.state(case)), ("bounce", State::Waiting));

    let real = home.reply(bounce(&first.message_id, "x"));
    assert_eq!((real.status.as_str(), home.state(case)), ("auto_recorded", State::Undeliverable));
    let event = Event::get(&home.db, real.event_id.unwrap()).unwrap();
    assert_eq!((event.occurred_on, &event.details["reply"]), (days(7), &serde_json::json!(real.id)));
    let files = home.attachments(real.id);
    assert_eq!((files.len(), files[0].event_id), (1, real.event_id)); // what came back is in the .eml

    // Sent again since: an old bounce in a later import says nothing about that.
    let data = home.folder.path();
    change(&mut home.db, |db| act(db, data, case, Action::FixContact, days(8))).unwrap();
    let second = home.send(case, 8);
    dismiss(&mut home.db, home.folder.path(), forged.id).unwrap();
    let late = bounce(&first.message_id, "x").replace("<b", "<late");
    assert_eq!(home.ingest(late).unwrap(), Ingested::NotForUs(Why::Superseded));
    assert_eq!(home.state(case), State::Waiting);
    home.reply(bounce(&second.message_id, "x"));
    assert_eq!(home.state(case), State::Undeliverable);

    // One of a letter that nobody marked sent says that it did leave.
    let other = home.open(home.alex, "beta");
    let draft = home.approve(other);
    let reply = home.reply(bounce(&draft.message_id, "x"));
    assert_eq!((reply.case_id, reply.status.as_str()), (Some(other), "to_confirm"));
}

#[test]
fn a_reply_waits_until_the_operator_confirms_it() {
    let mut home = Home::new();
    let (case, draft) = home.sent();
    let reply = home.reply(answer(&draft, "1", "We do not hold any personal data about you."));
    assert_eq!((reply.suggested_outcome.as_str(), home.state(case)), ("nothing_held", State::Waiting));
    let event = home.confirm(&reply, Some(Action::NothingHeld), &Answer::default()).unwrap();
    assert_eq!((event.occurred_on, home.state(case)), (days(7), State::Closed));
    let done = home.again(reply.id);
    assert_eq!((done.status.as_str(), done.event_id), ("confirmed", Some(event.id)));
    assert_eq!(home.attachments(reply.id)[0].event_id, Some(event.id));
    refused(home.confirm(&reply, Some(Action::NothingHeld), &Answer::default()), "already dealt with");
    refused(dismiss(&mut home.db, home.folder.path(), reply.id).map(|()| 0), "already dealt with");

    // Entered by mistake: it waits again, and keeps its files.
    take_back(&mut home.db, home.folder.path(), case).unwrap();
    let back = home.again(reply.id);
    assert_eq!((back.status.as_str(), back.event_id, home.state(case)), ("to_confirm", None, State::Waiting));
    let refusal = Answer { exception: "§ 147 AO", ..Answer::default() };
    let event = home.confirm(&back, Some(Action::Refused), &refusal).unwrap();
    assert_eq!(event.exception_text, "§ 147 AO");
}

#[test]
fn a_confirmation_that_fails_changes_nothing() {
    let mut home = Home::new();
    let (_, draft) = home.sent();
    let reply = home.reply(answer(&draft, "1", "Hello"));
    for day in [days(-9), unlist::i18n::today() + 9.days()] {
        let answer = Answer::default();
        assert!(change(&mut home.db, |db| confirm(db, reply.id, Some(Action::NothingHeld), day, &answer)).is_err());
    }
    assert_eq!(home.again(reply.id), reply);
}

#[test]
fn kept_without_an_outcome_in_the_language_of_the_reader() {
    let mut home = Home::new();
    let (case, draft) = home.sent();
    let reply = home.reply(answer(&draft, "1", "We received your request."));
    let event = home.confirm(&reply, None, &Answer { note: "called them", ..Answer::default() }).unwrap();
    assert_eq!((home.state(case), event.kind.as_str()), (State::Waiting, "note"));
    assert_eq!(event.details["note"], "called them"); // the Python build dropped it
    let details = event.details.as_object().unwrap();
    assert_eq!(read_said(details), "Reply from privacy@acme.example attached (Your request).");
    with_lang(Lang::De, || {
        assert_eq!(read_said(details), "Antwort von privacy@acme.example abgelegt (Your request).");
    });
}

#[test]
fn nobody_is_reminded_while_a_reply_lies_unread() {
    let mut home = Home::new();
    let (case, draft) = home.sent();
    let reply = home.reply(answer(&draft, "1", "Hello"));
    jobs::mark_overdue(&mut home.db, home.folder.path(), days(40)).unwrap();
    assert_eq!((home.state(case), has_unread_reply(&home.db, case).unwrap()), (State::Overdue, true));
    let data = home.folder.path();
    let mut remind = || change(&mut home.db, |db| act(db, data, case, Action::SendReminder, days(41)));
    refused(remind(), "waits to be confirmed");
    dismiss(&mut home.db, data, reply.id).unwrap();
    change(&mut home.db, |db| act(db, data, case, Action::SendReminder, days(41))).unwrap();
}

// --- Which Case ------------------------------------------------------------------------------------

#[test]
fn the_sender_says_which_case_only_if_proven_and_in_time() {
    let mut home = Home::new();
    let (case, _) = home.sent();
    let proof = "Authentication-Results: mx.example.org; dkim=pass header.d=acme.example; dmarc=pass\n";
    let proven = mail("1", proof, "Hello");
    let found = home.reply(&proven);
    assert_eq!((found.case_id, found.matched_by.as_str()), (Some(case), "sender_domain"));
    let unproven = home.reply(mail("2", "", "Hello"));
    assert_eq!((unproven.case_id, unproven.raw_path.is_empty()), (None, false));
    let no_date = |id: &str| proven.replace("<1@", id).replace(&format!("Date: {ARRIVED}\n"), "");
    for raw in [
        no_date("<3@"),
        proven.replace("<1@", "<4@").replace("2025", "2024"),
        proven.replace("<1@", "<5@").replace("To:", "List-Unsubscribe: <mailto:u@acme.example>\nTo:"),
    ] {
        assert_eq!(home.ingest(raw).unwrap(), Ingested::NotForUs(Why::Unrelated));
    }
    let uploaded = home.ingest_with(no_date("<6@"), Source::Upload { case }, &|_, _, _| None).unwrap();
    assert!(matches!(uploaded, Ingested::Stored(_)));

    // With a second open Case there, nobody can tell.
    let second = home.open(home.alex, "acme-sales");
    home.db.execute("UPDATE organizations_organization SET email = 'sales@acme.example'", []).unwrap();
    home.send(second, 0);
    assert_eq!(home.reply(proven.replace("<1@", "<7@")).case_id, None);
}

#[test]
fn a_reply_never_arrives_in_the_future() {
    let mut home = Home::new();
    let (_, draft) = home.sent();
    let ahead = (Timestamp::now() + SignedDuration::from_hours(20)).strftime("%a, %d %b %Y %H:%M:%S +0000").to_string();
    let reply = home.reply(answer(&draft, "1", "Hello").replace(ARRIVED, &ahead));
    assert!(reply.received_at <= now());
}

#[test]
fn a_case_of_somebody_else_is_out_of_reach() {
    let mut home = Home::new();
    home.sent();
    let sam = home.subject("Sam", "sam@example.net");
    let theirs = home.open(sam, "beta");
    let reply = home.reply(mail("1", "", "Hello"));
    let data = home.folder.path();
    refused(assign(&mut home.db, data, reply.id, theirs), "same Subject");
    assert_eq!(home.again(reply.id), reply);
    assert!(home.ingest_with(mail("2", "", "x"), Source::Upload { case: theirs }, &|_, _, _| None).is_err());
    assert_eq!((home.count("reply"), home.files().0.len()), (1, 1));
}

// --- Files -----------------------------------------------------------------------------------------

#[test]
fn dismissing_leaves_the_headers_only() {
    let mut home = Home::new();
    let (case, draft) = home.sent();
    let body = "We cannot delete your data. We must retain invoices under § 147 AO.";
    let raw = with_files(&draft, "1", &[file("a.csv")]).replace("Hello", body);
    let reply = home.reply(&raw);
    assert!(reply.suggested_exception.contains("147 AO"));

    // If it fails, the files are still there.
    home.db
        .execute_batch("CREATE TRIGGER no BEFORE UPDATE ON cases_reply BEGIN SELECT RAISE(ABORT, 'no'); END")
        .unwrap();
    assert!(dismiss(&mut home.db, home.folder.path(), reply.id).is_err());
    assert_eq!((home.files().0.len(), home.attachments(reply.id).len()), (2, 2));
    home.db.execute_batch("DROP TRIGGER no").unwrap();

    let unmatched = home.reply(mail("2", "", body));
    for id in [reply.id, unmatched.id] {
        dismiss(&mut home.db, home.folder.path(), id).unwrap();
        let left = home.again(id);
        assert_eq!((left.status.as_str(), left.subject_line.as_str()), ("dismissed", "Your request"));
        assert!(!format!("{left:?}").contains("147 AO"), "{left:?}");
    }
    assert_eq!((home.files().0.len(), home.count("attachment")), (0, 0));
    assert_eq!(home.ingest(&raw).unwrap(), Ingested::NotForUs(Why::Duplicate));
    assert_eq!(home.state(case), State::Waiting);
}

#[test]
fn names_from_strangers_lead_nowhere() {
    let mut home = Home::new();
    let (case, draft) = home.sent();
    let long = format!("{}.pdf", "ä".repeat(400));
    let names = ["../../../etc/passwd", "/etc/cron.d/x", "..\\..\\x.exe", "CON", "..", "a/b/", "\0\u{202e}x", &long];
    let files: Vec<String> = names.iter().map(|name| file(&name.replace('\\', "\\\\"))).collect();
    let attached = "Content-Type: message/rfc822\nContent-Disposition: attachment\n\nSubject: inner\n\nx".to_owned();
    let reply = home.reply(with_files(&draft, "1", &[files, vec![attached]].concat()));
    let found = home.attachments(reply.id);
    assert_eq!(found.len(), names.len() + 2);
    assert!(found[names.len() + 1].original_name.ends_with(".eml"));
    let folder = format!("attachments/{}/{case}/", home.alex);
    for one in &found {
        let name = one.stored_path.strip_prefix(&folder).unwrap();
        assert!(storage::storable(name), "{name}");
        assert!(!one.original_name.contains(['/', '\\']) && !one.original_name.is_empty(), "{one:?}");
    }
    let (on_disk, _) = home.files();
    assert!(on_disk.len() == found.len() && on_disk.iter().all(|path| path.starts_with(&folder)));
    assert_eq!(storage::integrity_check(&home.db, home.data()).unwrap(), Vec::<String>::new());
}

#[test]
fn huge_messages_stop_nothing() {
    const MB: usize = 1024 * 1024;
    let mut home = Home::new();
    let (_, draft) = home.sent();
    let many: Vec<String> = (0..10_000).map(|number| file(&format!("{number}.csv"))).collect();
    let large = format!("{}\n{}", file("large.bin"), "x".repeat(60 * MB));
    for (id, raw, files) in [
        ("1", with_files(&draft, "1", &many), 50),
        ("2", with_files(&draft, "2", &[large]), 1), // too large for a file of its own, but in the .eml
        ("3", answer(&draft, "3", &"x".repeat(100 * MB)), 1),
    ] {
        let (before, started) = (home.files().1, Instant::now());
        let reply = home.reply(&raw);
        assert!(started.elapsed().as_secs() < 60, "message {id} took {:?}", started.elapsed());
        assert!(reply.body.chars().count() <= 200_000);
        assert!(home.attachments(reply.id).len() <= files, "message {id}: {}", home.attachments(reply.id).len());
        assert!(home.files().1 - before < raw.len() as u64 + 1000, "message {id}");
    }
}

// --- What the pages show ---------------------------------------------------------------------------

#[test]
fn the_nearest_deadline_comes_first_and_mail_without_a_case_last() {
    let mut home = Home::new();
    let (first, draft) = home.sent();
    let later = home.open(home.alex, "beta");
    let later_draft = home.send(later, 5);
    let none = home.open(home.alex, "gamma");
    let no_deadline = home.approve(none);
    home.reply(mail("0", "", "x"));
    home.reply(answer(&no_deadline, "1", "x"));
    home.reply(answer(&later_draft, "2", "x"));
    home.reply(with_files(&draft, "3", &[file("a.csv")]));
    let found: Vec<Waiting> = waiting(&home.db).unwrap();
    let order: Vec<_> = found.iter().map(|one| one.reply.case_id).collect();
    assert_eq!(order, [Some(first), Some(later), Some(none), None]);
    let case = found[0].case.as_ref().unwrap();
    let stored = Case::get(&home.db, first).unwrap();
    assert_eq!((&case.reference, case.state, case.due_date), (&stored.reference, State::Waiting, stored.due_date));
    assert_eq!((case.organization.as_str(), found[0].subject.as_str()), ("ACME", "Alex Example"));
    assert_eq!(found[0].reply, home.again(found[0].reply.id));
    let names: Vec<Vec<&str>> =
        found.iter().map(|one| one.files.iter().map(|f| f.original_name.as_str()).collect()).collect();
    assert_eq!(names, [vec!["a.csv"], vec![], vec![], vec![]]);
    assert!(found[3].case.is_none());
    home.db.execute("UPDATE cases_reply SET status = 'dismissed' WHERE id != ?1", params![found[1].reply.id]).unwrap();
    assert_eq!(waiting(&home.db).unwrap().len(), 1);
}
