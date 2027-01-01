// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Importing mail, and what the Operator decides about it. Live scans, the pages and the recorded
//! examples have files of their own.

mod live;
mod pages;
mod recorded;
mod speed;

use std::{fs, path::PathBuf, sync::Arc, thread, time::Duration};

use rusqlite::{Connection as Db, params, types::FromSql};
use serde_json::{Value, json};

use super::{
    discovery,
    findings::settle_senders,
    runs::{self, Run, TakeReply},
};
use crate::{
    cases::CaseError,
    db,
    i18n::{self, Lang, with_lang},
    model::{ImportRun, Organization, Record, Subject, UnassignedSender},
    organizations::{Error, by_domain, loading, overrides},
    subjects,
    web::{
        App, Mode,
        forms::{INCOMING, Upload},
    },
};

const FIXTURE: &[u8] = include_bytes!("../../../unlist/mail/tests/fixtures/discovery.mbox");

/// A data folder with a few Organizations and one Subject, Alex, who agreed.
struct World {
    app: Arc<App>,
    db: Db,
    alex: Subject,
    _folder: tempfile::TempDir,
}

/// Load a list of Organizations, each with its own domain: (slug, name, domain).
fn load_list(db: &Db, organizations: &[(&str, &str, &str)]) {
    db.execute(
        "INSERT INTO organizations_organizationlist (name, url, position, licence, homepage, version, enabled, \
         bundled, bundled_file, notes, last_error) \
         SELECT 'Test', 'https://lists.example/' || COUNT(*), COUNT(*), '', '', '', 1, 0, '', '[]', '' \
         FROM organizations_organizationlist",
        [],
    )
    .unwrap();
    let records: Vec<Value> = organizations
        .iter()
        .map(|(slug, name, domain)| {
            json!({
                "slug": slug, "name": name, "email": format!("privacy@{domain}"), "domains": [domain],
            })
        })
        .collect();
    let header =
        json!({"name": "Test", "licence": "CC0-1.0", "version": "1", "date": "2026-01-01", "schema_version": 1});
    let document = json!({"header": header, "records": records});
    loading::apply_list_document(db, db.last_insert_rowid(), &document).unwrap();
    loading::recompute(db).unwrap();
}

fn add_subject(db: &mut Db, name: &str) -> Subject {
    let id = subjects::add(db, name, "DE", &format!("{}@example.org", name.to_lowercase()), None, "").unwrap();
    let subject = Subject::get(db, id).unwrap();
    subjects::record_consent(db, &subject, "subject").unwrap();
    subject
}

fn no_replies() -> impl TakeReply {
    |_: &crate::replies::Matcher, _: &crate::message::Message, _: &[u8]| Ok(())
}

