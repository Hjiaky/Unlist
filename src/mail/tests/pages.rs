// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The pages about mail, as requests. What they say about the example household is in tests/pages.rs.

use axum::{
    body::Body,
    extract::State,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;

use super::*;
use crate::{
    imap::tests::{Fake, PASSWORD},
    mail::connections,
    web::{forms::encode, respond},
    wire::fake::Server,
};

const HOST: &str = "127.0.0.1:4711";

struct Site {
    world: World,
    cookie: String,
}

impl Site {
    fn new(world: World) -> Self {
        Self { cookie: format!("unlist_session={}", world.app.sessions.start()), world }
    }

    fn url(&self, page: &str) -> String {
        format!("/mail/subjects/{}/{page}", self.world.alex.id)
    }

    fn send(&self, method: Method, path: &str, kind: &str, body: Vec<u8>) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, HOST)
            .header("cookie", &self.cookie)
            .header("origin", format!("http://{HOST}"))
            .header("content-type", kind);
        let answer = respond(State(self.world.app.clone()), request.body(Body::from(body)).unwrap());
        tokio::runtime::Runtime::new().unwrap().block_on(answer)
    }

    fn get(&self, page: &str) -> String {
        let path = if page.starts_with('/') { page.to_owned() } else { self.url(page) };
        let response = self.send(Method::GET, &path, "", Vec::new());
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        text(response)
    }

    /// Send a form; the answer as it is.
    fn form(&self, page: &str, body: &str) -> Response {
        self.send(Method::POST, &self.url(page), "application/x-www-form-urlencoded", body.into())
    }

    /// Send a form, and give where it leads and what stands there.
    fn post(&self, page: &str, body: &str) -> (String, String) {
        self.follow(self.form(page, body))
    }

    fn follow(&self, response: Response) -> (String, String) {
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let to = response.headers()[header::LOCATION].to_str().unwrap().to_owned();
        let page = self.get(&to);
        (to, page)
    }

    fn upload(&self, content: &[u8]) -> Response {
        let head = "--x\r\nContent-Disposition: form-data; name=\"mailbox\"\r\n\r\n1\r\n--x\r\n\
                    Content-Disposition: form-data; name=\"file\"; filename=\"<All> mail.mbox\"\r\n\r\n";
        let body = [head.as_bytes(), content, b"\r\n--x--\r\n"].concat();
        self.send(Method::POST, &self.url("import/"), "multipart/form-data; boundary=x", body)
    }

    fn discovery(&self, slug: &str) -> i64 {
        self.world.one(&format!(
            "SELECT d.id FROM mail_discovery d JOIN organizations_organization o ON o.id = d.organization_id \
             WHERE o.slug = '{slug}'"
        ))
    }

    fn status(&self, slug: &str) -> String {
        self.world.one(&format!("SELECT status FROM mail_discovery WHERE id = {}", self.discovery(slug)))
    }
}

fn text(response: Response) -> String {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    String::from_utf8(runtime.block_on(response.into_body().collect()).unwrap().to_bytes().to_vec()).unwrap()
}

#[test]
fn pages_need_a_login() {
    let mut site = Site::new(World::imported());
    site.cookie = "unlist_session=wrong".into();
    for path in ["import/", "discoveries/", "unassigned/", "unassigned/1/assign/", "connections/"]
        .into_iter()
        .chain(["mailboxes/1/connect/", "mailboxes/1/connection/"])
    {
        let response = site.send(Method::GET, &site.url(path), "", Vec::new());
        assert_eq!(response.headers()[header::LOCATION], "/login/", "{path}");
    }
    for path in ["discoveries/pursue-all/", "discoveries/1/ignore/", "mailboxes/1/connection/disconnect/"] {
        assert_eq!(site.form(path, "").headers()[header::LOCATION], "/login/", "{path}");
    }
    assert_eq!(site.upload(FIXTURE).headers()[header::LOCATION], "/login/");
    assert_eq!(site.world.count("mail_importrun"), 1);
}

