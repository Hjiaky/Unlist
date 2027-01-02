// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Reading a live mailbox over IMAP (spec section 5): read-only, headers first, incremental.
//!
//! - Folder rule: if the server's `LIST` marks a folder with the RFC 6154 special-use attribute
//!   `\All` (Gmail's `[Gmail]/All Mail`, whatever its localized name), only that folder is read:
//!   it "presents all messages in the user's message store", INBOX included, so reading INBOX as
//!   well would fetch every inbox message twice. Without an `\All` folder, INBOX is read. Gmail's
//!   All Mail leaves out Spam and Trash, which discovery skips anyway.
//! - The folder is opened with `EXAMINE` (read-only), never `SELECT`, and everything is fetched
//!   with `BODY.PEEK`, which never sets `\Seen`.
//! - Incremental: whoever calls keeps the folder, its `UIDVALIDITY` and the highest UID. If the
//!   folder or `UIDVALIDITY` changed (or there is none), the UIDs no longer mean the same
//!   messages: read from 0 again.
//!
//! IMAP is written by hand here because so little of it is needed. Every answer is read with a
//! limit, and what was not asked for is ignored.

use std::{collections::HashSet, time::Duration};

use zeroize::Zeroizing;

use crate::{
    i18n::Text,
    model::Connection,
    outgoing::base64,
    wire::{ANSWER, Fault, GOODBYE, Wire},
};

const MAX_HEADERS: usize = 256 * 1024; // of one message
const MAX_MESSAGE: usize = 64 * 1024 * 1024;
const MAX_TEXT: usize = 64 * 1024; // of one answer, without the messages in it
const MESSAGE_TIME: Duration = Duration::from_secs(15 * 60);
const BATCH: u64 = 2000; // about so many headers are asked for at a time
const MAX_IN_RANGE: usize = 10_000_000;

const HEADERS: &str = "BODY[HEADER.FIELDS (";
const HEADER_FETCH: &str = "(UID INTERNALDATE BODY.PEEK[HEADER.FIELDS (From Sender Reply-To Date Subject Message-ID \
                            In-Reply-To References List-Id List-Post List-Unsubscribe List-Unsubscribe-Post \
                            Precedence Auto-Submitted Authentication-Results Content-Type X-Gmail-Labels)])";

const AUTH_FAILED: &str = "The provider refused the user name and app password. Check that IMAP is turned on for the \
                           account and that you entered an app password (created in the account's security \
                           settings), not the normal account password. If the provider does not offer app passwords, \
                           disconnect and use file import instead: export the mailbox as an .mbox file and upload \
                           it. Outlook.com and Microsoft 365 generally require OAuth for IMAP, which Unlist does not \
                           use, so import their mail from a file.";

/// A message, or its headers.
#[derive(Debug, PartialEq)]
pub struct Message {
    pub uid: i64,
    /// Headers begin with the day of arrival, if the server gave it, as a `Received` line:
    /// discovery falls back to it when a message has no usable `Date`.
    pub raw: Vec<u8>,
    /// It is larger than Unlist reads (256 KB of headers, 64 MB in full): the end is missing.
    pub cut: bool,
}

/// An open folder. Logs out when dropped.
pub struct Mailbox {
    session: Session,
    pub folder: String,
    pub uid_validity: Option<i64>,
    last_uid: i64,
}

/// Connect over TLS, log in, and open the folder read-only. The error is for the Operator.
pub fn open(connection: &Connection, password: &str) -> Result<Mailbox, Text> {
    let mut session = log_in(connection, password)?;
    let folder = session.choose_folder()?;
    let (uid_validity, last_uid) = session.examine(&folder)?;
    Ok(Mailbox { session, folder: String::from_utf8_lossy(&folder).into_owned(), uid_validity, last_uid })
}

/// Log in and out again, nothing else.
pub fn test_login(connection: &Connection, password: &str) -> Result<(), Text> {
    log_in(connection, password).map(drop)
}

