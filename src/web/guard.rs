// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Who may talk to Unlist at all, judged by the headers.

use std::net::{IpAddr, Ipv6Addr};

use axum::http::{HeaderMap, StatusCode, header};

use super::{App, Failure, Mode};

fn text<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
}

fn without_port(host: &str) -> &str {
    match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or_default(),
        None => host.rsplit_once(':').map_or(host, |(name, _)| name),
    }
}

/// Names that only a home network gives out: no website can have one.
fn is_home_name(name: &str) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name.parse::<IpAddr>().is_ok()
        || (!name.is_empty() && !name.contains('.'))
        || [".local", ".lan", ".home", ".internal", ".home.arpa", ".fritz.box", ".localhost"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

/// A website can let its own name point at this computer and then talk to Unlist as if it were its
/// own server ("DNS rebinding"). Its name is then in the Host header, so unknown names are refused.
pub fn host(mode: &Mode, headers: &HeaderMap) -> Result<(), Failure> {
    let host = text(headers, header::HOST.as_str());
    let known = match mode {
        Mode::App { host: own } => host == own,
        Mode::Server { origin: Some(origin) } => {
            origin.split_once("://").is_some_and(|(_, name)| name.eq_ignore_ascii_case(host))
        }
        Mode::Server { origin: None } => is_home_name(without_port(host)),
    };
    known.then_some(()).ok_or(Failure::Refused(StatusCode::MISDIRECTED_REQUEST, "Unlist does not know this address."))
}

/// A change must come from one of Unlist's own pages, not from a form on a website. Browsers say
/// where a form was sent from, and no page can change that.
pub fn own_page(mode: &Mode, headers: &HeaderMap) -> Result<(), Failure> {
    let origin = text(headers, header::ORIGIN.as_str());
    let own = match mode {
        Mode::Server { origin: Some(public) } => origin == public,
        _ if origin.is_empty() => text(headers, "sec-fetch-site") == "same-origin",
        _ => origin.strip_prefix("http://").is_some_and(|name| name == text(headers, header::HOST.as_str())),
    };
    own.then_some(()).ok_or(Failure::Refused(StatusCode::FORBIDDEN, "This did not come from one of Unlist's pages."))
}

/// Whether connections from `peer` come for others: this machine, or the one in UNLIST_PROXY.
pub fn is_proxy(proxy: Option<IpAddr>, peer: IpAddr) -> bool {
    peer.to_canonical().is_loopback() || proxy.is_some_and(|proxy| proxy.to_canonical() == peer.to_canonical())
}

/// The client's address, for counting failed logins. Behind the Operator's proxy, the last hop it
/// added; from anybody else the header is only a claim. Whoever has an IPv6 address has a whole /64.
pub fn client_address(app: &App, peer: Option<IpAddr>, headers: &HeaderMap) -> String {
    let Some(mut ip) = peer else { return String::new() };
    if is_proxy(app.proxy, ip) && matches!(app.mode, Mode::Server { origin: Some(_) }) {
        let last = text(headers, "x-forwarded-for").rsplit(',').next().unwrap_or_default().trim();
        ip = last.parse().unwrap_or(ip);
    }
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => format!("{}/64", Ipv6Addr::from_bits(ip.to_bits() >> 64 << 64)),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        pairs.iter().map(|(name, value)| (name.parse().unwrap(), value.parse().unwrap())).collect()
    }

    #[test]
    fn only_names_unlist_can_have() {
        let app = Mode::App { host: "127.0.0.1:4711".into() };
        let home = Mode::Server { origin: None };
        let public = Mode::Server { origin: Some("https://unlist.example.org".into()) };
        for (mode, name, allowed) in [
            (&app, "127.0.0.1:4711", true),
            (&app, "127.0.0.1:4712", false),
            (&app, "localhost:4711", false),
            (&app, "evil.example", false),
            (&home, "192.168.1.5:8000", true),
            (&home, "[fd00::5]:8000", true),
            (&home, "localhost:8000", true),
            (&home, "homeserver:8000", true),
            (&home, "nas.fritz.box", true),
            (&home, "evil.example:8000", false),
            (&home, "192.168.1.5.evil.example", false),
            (&home, "", false),
            (&public, "unlist.example.org", true),
            (&public, "192.168.1.5:8000", false),
        ] {
            assert_eq!(host(mode, &headers(&[("host", name)])).is_ok(), allowed, "{mode:?} {name}");
        }
    }

    #[test]
    fn changes_only_from_own_pages() {
        let app = Mode::App { host: "127.0.0.1:4711".into() };
        let public = Mode::Server { origin: Some("https://unlist.example.org".into()) };
        for (mode, extra, allowed) in [
            (&app, &[("origin", "http://127.0.0.1:4711")][..], true),
            (&app, &[("origin", "http://127.0.0.1:9999")], false),
            (&app, &[("origin", "https://evil.example")], false),
            (&app, &[("origin", "null")], false),
            (&app, &[("sec-fetch-site", "same-origin")], true),
            (&app, &[("sec-fetch-site", "cross-site")], false),
            (&app, &[], false),
            (&public, &[("origin", "https://unlist.example.org")], true),
            (&public, &[("origin", "http://unlist.example.org")], false),
            (&public, &[("sec-fetch-site", "same-origin")], false),
        ] {
            let all = [&[("host", "127.0.0.1:4711")][..], extra].concat();
            assert_eq!(own_page(mode, &headers(&all)).is_ok(), allowed, "{mode:?} {extra:?}");
        }
    }

    #[test]
    fn only_the_own_proxy_is_believed() {
        let server = |origin: Option<&str>, proxy: Option<&str>| {
            let mut app = App::new(Mode::Server { origin: origin.map(str::to_owned) }, PathBuf::new());
            app.proxy = proxy.map(|ip| ip.parse().unwrap());
            app
        };
        let public = Some("https://unlist.example.org");
        let forwarded = headers(&[("x-forwarded-for", "6.6.6.6, 203.0.113.9")]);
        let long = headers(&[("x-forwarded-for", "2001:db8:1:2:3:4:5:6")]);
        for (app, peer, headers, address) in [
            (server(public, None), "127.0.0.1", &forwarded, "203.0.113.9"),
            (server(public, None), "::ffff:127.0.0.1", &forwarded, "203.0.113.9"),
            (server(public, None), "127.0.0.1", &long, "2001:db8:1:2::/64"),
            (server(public, None), "172.17.0.1", &forwarded, "172.17.0.1"),
            (server(public, Some("172.17.0.1")), "172.17.0.1", &forwarded, "203.0.113.9"),
            (server(public, Some("172.17.0.1")), "172.17.0.2", &forwarded, "172.17.0.2"),
            (server(None, None), "127.0.0.1", &forwarded, "127.0.0.1"),
        ] {
            assert_eq!(client_address(&app, Some(peer.parse().unwrap()), headers), address);
        }
    }
}
