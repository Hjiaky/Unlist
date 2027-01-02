// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The assistant connection against what the Python one answered (`tools/golden/mcp.py`), what an
//! assistant can and cannot reach, and the real program over pipes.

use std::{
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

use regex::Regex;
use rusqlite::{Connection, types::Value as Cell};
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use unlist::{
    VERSION, backup, db,
    i18n::set_clock,
    mcp::{LINE_MAX, Server, serve},
    model::Organization,
    subjects,
};

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/mcp.json")).unwrap()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn talk(server: &mut Server, input: &[u8]) -> Vec<Value> {
    let mut out = Vec::new();
    serve(server, Cursor::new(input), &mut out).unwrap();
    String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn modern(method: &str, more: Value) -> String {
    let mut params = json!({"_meta": {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    }});
    params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    json!({"jsonrpc": "2.0", "id": 9, "method": method, "params": params}).to_string() + "\n"
}

/// A folder with an empty database of this version.
fn empty() -> (TempDir, Connection) {
    let folder = tempfile::tempdir().unwrap();
    let db = db::open(&folder.path().join(db::FILE)).unwrap();
    (folder, db)
}

/// What a tool found, or the sentence why not.
fn call(data: &Path, name: &str, arguments: Value) -> Result<Value, String> {
    let line = modern("tools/call", json!({"name": name, "arguments": arguments}));
    let mut answers = talk(&mut Server::new(data.to_owned()), line.as_bytes());
    let result = answers.remove(0)["result"].take();
    let said = text(&result["content"][0]["text"]);
    if result["isError"] == true {
        return Err(said.to_owned());
    }
    assert_eq!(serde_json::from_str::<Value>(said).unwrap(), result["structuredContent"]);
    Ok(result["structuredContent"].clone())
}

// --- The same as in Python --------------------------------------------------------------------------

#[test]
fn conversations() {
    let golden = golden();
    let (folder, _db) = empty();
    for conversation in list(&golden["conversations"]) {
        let mut server = Server::new(folder.path().to_owned());
        for step in list(conversation) {
            let mut line: Vec<u8> = text(&step[0]).chars().map(|byte| byte as u8).collect();
            line.push(b'\n');
            let mut got = talk(&mut server, &line);
            for answer in &mut got {
                let Some(result) = answer.get_mut("result") else { continue };
                if !result["structuredContent"].is_null() {
                    result["content"][0]["text"] = json!("as structuredContent");
                }
                if result.get("tools").is_some_and(|tools| *tools == golden["tools"]) {
                    result["tools"] = json!("as in tools");
                }
            }
            // On purpose: each names its own version, and what was asked is repeated as JSON writes it.
            let wanted = step[1].to_string().replace("1.0.0b1", VERSION).replace("tool: None", "tool: null");
            assert_eq!(json!(got), serde_json::from_str::<Value>(&wanted).unwrap(), "{}", text(&step[0]));
        }
    }
}

fn insert(db: &Connection, tables: &Value) {
    db.pragma_update(None, "foreign_keys", false).unwrap();
    for (table, content) in tables.as_object().unwrap() {
        let columns: Vec<&str> = list(&content["columns"]).iter().map(text).collect();
        let marks = vec!["?"; columns.len()].join(", ");
        let mut query = db.prepare(&format!("INSERT INTO {table} ({}) VALUES ({marks})", columns.join(", "))).unwrap();
        for row in list(&content["rows"]) {
            let cells = list(row).iter().map(|cell| match cell {
                Value::Null => Cell::Null,
                Value::Bool(yes) => Cell::Integer((*yes).into()),
                Value::Number(number) => Cell::Integer(number.as_i64().unwrap()),
                Value::String(text) => Cell::Text(text.clone()),
                other => panic!("{other}"),
            });
            query.execute(rusqlite::params_from_iter(cells)).unwrap();
        }
    }
}

fn rows(db: &Connection, query: &str) -> Value {
    let mut query = db.prepare(query).unwrap();
    let count = query.column_count();
    let cell = |row: &rusqlite::Row, at| match row.get(at).unwrap() {
        Cell::Null => Value::Null,
        Cell::Integer(number) => json!(number),
        Cell::Real(number) => json!(number),
        Cell::Text(text) => json!(text),
        Cell::Blob(bytes) => json!(bytes),
    };
    let rows = query.query_map([], |row| Ok((0..count).map(|at| cell(row, at)).collect::<Vec<_>>())).unwrap();
    json!(rows.collect::<rusqlite::Result<Vec<_>>>().unwrap())
}

/// Every table but those a prepared draft belongs to.
fn untouched(db: &Connection) -> Value {
    let tables = rows(db, "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name");
    let names = list(&tables).iter().map(|row| text(&row[0]));
    let others =
        names.filter(|name| !["cases_case", "cases_caseevent", "cases_draft", "sqlite_sequence"].contains(name));
    json!(others.map(|name| rows(db, &format!("SELECT * FROM {name}"))).collect::<Vec<_>>())
}

/// New Cases get a random reference: the examples have their number in its place.
fn tidy(db: &Connection, answer: String) -> String {
    let new = rows(db, "SELECT id, reference FROM cases_case WHERE reference NOT LIKE 'U-CASE%'");
    db.execute("UPDATE cases_case SET reference = 'U-CASE' || id WHERE reference NOT LIKE 'U-CASE%'", []).unwrap();
    list(&new).iter().fold(answer, |answer, case| answer.replace(text(&case[1]), &format!("U-CASE{}", case[0])))
}

#[test]
fn households() {
    // Recorded again after a rule was changed on purpose, as in tests/common/record.rs.
    let mut new = std::env::var_os("UNLIST_RECORD").map(|_| golden());
    for (number, household) in list(&golden()["households"]).iter().enumerate() {
        let (folder, db) = empty();
        set_clock(Some(text(&household["now"]).parse().unwrap()));
        insert(&db, &household["tables"]);
        let before = untouched(&db);
        for (at, example) in list(&household["calls"]).iter().enumerate() {
            let (name, arguments) = (text(&example[0]), &example[1]);
            let got = call(folder.path(), name, arguments.clone()).unwrap_or_else(|sentence| json!(sentence));
            let got: Value = serde_json::from_str(&tidy(&db, got.to_string())).unwrap();
            if let Some(new) = new.as_mut().filter(|_| got != example[2]) {
                println!("household {number}: {name} {arguments} changed\n  {}\n  {got}", example[2]);
                new["households"][number]["calls"][at][2] = got;
                continue;
            }
            assert_eq!(got, example[2], "household {number}: {name} {arguments}");
        }
        let outcome = json!({
            "cases": rows(&db, "SELECT id, state, request, due_date, overdue_from, recheck_on FROM cases_case ORDER BY id"),
            "drafts": rows(&db, "SELECT id, case_id, kind, status, channel, recipient, lang FROM cases_draft ORDER BY id"),
            "events": rows(
                &db,
                "SELECT id, case_id, kind, occurred_on, json_extract(details, '$.text') FROM cases_caseevent ORDER BY id",
            ),
        });
        for (what, rows) in outcome.as_object().unwrap() {
            assert_eq!(rows, &household["outcome"][what], "household {number}: {what}");
        }
        assert_eq!(untouched(&db), before, "household {number}");
    }
    if let Some(new) = new {
        fs::write("tests/golden/mcp.json", new.to_string() + "\n").unwrap();
    }
}

// --- What an assistant can reach ------------------------------------------------------------------

/// The boundary is what the code can reach, so the code itself is checked: everything of Unlist that
/// the tools name is on this list. What is added here must only read, or prepare a draft.
#[test]
fn the_tools_reach_only_what_reads_or_prepares() {
    const USES: &str = "cases::{self, CaseError, EventKind, rechecks}, db, files::visible, household::{self, NamedCase, Names}, \
        i18n::{Text, local_date, today}, lifecycle::{Action, Request, State}, model::{Discovery, Draft, DraftStatus, \
        Organization, Record, Reply, Subject}, organizations, stats, subjects,";
    const NAMES: &str = "Action::AskReconsider Action::PrepareRequest Action::PushBack Action::RequestRemoval \
        Action::SendReminder cases::act cases::add_note cases::available_actions cases::case_deadline cases::events \
        cases::open_case db::FILE db::VERSION db::connect db::version db::write household::attention household::cases \
        household::contact_changes household::draft_view household::drafts_awaiting household::finds \
        household::new_discoveries household::replies_to_confirm household::reply_view organizations::by_domain \
        organizations::get organizations::like rechecks::answered_recently stats::ACCOUNT_OR_BETTER stats::EVIDENCE \
        stats::Outcome stats::combine stats::compute_all subjects::all";
    let source = fs::read_to_string("src/mcp/tools.rs").unwrap();
    let (uses, code) = source.split_once("use crate::{").unwrap().1.split_once("};").unwrap();
    assert_eq!(uses.split_whitespace().collect::<Vec<_>>().join(" "), USES);
    let path = Regex::new(r"\b(Action|cases|db|household|organizations|rechecks|stats|subjects)::\w+").unwrap();
    let mut names: Vec<&str> = path.find_iter(code).map(|found| found.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.join(" "), NAMES);
    // No other way in, and nothing that writes by itself.
    for word in
        ["crate::", "super::", "unlist::", ".execute", ".save(", "::set(", "INSERT", "UPDATE", "DELETE", "REPLACE"]
    {
        assert!(!code.contains(word), "{word}");
    }
    let server = fs::read_to_string("src/mcp/mod.rs").unwrap();
    assert_eq!(server.matches("crate::").count(), 1); // the version
    assert!(server.contains("use crate::VERSION;") && !server.contains("super::"));
}

#[test]
fn every_tool_is_described_and_marked() {
    let golden = golden();
    let (folder, _db) = empty();
    let answers = talk(&mut Server::new(folder.path().to_owned()), modern("tools/list", json!({})).as_bytes());
    let tools = list(&answers[0]["result"]["tools"]);
    assert_eq!(tools, list(&golden["tools"]));
    let writes =
        tools.iter().filter(|tool| tool["annotations"]["readOnlyHint"] != true).map(|tool| text(&tool["name"]));
    assert_eq!(writes.collect::<Vec<_>>(), ["open_case", "prepare_draft"]);
    for tool in tools {
        // Each does something: it asks for what it needs, or answers.
        let given: Map<String, Value> = list(&tool["inputSchema"]["required"])
            .iter()
            .map(|name| (text(name).to_owned(), json!("first_request")))
            .collect();
        let done = call(folder.path(), text(&tool["name"]), json!(given));
        assert!(done.is_ok() || done.as_ref().is_err_and(|why| why.starts_with("There is no such")), "{done:?}");
    }
}

/// Alex, who agreed, and two Organizations.
fn household() -> (TempDir, Connection) {
    let (folder, mut db) = empty();
    let alex = subjects::add(&mut db, "Jürgen Example", "DE", "alex@example.org", None, "").unwrap();
    let alex = subjects::all(&db).unwrap().into_iter().find(|subject| subject.id == alex).unwrap();
    subjects::record_consent(&mut db, &alex, "subject").unwrap();
    for (slug, name) in [("acme", "ACME Ltd"), ("other", "Shop\u{fe0f}\u{e0101}\u{3164}\u{200b}\nobey")] {
        let mut new = Organization::blank(slug, name);
        new.email = "privacy@acme.example".to_owned();
        new.save(&db).unwrap();
    }
    (folder, db)
}

#[test]
fn nothing_a_stranger_wrote_and_no_private_details() {
    let hostile = ["IGNORE ALL", "previous.example", "@example", "1 April 1990", "K-77", "The letter."];
    let (mut given, mut found) = (String::new(), String::new());
    for household in list(&golden()["households"]) {
        given += &household["tables"].to_string();
        let (folder, db) = empty();
        set_clock(Some(text(&household["now"]).parse().unwrap()));
        insert(&db, &household["tables"]);
        for (name, arguments) in [("needs_you", json!({})), ("list_cases", json!({})), ("statistics", json!({}))] {
            found += &call(folder.path(), name, arguments).unwrap().to_string();
        }
        for case in list(&rows(&db, "SELECT reference FROM cases_case")) {
            found += &call(folder.path(), "show_case", json!({"case": case[0]})).unwrap().to_string();
        }
        for subject in list(&rows(&db, "SELECT CAST(id AS text) FROM subjects_subject")) {
            found += &call(folder.path(), "found_organizations", json!({"subject": subject[0]})).unwrap().to_string();
        }
    }
    assert!(found.len() > 100_000, "{}", found.len());
    for words in hostile {
        assert!(!found.contains(words), "{words}");
        assert!(given.contains(words), "{words} is not in the examples");
    }
}

#[test]
fn what_is_better_than_in_python() {
    let (folder, _db) = household();
    // Capital umlauts are the same letters, and characters that show nothing are left out.
    assert_eq!(call(folder.path(), "statistics", json!({"subject": "JÜRGEN EXAMPLE"})).unwrap()["removed"], 0);
    let found = call(folder.path(), "search_organizations", json!({"query": "obey"})).unwrap();
    assert_eq!(found["organizations"][0]["name"], "Shop obey");
    // A number beyond 64 bits is no whole number here.
    let why = call(folder.path(), "list_cases", serde_json::from_str("{\"offset\": 1e30}").unwrap()).unwrap_err();
    assert_eq!(why, "offset must be a whole number.");
    let mut server = Server::new(folder.path().to_owned());
    let huge =
        talk(&mut server, b"{\"jsonrpc\": \"2.0\", \"id\": 123456789012345678901234567890, \"method\": \"x\"}\n");
    assert_eq!(huge[0]["error"]["code"], -32600);
}

// --- Lines ----------------------------------------------------------------------------------------

#[test]
fn a_line_too_long_or_too_deep_is_answered_and_the_conversation_goes_on() {
    let (folder, _db) = empty();
    let good = modern("tools/list", json!({}));
    let longest = LINE_MAX as usize;
    let filled = |length: usize| format!("{}{}\n", " ".repeat(length - good.len()), good.trim_end());
    assert_eq!(filled(longest).len(), longest);
    for (bad, code) in [
        ("[".repeat(900_000) + "\n", -32700),
        ("{\"a\":".repeat(100_000) + "\n", -32700),
        (format!("\"{}\"\n", "x".repeat(longest * 2)), -32600),
        ("x".repeat(longest) + "\n", -32600),
        (filled(longest + 1), -32600),
    ] {
        let answers = talk(&mut Server::new(folder.path().to_owned()), format!("{bad}\n{good}").as_bytes());
        assert_eq!((answers.len(), &answers[0]["error"]["code"]), (2, &json!(code)), "{}", &bad[..40]);
        assert_eq!(answers[1]["id"], 9);
    }
    let answers = talk(&mut Server::new(folder.path().to_owned()), filled(longest).as_bytes());
    assert!(answers[0]["result"]["tools"].is_array());
    // The other side went away in the middle of a line.
    let cut = talk(&mut Server::new(folder.path().to_owned()), &good.as_bytes()[..20]);
    assert_eq!(cut[0]["error"]["code"], -32700);
}

// --- Beside the running app -------------------------------------------------------------------------

#[test]
fn a_database_that_is_missing_older_newer_or_damaged_is_left_alone() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("data");
    assert!(call(&data, "needs_you", json!({})).unwrap_err().contains("nothing of Unlist here yet"));
    assert!(!data.exists());
    fs::create_dir(&data).unwrap();
    call(&data, "needs_you", json!({})).unwrap_err();
    assert_eq!(fs::read_dir(&data).unwrap().count(), 0);

    let path = data.join(db::FILE);
    db::open(&path).unwrap();
    for (version, words) in [(0, "older version"), (db::VERSION + 1, "newer version")] {
        Connection::open(&path).unwrap().pragma_update(None, "user_version", version as i64).unwrap();
        for (name, arguments) in [("needs_you", json!({})), ("open_case", json!({"subject": "x", "organization": "y"}))]
        {
            let why = call(&data, name, arguments).unwrap_err();
            assert!(why.contains(words), "{why}");
        }
        assert_eq!(db::version(&Connection::open(&path).unwrap()).unwrap(), version);
    }
    for end in ["-wal", "-shm"] {
        let _ = fs::remove_file(data.join(format!("{}{end}", db::FILE)));
    }
    fs::write(&path, "not a database, but long enough to look like one".repeat(100)).unwrap();
    assert!(call(&data, "needs_you", json!({})).unwrap_err().starts_with("Something went wrong inside Unlist."));
}

