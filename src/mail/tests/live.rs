// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Live scans against a fake server that speaks IMAP over TLS on a local socket.

use std::{cell::RefCell, collections::BTreeMap};

use jiff::{SignedDuration, Timestamp};

use super::*;
use crate::{
    background::Outcome,
    imap::tests::{Fake, PASSWORD},
    mail::{
        connections::{self, Settings},
        live::{due_connections, read_mailbox, rescan_live_mailboxes, scan},
    },
    model::Connection,
    wire::fake::Server,
};

/// A newsletter as a mail server has it.
fn letter(number: i64, from: &str, subject: &str, date: &str, more: &str) -> Vec<u8> {
    let domain = from.rsplit('@').next().unwrap();
    let date = if date.is_empty() { String::new() } else { format!("Date: {date}\n") };
    format!(
        "Authentication-Results: mx.example.org; dmarc=pass header.from={domain}\nFrom: \"Sender\" <{from}>\n\
         Subject: {subject}\n{date}Message-ID: <m{number}@{domain}>\nList-Unsubscribe: <https://{domain}/u>\n{more}\n\
         BODYSECRET {number}\n"
    )
    .replace('\n', "\r\n")
    .into_bytes()
}

const OCTOBER: &str = "Wed, 01 Oct 2025 09:00:00 +0000";

fn two() -> BTreeMap<i64, Vec<u8>> {
    [(1, letter(1, "a@bigshop.de", "News", OCTOBER, "")), (2, letter(2, "a@pay.example", "Your receipt", OCTOBER, ""))]
        .into()
}

fn fake(messages: BTreeMap<i64, Vec<u8>>) -> Fake {
    let mut fake = Fake::new([]);
    fake.folders[0].messages = messages;
    fake
}

struct Live {
    world: World,
    server: Server,
}

impl Live {
    fn new(fake: Fake) -> Self {
        let world = World::new();
        let server = fake.start();
        let settings = Settings {
            imap_host: "localhost".into(),
            imap_port: server.port,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            username: "alex@example.org".into(),
        };
        connections::save(&world.db, 1, &settings, PASSWORD).unwrap();
        Self { world, server }
    }

    /// The same mailbox, as it is now.
    fn becomes(&mut self, fake: Fake) {
        self.server = fake.start();
        self.world.db.execute("UPDATE mail_mailboxconnection SET imap_port = ?1", [self.server.port]).unwrap();
    }

    fn connection(&self) -> Connection {
        connections::of_mailbox(&self.world.db, 1).unwrap().unwrap()
    }

    /// Scan as the button does.
    fn scan(&mut self) -> ImportRun {
        let connection = self.connection();
        let run = scan(&self.world.app, &mut self.world.db, connection).unwrap();
        self.world.wait(&run)
    }

    /// Scan on this thread, and give what may be an answer to `take`.
    fn read(&mut self, take: impl TakeReply) -> Option<ImportRun> {
        let (world, connection) = (&self.world, self.connection());
        let row = runs::start(&world.db, &world.alex, "imap", Some(1), "").unwrap();
        let id = row.id;
        Run::new(&world.app, row, world.alex.clone(), Some(connection)).work(|run| read_mailbox(run, take));
        ImportRun::first(&world.db, "WHERE id = ?1", [id]).unwrap()
    }

    /// The numbers asked for: "1:2" for headers, "2" for a whole message.
    fn asked(&self) -> Vec<String> {
        let number = |line: String| line.split("UID FETCH ").nth(1)?.split(' ').next().map(str::to_owned);
        self.server.said().into_iter().filter_map(number).collect()
    }

    fn place(&self) -> (String, Option<i64>, i64) {
        let Connection { folder, uidvalidity, last_uid, .. } = self.connection();
        (folder, uidvalidity, last_uid)
    }
}

