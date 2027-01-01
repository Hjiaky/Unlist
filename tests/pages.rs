// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Every GET page of the example household, in English and German, says what the Python build says.
//!
//! `tools/golden/pages.py` recorded the household and what a person sees of each page.

mod common;

use std::{fs, path::Path, sync::Arc};

use axum::response::Response;
use http_body_util::BodyExt;
use serde::Serialize;
use serde_json::Value;
use unlist::{
    VERSION, db,
    i18n::{self, Lang, with_lang},
    web::{App, Ctx, Failure, Mode, forms::Form, routes},
};

/// Pages that are built and read differently, and why. One that reads the same has to leave, too.
const DIFFERENT: &[&str] = &[
    "setup",                    // a server's setup address holds a key; Python's page redirects
    "backup:overview",          // Rust has no `python manage.py` commands to name
    "settings",                 // "Look for updates" is new
    "cases:complaint_uk_eml",   // the recorded Case is under EU law: Python writes a letter about UK law all the same
    "cases:complaint_evidence", // the bytes of a zip; tests/complaints.rs compares what is in it
    "cases:draft_eml",          // the same email, written by `outgoing` (tests/outgoing.rs)
];

/// Lines that differ on purpose, everywhere: (Python's, Rust's).
fn on_purpose(line: &str) -> String {
    line.replace("1.0.0b1", VERSION)
        // An override's value is shown as the field is, not as Python writes a list.
        .replace("domains = ['no-list.example']", "domains = no-list.example")
        // Python's German pages show a Case's result in English, and call an email an address.
        .replace("Abgeschlossen (Nothing held)", "Abgeschlossen (Nichts gespeichert)")
        .replace("Ruht (Removed)", "Ruht (Gelöscht)")
        .replace("E-Mail-Adresse an ", "E-Mail an ")
}

const GOLDEN: &str = include_str!("golden/pages.json");

fn golden() -> Value {
    serde_json::from_str(GOLDEN).unwrap()
}

#[test]
fn both_reductions_read_the_same_html_alike() {
    for sample in golden()["samples"].as_array().unwrap() {
        let html = sample[0].as_str().unwrap();
        let wanted: Vec<&str> = sample[1].as_array().unwrap().iter().map(|line| line.as_str().unwrap()).collect();
        assert_eq!(common::seen(html), wanted, "{html}");
    }
}

struct Household {
    app: Arc<App>,
    _folder: tempfile::TempDir,
}

impl Household {
    /// A copy, as a server with somebody logged in: Python's pages show the log-out button.
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let database = folder.path().join(db::FILE);
        fs::copy(Path::new("tests/golden/household.sqlite3"), &database).unwrap();
        let db = db::open(&database).unwrap();
        // The record has no folder of files: this is the one it knows.
        let stored: String = db.query_row("SELECT stored_path FROM cases_attachment", [], |row| row.get(0)).unwrap();
        let file = folder.path().join(stored);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "%PDF-1.4").unwrap();
        db.execute("INSERT INTO operator VALUES (1, 'operator', '')", []).unwrap();
        let app = Arc::new(App::new(Mode::Server { origin: None }, folder.path().to_owned()));
        Self { app, _folder: folder }
    }

    /// The page itself, on this thread, where the clock stands still.
    fn get(&self, address: &str, session: &str) -> Option<Response> {
        let (path, query) = address.split_once('?').unwrap_or((address, ""));
        let (page, params, _) = routes::find(false, path)?;
        let mut ctx = Ctx {
            app: self.app.clone(),
            db: db::connect(&self.app.data.join(db::FILE)).unwrap(),
            path: path.to_owned(),
            params,
            query: Form::parse(query),
            form: Form::default(),
            cookies: Default::default(),
            address: String::new(),
            session: Some(session.to_owned()),
        };
        Some(match page(&mut ctx) {
            Ok(response) => response,
            Err(Failure::NotFound) => {
                let mut response = Response::new(Default::default());
                *response.status_mut() = axum::http::StatusCode::NOT_FOUND;
                response
            }
            Err(failure) => panic!("{address}: {failure:?}"),
        })
    }

    fn seen(&self, address: &str, follow: bool) -> Option<Vec<String>> {
        let session = self.app.sessions.start();
        let mut response = self.get(address, &session)?;
        let mut lines = Vec::new();
        if response.status().is_redirection() {
            let to = response.headers()["location"].to_str().unwrap().to_owned();
            lines.push(format!("redirect {to}"));
            if !follow {
                return Some(lines);
            }
            response = self.get(&to, &session)?;
        }
        if !response.status().is_success() {
            lines.push(format!("status {}", response.status().as_u16()));
            return Some(lines);
        }
        let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok()).unwrap_or("");
        let kind = header("content-type").split(';').next().unwrap_or_default().to_owned();
        let disposition = header("content-disposition").to_owned();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let body = runtime.block_on(response.into_body().collect()).unwrap().to_bytes();
        let body = String::from_utf8_lossy(&body);
        if kind == "text/html" {
            lines.extend(common::seen(&body));
        } else {
            lines.extend([format!("type {kind}"), format!("disposition {disposition}")]);
            lines.extend(body.lines().map(str::to_owned));
        }
        Some(lines)
    }
}

