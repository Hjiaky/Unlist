// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! `smtp` against a fake server that speaks SMTP over TLS on a local socket.

use std::net::TcpListener;

use jiff::Timestamp;

use super::*;
use crate::{
    lifecycle::{DraftKind, State},
    model::{Channel, DraftStatus},
    wire::fake::{Peer, Server, trust_the_system},
};

const PASSWORD: &str = "app-password";

fn connection(port: i64, security: &str) -> Connection {
    Connection {
        id: 1,
        imap_host: String::new(),
        imap_port: 0,
        smtp_host: "localhost".into(),
        smtp_port: port,
        smtp_security: security.into(),
        username: "alex@example.org".into(),
        password_encrypted: String::new(),
        scheduled_rescans: false,
        folder: String::new(),
        uidvalidity: None,
        last_uid: 0,
        last_scan_at: None,
        last_attempt_at: None,
        last_error: String::new(),
        created_at: Timestamp::UNIX_EPOCH,
        mailbox_id: 1,
    }
}

fn draft() -> Draft {
    Draft {
        id: 1,
        kind: DraftKind::AccessRequest,
        lang: "de".into(),
        channel: Channel::Email,
        recipient: "privacy@acme.example".into(),
        sender: "alex@example.org".into(),
        subject_line: "Auskunft [Ref U-7KQ3]".into(),
        body: "Guten Tag,\n.\n..\n.x\nGrüße".into(),
        status: DraftStatus::Approved,
        return_state: State::Found,
        created_at: Timestamp::UNIX_EPOCH,
        approved_at: Some(Timestamp::UNIX_EPOCH),
        sent_on: None,
        message_id: "<x@example.org>".into(),
        case_id: 1,
        jurisdiction: "GDPR".into(),
    }
}

/// What the server says to each command, by its first word; "." is the end of the message. An
/// empty answer ends the connection, and "..." is silence.
type Script = &'static [(&'static str, &'static str)];

const USUAL: Script = &[
    ("", "220 ready"),
    ("EHLO", "250-fake\r\n250-STARTTLS\r\n250-AUTH LOGIN PLAIN\r\n250 SMTPUTF8"),
    ("STARTTLS", "220 go on"),
    ("AUTH", "235 welcome"),
    ("MAIL", "250 ok"),
    ("RCPT", "250 ok"),
    ("DATA", "354 go on"),
    (".", "250 taken"),
    ("QUIT", "221 bye"),
];

/// A server that answers as usual, but for some commands.
fn server(tls: bool, other: Script) -> Server {
    let talk = move |peer: &mut Peer| {
        let mut verb = String::new();
        loop {
            match other.iter().chain(USUAL).find(|(word, _)| *word == verb).map(|(_, answer)| *answer) {
                None => peer.say("500 what?\r\n"),
                Some("") => return,
                Some("...") => true,
                Some(answer) => peer.say(format!("{answer}\r\n")),
            };
            if verb == "STARTTLS" && !peer.secure() {
                return;
            }
            let Some(mut line) = peer.hear() else { return };
            while verb == "DATA" && line != "." {
                let Some(next) = peer.hear() else { return };
                line = next;
            }
            verb = line.split(' ').next().unwrap().to_owned();
        }
    };
    if tls { Server::with_tls(talk) } else { Server::start(talk) }
}

fn sent(other: Script) -> (Outcome, Vec<String>) {
    let server = server(true, other);
    (send(&connection(server.port, "ssl"), PASSWORD, &draft(), "Jürgen Example"), server.said())
}

fn why(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Sent => String::new(),
        Outcome::NoLogin(why) | Outcome::NotSent(why) | Outcome::Unknown(why) => why.to_string(),
    }
}

