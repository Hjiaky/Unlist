// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Everything that changes a Case.

use rusqlite::Transaction;

use crate::subjects::ConsentRequired;

/// Why a step was not taken.
#[derive(Debug)]
pub enum CaseError {
    /// A sentence for the Operator.
    Say(String),
    Consent(ConsentRequired),
    Broken(rusqlite::Error),
    Files(std::io::Error),
}

impl From<ConsentRequired> for CaseError {
    fn from(error: ConsentRequired) -> Self {
        Self::Consent(error)
    }
}

impl From<rusqlite::Error> for CaseError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Broken(error)
    }
}

impl From<std::io::Error> for CaseError {
    fn from(error: std::io::Error) -> Self {
        Self::Files(error)
    }
}

impl std::fmt::Display for CaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Say(text) => f.write_str(text),
            Self::Consent(error) => error.fmt(f),
            Self::Broken(error) => error.fmt(f),
            Self::Files(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for CaseError {}

/// Close every Case of a Subject that is not closed yet, and drop its drafts.
pub fn stop_all(_db: &Transaction, _subject: i64, _reason: &str) -> Result<(), CaseError> {
    Ok(()) // filled in with the other steps of a Case
}
