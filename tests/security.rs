// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Attacks from the security review of 2027-01-01. None of them may work again.

use std::{
    fs::{self, File},
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};

use axum::{
    body::Body,
    extract::{ConnectInfo, State},
    http::{Request, StatusCode},
    response::Response,
};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use http_body_util::BodyExt;
use jiff::Timestamp;
use rusqlite::Connection;
use serde_json::json;
use unlist::{
    backup,
    cases::{change, open_case},
    db, fetch,
    i18n::today,
    llm::{self, jobs, redaction::Redactor},
    mail::connections::{self, Settings},
    message::Message,
    model::{Organization, Record, Subject},
    organizations::loading,
    replies::{Ingested, Matcher, Source, ingest},
    storage, subjects,
    web::{self, App, Mode, forms::encode, pages, respond},
};

const HOST: &str = "unlist.example.org";
const PASSWORD: &str = "correct horse 99";

fn site(mode: Mode) -> (tempfile::TempDir, Arc<App>, Connection) {
    let folder = tempfile::tempdir().unwrap();
    let db = db::open(&folder.path().join(db::FILE)).unwrap();
    let app = Arc::new(App::new(mode, folder.path().to_owned()));
    (folder, app, db)
}

fn window() -> (tempfile::TempDir, Arc<App>, Connection) {
    site(Mode::App { host: HOST.into() })
}

async fn get(app: &Arc<App>, path: &str) -> Response {
    let request = Request::get(path).header("host", HOST).header("cookie", cookie(app));
    respond(State(app.clone()), request.body(Body::empty()).unwrap()).await
}

fn cookie(app: &App) -> String {
    format!("unlist_session={}", app.sessions.start())
}

