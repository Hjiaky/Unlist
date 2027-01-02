// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The breach catalogue and matching: what Python did (tests/golden/breaches.json, from
//! tools/golden/breaches.py), and the rules about the database from its tests.

use std::collections::BTreeMap;

use jiff::{Timestamp, civil::Date};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unlist::{
    breaches::{self, Timing, breach_of, catalogue},
    db, fetch,
    model::{Breach, Organization, Record},
    organizations::{Error, loading},
};

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/breaches.json")).unwrap()
}

// A BTreeMap serializes with sorted keys, as Python's sort_keys does.
fn digest(value: &Value) -> String {
    unlist::hex::encode(&Sha256::digest(value.to_string().as_bytes()))[..12].to_owned()
}

fn fields(b: &Breach) -> BTreeMap<&'static str, Value> {
    BTreeMap::from([
        ("name", json!(b.name)),
        ("title", json!(b.title)),
        ("domain", json!(b.domain)),
        ("breach_date", json!(b.breach_date.map(|d| d.to_string()))),
        ("added_date", json!(b.added_date.map(|t| t.to_string()))),
        ("data_classes", b.data_classes.clone()),
        ("is_verified", json!(b.is_verified)),
        ("is_spam_list", json!(b.is_spam_list)),
        ("is_malware", json!(b.is_malware)),
        ("is_fabricated", json!(b.is_fabricated)),
        ("is_sensitive", json!(b.is_sensitive)),
        ("attribution", json!(b.attribution)),
        ("description", json!(b.description)),
    ])
}

fn memory() -> (tempfile::TempDir, Connection) {
    let folder = tempfile::tempdir().unwrap();
    let db = db::open(&folder.path().join(db::FILE)).unwrap();
    (folder, db)
}

fn subject(db: &Connection) -> i64 {
    db.execute(
        "INSERT INTO subjects_subject (name, country, parental_responsibility, created_at) \
         VALUES ('S', 'de', '', '2026-01-01T00:00:00Z')",
        [],
    )
    .unwrap();
    db.last_insert_rowid()
}

fn discover(db: &Connection, subject: i64, slug: &str, first: &Value, last: &Value) {
    let organization = Organization::by_slug(db, slug).unwrap().unwrap();
    db.execute(
        "INSERT INTO mail_discovery (first_seen, last_seen, email_count, evidence, strongest_subject, status, \
         updated_at, organization_id, subject_id) VALUES (?1, ?2, 1, 'none', '', 'new', \
         '2026-01-01T00:00:00Z', ?3, ?4)",
        params![first.as_str(), last.as_str(), organization.id, subject],
    )
    .unwrap();
}

#[test]
fn a_record_is_read_as_python_read_it() {
    for case in golden()["records"].as_array().unwrap() {
        let found = breach_of(&case["record"]).map(|breach| json!(fields(&breach)));
        // Python's fields leave the name out: it is the key there.
        let mut found = found.unwrap_or(Value::Null);
        if let Some(object) = found.as_object_mut() {
            object.shift_remove("name");
        }
        assert_eq!(found, case["fields"], "{}", case["record"]);
    }
}

#[test]
fn descriptions_and_timing_are_as_in_python() {
    let golden = golden();
    for case in golden["plain"].as_array().unwrap() {
        let mut breach = breach_of(&json!({"Name": "x"})).unwrap();
        breach.description = case[0].as_str().unwrap().to_owned();
        assert_eq!(breach.plain_description(), case[1].as_str().unwrap(), "{}", case[0]);
    }
    let moment = |value: &Value| value.as_str().map(|t| t.parse::<Timestamp>().unwrap());
    for case in golden["timing"].as_array().unwrap() {
        let date = case[0].as_str().map(|d| d.parse::<Date>().unwrap());
        assert_eq!(breaches::timing(date, moment(&case[1]), moment(&case[2])).key(), case[3], "{case}");
    }
}

#[test]
fn the_bundled_catalogue_is_matched_as_in_python_and_loaded_once() {
    let golden = golden();
    let (_folder, mut db) = memory();
    loading::load_bundled_lists(&mut db, false).unwrap();
    let count = breaches::load_bundled(&mut db, false).unwrap().unwrap();
    assert_eq!(count, golden["breaches"]["count"]);
    let changes = db.total_changes();
    assert_eq!(breaches::load_bundled(&mut db, false).unwrap(), None);
    assert_eq!(db.total_changes(), changes);
    assert_eq!(breaches::load_bundled(&mut db, true).unwrap(), Some(count));

    let all = Breach::all(&db, "ORDER BY name", []).unwrap();
    let rows: BTreeMap<&str, String> = all.iter().map(|b| (b.name.as_str(), digest(&json!(fields(b))))).collect();
    assert_eq!(digest(&json!(rows)), golden["breaches"]["rows"]);
    let plain: BTreeMap<&str, String> = all.iter().map(|b| (b.name.as_str(), b.plain_description())).collect();
    assert_eq!(digest(&json!(plain)), golden["breaches"]["plain"]);
    let organizations = Organization::all(&db, "", []).unwrap();
    let ids: Vec<i64> = organizations.iter().map(|organization| organization.id).collect();
    let found = breaches::breaches_for_organizations(&db, &ids).unwrap();
    let owners: BTreeMap<&str, &str> = organizations
        .iter()
        .flat_map(|owner| found[&owner.id].iter().map(|breach| (breach.name.as_str(), owner.slug.as_str())))
        .collect();
    assert_eq!(json!(owners), golden["breaches"]["owners"]);

    for case in golden["subjects"].as_array().unwrap() {
        let subject = subject(&db);
        for seen in case["discoveries"].as_array().unwrap() {
            discover(&db, subject, seen[0].as_str().unwrap(), &seen[1], &seen[2]);
        }
        db.execute("DELETE FROM breaches_breachassignment", []).unwrap();
        for assigned in case["assigned"].as_array().unwrap() {
            let breach = Breach::first(&db, "WHERE name = ?1", [assigned[0].as_str()]).unwrap().unwrap();
            breaches::assign(&db, &breach, assigned[1].as_str().unwrap()).unwrap();
        }
        let shown: Vec<Value> = breaches::rows_for_subject(&db, subject)
            .unwrap()
            .iter()
            .map(|row| json!([row.organization.slug, row.breach.name, row.timing.key()]))
            .collect();
        assert_eq!(json!(shown), case["rows"]);
    }
}

