// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Encryption of stored secrets: mailbox app passwords and an LLM key. Everything else stays
//! readable in the database (Tao rule 3). The key lies apart from the data folder.

use std::{fs, io, path::PathBuf};

use chacha20poly1305::{
    Key, KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};

use crate::{files, hex, i18n::Text, paths};

const NONCE: usize = 24;

#[derive(Debug)]
pub enum SecretError {
    MissingKey(PathBuf),
    WrongKey,
    Io(io::Error),
}

impl SecretError {
    pub fn text(&self) -> Text {
        match self {
            Self::MissingKey(file) => Text::new(
                "No encryption key: set UNLIST_KEY or provide {file}. Mailbox and LLM credentials must be entered \
                 again once a key is set.",
            )
            .with("file", file.display().to_string()),
            Self::WrongKey => Text::new("This secret was stored with a different encryption key."),
            Self::Io(error) => Text::new("{error}").with("error", error.to_string()),
        }
    }
}

impl std::fmt::Display for SecretError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.text().fmt(f)
    }
}

impl std::error::Error for SecretError {}

/// Random bytes from the operating system.
pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the operating system gives random numbers");
    bytes
}

/// Make the key on the first start. True if it was made now.
pub fn ensure_key() -> io::Result<bool> {
    let file = paths::key_file();
    if std::env::var_os("UNLIST_KEY").is_some() || fs::metadata(&file).is_ok_and(|file| file.len() > 0) {
        return Ok(false);
    }
    let _ = fs::remove_file(&file); // an empty one: the disk was full, or the power went, on the first start
    files::write_private(&file, hex::encode(&random::<32>()).as_bytes())?;
    Ok(true)
}

fn cipher() -> Result<XChaCha20Poly1305, SecretError> {
    let text = match std::env::var("UNLIST_KEY") {
        _ if cfg!(test) => "07".repeat(32), // tests cannot set a variable for their threads alone
        Ok(key) if !key.is_empty() => key,
        _ => fs::read_to_string(paths::key_file()).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => SecretError::MissingKey(paths::key_file()),
            _ => SecretError::Io(error),
        })?,
    };
    let bytes: [u8; 32] =
        hex::decode(text.trim()).and_then(|bytes| bytes.try_into().ok()).ok_or(SecretError::WrongKey)?;
    Ok(XChaCha20Poly1305::new(&Key::from(bytes)))
}

/// `what` names the place the secret is for (such as a mailbox), so that it cannot be moved to another.
pub fn encrypt(plain: &str, what: &str) -> Result<String, SecretError> {
    let nonce = random::<NONCE>();
    let sealed = cipher()?
        .encrypt(&XNonce::from(nonce), Payload { msg: plain.as_bytes(), aad: what.as_bytes() })
        .map_err(|_| SecretError::WrongKey)?;
    Ok(hex::encode(&[&nonce[..], &sealed].concat()))
}

pub fn decrypt(stored: &str, what: &str) -> Result<String, SecretError> {
    let bytes = hex::decode(stored).filter(|bytes| bytes.len() > NONCE).ok_or(SecretError::WrongKey)?;
    let (nonce, sealed) = bytes.split_at(NONCE);
    let nonce: [u8; NONCE] = nonce.try_into().map_err(|_| SecretError::WrongKey)?;
    let plain = cipher()?
        .decrypt(&XNonce::from(nonce), Payload { msg: sealed, aad: what.as_bytes() })
        .map_err(|_| SecretError::WrongKey)?;
    String::from_utf8(plain).map_err(|_| SecretError::WrongKey)
}