impl Mailbox {
    /// The headers of every message whose UID is higher than `uid`, one after the other.
    ///
    /// Ends after the first error; then only the messages before it were seen, in no certain order.
    pub fn headers_after(&mut self, uid: i64) -> Headers<'_> {
        Headers {
            mailbox: self,
            next: uid.max(0).saturating_add(1),
            step: BATCH,
            range: None,
            seen: HashSet::new(),
            complete: uid.max(0),
        }
    }

    /// One message in full; `None` if it is no longer there.
    pub fn message(&mut self, uid: i64) -> Result<Option<Message>, Text> {
        let mut found = None;
        let command = self.session.command(&format!("UID FETCH {uid} (UID BODY.PEEK[])"));
        let answer = self.session.ask(command, MAX_MESSAGE, MESSAGE_TIME, |answer| {
            if let (None, Answer::Data(words)) = (&found, answer) {
                found = fetched(words, "BODY[]").filter(|found| found.uid == uid);
            }
        });
        match answer {
            Ok((true, _)) => Ok(found.map(|Fetched { uid, raw, cut, .. }| Message { uid, raw, cut })),
            Ok((false, _)) => Err(Text::new(REFUSED_TO_SEND)),
            Err(fault) => Err(self.session.text(fault)),
        }
    }
}

const REFUSED_TO_SEND: &str = "The IMAP server refused to send messages.";

/// Asks for the headers in ranges of UIDs, so that neither one answer nor the memory needed grows
/// with the mailbox. The ranges grow where UIDs are sparse.
pub struct Headers<'a> {
    mailbox: &'a mut Mailbox,
    next: i64,
    step: u64,
    range: Option<(i64, i64)>, // what the server is sending now
    seen: HashSet<i64>,        // in this range
    /// Every message up to this UID was given, also if the connection broke later.
    pub complete: i64,
}

impl Headers<'_> {
    fn read(&mut self) -> Result<Option<Message>, Text> {
        let last = self.mailbox.last_uid;
        let session = &mut self.mailbox.session;
        session.wire.allow(ANSWER); // for each message: whoever calls may take its time
        loop {
            let Some((low, high)) = self.range else {
                if self.next > last {
                    return Ok(None);
                }
                let high = last.min(self.next.saturating_add_unsigned(self.step - 1));
                let command = session.command(&format!("UID FETCH {}:{high} {HEADER_FETCH}", self.next));
                session.wire.say(&command.finish()[0]).map_err(|fault| session.text(fault))?;
                self.range = Some((self.next, high));
                continue;
            };
            match session.answer(MAX_HEADERS).map_err(|fault| session.text(fault))? {
                Answer::Data(words) => {
                    let Some(found) = fetched(words, HEADERS) else { continue };
                    if (low..=high).contains(&found.uid) && self.seen.insert(found.uid) {
                        if self.seen.len() > MAX_IN_RANGE {
                            return Err(session.text(Fault::TooMuch));
                        }
                        let arrived =
                            found.arrived.map(|day| [b"Received: by the IMAP server; ", &*day, b"\r\n"].concat());
                        let raw = [arrived.unwrap_or_default(), found.raw].concat();
                        return Ok(Some(Message { uid: found.uid, raw, cut: found.cut }));
                    }
                }
                Answer::Done(true, _) => {
                    let found = self.seen.len() as u64;
                    self.step = self.step.saturating_mul(BATCH).div_ceil(found.max(BATCH / 10)).clamp(BATCH, 1 << 32);
                    self.next = high + 1;
                    self.complete = high;
                    self.range = None;
                    self.seen.clear();
                    session.wire.allow(ANSWER);
                }
                Answer::Done(false, _) => return Err(Text::new(REFUSED_TO_SEND)),
                Answer::Note(_) => {}
                Answer::More => return Err(session.text(Fault::Odd)),
            }
        }
    }
}

impl Iterator for Headers<'_> {
    type Item = Result<Message, Text>;

    fn next(&mut self) -> Option<Self::Item> {
        let found = self.read();
        if found.is_err() {
            (self.range, self.next) = (None, i64::MAX); // the end
        }
        found.transpose()
    }
}

// --- The protocol ------------------------------------------------------------------------------

struct Session {
    wire: Wire,
    tag: u32,
    host: String,
    port: i64,
}

/// Something the server said.
enum Answer {
    /// `* LIST (\All) "/" "All Mail"`, in words.
    Data(Vec<Word>),
    /// `* OK [UIDNEXT 7] words for people`
    Note(String),
    /// `+`: go on with the command.
    More,
    /// The end of a command, whether it was done, and words for people.
    Done(bool, String),
}

#[derive(Debug, PartialEq)]
enum Word {
    Open,
    Close,
    Atom(Vec<u8>),
    /// In quotes or announced with its length; true if it is not complete.
    Text(Vec<u8>, bool),
}

