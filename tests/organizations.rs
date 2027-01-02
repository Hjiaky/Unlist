// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The Organization Lists: what Python did (tests/golden/organizations.json, from
//! tools/golden/organizations.py), and the rules about the database from its tests.

use std::collections::BTreeMap;

use rusqlite::{Connection, types::ValueRef};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use unlist::{
    db,
    model::{LocalOverride, Organization, OrganizationList, PendingContactChange, Record},
    organizations::{
        self, Error, by_domain, get,
        loading::{self, apply_list_document, recompute},
        merge::{self, ListInput},
        overrides, validation,
    },
};

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/organizations.json")).unwrap()
}

fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let ordered: BTreeMap<&String, Value> = object.iter().map(|(k, v)| (k, sorted(v))).collect();
            json!(ordered)
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

// preserve_order is on, so a sorted copy serializes with sorted keys.
fn digest(value: &Value) -> String {
    unlist::hex::encode(&Sha256::digest(sorted(value).to_string().as_bytes()))[..12].to_owned()
}

fn memory() -> (tempfile::TempDir, Connection) {
    let folder = tempfile::tempdir().unwrap();
    let db = db::open(&folder.path().join(db::FILE)).unwrap();
    (folder, db)
}

// --- Recorded examples -----------------------------------------------------------------------

fn run_merge(case: &Value) -> Value {
    let lists: Vec<ListInput> = case["lists"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(index, list)| ListInput {
            key: index as i64 + 1,
            name: format!("list {}", index + 1),
            records: list[0]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| (r["slug"].as_str().unwrap().to_owned(), r.clone()))
                .collect(),
            obsolete: list[1].as_object().unwrap().clone().into_iter().collect(),
        })
        .collect();
    let stubs: merge::Stubs = serde_json::from_value(case["stubs"].clone()).unwrap();
    let result = merge::merge(&lists, case["overrides"].as_object().unwrap(), &stubs);
    let organizations: Vec<Value> = result
        .organizations
        .iter()
        .map(|o| {
            json!({"slug": o.slug, "values": o.values, "sources": o.sources, "conflicts": o.conflicts,
                "domains": o.domains, "domain_sources": o.domain_sources,
                "members": o.members.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<BTreeMap<_, _>>(),
                "aliases": o.aliases, "local_only": o.local_only})
        })
        .collect();
    let obsolete: Map<String, Value> = result
        .obsolete
        .iter()
        .map(|o| (o.slug.clone(), json!({"name": o.name, "redirect_to": o.redirect_to})))
        .collect();
    let mut claims: Vec<Value> = result.claims.iter().map(|c| json!([c.domain, c.source, c.slug])).collect();
    claims.sort_by_cached_key(Value::to_string);
    json!({"organizations": organizations, "obsolete": obsolete, "claims": claims, "owners": result.owners,
        "domain_conflicts": result.domain_conflicts, "moved": result.moved, "overrides": result.overrides})
}

#[test]
fn merge_does_what_python_did() {
    for (number, case) in golden()["merge"].as_array().unwrap().iter().enumerate() {
        let result = run_merge(case);
        if let Some(full) = case.get("full") {
            assert_eq!(sorted(&result), sorted(full), "case {number}: {case}");
        }
        assert_eq!(digest(&result), case["result"], "case {number}: {case}\n{result}");
    }
}

#[test]
fn validation_says_what_python_said() {
    let mut differences = Vec::new();
    for case in golden()["validation"].as_array().unwrap() {
        let value = &case["value"];
        let errors = match case["kind"].as_str().unwrap() {
            "record" => validation::record_errors(value),
            "obsolete" => validation::obsolete_errors(value),
            _ => validation::header_errors(value),
        };
        // urllib's own words for an address it cannot parse; ours are the schema's.
        let unparsed = case["errors"] == json!(["Invalid IPv6 URL"]) && errors.len() == 1;
        if json!(errors) != case["errors"] && !unparsed {
            differences.push(format!("{value} python {} rust {errors:?}", case["errors"]));
        }
    }
    assert!(differences.is_empty(), "{} differ:\n{}", differences.len(), differences.join("\n"));
}

