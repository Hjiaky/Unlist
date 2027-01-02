// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Sending approved drafts over SMTP from a live mailbox (spec section 6).
//!
//! Whoever calls `send` has checked that the Operator approved the draft. An email must never go
//! out twice, so it matters how sending ends: see `Outcome`.
//!
//! The sent message is not appended to the Sent folder (Unlist never writes to the mailbox). The
//! evidence is what Unlist already keeps: `outgoing::email` rebuilds from the draft exactly what
//! was sent.
//!
//! SMTP is written by hand here because so little of it is needed: one recipient, one message.

use zeroize::Zeroizing;

use crate::{
    i18n::Text,
    model::{Connection, Draft},
    outgoing::{self, base64},
    web::fields::is_address,
    wire::{ANSWER, Fault, GOODBYE, Wire},
};

const MAX_REPLY: usize = 64 * 1024;

const AUTH_FAILED: &str = "The provider refused the user name and app password for sending. Check the app password, or \
                           disconnect so that drafts are handed over for the Subject to send. Outlook.com and \
                           Microsoft 365 generally require OAuth, which Unlist does not use.";

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Sent,
    /// Certainly not, nor would any other email now: no connection, or no login.
    NoLogin(Text),
    /// Certainly not: the server said no to this one. It can be handed over to the Subject.
    NotSent(Text),
    /// The connection broke while the message was being handed over: it may have been sent, so it
    /// must not be offered again until the Operator has looked.
    Unknown(Text),
}

/// Send a draft from its sender to its one recipient. `name` is the Subject's.
pub fn send(connection: &Connection, password: &str, draft: &Draft, name: &str) -> Outcome {
    for address in [&draft.sender, &draft.recipient] {
        if !is_address(address) {
            let refused = Text::new("Unlist cannot send an email with the address {address}.");
            return Outcome::NotSent(refused.with("address", address.as_str()));
        }
    }
    let message = outgoing::email(draft, name, false);
    let mut session = match log_in(connection, password) {
        Ok(session) => session,
        Err(problem) => return Outcome::NoLogin(problem),
    };
    match session.deliver(&draft.sender, &draft.recipient, &message) {
        Ok(()) => Outcome::Sent,
        Err(fault @ Fault::Refused(_)) => Outcome::NotSent(text(connection, fault)),
        Err(fault) => Outcome::Unknown(text(connection, fault)),
    }
}

/// Log in and out again, nothing else.
pub fn test_login(connection: &Connection, password: &str) -> Result<(), Text> {
    log_in(connection, password).map(drop)
}

fn text(connection: &Connection, fault: Fault) -> Text {
    fault.text("SMTP", &connection.smtp_host, connection.smtp_port)
}

/// Connect with TLS, from the start or with STARTTLS, and log in.
fn log_in(connection: &Connection, password: &str) -> Result<Session, Text> {
    let connect = || {
        let mut wire = Wire::connect(&connection.smtp_host, connection.smtp_port)?;
        let from_start = connection.smtp_security == "ssl";
        if from_start {
            wire.secure(&connection.smtp_host)?;
        }
        let mut session = Session { wire, offers: Vec::new() };
        session.reply(2)?;
        session.hello()?;
        if !from_start {
            if session.offer("STARTTLS").is_none() {
                return Err(Fault::Tls(Text::new("the server does not offer STARTTLS").into()));
            }
            session.ask(b"STARTTLS\r\n", 2)?;
            session.wire.secure(&connection.smtp_host)?;
            session.hello()?; // what was said before TLS does not count
        }
        let accepted = session.log_in(&connection.username, password)?;
        Ok((session, accepted))
    };
    match connect() {
        Ok((session, true)) => Ok(session),
        Ok((_, false)) => Err(Text::new(AUTH_FAILED)),
        Err(fault) => Err(text(connection, fault)),
    }
}

/// Logs out when dropped.
struct Session {
    wire: Wire,
    offers: Vec<String>, // what the server can do: "AUTH PLAIN LOGIN"
}