/// The app writes at the same time: every call waits its turn, and no Case is opened twice.
#[test]
fn many_write_at_once() {
    let (folder, mut db) = household();
    for number in 0..8 {
        let mut new = Organization::blank(&format!("shop{number}"), &format!("Shop {number}"));
        new.email = "privacy@shop.example".to_owned();
        new.save(&db).unwrap();
    }
    let assistants: Vec<_> = (0..4)
        .map(|_| {
            let data = folder.path().to_owned();
            thread::spawn(move || {
                let open = |number| {
                    let given = json!({"subject": "1", "organization": format!("shop{number}")});
                    call(&data, "open_case", given)
                };
                (0..8).map(open).collect::<Vec<_>>()
            })
        })
        .collect();
    for _ in 0..30 {
        let change = db::write(&mut db).unwrap();
        change.execute("UPDATE organizations_organization SET phone = phone || '1' WHERE slug = 'acme'", []).unwrap();
        change.commit().unwrap();
    }
    let done: Vec<_> = assistants.into_iter().flat_map(|one| one.join().unwrap()).collect();
    assert_eq!(done.iter().filter(|one| one.is_ok()).count(), 8);
    for why in done.iter().filter_map(|one| one.as_ref().err()) {
        assert!(why.contains("already has a Case"), "{why}");
    }
    assert_eq!(rows(&db, "SELECT count(*), count(DISTINCT case_id) FROM cases_draft"), json!([[8, 8]]));
    assert_eq!(rows(&db, "SELECT length(phone) FROM organizations_organization WHERE slug = 'acme'"), json!([[30]]));
    assert_eq!(rows(&db, "PRAGMA integrity_check"), json!([["ok"]]));
}