#[test]
fn the_operators_text_is_read_as_python_read_it() {
    let mut differences = Vec::new();
    for case in golden()["parse_override"].as_array().unwrap() {
        let (field, text) = (case["field"].as_str().unwrap(), case["text"].as_str().unwrap());
        let found = match overrides::parse_override(field, text) {
            Ok(value) => json!({"field": field, "text": text, "value": value}),
            Err(error) => json!({"field": field, "text": text, "error": error.to_string()}),
        };
        if found != *case {
            differences.push(format!("python {case}\n  rust {found}"));
        }
    }
    assert!(differences.is_empty(), "{} differ:\n{}", differences.len(), differences.join("\n"));
}

#[test]
fn an_organization_is_written_to_as_in_python() {
    for case in golden()["methods"].as_array().unwrap() {
        let mut organization = Organization::blank("a", "A");
        for (field, name) in [("email", "email"), ("address", "address"), ("webform", "webform")] {
            organization.set_field(name, &case[field]);
        }
        organization.preferred_channel = case["preferred_channel"].as_str().unwrap().to_owned();
        organization.quality = case["quality"].as_str().unwrap().to_owned();
        organization.field_sources = case["field_sources"].clone();
        let (channel, to) = organization.writes_to().map_or(("", ""), |(channel, to)| (channel.as_str(), to));
        assert_eq!(json!([channel, to]), case["writes_to"], "{case}");
        assert_eq!(organization.has_contact(), case["has_contact"], "{case}");
        assert_eq!(organization.contact_confirmed(), case["confirmed"], "{case}");
        assert_eq!(organization.is_stub(), case["stub"], "{case}");
    }
}

/// Every column but `id` and `updated_at`, as Django's `values()` gives it.
fn rows(db: &Connection, query: &str) -> Vec<Value> {
    const JSON: [&str; 12] = [
        "runs",
        "domains",
        "required_elements",
        "comments",
        "notes",
        "relevant_countries",
        "categories",
        "sources",
        "field_sources",
        "conflicts",
        "aliases",
        "countries",
    ];
    const FLAGS: [&str; 4] = ["needs_id_document", "broker", "obsolete", "listed"];
    let mut statement = db.prepare(query).unwrap();
    let names: Vec<String> = statement.column_names().map(|name| name.to_string()).collect();
    let mut found = statement.query([]).unwrap();
    let mut all = Vec::new();
    while let Some(row) = found.next().unwrap() {
        let mut object = Map::new();
        for (index, name) in names.iter().enumerate().filter(|(_, name)| *name != "id" && *name != "updated_at") {
            let value = match row.get_ref(index).unwrap() {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) if FLAGS.contains(&name.as_str()) => json!(n != 0),
                ValueRef::Integer(n) => json!(n),
                ValueRef::Text(text) if JSON.contains(&name.as_str()) => serde_json::from_slice(text).unwrap(),
                ValueRef::Text(text) => json!(std::str::from_utf8(text).unwrap()),
                other => panic!("{name}: {other:?}"),
            };
            // Newer than the record, and there only for few.
            if name == "recognises_by" && value == json!("[]") {
                continue;
            }
            object.insert(name.clone(), value);
        }
        all.push(Value::Object(object));
    }
    all
}

