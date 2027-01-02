// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Mail as nobody should send it: nothing panics, nothing takes long, and where this program reads
//! a broken message otherwise than the Python code did, it does so on purpose.

use std::{
    collections::HashSet,
    io::{self, BufReader, Read},
    time::{Duration, Instant},
};

use serde_json::Value;
use unlist::{
    mbox,
    message::{self, Message},
    reply_text::{self, html_to_text},
    scanner::{self, Evidence, ScanResult, Skip, html_has_order_markup, scan},
};

const AUTH: &str = "Authentication-Results: mx.example.net; dmarc=pass header.from=shop.example\n";

fn scanned(raw: impl AsRef<[u8]>) -> ScanResult {
    scan(&Message::read(raw.as_ref()), &HashSet::new())
}

/// Everything that reads a message.
fn read_all(raw: &[u8]) {
    let message = Message::read(raw);
    let found = scan(&message, &HashSet::new());
    assert!(!found.authenticated || found.sender_domain.is_some());
    let parsed = reply_text::parse(&message);
    parsed.dedup_key();
    parsed.codes();
    parsed.received_on();
    let body = reply_text::body_text(&message);
    let files = reply_text::file_parts(&message);
    reply_text::rules_suggestion(&parsed.subject_line, &body, !files.is_empty());
}

/// xorshift64: the same numbers at every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit.max(1) as u64) as usize
    }
}

#[test]
fn damaged_and_random_messages_are_read_without_a_panic() {
    const PIECES: [&[u8]; 42] = [
        b"\n",
        b"\r\n",
        b"\n\n",
        b"\r",
        b" ",
        b":",
        b";",
        b"\"",
        b"\\",
        b"(",
        b")",
        b"<",
        b">",
        b"@",
        b",",
        b"=",
        b"=?",
        b"?=",
        b"=?utf-8?q?",
        b"=?utf-16?b?",
        b"\xff",
        b"\xc3",
        b"\0",
        b"--b",
        b"--b--",
        b"From ",
        b"From: a@shop.example",
        b"Subject: ",
        b"Date: 3 Mar 2025 10:15:00 +",
        b"Content-Type: multipart/mixed; boundary=b",
        b"Content-Type: message/rfc822",
        b"Content-Type: text/html; charset=",
        b"Content-Transfer-Encoding: base64",
        b"Authentication-Results: mx; dkim=pass header.d=",
        b"Content-Type: message/delivery-status",
        b"Action: failed",
        b"&#",
        b"&auml",
        b"<script type=\"application/ld+json\">",
        b"{\"@type\": \"Order\"}",
        b"<!--",
        b"U-7KQ3",
    ];
    let messages: Value = serde_json::from_slice(&std::fs::read("tests/golden/messages.json").unwrap()).unwrap();
    let messages: Vec<Vec<u8>> = messages
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[0].as_str().unwrap().chars().map(|c| u32::from(c) as u8).collect())
        .collect();
    let mut random = Random(20_270_101);
    let (started, mut slowest) = (Instant::now(), Duration::ZERO);
    let mut count = 0;
    while count < 6000 || started.elapsed() < Duration::from_secs(1) {
        let mut raw = if count % 4 == 0 { Vec::new() } else { messages[random.below(messages.len())].clone() };
        for _ in 0..random.below(if raw.is_empty() { 60 } else { 8 }) {
            let (at, length) = (random.below(raw.len() + 1), random.below(40));
            let end = (at + length).min(raw.len());
            match random.below(4) {
                0 => drop(raw.drain(at..end)),
                1 => raw.extend_from_within(at..end),
                2 if at < raw.len() => raw[at] = random.below(256) as u8,
                _ => drop(raw.splice(at..at, PIECES[random.below(PIECES.len())].iter().copied())),
            }
        }
        let one = Instant::now();
        read_all(&raw);
        for found in mbox::messages(raw.as_slice()) {
            read_all(&found.unwrap().unwrap().bytes);
        }
        slowest = slowest.max(one.elapsed());
        count += 1;
    }
    assert!(slowest < Duration::from_secs(1), "{slowest:?}");
    assert!(started.elapsed() < Duration::from_secs(60), "{:?}", started.elapsed());
}

