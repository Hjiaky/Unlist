// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The one way Unlist reads from the web: a plain GET, when the Operator presses a button.

use std::{io::Read, time::Duration};

use ureq::tls::{RootCerts, TlsConfig};

/// http and https only, no cookies, at most 5 redirects, and no more than `limit` bytes.
pub fn get(url: &str, user_agent: &str, limit: u64, timeout: Duration) -> Result<Vec<u8>, Error> {
    let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(Error::Failed("only http and https addresses can be fetched".to_owned()));
    }
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .max_redirects(5)
            .user_agent(user_agent)
            .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
            .build(),
    );
    let failed = |error: &dyn std::fmt::Display| Error::Failed(error.to_string());
    let response = agent.get(url).header("Accept", "application/json").call().map_err(|e| failed(&e))?;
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