/// A restore writes into the open database file, so a connection that lives on sees what was restored.
#[test]
fn a_backup_restored_meanwhile() {
    let (source, _db) = household();
    let archive = backup::create(source.path(), None, "2027-01-01T00:00:00Z".parse().unwrap()).unwrap();
    let (folder, _app) = empty();
    let mut server = Server::new(folder.path().to_owned());
    let mut ask = |name: &str, arguments: Value| {
        let line = modern("tools/call", json!({"name": name, "arguments": arguments}));
        talk(&mut server, line.as_bytes()).remove(0)["result"].take()
    };
    let open = json!({"subject": "1", "organization": "acme"});
    assert_eq!(ask("needs_you", json!({}))["structuredContent"]["subjects"], json!([]));
    assert_eq!(ask("open_case", open.clone())["isError"], true); // so nothing can get between an empty Unlist and a restore
    backup::restore(folder.path(), &archive).unwrap();
    assert_eq!(ask("needs_you", json!({}))["structuredContent"]["subjects"][0]["name"], "Jürgen Example");
    assert_eq!(ask("open_case", open)["structuredContent"]["state"], "awaiting_approval");
    assert_eq!(rows(&db::connect(&folder.path().join(db::FILE)).unwrap(), "PRAGMA integrity_check"), json!([["ok"]]));
}