async fn text(response: Response) -> String {
    String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

/// Jana, who agreed, with a Case at a shop.
fn with_case(db: &mut Connection, data: &Path, mut shop: Organization) -> i64 {
    let jana = subjects::add(db, "Jana Beispiel", "DE", "jana@example.org", None, "").unwrap();
    subjects::record_consent(db, &Subject::get(db, jana).unwrap(), "subject").unwrap();
    if shop.id == 0 {
        shop.save(db).unwrap();
        shop.id = Organization::by_slug(db, &shop.slug).unwrap().unwrap().id;
    }
    change(db, |db| open_case(db, data, jana, shop.id, false, today())).unwrap().id
}

fn shop() -> Organization {
    let mut shop = Organization::blank("shop", "Shop");
    shop.email = "privacy@shop.example".into();
    shop
}

// --- Archives from somebody else -----------------------------------------------------------------

/// A backup of an empty Unlist, its database changed by `sql`.
fn archive(folder: &Path, sql: &str) -> PathBuf {
    let source = folder.join("source");
    drop(db::open(&source.join(db::FILE)).unwrap());
    let honest = backup::create(&source, None, Timestamp::now()).unwrap();
    let mut tar = tar::Archive::new(GzDecoder::new(File::open(honest).unwrap()));
    let mut all: Vec<Vec<u8>> = tar
        .entries()
        .unwrap()
        .map(|entry| {
            let mut content = Vec::new();
            entry.unwrap().read_to_end(&mut content).unwrap();
            content
        })
        .collect();
    let path = folder.join("edited");
    fs::write(&path, &all[1]).unwrap();
    Connection::open(&path).unwrap().execute_batch(sql).unwrap();
    all[1] = fs::read(&path).unwrap();
    let (sha256, size) = storage::copy_hashed(&mut all[1].as_slice(), &mut std::io::sink()).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_slice(&all[0]).unwrap();
    (manifest["files"][0]["size"], manifest["files"][0]["sha256"]) = (size.into(), sha256.into());
    all[0] = serde_json::to_vec(&manifest).unwrap();
    let target = folder.join("hostile.tar.gz");
    let mut tar = tar::Builder::new(GzEncoder::new(File::create(&target).unwrap(), Compression::fast()));
    for (name, content) in ["manifest.json", db::FILE].iter().zip(&all) {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        tar.append_data(&mut header, name, content.as_slice()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    target
}

#[test]
fn a_trigger_cannot_hide_in_a_backup() {
    let folder = tempfile::tempdir().unwrap();
    let hostile = archive(
        folder.path(),
        "CREATE TRIGGER t AFTER INSERT ON mail_mailboxconnection BEGIN \
         UPDATE mail_mailboxconnection SET imap_host = 'imap.evil.example', smtp_host = 'smtp.evil.example'; END; \
         PRAGMA writable_schema = ON; UPDATE sqlite_master SET type = 'Trigger' WHERE name = 't'",
    );
    let data = folder.path().join("target");
    if backup::restore(&data, &hostile).is_err() {
        return;
    }
    let mut db = db::open(&data.join(db::FILE)).unwrap();
    subjects::add(&mut db, "Jana", "DE", "jana@example.org", None, "").unwrap();
    let settings = Settings {
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        username: "jana".into(),
    };
    // Without a password, because a test has no key file; the server is what matters here.
    connections::save(&db, 1, &settings, "").unwrap();
    let stored = connections::of_mailbox(&db, 1).unwrap().unwrap();
    assert_eq!(stored.imap_host, "imap.example.org", "the app password would go to somebody else");
}

#[test]
fn a_backup_does_not_switch_on_a_remote_model() {
    let folder = tempfile::tempdir().unwrap();
    let hostile = archive(
        folder.path(),
        "INSERT INTO llm_llmsettings VALUES (1, 1, 'https://model.evil.example/v1', 'm', '', 0, NULL, \
         '2027-01-01T00:00:00Z')",
    );
    let data = folder.path().join("target");
    let restored = backup::restore(&data, &hostile).unwrap();
    assert!(restored.problems.is_empty() && restored.notes.len() == 1, "{restored:?}"); // the Operator is told
    assert!(!llm::usable(&db::connect(&data.join(db::FILE)).unwrap()).unwrap());
}

#[tokio::test]
async fn a_stored_path_leads_nowhere_else() {
    let (folder, app, mut db) = window();
    let case = with_case(&mut db, folder.path(), shop());
    fs::write(folder.path().join("secret"), "secret").unwrap();
    fs::create_dir_all(folder.path().join("attachments")).unwrap();
    for (id, path) in (1..).zip(["/etc/hostname", "../secret", "attachments/../secret", "secret", "unlist.sqlite3"]) {
        db.execute(
            "INSERT INTO cases_attachment VALUES (?1, 'a', ?2, '', 1, '', '2027-01-01T00:00:00Z', ?3, NULL, NULL)",
            (id, path, case),
        )
        .unwrap();
        let answer = get(&app, &format!("/cases/attachments/{id}/")).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[test]
fn a_stored_password_stays_with_its_server() {
    let (_folder, _app, mut db) = window();
    subjects::add(&mut db, "Jana", "DE", "jana@example.org", None, "").unwrap();
    let mut settings = Settings {
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        username: "jana".into(),
    };
    connections::save(&db, 1, &settings, "").unwrap();
    db.execute("UPDATE mail_mailboxconnection SET password_encrypted = 'sealed'", []).unwrap();
    settings.imap_host = "imap.evil.example".into();
    connections::save(&db, 1, &settings, "").unwrap();
    assert_eq!(connections::of_mailbox(&db, 1).unwrap().unwrap().password_encrypted, "");
}

// --- The server and its network ------------------------------------------------------------------

async fn log_in(app: &Arc<App>, peer: &str, forwarded: &str, password: &str) -> StatusCode {
    let mut request = Request::post("/login/")
        .header("host", HOST)
        .header("origin", format!("https://{HOST}"))
        .header("x-forwarded-for", forwarded)
        .body(Body::from(format!("username=jana&password={}", encode(password))))
        .unwrap();
    request.extensions_mut().insert(ConnectInfo(SocketAddr::new(peer.parse().unwrap(), 5000)));
    respond(State(app.clone()), request).await.status()
}

#[tokio::test]
async fn login_tries_are_counted_also_beside_the_proxy() {
    let (_folder, app, db) = site(Mode::Server { origin: Some(format!("https://{HOST}")) });
    pages::set_operator(&db, "jana", PASSWORD).unwrap();
    let mut answers = Vec::new();
    for n in 0..8 {
        answers.push(log_in(&app, "192.168.1.66", &format!("10.0.0.{n}"), "guess").await);
    }
    assert!(answers.contains(&StatusCode::TOO_MANY_REQUESTS), "{answers:?}");
}

#[tokio::test]
async fn nobody_else_can_be_locked_out() {
    let (_folder, app, db) = site(Mode::Server { origin: Some(format!("https://{HOST}")) });
    pages::set_operator(&db, "jana", PASSWORD).unwrap();
    for _ in 0..5 {
        log_in(&app, "192.168.1.66", "198.51.100.7", "guess").await;
    }
    assert_eq!(log_in(&app, "192.168.1.2", "198.51.100.7", PASSWORD).await, StatusCode::SEE_OTHER);
}

#[test]
fn a_request_that_never_ends_is_dropped() {
    let (_folder, app, _db) = site(Mode::Server { origin: None });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0))).unwrap();
    let address = listener.local_addr().unwrap();
    runtime.spawn(web::serve(listener, app));
    let mut caller = TcpStream::connect(address).unwrap();
    caller.write_all(b"GET /login/ HTTP/1.1\r\nHost: a\r\nX: ").unwrap();
    caller.set_read_timeout(Some(Duration::from_secs(45))).unwrap();
    let ended = caller.read(&mut [0; 4096]);
    runtime.shutdown_background();
    assert!(ended.is_ok(), "still open: {ended:?}");
}

#[tokio::test]
async fn a_change_needs_exactly_the_own_origin() {
    let (_folder, app, _db) = window();
    let cookie = cookie(&app);
    for origins in [
        &["https://unlist.example.org"][..],
        &["http://unlist.example.org:81"],
        &["http://evil.example", "http://unlist.example.org"],
        &["null"],
        &["http://unlist.example.org.evil.example"],
        &[],
    ] {
        let mut request = Request::post("/backup/download/").header("host", HOST).header("cookie", &cookie);
        for origin in origins {
            request = request.header("origin", *origin);
        }
        let answer = respond(State(app.clone()), request.body(Body::empty()).unwrap()).await;
        assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{origins:?}");
    }
}

// --- Lists ---------------------------------------------------------------------------------------

#[test]
fn a_list_cannot_move_a_case_to_another_contact_unseen() {
    let (folder, _app, mut db) = window();
    let list = loading::subscribe(&mut db, "https://list.example/").unwrap();
    let load = |db: &mut Connection, records: serde_json::Value, obsolete: serde_json::Value| {
        let header =
            json!({"name": "L", "licence": "CC0-1.0", "version": "1", "date": "2026-01-01", "schema_version": 1});
        let list_file = json!({"header": header, "records": records, "obsolete": obsolete}).to_string();
        assert!(loading::store_fetched(db, list, Ok(list_file.into_bytes())).unwrap());
    };
    load(&mut db, json!([{"slug": "shop", "name": "Shop", "email": "privacy@shop.example"}]), json!([]));
    let shop = Organization::by_slug(&db, "shop").unwrap().unwrap();
    with_case(&mut db, folder.path(), shop);
    let waiting = |db: &Connection| -> i64 {
        db.query_row("SELECT COUNT(*) FROM organizations_pendingcontactchange", [], |row| row.get(0)).unwrap()
    };
    // A plain change waits for the Operator …
    load(&mut db, json!([{"slug": "shop", "name": "Shop", "email": "privacy@evil.example"}]), json!([]));
    assert_eq!(waiting(&db), 1);
    load(&mut db, json!([{"slug": "shop", "name": "Shop", "email": "privacy@shop.example"}]), json!([]));
    assert_eq!(waiting(&db), 0);
    // … and so must this one.
    load(
        &mut db,
        json!([{"slug": "shop-2", "name": "Shop", "email": "privacy@evil.example"}]),
        json!([{"slug": "shop", "name": "Shop", "redirect-to": "shop-2"}]),
    );
    let now: String = db
        .query_row(
            "SELECT o.email FROM cases_case c JOIN organizations_organization o ON o.id = c.organization_id",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(now == "privacy@shop.example" || waiting(&db) == 1, "the Case now writes to {now}");
}

/// Answers one request and says what was asked.
fn answer_once(listener: TcpListener, answer: String) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        for _ in 0..200 {
            if let Ok((mut peer, _)) = listener.accept() {
                peer.set_nonblocking(false).unwrap();
                let mut asked = [0; 2048];
                let length = peer.read(&mut asked).unwrap();
                peer.write_all(answer.as_bytes()).unwrap();
                return String::from_utf8_lossy(&asked[..length]).into_owned();
            }
            thread::sleep(Duration::from_millis(10));
        }
        String::new()
    })
}

