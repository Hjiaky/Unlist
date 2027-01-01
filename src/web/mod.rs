// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The pages, served over HTTP: to Unlist's own window on this computer, or to a household.
//!
//! What every request passes (`respond`), in this order:
//! 1. the host name must be one Unlist can have, so that no website can point its own name here;
//! 2. a change (POST) must come from one of Unlist's own pages;
//! 3. the browser must be logged in, except on the few pages in `routes::OPEN`.
//!
//! Pages are plain functions, each with its own database connection, on a thread that may block.

pub mod about;
pub mod backup;
pub mod breaches;
pub mod cases;
pub mod complaints;
pub mod fields;
pub mod forms;
pub mod guard;
pub mod home;
pub mod llm;
pub mod mail;
pub mod organizations;
pub mod pages;
pub mod routes;
pub mod session;
pub mod stats;
pub mod subjects;
pub mod view;

use std::{
    collections::HashMap,
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::Duration,
};

use axum::{
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    server::graceful::GracefulShutdown,
};
use rusqlite::Connection;
use tokio::net::TcpListener;

use crate::{
    db,
    i18n::{Lang, tr, with_lang},
};
use forms::Form;
use session::Sessions;

pub type Page = fn(&mut Ctx) -> Result<Response, Failure>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// In Unlist's own window: only this computer, only this port, no login page.
    App { host: String },
    /// For a household. `origin` is the address of the Operator's own HTTPS proxy, if there is one.
    Server { origin: Option<String> },
}

pub struct App {
    pub mode: Mode,
    pub data: PathBuf,
    pub sessions: Sessions,
    /// UNLIST_PROXY: where the Operator's proxy is, if it is not on this machine.
    pub proxy: Option<IpAddr>,
    /// Every page holds it for reading while it uses the data; a restore needs it alone.
    pub in_use: RwLock<()>,
}

impl App {
    pub fn new(mode: Mode, data: PathBuf) -> Self {
        let sessions = Sessions::new(matches!(mode, Mode::App { .. }));
        Self { mode, data, sessions, proxy: None, in_use: RwLock::default() }
    }

    /// Use the data for a moment on a background thread. Not for pages: they already hold `in_use`.
    pub fn with_db<T, E: From<rusqlite::Error>>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, E>,
    ) -> Result<T, E> {
        let _in_use = self.in_use.read().unwrap_or_else(PoisonError::into_inner);
        work(&mut db::connect(&self.data.join(db::FILE))?)
    }

    pub fn is_window(&self) -> bool {
        matches!(self.mode, Mode::App { .. })
    }
}

/// Why a page could not be shown.
#[derive(Debug)]
pub enum Failure {
    NotFound,
    Refused(StatusCode, &'static str),
    /// Logged; the page says only that something went wrong.
    Broken(Box<dyn std::error::Error + Send + Sync>),
}

impl<E: std::error::Error + Send + Sync + 'static> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Broken(Box::new(error))
    }
}

/// One request, as a page sees it.
pub struct Ctx {
    pub app: Arc<App>,
    pub db: Connection,
    pub path: String,
    pub params: Vec<String>,
    pub query: Form,
    pub form: Form,
    /// All headers, the cookies among them.
    pub cookies: HeaderMap,
    pub address: String,
    /// The browser's session key, if it is logged in.
    pub session: Option<String>,
}

impl Ctx {
    /// The number in the address, such as a Case's.
    pub fn id(&self, index: usize) -> Result<i64, Failure> {
        self.params.get(index).and_then(|text| text.parse().ok()).ok_or(Failure::NotFound)
    }

    /// Whether the browser, or the app's window, runs on Windows.
    pub fn on_windows(&self) -> bool {
        self.cookies
            .get(header::USER_AGENT)
            .and_then(|name| name.to_str().ok())
            .is_some_and(|name| name.contains("Windows"))
    }

    /// Say something on the next page that is shown.
    pub fn say(&self, kind: session::Say, text: impl Into<String>) {
        if let Some(key) = &self.session {
            self.app.sessions.say(key, kind, text.into());
        }
    }
}