impl Session {
    /// Read a reply of the kind expected (2: done, 3: go on).
    fn reply(&mut self, kind: u8) -> Result<Vec<String>, Fault> {
        let (mut lines, mut room) = (Vec::new(), MAX_REPLY);
        loop {
            let line = self.wire.line(room)?;
            room = room.saturating_sub(line.len() + 2);
            let line = String::from_utf8_lossy(&line).into_owned();
            let code = line.get(..3).filter(|code| code.bytes().all(|byte| byte.is_ascii_digit()));
            let Some(first) = code.and_then(|code| code.bytes().next()) else { return Err(Fault::Odd) };
            lines.push(line.get(4..).unwrap_or_default().to_owned());
            if line.as_bytes().get(3) == Some(&b'-') {
                continue;
            }
            return match first - b'0' {
                found if found == kind => Ok(lines),
                4 | 5 => Err(Fault::refused(&format!("{} {}", &line[..3], lines.join(" ")))),
                _ => Err(Fault::Odd),
            };
        }
    }

    fn ask(&mut self, command: &[u8], kind: u8) -> Result<Vec<String>, Fault> {
        self.wire.allow(ANSWER);
        self.wire.say(command)?;
        self.reply(kind)
    }

    /// Says nothing about this computer: the recipient could read its name in the email.
    fn hello(&mut self) -> Result<(), Fault> {
        self.offers = self.ask(b"EHLO [127.0.0.1]\r\n", 2)?.split_off(1);
        Ok(())
    }

    /// The rest of the line in which the server offers something.
    fn offer(&self, name: &str) -> Option<&str> {
        self.offers.iter().find_map(|offer| {
            let (found, rest) = offer.split_once(' ').unwrap_or((offer, ""));
            found.trim().eq_ignore_ascii_case(name).then_some(rest)
        })
    }

    /// Whether the server accepted the user name and password.
    fn log_in(&mut self, user: &str, password: &str) -> Result<bool, Fault> {
        if user.contains('\0') || password.contains('\0') {
            return Ok(false); // neither way to log in can say this
        }
        let ways = self.offer("AUTH").unwrap_or_default();
        let offers = |way: &str| ways.split_whitespace().any(|offer| offer.eq_ignore_ascii_case(way));
        let steps = if offers("PLAIN") {
            let secret = Zeroizing::new(format!("\0{user}\0{password}"));
            let secret = Zeroizing::new(base64(secret.as_bytes()));
            vec![(Zeroizing::new(format!("AUTH PLAIN {}\r\n", *secret)), 2)]
        } else if offers("LOGIN") {
            let secret = |text: &str| Zeroizing::new(base64(text.as_bytes()) + "\r\n");
            vec![(Zeroizing::new("AUTH LOGIN\r\n".to_owned()), 3), (secret(user), 3), (secret(password), 2)]
        } else {
            return Err(Fault::Refused(Text::new("it offers no login that Unlist knows").into()));
        };
        for (step, kind) in steps {
            match self.ask(step.as_bytes(), kind) {
                Ok(_) => {}
                Err(Fault::Refused(_)) => return Ok(false),
                Err(fault) => return Err(fault),
            }
        }
        Ok(true)
    }

    /// Only `Fault::Refused` means that the message was certainly not sent.
    fn deliver(&mut self, from: &str, to: &str, message: &[u8]) -> Result<(), Fault> {
        let mut options = "";
        if !(from.is_ascii() && to.is_ascii()) {
            if self.offer("SMTPUTF8").is_none() {
                return Err(Fault::Refused(Text::new("it only accepts addresses in plain letters").into()));
            }
            options = " BODY=8BITMIME SMTPUTF8";
        }
        self.ask(format!("MAIL FROM:<{from}>{options}\r\n").as_bytes(), 2)?;
        self.ask(format!("RCPT TO:<{to}>\r\n").as_bytes(), 2)?;
        self.ask(b"DATA\r\n", 3)?;
        let mut data = Vec::with_capacity(message.len() + 16);
        for line in message.split_inclusive(|byte| *byte == b'\n') {
            if line.starts_with(b".") {
                data.push(b'.'); // a line with a single dot ends the message
            }
            data.extend_from_slice(line);
        }
        data.extend_from_slice(b".\r\n");
        self.ask(&data, 2).map(drop)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.wire.allow(GOODBYE);
        let _ = self.wire.say(b"QUIT\r\n").and_then(|()| self.reply(2));
    }
}

#[cfg(test)]
mod tests;