#[test]
fn an_upload_is_imported_in_the_background() {
    let site = Site::new(World::new());
    assert!(site.get("import/").contains("enctype=\"multipart/form-data\""));
    let app = site.world.app.clone();
    let response = site.upload(FIXTURE);
    let run = ImportRun::latest(&site.world.db, site.world.alex.id).unwrap().unwrap();
    let run = site.world.wait(&run); // the file is gone, too
    let (to, page) = site.follow(response);
    assert_eq!((to, run.total, run.mailbox_id), (site.url("discoveries/"), 10, Some(1)));
    for wanted in ["The import has started.", "&lt;All&gt; mail.mbox", "Pursue all 3 with account evidence"]
        .into_iter()
        .chain(["1 more needs a privacy address first", "2 senders to assign", "10 messages, 7 from a verified sender"])
    {
        assert!(page.contains(wanted), "{wanted}");
    }
    let places = ["Big Shop GmbH", "PayCo Ltd", "Streamly Inc.", "Brand SE"].map(|name| page.find(name).unwrap());
    assert!(places.is_sorted());
    assert!(!page.contains("http-equiv=\"refresh\""));

    // While one is running, the page looks again by itself, and another is refused.
    runs::start(&site.world.db, &site.world.alex, "mbox", None, "").unwrap();
    assert!(site.get("discoveries/").contains("http-equiv=\"refresh\""));
    let (_, page) = site.follow(site.upload(FIXTURE));
    assert!(page.contains("still running. Wait until it has finished"));
    runs::mark_interrupted(&site.world.db).unwrap();
    assert!(site.get("discoveries/").contains("The import was interrupted (Unlist restarted)."));

    let run = site.upload(b"PK\x03\x04 not an mbox");
    let latest = ImportRun::latest(&site.world.db, site.world.alex.id).unwrap().unwrap();
    site.world.wait(&latest);
    assert!(site.follow(run).1.contains("found no messages"));
    assert!(text(site.upload(b"")).is_empty() && app.data.exists());
}

#[test]
fn a_form_without_a_file_or_from_elsewhere_starts_nothing() {
    let site = Site::new(World::new());
    let response = site.form("import/", "mailbox=1");
    assert!(text(response).contains("This field is required."));
    let request = Request::builder()
        .method(Method::POST)
        .uri(site.url("import/"))
        .header(header::HOST, HOST)
        .header("cookie", &site.cookie)
        .header("origin", "https://evil.example");
    let answer = respond(State(site.world.app.clone()), request.body(Body::empty()).unwrap());
    let response = tokio::runtime::Runtime::new().unwrap().block_on(answer);
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(site.world.count("mail_importrun"), 0);
}

#[test]
fn mail_is_not_imported_without_consent() {
    let mut site = Site::new(World::new());
    let alex = site.world.alex.clone();
    subjects::withdraw_consent(&mut site.world.db, &alex).unwrap();
    let opened = || site.send(Method::GET, &site.url("import/"), "", Vec::new());
    for (to, page) in [site.follow(site.upload(FIXTURE)), site.follow(opened())] {
        assert_eq!(to, format!("/subjects/{}/consent/", alex.id));
        assert!(page.contains("Record the consent first."));
    }
    assert!(site.world.count("mail_importrun") == 0 && site.world.uploads().is_empty());
}

#[test]
fn organizations_are_pursued_and_ignored() {
    let site = Site::new(World::imported());
    let (payco, brand, stub) =
        (site.discovery("payco"), site.discovery("brand"), site.discovery("local-tinystore-example"));
    let (to, page) = site.post(&format!("discoveries/{payco}/pursue/"), "");
    assert!(to == site.url("discoveries/") && page.contains("Case opened for PayCo Ltd."));
    assert!(page.contains("already a Case") && site.status("payco") == "pursued");
    let (_, page) = site.post(&format!("discoveries/{stub}/pursue/"), "");
    assert!(page.contains("tinystore.example: ") && site.status("local-tinystore-example") == "new");

    let response = site.form(&format!("discoveries/{brand}/ignore/"), "next=home");
    assert_eq!(response.headers()[header::LOCATION], "/");
    let page = site.get("discoveries/");
    assert!(page.contains("Brand SE ignored. The discovery list keeps it.") && page.contains("Un-ignore them"));
    let response = site.form("discoveries/999/ignore/", "");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let (_, page) = site.post("discoveries/pursue-all/", "");
    assert!(page.contains("2 Cases opened."));
    assert!(site.post("discoveries/pursue-all/", "").1.contains("Nothing to pursue"));
}