#[test]
fn sends_the_draft_exactly_as_the_file_holds_it() {
    let (outcome, said) = sent(&[]);
    assert_eq!(outcome, Outcome::Sent);
    let login = format!("AUTH PLAIN {}", base64(b"\0alex@example.org\0app-password"));
    let commands =
        ["EHLO [127.0.0.1]", &login, "MAIL FROM:<alex@example.org>", "RCPT TO:<privacy@acme.example>", "DATA"];
    assert_eq!(said[..5], commands);
    assert_eq!(said[said.len() - 2..], [".", "QUIT"]);
    let message: String = said[5..said.len() - 2]
        .iter()
        .map(|line| {
            assert!(line != ".");
            line.strip_prefix('.').unwrap_or(line).to_owned() + "\r\n"
        })
        .collect();
    assert_eq!(message.into_bytes(), outgoing::email(&draft(), "Jürgen Example", false));
}

#[test]
fn starttls_comes_before_the_password() {
    let server = server(false, &[]);
    assert_eq!(send(&connection(server.port, "starttls"), PASSWORD, &draft(), "Alex"), Outcome::Sent);
    let verbs: Vec<String> = server.said().iter().map(|line| line.split(' ').next().unwrap().to_owned()).collect();
    assert_eq!(verbs[..4], ["EHLO", "STARTTLS", "EHLO", "AUTH"]);
}

#[test]
fn without_tls_the_password_is_never_sent() {
    for (tls, security, other, wanted) in [
        // stripped on the way, refused, answered with something more, or never begun
        (false, "starttls", &[("EHLO", "250-fake\r\n250 AUTH PLAIN")][..], "the server does not offer STARTTLS"),
        (false, "starttls", &[("STARTTLS", "454 not now")], "refused a command: 454 not now."),
        (false, "starttls", &[("STARTTLS", "220 go on\r\n250 AUTH PLAIN")], "does not understand"),
        (false, "starttls", &[("STARTTLS", "220 go on\r\n")], "does not understand"),
        (false, "ssl", &[], "TLS with the SMTP server"),
        (true, "starttls", &[], "did not answer in time"),
    ] {
        let server = server(tls, other);
        let outcome = send(&connection(server.port, security), PASSWORD, &draft(), "Alex");
        assert!(matches!(outcome, Outcome::NoLogin(_)), "{outcome:?}");
        assert!(why(&outcome).contains(wanted), "{outcome:?}");
        assert!(
            !server.said().iter().any(|line| line.contains("AUTH") || line.contains("MAIL")),
            "{:?}",
            server.said()
        );
    }
    // The name is not that of the certificate, or nobody knows who signed it.
    let server = server(false, &[]);
    let wrong = Connection { smtp_host: "127.0.0.1".into(), ..connection(server.port, "starttls") };
    assert!(test_login(&wrong, PASSWORD).unwrap_err().to_string().contains("could not be verified"));
    trust_the_system();
    let refused = test_login(&connection(server.port, "starttls"), PASSWORD).unwrap_err().to_string();
    assert!(refused.contains("could not be verified"), "{refused}");
    assert_eq!(server.said(), ["EHLO [127.0.0.1]", "STARTTLS", "EHLO [127.0.0.1]", "STARTTLS"]);
}

#[test]
fn a_server_that_says_no_has_not_sent_it() {
    for other in [
        &[("", "554 go away")][..],
        &[("MAIL", "550 5.7.1 not you.")],
        &[("RCPT", "550 No such user")],
        &[("RCPT", "421 closing")],
        &[("DATA", "451 later")],
        &[(".", "554-this is\r\n554 spam")],
        &[("", "")],
        &[("EHLO", "")],
        &[("AUTH", "")],
        &[("AUTH", "...")],
    ] {
        let (outcome, _) = sent(other);
        // What goes wrong before the login says nothing about this email.
        let before = ["", "EHLO", "AUTH"].contains(&other[0].0);
        let right =
            if before { matches!(outcome, Outcome::NoLogin(_)) } else { matches!(outcome, Outcome::NotSent(_)) };
        assert!(right, "{other:?} {outcome:?}");
    }
    let refused = why(&sent(&[("RCPT", "550 5.1.1 No such user.")]).0);
    assert!(refused.ends_with(" refused a command: 550 5.1.1 No such user."), "{refused}");
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let outcome = send(&connection(port.into(), "ssl"), PASSWORD, &draft(), "Alex");
    assert!(matches!(outcome, Outcome::NoLogin(_)) && why(&outcome).contains("Could not reach the SMTP server"));
}

