// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The notices inside the program name everything Cargo.lock brings in.

const NOTICES: &str = include_str!("../THIRD-PARTY-NOTICES-RUST.txt");
const LOCK: &str = include_str!("../Cargo.lock");

#[test]
fn every_crate_in_the_lock_file_is_named() {
    let value = |block: &str, key: &str| {
        let line = block.lines().find_map(|line| line.strip_prefix(key)).unwrap_or_default();
        line.trim_matches([' ', '=', '"']).to_owned()
    };
    let missing: Vec<String> = LOCK
        .split("[[package]]")
        .skip(1)
        .map(|block| (value(block, "name "), value(block, "version ")))
        .filter(|(name, _)| name != "unlist")
        .map(|(name, version)| format!("- {name} {version} ("))
        .filter(|entry| !NOTICES.lines().any(|line| line.starts_with(entry.as_str())))
        .collect();
    assert!(missing.is_empty(), "run tools/notices.sh; not in the notices: {missing:#?}");
    for data in ["Public Suffix List", "JustDeleteMe", "Have I Been Pwned", "datarequests.org"] {
        assert!(NOTICES.contains(&format!("=== {data}")), "{data}");
    }
}