#[test]
fn a_scan_reads_headers_and_remembers_where_it_was() {
    let mut messages = two();
    messages.insert(3, letter(3, "a@brand.example", "News", "", "")); // without a date
    let mut live = Live::new(fake(messages));
    connections::record_problem(&live.world.db, 1, Some(&i18n::Text::new("The mailbox was disconnected."))).unwrap();
    let run = live.scan();
    assert_eq!((run.failure.as_str(), run.total, run.authenticated), ("", 3, 3));
    assert_eq!((run.source.as_str(), run.mailbox_id, run.filename.as_str()), ("imap", Some(1), "INBOX"));
    assert_eq!(live.asked(), ["1:3"]);
    assert!(live.server.said().iter().all(|line| !line.contains("SELECT")));
    assert_eq!(live.place(), ("INBOX".into(), Some(7), 3));
    let connection = live.connection();
    assert!(connection.last_scan_at.is_some() && connection.last_attempt_at.is_some());
    assert_eq!(connection.last_error, "");
    assert_eq!(live.world.found().len(), 3);
    let arrived: String = live.world.one("SELECT MIN(first_seen) FROM mail_discovery");
    assert_eq!(arrived, "2024-07-17T00:44:25Z"); // as the server says
}

#[test]
fn only_new_messages_are_read_until_the_numbers_change() {
    let mut live = Live::new(fake(two()));
    live.scan();
    let mut messages = two();
    live.becomes(fake(messages.clone()));
    let run = live.scan();
    assert_eq!((run.total, run.failure.as_str(), live.place().2), (0, "", 2));
    assert!(live.asked().is_empty());

    messages.insert(5, letter(5, "a@brand.example", "News", OCTOBER, ""));
    live.becomes(fake(messages.clone()));
    assert_eq!((live.scan().total, live.asked(), live.place().2), (1, vec!["3:5".to_owned()], 5));

    let mut renumbered = fake(messages);
    renumbered.folders[0].validity = 8;
    live.becomes(renumbered);
    let run = live.scan();
    assert_eq!((run.total, run.duplicates, live.asked()), (3, 3, vec!["1:5".to_owned()]));
    assert_eq!(live.place(), ("INBOX".into(), Some(8), 5));
    assert_eq!(live.world.emails("bigshop"), 1);
}

/// Alex asked Big Shop in September, and these may be answers: 2, 3, 5 and 7.
fn answers() -> BTreeMap<i64, Vec<u8>> {
    let bounce = "In-Reply-To: <other@example.org>\nContent-Type: multipart/report; report-type=delivery-status; \
                  boundary=b\n";
    let mut all: BTreeMap<i64, Vec<u8>> = [
        letter(1, "a@bigshop.de", "News", "Mon, 03 Mar 2025 09:00:00 +0000", ""), // before
        letter(2, "noreply@other.example", "Re: Auskunft", OCTOBER, "In-Reply-To: <Request-1@example.org>\n"),
        letter(3, "privacy@processor.example", "Ihre Anfrage [Ref u-7kq3]", OCTOBER, ""),
        letter(4, "alex@example.org", "Auskunft [Ref U-7KQ3]", OCTOBER, ""), // Alex's own copy
        letter(5, "service@mail.bigshop.de", "Ihr Anliegen", OCTOBER, ""),
        letter(6, "info@pay.example", "Your receipt", OCTOBER, ""),
        letter(7, "mailer-daemon@mx.example", "Undelivered Mail", OCTOBER, bounce), // what came back is inside
    ]
    .into_iter()
    .zip(1..)
    .map(|(letter, uid)| (uid, letter))
    .collect();
    let parts = "--b\r\nContent-Type: message/delivery-status\r\n\r\nAction: failed\r\n\r\n--b\r\n\
                 Content-Type: message/rfc822\r\n\r\nMessage-ID: <request-1@example.org>\r\n\r\n\r\n--b--\r\n";
    all.entry(7).and_modify(|bounce| bounce.extend(parts.bytes()));
    // Number 5 was written by hand.
    let by_hand = String::from_utf8(all[&5].clone()).unwrap().replace("List-Unsubscribe", "X-Other");
    all.insert(5, by_hand.into_bytes());
    all
}

