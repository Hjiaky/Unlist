// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Whether a newer Unlist is out. Asked only when somebody presses the button, and nothing is
//! downloaded: the answer is a link.

use std::time::Duration;

use serde::Deserialize;

use crate::{VERSION, fetch};

const PROJECT: &str = env!("CARGO_PKG_REPOSITORY");
const USER_AGENT: &str = "Unlist (update check requested by the Operator)";
const LONGEST: u64 = 5_000_000;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

/// What sorts versions: `1.0.0-beta.2` comes before `1.0.0-rc.1`, and that before `1.0.0`.
type Order = ([u64; 3], bool, String, u64);

fn order(version: &str) -> Option<Order> {
    let (numbers, stage) = version.split_once('-').map_or((version, None), |(numbers, stage)| (numbers, Some(stage)));
    let numbers: Vec<u64> = numbers.split('.').map(|number| number.parse().ok()).collect::<Option<_>>()?;
    let (name, number) = match stage {
        None => ("", 0),
        Some(stage) => stage.split_once('.').and_then(|(name, number)| Some((name, number.parse().ok()?)))?,
    };
    let known = ["", "alpha", "beta", "rc"].contains(&name);
    known.then_some((numbers.try_into().ok()?, stage.is_none(), name.to_owned(), number))
}

/// The newest version after `ours`. A version for trying out is offered only to one of its kind.
fn newest_after(ours: &str, releases: &[Release]) -> Option<String> {
    let ours = order(ours)?;
    let versions = releases.iter().filter_map(|release| release.tag_name.strip_prefix('v'));
    let known = versions.filter_map(|version| Some((order(version)?, version)));
    let newer = known.filter(|(order, _)| *order > ours && (order.1 || !ours.1));
    newer.max().map(|(_, version)| version.to_owned())
}

/// The newer version, if there is one, or why nobody knows.
pub fn look() -> Result<Option<String>, String> {
    let url = PROJECT.replace("https://github.com/", "https://api.github.com/repos/") + "/releases";
    let found = fetch::get(&url, USER_AGENT, LONGEST, Duration::from_secs(15)).map_err(|error| error.to_string())?;
    let releases: Vec<Release> = serde_json::from_slice(&found).map_err(|error| error.to_string())?;
    Ok(newest_after(VERSION, &releases))
}

/// Where a version can be read about and downloaded.
pub fn page_of(version: &str) -> String {
    format!("{PROJECT}/releases/tag/v{version}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn newest(ours: &str, tags: &[&str]) -> Option<String> {
        let releases: Vec<Release> = tags.iter().map(|&tag| Release { tag_name: tag.to_owned() }).collect();
        newest_after(ours, &releases)
    }

    #[test]
    fn only_a_later_version_is_offered() {
        assert!(order(VERSION).is_some());
        assert_eq!(newest("1.0.0-beta.9", &["v1.0.0-beta.10", "v1.0.0-beta.2"]).as_deref(), Some("1.0.0-beta.10"));
        assert_eq!(newest("1.0.0-beta.9", &["v1.0.0-rc.1", "v1.0.0", "v1.0.0-rc.2"]).as_deref(), Some("1.0.0"));
        assert_eq!(newest("1.9.0", &["v1.10.0", "v2.0.0-beta.1"]).as_deref(), Some("1.10.0"));
        assert_eq!(newest("1.0.0", &["v1.0.0", "v1.0.0-rc.3", "v0.9.9"]), None);
        // Whoever can name a release does not get a link of their own making into the page.
        assert_eq!(newest("1.0.0", &["v9", "9.0.0", "v9.0.0/../../x", "v9.0.0-zeta.1", "v9.0.0.0", ""]), None);
    }
}
