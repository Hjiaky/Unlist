// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The statistics against what the Python ones answered (`tools/golden/stats.py`), and the rules of
//! the snapshots.

mod common;

use std::{sync::Arc, time::Instant};

use http_body_util::BodyExt;
use jiff::civil::Date;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use unlist::{
    chart, db,
    i18n::{self, Lang, with_lang},
    model::Event,
    stats::{self, Figures},
    web::{App, Ctx, Mode, forms::Form, routes},
};

fn golden() -> Value {
    let golden: Value = serde_json::from_str(include_str!("golden/stats.json")).unwrap();
    i18n::set_clock(Some(format!("{}T12:00:00Z", golden["today"].as_str().unwrap()).parse().unwrap()));
    golden
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn number(value: &Value) -> i64 {
    value.as_i64().unwrap()
}

#[test]
fn standings() {
    for example in list(&golden()["standings"]) {
        let events: Vec<Event> = list(&example[0])
            .iter()
            .map(|event| Event {
                id: 0,
                kind: text(&event[0]).to_owned(),
                occurred_on: Date::default(),
                recorded_at: Default::default(),
                details: event[1].as_str().map_or(json!({}), |state| json!({"state": state})),
                exception_text: String::new(),
                suppression_confirmed: event[2].as_bool(),
                case_id: 0,
            })
            .collect();
        let found = stats::case_standing(&events);
        let found = json!([found.outcome, found.listing_known, found.suppression_confirmed]);
        assert_eq!(found, example[1], "{}", example[0]);
    }
}

const ORGANIZATION: &str = "INSERT INTO organizations_organization (slug, name, broker, supervisory_authority, \
    relevant_countries, address, runs, domains, email, webform, phone, web, preferred_channel, required_elements, \
    needs_id_document, request_language, comments, notes, categories, quality, sources, field_sources, conflicts, \
    aliases, obsolete, redirect_to, listed, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, '[]', '[]', '', '', '', '', '', \
    '[]', 0, '', '[]', '[]', '[]', '', '[]', '{}', '{}', '[]', 0, '', 1, '2026-01-01T00:00:00Z')";

fn case(db: &Connection, subject: i64, organization: i64, state: &str) -> i64 {
    db.execute(
        "INSERT INTO cases_case (reference, state, request, result, direct_removal, recheck_override, created_at, \
         updated_at, subject_id, organization_id) VALUES (?1, ?2, '', '', 0, '', '2026-01-01T00:00:00Z', \
         '2026-01-01T00:00:00Z', ?3, ?4)",
        params![format!("R{subject}-{organization}"), state, subject, organization],
    )
    .unwrap();
    db.last_insert_rowid()
}

fn event(db: &Connection, case: i64, order: usize, kind: &str, on: &str, details: &Value, confirmed: Option<bool>) {
    db.prepare_cached(
        "INSERT INTO cases_caseevent (kind, occurred_on, recorded_at, details, exception_text, suppression_confirmed, \
         case_id) VALUES (?1, ?2, ?3, ?4, '', ?5, ?6)",
    )
    .unwrap()
    .execute(params![kind, on, format!("2026-01-01T00:00:{order:02}Z"), details, confirmed, case])
    .unwrap();
}

fn insert(db: &Connection, household: &Value) {
    for subject in list(&household["subjects"]) {
        db.execute(
            "INSERT INTO subjects_subject (name, country, parental_responsibility, created_at) \
             VALUES (?1, ?2, '', '2026-01-01T00:00:00Z')",
            params![text(&subject[0]), text(&subject[1])],
        )
        .unwrap();
    }
    for item in list(&household["organizations"]) {
        db.execute(
            ORGANIZATION,
            params![
                text(&item["slug"]),
                text(&item["name"]),
                item["broker"].as_bool(),
                text(&item["authority"]),
                item["countries"],
                text(&item["address"]),
            ],
        )
        .unwrap();
    }
    for item in list(&household["cases"]) {
        let id = case(db, number(&item[0]) + 1, number(&item[1]) + 1, text(&item[2]));
        for (order, e) in list(&item[3]).iter().enumerate() {
            event(db, id, order, text(&e[0]), text(&e[1]), &e[2], e[3].as_bool());
        }
    }
    for item in list(&household["discoveries"]) {
        db.execute(
            "INSERT INTO mail_discovery (email_count, evidence, strongest_subject, status, updated_at, \
             subject_id, organization_id) VALUES (1, ?1, '', ?2, '2026-01-01T00:00:00Z', ?3, ?4)",
            params![text(&item[2]), text(&item[3]), number(&item[0]) + 1, number(&item[1]) + 1],
        )
        .unwrap();
    }
    for item in list(&household["snapshots"]) {
        db.execute(
            "INSERT INTO stats_monthlysnapshot (subject_id, month, holding, removed, counts, updated_at) \
             VALUES (?1, ?2, ?3, ?4, '{}', '2026-01-01T00:00:00Z')",
            params![item[0].as_i64().map(|n| n + 1), text(&item[1]), number(&item[2]), number(&item[3])],
        )
        .unwrap();
    }
}

struct Instance {
    app: Arc<App>,
    db: Connection,
    _folder: tempfile::TempDir,
}

impl Instance {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let db = db::open(&folder.path().join(db::FILE)).unwrap();
        let app = Arc::new(App::new(Mode::Server { origin: None }, folder.path().to_owned()));
        Self { app, db, _folder: folder }
    }

    /// The statistics page, on this thread, where the clock stands still.
    fn page(&self, query: &str) -> String {
        let (page, params, _) = routes::find(false, "/statistics/").unwrap();
        let mut ctx = Ctx {
            app: self.app.clone(),
            db: db::connect(&self.app.data.join(db::FILE)).unwrap(),
            path: "/statistics/".to_owned(),
            params,
            query: Form::parse(query),
            form: Form::default(),
            cookies: Default::default(),
            address: String::new(),
            session: Some(self.app.sessions.start()),
        };
        let response = page(&mut ctx).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let body = runtime.block_on(response.into_body().collect()).unwrap().to_bytes();
        String::from_utf8(body.to_vec()).unwrap()
    }
}