fn asked_bigshop(fake: Fake) -> Live {
    let live = Live::new(fake);
    let (db, shop) = (&live.world.db, live.world.organization("bigshop").id);
    db.execute(
        "INSERT INTO cases_case (reference, state, request, result, direct_removal, recheck_override, created_at, \
         updated_at, organization_id, subject_id) VALUES ('U-7KQ3', 'waiting', 'access', '', 0, '', \
         '2025-09-01T00:00:00Z', '2025-09-01T00:00:00Z', ?1, ?2)",
        [shop, live.world.alex.id],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO cases_draft (kind, lang, channel, recipient, sender, subject_line, body, status, return_state, \
         created_at, sent_on, message_id, case_id, jurisdiction) VALUES ('access_request', 'de', 'email', \
         'datenschutz@bigshop.de', 'alex@example.org', '', '', 'sent', 'found', '2025-09-01T00:00:00Z', '2025-09-01', \
         '<request-1@example.org>', 1, 'EU');
         INSERT INTO cases_caseevent (kind, occurred_on, recorded_at, details, exception_text, case_id) VALUES \
         ('sent', '2025-09-01', '2025-09-01T00:00:00Z', '{\"draft\": 1, \"draft_kind\": \"access_request\"}', '', 1);",
    )
    .unwrap();
    live
}

#[test]
fn what_may_be_an_answer_is_read_in_full() {
    let mut live = asked_bigshop(fake(answers()));
    let taken = RefCell::new(Vec::new());
    let take = |_: &crate::replies::Matcher, message: &crate::message::Message, raw: &[u8]| {
        taken.borrow_mut().push((message.headers.text("Subject"), raw.to_vec()));
        Ok(())
    };
    let run = live.read(take).unwrap();
    assert_eq!((run.failure.as_str(), run.total), ("", 7));
    assert_eq!(live.asked(), ["1:7", "2", "3", "5", "7"]);
    let whole = answers();
    let wanted = [(2, "Re: Auskunft"), (3, "Ihre Anfrage [Ref u-7kq3]"), (5, "Ihr Anliegen"), (7, "Undelivered Mail")];
    let wanted = wanted.map(|(uid, subject)| (subject.to_owned(), whole[&uid].clone()));
    assert_eq!((&taken.borrow()[..], live.place().2), (&wanted[..], 7));
}

#[test]
fn replies_are_put_on_their_case() {
    let mut live = asked_bigshop(fake(answers()));
    let run = live.scan();
    assert_eq!((run.failure.as_str(), run.errors, live.place().2), ("", 0, 7));
    let replies = "SELECT group_concat(kind || ' ' || matched_by || ' ' || source || ' ' || status, ', ') FROM \
                   (SELECT * FROM cases_reply WHERE case_id = 1 ORDER BY id)";
    assert_eq!(
        live.world.one::<String>(replies),
        "reply in_reply_to imap to_confirm, reply reference imap to_confirm, reply sender_domain imap to_confirm, \
         bounce in_reply_to imap auto_recorded"
    );
    assert_eq!(live.world.one::<String>("SELECT state FROM cases_case"), "undeliverable");
    // The same mail from a file is known already; a file alone does the same.
    let file: Vec<u8> = answers()
        .into_values()
        .flat_map(|letter| [b"From x Wed Oct 01 09:00:00 2025\n".to_vec(), letter, b"\n".to_vec()].concat())
        .collect();
    let run = live.world.import(&file);
    assert_eq!((run.total, run.duplicates, live.world.count("cases_reply")), (7, run.authenticated, 4));
    let mut live = asked_bigshop(fake(BTreeMap::new()));
    assert_eq!(live.world.import(&file).failure, "");
    assert_eq!(live.world.one::<String>(replies).replace("mbox", "imap").matches("imap").count(), 4);
}

