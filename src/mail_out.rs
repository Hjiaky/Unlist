// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Handing an approved email to the mail server of the Subject's live mailbox.

use rusqlite::{Connection as Db, params};

use crate::{
    cases::sending::{Approved, Delivery, mailbox_of},
    i18n::{Text, kept},
    mail::connections,
    model::{Case, Connection, Draft, Record, Subject},
    smtp::{self, Outcome},
};

/// The sender for `cases::sending::approve`, which checks the approval and stores the result.
///
/// An email the server refuses is the Subject's to send. If there is no server or no login, no email
/// leaves, and the drafts wait. What went wrong is kept on the connection, for its page.
pub fn send(db: &mut Db, email: &Approved) -> Delivery {
    let draft = email.draft();
    let (case, subject, connection) = match read(db, email) {
        Ok(Some(found)) => found,
        Ok(None) => return Delivery::NotSent,
        Err(error) => {
            crate::log!("could not read the connection for draft {}: {error}", draft.id);
            return Delivery::NotSent;
        }
    };
    let outcome = match connections::password(&connection) {
        Ok(password) => smtp::send(&connection, &password, draft, &subject.name),
        Err(problem) => Outcome::NoLogin(problem),
    };
    let (delivery, sentence, problem) = match outcome {
        Outcome::Sent => return Delivery::Sent,
        Outcome::NoLogin(problem) => {
            (Delivery::NotNow(problem.to_string()), "Sending {reference} failed: {problem}", problem)
        }
        Outcome::NotSent(problem) => (Delivery::NotSent, "Sending {reference} failed: {problem}", problem),
        Outcome::Unknown(problem) => {
            (Delivery::Unknown, "Sending {reference} was interrupted, it may have been sent: {problem}", problem)
        }
    };
    let text = Text::new(sentence).with("reference", case.reference).with("problem", problem);
    if let Err(error) = connections::record_problem(db, connection.id, Some(&text)) {
        crate::log!("could not keep the problem with a connection ({text}): {error}");
    }
    delivery
}

/// Why the server did not take a draft of this sender just now.
pub fn last_problem(db: &Db, draft: &Draft) -> rusqlite::Result<String> {
    let of_sender = "WHERE mailbox_id IN (SELECT m.id FROM subjects_mailbox m JOIN cases_case c \
                     ON c.subject_id = m.subject_id WHERE c.id = ?1 AND lower(m.email) = lower(?2))";
    let connection = Connection::first(db, of_sender, params![draft.case_id, draft.sender])?;
    Ok(connection.map(|connection| kept(&connection.last_error)).unwrap_or_default())
}

