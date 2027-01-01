// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Random mailboxes, imported one after another for two Subjects, with decisions in between: after
//! each step the database holds what Python's did (`tools/golden/import.py`).

use std::{collections::HashMap, fs::File, io::BufReader};

use flate2::read::GzDecoder;
use rusqlite::types::ValueRef;
use sha2::{Digest, Sha256};

use super::*;
use crate::{hex, mail::discovery::ignore_sender};

/// What Python wrote down, `state()` in the tool.
fn state(db: &Db) -> Value {
    let rows = |query: &str, columns: usize| -> Vec<Value> {
        let mut query = db.prepare(query).unwrap();
        let mut rows = query.query([]).unwrap();
        let mut all = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            let values = (0..columns).map(|at| match row.get_ref(at).unwrap() {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(number) => json!(number),
                text => json!(text.as_str().unwrap()),
            });
            all.push(values.collect());
        }
        all
    };
    let digests = rows(
        "SELECT s.name, m.digest FROM mail_seenmessage m JOIN subjects_subject s ON s.id = m.subject_id ORDER BY 1, 2",
        2,
    );
    json!({
        "discoveries": rows(
            "SELECT s.name, o.slug, d.first_seen, d.last_seen, d.email_count, d.evidence, d.strongest_subject, d.status \
             FROM mail_discovery d JOIN subjects_subject s ON s.id = d.subject_id \
             JOIN organizations_organization o ON o.id = d.organization_id ORDER BY 1, 2",
            8,
        ),
        "senders": rows(
            "SELECT s.name, u.domain, u.display_name, u.ambiguous, u.first_seen, \
             u.last_seen, u.email_count, u.evidence, u.strongest_subject, u.status, o.slug \
             FROM mail_unassignedsender u JOIN subjects_subject s ON s.id = u.subject_id \
             LEFT JOIN organizations_organization o ON o.id = u.organization_id ORDER BY 1, 2, 3",
            11,
        ),
        "digests": [digests.len(), hex::encode(&Sha256::digest(json!(digests).to_string()))],
    })
}

/// The rows that only one side has.
fn difference(wanted: &Value, got: &Value) -> String {
    let only = |sign: char, these: &Value, those: &Value| -> String {
        let those: Vec<&Value> = those.as_array().unwrap().iter().collect();
        let only = these.as_array().unwrap().iter().filter(|row| !those.contains(row)).take(5);
        only.map(|row| format!("  {sign} {row}\n")).collect()
    };
    ["discoveries", "senders", "digests"]
        .iter()
        .map(|part| only('-', &wanted[part], &got[part]) + &only('+', &got[part], &wanted[part]))
        .collect()
}

fn apply(db: &Db, list: i64, records: &Value) {
    let header =
        json!({"name": "Test", "licence": "CC0-1.0", "version": "1", "date": "2026-11-26", "schema_version": 1});
    loading::apply_list_document(db, list, &json!({"header": header, "records": records})).unwrap();
    loading::recompute(db).unwrap();
}

#[test]
fn every_step_gives_what_python_gave() {
    let folder = std::env::var("UNLIST_GOLDEN").unwrap_or_else(|_| "tests/golden".to_owned()); // or a larger one
    let file = BufReader::new(File::open(format!("{folder}/import.json.gz")).unwrap());
    let golden: Value = serde_json::from_reader(GzDecoder::new(file)).unwrap();
    let (mut imports, mut messages) = (0, 0);
    for (number, household) in golden["households"].as_array().unwrap().iter().enumerate() {
        let folder = tempfile::tempdir().unwrap();
        let mut db = db::open(&folder.path().join(db::FILE)).unwrap();
        load_list(&db, &[]);
        let list = db.last_insert_rowid();
        apply(&db, 1, &golden["records"]);
        assert_eq!(list, 1);
        let app = Arc::new(App::new(Mode::Server { origin: None }, folder.path().to_owned()));
        let subjects: HashMap<&str, Subject> =
            ["Alex", "Blake"].into_iter().map(|name| (name, add_subject(&mut db, name))).collect();
        db.execute("UPDATE subjects_mailbox SET email = replace(email, 'example.org', 'own.example')", []).unwrap();

        for (at, step) in household.as_array().unwrap().iter().enumerate() {
            let text = |name: &str| step[name].as_str().unwrap();
            let sender = || {
                let which = "WHERE subject_id = ?1 AND domain = ?2 AND display_name = ?3";
                let values = params![subjects[text("subject")].id, text("domain"), text("name")];
                UnassignedSender::first(&db, which, values).unwrap().unwrap()
            };
            match text("do") {
                "import" => {
                    let path = folder.path().join("mail.mbox");
                    let content: Vec<u8> = text("mbox").chars().map(|c| u8::try_from(u32::from(c)).unwrap()).collect();
                    fs::write(&path, content).unwrap();
                    let subject = &subjects[text("subject")];
                    let run = runs::start(&db, subject, "mbox", None, "").unwrap();
                    Run::new(&app, run.clone(), subject.clone(), None).work(|run| run.read_mbox(&path, no_replies()));
                    let run = ImportRun::get(&db, run.id).unwrap();
                    assert_eq!(run.failure, "", "household {number}, step {at}");
                    let counts = json!({
                        "total": run.total, "authenticated": run.authenticated,
                        "personal_skipped": run.personal_skipped,
                        "unauthenticated_skipped": run.unauthenticated_skipped,
                        "spam_skipped": run.spam_skipped, "duplicates": run.duplicates, "errors": run.errors,
                    });
                    assert_eq!(counts, step["counts"], "household {number}, step {at}");
                    imports += 1;
                    messages += run.total;
                }
                "assign" => {
                    let organization = Organization::by_slug(&db, text("slug")).unwrap().unwrap();
                    let change = db.unchecked_transaction().unwrap();
                    let refused = discovery::assign_sender(&change, sender().id, &organization).is_err();
                    if !refused {
                        change.commit().unwrap();
                    }
                    assert_eq!(json!(refused), step["refused"], "household {number}, step {at}");
                }
                "sender" => ignore_sender(&db, &sender(), step["ignored"] == true).unwrap(),
                "discovery" => {
                    let query = "SELECT d.id FROM mail_discovery d JOIN organizations_organization o \
                                 ON o.id = d.organization_id WHERE d.subject_id = ?1 AND o.slug = ?2";
                    let subject = subjects[text("subject")].id;
                    let id = db.query_row(query, params![subject, text("slug")], |row| row.get(0)).unwrap();
                    discovery::ignore(&db, subject, id, step["ignored"] == true).unwrap();
                }
                "stub" => {
                    let stub = overrides::create_stub(&db, text("domain"), "").ok().map(|stub| stub.slug);
                    assert_eq!(json!(stub), step["slug"], "household {number}, step {at}");
                }
                "list" => apply(&db, 1, &step["records"]),
                other => panic!("unknown step {other}"),
            }
            let got = state(&db);
            assert!(got == step["then"], "household {number}, step {at}:\n{}", difference(&step["then"], &got));
        }
    }
    println!("{imports} mailboxes with {messages} messages");
    assert!(imports >= 100);
}