#[test]
fn hostile_input_takes_linear_time() {
    let many = |piece: &str, size: usize| piece.repeat(size / piece.len());
    let from = |value: String| format!("{AUTH}From: {value}\n\nx").into_bytes();
    let nested = |head: &str, depth: usize| (0..depth).map(|n| head.replace('#', &n.to_string())).collect::<String>();
    let html = |body: String| format!("Content-Type: text/html\n{AUTH}From: a@shop.example\n\n{body}").into_bytes();
    let text = |body: String| format!("From: a@shop.example\n\n{body}").into_bytes();
    let auth = |value: String| format!("Authentication-Results: {value}\nFrom: a@shop.example\n\nx").into_bytes();
    let report = "Content-Type: multipart/report; report-type=delivery-status; boundary=b\n\n--b\nContent-Type: ";
    let inputs: Vec<(&str, Vec<u8>)> = vec![
        ("headers", many("a:\n", 4_000_000).into_bytes()),
        ("one header", format!("Subject: {}\n\n", many("=?utf-8?q?a?= ", 4_000_000)).into_bytes()),
        ("open words", format!("Subject: {}\n\n", many("=?utf-8?q?", 4_000_000)).into_bytes()),
        ("folded lines", format!("Subject: x\n{}\n", many(" y\n", 4_000_000)).into_bytes()),
        ("senders", many("From: a@shop.example, b\n", 1_000_000).into_bytes()),
        ("open comments", from(many("(", 1_000_000))),
        ("open quotes", from(many("\"\\", 1_000_000))),
        ("groups", from(many("a:", 1_000_000))),
        ("routes", from(many("<@a:", 1_000_000))),
        ("commas", from(many("a@b,", 1_000_000))),
        ("brackets", auth(many("(", 1_000_000))),
        ("escaped quotes", auth(many("\\\"=", 1_000_000))),
        ("quoted values", auth(many("a=\"b\" ", 1_000_000))),
        ("results", auth(many("dkim=pass a=b ", 1_000_000))),
        ("multiparts", nested("Content-Type: multipart/mixed; boundary=b#\n\n--b#\n", 20_000).into_bytes()),
        ("attached messages", nested("Content-Type: message/rfc822\n\n", 50_000).into_bytes()),
        (
            "parts",
            format!("Content-Type: multipart/mixed; boundary=b\n\n{}", many("--b\n\nx\n", 4_000_000)).into_bytes(),
        ),
        ("boundaries", format!("Content-Type: multipart/mixed; boundary=b\n\n{}", many("--b", 4_000_000)).into_bytes()),
        (
            "recipients",
            format!("{report}message/delivery-status\n\n{}", many("Action: delayed\n\n", 4_000_000)).into_bytes(),
        ),
        ("scripts", html(many("<script ", 2_000_000))),
        ("json scripts", html(many("<script type=\"application/ld+json\">", 2_000_000))),
        ("json", html(format!("<script type='application/ld+json'>{}</script>", many("[", 1_000_000)))),
        ("json type", html(format!("<script type='application/ld+json'>\"@type\":{}</script>", many(" ", 1_900_000)))),
        ("microdata", html(format!("itemtype={}", many(" ", 2_000_000)))),
        ("open tags", html(many("<a b=\"", 2_000_000))),
        ("odd quotes", html(many("<a b ='", 2_000_000))),
        ("attributes", html(format!("<a {}", many("b=c ", 2_000_000)))),
        ("comments", html(many("<!--", 2_000_000))),
        ("end tags", html(format!("<title>{}", many("</titl", 2_000_000)))),
        ("references", html(many("&", 2_000_000))),
        ("long reference", html(format!("&#{}", many("1", 2_000_000)))),
        ("quotes", html(many("<blockquote>a\n", 2_000_000))),
        ("lines", text(many("\n", 4_000_000))),
        ("quoted lines", text(many("> a\n", 4_000_000))),
        ("wrote", text(many("On a wrote ", 4_000_000))),
        ("which data", text(many("welche daten ", 1_000_000))),
        ("full stops", text(many("cannot delete. ", 1_000_000))),
        ("codes", format!("Subject: {}\n\n", many("U-7KQ3", 1_000_000)).into_bytes()),
    ];
    for (name, raw) in inputs {
        let started = Instant::now();
        read_all(&raw);
        println!("{name}: {:?}", started.elapsed());
        // Quadratic steps took minutes. The limit is generous: this is a build without optimisation.
        assert!(started.elapsed() < Duration::from_secs(20), "{name}: {:?}", started.elapsed());
    }
}