#[test]
fn several_are_decided_at_once_and_the_filter_stays() {
    let mut site = Site::new(World::imported());
    let ids = ["brand", "payco", "local-tinystore-example"].map(|slug| site.discovery(slug));
    let ticked = format!("discovery={}&discovery={}", ids[0], ids[1]);
    let decide = "discoveries/decide/";
    let (to, page) = site.post(decide, &format!("{ticked}&evidence=bulk&broker=&decision=ignore"));
    assert_eq!(to, site.url("discoveries/?evidence=bulk"));
    assert!(page.contains("2 Organizations ignored.") && !page.contains("/organizations/o/payco/"));
    let (_, page) = site.post(decide, &format!("{ticked}&decision=unignore"));
    assert!(page.contains("2 Organizations back on the list."));

    let (_, page) = site.post(decide, &format!("discovery={}&discovery={}&decision=pursue", ids[1], ids[2]));
    assert!(page.contains("1 Case opened. Its draft waits") && page.contains("tinystore.example: "));
    for decision in ["ignore", "unignore"] {
        site.post(decide, &format!("discovery={}&decision={decision}", ids[1])); // from a page that is out of date
        assert_eq!(site.status("payco"), "pursued");
    }
    assert!(site.post(decide, "decision=ignore").1.contains("Tick the Organizations first."));
    assert_eq!(site.form(decide, &format!("{ticked}&decision=x")).status(), StatusCode::NOT_FOUND);

    // Another Subject's are out of reach.
    let sam = add_subject(&mut site.world.db, "Sam").id;
    let path = format!("/mail/subjects/{sam}/discoveries/{}/ignore/", ids[0]);
    assert_eq!(site.send(Method::POST, &path, "", Vec::new()).status(), StatusCode::NOT_FOUND);
    let path = format!("/mail/subjects/{sam}/discoveries/decide/");
    let form = format!("discovery={}&decision=ignore", ids[0]);
    let form = site.send(Method::POST, &path, "application/x-www-form-urlencoded", form.into());
    assert!(site.follow(form).1.contains("Tick the Organizations first."));
    assert_eq!(site.status("brand"), "new");
    let path = format!("/mail/subjects/{sam}/mailboxes/1/connect/");
    assert_eq!(site.send(Method::GET, &path, "", Vec::new()).status(), StatusCode::NOT_FOUND);
}

#[test]
fn senders_are_assigned_and_ignored() {
    let site = Site::new(World::imported());
    let page = site.get("unassigned/");
    assert!(page.contains("The Daily Unknown") && page.contains("shared domain"));

    // With a language model, what the rules could not sort can be asked about.
    let llm = "INSERT INTO llm_llmsettings (id, enabled, base_url, model, api_key_encrypted, is_remote, updated_at) \
               VALUES (1, 1, 'http://127.0.0.1:1/v1', 'small', '', 0, '2026-01-01T00:00:00Z')";
    site.world.db.execute("DELETE FROM llm_llmsettings", []).unwrap();
    site.world.db.execute(llm, []).unwrap();
    let sort = format!("/llm/sort/sender/{}/", site.world.sender("beehiiv.com").id);
    assert!(!site.get("unassigned/").contains(&sort));
    for table in ["mail_unassignedsender", "mail_discovery"] {
        site.world.db.execute(&format!("UPDATE {table} SET evidence = 'none'"), []).unwrap();
    }
    assert!(site.get("unassigned/").contains(&sort));
    assert!(site.get("discoveries/").contains(&format!("/llm/sort/discovery/{}/", site.discovery("brand"))));
    let (news, podcast) = (site.world.sender("unknownnews.example").id, site.world.sender("beehiiv.com").id);
    assert!(site.get(&format!("unassigned/{news}/assign/?q=brand")).contains("value=\"brand\""));
    let (to, page) = site.post(&format!("unassigned/{news}/assign/"), "organization=nope");
    assert!(to.ends_with("/assign/") && page.contains("That Organization does not exist."));
    let (to, page) = site.post(&format!("unassigned/{news}/assign/"), "organization=brand");
    assert!(to == site.url("unassigned/") && page.contains("&lt;unknownnews.example&gt; assigned to Brand SE."));
    assert!(site.post(&format!("unassigned/{news}/assign/"), "organization=payco").1.contains("is already assigned"));

    site.post(&format!("unassigned/{podcast}/ignore/"), "");
    assert_eq!(site.world.sender("beehiiv.com").status, "ignored");
    site.post(&format!("unassigned/{podcast}/unignore/"), "");
    assert_eq!(site.world.sender("beehiiv.com").status, "open");
    // A shared domain never becomes an Organization.
    assert!(site.post(&format!("unassigned/{podcast}/assign/"), "create_stub=1").1.contains("does not exist"));

    let site = Site::new(World::imported());
    site.post(&format!("unassigned/{news}/assign/"), "create_stub=1");
    assert!(by_domain(&site.world.db, "unknownnews.example").unwrap().unwrap().is_stub());
    assert_eq!(site.world.emails("local-unknownnews-example"), 1);
}