#[test]
fn a_connection_lost_while_sending_is_not_called_a_failure() {
    for other in [
        &[(".", "")][..],
        &[(".", "...")],
        &[(".", "what?")],
        &[(".", "354 go on")],
        // As in the Python build: whatever breaks after the login.
        &[("MAIL", "")],
        &[("RCPT", "")],
        &[("DATA", "")],
    ] {
        let (outcome, _) = sent(other);
        assert!(matches!(outcome, Outcome::Unknown(_)), "{other:?} {outcome:?}");
    }
    assert_eq!(sent(&[("QUIT", "")]).0, Outcome::Sent);
}

#[test]
fn a_refused_password_is_explained_and_not_repeated() {
    let (outcome, said) = sent(&[("AUTH", "535 5.7.8 bad: app-password")]);
    assert!(why(&outcome).contains("Outlook.com and Microsoft 365 generally require OAuth"));
    assert!(!format!("{outcome:?}").contains("app-password"));
    assert_eq!((said.len(), &*said[2]), (3, "QUIT"));
    let (outcome, _) = sent(&[("EHLO", "250-fake\r\n250 AUTH XOAUTH2")]);
    assert!(why(&outcome).ends_with(" refused a command: it offers no login that Unlist knows."));
}

#[test]
fn odd_user_names_and_passwords_arrive_as_they_are() {
    const LOGIN: Script = &[
        ("EHLO", "250-fake\r\n250 auth login"),
        ("AUTH", "334 VXNlcm5hbWU6"),
        ("asO8cmdlbiAiXA==", "334 UGFzc3dvcmQ6"), // jürgen "\
        ("U3RyYcOfZQ0KUVVJVA==", "235 welcome"),  // Straße, a line break, QUIT
    ];
    for other in [&[][..], LOGIN] {
        let server = server(true, other);
        let connection = Connection { username: "jürgen \"\\".into(), ..connection(server.port, "ssl") };
        assert_eq!(test_login(&connection, "Straße\r\nQUIT"), Ok(()));
        assert_eq!(server.said().len(), if other.is_empty() { 3 } else { 5 });
        assert!(test_login(&connection, "a\0b").is_err());
    }
}

#[test]
fn an_address_cannot_add_a_command_or_a_recipient() {
    let server = server(true, &[("EHLO", "250-fake\r\n250 AUTH PLAIN")]);
    let to = |recipient: &str| {
        let draft = Draft { recipient: recipient.into(), ..draft() };
        send(&connection(server.port, "ssl"), PASSWORD, &draft, "Alex")
    };
    for recipient in ["a@b.example>\r\nRCPT TO:<c@d.example", "a@b.example, c@d.example", "A <a@b.example>", "", "a"] {
        assert!(matches!(to(recipient), Outcome::NotSent(_)), "{recipient}");
    }
    assert!(server.said().is_empty());
    // The server does not know other letters in addresses; the usual one here does.
    assert!(why(&to("info@müller.example")).contains("plain letters"));
    let usual = self::server(true, &[]);
    let draft = Draft { recipient: "info@müller.example".into(), ..draft() };
    assert_eq!(send(&connection(usual.port, "ssl"), PASSWORD, &draft, "Alex"), Outcome::Sent);
    assert!(usual.said().contains(&"MAIL FROM:<alex@example.org> BODY=8BITMIME SMTPUTF8".to_owned()));
    assert!(usual.said().contains(&"To: info@müller.example".to_owned()));
}

#[test]
fn a_reply_without_end_is_stopped() {
    let server = Server::with_tls(|peer| {
        let many = "250-more\r\n".repeat(1000);
        while peer.say(&many) {}
    });
    let refused = test_login(&connection(server.port, "ssl"), PASSWORD).unwrap_err().to_string();
    assert!(refused.ends_with("sent more than Unlist accepts."), "{refused}");
}
