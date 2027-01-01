// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Changes made on the pages about Organizations, lists and breaches, and the legal notices,
//! as requests on a copy of the example household. What the pages say is in tests/pages.rs.

use std::{fs, path::Path, sync::Arc};

use axum::{
    body::Body,
    extract::State,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;
use unlist::{
    VERSION, db,
    web::{App, Mode, forms::encode, respond},
};

const HOST: &str = "127.0.0.1:4711";

struct Site {
    app: Arc<App>,
    cookie: String,
    _folder: tempfile::TempDir,
}

impl Site {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::copy(Path::new("tests/golden/household.sqlite3"), folder.path().join(db::FILE)).unwrap();
        db::open(&folder.path().join(db::FILE)).unwrap(); // brings it up to this version
        let app = Arc::new(App::new(Mode::Server { origin: None }, folder.path().to_owned()));
        let cookie = format!("unlist_session={}", app.sessions.start());
        Self { app, cookie, _folder: folder }
    }

    async fn send(&self, method: Method, path: &str, cookie: &str, body: &str) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, HOST)
            .header("cookie", cookie)
            .header("origin", format!("http://{HOST}"))
            .header("content-type", "application/x-www-form-urlencoded");
        respond(State(self.app.clone()), request.body(Body::from(body.to_owned())).unwrap()).await
    }

    async fn get(&self, path: &str) -> String {
        let response = self.send(Method::GET, path, &self.cookie, "").await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        text(response).await
    }

    /// Send a form and give the page it leads to.
    async fn post(&self, path: &str, body: &str) -> String {
        let response = self.send(Method::POST, path, &self.cookie, body).await;
        if response.status() == StatusCode::OK {
            return text(response).await;
        }
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        let to = response.headers()[header::LOCATION].to_str().unwrap().to_owned();
        self.get(&to).await
    }

    fn one(&self, query: &str) -> String {
        let db = db::connect(&self.app.data.join(db::FILE)).unwrap();
        db.query_row(&format!("SELECT CAST(({query}) AS TEXT)"), [], |row| row.get::<_, Option<String>>(0))
            .unwrap()
            .unwrap_or_default()
    }

    fn email(&self, slug: &str) -> String {
        self.one(&format!("SELECT email FROM organizations_organization WHERE slug = '{slug}'"))
    }

    fn overrides(&self) -> String {
        self.one("SELECT COUNT(*) FROM organizations_localoverride")
    }
}

