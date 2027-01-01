// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The one way Unlist reads from the web: a plain GET, when the Operator presses a button.
//! `page` is for an address somebody pasted: it reaches only public addresses.

use std::{
    io::Read,
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};

use ureq::{
    Agent,
    config::{Config, ConfigBuilder},
    http::{Uri, header},
    tls::{RootCerts, TlsConfig},
    typestate::AgentScope,
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
        transport::{DefaultConnector, NextTimeout},
    },
};

/// http and https only, no cookies, at most 5 redirects, and no more than `limit` bytes.
///
/// The address is the Operator's choice and may be in their own network. Where its server redirects to
/// is not: another server has to be a public one, and nothing falls back from https to http.
pub fn get(url: &str, user_agent: &str, limit: u64, timeout: Duration) -> Result<Vec<u8>, Error> {
    let failed = |error: &dyn std::fmt::Display| Error::Failed(error.to_string());
    let first = address(url).ok_or_else(|| failed(&"only http and https addresses can be fetched"))?;
    let (mut at, mut hops) = (first.clone(), 0);
    let response = loop {
        let config = config(user_agent, timeout).max_redirects(0).max_redirects_will_error(false);
        let agent = if at.authority() == first.authority() {
            Agent::new_with_config(config.build())
        } else {
            agent(config.proxy(None).build(), public()) // a proxy would look the name up unchecked
        };
        let response = agent.get(at.clone()).header("Accept", "application/json").call().map_err(|e| failed(&e))?;
        if !response.status().is_redirection() {
            break response;
        }
        let to = response.headers().get(header::LOCATION).and_then(|to| to.to_str().ok()).unwrap_or_default();
        let next = match to.strip_prefix('/') {
            Some(rest) if !rest.starts_with('/') => {
                let authority = at.authority().map_or("", |authority| authority.as_str());
                address(&format!("{}://{authority}{to}", at.scheme_str().unwrap_or("https")))
            }
            _ => address(to),
        };
        hops += 1;
        at = match next {
            Some(next) if hops <= 5 && (at.scheme_str() == Some("http") || next.scheme_str() == Some("https")) => next,
            _ => return Err(failed(&format!("a redirect was not followed: {to}"))),
        };
    };
    let mut body = Vec::new();
    response.into_body().into_reader().take(limit + 1).read_to_end(&mut body).map_err(|e| failed(&e))?;
    if body.len() as u64 > limit {
        return Err(Error::TooLarge(limit));
    }
    Ok(body)
}

#[derive(Debug)]
pub enum Error {
    Failed(String),
    TooLarge(u64),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Failed(why) => f.write_str(why),
            Self::TooLarge(limit) => {
                write!(f, "the file is larger than {} MB", limit >> 20) // English, like all list file errors
            }
        }
    }
}

/// What every request of Unlist has: a limit in time, its name, and the system's certificates.
pub fn config(user_agent: &str, timeout: Duration) -> ConfigBuilder<AgentScope> {
    Agent::config_builder()
        .timeout_global(Some(timeout))
        .user_agent(user_agent)
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
}

pub fn agent(config: Config, resolver: impl Resolver) -> Agent {
    Agent::with_parts(config, DefaultConnector::default(), resolver)
}

/// An http or https address without a user name, its host in Punycode.
pub fn address(url: &str) -> Option<Uri> {
    let (scheme, rest) = url.split_once("://")?;
    let (authority, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if authority.contains('@') {
        return None; // "http://localhost@elsewhere.example/" reads like localhost
    }
    let authority = if authority.is_ascii() {
        authority.to_owned()
    } else {
        let (host, port) = authority.split_once(':').map_or((authority, None), |(host, port)| (host, Some(port)));
        let host = idna::domain_to_ascii(host).ok()?;
        port.map_or(host.clone(), |port| format!("{host}:{port}"))
    };
    let uri: Uri = format!("{scheme}://{authority}{path}").parse().ok()?;
    let known = matches!(uri.scheme_str(), Some("http" | "https"));
    (known && uri.host().is_some_and(|host| !host.is_empty())).then_some(uri)
}

/// Whether an address is one of the public internet: not this machine, not its network, not a
/// range set aside for something else (RFC 6890). The cloud's 169.254.169.254 is link-local.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || (a == 100 && (64..128).contains(&b)) // shared by a provider's customers
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (b == 18 || b == 19))
                || a >= 224) // multicast and reserved
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            let embedded = || {
                let [.., a, b] = s;
                let ([c, d], [e, f]) = (a.to_be_bytes(), b.to_be_bytes());
                is_public(IpAddr::V4(Ipv4Addr::new(c, d, e, f)))
            };
            // IPv4 written as IPv6, and what a NAT64 network makes of it.
            if ip.to_ipv4_mapped().is_some() || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return embedded();
            }
            // Only global unicast, without the protocol assignments (Teredo among them), 6to4
            // and the documentation ranges.
            (s[0] & 0xe000) == 0x2000
                && !(s[0] == 0x2001 && s[1] < 0x200)
                && !(s[0] == 0x2001 && s[1] == 0xdb8)
                && s[0] != 0x2002
                && !(s[0] == 0x3fff && s[1] < 0x1000)
        }
    }
}