pub fn redirect(to: &str) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    let to = HeaderValue::from_str(to).unwrap_or(HeaderValue::from_static("/"));
    response.headers_mut().insert(header::LOCATION, to);
    response
}

const HEADERS: [(HeaderName, &str); 8] = [
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; form-action 'self'; \
         frame-ancestors 'none'; base-uri 'none'",
    ),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (header::X_FRAME_OPTIONS, "DENY"),
    (header::REFERRER_POLICY, "same-origin"),
    (HeaderName::from_static("cross-origin-opener-policy"), "same-origin"),
    (HeaderName::from_static("cross-origin-resource-policy"), "same-origin"),
    (HeaderName::from_static("permissions-policy"), "camera=(), microphone=(), geolocation=(), payment=(), usb=()"),
    (header::CACHE_CONTROL, "no-store"),
];

fn failed(failure: Failure) -> Response {
    let (status, text) = match failure {
        Failure::NotFound => (StatusCode::NOT_FOUND, tr("This page does not exist.")),
        Failure::Refused(status, text) => (status, tr(text)),
        Failure::Broken(error) => {
            crate::log!("a page failed: {error}");
            (StatusCode::INTERNAL_SERVER_ERROR, tr("Something went wrong. Nothing was sent."))
        }
    };
    let mut response = view::error_page(&text).unwrap_or_else(|_| Response::new(Body::from(text)));
    *response.status_mut() = status;
    response
}

pub async fn respond(State(app): State<Arc<App>>, request: Request) -> Response {
    let header_lang = request.headers().get(header::ACCEPT_LANGUAGE).and_then(|value| value.to_str().ok());
    let lang = Lang::from_header(header_lang.unwrap_or_default());
    let secure = matches!(&app.mode, Mode::Server { origin: Some(_) });
    let mut response = match answer(app, request, lang).await {
        Ok(response) => response,
        Err(failure) => with_lang(lang, || failed(failure)),
    };
    for (name, value) in HEADERS {
        response.headers_mut().entry(name).or_insert(HeaderValue::from_static(value));
    }
    if secure {
        let year = HeaderValue::from_static("max-age=31536000");
        response.headers_mut().insert(header::STRICT_TRANSPORT_SECURITY, year);
    }
    response
}

async fn answer(app: Arc<App>, request: Request, lang: Lang) -> Result<Response, Failure> {
    let (parts, body) = request.into_parts();
    guard::host(&app.mode, &parts.headers)?;
    if let Some(file) = pages::asset(parts.uri.path()) {
        return Ok(file);
    }
    let change = match parts.method {
        Method::GET | Method::HEAD => false,
        Method::POST => true,
        _ => return Err(Failure::Refused(StatusCode::METHOD_NOT_ALLOWED, "This page does not exist.")),
    };
    if change {
        guard::own_page(&app.mode, &parts.headers)?;
    }
    let path = parts.uri.path().to_owned();
    let (page, params, open) = routes::find(change, &path).ok_or(Failure::NotFound)?;
    let session = session::cookie(&parts.headers).filter(|key| app.sessions.is_open(key));
    if session.is_none() && !open {
        return match app.mode {
            Mode::App { .. } => Err(Failure::Refused(StatusCode::FORBIDDEN, "Open Unlist from its own window.")),
            Mode::Server { .. } => Ok(redirect("/login/")),
        };
    }
    // Read the body only now: nobody who is not logged in can fill the disk.
    let form = if change { forms::read(&app.data, &path, &parts.headers, body, open).await? } else { Form::default() };
    let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|info| info.0.ip());
    let address = guard::client_address(&app, peer, &parts.headers);
    let query = Form::parse(parts.uri.query().unwrap_or_default());
    let cookies = parts.headers;
    let used = session.clone().filter(|_| !app.is_window());
    let logins = app.clone();
    let work = move || {
        with_lang(lang, || {
            let app_kept = app.clone();
            let _in_use =
                (path != backup::RESTORE).then(|| app_kept.in_use.read().unwrap_or_else(PoisonError::into_inner));
            let db = db::connect(&app.data.join(db::FILE))?;
            page(&mut Ctx { app, db, path, params, query, form, cookies, address, session })
        })
    };
    let mut response = tokio::task::spawn_blocking(work).await.unwrap_or_else(|error| Err(error.into()))?;
    // A browser that is used stays logged in.
    if let Some(key) = used.filter(|key| logins.sessions.is_open(key)) {
        response.headers_mut().append(header::SET_COOKIE, session::set_cookie(&key, &logins.mode));
    }
    Ok(response)
}