#[test]
fn a_reply_that_cannot_be_stored_is_fetched_again_by_the_next_scan() {
    let mut live = asked_bigshop(fake(answers()));
    let path = live.world.app.data.join(db::FILE);
    let taken = RefCell::new(Vec::new());
    let store = |raw: &[u8], db: &mut Db| -> Result<(), CaseError> {
        let change = db::write(db)?;
        let text = String::from_utf8_lossy(raw);
        taken.borrow_mut().push(text.split("BODYSECRET ").nth(1).unwrap()[..1].to_owned());
        Ok(change.commit()?)
    };
    // While number 3 comes in, somebody else holds the database.
    let mut number = 0;
    let run = live.read(|_: &_, _: &_, raw: &[u8]| {
        number += 1;
        let (mut mine, mut other) = (db::connect(&path)?, db::connect(&path)?);
        mine.busy_timeout(Duration::ZERO)?;
        let _lock = (number == 2).then(|| db::write(&mut other).unwrap());
        store(raw, &mut mine)
    });
    let run = run.unwrap();
    assert_eq!(*taken.borrow(), ["2", "5", "7"]); // the others are not held up
    assert_eq!(live.place().2, 2); // the last number before the reply
    let problem = i18n::kept(&run.failure);
    assert!(problem.starts_with("Some replies could not be stored (database is locked"), "{problem}");
    assert_eq!(live.connection().last_error, run.failure);
    assert!(live.connection().last_scan_at.is_none());
    assert_eq!(live.world.emails("payco"), 1); // what was found is kept

    live.becomes(fake(answers()));
    let run = live.read(|_: &_, _: &_, raw: &[u8]| store(raw, &mut db::connect(&path)?)).unwrap();
    assert_eq!(live.asked(), ["3:7", "3", "5", "7"]);
    assert_eq!(*taken.borrow(), ["2", "5", "7", "3", "5", "7"]); // who stores them knows 5 and 7 already
    assert_eq!((run.failure.as_str(), run.duplicates, live.place().2), ("", 4, 7));
    assert_eq!((live.connection().last_error.as_str(), live.world.emails("payco")), ("", 1));
}

#[test]
fn a_connection_lost_while_fetching_replies_goes_on_there() {
    let mut live = asked_bigshop(Fake { full: false, ..fake(answers()) });
    let run = live.read(no_replies()).unwrap();
    assert!(i18n::kept(&run.failure).contains("the next scan continues from there"), "{}", run.failure);
    assert_eq!((live.place().2, live.world.emails("payco")), (1, 1));
    live.becomes(fake(answers()));
    let run = live.scan();
    assert_eq!((run.failure.as_str(), run.duplicates, live.asked()[0].as_str()), ("", 5, "2:7"));
}

#[test]
fn a_connection_that_breaks_in_a_large_mailbox_loses_nothing_that_was_read() {
    let messages: BTreeMap<_, _> =
        (1..=2500).map(|uid| (uid, letter(uid, "a@bigshop.de", "News", OCTOBER, ""))).collect();
    let mut live = Live::new(Fake { breaks: 2200, ..fake(messages.clone()) });
    let run = live.scan();
    let problem = i18n::kept(&run.failure);
    assert!(problem.contains("closed the connection") && problem.ends_with("continues from there."), "{problem}");
    // Messages are asked for in ranges, and only the first range is complete.
    assert_eq!((run.total, live.place().2, live.world.emails("bigshop")), (2199, 2000, 2199));
    live.becomes(fake(messages.clone()));
    let run = live.scan();
    assert_eq!((run.failure.as_str(), run.duplicates, live.asked()[0].as_str()), ("", 199, "2001:2500"));
    assert_eq!((live.place().2, live.world.emails("bigshop")), (2500, 2500));
    // Before the first message there is nothing to keep.
    let mut live = Live::new(Fake { breaks: 1, ..fake(messages) });
    let run = live.scan();
    assert!(run.finished_at.is_none() && !run.failure.is_empty() && live.place().0.is_empty());
}

#[test]
fn a_reply_nobody_can_read_is_counted_and_skipped() {
    let mut live = asked_bigshop(fake(answers()));
    let mut number = 0;
    let run = live.read(|_: &_, _: &_, _: &_| {
        number += 1;
        assert_ne!(number, 1, "on purpose");
        Ok(())
    });
    let run = run.unwrap();
    assert_eq!((run.failure.as_str(), run.errors, run.total), ("", 1, 7));
    assert_eq!((number, live.place().2), (4, 7));
}

