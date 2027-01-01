// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Attachment files: `attachments/<subject>/<case>/<id>-<name>` below the data folder.
//!
//! The `.eml` of a reply not matched to a Case yet waits in `<subject>/unmatched/` until the
//! Operator assigns it (it then becomes an Attachment) or dismisses it (it is deleted).
//!
//! Plain files (Tao rule 3), so a backup of the data folder holds them. The database row keeps the
//! relative path, the size and the SHA-256, so a restore can check every file.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

use crate::{
    cases::CaseError,
    files, hex,
    i18n::{now, tr_fmt},
    model::{Attachment, Case, Record},
    secrets,
    web::forms::Upload,
};

pub const ATTACHMENTS: &str = "attachments";
pub const MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;

/// What to keep: bytes Unlist holds, or a file a browser sent.
pub enum Content<'a> {
    Bytes { name: &'a str, content_type: &'a str, data: &'a [u8] },
    Upload(&'a Upload),
}

/// Names Windows takes for devices, whatever follows the first dot.
fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|last: char| last.is_ascii_digit()))
}

fn plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._-".contains(c)
}

/// A file or folder name that means the same on every system and cannot lead elsewhere. Every name
/// Unlist makes is one; backup and restore take no others.
pub fn storable(name: &str) -> bool {
    (1..=150).contains(&name.len())
        && name.chars().all(plain)
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !reserved(name)
}

/// A file name without folders or odd characters, never empty.
pub fn safe_name(name: &str) -> String {
    let name = name.split(['/', '\\']).rfind(|part| !part.is_empty() && *part != ".").unwrap_or_default();
    let (mut safe, mut odd) = (String::new(), false);
    for c in name.chars() {
        if plain(c) {
            safe.push(c);
        } else if !odd {
            safe.push('_');
        }
        odd = !plain(c);
    }
    let edge = ['.', '_'];
    let safe = safe.trim_matches(edge);
    // The end is kept, for its extension. All ASCII by now.
    let safe = safe.get(safe.len().saturating_sub(100)..).unwrap_or_default().trim_start_matches(edge);
    match safe {
        "" => "file".to_owned(),
        _ if reserved(safe) => format!("_{safe}"),
        _ => safe.to_owned(),
    }
}

/// The file a row's `stored_path` names. Refuses any path outside the attachments folder: Unlist
/// writes these paths itself, but a restored backup may come from someone else.
pub fn stored_file(data: &Path, stored_path: &str) -> io::Result<PathBuf> {
    let refused = || {
        let text = format!("{stored_path:?} is not in the {ATTACHMENTS} folder.");
        io::Error::new(io::ErrorKind::InvalidInput, text)
    };
    let mut parts = stored_path.split('/');
    let inside = parts.next() == Some(ATTACHMENTS)
        && stored_path.contains('/')
        && parts.all(|part| !matches!(part, "" | "." | "..") && !part.contains(['\\', ':', '\0']));
    if !inside {
        return Err(refused());
    }
    let path = data.join(stored_path);
    // A link inside the folder must not lead out of it. A file that is not there leads nowhere.
    if let Ok(real) = path.canonicalize()
        && !real.starts_with(data.join(ATTACHMENTS).canonicalize()?)
    {
        return Err(refused());
    }
    Ok(path)
}

/// Copy, and say what went through: its SHA-256 and size.
pub fn copy_hashed(from: &mut impl Read, to: &mut impl Write) -> io::Result<(String, u64)> {
    let (mut digest, mut size) = (Sha256::new(), 0);
    let mut block = vec![0; 64 * 1024];
    loop {
        let read = match from.read(&mut block) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let chunk = block.get(..read).unwrap_or_default();
        digest.update(chunk);
        to.write_all(chunk)?;
        size += read as u64;
    }
    Ok((hex::encode(&digest.finalize()), size))
}

/// A new private file, there whole or not at all.
fn write_new(target: &Path, from: &mut impl Read) -> io::Result<(String, u64)> {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let partial = target.with_file_name(format!(".{name}.part"));
    let mut file = files::create_private(&partial)?;
    let written = copy_hashed(from, &mut file).and_then(|written| {
        file.sync_all()?;
        drop(file);
        fs::rename(&partial, target)?;
        Ok(written)
    });
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    written
}