impl World {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut db = db::open(&folder.path().join(db::FILE)).unwrap();
        load_list(
            &db,
            &[
                ("bigshop", "Big Shop GmbH", "bigshop.de"),
                ("payco", "PayCo Ltd", "pay.example"),
                ("brand", "Brand SE", "brand.example"),
                ("streamly", "Streamly Inc.", "streamly.example"),
            ],
        );
        let alex = add_subject(&mut db, "Alex");
        let app = Arc::new(App::new(Mode::Server { origin: None }, folder.path().to_owned()));
        Self { app, db, alex, _folder: folder }
    }

    /// The same with the example mailbox imported.
    fn imported() -> Self {
        let mut world = Self::new();
        assert_eq!(world.import(FIXTURE).failure, "");
        world
    }

    fn upload(&self, content: &[u8]) -> Upload {
        let path = self.app.data.join(INCOMING).join("0123.upload");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        Upload { name: "C:\\Mail\\discovery.mbox".into(), content_type: String::new(), size: 1, path }
    }

    fn import(&mut self, content: &[u8]) -> ImportRun {
        let (alex, upload) = (self.alex.clone(), self.upload(content));
        let run = runs::import(&self.app, &mut self.db, &alex, None, upload).unwrap();
        self.wait(&run)
    }

    fn wait(&self, run: &ImportRun) -> ImportRun {
        for _ in 0..3000 {
            let now = ImportRun::get(&self.db, run.id).unwrap();
            if !now.is_running() && self.uploads().is_empty() {
                return now;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("the run does not end");
    }

    /// Read a file on this thread; `take` gets every message.
    fn read(&mut self, content: &[u8], take: impl TakeReply) -> Option<ImportRun> {
        let path = self.app.data.join("mail.mbox");
        fs::write(&path, content).unwrap();
        let change = db::write(&mut self.db).unwrap();
        let row = runs::start(&change, &self.alex, "mbox", None, "").unwrap();
        change.commit().unwrap();
        let id = row.id;
        Run::new(&self.app, row, self.alex.clone(), None).work(|run| run.read_mbox(&path, take));
        ImportRun::first(&self.db, "WHERE id = ?1", [id]).unwrap()
    }

    fn uploads(&self) -> Vec<PathBuf> {
        fs::read_dir(self.app.data.join(INCOMING)).into_iter().flatten().flatten().map(|entry| entry.path()).collect()
    }

    fn one<T: FromSql>(&self, query: &str) -> T {
        self.db.query_row(query, [], |row| row.get(0)).unwrap()
    }

    fn count(&self, rows: &str) -> i64 {
        self.one(&format!("SELECT COUNT(*) FROM {rows}"))
    }

    fn organization(&self, slug: &str) -> Organization {
        Organization::by_slug(&self.db, slug).unwrap().unwrap()
    }

    fn sender(&self, domain: &str) -> UnassignedSender {
        UnassignedSender::first(&self.db, "WHERE domain = ?1", [domain]).unwrap().unwrap()
    }

    /// "slug evidence count status subject line", one for each Organization found in Alex's mail.
    fn found(&self) -> Vec<String> {
        let mut found: Vec<String> = discovery::found(&self.db, self.alex.id)
            .unwrap()
            .iter()
            .map(|row| {
                let d = &row.discovery;
                let slug = &row.organization.slug;
                format!("{slug} {} {} {} {}", d.evidence, d.email_count, d.status, d.strongest_subject)
            })
            .collect();
        found.sort();
        found
    }

    fn emails(&self, slug: &str) -> i64 {
        let id = self.organization(slug).id;
        self.one(&format!("SELECT COALESCE(SUM(email_count), 0) FROM mail_discovery WHERE organization_id = {id}"))
    }

    fn decide(&self, slug: &str, ignored: bool) -> bool {
        let id = self.organization(slug).id;
        let id = self.one(&format!("SELECT id FROM mail_discovery WHERE organization_id = {id}"));
        discovery::ignore(&self.db, self.alex.id, id, ignored).unwrap()
    }
}

/// A message from a shop, as an mbox holds it.
fn mail(number: u32, from: &str, subject: &str, more: &str) -> String {
    let domain = from.trim_end_matches('>').rsplit('@').next().unwrap();
    format!(
        "From x Wed Oct 01 09:00:00 2025\nAuthentication-Results: mx.example.org; dmarc=pass header.from={domain}\n\
         From: {from}\nSubject: {subject}\nDate: Wed, 01 Oct 2025 09:00:00 +0000\nMessage-ID: <m{number}@{domain}>\n\
         {more}\nBODYSECRET {number}\n\n"
    )
}

const BULK: &str = "List-Unsubscribe: <https://x.example/u>\n";

#[test]
fn an_import_says_who_wrote_and_keeps_no_body() {
    let mut world = World::new();
    let run = world.import(FIXTURE);
    assert!(run.finished_at.is_some());
    assert_eq!((run.failure.as_str(), run.filename.as_str()), ("", "discovery.mbox"));
    assert_eq!(
        (run.total, run.authenticated, run.personal_skipped, run.unauthenticated_skipped, run.spam_skipped),
        (10, 7, 1, 1, 1)
    );
    assert_eq!((run.duplicates, run.errors), (0, 0));
    assert_eq!(
        world.found(),
        [
            "bigshop order_markup 1 new Ihre Bestellbestätigung Nr. 12345",
            "brand bulk 1 new Our autumn collection is here",
            "local-tinystore-example transaction 1 new Order confirmation #A-77",
            "payco transaction 1 new Your receipt from PayCo #8812",
            "streamly account 1 new Reset your password",
        ]
    );
    let first: String =
        world.one("SELECT first_seen || last_seen FROM mail_discovery ORDER BY evidence = 'order_markup' DESC");
    assert_eq!(first, "2025-03-03T09:15:00Z2025-03-03T09:15:00Z");
    let stub = by_domain(&world.db, "tinystore.example").unwrap().unwrap();
    assert!(stub.is_stub() && !stub.contact_confirmed() && stub.domains == json!(["tinystore.example"]));
    assert!(by_domain(&world.db, "unknownnews.example").unwrap().is_none()); // a newsletter alone: no stub
    let senders: Vec<String> = UnassignedSender::all(&world.db, "ORDER BY domain", [])
        .unwrap()
        .iter()
        .map(|s| format!("{} {} {} {} {}", s.label(), s.ambiguous, s.evidence, s.email_count, s.status))
        .collect();
    assert_eq!(
        senders,
        ["Cool Podcast <beehiiv.com> true bulk 1 open", "The Daily Unknown <unknownnews.example> false bulk 1 open"]
    );
    drop(world.db); // everything is in the one file now
    let stored = fs::read(world.app.data.join(db::FILE)).unwrap();
    for secret in ["BODYSECRET", "Musterstra", "spammy"] {
        assert!(!stored.windows(secret.len()).any(|bytes| bytes == secret.as_bytes()), "{secret}");
    }
}

#[test]
fn nothing_is_counted_twice_and_a_decision_stays() {
    let mut world = World::imported();
    assert!(world.decide("bigshop", true));
    let run = world.import(FIXTURE);
    assert_eq!((run.authenticated, run.duplicates), (7, 7));
    // A later export: the old messages and a new one.
    let later = mail(1, "\"Big Shop\" <newsletter@bigshop.de>", "Neue Herbstmode", BULK);
    let run = world.import(&[FIXTURE, later.as_bytes()].concat());
    assert_eq!((run.total, run.duplicates), (11, 7));
    assert_eq!(world.found()[0], "bigshop order_markup 2 ignored Ihre Bestellbestätigung Nr. 12345");
    let id = world.organization("bigshop").id;
    let seen: String =
        world.one(&format!("SELECT first_seen || ' ' || last_seen FROM mail_discovery WHERE organization_id = {id}"));
    assert_eq!(seen, "2025-03-03T09:15:00Z 2025-10-01T09:00:00Z");
    assert_eq!((world.count("mail_discovery"), world.count("mail_importrun")), (5, 3));

    let sender = world.sender("unknownnews.example");
    discovery::ignore_sender(&world.db, &sender, true).unwrap();
    world.db.execute("DELETE FROM mail_seenmessage", []).unwrap(); // so the same mail counts again
    world.import(FIXTURE);
    let sender = world.sender("unknownnews.example");
    assert_eq!((sender.status.as_str(), sender.email_count), ("ignored", 2));
}

#[test]
fn messages_without_a_message_id_are_told_apart() {
    let mut world = World::new();
    let plain = mail(1, "a@brand.example", "One", BULK);
    let without = plain.replace("Message-ID: <m1@brand.example>\n", "");
    let empty = plain.replace("<m1@brand.example>", "<>").replace("One", "Two");
    let other = empty.replace("Two", "Three");
    let run = world.import([without.as_str(), &empty, &other, &without].concat().as_bytes());
    assert_eq!((run.authenticated, run.duplicates), (4, 1));
}

#[test]
fn a_broken_message_or_reply_does_not_stop_an_import() {
    let mut world = World::new();
    let odd = mail(1, "a@bigshop.de", "=?utf-7?Q?Ihre_Bestellung_+2AA-?=", "")
        .replace("Date: Wed, 01 Oct 2025 09:00:00 +0000", "Date: Fri, 31 Dec 9999 23:59:59 -0500");
    let mut number = 0;
    let run = world
        .read(&[FIXTURE, odd.as_bytes()].concat(), |_: &_, _: &_, _: &_| {
            number += 1;
            assert_ne!(number, 2, "on purpose"); // such a message counts as unreadable
            Ok(())
        })
        .unwrap();
    assert_eq!((run.failure.as_str(), run.total, run.errors, run.authenticated), ("", 11, 1, 7));
    assert_eq!(world.found()[0], "bigshop order_markup 2 new Ihre Bestellbestätigung Nr. 12345");
    // The day is the one the mbox itself says.
    let last: String = world.one("SELECT MAX(last_seen) FROM mail_discovery");
    assert_eq!(last, "2025-10-01T09:00:00Z");
}

#[test]
fn a_reply_that_cannot_be_stored_is_said_and_the_rest_is_kept() {
    let mut world = World::new();
    let mut taken = Vec::new();
    let busy = || CaseError::Broken(rusqlite::Error::ExecuteReturnedResults);
    let run = world
        .read(FIXTURE, |_: &_, _: &_, raw: &[u8]| {
            taken.push(raw.to_vec());
            if taken.len() == 2 { Err(busy()) } else { Ok(()) }
        })
        .unwrap();
    assert_eq!((taken.len(), run.total, world.count("mail_discovery")), (10, 10, 5));
    assert!(taken[1].ends_with(b">From the PayCo team, with thanks.\n"));
    assert!(run.finished_at.is_some());
    assert!(i18n::kept(&run.failure).starts_with("Some replies could not be stored ("), "{}", run.failure);
    with_lang(Lang::De, || assert!(i18n::kept(&run.failure).contains("Importieren Sie die Datei noch einmal")));
}

#[test]
fn a_failure_is_kept_in_both_languages_and_the_file_is_deleted() {
    let mut world = World::new();
    let upload = world.upload(FIXTURE);
    let change = db::write(&mut world.db).unwrap();
    let row = runs::start(&change, &world.alex, "mbox", None, "").unwrap();
    change.commit().unwrap();
    let (path, run) = (upload.path.clone(), Run::new(&world.app, row.clone(), world.alex.clone(), None));
    run.work(move |run| {
        drop(upload);
        run.read_mbox(&path, no_replies())
    });
    let run = ImportRun::get(&world.db, row.id).unwrap();
    assert!(!run.is_running() && run.finished_at.is_none());
    assert!(i18n::kept(&run.failure).starts_with("Reading the mail stopped: "), "{}", run.failure);
    with_lang(Lang::De, || assert!(i18n::kept(&run.failure).starts_with("Das Lesen der E-Mails ist abgebrochen: ")));

    // Should Unlist itself fail, the Subject is not blocked.
    let row = runs::start(&world.db, &world.alex, "mbox", None, "").unwrap();
    Run::new(&world.app, row.clone(), world.alex.clone(), None).work(|_| panic!("on purpose"));
    let run = ImportRun::get(&world.db, row.id).unwrap();
    assert_eq!(i18n::kept(&run.failure), "Reading the mail stopped: a fault in Unlist");
    assert_eq!(world.import(FIXTURE).failure, "");
}

#[test]
fn nothing_is_read_without_consent() {
    let mut world = World::new();
    subjects::withdraw_consent(&mut world.db, &world.alex).unwrap();
    let (alex, upload) = (world.alex.clone(), world.upload(FIXTURE));
    let refused = runs::import(&world.app, &mut world.db, &alex, None, upload);
    assert!(matches!(refused, Err(CaseError::Consent(_))));
    assert!(world.uploads().is_empty() && world.count("mail_importrun") == 0);
}

/// 1200 newsletters.
fn many() -> Vec<u8> {
    (0..1200).map(|n| mail(n, "a@brand.example", "News", BULK)).collect::<String>().into_bytes()
}

#[test]
fn an_import_ends_at_the_next_look_when_consent_is_withdrawn() {
    for (after, read) in [(10, 500), (1150, 1200)] {
        let mut world = World::new();
        let (app, alex) = (world.app.clone(), world.alex.clone());
        let mut number = 0;
        let run = world.read(&many(), |_: &_, _: &_, _: &_| {
            number += 1;
            if number == after {
                subjects::withdraw_consent(&mut db::connect(&app.data.join(db::FILE)).unwrap(), &alex).unwrap();
            }
            Ok(())
        });
        let run = run.unwrap();
        assert_eq!(number, read);
        assert!(i18n::kept(&run.failure).starts_with("Alex has no active consent"), "{}", run.failure);
        with_lang(Lang::De, || assert!(!i18n::kept(&run.failure).contains("consent")));
        assert_eq!((world.count("mail_discovery"), world.count("mail_seenmessage")), (0, 0));
    }
}

#[test]
fn an_import_ends_quietly_when_its_subject_is_deleted() {
    for (after, read) in [(10, 500), (1150, 1200)] {
        let mut world = World::new();
        let (app, alex) = (world.app.clone(), world.alex.clone());
        let mut number = 0;
        let run = world.read(&many(), |_: &_, _: &_, _: &_| {
            number += 1;
            if number == after {
                let mut db = db::connect(&app.data.join(db::FILE)).unwrap();
                subjects::delete(&mut db, &app.data, &alex).unwrap();
            }
            Ok(())
        });
        assert!(run.is_none() && number == read);
        for table in ["mail_importrun", "mail_discovery", "mail_seenmessage", "mail_unassignedsender"] {
            assert_eq!(world.count(table), 0, "{table}");
        }
    }
}

#[test]
fn progress_is_saved_and_the_results_come_together_at_the_end() {
    let mut world = World::new();
    let app = world.app.clone();
    let (mut number, mut saved) = (0, Vec::new());
    world.read(&many(), |_: &_, _: &_, _: &_| {
        number += 1;
        if number % 400 == 0 {
            let db = db::connect(&app.data.join(db::FILE)).unwrap();
            let look = "SELECT (SELECT total FROM mail_importrun), (SELECT COUNT(*) FROM mail_discovery)";
            saved.push(db.query_row(look, [], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))).unwrap());
        }
        Ok(())
    });
    assert_eq!(saved, [(0, 0), (500, 0), (1000, 0)]);
    assert_eq!((world.emails("brand"), world.count("mail_seenmessage")), (1200, 1200));
}

