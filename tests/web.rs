// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What every request has to pass, through the same function the network calls.

use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::Arc,
};

use axum::{
    body::Body,
    extract::State,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;
use unlist::{
    db,
    web::{App, Mode, respond},
};

const HOST: &str = "127.0.0.1:4711";

struct Site {
    app: Arc<App>,
    _folder: tempfile::TempDir,
}

impl Site {
    fn new(mode: Mode) -> Self {
        let folder = tempfile::tempdir().unwrap();
        db::open(&folder.path().join(db::FILE)).unwrap();
        let app = App::new(mode, folder.path().to_owned());
        Self { app: Arc::new(app), _folder: folder }
    }

    fn window() -> Self {
        Self::new(Mode::App { host: HOST.into() })
    }

    fn server() -> Self {
        Self::new(Mode::Server { origin: None })
    }

    async fn send(&self, method: Method, path: &str, headers: &[(&str, &str)], body: &str) -> Response {
        let mut request = Request::builder().method(method).uri(path).header(header::HOST, HOST);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        respond(State(self.app.clone()), request.body(Body::from(body.to_owned())).unwrap()).await
    }

    async fn get(&self, path: &str, cookie: &str) -> Response {
        self.send(Method::GET, path, &[("cookie", cookie)], "").await
    }

    async fn post(&self, path: &str, cookie: &str, body: &str) -> Response {
        let origin = format!("http://{HOST}");
        let form = ("content-type", "application/x-www-form-urlencoded");
        self.send(Method::POST, path, &[("cookie", cookie), ("origin", &origin), form], body).await
    }
}

fn cookie(response: &Response) -> String {
    let text = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(text.contains("HttpOnly") && text.contains("SameSite=Strict"), "{text}");
    text.split(';').next().unwrap().to_owned()
}

async fn text(response: Response) -> String {
    String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

#[tokio::test]
async fn the_window_gets_in_and_nobody_else() {
    let site = Site::window();
    let key = site.app.sessions.one_time_key();
    assert_eq!(site.get("/", "").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(site.get("/open/0000/", "").await.status(), StatusCode::FORBIDDEN);
    let first = site.get(&format!("/open/{key}/"), "").await;
    assert_eq!(first.status(), StatusCode::SEE_OTHER);
    let cookie = cookie(&first);
    let page = site.get("/", &cookie).await;
    assert_eq!(page.status(), StatusCode::OK);
    let policy = page.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(policy.starts_with("default-src 'none'") && !policy.contains("unsafe"));
    assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store");
    // The address worked once, and the server's pages do not exist here.
    assert_eq!(site.get(&format!("/open/{key}/"), "").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(site.get("/login/", "").await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_website_cannot_reach_unlist() {
    let site = Site::window();
    let cookie = format!("unlist_session={}", site.app.sessions.start());
    let wrong_host = [("cookie", cookie.as_str()), ("host", "evil.example")];
    let mut request = Request::builder().uri("/").header(header::HOST, "evil.example");
    for (name, value) in &wrong_host[..1] {
        request = request.header(*name, *value);
    }
    let answer = respond(State(site.app.clone()), request.body(Body::empty()).unwrap()).await;
    assert_eq!(answer.status(), StatusCode::MISDIRECTED_REQUEST);
    for origin in ["https://evil.example", "null", ""] {
        let answer = site.send(Method::POST, "/", &[("cookie", &cookie), ("origin", origin)], "").await;
        assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{origin:?}");
    }
}

#[tokio::test]
async fn a_server_is_set_up_with_the_key_from_its_log_and_then_asks_for_the_password() {
    let site = Site::server();
    let key = site.app.sessions.one_time_key();
    assert_eq!(site.get("/", "").await.headers()[header::LOCATION], "/login/");
    assert!(text(site.get("/login/", "").await).await.contains("server's log"));
    assert_eq!(site.get("/setup/0000/", "").await.status(), StatusCode::NOT_FOUND);
    let address = format!("/setup/{key}/");
    let form = |password: &str| format!("username=jana&password={password}&again={password}");
    for bad in ["short", "aaaaaaaaaaaaaaaa", "jana+jana+jana+1"] {
        let answer = site.post(&address, "", &form(bad)).await;
        assert_eq!(answer.status(), StatusCode::OK);
        assert!(text(answer).await.contains("errorlist"), "{bad}");
    }
    let done = site.post(&address, "", &form("vier+blaue+Stifte")).await;
    assert_eq!(done.status(), StatusCode::SEE_OTHER);
    assert_eq!(site.get("/", &cookie(&done)).await.status(), StatusCode::OK);
    assert_eq!(site.get(&address, "").await.status(), StatusCode::NOT_FOUND);

    assert!(text(site.post("/login/", "", "username=jana&password=wrong").await).await.contains("is wrong"));
    let inside = site.post("/login/", "", "username=jana&password=vier+blaue+Stifte").await;
    assert_eq!(inside.status(), StatusCode::SEE_OTHER);
    for _ in 0..5 {
        site.post("/login/", "", "username=jana&password=wrong").await;
    }
    let blocked = site.post("/login/", "", "username=jana&password=vier+blaue+Stifte").await;
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn nobody_outside_can_fill_the_disk() {
    let site = Site::server();
    let form = "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a\"\r\n\r\nhello\r\n--b--\r\n";
    let origin = format!("http://{HOST}");
    let headers = [("origin", origin.as_str()), ("content-type", "multipart/form-data; boundary=b")];
    let answer = site.send(Method::POST, "/login/", &headers, form).await;
    assert_eq!(answer.status(), StatusCode::BAD_REQUEST);
    assert!(!site.app.data.join(unlist::web::forms::INCOMING).exists());
    let long = "a".repeat(2 * 1024 * 1024);
    assert_eq!(site.post("/login/", "", &long).await.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_subject_is_added_agrees_and_is_forgotten() {
    let site = Site::window();
    let me = format!("unlist_session={}", site.app.sessions.start());
    let rows = |query: &str| -> i64 {
        db::connect(&site.app.data.join(db::FILE)).unwrap().query_row(query, [], |row| row.get(0)).unwrap()
    };
    assert!(text(site.get("/subjects/add/", &me).await).await.contains("Add your first Subject"));
    let wrong = "name=%3Cb%3EJana&country=XX&email=jana&year_of_birth=1800";
    let answer = text(site.post("/subjects/add/", &me, wrong).await).await;
    assert_eq!(answer.matches("errorlist").count(), 3);
    assert!(answer.contains("&lt;b&gt;Jana") && !answer.contains("<b>Jana"));
    let right = "name=Jana&country=DE&email=jana%40example.org&year_of_birth=&parental_responsibility=";
    let answer = site.post("/subjects/add/", &me, right).await;
    assert_eq!(answer.headers()[header::LOCATION], "/subjects/1/consent/");
    assert!(text(site.get("/subjects/1/consent/", &me).await).await.contains("Jana knows this and agrees"));
    assert!(text(site.post("/subjects/1/consent/", &me, "given_by=subject").await).await.contains("errorlist"));
    for _ in 0..2 {
        let answer = site.post("/subjects/1/consent/", &me, "given_by=subject&confirm=on").await;
        assert_eq!(answer.headers()[header::LOCATION], "/mail/subjects/1/import/");
    }
    assert_eq!(rows("SELECT count(*) FROM subjects_consent"), 1);
    assert!(
        text(site.post("/subjects/1/mailboxes/add/", &me, "email=JANA%40example.org").await).await.contains("already")
    );
    site.post("/subjects/1/details/add/", &me, "kind=customer_number&value=4711").await;
    assert_eq!(site.post("/subjects/9/details/1/remove/", &me, "").await.status(), StatusCode::NOT_FOUND);
    assert!(text(site.get("/subjects/", &me).await).await.contains("consent recorded"));
    site.post("/subjects/1/consent/withdraw/", &me, "").await;
    assert!(text(site.get("/subjects/", &me).await).await.contains("no consent"));

    let files = site.app.data.join("attachments/1/7");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("reply.eml"), "secret").unwrap();
    assert_eq!(site.post("/subjects/1/delete/", &me, "").await.headers()[header::LOCATION], "/subjects/");
    assert!(text(site.get("/subjects/", &me).await).await.contains("Jana is deleted."));
    assert!(!site.app.data.join("attachments/1").exists());
    for table in ["subjects_subject", "subjects_mailbox", "subjects_consent", "subjects_identifyingdetail"] {
        assert_eq!(rows(&format!("SELECT count(*) FROM {table}")), 0, "{table}");
    }
}

#[tokio::test]
async fn a_backup_goes_out_and_into_another_unlist() {
    let site = Site::window();
    let me = format!("unlist_session={}", site.app.sessions.start());
    site.post("/subjects/add/", &me, "name=J%C3%A4na&country=DE&email=jana%40example.org").await;
    let answer = site.post("/backup/download/", &me, "").await;
    assert_eq!(answer.headers()[header::CONTENT_TYPE], "application/gzip");
    let archive = answer.into_body().collect().await.unwrap().to_bytes();
    assert!(text(site.get("/backup/", &me).await).await.contains("this one holds data"));

    let other = Site::window();
    let me = format!("unlist_session={}", other.app.sessions.start());
    assert!(text(other.get("/backup/", &me).await).await.contains("name=\"archive\""));
    let send = async |content: &[u8]| {
        let start = b"--b\r\nContent-Disposition: form-data; name=\"archive\"; filename=\"b.tar.gz\"\r\n\r\n";
        let body = [&start[..], content, b"\r\n--b--\r\n"].concat();
        let request = Request::builder().method(Method::POST).uri("/backup/restore/").header(header::HOST, HOST);
        let request = request.header("origin", format!("http://{HOST}")).header("cookie", &me);
        let request = request.header("content-type", "multipart/form-data; boundary=b").body(Body::from(body)).unwrap();
        respond(State(other.app.clone()), request).await
    };
    assert_eq!(send(b"not an archive").await.headers()[header::LOCATION], "/backup/");
    assert!(text(other.get("/subjects/", &me).await).await.contains("No Subjects yet"));
    assert_eq!(send(&archive).await.headers()[header::LOCATION], "/");
    assert!(text(other.get("/subjects/", &me).await).await.contains("Jäna"));
    let left = std::fs::read_dir(other.app.data.join(unlist::web::forms::INCOMING)).unwrap().count();
    assert_eq!(left, 0, "an upload stayed behind");
}

#[tokio::test]
async fn a_browser_that_is_used_stays_logged_in() {
    let site = Site::server();
    let key = format!("unlist_session={}", site.app.sessions.start());
    let page = site.get("/subjects/", &key).await;
    assert_eq!((page.status(), cookie(&page)), (StatusCode::OK, key.clone()));
    let out = site.post("/logout/", &key, "").await;
    assert_eq!((out.headers().get_all(header::SET_COOKIE).iter().count(), cookie(&out)), (1, "unlist_session=".into()));
    // The window needs no new one: its login ends with the program.
    let site = Site::window();
    let page = site.get("/subjects/", &format!("unlist_session={}", site.app.sessions.start())).await;
    assert!(page.status() == StatusCode::OK && !page.headers().contains_key(header::SET_COOKIE));
}

/// As after a first start on a full disk.
#[test]
fn an_empty_key_file_is_made_anew() {
    let folder = tempfile::tempdir().unwrap();
    let key = folder.path().join("unlist.key");
    std::fs::write(&key, "").unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_unlist"))
        .arg("serve")
        .envs([("UNLIST_DATA_DIR", folder.path().join("data")), ("UNLIST_KEY_FILE", key.clone())])
        .env("UNLIST_PORT", "0")
        .env_remove("UNLIST_KEY")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = BufReader::new(server.stderr.take().unwrap()).lines().map_while(Result::ok);
    let made = said.next().unwrap();
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(made.contains("made a new key") && std::fs::read(&key).unwrap().len() == 64, "{made}");
}