/// The part of two lists of lines that is not the same.
fn difference(wanted: &[String], got: &[String]) -> String {
    let start = wanted.iter().zip(got).take_while(|(a, b)| a == b).count();
    let (a, b) = (&wanted[start..], &got[start..]);
    let end = a.iter().rev().zip(b.iter().rev()).take_while(|(a, b)| a == b).count();
    let part = |sign: char, lines: &[String]| {
        lines[..lines.len() - end].iter().take(12).map(|line| format!("  {sign} {line}\n")).collect::<String>()
    };
    let before: String = wanted[start.saturating_sub(2)..start].iter().map(|line| format!("    {line}\n")).collect();
    format!("from line {}:\n{before}{}{}", start + 1, part('-', a), part('+', b))
}

#[test]
fn every_page_says_what_pythons_says() {
    let golden = golden();
    i18n::set_clock(Some(format!("{}T12:00:00Z", golden["today"].as_str().unwrap()).parse().unwrap()));
    let household = Household::new();
    let (mut equal, mut wrong) = (0, Vec::new());
    // Recorded again after a page was changed on purpose, as in tests/common/record.rs.
    let mut new = std::env::var_os("UNLIST_RECORD").map(|_| golden.clone());
    let pages = golden["pages"].as_object().unwrap();
    for (name, page) in pages {
        let address = page["address"].as_str().unwrap();
        for (lang, code) in [(Lang::En, "en"), (Lang::De, "de")] {
            let wanted: Vec<String> =
                page[code].as_array().unwrap().iter().map(|line| on_purpose(line.as_str().unwrap())).collect();
            // Python's record goes past a redirect only for pages about Organizations.
            let follow = wanted.len() > 1 && wanted[0].starts_with("redirect ");
            // The Rust build has notices of its own, so only their kind is compared.
            let got = with_lang(lang, || household.seen(address, follow)).map(|mut got| {
                if name == "legal:notices" {
                    got.truncate(wanted.len());
                }
                got
            });
            let listed = DIFFERENT.contains(&name.as_str());
            match got {
                Some(got) if got == wanted => {
                    equal += 1;
                    if listed {
                        wrong.push(format!("{name} ({code}) reads the same: remove it from its list"));
                    }
                }
                _ if listed => {}
                Some(got) if let Some(new) = &mut new => {
                    println!("{name} ({code}) changed {}", difference(&wanted, &got));
                    new["pages"][name][code] = got.iter().map(|line| line.replace(VERSION, "1.0.0b1")).collect();
                }
                Some(got) => wrong.push(format!("{name} ({code}) {address} {}", difference(&wanted, &got))),
                None => wrong.push(format!("{name} ({code}) {address}: no such page")),
            }
        }
    }
    for name in DIFFERENT {
        assert!(pages.contains_key(*name), "{name} is not a recorded page");
    }
    if let Some(new) = new {
        let mut file = fs::File::create("tests/golden/pages.json").unwrap();
        let lines = serde_json::ser::PrettyFormatter::with_indent(b" ");
        new.serialize(&mut serde_json::Serializer::with_formatter(&mut file, lines)).unwrap();
    }
    println!("{equal} of {} pages and languages are equal", 2 * pages.len());
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}
