// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Unlist: one program, as an app with its own window or as a server for a household.

pub mod db;
pub mod domains;
pub mod files;
pub mod hex;
pub mod i18n;
pub mod lifecycle;
pub mod mbox;
pub mod message;
pub mod model;
pub mod paths;
pub mod psl;
pub mod reply_text;
pub mod scanner;
pub mod secrets;
pub mod text_enum;
pub mod web;
#[cfg(feature = "window")]
pub mod window;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
