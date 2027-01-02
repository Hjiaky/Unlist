// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Unlist: one program, as an app with its own window or as a server for a household.

#![warn(clippy::print_stdout)] // in `unlist mcp` it carries the protocol

pub mod background;
pub mod backup;
pub mod breaches;
pub mod cases;
pub mod chart;
pub mod complaints;
pub mod countries;
pub mod db;
pub mod deadlines;
pub mod domains;
pub mod fetch;
pub mod files;
pub mod hex;
pub mod household;
pub mod i18n;
pub mod imap;
pub mod letters;
pub mod lifecycle;
pub mod llm;
pub mod log;
pub mod mail;
pub mod mail_out;
pub mod mbox;
pub mod mcp;
pub mod message;
pub mod model;
pub mod organizations;
pub mod outgoing;
pub mod paths;
pub mod program;
pub mod providers;
pub mod psl;
pub mod replies;
pub mod reply_text;
pub mod scanner;
pub mod secrets;
pub mod smtp;
pub mod stats;
pub mod storage;
pub mod subjects;
pub mod text_enum;
pub mod updates;
pub mod web;
#[cfg(feature = "window")]
pub mod window;
mod wire;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
