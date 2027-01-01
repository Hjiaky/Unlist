// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What every request has to pass, through the same function the network calls.

use std::sync::Arc;

use axum::{
    body::Body,
    extract::State,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;
use unlist::{
    db,
    web::{App, Mode, respond, session::Sessions},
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
        let app = App { mode, data: folder.path().to_owned(), sessions: Sessions::default() };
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
        assert!(text(answer).await.contains("role=\"alert\""), "{bad}");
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
