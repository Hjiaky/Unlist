// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! `imap` against a fake server that speaks IMAP over TLS on a local socket.

use std::{collections::BTreeMap, io::Write, net::TcpListener, thread, time::Instant};

use jiff::Timestamp;

use super::*;
use crate::wire::fake::{Peer, Server, trust_the_system};

const USER: &str = "alex@example.org";
pub const PASSWORD: &str = "app-password";

fn connection(port: i64) -> Connection {
    Connection {
        id: 1,
        imap_host: "localhost".into(),
        imap_port: port,
        smtp_host: String::new(),
        smtp_port: 0,
        smtp_security: String::new(),
        username: USER.into(),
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

fn mail(number: i64) -> Vec<u8> {
    format!("From: \"Sender\" <newsletter@bigshop.de>\r\nSubject: {number}\r\n\r\nBODYSECRET {number}\r\n").into_bytes()
}

fn headers(number: i64) -> String {
    format!(
        "Received: by the IMAP server; 17-Jul-2024 02:44:25 +0200\r\n\
         From: \"Sender\" <newsletter@bigshop.de>\r\nSubject: {number}\r\n\r\n"
    )
}

#[derive(Clone)]
pub struct Folder {
    pub name: &'static str,
    pub flags: &'static str,
    pub validity: u32,
    pub messages: BTreeMap<i64, Vec<u8>>,
}

/// An honest server.
#[derive(Clone)]
pub struct Fake {
    pub user: String,
    pub password: String,
    pub can: &'static str,
    pub next: bool,  // says UIDNEXT
    pub full: bool,  // sends whole messages; else it hangs up when asked for one
    pub breaks: i64, // hangs up before it sends the headers of this message
    pub folders: Vec<Folder>,
}

impl Fake {
    pub fn new(uids: impl IntoIterator<Item = i64>) -> Self {
        let messages = uids.into_iter().map(|uid| (uid, mail(uid))).collect();
        Self {
            user: USER.into(),
            password: PASSWORD.into(),
            can: "IMAP4rev1 AUTH=PLAIN SPECIAL-USE",
            next: true,
            full: true,
            breaks: i64::MAX,
            folders: vec![Folder { name: "INBOX", flags: "\\HasNoChildren", validity: 7, messages }],
        }
    }

    pub fn start(self) -> Server {
        Server::with_tls(move |peer| {
            peer.say("* OK Fake IMAP ready\r\n");
            self.talk(peer);
        })
    }

    fn talk(&self, peer: &mut Peer) -> Option<()> {
        let mut open: Option<&Folder> = None;
        loop {
            let line = peer.hear()?;
            let (tag, command) = line.split_once(' ')?;
            let verb = command.split(' ').next()?;
            let answer = match verb {
                "CAPABILITY" => format!("* CAPABILITY {}\r\n{tag} OK done\r\n", self.can),
                "LOGIN" => {
                    let mut rest = command[6..].to_owned();
                    let user = astring(peer, &mut rest);
                    let password = astring(peer, &mut rest);
                    assert_eq!(rest, "");
                    self.welcome(tag, &user, &password)
                }
                "AUTHENTICATE" => {
                    assert_eq!(command, "AUTHENTICATE PLAIN");
                    peer.say("+ \r\n");
                    let wanted = base64(format!("\0{}\0{}", self.user, self.password).as_bytes());
                    let right = peer.hear()? == wanted;
                    self.welcome(tag, if right { &self.user } else { "" }, &self.password)
                }
                "LIST" => {
                    assert_eq!(command, r#"LIST "" "*""#);
                    let line = |folder: &Folder| format!("* LIST ({}) \"/\" \"{}\"\r\n", folder.flags, folder.name);
                    self.folders.iter().map(line).collect::<String>() + &format!("{tag} OK done\r\n")
                }
                "EXAMINE" => {
                    let name = astring(peer, &mut command[8..].to_owned());
                    open = self.folders.iter().find(|folder| folder.name == name);
                    match open {
                        None => format!("{tag} NO no such folder\r\n"),
                        Some(Folder { validity, messages, .. }) => {
                            let next = messages.last_key_value().map_or(1, |(uid, _)| uid + 1);
                            let next = if self.next { format!("* OK [UIDNEXT {next}] ok\r\n") } else { String::new() };
                            let count = messages.len();
                            format!(
                                "* FLAGS (\\Seen $Junk)\r\n* {count} EXISTS\r\n* OK [UIDVALIDITY {validity}] ok\r\n{next}\
                                 {tag} OK [READ-ONLY] done\r\n"
                            )
                        }
                    }
                }
                "UID" if !self.full && command.ends_with("(UID BODY.PEEK[])") => return None,
                "UID" => {
                    if !self.fetch(peer, open?, command) {
                        return None;
                    }
                    format!("{tag} OK done\r\n")
                }
                "LOGOUT" => format!("* BYE bye\r\n{tag} OK done\r\n"),
                _ => format!("{tag} BAD unknown command\r\n"),
            };
            peer.say(answer);
        }
    }

    fn welcome(&self, tag: &str, user: &str, password: &str) -> String {
        if (user, password) == (&self.user, &self.password) {
            format!("{tag} OK logged in\r\n")
        } else {
            format!("{tag} NO [AUTHENTICATIONFAILED] no {password}\r\n") // as rude as it gets
        }
    }

    /// False if the connection breaks in the middle of it.
    fn fetch(&self, peer: &mut Peer, folder: &Folder, command: &str) -> bool {
        let mut parts = command.splitn(4, ' ').skip(2);
        let range = parts.next().unwrap();
        let items = parts.next().unwrap();
        let (low, high) = range.split_once(':').unwrap_or((range, range));
        let mut out = Vec::new();
        for (uid, raw) in folder.messages.range(low.parse::<i64>().unwrap()..=high.parse().unwrap()) {
            if items == HEADER_FETCH {
                if *uid >= self.breaks {
                    peer.say(out);
                    return false;
                }
                let end = raw.windows(4).position(|four| four == b"\r\n\r\n").unwrap() + 4;
                let section = HEADER_FETCH.split("BODY.PEEK[").nth(1).unwrap().strip_suffix(")").unwrap();
                let start = format!(
                    "* 9 FETCH (FLAGS () UID {uid} INTERNALDATE \"17-Jul-2024 02:44:25 +0200\" BODY[{section} {{{end}}}\r\n"
                );
                out.extend([start.as_bytes(), &raw[..end], b")\r\n"].concat());
            } else {
                assert_eq!(items, "(UID BODY.PEEK[])");
                out.extend([format!("* 9 FETCH (BODY[] {{{}}}\r\n", raw.len()).as_bytes(), raw].concat());
                out.extend(format!(" UID {uid} FLAGS (\\Seen ($Odd \"x)\")))\r\n").as_bytes()); // the UID after the text
            }
        }
        peer.say(out);
        true
    }
}

/// Read a quoted string or a literal, and the space after it.
fn astring(peer: &mut Peer, rest: &mut String) -> String {
    if let Some(length) = rest.strip_prefix('{') {
        let length = length.strip_suffix('}').unwrap().parse().unwrap();
        peer.say("+ go on\r\n");
        let value = String::from_utf8(peer.hear_bytes(length)).unwrap();
        let after = peer.hear().unwrap();
        *rest = after.strip_prefix(' ').unwrap_or(&after).to_owned();
        return value;
    }
    let mut chars = rest.strip_prefix('"').unwrap().chars();
    let mut value = String::new();
    loop {
        match chars.next().unwrap() {
            '"' => break,
            '\\' => value.push(chars.next().unwrap()),
            char => value.push(char),
        }
    }
    let after = chars.as_str().to_owned();
    *rest = after.strip_prefix(' ').unwrap_or(&after).to_owned();
    value
}

/// A server that logs anyone in, opens an INBOX, and then answers every command with `talk`.
fn odd(talk: impl Fn(&mut Peer, &str, &str) + Send + 'static) -> Server {
    Server::with_tls(move |peer| {
        peer.say("* OK ready\r\n");
        while let Some(line) = peer.hear() {
            let (tag, command) = line.split_once(' ').unwrap();
            match command.split(' ').next().unwrap() {
                "EXAMINE" => peer
                    .say(format!("* 3 EXISTS\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 9] ok\r\n{tag} OK done\r\n")),
                "UID" => {
                    talk(peer, tag, command);
                    true
                }
                _ => peer.say(format!("{tag} OK done\r\n")),
            };
        }
    })
}

fn uids(server: &Server, after: i64) -> Vec<i64> {
    let mut mailbox = open(&connection(server.port), PASSWORD).unwrap();
    mailbox.headers_after(after).map(|message| message.unwrap().uid).collect()
}

fn fetches(server: &Server) -> Vec<String> {
    let ranges = |line: String| line.split("UID FETCH ").nth(1)?.split(' ').next().map(str::to_owned);
    server.said().into_iter().filter_map(ranges).collect()
}

/// What goes wrong in a scan.
fn problem(server: &Server) -> String {
    let scan = || open(&connection(server.port), PASSWORD)?.headers_after(0).collect::<Result<Vec<_>, _>>();
    scan().expect_err("a problem").to_string()
}

#[test]
fn reads_headers_read_only_and_without_marking_anything() {
    let server = Fake::new([1, 2]).start();
    let mut mailbox = open(&connection(server.port), PASSWORD).unwrap();
    assert_eq!((&*mailbox.folder, mailbox.uid_validity), ("INBOX", Some(7)));
    let found: Vec<Message> = mailbox.headers_after(0).collect::<Result<_, _>>().unwrap();
    let wanted = |uid| Message { uid, raw: headers(uid).into_bytes(), cut: false };
    assert_eq!(found, [wanted(1), wanted(2)]);
    let full = mailbox.message(2).unwrap().unwrap();
    assert_eq!(full, Message { uid: 2, raw: mail(2), cut: false });
    assert_eq!(mailbox.message(3), Ok(None));
    drop(mailbox);
    assert_eq!(
        server.said(),
        [
            "U1 CAPABILITY",
            "U2 LOGIN \"alex@example.org\" \"app-password\"",
            "U3 LIST \"\" \"*\"",
            "U4 EXAMINE \"INBOX\"",
            "U5 UID FETCH 1:2 (UID INTERNALDATE BODY.PEEK[HEADER.FIELDS (From Sender Reply-To Date Subject Message-ID \
             In-Reply-To References List-Id List-Post List-Unsubscribe List-Unsubscribe-Post Precedence \
             Auto-Submitted Authentication-Results Content-Type X-Gmail-Labels)])",
            "U6 UID FETCH 2 (UID BODY.PEEK[])",
            "U7 UID FETCH 3 (UID BODY.PEEK[])",
            "U8 LOGOUT",
        ]
    );
}

#[test]
fn test_login_only_logs_in_and_out() {
    let server = Fake::new([1]).start();
    assert_eq!(test_login(&connection(server.port), PASSWORD), Ok(()));
    let verbs: Vec<String> = server.said().iter().map(|line| line.split(' ').nth(1).unwrap().to_owned()).collect();
    assert_eq!(verbs, ["CAPABILITY", "LOGIN", "LOGOUT"]);
}

#[test]
fn only_higher_uids_are_asked_for() {
    let server = Fake::new([1, 2, 5]).start();
    assert_eq!(uids(&server, 2), [5]);
    assert_eq!(uids(&server, 5), [0_i64; 0]);
    assert_eq!(fetches(&server), ["3:5"]);
    let empty = Fake::new([]).start();
    assert_eq!(uids(&empty, 0), [0_i64; 0]);
    assert!(fetches(&empty).is_empty());
}

#[test]
fn a_large_mailbox_is_read_in_ranges() {
    let server = Fake::new(1..=5000).start();
    assert_eq!(uids(&server, 0), (1..=5000).collect::<Vec<_>>());
    assert_eq!(fetches(&server), ["1:2000", "2001:4000", "4001:5000"]);
}

#[test]
fn ranges_grow_over_gaps_also_when_the_server_does_not_say_where_uids_end() {
    let all = [3, 1_700_000_000, 1_700_000_001, 4_294_967_295];
    for next in [true, false] {
        let server = Fake { next, ..Fake::new(all) }.start();
        assert_eq!(uids(&server, 0), all);
        assert!(fetches(&server).len() < 12, "{:?}", fetches(&server));
    }
}

#[test]
fn prefers_the_folder_with_all_mail() {
    let mut fake = Fake::new([1]);
    let all = Folder {
        name: "[Gmail]/Alle \\ \"Mails\"",
        flags: "\\HasNoChildren \\All",
        validity: 3,
        messages: BTreeMap::new(),
    };
    fake.folders.push(Folder { name: "Container", flags: "\\All \\Noselect", ..all.clone() });
    fake.folders.push(Folder { name: "[Gmail]/All &AOQ-", ..all });
    let server = fake.start();
    let mailbox = open(&connection(server.port), PASSWORD).unwrap();
    assert_eq!((&*mailbox.folder, mailbox.uid_validity), ("[Gmail]/All &AOQ-", Some(3)));

    let name = |line: &[u8]| {
        let mut words = Vec::new();
        read_words(line, &mut words)?;
        all_mail_folder(words).map(|name| String::from_utf8(name).unwrap())
    };
    assert_eq!(
        name(br#"LIST (\all \HasNoChildren) "/" "[Google Mail]/\"Alle\" \\ Nachrichten""#).unwrap(),
        "[Google Mail]/\"Alle\" \\ Nachrichten"
    );
    assert_eq!(name(br"LIST (\All) NIL Archive").unwrap(), "Archive");
    for line in
        [&br#"LIST (\HasNoChildren) "/" INBOX"#[..], b"LIST (\\All)", b"LIST (\\All) NIL \"a\x01b\"", b"LIST", b""]
    {
        assert_eq!(name(line), None);
    }
}

#[test]
fn a_folder_that_does_not_open() {
    let server = Fake { folders: Vec::new(), ..Fake::new([]) }.start();
    assert_eq!(problem(&server), "The IMAP server would not open INBOX read-only: no such folder");
}

#[test]
fn odd_user_names_and_passwords_arrive_as_they_are() {
    for (user, password) in [
        ("alex", "pass word"),
        ("a\"b\\c", "\\\" \" \\"),
        ("alex", ""),
        ("jürgen", "Straße 🙂"),
        ("alex", "x\r\nU9 DELETE INBOX"),
        ("alex\r\n", "{5}"),
    ] {
        for can in ["IMAP4rev1", "IMAP4rev1 AUTH=PLAIN", "AUTH=plain LOGINDISABLED"] {
            let server = Fake { user: user.into(), password: password.into(), can, ..Fake::new([]) }.start();
            let connection = Connection { username: user.into(), ..connection(server.port) };
            assert_eq!(test_login(&connection, password), Ok(()), "{user:?} {password:?} {can}");
            assert!(!server.said().iter().any(|line| line.contains("DELETE INBOX") && line.contains("LOGIN")));
            let refused = test_login(&connection, "wrong \0").unwrap_err();
            assert!(refused.to_string().contains("file import"));
        }
    }
}

#[test]
fn a_refused_password_points_to_file_import_and_is_not_repeated() {
    let server = Fake::new([1]).start();
    let refused = open(&connection(server.port), "my secret").err().unwrap();
    assert!(refused.to_string().contains("Outlook.com and Microsoft 365 generally require OAuth for IMAP"));
    assert!(!format!("{refused:?}").contains("secret"));
    assert!(server.said().last().unwrap().ends_with("LOGOUT"));
    let rude = Server::with_tls(|peer| {
        peer.say("* OK ready\r\n");
        peer.hear();
        peer.say("U1 OK\r\n");
        let login = peer.hear().unwrap();
        peer.say(format!("* BYE what is {login}?\r\n"));
    });
    let closed = test_login(&connection(rude.port), "my secret").unwrap_err();
    assert!(
        closed.to_string().ends_with("the server closed the connection.") && !format!("{closed:?}").contains("secret")
    );
    let german = crate::i18n::with_lang(crate::i18n::Lang::De, || refused.to_string());
    assert!(german.starts_with("Der Anbieter hat"), "{german}");
}

#[test]
fn nothing_is_said_to_a_server_with_another_name_or_an_unknown_certificate() {
    let server = Fake::new([1]).start();
    let wrong = Connection { imap_host: "127.0.0.1".into(), ..connection(server.port) };
    let refused = test_login(&wrong, PASSWORD).unwrap_err().to_string();
    assert!(
        refused.contains("sent a certificate that could not be verified (certificate not valid for name"),
        "{refused}"
    );
    trust_the_system();
    let refused = test_login(&connection(server.port), PASSWORD).unwrap_err().to_string();
    assert!(refused.contains("sent a certificate that could not be verified"), "{refused}");
    assert!(server.said().is_empty());
}

#[test]
fn nothing_is_said_without_tls_or_with_an_old_one() {
    let plain = Server::start(|peer| {
        peer.say("* OK ready\r\n");
        peer.hear();
    });
    assert!(problem(&plain).starts_with("TLS with the IMAP server localhost:"), "{}", problem(&plain));
    // A ServerHello for TLS 1.1 that chooses TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA.
    let old = Server::start(|peer| {
        let hello = [&[0x16, 3, 2, 0, 42, 2, 0, 0, 38, 3, 2][..], &[7; 32], &[0, 0xc0, 0x13, 0]].concat();
        peer.say(hello);
        peer.hear();
    });
    let refused = problem(&old);
    assert!(refused.starts_with("TLS with the IMAP server localhost:"), "{refused}");
    for server in [plain, old] {
        assert!(!server.said().iter().any(|line| line.contains("CAPABILITY") || line.contains(USER)));
    }
}

#[test]
fn a_server_that_cannot_be_reached() {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let refused = test_login(&connection(port.into()), PASSWORD).unwrap_err().to_string();
    assert!(refused.starts_with(&format!("Could not reach the IMAP server localhost:{port}: ")), "{refused}");
    assert!(!refused.contains("os error"));
    for port in [-1, 0, 70_000] {
        assert!(test_login(&connection(port), PASSWORD).is_err());
    }
}

#[test]
fn a_connection_that_breaks_ends_the_scan_after_what_was_read() {
    let server = Server::with_tls(|peer| {
        let fake = Fake::new([1, 2]);
        peer.say("* OK ready\r\n");
        for answer in ["", "", "", "* 9 EXISTS\r\n* OK [UIDNEXT 9] ok\r\n"] {
            let line = peer.hear().unwrap();
            peer.say(format!("{answer}{} OK done\r\n", line.split(' ').next().unwrap()));
        }
        let line = peer.hear().unwrap();
        fake.fetch(peer, &fake.folders[0], line.split_once(' ').unwrap().1);
    });
    let mut mailbox = open(&connection(server.port), PASSWORD).unwrap();
    let mut headers = mailbox.headers_after(0);
    assert_eq!(headers.next().unwrap().unwrap().uid, 1);
    assert_eq!(headers.next().unwrap().unwrap().uid, 2);
    let broke = headers.next().unwrap().unwrap_err().to_string();
    assert!(broke.contains("the server closed the connection"), "{broke}");
    assert!(headers.next().is_none());
}

#[test]
fn a_scan_that_is_left_early_does_not_confuse_the_next_command() {
    let server = Fake::new(1..=50).start();
    let mut mailbox = open(&connection(server.port), PASSWORD).unwrap();
    assert_eq!(mailbox.headers_after(0).next().unwrap().unwrap().uid, 1);
    assert_eq!(mailbox.message(40).unwrap().unwrap().raw, mail(40));
    assert_eq!(mailbox.headers_after(48).map(|message| message.unwrap().uid).collect::<Vec<_>>(), [49, 50]);
}

#[test]
fn what_was_not_asked_for_is_ignored() {
    let server = odd(|peer, tag, _| {
        let noise = "* 7 EXPUNGE\r\n* SEARCH 1 2 3\r\n* 1 FETCH (FLAGS (\\Seen))\r\n* X \"never ends\r\n* X )(\r\n*\r\n\r\n\
                     junk\r\nU999 OK not yours\r\n* NO careful\r\n* 1 FETCH\r\n* 1 FETCH (UID\r\n* 1 FETCH (UID x BODY[] {2}\r\nab)\r\n\
                     * 1 FETCH (UID 77 BODY[HEADER.FIELDS (From)] {2}\r\nab)\r\n* 1 FETCH (UID 0 BODY[HEADER.FIELDS (From)] \"x\")\r\n\
                     * 2 FETCH (UID 3 BODY[] {2}\r\nab)\r\n* 2 FETCH (UID 3 BODY[HEADER.FIELDS (From)] NIL)\r\n\
                     * 2 FETCH (uid 3 BODY[Header.Fields (\"From\" (x))]<0> \"a\\\"b\" INTERNALDATE \"\")\r\n\
                     * 2 FETCH (UID 3 BODY[HEADER.FIELDS (From)] {1}\r\nz)\r\n";
        peer.say(format!("{noise}{tag} OK done\r\n"));
    });
    let mut mailbox = open(&connection(server.port), PASSWORD).unwrap();
    let found: Vec<Message> = mailbox.headers_after(0).collect::<Result<_, _>>().unwrap();
    assert_eq!(found, [Message { uid: 3, raw: b"a\"b".to_vec(), cut: false }]);
    assert_eq!(mailbox.message(3).unwrap().unwrap().raw, b"ab");
    assert_eq!(mailbox.message(4), Ok(None));
}

#[test]
fn a_refused_fetch_is_a_problem() {
    let server = odd(|peer, tag, _| {
        peer.say(format!("{tag} NO [LIMIT] later\r\n"));
    });
    assert_eq!(problem(&server), "The IMAP server refused to send messages.");
    let mut mailbox = open(&connection(server.port), PASSWORD).unwrap();
    assert_eq!(mailbox.message(1).unwrap_err().to_string(), "The IMAP server refused to send messages.");
    let server = odd(|peer, _, _| {
        peer.say("* BYE [OVERQUOTA] too much today.\r\n");
    });
    assert!(problem(&server).ends_with(" refused a command: [OVERQUOTA] too much today."), "{}", problem(&server));
}

#[test]
fn messages_and_headers_are_cut_at_their_limit() {
    let server = odd(|peer, tag, command| {
        let (part, length) =
            if command.contains("HEADER") { ("HEADER.FIELDS (From)", MAX_HEADERS) } else { ("", MAX_MESSAGE) };
        for (uid, length) in [(1, length), (2, length + 1)] {
            if command.contains("HEADER") || command.contains(&format!("FETCH {uid} ")) {
                peer.say(format!("* {uid} FETCH (UID {uid} BODY[{part}] {{{length}}}\r\n"));
                peer.say(vec![b'x'; length]);
                peer.say(")\r\n");
            }
        }
        peer.say(format!("{tag} OK done\r\n"));
    });
    let mut mailbox = open(&connection(server.port), PASSWORD).unwrap();
    let found: Vec<Message> = mailbox.headers_after(0).collect::<Result<_, _>>().unwrap();
    let sizes: Vec<_> = found.iter().map(|message| (message.raw.len(), message.cut)).collect();
    assert_eq!(sizes, [(MAX_HEADERS, false), (MAX_HEADERS, true)]);
    let large = mailbox.message(2).unwrap().unwrap();
    assert_eq!((large.raw.len(), large.cut), (MAX_MESSAGE, true));
}

/// A server that sends one thing without end.
fn endless(start: &'static str, again: &'static [u8]) -> Server {
    odd(move |peer, _, _| {
        peer.say(start);
        let many = again.repeat(65536_usize.div_ceil(again.len()));
        while peer.say(&many) {}
    })
}

#[test]
fn a_server_that_never_stops_is_stopped() {
    let too_much = "sent more than Unlist accepts.";
    for (start, again) in [
        ("* ", &b"x"[..]),                                            // one line
        ("* 1 FETCH (UID 1 BODY[] {18446744073709551615}\r\n", b"x"), // one text
        ("* 1 FETCH (", b"{0}\r\n"),                                  // one answer
        ("* X ", b"((((((((((((((((((((("),
        ("", b"* 1 FETCH (UID 1 BODY[HEADER.FIELDS (From)] {0}\r\n)\r\n"), // one message again and again
    ] {
        let started = Instant::now();
        let found = problem(&endless(start, again));
        // The last ones may run into the time limit first, on a slow computer.
        assert!(found.ends_with(too_much) || found.ends_with("did not answer in time."), "{start}: {found}");
        assert!(started.elapsed().as_secs() < 30);
    }
}

#[test]
fn a_server_that_is_silent_or_very_slow_is_given_up() {
    let silent = odd(|peer, _, _| drop(peer.hear()));
    assert!(problem(&silent).ends_with("did not answer in time."));
    let slow = odd(|peer, _, _| {
        while peer.say("x") {
            thread::sleep(Duration::from_millis(50));
        }
    });
    let started = Instant::now();
    assert!(problem(&slow).ends_with("did not answer in time."));
    assert!(started.elapsed() < ANSWER * 3);
    // Not even during the TLS handshake, which has no lines.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        while tcp.write_all(&[22]).is_ok() {
            thread::sleep(Duration::from_millis(1900));
        }
    });
    let started = Instant::now();
    assert!(test_login(&connection(port.into()), PASSWORD).is_err());
    assert!(started.elapsed() < ANSWER * 2);
}

#[test]
fn a_server_that_does_not_speak_imap() {
    for (greeting, wanted) in [
        ("* BYE go away.\r\n", "refused a command: go away."),
        ("U0 OK\r\n", "sent an answer that Unlist does not understand."),
        ("U7 OK\r\n* PREAUTH\r\n", "the server closed the connection."),
        ("+ hello\r\n", "sent an answer that Unlist does not understand."),
        ("* LIST ()\r\n", "sent an answer that Unlist does not understand."),
        ("\u{0}\u{1}\n\n", "the server closed the connection."),
    ] {
        let server = Server::with_tls(move |peer| {
            peer.say(greeting);
        });
        let found = problem(&server);
        assert!(found.ends_with(wanted), "{greeting:?}: {found}");
    }
}

#[test]
fn no_answer_makes_it_panic() {
    // Every mutilation of a good answer, and bytes at random.
    let good = b"* 2 FETCH (UID 3 INTERNALDATE \"1\" BODY[HEADER.FIELDS (\"From\" x)]<0> \"a\\\"b\" X (()) {3}";
    let mut seed = 2027_u64;
    for round in 0..200_000 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let mut line = good.to_vec();
        for _ in 0..round % 7 {
            let at = (seed >> 33) as usize % line.len();
            line[at] = b"\"\\()[]{} 0\0\xff"[(seed >> 20) as usize % 12];
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        }
        line.truncate(line.len() - (seed >> 40) as usize % line.len());
        let mut words = Vec::new();
        let start = announced(&line).map_or(line.len(), |(start, _)| start);
        let _ = read_words(&line[..start], &mut words);
        let _ = fetched(words, HEADERS);
        let mut words = Vec::new();
        let _ = read_words(&line, &mut words);
        let _ = all_mail_folder(words);
    }
}