// --- Connected mailboxes -------------------------------------------------------------------------

fn connection_form(port: i64, more: &str) -> String {
    format!("imap_host=LOCALHOST&imap_port={port}&smtp_host=localhost&smtp=587&username=alex%40example.org&{more}")
}

/// Says yes to an SMTP login, in plain text first and then with STARTTLS.
fn smtp() -> Server {
    Server::start(|peer| {
        peer.say("220 ready\r\n");
        while let Some(line) = peer.hear() {
            match line.split(' ').next().unwrap() {
                "EHLO" => peer.say("250-fake\r\n250-STARTTLS\r\n250 AUTH PLAIN\r\n"),
                "STARTTLS" => peer.say("220 go on\r\n") && peer.secure(),
                "AUTH" => peer.say("235 welcome\r\n"),
                _ => peer.say("221 bye\r\n"),
            };
        }
    })
}

#[test]
fn a_provider_fills_in_the_form() {
    let site = Site::new(World::new());
    let page = site.get("mailboxes/1/connect/");
    assert!(page.contains("?provider=fastmail") && !page.contains("value=\"posteo.de\""));
    let page = site.get("mailboxes/1/connect/?provider=posteo");
    assert!(page.contains("value=\"posteo.de\"") && page.contains("has no separate app passwords"));
    let email = |address: &str| {
        site.world.db.execute("UPDATE subjects_mailbox SET email = ?1", [address]).unwrap();
        site.get("mailboxes/1/connect/")
    };
    let page = email("alex@gmail.com");
    assert!(page.contains("value=\"imap.gmail.com\"") && page.contains("myaccount.google.com"));
    assert!(email("alex@outlook.com").contains("so a live connection is unlikely to work"));
    let response = site.send(Method::GET, &site.url("mailboxes/1/connection/"), "", Vec::new());
    assert_eq!(response.headers()[header::LOCATION], site.url("mailboxes/1/connect/"));
}

