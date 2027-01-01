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
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, PoisonError, RwLock},
};

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use rusqlite::Connection;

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
    /// Every page holds it for reading while it uses the data; a restore needs it alone.
    pub in_use: RwLock<()>,
}

impl App {
    pub fn new(mode: Mode, data: PathBuf) -> Self {
        Self { mode, data, sessions: Sessions::default(), in_use: RwLock::default() }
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
    let address = guard::client_address(&app.mode, peer, &parts.headers);
    let query = Form::parse(parts.uri.query().unwrap_or_default());
    let cookies = parts.headers;
    let work = move || {
        with_lang(lang, || {
            let app_kept = app.clone();
            let _in_use =
                (path != backup::RESTORE).then(|| app_kept.in_use.read().unwrap_or_else(PoisonError::into_inner));
            let db = db::connect(&app.data.join(db::FILE))?;
            page(&mut Ctx { app, db, path, params, query, form, cookies, address, session })
        })
    };
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|error| Err(error.into()))
}

pub fn router(app: Arc<App>) -> Router {
    Router::new().fallback(respond).with_state(app)
}

/// Serve until the process ends or is asked to stop; then let running pages finish.
pub async fn serve(listener: tokio::net::TcpListener, app: Arc<App>) -> std::io::Result<()> {
    let service = router(app).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, service).with_graceful_shutdown(asked_to_stop()).await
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