#[test]
fn an_mbox_may_be_larger_than_the_memory() {
    /// A file that is never written anywhere: one small message, one too large, one small.
    fn file(large: u64) -> impl Read {
        let message = |n: u8| format!("From x\nFrom: a@shop.example\nSubject: {n}\n\n").into_bytes();
        io::Cursor::new(message(1))
            .chain(io::Cursor::new(message(2)))
            .chain(io::repeat(b'x').take(large))
            .chain(io::Cursor::new([b"\n\n".to_vec(), message(3)].concat()))
    }
    let found: Vec<Option<mbox::Raw>> =
        mbox::messages(BufReader::new(file(70 * 1024 * 1024))).collect::<io::Result<_>>().unwrap();
    let subjects: Vec<Option<String>> =
        found.iter().map(|raw| raw.as_ref().map(|raw| raw.read().headers.text("Subject"))).collect();
    assert_eq!(subjects, [Some("1".to_owned()), None, Some("3".to_owned())]);

    // An endless envelope line is no message either.
    let found: Vec<_> = mbox::messages(BufReader::new(io::Cursor::new(b"From ").chain(io::repeat(b' ').take(200_000))))
        .map(|raw| raw.unwrap().unwrap().bytes)
        .collect();
    assert_eq!(found, [b""]);

    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("gone"))
        }
    }
    assert!(matches!(&mbox::messages(BufReader::new(Broken)).collect::<Vec<_>>()[..], [Err(_)]));
}

#[test]
fn only_the_topmost_result_of_a_well_formed_header_is_trusted() {
    let sender = "From: Shop <hello@shop.example>\n";
    for (raw, trusted) in [
        (format!("{AUTH}{sender}\n"), true),
        (format!("authentication-RESULTS: mx; dkim=pass\r\n\theader.d=mail.shop.example\r\n{sender}\r\n"), true),
        (format!("Authentication-Results: mx; dmarc=fail header.from=shop.example\n{AUTH}{sender}\n"), false),
        (format!("Authentication-Results:\n{AUTH}{sender}\n"), false),
        (format!("{sender}\n{AUTH}"), false), // in the body
        (format!("{sender}no header\n{AUTH}"), false),
        (format!("{sender}Space : x\n{AUTH}\n"), false),
        (format!("Content-Type: message/rfc822\n{sender}\n{AUTH}"), false),
        (format!("{AUTH}From: bob@evil.example <hello@shop.example>\n\n"), false),
        (format!("{AUTH}From: hello@shop.example@evil.example\n\n"), false),
        (format!("{AUTH}From: \"hello@shop.example\" <b@evil.example>\n\n"), false),
        (format!("{AUTH}From: hello@shöp.example\n\n"), false),
    ] {
        assert_eq!(scanned(&raw).authenticated, trusted, "{raw}");
    }
    for space in [b"\x85", b"\xa0"] {
        let raw = [AUTH.as_bytes(), b"From: a@shop.example", space, b"\n\n"].concat();
        assert_eq!(scanned(raw).skip, Some(Skip::NoSender)); // Latin-1 white space, not trimmed away
    }
}

