// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Unlist: one program, as an app with its own window or as a server for a household.

pub mod cases;
pub mod countries;
pub mod db;
pub mod files;
pub mod hex;
pub mod household;
pub mod i18n;
pub mod imap;
pub mod letters;
pub mod lifecycle;
pub mod message;
pub mod model;
pub mod paths;
pub mod providers;
pub mod secrets;
pub mod smtp;
pub mod subjects;
pub mod text_enum;
pub mod web;
#[cfg(feature = "window")]
pub mod window;
mod wire;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
