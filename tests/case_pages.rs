// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! "Needs you", a Subject's page, the Cases and what can be done there, as requests.
//! What the pages say word for word is in tests/pages.rs.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use axum::{
    body::Body,
    extract::State,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;
use jiff::{
    ToSpan,
    civil::{Date, date},
};
use rusqlite::{
    Connection,
    trace::{TraceEvent, TraceEventCodes},
};
use serde_json::json;
use unlist::{
    cases::{self, Answer, change, record_outcome, sending},
    db,
    i18n::today,
    lifecycle::Action,
    model::{Case, Draft, Organization, Record, Subject},
    subjects,
    web::{
        App, Ctx, Mode,
        forms::{Form, INCOMING, encode},
        respond, routes,
    },
};

const HOST: &str = "127.0.0.1:4711";
/// A Monday in the past: nothing can be marked sent in the future.
const DAY0: Date = date(2025, 3, 3);

/// A server with an empty household that Alex, who agreed, is part of.
struct Site {
    app: Arc<App>,
    cookie: String,
    folder: tempfile::TempDir,
}

/// A page as it was answered.
struct Seen {
    status: StatusCode,
    to: String,
    html: String,
}

impl Site {
    fn new() -> Self {
        let site = Self::empty();
        site.subject("Alex Example", "alex@example.org");
        site
    }

    fn empty() -> Self {
        let folder = tempfile::tempdir().unwrap();
        drop(db::open(&folder.path().join(db::FILE)).unwrap());
        let app = Arc::new(App::new(Mode::Server { origin: None }, folder.path().to_owned()));
        let cookie = format!("unlist_session={}", app.sessions.start());
        Self { app, cookie, folder }
    }

    /// The example household of the Python build's tests; see tools/golden/pages.py.
    fn household() -> Self {
        let site = Self::empty();
        fs::copy("tests/golden/household.sqlite3", site.folder.path().join(db::FILE)).unwrap();
        db::open(&site.folder.path().join(db::FILE)).unwrap(); // brings it up to this version
        site
    }

    fn data(&self) -> &Path {
        self.folder.path()
    }

    fn db(&self) -> Connection {
        db::connect(&self.data().join(db::FILE)).unwrap()
    }

    fn one(&self, query: &str) -> String {
        let text = |row: &rusqlite::Row| row.get::<_, Option<String>>(0);
        self.db().query_row(&format!("SELECT CAST(({query}) AS TEXT)"), [], text).unwrap().unwrap_or_default()
    }

    fn run(&self, statement: &str) {
        self.db().execute_batch(statement).unwrap();
    }

    fn subject(&self, name: &str, email: &str) -> i64 {
        let mut db = self.db();
        let id = subjects::add(&mut db, name, "DE", email, None, "").unwrap();
        let subject = Subject::get(&db, id).unwrap();
        subjects::record_consent(&mut db, &subject, "subject").unwrap();
        id
    }

    fn organization(&self, slug: &str, name: &str, more: impl FnOnce(&mut Organization)) -> i64 {
        let mut new = Organization::blank(slug, name);
        new.email = format!("privacy@{slug}.example");
        new.relevant_countries = json!(["de"]);
        new.request_language = "en".to_owned();
        more(&mut new);
        new.save(&self.db()).unwrap();
        new.id
    }

    fn open(&self, subject: i64, organization: i64, removal: bool) -> i64 {
        change(&mut self.db(), |db| cases::open_case(db, self.data(), subject, organization, removal, DAY0)).unwrap().id
    }

    /// Alex's Case at ACME, whose Access Request waits for approval.
    fn acme(&self) -> i64 {
        self.open(1, self.organization("acme", "ACME Ltd", |_| {}), false)
    }

    /// The same, sent on the first day.
    fn acme_sent(&self) -> i64 {
        let case = self.acme();
        self.sent(case, DAY0);
        case
    }

    fn approved(&self, case: i64, on: Date) -> Draft {
        let mut db = self.db();
        let draft = cases::pending_draft(&db, case).unwrap().unwrap();
        let seen = sending::fingerprint(&db, &draft).unwrap();
        sending::approve(&mut db, draft.id, &seen, on, |_, _| panic!("sent by Unlist")).unwrap()
    }

    fn sent(&self, case: i64, on: Date) {
        let draft = self.approved(case, on);
        change(&mut self.db(), |db| sending::mark_sent(db, draft.id, on)).unwrap();
    }

    fn answered(&self, case: i64, outcome: Action, on: Date, confirmed: bool) {
        let answer = Answer { suppression_confirmed: confirmed, ..Answer::default() };
        change(&mut self.db(), |db| record_outcome(db, case, outcome, on, &answer)).unwrap();
    }

    fn case(&self, case: i64) -> Case {
        Case::get(&self.db(), case).unwrap()
    }

    fn state(&self, case: i64) -> &'static str {
        self.case(case).state.as_str()
    }

    fn pending(&self, case: i64) -> Option<Draft> {
        cases::pending_draft(&self.db(), case).unwrap()
    }

    fn seen(&self, draft: &Draft) -> String {
        sending::fingerprint(&self.db(), draft).unwrap()
    }

    async fn send(&self, method: Method, path: &str, more: &[(&str, &str)], body: impl Into<Body>) -> Response {
        let mut request = Request::builder().method(method).uri(path).header(header::HOST, HOST);
        request = request.header("origin", format!("http://{HOST}"));
        for (name, value) in more {
            request = request.header(*name, *value);
        }
        respond(State(self.app.clone()), request.body(body.into()).unwrap()).await
    }

    async fn get(&self, path: &str) -> String {
        let seen = self.look(path).await;
        assert_eq!(seen.status, StatusCode::OK, "{path}");
        seen.html
    }

    async fn look(&self, path: &str) -> Seen {
        see(self.send(Method::GET, path, &[("cookie", &self.cookie)], "").await).await
    }

    async fn post(&self, path: &str, body: &str) -> Seen {
        let form = ("content-type", "application/x-www-form-urlencoded");
        see(self.send(Method::POST, path, &[("cookie", &self.cookie), form], body.to_owned()).await).await
    }

    /// Send a form and give the page it leads to.
    async fn follow(&self, path: &str, body: &str) -> String {
        let seen = self.post(path, body).await;
        assert_eq!(seen.status, StatusCode::SEE_OTHER, "{path}: {}", seen.html);
        self.get(seen.to.split('#').next().unwrap()).await
    }

    async fn upload(&self, path: &str, fields: &[(&str, &str)], file: (&str, &str, &[u8])) -> Seen {
        let mut body = Vec::new();
        for (name, value) in fields {
            let part = format!("--b\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n");
            body.extend(part.bytes());
        }
        let (field, name, content) = file;
        let head = format!(
            "--b\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{name}\"\r\n\
             Content-Type: message/rfc822\r\n\r\n"
        );
        body.extend([head.as_bytes(), content, b"\r\n--b--\r\n"].concat());
        let form = ("content-type", "multipart/form-data; boundary=b");
        see(self.send(Method::POST, path, &[("cookie", &self.cookie), form], body).await).await
    }

    /// Every file below the folder of attachments, and uploads that stayed behind.
    fn files(&self) -> Vec<PathBuf> {
        fn walk(folder: &Path, found: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                if entry.path().is_dir() { walk(&entry.path(), found) } else { found.push(entry.path()) }
            }
        }
        let mut found = Vec::new();
        walk(&self.data().join("attachments"), &mut found);
        walk(&self.data().join(INCOMING), &mut found);
        found
    }
}

async fn see(response: Response) -> Seen {
    let to = response.headers().get(header::LOCATION).map_or("", |to| to.to_str().unwrap()).to_owned();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    // Templates escape more than they have to; what matters is <, > and ".
    let html = String::from_utf8_lossy(&bytes).replace("&#x2f;", "/").replace("&#x27;", "'");
    Seen { status, to, html }
}

