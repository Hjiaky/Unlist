// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Who is logged in. Kept in memory: a restart logs everybody out, and no copy of the data ever
//! holds a working login.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use axum::http::{HeaderMap, HeaderValue, header};
use sha2::{Digest, Sha256};

use super::Mode;
use crate::{hex, secrets};

const COOKIE: &str = "unlist_session";
const IDLE: Duration = Duration::from_secs(14 * 24 * 3600);
const WINDOW: Duration = Duration::from_secs(15 * 60);
const MAX_FAILURES: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Say {
    Success,
    Info,
    Warning,
    Error,
}

impl Say {
    pub fn class(self) -> &'static str {
        match self {
            Say::Success => "success",
            Say::Info => "info",
            Say::Warning => "warning",
            Say::Error => "error",
        }
    }
}

struct Session {
    last_seen: Instant,
    said: Vec<(Say, String)>,
}

#[derive(Default)]
struct Kept {
    open: HashMap<[u8; 32], Session>,
    /// A key that logs in once: the window's first page, or a server's first setup.
    once: Option<[u8; 32]>,
    failures: HashMap<String, Vec<Instant>>,
}

#[derive(Default)]
pub struct Sessions {
    kept: Mutex<Kept>,
    /// For the app's own window: a login lasts as long as the program, which may sleep for weeks.
    lasting: bool,
}

/// Only digests are kept and compared, so the time a comparison takes says nothing about a key.
fn digest(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}

impl Sessions {
    pub fn new(lasting: bool) -> Self {
        Self { lasting, ..Self::default() }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new key that can be used once, by `use_once`.
    pub fn one_time_key(&self) -> String {
        let key = hex::encode(&secrets::random::<32>());
        self.kept().once = Some(digest(&key));
        key
    }

    pub fn is_once(&self, key: &str) -> bool {
        self.kept().once == Some(digest(key))
    }

    pub fn use_once(&self, key: &str) -> bool {
        let mut kept = self.kept();
        let right = kept.once == Some(digest(key));
        if right {
            kept.once = None;
        }
        right
    }

    /// Log in: the key for the browser's cookie.
    pub fn start(&self) -> String {
        let key = hex::encode(&secrets::random::<32>());
        let mut kept = self.kept();
        kept.open.retain(|_, session| session.last_seen.elapsed() < IDLE);
        kept.open.insert(digest(&key), Session { last_seen: Instant::now(), said: Vec::new() });
        key
    }

    pub fn is_open(&self, key: &str) -> bool {
        match self.kept().open.get_mut(&digest(key)) {
            Some(session) if self.lasting || session.last_seen.elapsed() < IDLE => {
                session.last_seen = Instant::now();
                true
            }
            _ => false,
        }
    }

    pub fn end(&self, key: &str) {
        self.kept().open.remove(&digest(key));
    }

    pub fn say(&self, key: &str, kind: Say, text: String) {
        if let Some(session) = self.kept().open.get_mut(&digest(key)) {
            session.said.push((kind, text));
        }
    }

    pub fn take_said(&self, key: &str) -> Vec<(Say, String)> {
        self.kept().open.get_mut(&digest(key)).map(|session| std::mem::take(&mut session.said)).unwrap_or_default()
    }

    /// Count a login attempt before the password is looked at, so that many at once cannot slip
    /// through. False once an address has tried too often.
    pub fn may_try(&self, address: &str) -> bool {
        let mut kept = self.kept();
        kept.failures.retain(|_, tries| {
            tries.retain(|at| at.elapsed() < WINDOW);
            !tries.is_empty()
        });
        let tries = kept.failures.entry(address.to_owned()).or_default();
        let allowed = tries.len() < MAX_FAILURES;
        if allowed {
            tries.push(Instant::now());
        }
        allowed
    }

    pub fn forget_tries(&self, address: &str) {
        self.kept().failures.remove(address);
    }
}

/// The browser's key.
pub fn cookie(headers: &HeaderMap) -> Option<String> {
    named_cookie(headers, COOKIE)
}

pub fn named_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('='))
        .map(str::to_owned)
}

/// The header that gives a browser its key; an empty key takes it away.
pub fn set_cookie(key: &str, mode: &Mode) -> HeaderValue {
    let (age, secure) = match mode {
        _ if key.is_empty() => ("; Max-Age=0".to_owned(), ""),
        Mode::App { .. } => (String::new(), ""), // gone with the window
        Mode::Server { origin } => {
            (format!("; Max-Age={}", IDLE.as_secs()), if origin.is_some() { "; Secure" } else { "" })
        }
    };
    let text = format!("{COOKIE}={key}; Path=/{age}; HttpOnly; SameSite=Strict{secure}");
    HeaderValue::from_str(&text).unwrap_or(HeaderValue::from_static(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_one_time_key_works_once() {
        let sessions = Sessions::default();
        let key = sessions.one_time_key();
        assert!(!sessions.use_once("") && !sessions.use_once("0"));
        assert!(sessions.use_once(&key) && !sessions.use_once(&key));
    }

    #[test]
    fn messages_are_shown_once_to_their_own_browser() {
        let sessions = Sessions::default();
        let (mine, other) = (sessions.start(), sessions.start());
        sessions.say(&mine, Say::Success, "Saved.".into());
        assert!(sessions.take_said(&other).is_empty());
        assert_eq!(sessions.take_said(&mine).len(), 1);
        assert!(sessions.take_said(&mine).is_empty());
        sessions.end(&mine);
        assert!(!sessions.is_open(&mine) && sessions.is_open(&other));
    }

    #[test]
    fn a_window_stays_logged_in_for_as_long_as_it_is_open() {
        let app = set_cookie("k", &Mode::App { host: String::new() });
        assert!(!app.to_str().unwrap().contains("Max-Age"));
        let server = Mode::Server { origin: Some("https://unlist.example.org".into()) };
        assert!(
            set_cookie("k", &server).to_str().unwrap().contains("Max-Age=1209600; HttpOnly; SameSite=Strict; Secure")
        );
        assert!(set_cookie("", &server).to_str().unwrap().contains("Max-Age=0"));
        // As if nobody had used it for a month.
        for lasting in [true, false] {
            let sessions = Sessions::new(lasting);
            let key = sessions.start();
            let Some(then) = Instant::now().checked_sub(IDLE * 2) else { return }; // this computer just started
            sessions.kept().open.values_mut().for_each(|session| session.last_seen = then);
            assert_eq!(sessions.is_open(&key), lasting);
        }
    }

    #[test]
    fn five_tries_then_a_pause() {
        let sessions = Sessions::default();
        assert!((0..5).all(|_| sessions.may_try("10.0.0.9")));
        assert!(!sessions.may_try("10.0.0.9") && sessions.may_try("10.0.0.8"));
        sessions.forget_tries("10.0.0.9");
        assert!(sessions.may_try("10.0.0.9"));
    }
}