fn figure(found: &Figures) -> Value {
    let mut all = found.counts();
    all["holding"] = json!(found.holding);
    all["removed"] = json!(found.removed);
    all
}

#[test]
fn households() {
    let golden = golden();
    let mut pages = 0;
    for (index, example) in list(&golden["households"]).iter().enumerate() {
        let household = &example["household"];
        let instance = Instance::new();
        insert(&instance.db, household);
        let per_subject = stats::compute_all(&instance.db).unwrap();
        let total = stats::combine(per_subject.values());
        let organizations: Vec<Value> = stats::organization_figures(&instance.db)
            .unwrap()
            .iter()
            .map(|row| {
                json!([
                    row.organization.slug,
                    row.cases,
                    row.answered(),
                    row.median_days(),
                    row.due,
                    row.on_time,
                    row.on_time_percent(),
                    row.id_demands,
                ])
            })
            .collect();
        let history: Vec<Value> = stats::history(&instance.db, None, &total, i18n::today())
            .unwrap()
            .into_iter()
            .map(|(month, holding, removed)| json!([month.to_string(), holding, removed]))
            .collect();
        let got = json!({
            "subjects": per_subject.values().map(figure).collect::<Vec<_>>(),
            "household": figure(&total),
            "organizations": organizations,
            "history": history,
        });
        // Python's medians of an odd number of days are whole numbers.
        let mut wanted = example["expected"].clone();
        for row in wanted["organizations"].as_array_mut().unwrap() {
            if let Some(median) = row[3].as_f64() {
                row[3] = json!(median);
            }
        }
        assert_eq!(got, wanted, "household {index}: {household}");

        for recorded in example["pages"].as_array().into_iter().flatten() {
            let query = recorded["subject"].as_i64().map_or(String::new(), |n| format!("subject={}", n + 1));
            for (lang, code) in [(Lang::En, "en"), (Lang::De, "de")] {
                let html = with_lang(lang, || instance.page(&query));
                let main = html.split_once("<main").and_then(|(_, rest)| rest.split_once("</main>")).unwrap().0;
                let wanted: Vec<&str> = list(&recorded[code]).iter().map(text).collect();
                assert_eq!(common::seen(&format!("<main{main}</main>")), wanted, "household {index} {code} {query}");
                pages += 1;
            }
        }
    }
    assert!(pages >= 30, "{pages}");
}