async fn text(response: Response) -> String {
    String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

#[tokio::test]
async fn pages_need_a_login_and_the_legal_notices_do_not() {
    let site = Site::new();
    for path in ["/organizations/", "/organizations/o/acme/", "/organizations/lists/", "/organizations/pending/"]
        .into_iter()
        .chain(["/breaches/", "/breaches/subjects/1/", "/breaches/assign/", "/breaches/assign/Spam/"])
    {
        let response = site.send(Method::GET, path, "", "").await;
        assert_eq!(response.headers()[header::LOCATION], "/login/", "{path}");
    }
    let response = site.send(Method::POST, "/breaches/update/", "", "").await;
    assert_eq!(response.headers()[header::LOCATION], "/login/");
    let about = text(site.send(Method::GET, "/about/", "", "").await).await;
    let source = format!("href=\"https://github.com/Hjiaky/Unlist/tree/v{VERSION}\"");
    for wanted in ["Copyright (C) 2026 The Unlist contributors", "WITHOUT ANY WARRANTY", "UNLIST_SOURCE_URL", &source] {
        assert!(about.contains(wanted), "{wanted}");
    }
    assert!(!about.contains("class=\"sidebar\""));
    for (path, wanted) in [("/about/licence/", "GNU AFFERO GENERAL PUBLIC LICENSE"), ("/about/notices/", "- rusqlite ")]
    {
        let response = site.send(Method::GET, path, "", "").await;
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/plain; charset=utf-8");
        assert!(text(response).await.contains(wanted), "{path}");
    }
}

#[tokio::test]
async fn an_address_entered_is_the_one_written_to() {
    let site = Site::new();
    // A gone Organization cannot be given a contact. (First: a recompute forgets this one.)
    let before = site.overrides();
    let gone = site.post("/organizations/o/defunct/override/", "field=email&value=a%40b.example").await;
    assert!(gone.contains("no longer exists") && site.overrides() == before);

    let add = "/organizations/o/twice/override/";
    let page = site.post(add, "field=email&value=dpo%40twice.example").await;
    assert!(page.contains("Unlist writes to Twice Ltd at dpo@twice.example"));
    assert_eq!(site.email("twice"), "dpo@twice.example");
    assert!(!site.post(add, "field=email&value=").await.contains("Unlist writes to Twice Ltd at"));
    let id = site.one("SELECT id FROM organizations_localoverride WHERE field = 'email'");
    let page = site.post(&format!("/organizations/o/twice/override/{id}/delete/"), "").await;
    assert!(page.contains("Local override for email removed."));
    assert_eq!(site.email("twice"), "privacy@twice.example");

    let before = site.overrides();
    for wrong in ["field=email&value=not-an-email", "field=domains&value=gmail.com", "field=nonsense&value=x"] {
        assert!(site.post(add, wrong).await.contains("class=\"error\""), "{wrong}");
    }
    assert_eq!(site.overrides(), before);
    let id = site.one("SELECT id FROM organizations_localoverride LIMIT 1");
    let other =
        site.send(Method::POST, &format!("/organizations/o/acme/override/{id}/delete/"), &site.cookie, "").await;
    assert_eq!(other.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn lists_are_moved_switched_added_and_removed() {
    let site = Site::new();
    let id = |name: &str| site.one(&format!("SELECT id FROM organizations_organizationlist WHERE name = '{name}'"));
    let (high, low) = (id("High"), id("Low"));
    site.post(&format!("/organizations/lists/{low}/move/"), "direction=up").await;
    assert_eq!(site.email("twice"), "other@twice.example");
    site.post(&format!("/organizations/lists/{low}/toggle/"), "").await;
    assert_eq!(site.email("twice"), "privacy@twice.example");
    assert!(site.post(&format!("/organizations/lists/{high}/remove/"), "").await.contains("Removed High."));
    assert_eq!(id("High"), "");

    let add = "/organizations/lists/add/";
    assert!(site.post(add, "url=file%3A%2F%2F%2Fetc%2Fpasswd").await.contains("Enter an http or https address."));
    // Nothing answers on this port, so the fetch fails at once, with or without a network.
    let url = format!("url={}", encode("http://127.0.0.1:1/list.json"));
    assert!(site.post(add, &url).await.contains("Added, but it could not be loaded"));
    assert!(site.post(add, &url).await.contains("already subscribed"));
    for gone in ["/organizations/lists/999/remove/", "/organizations/lists/999/toggle/"] {
        let response = site.send(Method::POST, gone, &site.cookie, "").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    // Only the button fetches.
    let response = site.send(Method::GET, "/organizations/lists/update/", &site.cookie, "").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_contact_change_is_accepted_or_refused() {
    let site = Site::new();
    let broker = "SELECT p.id FROM organizations_pendingcontactchange p \
        JOIN organizations_organization o ON o.id = p.organization_id WHERE o.slug = 'databroker'";
    let id = site.one(broker);
    let page = site.post(&format!("/organizations/pending/{id}/"), "decision=accept").await;
    assert!(page.contains("New contact for Data Broker GmbH accepted."));
    assert_eq!(site.email("databroker"), "new@broker.example");
    let id = site.one("SELECT id FROM organizations_pendingcontactchange");
    let page = site.post(&format!("/organizations/pending/{id}/"), "decision=reject").await;
    assert!(page.contains("Kept the old contact for ACME Ltd as a local override."));
    assert!(page.contains("Nothing to review."));
    let response = site.send(Method::POST, &format!("/organizations/pending/{id}/"), &site.cookie, "").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_long_list_of_organizations_has_pages() {
    let site = Site::new();
    let db = db::connect(&site.app.data.join(db::FILE)).unwrap();
    db.execute_batch(
        "CREATE TEMP TABLE copy AS SELECT * FROM organizations_organization WHERE slug = 'acme';
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 60)
         INSERT INTO organizations_organization SELECT 1000 + i, 'more-' || i, 'More ' || i, runs, domains, email,
             address, webform, phone, web, preferred_channel, required_elements, needs_id_document, request_language,
             comments, notes, relevant_countries, supervisory_authority, categories, broker, recheck_default,
             last_checked, quality, sources, field_sources, conflicts, aliases, obsolete, redirect_to, listed,
             updated_at, recognises_by FROM copy, n;",
    )
    .unwrap();
    assert!(site.get("/organizations/").await.contains("page=2"));
    let last = site.get("/organizations/?page=2").await;
    assert!(last.contains("Page 2 of 2") && last.contains("page=1"));
    for (asked, shown) in [("99", "Page 2 of 2"), ("0", "Page 2 of 2"), ("x", "Page 1 of 2")] {
        assert!(site.get(&format!("/organizations/?page={asked}")).await.contains(shown), "{asked}");
    }
}

#[tokio::test]
async fn a_breach_is_assigned_by_hand() {
    let site = Site::new();
    let assigned = || site.one("SELECT COUNT(*) FROM breaches_breachassignment");
    let page = site.post("/breaches/assign/Spam/", "organization=acme").await;
    assert!(page.contains("are never matched") && assigned() == "1");
    assert!(site.post("/breaches/assign/Broker/", "organization=defunct").await.contains("Choose an Organization."));
    let page = site.post("/breaches/assign/Broker/", "organization=acme").await;
    assert!(page.contains("Broker Leak is now assigned to ACME Ltd.") && assigned() == "2");
    assert!(site.get("/breaches/assign/Broker/?q=acme.example").await.contains("value=\"acme\""));
    assert!(site.post("/breaches/assign/Broker/remove/", "").await.contains("Assignment removed."));
    assert_eq!(assigned(), "1");
    let response = site.send(Method::GET, "/breaches/assign/None/", &site.cookie, "").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // A description from the catalogue is text, never markup.
    let page = site.get("/breaches/subjects/1/").await;
    assert!(page.contains("In 2021 they lost") && !page.contains("x.example"));
    let response = site.send(Method::GET, "/breaches/update/", &site.cookie, "").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