#[test]
fn nothing_is_remembered_unless_everything_was_written() {
    let mut live = Live::new(fake(two()));
    let full = "CREATE TRIGGER full BEFORE INSERT ON mail_seenmessage BEGIN SELECT RAISE(ABORT, 'disk full'); END";
    live.world.db.execute_batch(full).unwrap();
    let run = live.scan();
    assert_eq!(i18n::kept(&run.failure), "Reading the mail stopped: disk full");
    assert_eq!((live.place(), live.world.count("mail_discovery")), ((String::new(), None, 0), 0));
    live.world.db.execute_batch("DROP TRIGGER full").unwrap();
    live.becomes(fake(two()));
    assert_eq!((live.scan().total, live.world.count("mail_discovery")), (2, 2));
}

#[test]
fn a_problem_is_kept_for_the_operator_in_both_languages() {
    let mut live = Live::new(Fake { password: "another".into(), ..fake(two()) });
    let run = live.scan();
    let problem = i18n::kept(&run.failure);
    assert!(problem.contains("use file import instead") && !problem.contains(PASSWORD), "{problem}");
    with_lang(Lang::De, || assert!(i18n::kept(&run.failure).contains("App-Passwort")));
    assert_eq!(live.connection().last_error, run.failure);
    assert!(live.connection().last_scan_at.is_none() && live.place().2 == 0);

    live.world.db.execute_batch("UPDATE mail_mailboxconnection SET imap_port = 1").unwrap();
    let problem = i18n::kept(&live.scan().failure);
    assert!(problem.starts_with("Could not reach the IMAP server localhost:1: "), "{problem}");

    // A password is bound to its mailbox: copied to another one it cannot be read.
    subjects::add_mailbox(&live.world.db, live.world.alex.id, "second@example.org").unwrap();
    live.world.db.execute_batch("UPDATE mail_mailboxconnection SET mailbox_id = 2").unwrap();
    let connection = connections::of_mailbox(&live.world.db, 2).unwrap().unwrap();
    let error = connections::password(&connection).unwrap_err().to_string();
    assert!(error.contains("cannot be read (This secret was stored with a different"), "{error}");
}

#[test]
fn nothing_is_read_without_consent_or_twice_at_once() {
    let mut live = Live::new(fake(two()));
    let connection = live.connection();
    runs::start(&live.world.db, &live.world.alex, "mbox", None, "").unwrap();
    let refused = scan(&live.world.app, &mut live.world.db, connection.clone());
    assert!(matches!(refused, Err(CaseError::Say(_))) && live.connection().last_attempt_at.is_none());
    runs::mark_interrupted(&live.world.db).unwrap();

    // Withdrawn between the button and the scan.
    let row = runs::start(&live.world.db, &live.world.alex, "imap", Some(1), "").unwrap();
    subjects::withdraw_consent(&mut live.world.db, &live.world.alex).unwrap();
    Run::new(&live.world.app, row.clone(), live.world.alex.clone(), Some(connection.clone()))
        .work(|run| read_mailbox(run, no_replies()));
    let run = ImportRun::get(&live.world.db, row.id).unwrap();
    assert!(i18n::kept(&run.failure).contains("no active consent"));
    assert!(matches!(scan(&live.world.app, &mut live.world.db, connection), Err(CaseError::Consent(_))));
    assert!(live.server.said().is_empty());
}

#[test]
fn a_mailbox_disconnected_or_changed_during_a_scan_gets_nothing_written_to_it() {
    let at_the_first_reply = |change: fn(&mut World)| {
        let mut live = asked_bigshop(fake(answers()));
        let mut world = World { db: db::connect(&live.world.app.data.join(db::FILE)).unwrap(), ..World::new() };
        world.alex = live.world.alex.clone();
        let run = live.read(move |_: &_, _: &_, _: &_| {
            change(&mut world);
            Ok(())
        });
        (live, run)
    };
    let (mut live, run) = at_the_first_reply(|world| connections::disconnect(&world.db, 1).unwrap());
    assert_eq!(i18n::kept(&run.unwrap().failure), "The mailbox was disconnected.");
    assert_eq!(live.world.count("mail_discovery") + live.world.count("mail_mailboxconnection"), 0);
    assert_eq!(live.world.one::<String>("SELECT mode FROM subjects_mailbox"), "import");
    assert_eq!(live.world.import(FIXTURE).failure, ""); // not blocked

    let (live, run) = at_the_first_reply(|world| {
        world.db.execute_batch("UPDATE mail_mailboxconnection SET username = 'another', last_uid = 0").unwrap();
    });
    assert_eq!((run.unwrap().failure.as_str(), live.place().2, live.world.emails("payco")), ("", 0, 1));

    let (live, run) = at_the_first_reply(|world| {
        let data = tempfile::tempdir().unwrap(); // its files are elsewhere
        subjects::delete(&mut world.db, data.path(), &world.alex).unwrap();
    });
    assert!(run.is_none() && live.world.count("mail_discovery") + live.world.count("mail_seenmessage") == 0);
}