#[test]
fn one_import_at_a_time_for_each_subject() {
    let mut world = World::new();
    let running = runs::start(&world.db, &world.alex, "mbox", None, "").unwrap();
    let (alex, upload) = (world.alex.clone(), world.upload(FIXTURE));
    let Err(CaseError::Say(refused)) = runs::import(&world.app, &mut world.db, &alex, None, upload) else { panic!() };
    assert!(refused.contains("Alex's mail is still running"));
    assert!(world.uploads().is_empty() && world.count("mail_importrun") == 1);
    let blake = add_subject(&mut world.db, "Blake"); // another Subject's mail may be read meanwhile
    runs::start(&world.db, &blake, "mbox", None, "").unwrap();

    // The program ended here. The next start sets both free, and removes the files.
    let upload = world.upload(FIXTURE);
    runs::clean_up(&world.db, &world.app.data).unwrap();
    assert!(!upload.path.exists());
    let failure = ImportRun::get(&world.db, running.id).unwrap().failure;
    assert!(i18n::kept(&failure).starts_with("The import was interrupted"));
    with_lang(Lang::De, || assert!(!i18n::kept(&failure).contains("interrupted")));
    assert_eq!(world.import(FIXTURE).failure, "");
    let finished: i64 = world.count("mail_importrun WHERE finished_at IS NOT NULL AND failure = ''");
    runs::clean_up(&world.db, &world.app.data).unwrap();
    assert_eq!((finished, world.count("mail_importrun WHERE finished_at IS NOT NULL AND failure = ''")), (1, 1));
}