impl Word {
    fn is(&self, atom: &str) -> bool {
        matches!(self, Self::Atom(bytes) if bytes.eq_ignore_ascii_case(atom.as_bytes()))
    }
}

/// A command in the pieces it is sent in: after all but the last, the server has to agree.
struct Command(Vec<Zeroizing<Vec<u8>>>);

impl Command {
    fn text(mut self, text: &[u8]) -> Self {
        if let Some(last) = self.0.last_mut() {
            last.extend_from_slice(text);
        }
        self
    }

    /// Any bytes as one value: in quotes, or after its length, so that it cannot end the line.
    fn string(mut self, value: &[u8]) -> Self {
        if value.iter().all(|byte| matches!(byte, b' '..=b'~')) {
            self = self.text(b"\"");
            for byte in value {
                self = if matches!(byte, b'"' | b'\\') { self.text(&[b'\\', *byte]) } else { self.text(&[*byte]) };
            }
            return self.text(b"\"");
        }
        self.text(format!("{{{}}}\r\n", value.len()).as_bytes()).then(value)
    }

    fn then(mut self, piece: &[u8]) -> Self {
        let mut next = Zeroizing::new(Vec::with_capacity(1024)); // rarely moved, so rarely left behind
        next.extend_from_slice(piece);
        self.0.push(next);
        self
    }

    fn finish(self) -> Vec<Zeroizing<Vec<u8>>> {
        self.text(b"\r\n").0
    }
}

fn log_in(connection: &Connection, password: &str) -> Result<Session, Text> {
    let (host, port) = (&connection.imap_host, connection.imap_port);
    let connect = || {
        let mut wire = Wire::connect(host, port)?;
        wire.secure(host)?;
        let mut session = Session { wire, tag: 0, host: host.clone(), port };
        let accepted = session.log_in(connection.username.as_bytes(), password.as_bytes())?;
        Ok((session, accepted))
    };
    match connect() {
        Ok((session, true)) => Ok(session),
        Ok((_, false)) => Err(Text::new(AUTH_FAILED)),
        Err(fault) => Err(Fault::text(fault, "IMAP", host, port)),
    }
}

impl Session {
    fn text(&self, fault: Fault) -> Text {
        fault.text("IMAP", &self.host, self.port)
    }

    /// Whether the server accepted the user name and password.
    fn log_in(&mut self, user: &[u8], password: &[u8]) -> Result<bool, Fault> {
        if !matches!(self.answer(0)?, Answer::Note(_)) {
            return Err(Fault::Odd); // no greeting
        }
        let mut can = Vec::new();
        let command = self.command("CAPABILITY");
        self.ask(command, 0, ANSWER, |answer| {
            if let Answer::Data(words) = answer
                && words.first().is_some_and(|word| word.is("CAPABILITY"))
            {
                can = words;
            }
        })?;
        let can = |what: &str| can.iter().any(|word| word.is(what));
        if user.contains(&0) || password.contains(&0) {
            return Ok(false); // neither way to log in can say this
        }
        let plain = [user, password].concat().is_ascii();
        // LOGIN does not say what other letters mean; AUTHENTICATE PLAIN does (RFC 4616: UTF-8).
        let command = if can("AUTH=PLAIN") && (!plain || can("LOGINDISABLED")) {
            let secret = Zeroizing::new([b"\0", user, b"\0", password].concat());
            self.command("AUTHENTICATE PLAIN\r\n").then(Zeroizing::new(base64(&secret)).as_bytes())
        } else {
            self.command("LOGIN ").string(user).text(b" ").string(password)
        };
        match self.ask(command, 0, ANSWER, |_| {}) {
            Ok((accepted, _)) => Ok(accepted),
            Err(Fault::Refused(_)) => Err(Fault::closed()), // its words could repeat the password
            Err(fault) => Err(fault),
        }
    }