fn read(db: &Db, email: &Approved) -> rusqlite::Result<Option<(Case, Subject, Connection)>> {
    let case = Case::get(db, email.draft().case_id)?;
    let subject = Subject::get(db, case.subject_id)?;
    let mailboxes = subject.mailboxes(db)?;
    let Some(mailbox) = mailbox_of(email.draft(), &mailboxes).filter(|mailbox| mailbox.mode == "live") else {
        return Ok(None);
    };
    let usable = "WHERE mailbox_id = ?1 AND smtp_host != '' AND password_encrypted != ''";
    Ok(Connection::first(db, usable, [mailbox.id])?.map(|connection| (case, subject, connection)))
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, thread, time::Duration};

    use axum::{
        body::Body,
        extract::State,
        http::{Request, StatusCode},
        response::Response,
    };

    use crate::{
        cases::{change, open_case, sending},
        db,
        i18n::{kept, today},
        model::{Draft, Organization, Record, Subject},
        secrets, subjects,
        web::{App, Mode, respond},
        wire::fake::{Peer, Server},
    };

    const HOST: &str = "127.0.0.1:4711";

    /// A mail server that takes its time over every email, refuses "no@" and hangs up on "lost@".
    fn server() -> Server {
        Server::with_tls(|peer: &mut Peer| {
            peer.say("220 ready\r\n");
            let mut lost = false;
            while let Some(line) = peer.hear() {
                let answer = match line.split(' ').next().unwrap() {
                    "EHLO" => "250-fake\r\n250 AUTH PLAIN",
                    "AUTH" => "235 welcome",
                    "RCPT" if line.contains("<no@") => "550 nobody here",
                    "DATA" => {
                        peer.say("354 go on\r\n");
                        while peer.hear().is_some_and(|line| line != ".") {}
                        thread::sleep(Duration::from_millis(300));
                        if lost {
                            return;
                        }
                        "250 taken"
                    }
                    _ => "250 ok",
                };
                lost = line.contains("<lost@");
                peer.say(format!("{answer}\r\n"));
            }
        })
    }

    struct Home {
        app: Arc<App>,
        cookie: String,
        server: Server,
        _folder: tempfile::TempDir,
    }

    impl Home {
        /// Alex with a live mailbox, and a draft to each of these addresses, numbered from 1.
        fn new(addresses: &[&str]) -> Self {
            let (folder, server) = (tempfile::tempdir().unwrap(), server());
            let mut db = db::open(&folder.path().join(db::FILE)).unwrap();
            let alex = subjects::add(&mut db, "Alex Example", "DE", "alex@example.org", None, "").unwrap();
            let subject = Subject::get(&db, alex).unwrap();
            subjects::record_consent(&mut db, &subject, "subject").unwrap();
            db.execute("UPDATE subjects_mailbox SET mode = 'live'", []).unwrap();
            db.execute(
                "INSERT INTO mail_mailboxconnection (imap_host, imap_port, smtp_host, smtp_port, smtp_security, \
                 username, password_encrypted, scheduled_rescans, folder, last_uid, last_error, created_at, mailbox_id) \
                 VALUES ('', 993, 'localhost', ?1, 'ssl', 'alex', ?2, 0, '', 0, '', '2027-01-01T12:00:00Z', 1)",
                (server.port, secrets::encrypt("app-password", "mailbox 1 at  and localhost").unwrap()),
            )
            .unwrap();
            for (number, address) in addresses.iter().enumerate() {
                let mut organization = Organization::blank(&format!("o{number}"), &format!("Organization {number}"));
                organization.email = (*address).to_owned();
                organization.save(&db).unwrap();
                let data = folder.path();
                change(&mut db, |db| open_case(db, data, alex, organization.id, false, today())).unwrap();
            }
            let app = Arc::new(App::new(Mode::App { host: HOST.into() }, folder.path().to_owned()));
            let cookie = format!("unlist_session={}", app.sessions.start());
            Self { app, cookie, server, _folder: folder }
        }

        fn db(&self) -> rusqlite::Connection {
            db::connect(&self.app.data.join(db::FILE)).unwrap()
        }

        /// What the page that lists every recipient would send.
        fn confirmation(&self) -> String {
            let db = self.db();
            Draft::all(&db, "ORDER BY id", []).unwrap().iter().fold("confirm=yes".to_owned(), |form, draft| {
                let seen = sending::fingerprint(&db, draft).unwrap();
                format!("{form}&draft={0}&seen-{0}={seen}", draft.id)
            })
        }

        async fn post(&self, path: &str, body: &str) -> Response {
            let request = Request::post(path)
                .header("host", HOST)
                .header("origin", format!("http://{HOST}"))
                .header("cookie", &self.cookie)
                .header("content-type", "application/x-www-form-urlencoded");
            respond(State(self.app.clone()), request.body(Body::from(body.to_owned())).unwrap()).await
        }

        fn said(&self) -> String {
            let said = self.app.sessions.take_said(self.cookie.split_once('=').unwrap().1);
            said.into_iter().map(|(_, text)| text + "\n").collect()
        }

        fn statuses(&self) -> Vec<&'static str> {
            Draft::all(&self.db(), "ORDER BY id", []).unwrap().iter().map(|draft| draft.status.as_str()).collect()
        }

        /// How many emails the server was given, and to whom.
        fn taken(&self) -> Vec<String> {
            let said = self.server.said();
            let data = said.iter().filter(|line| *line == "DATA").count();
            let to: Vec<String> = said.iter().filter(|line| line.starts_with("RCPT")).cloned().collect();
            assert!(data <= to.len());
            to
        }
    }

    #[tokio::test]
    async fn clicking_twice_and_reloading_send_nothing_twice() {
        let home = Home::new(&["a@one.example", "b@two.example", "c@three.example"]);
        let form = home.confirmation();
        // Two at the same moment: each email goes out once, whichever request sends it.
        let (first, second) = tokio::join!(home.post("/approve/", &form), home.post("/approve/", &form));
        assert_eq!((first.status(), second.status()), (StatusCode::SEE_OTHER, StatusCode::SEE_OTHER));
        let said = home.said();
        assert_eq!(said.matches("not approved. Only a draft awaiting approval can be approved.").count(), 3, "{said}");
        home.post("/approve/", &form).await; // the page is loaded again
        let mut to = home.taken();
        to.sort();
        assert_eq!(to, ["RCPT TO:<a@one.example>", "RCPT TO:<b@two.example>", "RCPT TO:<c@three.example>"]);
        assert_eq!(home.statuses(), ["sent"; 3]);
    }

    #[tokio::test]
    async fn one_draft_approved_twice_at_the_same_moment_leaves_once() {
        let home = Home::new(&["a@one.example"]);
        let seen = sending::fingerprint(&home.db(), &Draft::get(&home.db(), 1).unwrap()).unwrap();
        let form = format!("seen={seen}");
        let path = "/cases/drafts/1/approve/";
        tokio::join!(home.post(path, &form), home.post(path, &form), home.post(path, &form));
        assert_eq!(home.taken().len(), 1);
        let said = home.said();
        assert!(said.contains("Approved and sent to a@one.example."), "{said}");
        assert_eq!(said.matches("Only a draft awaiting approval can be approved.").count(), 2, "{said}");
    }

    #[tokio::test]
    async fn what_goes_wrong_with_one_does_not_stop_the_others() {
        let home = Home::new(&["no@one.example", "lost@two.example", "c@three.example", "d@four.example"]);
        let form = home.confirmation();
        home.db().execute("UPDATE cases_draft SET body = 'changed' WHERE id = 4", []).unwrap();
        let answer = home.post("/approve/", &form).await;
        assert_eq!(answer.headers()["location"], "/#h-send");
        assert_eq!(home.statuses(), ["handed_over", "approved", "sent", "awaiting_approval"]);
        let said = home.said();
        for part in [
            "): not sent. ",
            "550 nobody here",
            "Organization 1: sending was interrupted.",
            "): not approved. The draft was changed after this page was loaded.",
            "1 email sent.",
            "1 letter is approved, but not sent yet.",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        let problem: String =
            home.db().query_row("SELECT last_error FROM mail_mailboxconnection", [], |row| row.get(0)).unwrap();
        let problem = kept(&problem);
        assert!(problem.starts_with("Sending U-") && problem.contains("it may have been sent"), "{problem}");
    }

    #[tokio::test]
    async fn without_a_server_or_a_login_the_drafts_wait() {
        let home = Home::new(&["a@one.example", "b@two.example", "c@three.example"]);
        let (form, port) = (home.confirmation(), home.server.port);
        let set = |what: &str| home.db().execute(&format!("UPDATE mail_mailboxconnection SET {what}"), []).unwrap();
        let sealed = |place: &str| secrets::encrypt("app-password", place).unwrap();
        let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        for (broken, mended, why) in [
            (format!("smtp_port = {nobody}"), format!("smtp_port = {port}"), "Could not reach the SMTP server"),
            (
                format!("password_encrypted = '{}'", sealed("mailbox 1 at  and elsewhere")), // for another server
                format!("password_encrypted = '{}'", sealed("mailbox 1 at  and localhost")),
                "The stored app password cannot be read",
            ),
        ] {
            set(&broken);
            home.post("/approve/", &form).await;
            assert_eq!(home.statuses(), ["awaiting_approval"; 3]);
            let said = home.said();
            assert!(
                said.contains(why) && said.contains("2 more emails from alex@example.org were not tried"),
                "{said}"
            );
            assert!(home.server.said().is_empty());
            set(&mended);
        }
        // Approved again, each leaves once.
        home.post("/approve/", &form).await;
        assert_eq!((home.statuses(), home.taken().len()), (vec!["sent"; 3], 3));
    }

    #[tokio::test]
    async fn a_refused_email_says_why() {
        let home = Home::new(&["no@one.example"]);
        let seen = sending::fingerprint(&home.db(), &Draft::get(&home.db(), 1).unwrap()).unwrap();
        home.post("/cases/drafts/1/approve/", &format!("seen={seen}")).await;
        assert_eq!(home.statuses(), ["handed_over"]);
        let said = home.said();
        assert!(said.contains("550 nobody here") && said.contains("Approved, but not sent yet."), "{said}");
    }
}