fn record(name: &str, domain: &str) -> Value {
    json!({"Name": name, "Title": format!("{name} title"), "Domain": domain, "BreachDate": "2020-06-01"})
}

fn names(db: &Connection) -> Vec<String> {
    Breach::all(db, "ORDER BY name", []).unwrap().into_iter().map(|b| b.name).collect()
}

fn said<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
    match result {
        Err(Error::Said(sentence)) => sentence,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_update_replaces_the_list_and_a_bad_answer_changes_nothing() {
    let (_folder, mut db) = memory();
    let body = |value: Value| Ok(value.to_string().into_bytes());
    assert_eq!(breaches::store_fetched(&mut db, body(json!([record("A", "a.example"), record("B", "")]))).unwrap(), 2);
    assert_eq!(breaches::store_fetched(&mut db, body(json!([record("Fresh", "")]))).unwrap(), 1);
    assert_eq!(names(&db), ["Fresh"]);
    assert!(!catalogue(&db).unwrap().unwrap().bundled);
    for bad in [&b"not json"[..], b"{\"a\": 1}", b"[]", b"[1, null]"] {
        said(breaches::store_fetched(&mut db, Ok(bad.to_vec())));
    }
    assert!(said(breaches::store_fetched(&mut db, Err(fetch::Error::TooLarge(5)))).contains("too large"));
    let down = fetch::Error::Failed("down".to_owned());
    assert_eq!(said(breaches::store_fetched(&mut db, Err(down))), "Could not reach Have I Been Pwned: down");
    assert_eq!(names(&db), ["Fresh"]);
}

#[test]
fn a_restart_keeps_the_list_the_operator_updated_until_a_release_has_a_newer_one() {
    let (_folder, mut db) = memory();
    let list = [record("A", "")];
    let at = |text: &str| text.parse::<Timestamp>().unwrap();
    breaches::store(&db, &list, breaches::SOURCE_URL, at("2026-12-24T00:00:00Z"), false).unwrap();
    assert_eq!(breaches::load_bundled(&mut db, false).unwrap(), None);
    assert_eq!(names(&db), ["A"]);
    breaches::store(&db, &list, breaches::SOURCE_URL, at("2020-01-01T00:00:00Z"), false).unwrap();
    assert!(breaches::load_bundled(&mut db, false).unwrap().unwrap() > 1000);
}

#[test]
fn assigning_by_hand() {
    let (_folder, mut db) = memory();
    loading::load_bundled_lists(&mut db, false).unwrap();
    let mut spam = record("Spam", "schufa.de");
    spam["IsSpamList"] = json!(true);
    let list = [spam, record("NoDomain", ""), record("Schufa", "schufa.de")];
    breaches::store(&db, &list, "x", Timestamp::now(), true).unwrap();
    let get = |name: &str| Breach::first(&db, "WHERE name = ?1", [name]).unwrap().unwrap();
    let schufa = Organization::by_slug(&db, "schufa").unwrap().unwrap().id;
    let found = breaches::breaches_for_organizations(&db, &[schufa]).unwrap();
    assert_eq!(found[&schufa].iter().map(|breach| breach.name.as_str()).collect::<Vec<_>>(), ["Schufa"]);
    assert!(said(breaches::assign(&db, &get("Spam"), "schufa")).starts_with("Spam lists"));
    assert_eq!(said(breaches::assign(&db, &get("NoDomain"), "nobody")), "Choose an Organization.");
    assert_eq!(breaches::without_domain(&db, "nodom", 50, 0).unwrap().1, 1);
    assert!(breaches::search_organizations(&db, "schufa.de", 20).unwrap().iter().any(|o| o.slug == "schufa"));
    assert!(breaches::search_organizations(&db, " ", 20).unwrap().is_empty());
    breaches::assign(&db, &get("NoDomain"), "schufa").unwrap();
    // A hand assignment wins over the domain, and stays when the catalogue is loaded again.
    breaches::assign(&db, &get("Schufa"), "zalando").unwrap();
    breaches::store(&db, &list, "x", Timestamp::now(), false).unwrap();
    let schufa = Organization::by_slug(&db, "schufa").unwrap().unwrap();
    let subject = subject(&db);
    discover(&db, subject, "schufa", &Value::Null, &Value::Null);
    let rows = breaches::rows_for_subject(&db, subject).unwrap();
    assert_eq!(rows.iter().map(|r| r.breach.name.as_str()).collect::<Vec<_>>(), ["NoDomain"]);
    assert_eq!(rows[0].timing, Timing::Unknown);
    assert_eq!(rows[0].organization.id, schufa.id);
    breaches::unassign(&db, "NoDomain").unwrap();
    assert!(breaches::rows_for_subject(&db, subject).unwrap().is_empty());
}

#[test]
fn only_the_web_is_fetched() {
    for url in ["file:///etc/passwd", "ftp://a.example/x", "a.example"] {
        let timeout = std::time::Duration::from_secs(1);
        assert!(matches!(fetch::get(url, "Unlist", 10, timeout), Err(fetch::Error::Failed(_))), "{url}");
    }
}