#[test]
fn a_connection_is_tested_saved_and_forgotten() {
    let site = Site::new(World::new());
    let connect = "mailboxes/1/connect/";
    let server = Fake::new([1]).start();
    let page = text(site.form(connect, &connection_form(server.port, "action=save&password=")));
    assert!(page.contains("Enter the app password."));
    for (wrong, problem) in [
        ("imap_host=imap.example.org%2Fx", "Enter the name of a server"),
        ("smtp_host=-a.example", "Enter the name of a server"),
        ("imap_port=70000", "Enter a number from 1 to 65535."),
        ("imap_port=0", "Enter a number from 1 to 65535."),
        ("smtp=25", "Choose one of the options."),
    ] {
        let form = connection_form(server.port, &format!("action=save&password=x&{wrong}"));
        assert!(text(site.form(connect, &form)).contains(problem), "{wrong}");
    }

    // Testing logs in and out, and keeps nothing.
    let password = format!("password={}", encode(PASSWORD));
    let page = text(site.form(connect, &connection_form(server.port, &format!("action=test&{password}"))));
    assert!(page.contains("IMAP: logged in and out.") && page.contains("the SMTP server localhost:587"), "{page}");
    assert!(page.contains("Enter the app password again to save.") && !page.contains(PASSWORD));
    assert_eq!(site.world.count("mail_mailboxconnection") + site.world.count("mail_importrun"), 0);
    let said = server.said();
    assert!(said.iter().all(|line| !["EXAMINE", "LIST", "UID"].iter().any(|verb| line.contains(verb))), "{said:?}");

    let (to, page) = site.post(connect, &connection_form(server.port, &format!("action=save&{password}")));
    assert!(to == site.url("mailboxes/1/connection/") && page.contains("is connected. Test the connection"));
    let stored = connections::of_mailbox(&site.world.db, 1).unwrap().unwrap();
    assert_eq!((stored.imap_host.as_str(), stored.smtp_port), ("localhost", 587));
    assert!(!stored.password_encrypted.contains(PASSWORD) && !page.contains(PASSWORD));
    assert_eq!(connections::password(&stored).unwrap().as_str(), PASSWORD);

    // Without a new password the stored one is used, for a test and when saving.
    assert!(site.get(connect).contains("Leave empty to keep the stored app password."));
    let page = text(site.form(connect, &connection_form(server.port, "action=test&password=")));
    assert!(page.contains("IMAP: logged in and out.") && !page.contains("Enter the app password again"));
    site.post(connect, &connection_form(server.port, "action=save&password="));
    let after = connections::of_mailbox(&site.world.db, 1).unwrap().unwrap();
    assert_eq!((after.id, after.password_encrypted), (stored.id, stored.password_encrypted));

    // The saved one is tested with its button, and the last problem is kept.
    let smtp = smtp();
    site.world.db.execute("UPDATE mail_mailboxconnection SET smtp_port = ?1", [smtp.port]).unwrap();
    let (_, page) = site.post("mailboxes/1/connection/test/", "");
    assert!(page.contains("IMAP: logged in and out.") && page.contains("SMTP: logged in and out."), "{page}");
    assert!(!page.contains("Last problem:"));
    site.world.db.execute_batch("UPDATE mail_mailboxconnection SET smtp_port = 1, imap_port = 1").unwrap();
    let (_, page) = site.post("mailboxes/1/connection/test/", "");
    let problem = page.split("Last problem:").nth(1).unwrap();
    assert!(problem.contains("IMAP server localhost:1") && problem.contains("SMTP server localhost:1"));
    assert!(site.get("connections/").contains("Problem: see the connection page"));

    site.post("mailboxes/1/connection/rescans/", "enabled=1");
    assert!(connections::of_mailbox(&site.world.db, 1).unwrap().unwrap().scheduled_rescans);
    let (_, page) = site.post("mailboxes/1/connection/rescans/", "enabled=0");
    assert!(page.contains("Scheduled re-scans are off."));
    let (to, page) = site.post("mailboxes/1/connection/disconnect/", "");
    assert!(to == site.url("connections/") && page.contains("Its app password is deleted."));
    assert_eq!(site.world.count("mail_mailboxconnection"), 0);
    assert_eq!(site.form("mailboxes/1/connection/scan/", "").status(), StatusCode::NOT_FOUND);
}

#[test]
fn scan_now_starts_a_scan_and_shows_what_came_of_it() {
    let site = Site::new(World::new());
    let server = Fake::new([1, 2]).start();
    let password = format!("action=save&password={}", encode(PASSWORD));
    site.post("mailboxes/1/connect/", &connection_form(server.port, &password));
    let response = site.form("mailboxes/1/connection/scan/", "");
    let run = ImportRun::latest(&site.world.db, site.world.alex.id).unwrap().unwrap();
    site.world.wait(&run);
    let (_, page) = site.follow(response);
    assert!(
        page.contains("The scan has started.") && page.contains("The last scan read 2 new messages: 0 authenticated")
    );
    runs::start(&site.world.db, &site.world.alex, "imap", Some(1), "").unwrap();
    let (_, page) = site.post("mailboxes/1/connection/scan/", "");
    assert!(
        page.contains("still running")
            && page.contains("A scan is running (0 messages so far).")
            && page.contains(" disabled>")
    );
}