/// Keep an unmatched reply's `.eml`; returns (path relative to the data folder, SHA-256).
pub fn store_unmatched(data: &Path, subject_id: i64, name: &str, content: &[u8]) -> io::Result<(String, String)> {
    let id = hex::encode(&secrets::random::<6>());
    let relative = format!("{ATTACHMENTS}/{subject_id}/unmatched/{id}-{}", safe_name(name));
    let (sha256, _) = write_new(&data.join(&relative), &mut &*content)?;
    Ok((relative, sha256))
}

pub fn read_file(data: &Path, stored_path: &str) -> io::Result<Vec<u8>> {
    fs::read(stored_file(data, stored_path)?)
}

/// Remove one stored file (an Attachment's or an unmatched reply's); a missing file is fine. Only
/// after the database has committed that nothing names it any more.
pub fn delete_file(data: &Path, stored_path: &str) -> io::Result<()> {
    if stored_path.is_empty() {
        return Ok(());
    }
    match fs::remove_file(stored_file(data, stored_path)?) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Write a file to the Case's folder and record it. An uploaded file is linked there, not copied.
pub fn store(
    db: &Connection,
    data: &Path,
    case: &Case,
    content: Content,
    event: Option<i64>,
    reply: Option<i64>,
) -> Result<Attachment, CaseError> {
    let (name, content_type) = match content {
        Content::Bytes { name, content_type, .. } => (name, content_type),
        Content::Upload(upload) => (upload.name.as_str(), upload.content_type.as_str()),
    };
    let id = hex::encode(&secrets::random::<4>());
    let relative = format!("{ATTACHMENTS}/{}/{}/{id}-{}", case.subject_id, case.id, safe_name(name));
    let target = data.join(&relative);
    let (sha256, size) = match content {
        Content::Bytes { mut data, .. } => write_new(&target, &mut data)?,
        Content::Upload(upload) => {
            let mut file = File::open(&upload.path)?;
            let found = copy_hashed(&mut file, &mut io::sink())?;
            if let Some(folder) = target.parent() {
                files::private_dir(folder)?;
            }
            // The upload's own name goes when it is dropped. Not every disk knows links.
            match fs::hard_link(&upload.path, &target) {
                Ok(()) => found,
                Err(_) => write_new(&target, &mut File::open(&upload.path)?)?,
            }
        }
    };
    let shown = files::visible(name);
    let original: String = if shown.is_empty() { "file" } else { &shown }.chars().take(255).collect();
    let content_type: String = content_type.chars().take(200).collect();
    let row = db
        .execute(
            "INSERT INTO cases_attachment (original_name, stored_path, sha256, size, content_type, uploaded_at, \
             case_id, event_id, reply_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![original, relative, sha256, size as i64, content_type, now(), case.id, event, reply],
        )
        .and_then(|_| Attachment::get(db, db.last_insert_rowid()));
    if row.is_err() {
        let _ = fs::remove_file(&target);
    }
    Ok(row?)
}

/// One sentence for each stored file that is missing, changed, or not where it belongs.
pub fn integrity_check(db: &Connection, data: &Path) -> rusqlite::Result<Vec<String>> {
    let mut query = db.prepare(
        "SELECT a.original_name, a.stored_path, a.sha256, c.reference, a.id FROM cases_attachment a \
         JOIN cases_case c ON c.id = a.case_id \
         UNION ALL SELECT NULL, raw_path, raw_sha256, NULL, id FROM cases_reply WHERE raw_path != ''",
    )?;
    let mut rows = query.query([])?;
    let mut problems = Vec::new();
    while let Some(row) = rows.next()? {
        let (name, path, sha256): (Option<String>, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let label = match name {
            Some(name) => {
                let case: String = row.get(3)?;
                tr_fmt("Attachment \"{name}\" of Case {reference}", &[("name", &name), ("reference", &case)])
            }
            None => tr_fmt("Unmatched reply {number}", &[("number", &row.get::<_, i64>(4)?)]),
        };
        let found = stored_file(data, &path).map(|file| {
            file.is_file().then(|| File::open(&file).and_then(|mut file| copy_hashed(&mut file, &mut io::sink())))
        });
        let sentence = match found {
            Err(_) => "{label} points outside attachments/ ({path}); Unlist will not open it.",
            Ok(None) => "{label} is missing from attachments/ ({path}).",
            Ok(Some(Ok((found, _)))) if found == sha256 => continue,
            Ok(Some(_)) => "{label} has changed: its SHA-256 no longer matches ({path}).",
        };
        problems.push(tr_fmt(sentence, &[("label", &label), ("path", &path)]));
    }
    Ok(problems)
}