#[test]
fn the_bundled_lists_load_as_in_python_and_only_once() {
    let golden = golden();
    let (_folder, mut db) = memory();
    let started = std::time::Instant::now();
    assert!(loading::load_bundled_lists(&mut db, false).unwrap());
    let first = started.elapsed();

    let expected = golden["organizations"].as_object().unwrap();
    let found = rows(&db, "SELECT * FROM organizations_organization");
    let mut claims: Vec<Value> = db
        .prepare(
            "SELECT d.domain, l.position, o.slug FROM organizations_domain d \
             JOIN organizations_organization o ON o.id = d.organization_id \
             LEFT JOIN organizations_organizationlist l ON l.id = d.source_id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok(json!([row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?, row.get::<_, String>(2)?]))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    claims.sort_by_key(|c| (c[0].as_str().unwrap().to_owned(), c[1].as_i64(), c[2].as_str().unwrap().to_owned()));
    // With a new list: what it holds now, as in tests/common/record.rs.
    if std::env::var_os("UNLIST_RECORD").is_some() {
        let mut new = golden.clone();
        for row in &found {
            let slug = row["slug"].as_str().unwrap();
            if expected.get(slug) != Some(&json!(digest(row))) {
                println!("{slug} changed");
                new["organizations"][slug] = json!(digest(row));
            }
        }
        new["claims"] = json!({"count": claims.len(), "digest": digest(&json!(claims))});
        std::fs::write("tests/golden/organizations.json", new.to_string() + "\n").unwrap();
        return;
    }
    assert_eq!(found.len(), expected.len());
    assert!(found.len() > 3000);
    let differ: Vec<&Value> =
        found.iter().filter(|row| expected.get(row["slug"].as_str().unwrap()) != Some(&json!(digest(row)))).collect();
    assert!(differ.is_empty(), "{} differ, such as {}", differ.len(), differ[0]);
    assert_eq!(claims.len(), golden["claims"]["count"]);
    assert_eq!(digest(&json!(claims)), golden["claims"]["digest"]);

    let authorities = rows(&db, "SELECT * FROM organizations_supervisoryauthority ORDER BY slug");
    assert_eq!(authorities.len(), golden["authorities"]["count"]);
    assert_eq!(digest(&json!(authorities)), golden["authorities"]["digest"]);
    assert_eq!(
        OrganizationList::all(&db, "ORDER BY position", [])
            .unwrap()
            .iter()
            .map(|l| (l.bundled_file.as_str(), l.licence.as_str(), l.notes.clone()))
            .collect::<Vec<_>>(),
        [("organizations.json", "CC0-1.0", json!([])), ("jdm-domains.json", "MIT", json!([]))],
    );

    for case in golden["by_domain"].as_array().unwrap() {
        let domain = case[0].as_str().unwrap();
        let found = by_domain(&db, domain).unwrap().map(|o| o.slug);
        assert_eq!(json!(found), case[1], "{domain}");
    }
    assert_eq!(get(&db, "creditreform-boniversum").unwrap().unwrap().slug, "infoscore");

    let changes = db.total_changes();
    let started = std::time::Instant::now();
    assert!(!loading::load_bundled_lists(&mut db, false).unwrap());
    assert_eq!(db.total_changes(), changes, "a second start wrote something");
    println!("first start {first:?}, second {:?}", started.elapsed());
    // A recompute that finds nothing new writes only the domain claims.
    recompute(&db).unwrap();
    let after: Vec<Value> = rows(&db, "SELECT * FROM organizations_organization");
    assert_eq!(after, found);
}

// --- Rules about the database ------------------------------------------------------------------

fn acme() -> Value {
    json!({"slug": "acme", "name": "ACME Ltd", "email": "privacy@acme.example", "domains": ["acme.example"]})
}

fn with(mut record: Value, more: Value) -> Value {
    record.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    record
}

fn document(records: Value, obsolete: Value, version: &str, name: &str) -> Value {
    json!({"header": {"name": name, "licence": "CC0-1.0", "version": version, "date": "2026-11-26",
        "schema_version": 1}, "records": records, "obsolete": obsolete})
}

fn body(records: Value, version: &str) -> Result<Vec<u8>, String> {
    Ok(document(records, json!([]), version, "Extra").to_string().into_bytes())
}

fn subscribed(db: &mut Connection, name: &str) -> i64 {
    loading::subscribe(db, &format!("https://lists.example/{name}.json")).unwrap()
}

fn load(db: &Connection, list: i64, records: Value) -> Vec<String> {
    let notes = apply_list_document(db, list, &document(records, json!([]), "1", "Test list")).unwrap();
    recompute(db).unwrap();
    notes
}

fn organization(db: &Connection, slug: &str) -> Organization {
    Organization::by_slug(db, slug).unwrap().unwrap_or_else(|| panic!("no {slug}"))
}

fn slugs(db: &Connection) -> Vec<String> {
    Organization::all(db, "ORDER BY slug", []).unwrap().into_iter().map(|o| o.slug).collect()
}

fn set(db: &Connection, slug: &str, field: &str, value: Value) {
    overrides::set_override(db, slug, field, &value, "").unwrap();
}

fn found(db: &Connection, domain: &str) -> Option<String> {
    by_domain(db, domain).unwrap().map(|o| o.slug)
}

fn subject(db: &Connection, name: &str) -> i64 {
    db.execute(
        "INSERT INTO subjects_subject (name, country, parental_responsibility, created_at) \
         VALUES (?1, 'de', '', '2026-01-01T00:00:00Z')",
        [name],
    )
    .unwrap();
    db.last_insert_rowid()
}

fn case(db: &Connection, subject: i64, organization: i64, reference: &str) -> i64 {
    db.execute(
        "INSERT INTO cases_case (reference, state, request, result, direct_removal, recheck_override, created_at, \
         updated_at, organization_id, subject_id) VALUES (?1, 'waiting', 'access', '', 0, '', \
         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', ?2, ?3)",
        rusqlite::params![reference, organization, subject],
    )
    .unwrap();
    db.last_insert_rowid()
}

fn count(db: &Connection, query: &str) -> i64 {
    db.query_row(query, [], |row| row.get(0)).unwrap()
}

#[test]
fn an_invalid_record_is_skipped_and_the_previous_version_kept() {
    let (_folder, mut db) = memory();
    let list = subscribed(&mut db, "extra");
    load(&db, list, json!([acme()]));
    let broken = with(acme(), json!({"email": "not an email"}));
    let records = json!([broken, {"slug": "newco", "name": "NewCo"}, {"name": "no slug"}]);
    let notes = apply_list_document(&db, list, &document(records, json!([]), "2", "Test list")).unwrap();
    assert_eq!(notes.len(), 2);
    assert!(notes[0].starts_with("acme: skipped") && notes[0].ends_with("previous version kept"), "{notes:?}");
    let list = OrganizationList::get(&db, list).unwrap();
    assert_eq!((list.version.as_str(), list.notes), ("2", json!(notes)));
    assert_eq!(count(&db, "SELECT COUNT(*) FROM organizations_listrecord"), 2);
    let email: String = db
        .query_row("SELECT data->>'email' FROM organizations_listrecord WHERE slug = 'acme'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(email, "privacy@acme.example");
}

#[test]
fn hostile_lists_and_records_cost_no_more_than_themselves() {
    let (_folder, mut db) = memory();
    let list = subscribed(&mut db, "extra");
    let text = document(
        json!([
            acme(),
            {"slug": "huge", "name": "Huge", "recheck-default": 1e30},
            {"slug": "broken", "name": "Broken SURROGATE name"},
            {"slug": "long", "name": "L".repeat(100_000)},
            {"slug": "deep", "name": "Deep", "comments": [[[["x"]]]]},
            {"slug": "pair", "name": "Smile PAIR \\uD800"},
            "nonsense",
        ]),
        json!([]),
        "1",
        "Extra",
    )
    .to_string()
    .replace("SURROGATE", "\\ud800")
    .replace("PAIR", "\\ud83d\\ude00");
    assert!(loading::store_fetched(&mut db, list, Ok(text.into_bytes())).unwrap());
    let notes = OrganizationList::get(&db, list).unwrap().notes;
    assert_eq!(notes.as_array().unwrap().len(), 5, "{notes}");
    assert_eq!(slugs(&db), ["acme", "pair"]);

    // A file that is unusable as a whole changes nothing and says why.
    let mut newer = document(json!([{"slug": "other", "name": "Other"}]), json!([]), "2", "Extra");
    newer["header"]["schema_version"] = json!(99);
    let nested = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let many = document(json!(vec![0; 60_000]), json!([]), "2", "Extra");
    for bad in [newer.to_string(), "not json".to_owned(), "[]".to_owned(), nested, many.to_string()] {
        assert!(!loading::store_fetched(&mut db, list, Ok(bad.into_bytes())).unwrap());
        assert!(!OrganizationList::get(&db, list).unwrap().last_error.is_empty());
    }
    assert!(!loading::store_fetched(&mut db, list, Err("unreachable".to_owned())).unwrap());
    assert!(OrganizationList::get(&db, list).unwrap().last_error.ends_with(": unreachable"));
    assert_eq!(slugs(&db), ["acme", "pair"]);
    assert_eq!(OrganizationList::get(&db, list).unwrap().version, "1");
}

#[test]
fn a_domain_twice_in_one_list_belongs_to_neither() {
    let (_folder, mut db) = memory();
    let list = subscribed(&mut db, "extra");
    let twin = json!({"slug": "twin", "name": "Twin", "domains": ["acme.example"]});
    let notes = load(&db, list, json!([acme(), twin]));
    assert!(notes[0].starts_with("acme.example: claimed by acme, twin"), "{notes:?}");
    assert_eq!(found(&db, "acme.example"), None);
}

#[test]
fn records_missing_from_a_new_version_are_removed() {
    let (_folder, mut db) = memory();
    let list = subscribed(&mut db, "extra");
    load(&db, list, json!([acme(), {"slug": "b", "name": "B"}]));
    load(&db, list, json!([acme()]));
    assert_eq!(slugs(&db), ["acme"]);
}

#[test]
fn lists_merge_conflicts_match_nothing_and_overrides_win() {
    let (_folder, mut db) = memory();
    let (high, low) = (subscribed(&mut db, "high"), subscribed(&mut db, "low"));
    load(&db, high, json!([acme(), {"slug": "beta", "name": "Beta", "domains": ["beta.example"]}]));
    load(
        &db,
        low,
        json!([{"slug": "gamma", "name": "Gamma", "domains": ["acme.example", "beta.example"]},
            with(acme(), json!({"email": "other@acme.example", "phone": "+44 20 1", "domains": []}))]),
    );
    let merged = organization(&db, "acme");
    assert_eq!((merged.email.as_str(), merged.phone.as_str()), ("privacy@acme.example", "+44 20 1"));
    assert_eq!(merged.field_sources["phone"], "Test list");
    assert_eq!(merged.conflicts["email"][1][1], "other@acme.example");
    assert_eq!((found(&db, "acme.example"), found(&db, "beta.example")), (None, None));
    assert_eq!(overrides::domain_conflicts(&db, &merged).unwrap()[0].1.slug, "gamma");
    set(&db, "acme", "domains", json!(["acme.example"]));
    set(&db, "acme", "email", json!("dpo@acme.example"));
    assert_eq!((found(&db, "acme.example"), found(&db, "beta.example")), (Some("acme".to_owned()), None));
    recompute(&db).unwrap();
    assert_eq!(organization(&db, "acme").email, "dpo@acme.example");
    loading::move_list(&db, low, true).unwrap();
    assert_eq!(organization(&db, "acme").phone, "+44 20 1");
    loading::set_list_enabled(&db, low, false).unwrap();
    assert_eq!(organization(&db, "acme").phone, "");
    loading::remove_list(&db, low).unwrap();
    assert_eq!(slugs(&db), ["acme", "beta"]);
    assert_eq!(organizations::search(&db, "BETA.ex", 10, 0).unwrap().1, 1);
    assert_eq!(organizations::search(&db, "%", 10, 0).unwrap().1, 0);
}

#[test]
fn what_leaves_every_list_goes_unless_something_refers_to_it() {
    let (_folder, mut db) = memory();
    let list = subscribed(&mut db, "extra");
    let full = with(acme(), json!({"phone": "+44 20 1"}));
    load(&db, list, json!([full, {"slug": "kept", "name": "Kept"}]));
    let jana = subject(&db, "Jana");
    case(&db, jana, organization(&db, "kept").id, "U-KEPT");
    set(&db, "acme", "comments", json!(["slow to answer"]));
    set(&db, "acme", "phone", json!("+44 20 9"));
    load(&db, list, json!([]));
    assert!(!organization(&db, "kept").listed);
    let stays = organization(&db, "acme");
    assert_eq!((stays.name.as_str(), stays.email.as_str()), ("ACME Ltd", "privacy@acme.example"));
    assert_eq!((stays.quality.as_str(), stays.listed, stays.phone.as_str()), ("verified", false, "+44 20 9"));
    assert_eq!(stays.domains, json!(["acme.example"]));
    let row = LocalOverride::first(&db, "WHERE field = 'phone'", []).unwrap().unwrap();
    assert_eq!(overrides::delete_override(&db, "acme", row.id).unwrap(), "phone");
    assert_eq!(organization(&db, "acme").phone, "");
    load(&db, list, json!([acme()]));
    let back = organization(&db, "acme");
    assert_eq!((back.listed, back.comments), (true, json!(["slow to answer"])));

    load(&db, list, json!([]));
    set(&db, "acme", "domains", json!(["right.example"]));
    assert_eq!(organization(&db, "acme").domains, json!(["right.example"]));
}

#[test]
fn everything_kept_about_an_organization_follows_a_redirect() {
    let (_folder, mut db) = memory();
    let list = subscribed(&mut db, "extra");
    let old = json!({"slug": "old", "name": "Old", "email": "p@old.example"});
    let new = json!({"slug": "new", "name": "New", "email": "p@new.example"});
    load(&db, list, json!([old, new]));
    set(&db, "old", "email", json!("mine@old.example"));
    set(&db, "old", "name", json!("My name for it"));
    set(&db, "old", "comments", json!(["slow"]));
    let (from, to) = (organization(&db, "old").id, organization(&db, "new").id);
    let (jana, ben) = (subject(&db, "Jana"), subject(&db, "Ben"));
    let moving = case(&db, jana, from, "U-1");
    let staying = case(&db, ben, from, "U-2");
    let already = case(&db, ben, to, "U-3");
    for (organization, count, first, status, evidence) in
        [(from, 2, "2020-01-01T00:00:00Z", "pursued", "account"), (to, 3, "2021-01-01T00:00:00Z", "ignored", "bulk")]
    {
        db.execute(
            "INSERT INTO mail_discovery (first_seen, last_seen, email_count, evidence, strongest_subject, status, \
             updated_at, organization_id, subject_id) VALUES (?1, ?1, ?2, ?3, ?3, ?4, ?1, ?5, ?6)",
            rusqlite::params![first, count, evidence, status, organization, jana],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO breaches_breachassignment (breach_name, organization_id, created_at) \
         VALUES ('X', ?1, '2026-01-01T00:00:00Z')",
        [from],
    )
    .unwrap();

    let gone = json!([{"slug": "old", "name": "Old", "redirect-to": "new"}]);
    apply_list_document(&db, list, &document(json!([new]), gone, "2", "Extra")).unwrap();
    for _ in 0..2 {
        recompute(&db).unwrap();
    }

    let target = organization(&db, "new");
    // What was entered for another legal entity does not replace the target's contact.
    assert_eq!((target.name.as_str(), target.email.as_str()), ("New", "p@new.example"));
    assert_eq!(target.comments, json!(["slow"]));
    assert_eq!(get(&db, "old").unwrap().unwrap().slug, "new");
    let at = |case: i64| count(&db, &format!("SELECT organization_id FROM cases_case WHERE id = {case}"));
    assert_eq!((at(moving), at(staying), at(already)), (to, from, to));
    assert_eq!(count(&db, "SELECT COUNT(*) FROM cases_caseevent"), 3, "one note per Case, written once");
    let details: String =
        db.query_row("SELECT details FROM cases_caseevent WHERE case_id = ?1", [staying], |row| row.get(0)).unwrap();
    let details: Map<String, Value> = serde_json::from_str(&details).unwrap();
    assert_eq!(
        unlist::i18n::read_said(&details),
        "The Organization Lists say that My name for it (old) moved to New (new). \
         This Case stays here, because Ben already has Case U-3 there."
    );
    let german = unlist::i18n::with_lang(unlist::i18n::Lang::De, || unlist::i18n::read_said(&details));
    assert!(german.contains("Organisationslisten") && german.contains("Fall U-3"), "{german}");
    let merged: (i64, i64, String, String, String, String) = db
        .query_row(
            "SELECT organization_id, email_count, first_seen, last_seen, status, evidence FROM mail_discovery",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .unwrap();
    assert_eq!(
        (merged.0, merged.1, &merged.2[..4], &merged.3[..4], merged.4.as_str(), merged.5.as_str()),
        (to, 5, "2020", "2021", "pursued", "account")
    );
    assert_eq!(count(&db, "SELECT organization_id FROM breaches_breachassignment"), to);
}

#[test]
fn a_changed_contact_of_an_organization_with_a_case_waits() {
    let (_folder, mut db) = memory();
    let list = subscribed(&mut db, "extra");
    load(&db, list, json!([acme()]));
    let jana = subject(&db, "Jana");
    case(&db, jana, organization(&db, "acme").id, "U-1");
    let changed = with(acme(), json!({"email": "new@acme.example", "phone": "+44 20 2"}));
    assert!(loading::store_fetched(&mut db, list, body(json!([changed]), "2")).unwrap());
    recompute(&db).unwrap();
    let held = organization(&db, "acme");
    assert_eq!((held.email.as_str(), held.phone.as_str()), ("privacy@acme.example", "+44 20 2"));
    let changes = PendingContactChange::all(&db, "", []).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].rows()[0].2, "new@acme.example");
    assert_eq!(overrides::accept_contact_change(&db, changes[0].id).unwrap(), "ACME Ltd");
    recompute(&db).unwrap();
    assert_eq!(organization(&db, "acme").email, "new@acme.example");
    assert!(PendingContactChange::all(&db, "", []).unwrap().is_empty());

    // Rejecting pins the old contact.
    assert!(loading::store_fetched(&mut db, list, body(json!([acme()]), "3")).unwrap());
    let change = PendingContactChange::all(&db, "", []).unwrap().remove(0);
    overrides::reject_contact_change(&db, change.id).unwrap();
    let kept = organization(&db, "acme");
    assert_eq!(kept.email, "new@acme.example");
    let row = LocalOverride::first(&db, "WHERE field = 'email'", []).unwrap().unwrap();
    assert!(overrides::shown_note(&row.note).starts_with("kept after a list update on "), "{}", row.note);
    assert!(PendingContactChange::all(&db, "", []).unwrap().is_empty());
}

#[test]
fn a_contact_held_for_review_follows_a_renamed_slug() {
    let (_folder, mut db) = memory();
    let list = subscribed(&mut db, "extra");
    load(&db, list, json!([acme()]));
    let jana = subject(&db, "Jana");
    case(&db, jana, organization(&db, "acme").id, "U-1");
    let renamed = with(acme(), json!({"slug": "acme-group", "email": "new@acme.example"}));
    // A higher list knows the same Organization by another slug.
    let other = subscribed(&mut db, "other");
    apply_list_document(&db, other, &document(json!([renamed]), json!([]), "1", "Other")).unwrap();
    loading::move_list(&db, other, true).unwrap();
    let moved = organization(&db, "acme-group");
    assert_eq!(moved.email, "privacy@acme.example");
    assert_eq!(count(&db, "SELECT organization_id FROM cases_case"), moved.id);
    assert_eq!(PendingContactChange::all(&db, "", []).unwrap()[0].organization_id, moved.id);
}

#[test]
fn stubs() {
    let (_folder, mut db) = memory();
    let list = subscribed(&mut db, "extra");
    let holding = json!({"slug": "holding", "name": "Holding", "email": "p@holding.example",
        "domains": ["holding.example", "shop.example"]});
    load(&db, list, json!([holding, acme()]));
    assert_eq!(overrides::create_stub(&db, "mail.acme.example", "").unwrap().slug, "acme");
    for bad in ["gmail.com", "nonsense"] {
        assert!(matches!(overrides::create_stub(&db, bad, ""), Err(Error::Said(_))), "{bad}");
    }
    set(&db, "holding", "domains", json!(["holding.example"]));
    let stub = overrides::create_stub(&db, "Shop.example", "The Shop").unwrap();
    assert_eq!((stub.slug.as_str(), stub.is_stub()), ("local-shop-example", true));
    assert!(!stub.has_contact() && !stub.contact_confirmed());
    assert_eq!(found(&db, "orders@shop.example").as_deref(), Some("local-shop-example"));
    let said = overrides::add_override(&db, &stub.slug, "email", "right@shop.example", "").unwrap();
    assert_eq!(said, "Saved. Unlist writes to The Shop at right@shop.example.");
    assert!(organization(&db, &stub.slug).contact_confirmed());
    assert_eq!(get(&db, "holding").unwrap().unwrap().email, "p@holding.example");
    overrides::remove_unused_stubs(&db).unwrap();
    assert!(Organization::by_slug(&db, &stub.slug).unwrap().is_some(), "the Operator added to it");

    let unused = overrides::create_stub(&db, "forgotten.example", "").unwrap();
    overrides::remove_unused_stubs(&db).unwrap();
    assert!(Organization::by_slug(&db, &unused.slug).unwrap().is_none());
    assert_eq!(found(&db, "forgotten.example"), None);

    // A list learns the domain: the stub becomes that Organization, with what was done for it.
    let later = overrides::create_stub(&db, "later.example", "").unwrap();
    let jana = subject(&db, "Jana");
    case(&db, jana, later.id, "U-1");
    let real = json!({"slug": "later", "name": "Later AG", "domains": ["later.example"]});
    load(&db, list, json!([holding, acme(), real]));
    assert_eq!(count(&db, "SELECT organization_id FROM cases_case"), organization(&db, "later").id);
    assert!(Organization::by_slug(&db, &later.slug).unwrap().is_none());
}

#[test]
fn a_contribution_is_a_record_in_the_list_format() {
    let (_folder, mut db) = memory();
    let list = subscribed(&mut db, "extra");
    load(&db, list, json!([acme()]));
    overrides::set_override(&db, "acme", "email", &json!("dpo@acme.example"), "seen").unwrap();
    overrides::add_domain(&db, &organization(&db, "acme"), "acme.co.uk").unwrap();
    set(&db, "acme", "phone", json!(""));
    let record = overrides::contribution(&db, &organization(&db, "acme")).unwrap();
    let wanted = json!({"slug": "acme", "name": "ACME Ltd", "domains": ["acme.co.uk", "acme.example"],
        "email": "dpo@acme.example"});
    assert_eq!(record, wanted);
    assert!(validation::record_errors(&record).is_empty());
    let rows = overrides::field_rows(&organization(&db, "acme"));
    assert_eq!((rows[1].field, rows[1].value.as_str()), ("domains", "acme.co.uk, acme.example"));
}

#[test]
fn only_web_addresses_are_subscribed_and_bundled_lists_stay() {
    let (_folder, mut db) = memory();
    for url in ["file:///etc/passwd", "ftp://lists.example/x", "https://", "lists.example"] {
        assert!(loading::subscribe(&mut db, url).is_err(), "{url}");
    }
    subscribed(&mut db, "extra");
    assert!(loading::subscribe(&mut db, "https://lists.example/extra.json").is_err());
    loading::load_bundled_lists(&mut db, false).unwrap();
    let bundled = OrganizationList::first(&db, "WHERE bundled", []).unwrap().unwrap();
    assert!(loading::remove_list(&db, bundled.id).is_err());
}
