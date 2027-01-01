// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What a browser sent: fields of an address or a form, and uploaded files.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
};
use http_body_util::{BodyExt, LengthLimitError, Limited};

use super::Failure;
use crate::{files, hex, secrets};

const TEXT_MAX: usize = 1024 * 1024;
const FIELDS_MAX: usize = 5000;
const FILE_MAX: u64 = 50 * 1024 * 1024;
/// A mailbox export or a backup. It is streamed to the disk, never held in memory.
const MAILBOX_MAX: u64 = 100 * 1024 * 1024 * 1024;
pub const INCOMING: &str = "mail-import";

/// An uploaded file, private and inside the data folder. Gone once nobody holds it any more.
#[derive(Debug)]
pub struct Upload {
    pub name: String,
    pub content_type: String,
    pub size: u64,
    pub path: PathBuf,
}

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Default, Debug)]
pub struct Form {
    fields: Vec<(String, String)>,
    pub files: Vec<(String, Upload)>,
}

impl Form {
    pub fn parse(text: &str) -> Self {
        let pairs = text.split('&').filter(|pair| !pair.is_empty()).take(FIELDS_MAX);
        let fields = pairs.map(|pair| pair.split_once('=').unwrap_or((pair, "")));
        Self { fields: fields.map(|(name, value)| (decode(name), decode(value))).collect(), files: Vec::new() }
    }

    /// The last value of a field, without the spaces around it; empty if it was not sent.
    pub fn get(&self, name: &str) -> &str {
        self.raw(name).trim()
    }

    pub fn raw(&self, name: &str) -> &str {
        self.fields.iter().rev().find(|(key, _)| key == name).map_or("", |(_, value)| value)
    }

    pub fn has(&self, name: &str) -> bool {
        self.fields.iter().any(|(key, _)| key == name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.fields.iter().filter(move |(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    /// Every value of a field that is a number.
    pub fn ids(&self, name: &str) -> Vec<i64> {
        self.all(name).filter_map(|value| value.parse().ok()).collect()
    }

    /// Take an uploaded file out of the form. None if the field was left empty.
    pub fn take_file(&mut self, name: &str) -> Option<Upload> {
        let at = self.files.iter().position(|(key, _)| key == name)?;
        Some(self.files.remove(at).1)
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut at) = (Vec::with_capacity(bytes.len()), 0);
    while let Some(&byte) = bytes.get(at) {
        let code = bytes.get(at + 1..at + 3).and_then(|code| hex::decode(std::str::from_utf8(code).ok()?));
        match (byte, code) {
            (b'%', Some(code)) => {
                out.extend(code);
                at += 2;
            }
            (b'+', _) => out.push(b' '),
            _ => out.push(byte),
        }
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One part of an address as it was meant; `+` is only a plus there.
pub fn decode_part(text: &str) -> String {
    decode(&text.replace('+', "%2B"))
}

pub fn encode(text: &str) -> String {
    text.bytes().fold(String::with_capacity(text.len()), |mut out, byte| {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
        out
    })
}

fn too_large() -> Failure {
    Failure::Refused(StatusCode::PAYLOAD_TOO_LARGE, "This is too large.")
}

fn unreadable() -> Failure {
    Failure::Refused(StatusCode::BAD_REQUEST, "The form could not be read. Go back and try again.")
}

/// Read a form. `open`: the page needs no login, so it may not upload files either.
pub async fn read(data: &Path, path: &str, headers: &HeaderMap, body: Body, open: bool) -> Result<Form, Failure> {
    let kind = headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or_default();
    if let Ok(boundary) = multer::parse_boundary(kind) {
        if open {
            return Err(unreadable());
        }
        let large = path.ends_with("/import/") || path == super::backup::RESTORE;
        let limit = if large { MAILBOX_MAX } else { FILE_MAX };
        return read_parts(&data.join(INCOMING), body, boundary, limit).await;
    }
    let bytes = in_time(Limited::new(body, TEXT_MAX).collect())
        .await?
        .map_err(|error| if error.is::<LengthLimitError>() { too_large() } else { unreadable() })?;
    Ok(Form::parse(std::str::from_utf8(&bytes.to_bytes()).map_err(|_| unreadable())?))
}

/// Wait for the next piece of a form, or the whole of a small one, but not for ever.
async fn in_time<T>(piece: impl Future<Output = T>) -> Result<T, Failure> {
    tokio::time::timeout(Duration::from_secs(30), piece).await.map_err(|_| unreadable())
}

async fn read_parts(folder: &Path, body: Body, boundary: String, limit: u64) -> Result<Form, Failure> {
    let mut parts = multer::Multipart::new(body.into_data_stream(), boundary);
    let mut form = Form::default();
    let mut text = 0;
    while let Some(mut part) = in_time(parts.next_field()).await?.map_err(|_| unreadable())? {
        let name = part.name().unwrap_or_default().to_owned();
        let Some(file_name) = part.file_name().map(str::to_owned) else {
            let mut value = Vec::new();
            while let Some(chunk) = in_time(part.chunk()).await?.map_err(|_| unreadable())? {
                text += chunk.len();
                if text > TEXT_MAX || form.fields.len() >= FIELDS_MAX {
                    return Err(too_large());
                }
                value.extend_from_slice(&chunk);
            }
            form.fields.push((name, String::from_utf8_lossy(&value).into_owned()));
            continue;
        };
        if file_name.is_empty() {
            continue; // the field was left empty
        }
        let content_type = part.content_type().map(ToString::to_string).unwrap_or_default();
        let path = folder.join(format!("{}.upload", hex::encode(&secrets::random::<12>())));
        let mut file = files::create_private(&path)?;
        let mut upload = Upload { name: file_name, content_type, size: 0, path };
        while let Some(chunk) = in_time(part.chunk()).await?.map_err(|_| unreadable())? {
            upload.size += chunk.len() as u64;
            if upload.size > limit {
                return Err(too_large());
            }
            file.write_all(&chunk)?;
        }
        file.sync_all()?;
        form.files.push((name, upload));
    }
    Ok(form)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_are_decoded() {
        let form = Form::parse("q=M%C3%BCller+%26+S%C3%B6hne&draft=3&draft=x&draft=4&empty&bad=%zz%4");
        assert_eq!(form.get("q"), "Müller & Söhne");
        assert_eq!(form.ids("draft"), [3, 4]);
        assert!(form.has("empty") && !form.has("none"));
        assert_eq!(form.get("bad"), "%zz%4");
        assert_eq!(Form::parse(&format!("a={}", encode("ä &=+%"))).get("a"), "ä &=+%");
    }
}