#[test]
fn the_uploaded_file_is_moved_and_carries_the_subjects_number() {
    let mut world = World::new();
    let (alex, upload) = (world.alex.clone(), world.upload(&many()));
    let app = world.app.clone();
    let waits = app.in_use.write().unwrap(); // the run cannot end before the file was looked at
    let run = runs::import(&app, &mut world.db, &alex, None, upload).unwrap();
    let files = world.uploads();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file_name().unwrap().to_string_lossy(), format!("{}-0123.upload", alex.id));
    drop(waits);
    assert_eq!(world.wait(&run).failure, "");
}

// --- Senders -------------------------------------------------------------------------------------

#[test]
fn assigning_an_unknown_domain_teaches_it_to_every_later_import() {
    let mut world = World::imported();
    let (sender, brand) = (world.sender("unknownnews.example"), world.organization("brand"));
    discovery::assign_sender(&world.db, sender.id, &brand).unwrap();
    let taught: String =
        world.one("SELECT organization_slug || field || value FROM organizations_localoverride WHERE field != 'name' ORDER BY id DESC");
    assert_eq!(taught, r#"brandextra-domains["unknownnews.example"]"#);
    assert_eq!(by_domain(&world.db, "unknownnews.example").unwrap().unwrap().slug, "brand");
    assert_eq!(world.emails("brand"), 2);
    let sender = world.sender("unknownnews.example");
    assert_eq!((sender.status.as_str(), sender.organization_id), ("assigned", Some(brand.id)));
    // The same form, sent twice, counts nothing twice.
    let again = discovery::assign_sender(&world.db, sender.id, &world.organization("payco"));
    let Err(Error::Said(taken)) = again else { panic!() };
    assert_eq!(taken, "The Daily Unknown <unknownnews.example> is already assigned to Brand SE.");
    assert_eq!((world.emails("brand"), world.emails("payco")), (2, 1));
    let run = world.import(mail(9, "x@news.unknownnews.example", "More", BULK).as_bytes());
    assert_eq!((run.authenticated, world.emails("brand")), (1, 3));
}

#[test]
fn assigning_a_sender_on_a_shared_domain_teaches_nothing_but_that_sender() {
    let mut world = World::imported();
    let streamly = world.organization("streamly");
    discovery::assign_sender(&world.db, world.sender("beehiiv.com").id, &streamly).unwrap();
    assert_eq!(world.count("organizations_localoverride WHERE organization_slug = 'streamly'"), 0);
    assert_eq!(world.emails("streamly"), 2);
    world.db.execute("DELETE FROM mail_seenmessage", []).unwrap();
    world.import(FIXTURE);
    assert_eq!(world.emails("streamly"), 4);
}

#[test]
fn senders_are_settled_when_their_organization_becomes_known() {
    let mut world = World::imported();
    overrides::create_stub(&world.db, "unknownnews.example", "").unwrap(); // say, from an order of Blake's
    settle_senders(&world.db).unwrap();
    assert_eq!(world.sender("unknownnews.example").status, "assigned");
    assert_eq!(world.emails("local-unknownnews-example"), 1);
    // An order from a sender that was only a newsletter before takes its count along.
    world.import(mail(1, "a@late.example", "News", BULK).as_bytes());
    world.import(mail(2, "a@late.example", "Ihre Bestellung", "").as_bytes());
    assert_eq!(world.emails("local-late-example"), 2);
    assert_eq!(world.sender("late.example").status, "assigned");
}

#[test]
fn a_domain_may_become_a_shared_one_or_stop_being_one() {
    let mut world = World::new();
    world
        .db
        .execute_batch(
            // As an earlier Unlist stored them, whose list of shared domains was another.
            "INSERT INTO mail_unassignedsender (domain, display_name, ambiguous, email_count, evidence, \
             strongest_subject, status, updated_at, subject_id) VALUES \
             ('once.example', 'A', 1, 1, 'bulk', '', 'open', '2026-01-01T00:00:00Z', 1), ('once.example', 'B', 1, 1, 'bulk', '', 'open', '2026-01-01T00:00:00Z', 1), \
             ('beehiiv.com', 'C', 0, 1, 'bulk', '', 'open', '2026-01-01T00:00:00Z', 1);",
        )
        .unwrap();
    for (number, from) in ["A <x@once.example>", "B <x@once.example>", "C <x@beehiiv.com>"].iter().enumerate() {
        assert_eq!(world.import(mail(number as u32, from, "News", BULK).as_bytes()).failure, "", "{from}");
    }
    assert_eq!(world.count("mail_unassignedsender"), 3);
    assert_eq!(world.one::<i64>("SELECT SUM(email_count) FROM mail_unassignedsender"), 6);
    assert!(world.sender("beehiiv.com").ambiguous && world.sender("once.example").email_count == 3);
}

#[test]
fn a_sender_goes_to_no_obsolete_organization() {
    let world = World::imported();
    world.db.execute("UPDATE organizations_organization SET obsolete = 1 WHERE slug = 'brand'", []).unwrap();
    let sender = world.sender("unknownnews.example");
    let Err(Error::Said(said)) = discovery::assign_sender(&world.db, sender.id, &world.organization("brand")) else {
        panic!()
    };
    assert!(said.contains("Brand SE is obsolete"));
}

fn pursue(world: &World, discovery: i64) -> Result<String, CaseError> {
    let change = world.db.unchecked_transaction().unwrap();
    let name = discovery::pursue(&change, &world.app.data, world.alex.id, discovery)?;
    change.commit().unwrap();
    Ok(name)
}

// --- Organizations -------------------------------------------------------------------------------

#[test]
fn pursuing_opens_a_case_where_the_organization_moved_to() {
    let world = World::imported();
    let discovery = |slug: &str| -> i64 {
        world.one(&format!("SELECT id FROM mail_discovery WHERE organization_id = {}", world.organization(slug).id))
    };
    let likely: Vec<String> = discovery::found(&world.db, world.alex.id)
        .unwrap()
        .into_iter()
        .filter(|row| row.is_likely() && row.is_ready())
        .map(|row| row.organization.slug)
        .collect();
    assert_eq!(likely, ["bigshop", "payco", "streamly"]); // not the newsletter, nor the stub without a contact

    assert_eq!(pursue(&world, discovery("payco")).unwrap(), "PayCo Ltd");
    assert!(world.found()[3].starts_with("payco transaction 1 pursued"));
    let draft = "SELECT d.kind || ' ' || d.status || ' ' || d.recipient || ' ' || (instr(subject_line, reference) > 0) \
                 FROM cases_draft d JOIN cases_case c ON c.id = d.case_id";
    assert_eq!(world.one::<String>(draft), "access_request awaiting_approval privacy@pay.example 1");
    assert!(!world.decide("payco", true) && !world.decide("payco", false)); // it stays pursued
    let found = discovery::found(&world.db, world.alex.id).unwrap();
    assert!(found.iter().all(|row| row.has_case == (row.organization.slug == "payco")));

    let moved = "UPDATE organizations_organization SET obsolete = 1, redirect_to = ?1 WHERE slug = 'bigshop'";
    world.db.execute(moved, [""]).unwrap();
    let Err(CaseError::Say(gone)) = pursue(&world, discovery("bigshop")) else { panic!() };
    assert!(gone.starts_with("Big Shop GmbH no longer exists"));
    world.db.execute(moved, ["brand"]).unwrap();
    pursue(&world, discovery("bigshop")).unwrap();
    let brand = world.organization("brand").id;
    assert_eq!(world.count(&format!("cases_case WHERE organization_id = {brand}")), 1);

    // Refused: said with the name, and the discovery stays new.
    let stub = discovery("local-tinystore-example");
    let Err(CaseError::Say(refused)) = pursue(&world, stub) else { panic!() };
    assert!(refused.starts_with("tinystore.example: "), "{refused}");
    assert_eq!(world.count("mail_discovery WHERE status = 'pursued'"), 2);
    assert!(matches!(pursue(&world, 999), Err(CaseError::Broken(rusqlite::Error::QueryReturnedNoRows))));
}
