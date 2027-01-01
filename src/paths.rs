// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Where Unlist keeps its state: one data folder, and the key of stored secrets apart from it, so
//! that a copy of the data never contains the key.

use std::{env, path::PathBuf};

fn from_env(name: &str) -> Option<PathBuf> {
    env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from)
}

fn home() -> PathBuf {
    from_env("HOME").or_else(|| from_env("USERPROFILE")).unwrap_or_else(|| PathBuf::from("."))
}

pub fn data_dir() -> PathBuf {
    from_env("UNLIST_DATA_DIR").unwrap_or_else(|| {
        if cfg!(windows) {
            from_env("LOCALAPPDATA").unwrap_or_else(home).join("Unlist").join("data")
        } else if cfg!(target_os = "macos") {
            home().join("Library/Application Support/Unlist/data")
        } else {
            from_env("XDG_DATA_HOME").unwrap_or_else(|| home().join(".local/share")).join("unlist")
        }
    })
}

pub fn key_file() -> PathBuf {
    from_env("UNLIST_KEY_FILE").unwrap_or_else(|| {
        if cfg!(windows) {
            from_env("APPDATA").unwrap_or_else(home).join("Unlist").join("unlist.key")
        } else if cfg!(target_os = "macos") {
            home().join("Library/Application Support/Unlist/unlist.key")
        } else {
            from_env("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config")).join("unlist/unlist.key")
        }
    })
}