#[test]
fn another_server_or_user_name_starts_from_the_beginning() {
    let mut live = Live::new(fake(two()));
    live.scan();
    let connection = live.connection();
    let same = Settings {
        imap_host: "localhost".into(),
        imap_port: connection.imap_port,
        smtp_host: connection.smtp_host.clone(),
        smtp_port: 587,
        username: "alex@example.org".into(),
    };
    connections::save(&live.world.db, 1, &same, "").unwrap();
    let after = live.connection();
    assert_eq!((after.last_uid, after.smtp_port, after.smtp_security.as_str()), (2, 587, "starttls"));
    assert_eq!((after.id, connections::password(&after).unwrap().as_str()), (connection.id, PASSWORD));
    connections::save(&live.world.db, 1, &Settings { imap_host: "other.example".into(), ..same }, "").unwrap();
    assert_eq!(live.place(), (String::new(), None, 0));
}

#[test]
fn only_mailboxes_switched_on_are_scanned_again_every_six_hours() {
    let mut live = Live::new(fake(two()));
    let due = |live: &Live, at: Timestamp| due_connections(&live.world.db, at).unwrap().len();
    let rescan = |live: &Live| -> Outcome { rescan_live_mailboxes(&live.world.app) };
    let now = Timestamp::now();
    assert_eq!(due(&live, now), 0); // off by default
    rescan(&live).unwrap();
    assert_eq!(live.world.count("mail_importrun"), 0);

    live.world.db.execute_batch("UPDATE mail_mailboxconnection SET scheduled_rescans = 1").unwrap();
    assert_eq!(due(&live, now), 1);
    // While another run is going on it stays due.
    runs::start(&live.world.db, &live.world.alex, "mbox", None, "").unwrap();
    rescan(&live).unwrap();
    assert_eq!((due(&live, now), live.world.count("mail_importrun")), (1, 1));
    runs::mark_interrupted(&live.world.db).unwrap();

    rescan(&live).unwrap();
    let run = ImportRun::latest(&live.world.db, live.world.alex.id).unwrap().unwrap();
    assert_eq!(live.world.wait(&run).total, 2);
    rescan(&live).unwrap();
    assert_eq!(live.world.count("mail_importrun"), 2);
    let started = live.connection().last_attempt_at.unwrap();
    assert_eq!(due(&live, started + SignedDuration::from_mins(359)), 0);
    assert_eq!(due(&live, started + SignedDuration::from_hours(6)), 1);

    // A failure counts as an attempt as well.
    live.becomes(Fake { password: "revoked".into(), ..fake(two()) });
    live.world.db.execute_batch("UPDATE mail_mailboxconnection SET last_attempt_at = NULL").unwrap();
    assert_ne!(live.scan().failure, "");
    assert_eq!(due(&live, Timestamp::now()), 0);

    let later = now + SignedDuration::from_hours(48);
    live.world.db.execute_batch("UPDATE subjects_mailbox SET mode = 'import'").unwrap();
    assert_eq!(due(&live, later), 0);
    live.world.db.execute_batch("UPDATE subjects_mailbox SET mode = 'live'").unwrap();
    assert_eq!(due(&live, later), 1);
    subjects::withdraw_consent(&mut live.world.db, &live.world.alex).unwrap();
    assert!(!live.connection().scheduled_rescans);
    live.world.db.execute_batch("UPDATE mail_mailboxconnection SET scheduled_rescans = 1").unwrap();
    assert_eq!(due(&live, later), 0);
}