/// Every part is in the page, in this order.
#[track_caller]
fn has(page: &str, parts: &[&str]) {
    let mut at = 0;
    for part in parts {
        at += page[at..].find(part).unwrap_or_else(|| panic!("{part:?} is not there (or too early): {page}"));
    }
}

#[track_caller]
fn has_not(page: &str, part: &str) {
    assert!(!page.contains(part), "{part:?} is there: {page}");
}

fn days(n: i64) -> Date {
    DAY0 + n.days()
}

// --- Every page ----------------------------------------------------------------------------------

#[tokio::test]
async fn pages_need_a_login_and_load_nothing_from_elsewhere() {
    let site = Site::household();
    for path in [
        "/",
        "/?view=board",
        "/subjects/1/",
        "/cases/",
        "/cases/new/?q=acme",
        "/cases/2/",
        "/cases/3/outcome/",
        "/cases/2/details/",
        "/cases/2/send-id/",
        "/cases/2/authority-letter/",
        "/cases/authority-letters/22/",
        "/cases/replies/",
        "/cases/drafts/1/edit/",
        "/cases/drafts/5/letter/",
    ] {
        let outside = site.send(Method::GET, path, &[], "").await;
        assert_eq!(outside.headers()[header::LOCATION], "/login/", "{path}");
        let page = site.get(path).await;
        let page = page.split("<footer").next().unwrap(); // its link to the source may be followed
        for bad in ["style=\"", "<script>", "src=\"http", "href=\"http", "action=\"http", "=\"//"] {
            has_not(page, bad);
        }
    }
    for path in ["/approve/", "/sent/", "/cases/1/action/stop/", "/cases/drafts/1/approve/"] {
        assert_eq!(site.look(path).await.status, StatusCode::NOT_FOUND, "{path} takes only a form");
    }
}

#[tokio::test]
async fn what_is_not_there_is_not_found_and_odd_numbers_break_nothing() {
    let site = Site::household();
    for path in [
        "/subjects/99/",
        "/cases/99/",
        "/cases/x/",
        "/cases/99999999999999999999/",
        "/cases/99/outcome/",
        "/cases/drafts/99/edit/",
        "/cases/drafts/1/eml/", // not approved
        "/cases/drafts/1/letter/",
        "/cases/attachments/1/", // its file is missing
        "/cases/attachments/99/",
        "/cases/authority-letters/1/", // another kind of event
    ] {
        assert_eq!(site.look(path).await.status, StatusCode::NOT_FOUND, "{path}");
    }
    for path in ["/cases/99/take-back/", "/cases/99/action/stop/", "/cases/99/recheck/", "/cases/1/action/send_id/"] {
        assert_eq!(site.post(path, "").await.status, StatusCode::NOT_FOUND, "{path}");
    }
    for path in [
        "/cases/?subject=x&state=x&result=x&broker=x&order=x",
        "/cases/?subject=-99999999999999999999&organization=%C2%B2&q=%25%27%22",
        "/cases/?organization=99999999999999999999",
        "/cases/new/?subject=%00&q=%5C",
        "/subjects/1/?tab=%00&view=x",
        "/?view=%3Cb%3E",
    ] {
        site.get(path).await;
    }
    site.follow("/approve/", "draft=x&draft=99999999999999999999").await;
    site.follow("/cases/drafts/5/sent/", "sent_on=2025-02-30").await;
    site.follow("/cases/drafts/5/sent/", "sent_on=99999-01-01").await;
    site.follow("/cases/2/recheck/", "recheck_override=99999999999999999999").await;
}

// --- Needs you -----------------------------------------------------------------------------------

#[tokio::test]
async fn needs_you_lists_what_waits() {
    let site = Site::household();
    let page = site.get("/?view=table").await;
    has(
        &page,
        &[
            "Drafts to approve",
            "privacy@acme.example",
            "email, by hand",
            "Approved, still to send",
            "mailto:",
            "Replies to confirm",
            "Who is this?",
            "Overdue, bounced or stuck",
            "could not be drafted",
            "Quiet AG",
            "For the Subject to decide",
            "Refuser SA",
            "Contact changes to review",
            "1 Organization to look at",
        ],
    );
    has_not(&page, "Nothing needs you right now");

    let site = Site::new();
    site.run("INSERT INTO mail_importrun VALUES (1, 'mbox', '', '2027-01-01T12:00:00Z', '2027-01-01T12:00:00Z', 0, 0, 0, 0, 0, 0, 0, '', NULL, 1)");
    let page = site.get("/").await;
    has(&page, &["Nothing needs you right now."]);
    has_not(&page, "First steps");
}

#[tokio::test]
async fn the_first_steps_lead_to_the_mail() {
    let site = Site::empty();
    has(&site.get("/").await, &["First steps", "Add your first Subject"]);
    site.post("/subjects/add/", "name=Robin&country=DE&email=robin%40example.org").await;
    has(&site.get("/").await, &["Robin is added.", "/subjects/1/consent/", "Record Robin"]);
    site.post("/subjects/1/consent/", "given_by=subject&confirm=on").await;
    has(&site.get("/").await, &["Consent is recorded.", "/mail/subjects/1/import/", "Import their mail"]);
}

#[tokio::test]
async fn several_are_approved_after_a_page_with_every_recipient() {
    let site = Site::household();
    let second = site.open(2, 4, false); // Sam, at the Broker
    let drafts = [site.pending(1).unwrap(), site.pending(second).unwrap()];
    let ticked = format!("draft={}&draft={}", drafts[0].id, drafts[1].id);
    let page = site.post("/approve/", &ticked).await;
    assert_eq!(page.status, StatusCode::OK);
    let mut form = String::from("confirm=yes");
    for draft in &drafts {
        // What it shows is what it asks to approve.
        has(&page.html, &[&format!("name=\"draft\" value=\"{}\"", draft.id), &site.seen(draft), &draft.recipient]);
        form += &format!("&draft={0}&seen-{0}={1}", draft.id, site.seen(draft));
    }
    has(&page.html, &["Approve all 2"]);
    assert!(drafts.iter().all(|draft| Draft::get(&site.db(), draft.id).unwrap().approved_at.is_none()));

    let done = site.post("/approve/", &form).await;
    assert_eq!(done.to, "/#h-send");
    has(&site.get("/").await, &["2 letters are approved, but not sent yet"]);
    let again = site.follow("/approve/", &form).await; // loaded again: nothing happens twice
    assert_eq!(again.matches("): not approved.").count(), 2);
    assert_eq!(site.one("SELECT count(*) FROM cases_caseevent WHERE kind = 'approved'"), "8");
}

#[tokio::test]
async fn a_batch_approves_only_what_was_on_screen() {
    let site = Site::household();
    let draft = site.pending(1).unwrap();
    for seen in ["", "&seen-1=", "&seen-1=0000", "&seen-5=0000"] {
        let page = site.follow("/approve/", &format!("confirm=yes&draft=1{seen}")).await;
        has(&page, &["ACME Ltd (U-3XUL): not approved."]);
    }
    let form = format!("confirm=yes&draft=1&seen-1={}", site.seen(&draft));
    site.run("UPDATE cases_draft SET recipient = 'other@acme.example' WHERE id = 1");
    has(&site.follow("/approve/", &form).await, &["was changed after this page was loaded"]);
    site.run("UPDATE subjects_consent SET withdrawn_at = given_at WHERE subject_id = 1");
    let form = format!("confirm=yes&draft=1&seen-1={}", site.seen(&site.pending(1).unwrap()));
    has(&site.follow("/approve/", &form).await, &["no active consent"]);
    assert_eq!(site.pending(1).unwrap().status.as_str(), "awaiting_approval");
    has(&site.follow("/approve/", "").await, &["Tick the drafts to approve first."]);
}