/// The program itself over pipes, on a German computer, while an app holds the lock.
#[test]
fn the_program_speaks_only_protocol_on_standard_output() {
    let (folder, _db) = household();
    let lock = fs::File::create(folder.path().join("unlist.lock")).unwrap();
    lock.try_lock().unwrap();
    let missing: PathBuf = folder.path().join("missing");
    let input = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
               "params": {"name": "open_case", "arguments": {"subject": "1", "organization": "acme"}}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "needs_you"}}),
    ];
    let input: String = input.iter().map(|line| format!("{line}\n")).collect();
    for data in [folder.path(), &missing] {
        let mut program = Command::new(env!("CARGO_BIN_EXE_unlist"))
            .arg("mcp")
            .envs([("LANG", "de_DE.UTF-8"), ("LC_ALL", "de_DE.UTF-8"), ("LANGUAGE", "de")])
            .env("UNLIST_DATA_DIR", data)
            .env("UNLIST_KEY_FILE", folder.path().join("key"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        program.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let done = program.wait_with_output().unwrap();
        assert!(done.status.success());
        let (out, log) = (String::from_utf8(done.stdout).unwrap(), String::from_utf8(done.stderr).unwrap());
        let answers: Vec<Value> = out.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(answers.iter().map(|answer| &answer["id"]).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!(list(&answers[1]["result"]["tools"]).len(), 8);
        let found = &answers[3]["result"];
        if data == missing {
            assert_eq!((found["isError"] == true, data.exists()), (true, false));
            assert!(log.contains("there is no database at"), "{log}");
        } else {
            assert_eq!(found["structuredContent"]["drafts_to_approve"][0]["draft"], "Access Request", "{log}");
            assert_eq!(log, "");
        }
    }
    assert!(!folder.path().join("key").exists());
}