/// How long a browser may take for the headers of its next request.
const HEADERS_TAKE: Duration = Duration::from_secs(20);
/// Open connections, in all and from one address. Under the usual limit of 1024 open files, this leaves
/// enough for the database.
const CONNECTIONS: usize = 400;
const FROM_ONE: usize = 50;

/// One open connection, counted until it is dropped.
struct Place(Arc<Mutex<HashMap<IpAddr, usize>>>, IpAddr);

impl Place {
    fn take(open: &Arc<Mutex<HashMap<IpAddr, usize>>>, from: IpAddr, limit: usize) -> Option<Self> {
        let mut all = open.lock().unwrap_or_else(PoisonError::into_inner);
        let free = all.values().sum::<usize>() < CONNECTIONS && all.get(&from).copied().unwrap_or(0) < limit;
        free.then(|| {
            *all.entry(from).or_default() += 1;
            Self(open.clone(), from)
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = all.get_mut(&self.1) {
            *count -= 1;
        }
        all.retain(|_, count| *count > 0);
    }
}

/// Serve until the process ends or is asked to stop; then let running pages finish.
pub async fn serve(listener: TcpListener, app: Arc<App>) -> std::io::Result<()> {
    let open = Arc::new(Mutex::new(HashMap::new()));
    let running = GracefulShutdown::new();
    let mut stop = std::pin::pin!(asked_to_stop());
    loop {
        let accepted = tokio::select! { accepted = listener.accept() => accepted, () = &mut stop => break };
        let (stream, peer) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                crate::log!("a connection was lost: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await; // too many open files, perhaps
                continue;
            }
        };
        // Everybody's connections come from the proxy.
        let limit = if guard::is_proxy(app.proxy, peer.ip()) { CONNECTIONS } else { FROM_ONE };
        let Some(place) = Place::take(&open, peer.ip().to_canonical(), limit) else { continue };
        let app = app.clone();
        let service = service_fn(move |mut request: axum::http::Request<Incoming>| {
            request.extensions_mut().insert(ConnectInfo(peer));
            let app = app.clone();
            async move { Ok::<_, Infallible>(respond(State(app), request.map(Body::new)).await) }
        });
        let mut http = http1::Builder::new();
        http.timer(TokioTimer::new()).header_read_timeout(HEADERS_TAKE);
        let connection = running.watch(http.serve_connection(TokioIo::new(stream), service));
        tokio::spawn(async move {
            let _ = connection.await; // a browser that went away
            drop(place);
        });
    }
    let _ = tokio::time::timeout(Duration::from_secs(30), running.shutdown()).await;
    Ok(())
}

async fn asked_to_stop() {
    let interrupt = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! { _ = interrupt => {}, _ = terminate.recv() => {} }
            return;
        }
    }
    let _ = interrupt.await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_cannot_take_every_connection() {
        let open = Arc::default();
        let (one, other): (IpAddr, IpAddr) = ("192.168.1.66".parse().unwrap(), "192.168.1.2".parse().unwrap());
        let mut held: Vec<Place> = std::iter::from_fn(|| Place::take(&open, one, FROM_ONE)).collect();
        assert_eq!(held.len(), FROM_ONE);
        held.extend(std::iter::from_fn(|| Place::take(&open, other, CONNECTIONS)));
        assert_eq!(held.len(), CONNECTIONS);
        held.clear();
        assert!(Place::take(&open, one, FROM_ONE).is_some() && open.lock().unwrap().is_empty());
    }
}