#[test]
fn charts() {
    for example in list(&golden()["charts"]) {
        let points: Vec<(Date, i64, i64)> = list(&example[0])
            .iter()
            .map(|point| (text(&point[0]).parse().unwrap(), number(&point[1]), number(&point[2])))
            .collect();
        for (lang, at) in [(Lang::En, 3), (Lang::De, 4)] {
            let svg =
                with_lang(lang, || chart::line_chart(&points, "stats-history", text(&example[1]), text(&example[2])));
            // Python leaves quotes in the title and description as they are; ours are escaped.
            let plain = |svg: &str| svg.replace("&quot;", "\"").replace("&#x27;", "'");
            assert_eq!(plain(&svg), plain(text(&example[at])), "{}", example[0]);
        }
    }
}

#[test]
fn snapshots() {
    golden(); // stops the clock
    let mut instance = Instance::new();
    let today = i18n::today();
    let rows = |db: &Connection| -> Vec<(Option<i64>, String, i64)> {
        db.prepare("SELECT subject_id, month, holding FROM stats_monthlysnapshot ORDER BY month, subject_id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    // An empty household leaves no row, so a backup can still be restored into it.
    assert!(!stats::record_snapshots(&mut instance.db, today).unwrap());
    assert!(rows(&instance.db).is_empty());

    let organization =
        json!({"slug": "a", "name": "A", "broker": false, "authority": "", "countries": [], "address": ""});
    insert(
        &instance.db,
        &json!({"subjects": [["Alex", "DE"]], "organizations": [organization], "cases": [],
                "discoveries": [[0, 0, "account", "new"]], "snapshots": [[null, "2026-12-01", 9, 0]]}),
    );
    assert!(stats::record_snapshots(&mut instance.db, today).unwrap());
    let month = "2027-01-01".to_owned();
    let earlier = (None, "2026-12-01".to_owned(), 9);
    assert_eq!(rows(&instance.db), [earlier.clone(), (None, month.clone(), 1), (Some(1), month.clone(), 1)]);
    // Once a day; on a later day the same rows are written again.
    instance.db.execute("DELETE FROM mail_discovery", []).unwrap();
    assert!(!stats::record_snapshots(&mut instance.db, today).unwrap());
    instance.db.execute("UPDATE stats_monthlysnapshot SET updated_at = '2026-12-31T12:00:00Z'", []).unwrap();
    assert!(stats::record_snapshots(&mut instance.db, today).unwrap());
    assert_eq!(rows(&instance.db), [earlier, (None, month.clone(), 0), (Some(1), month, 0)]);
}

#[test]
fn six_hundred_cases_are_quick() {
    golden();
    let instance = Instance::new();
    let subjects: Vec<Value> = (0..4).map(|n| json!([format!("S{n}"), "DE"])).collect();
    let organizations: Vec<Value> = (0..150)
        .map(|n| {
            json!({"slug": format!("o{n}"), "name": format!("O {n}"), "broker": true, "authority": "",
                   "countries": ["de"], "address": ""})
        })
        .collect();
    let history = json!([
        ["opened", "2026-01-02", {}, null],
        ["sent", "2026-01-05", {"draft_kind": "access_request"}, null],
        ["extension_announced", "2026-01-20", {"with_reasons": true}, null],
        ["listing_found", "2026-03-01", {}, null],
        ["sent", "2026-03-02", {"draft_kind": "removal_request"}, null],
        ["overdue", "2026-04-10", {}, null],
        ["sent", "2026-04-11", {"draft_kind": "reminder"}, null],
        ["removed", "2026-05-01", {}, true],
    ]);
    let cases: Vec<Value> =
        (0..4).flat_map(|s| (0..150).map(move |o| (s, o))).map(|(s, o)| json!([s, o, "resting", history])).collect();
    instance.db.execute_batch("BEGIN").unwrap();
    insert(
        &instance.db,
        &json!({"subjects": subjects, "organizations": organizations, "cases": cases, "discoveries": [],
                "snapshots": []}),
    );
    instance.db.execute_batch("COMMIT").unwrap();

    let started = Instant::now();
    let html = instance.page("");
    let took = started.elapsed();
    println!("600 Cases: {took:?}");
    assert!(html.contains("O 149"));
    // 0.1 s is the aim of a release build; a debug build is many times slower.
    assert!(took.as_millis() < if cfg!(debug_assertions) { 3000 } else { 100 }, "{took:?}");
}