#[tokio::test]
async fn all_drafts_of_one_subject_are_reviewed_together() {
    let site = Site::household();
    let theirs = site.pending(site.open(2, 4, false)).unwrap().id;
    has(&site.get("/").await, &["name=\"subject\" value=\"2\""]);
    let page = site.post("/approve/", "subject=2").await.html;
    has(&page, &[&format!("name=\"draft\" value=\"{theirs}\""), "for Sam Example"]);
    has_not(&page, "name=\"draft\" value=\"1\"");
    for nobody in ["99999", "x", "99999999999999999999"] {
        assert_eq!(site.post("/approve/", &format!("subject={nobody}")).await.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn letters_are_marked_as_sent_today() {
    let site = Site::household();
    has(&site.follow("/sent/", "draft=5&draft=1").await, &["U-3XUL (ACME Ltd): not marked.", "marked as sent today"]);
    assert_eq!(site.one("SELECT sent_on FROM cases_draft WHERE id = 5"), today().to_string());
    assert_eq!((site.state(5), site.state(1)), ("waiting", "awaiting_approval"));
    has(&site.follow("/sent/", "").await, &["Tick the letters you sent first."]);
}

#[tokio::test]
async fn the_board_is_remembered_by_the_browser() {
    let site = Site::household();
    let look = async |path: &str, view: &str| {
        let cookies = format!("{}; {view}", site.cookie);
        let answer = site.send(Method::GET, path, &[("cookie", &cookies)], "").await;
        let mut set = answer.headers().get_all(header::SET_COOKIE).iter().map(|cookie| cookie.to_str().unwrap());
        let set = set.find(|cookie| cookie.starts_with("unlist_view=")).map(str::to_owned);
        (see(answer).await.html.contains("class=\"board\""), set.unwrap_or_default())
    };
    assert_eq!(look("/", "").await, (false, String::new()));
    let (board, cookie) = look("/?view=board", "").await;
    assert!(board && cookie.contains("unlist_view=board") && cookie.contains("HttpOnly"), "{cookie}");
    for path in ["/", "/subjects/1/"] {
        assert_eq!(look(path, "unlist_view=board").await, (true, String::new()), "{path}");
        assert!(!look(path, "unlist_view=nonsense").await.0);
    }
    let (board, cookie) = look("/subjects/1/?view=table", "unlist_view=board").await;
    assert!(!board && cookie.contains("unlist_view=table"), "{cookie}");
}

#[tokio::test]
async fn the_board_has_a_column_for_each_state() {
    let site = Site::household();
    let page = site.get("/?view=board").await;
    let column = |key: &str| {
        page.split(&format!("id=\"col-{key}\"")).nth(1).unwrap().split("</section>").next().unwrap().to_owned()
    };
    has(&column("you"), &["ACME Ltd", "Data Broker GmbH", "A reply to confirm", "Quiet AG"]);
    has(&column("subject"), &["Refuser SA", "ACME Ltd"]);
    has(&column("found"), &["Found Shop", "/pursue/", "name=\"next\" value=\"home\""]);
    has(&column("waiting"), &["<ul>", "Empty"]);
    has(&column("done"), &["Nothing Held KG", "Removed Inc"]);

    let page = site.get("/subjects/1/?view=board&tab=done").await;
    has(&page, &["Removed Inc"]);
    has_not(&page, "ACME Ltd");
}

// --- A Subject's page ----------------------------------------------------------------------------

#[tokio::test]
async fn a_subjects_page() {
    let site = Site::household();
    let page = site.get("/subjects/1/?view=table").await;
    has(
        &page,
        &[
            "Import only",
            "Import new export",
            "<a href=\"/mail/subjects/1/discoveries/\"><b>6</b><span>Organizations</span>",
            "/discoveries/?broker=yes\"><b>1</b>",
            "<a href=\"/subjects/1/?tab=needs\"><b>2</b>",
            "<a href=\"/cases/?subject=1&amp;state=waiting\"><b>0</b>",
            "<a href=\"/subjects/1/?tab=done\"><b>2</b>",
            "Withdraw consent",
            "Identifying details",
        ],
    );
    let page = site.get("/subjects/1/?tab=needs").await;
    has(&page, &["ACME Ltd</a>"]);
    has_not(&page, "Refuser SA</a>");
    has(&site.get("/subjects/1/?tab=open").await, &["Refuser SA</a>"]);

    site.run("UPDATE subjects_mailbox SET mode = 'live' WHERE subject_id = 1");
    has(&site.get("/subjects/1/").await, &["Live connection", "last import", "/mailboxes/1/connection/scan/"]);
    site.run("UPDATE mail_mailboxconnection SET last_scan_at = '2099-01-01T12:00:00Z'");
    has(&site.get("/subjects/1/").await, &["last scan 1 Jan 2099"]);
    has(&site.get("/subjects/2/").await, &["no mail imported yet", "or connect a mailbox"]);

    site.post("/subjects/1/consent/withdraw/", "").await;
    has(&site.get("/subjects/1/").await, &["No active consent", "Withdrawn on"]);
}

// --- The list ------------------------------------------------------------------------------------

#[tokio::test]
async fn the_list_is_filtered_and_sorted() {
    let site = Site::household();
    let broker = site.one("SELECT organization_id FROM cases_case WHERE id = 2");
    // Sam too had data removed, by the Broker with a Suppression Record.
    let confirmed = site.open(2, broker.parse().unwrap(), true);
    site.sent(confirmed, DAY0);
    site.answered(confirmed, Action::Removed, days(3), true);
    for (query, wanted) in [
        ("", vec![1, 2, 7, 3, 6, 5, 8, 4]), // by Subject, then Organization
        ("broker=yes", vec![2, 8]),
        ("broker=yes&subject=1", vec![2]),
        ("broker=no&subject=2", vec![5, 4]),
        ("organization=databroker&subject=1", vec![2]),
        (&format!("organization={broker}"), vec![2, 8]),
        ("organization=nobody", vec![]),
        ("organization=99999", vec![]),
        ("state=overdue", vec![4]),
        ("state=waiting", vec![]),
        ("result=refused", vec![3]),
        ("result=refused&subject=2", vec![]),
        ("result=removed", vec![6, 8]),
        ("result=removed_suppression&subject=2", vec![8]),
        ("result=nothing_held", vec![7]),
        ("result=kept", vec![]),
        ("q=u-3xul", vec![1]),
        ("q=AcMe", vec![1, 5]),
        ("q=%25", vec![]),
        ("order=organization", vec![1, 5, 2, 8, 7, 4, 3, 6]),
        ("order=due&result=removed", vec![8, 6]),
        ("order=due&subject=2", vec![4, 8, 5]), // a deadline, a re-check, neither
    ] {
        let page = site.get(&format!("/cases/?{query}")).await;
        let shown: Vec<i64> = page
            .split("<td><a href=\"/cases/")
            .skip(1)
            .map(|rest| rest.split('/').next().unwrap().parse().unwrap())
            .collect();
        assert_eq!(shown, wanted, "{query}");
    }
    let page = site.get("/cases/?organization=databroker&q=x&subject=2").await;
    has(&page, &["Cases at Data Broker GmbH", "?subject=2", "name=\"organization\" value=\"databroker\"", "Show all"]);
    has(&site.get("/cases/?order=newest").await, &["Last changed first"]);
}

#[tokio::test]
async fn a_case_is_opened_by_hand() {
    let site = Site::new();
    site.organization("acme", "ACME Ltd", |_| {});
    has(&site.get("/cases/new/?subject=1&q=acme").await, &["value=\"1\" selected", "value=\"acme\"", "ACME Ltd"]);
    has(&site.get("/cases/new/?q=nobody").await, &["No Organization matches"]);
    let opened = site.post("/cases/new/", "subject=1&organization=acme&direct_removal=on").await;
    assert_eq!(opened.to, "/cases/1/");
    assert!(site.case(1).direct_removal);
    assert_eq!(site.pending(1).unwrap().kind.as_str(), "removal_request");
    // Again: it leads to the Case that is there.
    has(&site.follow("/cases/new/", "subject=1&organization=acme").await, &["already has a Case at ACME Ltd"]);
    has(
        &site.post("/cases/new/", "subject=9&organization=acme").await.html,
        &["Choose a Subject and an Organization."],
    );

    site.run("UPDATE subjects_consent SET withdrawn_at = given_at");
    site.organization("beta", "Beta", |_| {});
    let refused = site.post("/cases/new/?subject=1&q=beta", "subject=1&organization=beta").await;
    has(&refused.html, &["no active consent", "value=\"beta\""]); // the search is still there
    assert_eq!(site.one("SELECT count(*) FROM cases_case"), "1");
}

// --- A Case and its drafts -----------------------------------------------------------------------

#[tokio::test]
async fn a_draft_is_approved_handed_over_and_marked_sent() {
    let site = Site::new();
    let case = site.acme();
    let draft = site.pending(case).unwrap();
    let (page, approve) = (site.get("/cases/1/").await, format!("/cases/drafts/{}/approve/", draft.id));
    has(&page, &["Read and approve the draft", "Approve, then send it by hand to privacy@acme.example"]);
    has(&page, &[&site.seen(&draft)]);
    has(&page, &["Stop pursuing this Organization"]);
    has_not(&page, "Prepare a reminder");
    has_not(&page, "Record the Organization");

    site.follow(&approve, "").await; // without saying what was on screen
    assert_eq!(site.state(case), "awaiting_approval");
    let page = site.follow(&approve, &format!("seen={}", site.seen(&draft))).await;
    has(&page, &["Approved, but not sent yet. Send it as shown here."]);
    has(&page, &["href=\"mailto:privacy@acme.example?subject=", "Download the .eml", "Dear Sir or Madam"]);

    let email = site.send(Method::GET, "/cases/drafts/1/eml/", &[("cookie", &site.cookie)], "").await;
    assert_eq!(email.headers()[header::CONTENT_TYPE], "message/rfc822");
    let name = format!("attachment; filename=\"{}-access_request.eml\"", site.case(case).reference);
    assert_eq!(email.headers()[header::CONTENT_DISPOSITION], name.as_str());
    let email = see(email).await.html;
    has(&email, &["To: privacy@acme.example\r\n", "X-Unsent: 1\r\n"]); // Outlook then opens it for sending
    has(&email, &[&site.case(case).reference]);

    let sent = |day: Date| format!("sent_on={day}");
    has(&site.follow("/cases/drafts/1/sent/", "sent_on=").await, &["Enter the day it was sent."]);
    let page = site.follow("/cases/drafts/1/sent/", &sent(DAY0)).await;
    has(&page, &["before the day the draft was approved"]);
    let page = site.follow("/cases/drafts/1/sent/", &sent(today())).await;
    has(&page, &["Marked sent.", "Rule used", "Record the Organization", "How the deadline was worked out"]);
    assert_eq!(site.state(case), "waiting");
    has_not(&site.look("/cases/drafts/1/eml/").await.html, "X-Unsent");
}

#[tokio::test]
async fn while_it_is_sent_and_when_nobody_knows() {
    let site = Site::new();
    let case = site.acme();
    let seen = site.seen(&site.pending(case).unwrap());
    site.follow("/cases/drafts/1/approve/", &format!("seen={seen}")).await;
    site.run("UPDATE cases_draft SET status = 'approved'");
    has(&site.get("/cases/1/").await, &["Being sent", "handing this email to the mail server"]);
    site.follow("/cases/drafts/1/not-sent/", "").await;
    site.run("UPDATE cases_draft SET approved_at = '2026-01-01T12:00:00Z'");
    has(&site.get("/cases/1/").await, &["Sending was interrupted", "It was sent", "It was not sent"]);
    has(&site.get("/").await, &["Unlist was interrupted while sending."]);
    let page = site.follow("/cases/drafts/1/not-sent/", "").await;
    has(&page, &["Noted. Send it by hand as shown here.", "Open in the mail app"]);
}

#[tokio::test]
async fn a_draft_is_edited_and_discarded() {
    let site = Site::new();
    let case = site.acme();
    has(&site.get("/cases/drafts/1/edit/").await, &["Keep <code>U-", "Dear Sir or Madam"]);
    let reference = site.case(case).reference;
    let lost = site.post("/cases/drafts/1/edit/", "subject_line=Hello&body=Typed+with+care").await;
    assert_eq!(lost.status, StatusCode::OK);
    has(&lost.html, &["Keep the reference code", "Typed with care"]);
    has(&site.post("/cases/drafts/1/edit/", "subject_line=&body=").await.html, &["errorlist"]);
    let line = encode(&format!("Access [Ref {reference}]"));
    let saved = site.post("/cases/drafts/1/edit/", &format!("subject_line={line}&body=Hello")).await;
    assert_eq!(saved.to, "/cases/1/");
    assert_eq!(site.pending(case).unwrap().body, "Hello");
    has(&site.follow("/cases/drafts/1/discard/", "").await, &["Draft discarded."]);
    has(&site.follow("/cases/drafts/1/discard/", "").await, &["This draft is not pending."]);
    assert_eq!(site.look("/cases/drafts/1/edit/").await.to, "/cases/1/");
    assert_eq!(site.look("/cases/drafts/1/eml/").await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_letter_by_post_and_a_web_form() {
    let site = Site::new();
    let post = site.organization("post", "Post Ltd", |new| {
        new.email.clear();
        new.address = "Post Ltd\n1 Street".into();
        new.request_language = "de".into();
    });
    let case = site.open(1, post, false);
    has(&site.get("/cases/1/").await, &["Approve, then post it to Post Ltd, 1 Street"]);
    assert_eq!(site.look("/cases/drafts/1/letter/").await.status, StatusCode::NOT_FOUND);
    site.approved(case, DAY0);
    has(&site.get("/cases/1/").await, &["sign it and post it to:", "/cases/drafts/1/letter/"]);
    let page = site.get("/cases/drafts/1/letter/").await;
    let day = unlist::letters::format_date(Some(today()), "de"); // in the letter's language
    has(&page, &["Post Ltd\n1 Street", "lang=\"de\"", &day, &site.case(case).reference]);

    let form = site.organization("form", "Form Ltd", |new| {
        new.email.clear();
        new.webform = "https://form.example/privacy".into();
    });
    let case = site.open(1, form, false);
    has(&site.get("/cases/2/").await, &["Approve, then submit it at https://form.example/privacy"]);
    site.approved(case, DAY0);
    has(&site.get("/cases/2/").await, &["href=\"https://form.example/privacy\" rel=\"noopener noreferrer\""]);
}

#[tokio::test]
async fn a_step_that_is_not_possible_says_why() {
    let site = Site::new();
    let case = site.acme();
    let page = site.follow("/cases/1/action/send_reminder/", "").await;
    has(&page, &["only for an Organization that has missed its deadline"]);
    for unknown in ["approve_all", "approve", "mark_sent", "send_details", "send_id"] {
        assert_eq!(site.post(&format!("/cases/1/action/{unknown}/"), "").await.status, StatusCode::NOT_FOUND);
    }
    has(&site.follow("/cases/1/action/stop/", "").await, &["This Case is now: Closed.", "Reopen the Case"]);
    assert_eq!(site.state(case), "closed");
}

#[tokio::test]
async fn a_bounce_asks_for_the_new_address() {
    let site = Site::new();
    let case = site.acme_sent();
    site.answered(case, Action::Bounce, DAY0, false);
    has(&site.get("/cases/1/").await, &["privacy@acme.example</strong> came back"]);
    for wrong in ["", "PRIVACY%40acme.example", "not+an+address"] {
        site.follow("/cases/1/contact/", &format!("email={wrong}")).await;
        assert_eq!(site.state(case), "undeliverable", "{wrong}");
    }
    site.run("UPDATE organizations_organization SET obsolete = 1");
    for form in ["email=dpo%40acme.example", "again=yes"] {
        has(&site.follow("/cases/1/contact/", form).await, &["no longer exists"]);
    }
    site.run("UPDATE organizations_organization SET obsolete = 0");
    assert_eq!(site.one("SELECT count(*) FROM organizations_localoverride"), "0");
    site.follow("/cases/1/contact/", "email=dpo%40acme.example").await;
    assert_eq!(site.pending(case).unwrap().recipient, "dpo@acme.example");

    // Entered for a Case that did not bounce, it changes nothing either.
    site.follow("/cases/1/contact/", "email=third%40acme.example").await;
    assert_eq!(site.one("SELECT email FROM organizations_organization"), "dpo@acme.example");
}

#[tokio::test]
async fn after_a_bounce_the_same_address_can_be_tried_again() {
    let site = Site::new();
    let case = site.acme_sent();
    site.answered(case, Action::Bounce, DAY0, false);
    has(&site.follow("/cases/1/contact/", "again=yes").await, &["The email is prepared again."]);
    assert_eq!(site.pending(case).unwrap().recipient, "privacy@acme.example");
}

// --- Answers -------------------------------------------------------------------------------------

#[tokio::test]
async fn an_answer_is_recorded_with_its_file_and_taken_back() {
    let site = Site::new();
    let case = site.acme();
    has(&site.follow("/cases/1/outcome/", "").await, &["No answer from the Organization can be recorded"]);
    site.sent(case, DAY0);
    let page = site.get("/cases/1/outcome/").await;
    has(&page, &["Choose what happened", "Sent the data it holds", "Never upload an ID document"]);
    // Nothing is preselected, and what was typed stays.
    let page = site.post("/cases/1/outcome/", "occurred_on=2025-03-10&note=Typed+with+care").await.html;
    has(&page, &["Choose what happened", "This field is required", "value=\"2025-03-10\"", "Typed with care"]);
    let future = today() + 3.days();
    let page = site.post("/cases/1/outcome/", &format!("outcome=nothing_held&occurred_on={future}")).await.html;
    has(&page, &["The date cannot be in the future."]);

    let fields = [("outcome", "nothing_held"), ("occurred_on", "2025-03-10"), ("note", "Polite <b>answer</b>")];
    let content = b"Subject: Re\r\n\r\nWe hold nothing.";
    let too_early = [fields[0], ("occurred_on", "2025-03-01")];
    let refused = site.upload("/cases/1/outcome/", &too_early, ("file", "a.eml", content)).await;
    has(&refused.html, &["this answer cannot have arrived before"]);
    assert!(site.files().is_empty(), "an answer that was refused left its file: {:?}", site.files());

    let done = site.upload("/cases/1/outcome/", &fields, ("file", "Antwört \"1\".eml", content)).await;
    assert_eq!(done.to, "/cases/1/", "{}", done.html);
    let page = site.get("/cases/1/").await;
    has(&page, &["This Case is now: Closed. A mistake? Take it back below.", "Polite &lt;b&gt;answer", "Take back"]);
    has_not(&page, "<b>answer");
    let file = site.send(Method::GET, "/cases/attachments/1/", &[("cookie", &site.cookie)], "").await;
    assert_eq!(file.headers()[header::CONTENT_TYPE], "application/octet-stream");
    let disposition = file.headers()[header::CONTENT_DISPOSITION].to_str().unwrap().to_owned();
    assert!(disposition.starts_with("attachment; filename"), "{disposition}");
    assert_eq!(file.into_body().collect().await.unwrap().to_bytes(), content[..]);

    has(&site.follow("/cases/1/take-back/", "").await, &["Taken back."]);
    assert_eq!(site.state(case), "waiting");
    assert!(site.files().is_empty());
}

#[tokio::test]
async fn without_room_for_the_file_the_answer_is_not_recorded_either() {
    let site = Site::new();
    site.acme_sent();
    fs::write(site.data().join("attachments"), "no folder").unwrap();
    let fields = [("outcome", "nothing_held"), ("occurred_on", "2025-03-10")];
    let failed = site.upload("/cases/1/outcome/", &fields, ("file", "a.eml", b"x")).await;
    assert_eq!(failed.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(site.state(1), "waiting");
    assert_eq!(site.one("SELECT count(*) FROM cases_caseevent WHERE kind = 'nothing_held'"), "0");
}

#[tokio::test]
async fn each_answer_keeps_what_belongs_to_it() {
    let site = Site::new();
    site.acme_sent();
    let form =
        "outcome=refused&occurred_on=2025-03-10&exception=Art.+17%283%29&suppression_confirmed=on&with_reasons=on";
    has(&site.follow("/cases/1/outcome/", form).await, &["Exception cited: Art. 17(3)"]);
    let event = "FROM cases_caseevent WHERE kind = 'refused'";
    assert_eq!(site.one(&format!("SELECT suppression_confirmed IS NULL {event}")), "1");
    assert_eq!(site.one(&format!("SELECT details ->> 'with_reasons' IS NULL {event}")), "1");
}

#[tokio::test]
async fn the_next_step_is_the_first_button() {
    let site = Site::new();
    let case = site.acme();
    site.approved(case, DAY0);
    has(&site.get("/cases/1/").await, &["Open in the mail app", "Dear Sir or Madam", "Timeline", "Stop this Case"]);
    let draft = site.pending(case).unwrap();
    change(&mut site.db(), |db| sending::mark_sent(db, draft.id, DAY0)).unwrap();
    site.answered(case, Action::ListingFound, DAY0, false);
    let page = site.get("/cases/1/").await;
    has(&page, &["<button type=\"submit\" class=\"primary\">Ask for removal</button>", "Another answer arrived"]);
}

// --- Re-checks -----------------------------------------------------------------------------------

#[tokio::test]
async fn a_recheck_can_come_early_with_a_reason() {
    let site = Site::new();
    let broker = site.organization("broker", "Broker", |new| new.broker = true);
    let case = site.open(1, broker, false);
    site.sent(case, DAY0);
    site.answered(case, Action::NothingHeld, days(3), false);
    for (typed, kept) in [("60", "60"), ("soon", "60"), ("3650", "3650")] {
        site.follow("/cases/1/recheck/", &format!("recheck_override={typed}")).await;
        assert_eq!(site.case(case).recheck_override, kept);
    }
    assert_eq!(site.case(case).recheck_on, Some(days(3 + 3650)));
    has(&site.get("/cases/1/").await, &["re-check after 3650 days", "value=\"3650\""]);
    site.run(
        "INSERT INTO mail_discovery (last_seen, email_count, evidence, strongest_subject, status, updated_at, \
         organization_id, subject_id) VALUES ('2026-06-01T12:00:00Z', 1, 'account', '', 'new', '2026-06-01T12:00:00Z', 1, 1)",
    );
    let page = site.get("/cases/1/").await;
    has(&page, &["New mail from this Organization since it said it holds nothing", "Prepare an early re-check"]);
    has(&site.follow("/cases/1/early-recheck/", "reason=").await, &["Say why the re-check should come early."]);
    assert_eq!(site.state(case), "resting");
    has(&site.follow("/cases/1/early-recheck/", "reason=New+mail").await, &["Early re-check prepared"]);
    assert_eq!(site.one("SELECT details ->> 'reason' FROM cases_caseevent WHERE kind = 'recheck_due'"), "New mail");
    site.follow("/cases/1/action/stop/", "").await;
    has(&site.follow("/cases/1/recheck/", "recheck_override=close").await, &["Saved. The Case is closed:"]);
    site.follow("/cases/1/action/reopen/", "").await;
}

#[tokio::test]
async fn a_listing_that_returned_is_shown() {
    let site = Site::new();
    let case = site.open(1, site.organization("broker", "Broker", |new| new.broker = true), true);
    site.sent(case, DAY0);
    site.answered(case, Action::Removed, days(3), true);
    site.follow("/cases/1/early-recheck/", "reason=Seen+again").await;
    site.sent(case, today());
    site.answered(case, Action::ListingFound, today(), false);
    has(&site.get("/cases/1/").await, &["Draft a Complaint", "The Listing has returned"]);
}

// --- ID and details ------------------------------------------------------------------------------

/// A Case whose Organization asked for an ID or details.
fn asked(site: &Site) -> i64 {
    let case = site.acme_sent();
    site.answered(case, Action::IdOrDetailsAsked, days(7), false);
    case
}

#[tokio::test]
async fn an_id_document_never_reaches_unlist() {
    let site = Site::new();
    asked(&site);
    for path in ["/cases/1/details/", "/cases/1/send-id/", "/cases/1/authority-letter/"] {
        let page = site.get(path).await;
        has_not(&page, "type=\"file\"");
        has_not(&page, "multipart/form-data");
    }
    for path in ["/cases/1/", "/cases/1/outcome/"] {
        has(&site.get(path).await, &["Never upload an ID document"]);
    }
    has(&site.post("/cases/1/send-id/", "").await.html, &["Tick the box to confirm the Subject's decision."]);
    let sent = site.upload("/cases/1/send-id/", &[("decided", "on")], ("file", "passport.jpg", b"\xff\xd8")).await;
    assert_eq!(sent.to, "/cases/1/");
    assert_eq!(site.pending(1).unwrap().kind.as_str(), "id_copy_reply");
    assert!(site.files().is_empty(), "{:?}", site.files());
    assert_eq!(site.one("SELECT count(*) FROM cases_attachment"), "0");
    // Even from a live mailbox the Subject sends it.
    site.run("UPDATE subjects_mailbox SET mode = 'live'");
    let draft = site.pending(1).unwrap();
    let (path, form) = (format!("/cases/drafts/{}/approve/", draft.id), format!("seen={}", site.seen(&draft)));
    has(
        &site.follow(&path, &form).await,
        &["Approved, but not sent yet.", "attaches the copy of their ID from their own device"],
    );
}

#[tokio::test]
async fn only_the_ticked_details_are_sent() {
    let site = Site::new();
    let case = asked(&site);
    has(&site.get("/cases/1/details/").await, &["has no identifying details stored yet"]);
    for (kind, value) in
        [("customer_number", "CN-1"), ("date_of_birth", "1+April+1990"), ("previous_address", "Old+Road")]
    {
        site.post("/subjects/1/details/add/", &format!("kind={kind}&value={value}&organization_label=ACME+Ltd")).await;
    }
    has(
        &site.get("/cases/1/details/").await,
        &["Customer number: CN-1", "Date of birth", "Previous address: Old Road"],
    );
    for nothing in ["", "details=99", "details=x"] {
        assert_eq!(site.post("/cases/1/details/", nothing).await.status, StatusCode::OK);
        assert!(site.pending(case).is_none());
    }
    has(&site.post("/cases/1/details/", "").await.html, &["Choose at least one detail to send."]);
    assert_eq!(site.post("/cases/1/details/", "details=1&details=2").await.to, "/cases/1/");
    let body = site.pending(case).unwrap().body;
    has(&body, &["- Customer number: CN-1", "- Date of birth: 1 April 1990"]);
    has_not(&body, "Old Road");
    // The draft waits now, so there is nothing to choose.
    assert_eq!(site.look("/cases/1/details/").await.to, "/cases/1/");
}

#[tokio::test]
async fn a_number_of_a_device_goes_into_one_reply_after_a_warning() {
    let site = Site::new();
    let case = asked(&site);
    has(&site.get("/cases/1/details/").await, &["Think twice.", "Alex Example", "Number for this reply only"]);
    let page = site.post("/cases/1/details/", "number=Android+ID+38400000").await;
    has(&page.html, &["Tick the box under the number first", "value=\"Android ID 38400000\""]);
    assert!(site.pending(case).is_none());
    assert_eq!(site.post("/cases/1/details/", "number=Android+ID+38400000&linked=on").await.to, "/cases/1/");
    has(&site.pending(case).unwrap().body, &["- Android ID 38400000"]);
    assert_eq!(site.one("SELECT count(*) FROM subjects_identifyingdetail"), "0");
}

#[tokio::test]
async fn a_question_about_the_data_is_answered_with_all_of_it() {
    let site = Site::new();
    let case = site.acme_sent();
    site.answered(case, Action::ClarificationAsked, days(7), false);
    has(&site.get("/cases/1/").await, &["Answer the question", "asked which data is meant"]);
    has(&site.get("/cases/1/details/").await, &["Answer ACME Ltd", "covers all personal data"]);
    assert_eq!(site.post("/cases/1/details/", "").await.to, "/cases/1/");
    assert_eq!(site.pending(case).unwrap().kind.as_str(), "details_reply");
}

#[tokio::test]
async fn an_organization_that_insists_on_an_id() {
    let site = Site::new();
    let case = asked(&site);
    site.follow("/cases/1/action/push_back/", "").await;
    assert_eq!(site.pending(case).unwrap().kind.as_str(), "id_pushback");
    site.sent(case, today());
    site.answered(case, Action::IdOrDetailsAsked, today(), false);
    let page = site.get("/cases/1/").await;
    has(&page, &["The Subject sends ID anyway", "Draft a Complaint", "The Organization insists on ID"]);
    has_not(&page, "/action/push_back/");
}

#[tokio::test]
async fn a_portal_is_handed_over() {
    let site = Site::new();
    let case = site.acme_sent();
    has(&site.follow("/cases/1/portal/", "url=").await, &["Enter the link to the Organization's portal"]);
    let page = site.follow("/cases/1/portal/", "url=https%3A%2F%2Facme.example%2F%3Cb%3E").await;
    has(&page, &["Handed over to the Subject: they use", "https://acme.example/&lt;b&gt;"]);
    assert_eq!(site.state(case), "waiting");
}

#[tokio::test]
async fn a_letter_of_authority_is_for_one_organization() {
    let site = Site::new();
    site.acme_sent();
    site.open(1, site.organization("beta", "Beta GmbH", |_| {}), false);
    site.run("INSERT INTO operator VALUES (1, 'sam', '')");
    has(&site.get("/cases/1/authority-letter/").await, &["for ACME Ltd", "Alex Example signs it.", "value=\"sam\""]);
    has(&site.post("/cases/1/authority-letter/", "operator_name=").await.html, &["This field is required"]);
    let written = site.post("/cases/1/authority-letter/", "operator_name=Sam+Operator").await;
    let page = site.get(&written.to).await;
    has(&page, &["It is for ACME Ltd only", "Sam Operator"]);
    has(&page, &[&site.case(1).reference]);
    has_not(&page, "Beta");
}

// --- Replies -------------------------------------------------------------------------------------

#[tokio::test]
async fn replies_to_confirm_the_nearest_deadline_first() {
    let site = Site::household();
    site.run(
        "INSERT INTO cases_reply SELECT id + 10, kind, source, message_id, 'later', from_address, from_name, \
         sender_domain, authenticated, received_at, 'Later reply', body, matched_by, raw_path, raw_sha256, 'refused', \
         'rules', 'the word <b>', 'Art. 17(3)', NULL, NULL, status, created_at, decided_at, 4, NULL, NULL, 2 \
         FROM cases_reply WHERE id = 1; \
         UPDATE cases_case SET due_date = '2025-04-03' WHERE id = 4;",
    );
    let page = site.get("/cases/replies/").await;
    has(&page, &["id=\"reply-11\"", "Suggested: Refused, or did only part", "Keyword rules: the word &lt;b&gt;"]);
    has(
        &page,
        &[
            "id=\"reply-11\"",
            "value=\"refused\" selected",
            "Art. 17(3)</textarea>",
            "id=\"reply-1\"",
            "value=\"attach_only\" selected",
        ],
    );
    has(&page, &["Not matched", "id=\"reply-2\"", "U-WFZF: ACME Ltd"]);
    let assign = page.split("id=\"reply-2\"").nth(1).unwrap();
    has_not(assign, "Data Broker GmbH</option>"); // a Case of another Subject
}

#[tokio::test]
async fn a_reply_is_taken_in_and_dealt_with() {
    let site = Site::new();
    let case = site.acme_sent();
    let reference = site.case(case).reference;
    let email = |id: &str, from: &str, body: &str| {
        format!(
            "From: {from}\r\nTo: alex@example.org\r\nSubject: Re: [Ref {reference}]\r\nMessage-ID: <{id}@acme.example>\r\n\
             Date: Mon, 10 Mar 2025 12:00:00 +0000\r\n\r\n{body}\r\n"
        )
    };
    let take_in = async |file: String| {
        let sent = site.upload("/cases/1/reply-upload/", &[], ("eml", "reply.eml", file.as_bytes())).await;
        assert_eq!(sent.status, StatusCode::SEE_OTHER);
        site.get("/cases/1/").await
    };
    let first = email("1", "ACME <privacy@acme.example>", "We do not hold any data about you.");
    has(&take_in(first.clone()).await, &["Reply taken in. Confirm what it says under Replies."]);
    has(&take_in(first).await, &["Not taken in: this message was taken in before."]);
    has(&take_in(email("2", "alex@example.org", "x")).await, &["it was sent from the Subject's own address"]);
    let page = site.get("/cases/replies/").await;
    has(&page, &["We do not hold any data about you.", "value=\"nothing_held\" selected"]);
    let form = "next=case&r1-outcome=nothing_held&r1-occurred_on=2025-03-10&r1-note=by+mail";
    has(&site.follow("/cases/replies/1/confirm/", form).await, &["ACME Ltd: recorded. "]);
    assert!(["resting", "closed"].contains(&site.state(case)), "{}", site.state(case));
    assert_eq!(site.files().len(), 1);

    take_in(email("3", "ACME <privacy@acme.example>", "PS: our summer sale")).await;
    assert_eq!(site.files().len(), 2);
    has(&site.follow("/cases/replies/2/dismiss/", "").await, &["Its text and files were deleted."]);
    assert_eq!(site.files().len(), 1);

    // One that came without a Case is put on one.
    site.run(
        "INSERT INTO cases_reply SELECT 9, kind, source, '<9@x.example>', 'nine', from_address, from_name, \
         sender_domain, authenticated, received_at, 'A question', 'Who are you?', '', '', '', '', '', '', '', NULL, \
         NULL, 'to_confirm', created_at, NULL, NULL, NULL, NULL, subject_id FROM cases_reply WHERE id = 1",
    );
    has(&site.get("/cases/replies/").await, &["Not matched", "Who are you?"]);
    has(&site.follow("/cases/replies/9/assign/", "r9-case=1").await, &["Reply assigned to Case "]);
    assert_eq!(site.one("SELECT case_id FROM cases_reply WHERE id = 9"), "1");
}

#[tokio::test]
async fn a_confirmation_that_fails_keeps_what_was_typed() {
    let site = Site::household();
    let future = (today() + 9.days()).to_string();
    for (day, why) in [(future.as_str(), "The date cannot be in the future."), ("", "This field is required.")] {
        let form = format!("r1-outcome=nothing_held&r1-note=typed+with+care&r1-occurred_on={day}");
        let page = site.post("/cases/replies/1/confirm/", &form).await;
        assert_eq!(page.status, StatusCode::BAD_REQUEST);
        has(&page.html, &["is not recorded. <a href=\"#reply-1\">See why</a>", "errorlist", why, "typed with care"]);
    }
    assert_eq!(site.one("SELECT status FROM cases_reply WHERE id = 1"), "to_confirm");
    has(&site.follow("/cases/replies/2/confirm/", "").await, &["Assign the reply to a Case first."]);
    // Sam's reply cannot go to a Case of Alex.
    for case in ["", "1", "99"] {
        let page = site.follow("/cases/replies/2/assign/", &format!("r2-case={case}")).await;
        has(&page, &["Choose a Case of this Subject."]);
    }
    site.run("UPDATE cases_reply SET status = 'confirmed' WHERE id = 1");
    let form = "next=case&r1-outcome=attach_only&r1-occurred_on=2025-03-10";
    has(&site.follow("/cases/replies/1/confirm/", form).await, &["This reply was already dealt with."]);
}

#[tokio::test]
async fn only_an_email_is_taken_in_as_a_reply() {
    let site = Site::new();
    site.acme_sent();
    has(&site.follow("/cases/1/reply-upload/", "").await, &["Choose an .eml file."]);
    site.upload("/cases/1/reply-upload/", &[], ("eml", "photo.jpg", b"\xff\xd8 no email")).await;
    has(&site.get("/cases/1/").await, &["This does not look like an email (.eml) file."]);
    assert!(site.files().is_empty());
}

// --- Many Cases ----------------------------------------------------------------------------------

/// Six hundred Cases in every state, for four people, each with drafts and a history.
fn crowd(site: &Site) {
    for name in ["Bo", "Cem", "Dana"] {
        site.subject(name, &format!("{name}@example.org"));
    }
    site.acme_sent();
    site.run(
        "CREATE TEMP TABLE n AS WITH RECURSIVE c(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM c WHERE i < 900) \
         SELECT i FROM c;
         CREATE TEMP TABLE o AS SELECT * FROM organizations_organization;
         INSERT INTO organizations_organization SELECT n.i, 'o' || n.i, 'Organization ' || n.i, runs, domains, \
         'privacy@o' || n.i || '.example', address, webform, phone, web, preferred_channel, required_elements, \
         needs_id_document, request_language, comments, notes, relevant_countries, supervisory_authority, categories, \
         n.i % 3 = 0, recheck_default, last_checked, quality, sources, field_sources, conflicts, aliases, obsolete, \
         redirect_to, listed, updated_at, recognises_by FROM o, n;
         INSERT INTO cases_case SELECT n.i, 'U-' || n.i, CASE n.i % 8 WHEN 0 THEN 'awaiting_approval' \
         WHEN 1 THEN 'awaiting_approval' WHEN 2 THEN 'handed_over' WHEN 3 THEN 'waiting' WHEN 4 THEN 'overdue' \
         WHEN 5 THEN 'paused' WHEN 6 THEN 'resting' ELSE 'closed' END, 'access', 'Nothing held', 0, '', '2025-05-01', \
         '2025-04-03', '2025-04-06', created_at, updated_at, n.i, 1 + n.i % 4 FROM cases_case, n WHERE n.i <= 600;
         INSERT INTO cases_draft SELECT n.i, kind, lang, channel, recipient, sender, subject_line, body, \
         CASE n.i % 8 WHEN 0 THEN 'awaiting_approval' WHEN 1 THEN 'awaiting_approval' WHEN 2 THEN 'handed_over' \
         ELSE 'sent' END, return_state, created_at, approved_at, sent_on, message_id, n.i, jurisdiction \
         FROM cases_draft, n WHERE n.i <= 600;
         INSERT INTO cases_caseevent (kind, occurred_on, recorded_at, details, exception_text, suppression_confirmed, \
         case_id) SELECT kind, occurred_on, recorded_at, details, exception_text, suppression_confirmed, n.i \
         FROM cases_caseevent, n WHERE n.i <= 600;
         INSERT INTO cases_caseevent (kind, occurred_on, recorded_at, details, exception_text, case_id) \
         SELECT 'nothing_held', '2025-03-10', '2025-03-10T12:00:00Z', '{}', '', n.i FROM n WHERE n.i <= 600 \
         AND n.i % 8 > 5;
         INSERT INTO mail_discovery (email_count, evidence, strongest_subject, status, updated_at, organization_id, \
         subject_id) SELECT 1, 'account', '', 'new', '', n.i, 1 + n.i % 4 FROM n;
         INSERT INTO cases_reply (kind, source, message_id, dedup_key, from_address, from_name, sender_domain, \
         authenticated, received_at, subject_line, body, matched_by, raw_path, raw_sha256, suggested_outcome, \
         suggestion_source, suggestion_note, suggested_exception, status, created_at, case_id, subject_id) \
         SELECT 'reply', 'imap', '', n.i, 'a@b.example', '', '', 1, '2026-01-01T12:00:00Z', 'Re', 'Hello', \
         'reference', '', '', '', '', '', '', 'to_confirm', '2026-01-01T12:00:00Z', n.i, 1 + n.i % 4 FROM n \
         WHERE n.i <= 600 AND n.i % 8 = 3;",
    );
}

/// The page on this thread, and how many statements it took.
fn count(site: &Site, address: &str) -> (String, usize) {
    let (path, query) = address.split_once('?').unwrap_or((address, ""));
    let (page, params, _) = routes::find(false, path).unwrap();
    let mut db = site.db();
    let statements = Arc::new(AtomicUsize::new(0));
    let counter = statements.clone();
    let tick = move |_: TraceEvent| {
        counter.fetch_add(1, Ordering::Relaxed);
    };
    db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(tick)).unwrap();
    let mut ctx = Ctx {
        app: site.app.clone(),
        db,
        path: path.to_owned(),
        params,
        query: Form::parse(query),
        form: Form::default(),
        cookies: Default::default(),
        address: String::new(),
        session: site.cookie.split_once('=').map(|(_, key)| key.to_owned()),
    };
    let started = Instant::now();
    let response = page(&mut ctx).unwrap();
    println!("{address}: {} ms", started.elapsed().as_millis());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let html = runtime.block_on(response.into_body().collect()).unwrap().to_bytes();
    (String::from_utf8_lossy(&html).into_owned(), statements.load(Ordering::Relaxed))
}

#[test]
fn six_hundred_cases_take_no_more_queries_than_one() {
    let (few, many) = (Site::new(), Site::new());
    few.acme_sent();
    crowd(&many);
    for (address, shown) in [
        ("/?view=table", "Organization 592</a>"),
        ("/?view=board", "Organization 120</a>"),
        ("/subjects/1/?view=table", "Organization 592</a>"),
        ("/subjects/1/?view=board", "Organization 120</a>"),
        ("/cases/", "Organization 599</a>"),
        ("/cases/?result=nothing_held&order=due", "Organization 599</a>"),
    ] {
        let (_, usual) = count(&few, address);
        let (page, statements) = count(&many, address);
        assert!(page.contains(shown), "{address}");
        assert!(statements <= usual && usual <= 25, "{address}: {statements} statements, {usual} with one Case");
    }
}

// --- Data brokers --------------------------------------------------------------------------------

#[tokio::test]
async fn brokers_that_never_wrote_can_be_ticked() {
    let site = Site::new();
    let broker = |more: fn(&mut Organization)| {
        move |new: &mut Organization| {
            new.broker = true;
            new.categories = json!(["addresses"]);
            more(new);
        }
    };
    let one = site.organization("one", "Address One", broker(|_| {}));
    let two = site.organization("two", "Address Two", broker(|new| new.recognises_by = json!(["cookie", "email"])));
    site.organization("far", "Far Away", broker(|new| new.relevant_countries = json!(["se"])));
    site.organization("vague", "Vague Data", broker(|new| new.quality = "scraped".into()));
    site.organization("shop", "A Shop", |_| {});
    let cookies = site.organization("cookies", "Cookie Trader", broker(|new| new.recognises_by = json!(["cookie"])));
    let page = site.get("/subjects/1/brokers/").await;
    has(&page, &["Address One", "names and addresses", "Vague Data", "needs a contact", "Cookie Trader", "§ 50 (5)"]);
    for (absent, count) in [("Far Away", 0), ("A Shop", 0), ("type=\"checkbox\"", 2)] {
        assert_eq!(page.matches(absent).count(), count, "{absent}");
    }

    // Who looks people up by their address gets it, once it is stored, and nobody else does.
    has(&page, &["Add the postal address"]);
    site.post("/subjects/1/details/add/", "kind=address&value=Long+Road+1%2C+12345+Town").await;
    assert!(!site.get("/subjects/1/brokers/").await.contains("Add the postal address"));
    site.run(&format!(
        "UPDATE organizations_organization SET required_elements = '[{{\"desc\": \"Adresse\", \"type\": \"address\"}}]' \
         WHERE id = {one}"
    ));

    // A letter to who knows only cookies would find nothing and give the name away.
    let home = site.follow("/subjects/1/brokers/", &format!("organization={one}&organization={cookies}")).await;
    has(&home, &["Cookie Trader knows people only by: cookie in the browser.", "1 Case opened."]);
    assert_eq!(site.one("SELECT group_concat(organization_id) FROM cases_case"), one.to_string());
    has(&site.pending(1).unwrap().body, &["- Address: Long Road 1, 12345 Town"]);
    assert!(!site.get("/subjects/1/brokers/").await.contains("Address One"));
    // Unless it wrote to the Subject.
    site.run(&format!(
        "INSERT INTO mail_discovery (email_count, first_seen, last_seen, evidence, strongest_subject, status, \
         updated_at, organization_id, subject_id) VALUES (1, NULL, NULL, 'bulk', '', 'new', '2027-01-01T00:00:00Z', \
         {cookies}, 1)"
    ));
    let other = site.open(1, cookies, false);
    has_not(&site.pending(other).unwrap().body, "Long Road");

    // Without consent it is said once, and nothing is opened.
    site.run("UPDATE subjects_consent SET withdrawn_at = '2027-01-01T00:00:00Z'");
    let page = site.follow("/subjects/1/brokers/", &format!("organization={two}")).await;
    has(&page, &["consent", "Address Two"]);
    assert_eq!(site.one("SELECT count(*) FROM cases_case"), "2");
    has(&site.follow("/subjects/1/brokers/", "").await, &["Tick the Organizations first."]);
}

#[tokio::test]
async fn who_was_named_in_an_answer_gets_a_case_that_says_so() {
    let site = Site::new();
    let case = site.acme_sent();
    let next = format!("/cases/new/?subject=1&named_by={case}");
    let link = "Open Cases there too";
    assert!(!site.get(&format!("/cases/{case}/")).await.contains(link));
    site.answered(case, Action::ListingFound, DAY0, false);
    has(&site.get(&format!("/cases/{case}/")).await, &[link]);

    site.organization("trader", "Trader", |_| {});
    let page = site.get(&format!("{next}&q=trader")).await;
    has(&page, &["ACME Ltd named in its answer", "name=\"named_by\" value=\"1\""]);
    let body = format!("subject=1&named_by={case}&organization=trader");
    assert_eq!(site.post("/cases/new/", &body).await.to, next); // on to the next name
    has(&site.get("/cases/2/").await, &["ACME Ltd named this Organization in its answer (U-"]);

    // On no list: added with its address, and written to at once.
    let new = "name=New+Broker&web=https://www.new-broker.example/privacy&email=dpo@new-broker.example";
    site.post("/cases/new/", &format!("subject=1&named_by={case}&{new}")).await;
    assert_eq!(site.pending(3).unwrap().recipient, "dpo@new-broker.example");
    // One that is known keeps its contact.
    site.subject("Kim Example", "kim@example.org");
    site.post("/cases/new/", "subject=2&name=X&web=new-broker.example&email=other@new-broker.example").await;
    assert_eq!(site.pending(4).unwrap().recipient, "dpo@new-broker.example");
    has(&site.get("/cases/4/").await, &["belongs to New Broker", "It writes to dpo@new-broker.example."]);
    let typo = site.post("/cases/new/", "subject=2&name=X&web=no+domain&email=a@b.example").await;
    has(&typo.html, &["Enter the address of its website, such as example.com."]);
    let refused = site.post("/cases/new/", "subject=2&name=X&web=gmail.com&email=a@gmail.com").await;
    has(&refused.html, &["gmail.com is a shared mail or platform domain"]);
}
