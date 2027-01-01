// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Legal notices. None of these pages needs a login: the notices must always be reachable.

use std::env;

use axum::{
    body::Body,
    http::{HeaderValue, header},
    response::Response,
};
use minijinja::context;

use super::{Ctx, Failure, view};
use crate::VERSION;

const COPYRIGHT: &str = "Copyright (C) 2026 The Unlist contributors";
const LICENCE: &str = include_str!("../../LICENSE");
/// Written by `tools/notices.sh`.
const NOTICES: &str = include_str!("../../THIRD-PARTY-NOTICES-RUST.txt");

/// Where the Corresponding Source of this running version can be had (AGPL section 13).
///
/// The Operator of a modified instance sets UNLIST_SOURCE_URL to their own source.
pub fn source_url() -> String {
    source_or_ours(&env::var("UNLIST_SOURCE_URL").unwrap_or_default())
}

fn source_or_ours(custom: &str) -> String {
    let custom = custom.trim();
    let lower = custom.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return custom.to_owned();
    }
    format!("{}/tree/v{VERSION}", env!("CARGO_PKG_REPOSITORY"))
}

fn text(text: &'static str) -> Response {
    let mut response = Response::new(Body::from(text));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    response
}

pub fn about(ctx: &mut Ctx) -> Result<Response, Failure> {
    view::page(ctx, "legal/about.html", context!(copyright => COPYRIGHT))
}

pub fn licence(_: &mut Ctx) -> Result<Response, Failure> {
    Ok(text(LICENCE))
}

pub fn notices(_: &mut Ctx) -> Result<Response, Failure> {
    Ok(text(NOTICES))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_web_address_replaces_the_source_link() {
        assert_eq!(source_or_ours(" HTTPS://example.org/my/fork "), "HTTPS://example.org/my/fork");
        for other in ["", "javascript:alert(1)", "example.org"] {
            assert!(source_or_ours(other).ends_with(&format!("/tree/v{VERSION}")), "{other}");
        }
    }
}