#[test]
fn differences_from_python_are_on_purpose() {
    let text_of = |raw: &[u8]| reply_text::body_text(&Message::read(raw));
    // Letters without a charset are UTF-8 or Latin-1, in names as well as in subject lines. In the
    // domain of an address nobody can tell, and the address counts as none.
    for name in ["Müller".as_bytes(), b"M\xfcller"] {
        let raw = [AUTH.as_bytes(), b"From: ", name, b" <a@shop.example>\n\n"].concat();
        assert_eq!(scanned(raw).display_name, "Müller");
    }
    assert_eq!(scanned("From: a@müller.example\n\n").skip, Some(Skip::NoSender));
    // "us-ascii" with other letters in it is read as UTF-8, and a wrong charset leaves the text as it came.
    assert_eq!(message::text(b"=?us-ascii?Q?K=C3=B6ln?="), "Köln");
    assert_eq!(text_of("Content-Type: text/plain; charset=us-ascii\n\nKöln".as_bytes()), "Köln");
    assert_eq!(message::text(b"=?utf-7?Q?Your_order_+2AA-?="), "=?utf-7?Q?Your_order_+2AA-?=");
    assert_eq!(message::text(b"=?unicode-escape?Q?=5Cud800?="), "=?unicode-escape?Q?=5Cud800?=");
    // A name of a part nobody closed the quotes of, and an attached message that is encoded.
    let open = "Content-Type: multipart/mixed; boundary=\"b\n\n--b\nContent-Type: text/plain\n\nHi\n--b--\n";
    assert_eq!(text_of(open.as_bytes()), "Hi");
    let encoded = format!(
        "From: mailer-daemon@shop.example\nContent-Type: multipart/report; report-type=delivery-status; boundary=b\n\n\
         --b\nContent-Type: message/rfc822\nContent-Transfer-Encoding: base64\n\n{}\n--b--\n",
        "TWVzc2FnZS1JRDogPEExQHguZXhhbXBsZT4KCkhpCg==" // Message-ID: <A1@x.example>
    );
    let report = reply_text::parse(&Message::read(encoded.as_bytes())).report.unwrap();
    assert_eq!(report.original_ids, ["a1@x.example"]);
    // But where the headers end, they end for the parts too.
    for end in ["\nno header\n", "\r+0100\n"] {
        let raw = format!("From: a@shop.example\nX: y{end}Content-Type: text/html\n\n<p>Hi");
        assert!(text_of(raw.as_bytes()).ends_with("<p>Hi"), "{raw:?}");
    }
    // A <head> that nobody closed ends where the <body> starts.
    assert_eq!(html_to_text("<head><title>T</title><body><p>Your data"), "Your data");
}

#[test]
fn markup_within_broken_or_deep_json_counts() {
    let script = |json: &str| html_has_order_markup(&format!("<script type=\"application/ld+json\">{json}</script>"));
    assert!(script("{\"@type\": \"LodgingReservation\", broken"));
    assert!(script("{\"a\": {\"@type\": [\"Thing\", \"http://schema.org/Invoice\"]}}"));
    assert!(!script(&format!("{}{{\"@type\": \"Order\"}}{}", "[".repeat(25), "]".repeat(25))));
    assert!(!script("{\"@type\": \"Ordered\"}"));
}

#[test]
fn evidence_has_an_order() {
    assert!(Evidence::OrderMarkup < Evidence::Transaction && Evidence::Bulk < Evidence::None);
    assert!(Evidence::Account.is_account_or_better() && !Evidence::Bulk.is_account_or_better());
    assert!(scanner::is_personal_domain("mail.hotmail.co.uk") && !scanner::is_personal_domain("shop.example"));
}