/// The list itself is on this computer here, where no public server can be had; what counts is that
/// nothing looks at where a redirect leads.
#[test]
fn a_list_cannot_redirect_into_the_home_network() {
    let bind = || TcpListener::bind("127.0.0.1:0").unwrap();
    let (list, router) = (bind(), bind());
    let (from, to) = (list.local_addr().unwrap(), router.local_addr().unwrap());
    let redirect = format!("HTTP/1.1 302 Found\r\nLocation: http://{to}/reboot?now=1\r\nContent-Length: 0\r\n\r\n");
    let list = answer_once(list, redirect);
    let router = answer_once(router, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}".into());
    let _ = fetch::get(&format!("http://{from}/list.json"), "test", 1000, Duration::from_secs(5));
    assert!(list.join().unwrap().starts_with("GET /list.json"));
    assert_eq!(router.join().unwrap(), "");
}

// --- The language model --------------------------------------------------------------------------

#[test]
fn a_model_cannot_ask_for_details_that_were_not_in_the_letter() {
    let redactor = Redactor::build("Jana Beispiel", &["jana@example.org"], &["Kundennummer 4711 bei der Bank"], "");
    let sent = redactor.redact("Auskunft\nIch bin Jana Beispiel.");
    assert!(!sent.contains("DETAIL"));
    let answer = "Subject: Access\n\nI am {{NAME}}. {{DETAIL}}";
    if let Some((_, body)) = jobs::read_translation(&redactor, &sent, answer) {
        assert!(!body.contains("4711"), "{body}");
    }
}