    fn choose_folder(&mut self) -> Result<Vec<u8>, Text> {
        let mut all = None;
        let command = self.command(r#"LIST "" "*""#);
        let answer = self.ask(command, 1024, ANSWER, |answer| {
            if let (None, Answer::Data(words)) = (&all, answer) {
                all = all_mail_folder(words);
            }
        });
        let (listed, _) = answer.map_err(|fault| self.text(fault))?;
        Ok(all.filter(|_| listed).unwrap_or_else(|| b"INBOX".to_vec()))
    }

    /// Open a folder read-only: its UIDVALIDITY, and the highest UID that may exist.
    fn examine(&mut self, folder: &[u8]) -> Result<(Option<i64>, i64), Text> {
        let (mut messages, mut validity, mut next) = (0, None, None);
        let command = self.command("EXAMINE ").string(folder);
        let answer = self.ask(command, 0, ANSWER, |answer| match answer {
            Answer::Data(words) => {
                if let [Word::Atom(count), word, ..] = &words[..]
                    && word.is("EXISTS")
                {
                    messages = number(count).unwrap_or(0);
                }
            }
            Answer::Note(words) => {
                let code = words
                    .strip_prefix('[')
                    .and_then(|rest| rest.split(']').next())
                    .and_then(|code| code.split_once(' '));
                match code {
                    Some((name, value)) if name.eq_ignore_ascii_case("UIDVALIDITY") => {
                        validity = number(value.as_bytes())
                    }
                    Some((name, value)) if name.eq_ignore_ascii_case("UIDNEXT") => next = number(value.as_bytes()),
                    _ => {}
                }
            }
            _ => {}
        });
        let (opened, words) = answer.map_err(|fault| self.text(fault))?;
        if !opened {
            let folder = String::from_utf8_lossy(folder).into_owned();
            let refused = Text::new("The IMAP server would not open {folder} read-only: {detail}");
            return Err(refused.with("folder", folder).with("detail", short(&words)));
        }
        // An old server may not say what the next UID will be: then it could be any.
        let last =
            if messages == 0 { 0 } else { next.filter(|next| *next > 0).map_or(u32::MAX.into(), |next| next - 1) };
        Ok((validity, last))
    }

    /// The start of a command; what is added to it may be a secret.
    fn command(&mut self, text: &str) -> Command {
        self.tag += 1;
        Command(Vec::new()).then(format!("U{} {text}", self.tag).as_bytes())
    }

    /// Send a command and read up to its end: whether it was done, and the server's words.
    fn ask(
        &mut self,
        command: Command,
        keep: usize,
        time: Duration,
        mut each: impl FnMut(Answer),
    ) -> Result<(bool, String), Fault> {
        self.wire.allow(time);
        let mut pieces = command.finish().into_iter().peekable();
        while let Some(piece) = pieces.next() {
            self.wire.say(&piece)?;
            loop {
                match self.answer(keep)? {
                    Answer::Done(done, words) => return Ok((done, words)),
                    Answer::More if pieces.peek().is_some() => break,
                    Answer::More => return Err(Fault::Odd),
                    other => each(other),
                }
            }
        }
        Err(Fault::Odd)
    }

    /// The next thing the server says; of the texts in it, only the first `keep` bytes are kept.
    fn answer(&mut self, mut keep: usize) -> Result<Answer, Fault> {
        loop {
            let mut line = self.wire.line(MAX_TEXT)?;
            if line.starts_with(b"+") {
                return Ok(Answer::More);
            }
            let mut parts = line.splitn(3, |byte| *byte == b' ');
            let tag = parts.next().unwrap_or_default();
            let word = parts.next().unwrap_or_default().to_ascii_uppercase();
            let words = || String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
            if tag == format!("U{}", self.tag).as_bytes() {
                return Ok(Answer::Done(word == b"OK", { words }()));
            }
            if tag != b"*" {
                continue;
            }
            match &word[..] {
                b"OK" | b"NO" | b"BAD" | b"PREAUTH" => return Ok(Answer::Note({ words }())),
                b"BYE" => return Err(Fault::refused(&{ words }())),
                _ => {}
            }
            line.drain(..line.len().min(2));
            let (mut found, mut readable) = (Vec::new(), true);
            let mut room = MAX_TEXT - line.len();
            while let Some((start, length)) = announced(&line) {
                readable &= read_words(&line[..start], &mut found).is_some();
                let text = self.wire.block(length, keep)?;
                keep -= text.len();
                let cut = (text.len() as u64) < length;
                found.push(Word::Text(text, cut));
                line = self.wire.line(room)?;
                room = room.saturating_sub(line.len() + 2);
            }
            readable &= read_words(&line, &mut found).is_some();
            if !readable {
                continue;
            }
            return Ok(Answer::Data(found));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let command = self.command("LOGOUT").finish();
        self.wire.allow(GOODBYE);
        if self.wire.say(&command[0]).is_ok() {
            while !matches!(self.answer(0), Ok(Answer::Done(..)) | Err(_)) {}
        }
    }
}

/// Where `{123}` at the end of a line begins, and the number: so many bytes of text follow.
fn announced(line: &[u8]) -> Option<(usize, u64)> {
    let start = line.iter().rposition(|byte| *byte == b'{')?;
    let length = line[start + 1..].strip_suffix(b"}")?;
    let length = str::from_utf8(length.strip_suffix(b"+").unwrap_or(length)).ok()?;
    Some((start, length.parse().ok()?))
}

/// Take a line apart; `None` if it makes no sense.
fn read_words(line: &[u8], words: &mut Vec<Word>) -> Option<()> {
    let mut rest = line.iter().copied().peekable();
    while let Some(first) = rest.next() {
        match first {
            b' ' => {}
            b'(' => words.push(Word::Open),
            b')' => words.push(Word::Close),
            b'"' => {
                let mut text = Vec::new();
                loop {
                    match rest.next()? {
                        b'"' => break,
                        b'\\' => text.push(rest.next()?),
                        byte => text.push(byte),
                    }
                }
                words.push(Word::Text(text, false));
            }
            first => {
                let mut atom = vec![first];
                let mut section = first == b'['; // BODY[HEADER.FIELDS (From Date)]
                while let Some(byte) = rest.next_if(|byte| section || !b" ()\"".contains(byte)) {
                    section = byte == b'[' || (section && byte != b']');
                    atom.push(byte);
                }
                words.push(Word::Atom(atom));
            }
        }
    }
    Some(())
}

fn number(digits: &[u8]) -> Option<i64> {
    str::from_utf8(digits).ok()?.parse::<u32>().ok().map(i64::from)
}

fn short(words: &str) -> String {
    words.chars().filter(|char| !char.is_control()).take(300).collect()
}

/// The name of the folder if `LIST` marks it `\All` (RFC 6154).
fn all_mail_folder(words: Vec<Word>) -> Option<Vec<u8>> {
    let mut words = words.into_iter();
    if !(words.next()?.is("LIST") && words.next()? == Word::Open) {
        return None;
    }
    let flags: Vec<Word> = words.by_ref().take_while(|word| *word != Word::Close).collect();
    let name = match (words.next()?, words.next()?) {
        (_, Word::Atom(name) | Word::Text(name, false)) => name,
        _ => return None,
    };
    let marked = |flag: &str| flags.iter().any(|word| word.is(flag));
    let usable = !name.is_empty() && !name.iter().any(u8::is_ascii_control);
    (marked("\\All") && !marked("\\Noselect") && usable).then_some(name)
}

struct Fetched {
    uid: i64,
    arrived: Option<Vec<u8>>,
    raw: Vec<u8>,
    cut: bool,
}

/// The message in `* 12 FETCH (UID 7 BODY[] {123} ...)`, if it holds the wanted part.
fn fetched(words: Vec<Word>, part: &str) -> Option<Fetched> {
    let mut words = words.into_iter().skip(1);
    if !(words.next()?.is("FETCH") && words.next()? == Word::Open) {
        return None;
    }
    let (mut uid, mut arrived, mut body) = (None, None, None);
    while let Word::Atom(name) = words.next()? {
        let is_part = name.get(..part.len()).is_some_and(|start| start.eq_ignore_ascii_case(part.as_bytes()));
        match words.next()? {
            Word::Open => {
                let mut depth = 1;
                while depth > 0 {
                    match words.next()? {
                        Word::Open => depth += 1,
                        Word::Close => depth -= 1,
                        _ => {}
                    }
                }
            }
            Word::Atom(value) if name.eq_ignore_ascii_case(b"UID") => uid = number(&value),
            Word::Text(day, false) if name.eq_ignore_ascii_case(b"INTERNALDATE") => {
                arrived = Some(day.trim_ascii().to_vec())
                    .filter(|day| (1..=40).contains(&day.len()) && day.iter().all(|byte| matches!(byte, b' '..=b'~')));
            }
            Word::Text(raw, cut) if is_part && body.is_none() => body = Some((raw, cut)),
            _ => {}
        }
    }
    let (raw, cut) = body?;
    Some(Fetched { uid: uid?, arrived, raw, cut })
}

#[cfg(test)]
pub(crate) mod tests;