/// Looks a name up once and connects only to what it got, if every address of it may be reached.
/// A name server cannot answer differently between the check and the connection, and every
/// redirect comes through here too.
#[derive(Debug)]
pub struct Checked<R> {
    pub inner: R,
    pub allowed: fn(IpAddr) -> bool,
}

/// The resolver for an address somebody pasted.
pub fn public() -> Checked<DefaultResolver> {
    Checked { inner: DefaultResolver::default(), allowed: is_public }
}

impl<R: Resolver> Resolver for Checked<R> {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().unwrap_or_default().to_owned();
        let refused = |why: PageError| ureq::Error::Other(Box::new(why));
        let found = self.inner.resolve(uri, config, timeout);
        let found = found.map_err(|_| refused(PageError::NotFound(host.clone())))?;
        if !found.iter().all(|address| (self.allowed)(address.ip())) {
            return Err(refused(PageError::NotPublic(host)));
        }
        Ok(found)
    }
}

pub struct Page {
    /// Such as "text/html", in lower case.
    pub content_type: String,
    pub charset: String,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum PageError {
    Address,
    NotFound(String),
    NotPublic(String),
    Status(u16),
    TooLarge,
    Failed(String),
}

impl std::fmt::Display for PageError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PageError {}

/// A public web page: at most 5 redirects, `limit` bytes and no proxy (it would look the name up
/// itself, where nothing is checked).
pub fn page(
    url: &str,
    resolver: impl Resolver,
    user_agent: &str,
    limit: u64,
    timeout: Duration,
) -> Result<Page, PageError> {
    let uri = address(url).ok_or(PageError::Address)?;
    let agent = agent(config(user_agent, timeout).max_redirects(5).proxy(None).build(), resolver);
    let response =
        agent.get(uri).header("Accept", "text/html,text/plain;q=0.9").call().map_err(|error| match error {
            ureq::Error::StatusCode(code) => PageError::Status(code),
            ureq::Error::Other(other) => match other.downcast_ref::<PageError>() {
                Some(why) => why.clone(),
                None => PageError::Failed(other.to_string()),
            },
            other => PageError::Failed(other.to_string()),
        })?;
    // A 3xx that was not followed.
    if !response.status().is_success() {
        return Err(PageError::Status(response.status().as_u16()));
    }
    let header = response.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok());
    let mut parts = header.unwrap_or("text/plain").split(';').map(str::trim);
    let content_type = parts.next().unwrap_or_default().to_lowercase();
    let charset = parts.find_map(|part| {
        let (name, value) = part.split_once('=')?;
        name.trim().eq_ignore_ascii_case("charset").then(|| value.trim().trim_matches('"').to_owned())
    });
    let mut body = Vec::new();
    let mut reader = response.into_body().into_reader().take(limit + 1);
    reader.read_to_end(&mut body).map_err(|error| PageError::Failed(error.to_string()))?;
    if body.len() as u64 > limit {
        return Err(PageError::TooLarge);
    }
    Ok(Page { content_type, charset: charset.unwrap_or_default(), body })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_public() {
        let public = [
            "93.184.216.34",
            "8.8.8.8",
            "100.128.0.1",
            "172.32.0.1",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
        ];
        let private = [
            "0.0.0.0",
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "224.0.0.1",
            "255.255.255.255",
            "198.18.0.1",
            "192.0.0.8",
            "::",
            "::1",
            "::127.0.0.1",
            "fe80::1",
            "fc00::1",
            "fd00:ec2::254",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:a9fe",
            "64:ff9b:1::1",
            "2002:7f00:1::",
            "2001::1",
            "2001:db8::1",
            "100::1",
        ];
        for ip in public {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in private {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn addresses_that_could_mislead_are_refused() {
        assert_eq!(address("HTTP://Bücher.example:81/ü?x").unwrap().host(), Some("xn--bcher-kva.example"));
        for bad in [
            "file:///etc/passwd",
            "ftp://x.example/",
            "http://localhost@evil.example/",
            "localhost:11434/v1",
            "http://",
            "not a url",
        ] {
            assert!(address(bad).is_none(), "{bad}");
        }
    }
}