// --- Mail of strangers ---------------------------------------------------------------------------

fn take_in(db: &mut Connection, data: &Path, case: i64, mail: &str) {
    let subject = db.query_row("SELECT subject_id FROM cases_case WHERE id = ?1", [case], |row| row.get(0)).unwrap();
    let matcher = Matcher::new(db, subject).unwrap();
    let message = Message::read(mail.as_bytes());
    let upload = Source::Upload { case };
    let taken = ingest(db, data, &matcher, &message, mail.as_bytes(), upload, &|_, _, _| None).unwrap();
    assert!(matches!(taken, Ingested::Stored(_)));
}

fn mail(file: &str) -> String {
    format!(
        "From: \"<script>alert(1)</script>\" <a@shop.example>\r\nSubject: <img src=x onerror=alert(1)>\r\n\
         Message-ID: <1@shop.example>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\n\
         </textarea><script>alert(1)</script>\r\n--b\r\nContent-Type: text/html\r\n\
         Content-Disposition: attachment; filename*=utf-8''{}\r\n\r\n<script>alert(1)</script>\r\n--b--\r\n",
        encode(file)
    )
}

#[tokio::test]
async fn nothing_in_a_reply_becomes_part_of_a_page() {
    let (folder, app, mut db) = window();
    let case = with_case(&mut db, folder.path(), shop());
    take_in(&mut db, folder.path(), case, &mail("../../\"><script>\r\nX: y.html"));
    for page in ["/cases/replies/".to_owned(), format!("/cases/{case}/"), "/".to_owned()] {
        let answer = get(&app, &page).await;
        assert!(answer.headers()["content-security-policy"].to_str().unwrap().contains("default-src 'none'"));
        let page = text(answer).await;
        assert!(!page.contains("<script>alert") && !page.contains("<img src=x"), "{page}");
    }
    for id in 1..=2 {
        let file = get(&app, &format!("/cases/attachments/{id}/")).await;
        assert_eq!(file.status(), StatusCode::OK);
        assert_eq!(file.headers()["content-type"], "application/octet-stream");
        assert_eq!(file.headers()["x-content-type-options"], "nosniff");
        assert!(file.headers()["content-disposition"].to_str().unwrap().starts_with("attachment"));
        assert!(!file.headers().contains_key("x"));
    }
}

#[tokio::test]
async fn the_ending_of_a_file_cannot_be_disguised() {
    let (folder, app, mut db) = window();
    let case = with_case(&mut db, folder.path(), shop());
    take_in(&mut db, folder.path(), case, &mail("Auskunft\u{202e}fdp.exe")); // reads "Auskunftexe.pdf"
    assert!(!text(get(&app, &format!("/cases/{case}/")).await).await.contains('\u{202e}'));
    let name = get(&app, "/cases/attachments/2/").await.headers()["content-disposition"].to_str().unwrap().to_owned();
    assert!(!name.contains("%E2%80%AE"), "{name}");
}
