// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Backup and restore of the data folder (spec section 14).
//!
//! An archive holds exactly: `manifest.json` (first), `unlist.sqlite3` (a consistent online copy),
//! `attachments/` and the Operator's own letter templates (`mail_templates/<lang>/<kind>.txt`).
//! The encryption key is never part of it, and nothing outside the data folder is read.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
    time::Duration,
};

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use jiff::{Timestamp, civil::DateTime, tz::TimeZone};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize, de::IgnoredAny};

use crate::{
    VERSION, db, files, hex,
    i18n::{tr, tr_fmt},
    secrets::{self, SecretError},
    storage::{self, ATTACHMENTS},
};

const BACKUPS: &str = "backups";
const TEMPLATES: &str = "mail_templates";
const MANIFEST: &str = "manifest.json";
const LAST_BACKUP: &str = "last-backup.txt"; // when the last backup was made, as one line of text
const KEY_CHECK: &str = "backup-key-check";
const MAX_FILES: usize = 200_000;
const MAX_MANIFEST: u64 = 64 * 1024 * 1024;
const MAX_NAME: u64 = 4096;
const DAY: i64 = 24 * 60 * 60; // an unfinished archive this old was cut off by a crash or restart

/// Tables whose rows every instance loads from files shipped with Unlist, or that say only who
/// failed to log in. Anything else is the household's own, and makes an instance not empty.
const NOT_THE_HOUSEHOLDS: &[&str] = &[
    "organizations_organizationlist",
    "organizations_listrecord",
    "organizations_organization",
    "organizations_domain",
    "organizations_supervisoryauthority",
    "breaches_breach",
    "breaches_breachcatalogue",
    "core_loginfailure",
];

/// Why there is no backup, or why nothing was restored.
#[derive(Debug)]
pub enum BackupError {
    /// A sentence for the Operator.
    Say(String),
    Files(io::Error),
    Database(rusqlite::Error),
}

impl From<io::Error> for BackupError {
    fn from(error: io::Error) -> Self {
        Self::Files(error)
    }
}

impl From<rusqlite::Error> for BackupError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Say(text) => f.write_str(text),
            Self::Files(error) => error.fmt(f),
            Self::Database(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for BackupError {}

fn say(text: &str) -> BackupError {
    BackupError::Say(tr(text))
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    unlist_version: String,
    created_at: Timestamp,
    /// Something sealed with the key of the time, so that a restore can tell whether its key fits.
    key_check: Option<String>,
    files: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    path: String,
    sha256: String,
    size: u64,
}

/// A private folder for work in progress, gone when dropped.
struct Staging(PathBuf);

impl Staging {
    fn new(inside: &Path, prefix: &str) -> io::Result<Self> {
        let path = inside.join(format!("{prefix}{}", hex::encode(&secrets::random::<8>())));
        files::private_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// --- Which files --------------------------------------------------------------------------------

fn is_template(name: &str) -> bool {
    let mut parts = name.split('/');
    let (Some(TEMPLATES), Some(lang), Some(file), None) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    (2..=3).contains(&lang.len())
        && lang.bytes().all(|b| b.is_ascii_lowercase())
        && storage::storable(lang)
        && storage::storable(file)
        && file.strip_suffix(".txt").is_some_and(|kind| {
            !kind.is_empty() && kind.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

/// The only names an archive may hold besides its manifest. Backup takes nothing else, so it never
/// writes what restore refuses.
fn belongs(name: &str) -> bool {
    let attachment = name.strip_prefix("attachments/").is_some_and(|rest| rest.split('/').all(storage::storable));
    name == db::FILE || attachment || is_template(name)
}

/// The files that belong in a backup, as (file, name in the archive). Links are never followed.
fn household_files(data: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    fn walk(folder: &Path, name: &str, found: &mut Vec<(PathBuf, String)>) -> io::Result<()> {
        let entries = match fs::read_dir(folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let Some(part) = entry.file_name().to_str().map(str::to_owned) else { continue };
            let (name, kind) = (format!("{name}/{part}"), entry.file_type()?);
            if kind.is_dir() {
                walk(&entry.path(), &name, found)?;
            } else if kind.is_file() && belongs(&name) {
                found.push((entry.path(), name));
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    walk(&data.join(ATTACHMENTS), ATTACHMENTS, &mut found)?;
    walk(&data.join(TEMPLATES), TEMPLATES, &mut found)?;
    found.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(found)
}

// --- Backup -------------------------------------------------------------------------------------

/// Consistent while other connections keep reading and writing (SQLite online backup).
fn copy_database(source: &Path, target: &mut Connection) -> rusqlite::Result<()> {
    let source = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.busy_timeout(Duration::from_secs(20))?;
    rusqlite::backup::Backup::new(&source, target)?.run_to_completion(i32::MAX, Duration::from_millis(50), None)
}

/// Hold on to every file as it is now: attachments by a hard link (they never change), templates
/// and files on another disk by a copy.
///
/// Called before and after the database is copied, because Unlist keeps running meanwhile: so every
/// file the copied database mentions is there, and none disappears while it is packed.
fn snapshot(data: &Path, staging: &Path) -> io::Result<()> {
    for (file, name) in household_files(data)? {
        let held = staging.join(&name);
        if held.exists() {
            continue;
        }
        if let Some(folder) = held.parent() {
            files::private_dir(folder)?;
        }
        if name.starts_with(ATTACHMENTS) && fs::hard_link(&file, &held).is_ok() {
            continue;
        }
        match fs::copy(&file, &held) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {} // not found: deleted just now
        }
    }
    Ok(())
}

/// Write one archive and return its path. Unlist can keep running meanwhile. `output`: another
/// folder than `backups` in the data folder.
pub fn create(data: &Path, output: Option<&Path>, now: Timestamp) -> Result<PathBuf, BackupError> {
    create_while(data, output, now, || {})
}

/// `meanwhile` runs between the first look at the files and the copy of the database, for the tests.
#[doc(hidden)]
pub fn create_while(
    data: &Path,
    output: Option<&Path>,
    now: Timestamp,
    meanwhile: impl FnOnce(),
) -> Result<PathBuf, BackupError> {
    let database = data.join(db::FILE);
    if !database.is_file() {
        let text = "No database at {db}: nothing to back up.";
        return Err(BackupError::Say(tr_fmt(text, &[("db", &database.display())])));
    }
    clean_up_stale(data, now, false);
    let output = output.map_or_else(|| data.join(BACKUPS), Path::to_path_buf);
    files::private_dir(&output)?;
    let staging = Staging::new(&output, ".backup-")?;

    snapshot(data, &staging.0)?;
    meanwhile();
    let copy = staging.0.join(db::FILE);
    drop(files::create_private(&copy)?); // SQLite would make it readable for everybody
    let mut to = Connection::open(&copy)?;
    copy_database(&database, &mut to)?;
    // One file without a write-ahead log. Nobody's failed logins; VACUUM, so that deleted rows,
    // also earlier ones, leave no trace in free pages.
    to.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA temp_store=MEMORY; DELETE FROM core_loginfailure; VACUUM;")?;
    drop(to);
    snapshot(data, &staging.0)?;

    let mut sources = vec![(copy, db::FILE.to_owned())];
    sources.extend(household_files(&staging.0)?);
    // shortcut: a restore reads no more files than this; raise both when a household gets near it
    if sources.len() > MAX_FILES {
        return Err(say("There are too many files for one backup."));
    }
    let mut listed = Vec::with_capacity(sources.len());
    for (file, name) in &sources {
        let (sha256, size) = storage::copy_hashed(&mut File::open(file)?, &mut io::sink())?;
        listed.push(Entry { path: name.clone(), sha256, size });
    }
    let manifest = Manifest {
        unlist_version: VERSION.to_owned(),
        created_at: Timestamp::from_second(now.as_second()).unwrap_or(now),
        key_check: secrets::encrypt("", KEY_CHECK).ok(),
        files: listed,
    };

    let stamp = now.to_zoned_datetime(TimeZone::UTC).strftime("%Y%m%d-%H%M%S");
    let (mut name, mut number) = (format!("unlist-backup-{stamp}"), 1);
    let (archive, partial, file) = loop {
        let archive = output.join(format!("{name}.tar.gz"));
        let partial = output.join(format!("{name}.tar.gz.partial"));
        if !archive.exists() {
            match files::create_private(&partial) {
                Ok(file) => break (archive, partial, file),
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error.into()),
                Err(_) => {}
            }
        }
        number += 1;
        name = format!("unlist-backup-{stamp}-{number}");
    };
    if let Err(error) = pack(file, &manifest, &sources).and_then(|()| fs::rename(&partial, &archive)) {
        let _ = fs::remove_file(&partial);
        return Err(error.into());
    }
    note_time(data, manifest.created_at);
    Ok(archive)
}

fn pack(file: File, manifest: &Manifest, sources: &[(PathBuf, String)]) -> io::Result<()> {
    let mut archive = tar::Builder::new(GzEncoder::new(file, Compression::default()));
    let mut add = |name: &str, size: u64, content: &mut dyn Read| {
        let mut header = tar::Header::new_gnu(); // owner 0, no user names
        header.set_size(size);
        header.set_mode(0o600);
        header.set_mtime(manifest.created_at.as_second().max(0) as u64);
        header.set_entry_type(tar::EntryType::Regular);
        archive.append_data(&mut header, name, content)
    };
    let text = serde_json::to_vec_pretty(manifest)?;
    add(MANIFEST, text.len() as u64, &mut text.as_slice())?;
    for ((file, name), entry) in sources.iter().zip(&manifest.files) {
        add(name, entry.size, &mut File::open(file)?)?;
    }
    archive.into_inner()?.finish()?.sync_all()
}

/// The archive counts, not the note about it: a failure is only logged.
fn note_time(data: &Path, when: Timestamp) {
    let (marker, partial) = (data.join(LAST_BACKUP), data.join(".last-backup.part"));
    let _ = fs::remove_file(&partial);
    let written = files::write_private(&partial, format!("{when}\n").as_bytes());
    if let Err(error) = written.and_then(|()| fs::rename(&partial, &marker)) {
        crate::log!("could not write {}: {error}", marker.display());
    }
}

/// An archive made for one download: no copy stays in the data folder.
#[derive(Debug)]
pub struct Download {
    pub name: String,
    pub size: u64,
    /// Stays readable although its name is gone already; closing it frees the space.
    pub file: File,
}

pub fn download(data: &Path) -> Result<Download, BackupError> {
    let staging = Staging::new(data, ".download-")?; // never the system's temporary folder
    let path = create(data, Some(&staging.0), Timestamp::now())?;
    let file = File::open(&path)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(Download { name, size: file.metadata()?.len(), file })
}

/// Remove what a crash or restart left behind of backups and restores: each is a copy of the data.
/// `everything` also takes recent ones: at the start of the program none can be running.
pub fn clean_up_stale(data: &Path, now: Timestamp, everything: bool) {
    let list = |folder: PathBuf| fs::read_dir(folder).into_iter().flatten().flatten();
    for entry in list(data.to_path_buf()).chain(list(data.join(BACKUPS))) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let unfinished = [".download-", ".backup-", ".restore-"].iter().any(|start| name.starts_with(start))
            || name.ends_with(".tar.gz.partial");
        let old = || modified(&entry.path()).is_some_and(|when| when.as_second() < now.as_second() - DAY);
        if unfinished && (everything || old()) {
            let path = entry.path();
            let done = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
            if let Err(error) = done {
                crate::log!("could not remove the unfinished backup {}: {error}", path.display());
            }
        }
    }
}

fn modified(path: &Path) -> Option<Timestamp> {
    Timestamp::try_from(fs::metadata(path).ok()?.modified().ok()?).ok()
}

// --- The archives that are there ----------------------------------------------------------------

/// When an archive was made: by its name, else (renamed files) by its modification time.
fn archive_date(path: &Path) -> Timestamp {
    let named = || {
        let stamp = path.file_name()?.to_str()?.strip_prefix("unlist-backup-")?.strip_suffix(".tar.gz")?;
        let number = stamp.get(15..)?;
        let numbered = number.is_empty()
            || number.strip_prefix('-').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let when = DateTime::strptime("%Y%m%d-%H%M%S", stamp.get(..15)?).ok()?;
        numbered.then(|| when.to_zoned_datetime(TimeZone::UTC).ok().map(|when| when.timestamp()))?
    };
    named().or_else(|| modified(path)).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// False when Unlist may not look into the backups folder (someone else made it).
pub fn backups_readable(data: &Path) -> bool {
    match fs::read_dir(data.join(BACKUPS)) {
        Ok(_) => true,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

/// The archives in the backups folder made at or after `moment` (to the second), oldest first.
pub fn archives_since(data: &Path, moment: Timestamp) -> Vec<PathBuf> {
    let mut found: Vec<_> = fs::read_dir(data.join(BACKUPS))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.to_string_lossy().ends_with(".tar.gz") && path.is_file())
        .map(|path| (archive_date(&path), path))
        .filter(|(when, _)| when.as_second() >= moment.as_second())
        .collect();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

/// Delete these archives. Returns the ones that are still there and one sentence per problem.
pub fn delete_archives(archives: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let (mut kept, mut problems) = (Vec::new(), Vec::new());
    for path in archives {
        if let Err(error) = fs::remove_file(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let text = "The backup {name} could not be deleted ({error}). Delete it by hand.";
            problems.push(tr_fmt(text, &[("name", &name), ("error", &error)]));
            kept.push(path.clone());
        }
    }
    (kept, problems)
}

/// When the last backup was made: the marker file, else the newest archive.
pub fn last_backup(data: &Path) -> Option<Timestamp> {
    let noted = fs::read_to_string(data.join(LAST_BACKUP)).ok().and_then(|text| text.trim().parse().ok());
    noted.or_else(|| archives_since(data, Timestamp::MIN).last().map(|path| archive_date(path)))
}

// --- Restore ------------------------------------------------------------------------------------

/// What the Operator should read after a restore.
#[derive(Debug)]
pub struct Restored {
    /// How many files came out of the archive, the database among them.
    pub files: usize,
    /// Stored files that the database mentions but that are missing or changed.
    pub problems: Vec<String>,
    /// What has to be done again here: a key that does not fit, and what is switched off.
    pub notes: Vec<String>,
}

/// Why this instance is not empty. Empty means: no account, no row that is the household's, no
/// attachment and no letter template. A missing database counts as empty.
pub fn instance_problems(data: &Path) -> Result<Vec<String>, BackupError> {
    let mut problems = Vec::new();
    let database = data.join(db::FILE);
    if database.exists() {
        let found = || -> rusqlite::Result<Vec<String>> {
            let db = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            db.busy_timeout(Duration::from_secs(20))?;
            let mut filled = Vec::new();
            let tables: Vec<String> = db
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?
                .query_map([], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            for table in tables.into_iter().filter(|table| !NOT_THE_HOUSEHOLDS.contains(&table.as_str())) {
                // The monthly job also writes a snapshot of nothing, before anybody was added.
                let which = match table.as_str() {
                    "stats_monthlysnapshot" => "WHERE subject_id IS NOT NULL OR holding > 0 OR removed > 0",
                    _ => "",
                };
                let query = format!("SELECT EXISTS (SELECT 1 FROM \"{}\" {which})", table.replace('"', "\"\""));
                if db.query_row(&query, [], |row| row.get(0))? {
                    filled.push(tr_fmt("table {table} already holds data", &[("table", &table)]));
                }
            }
            Ok(filled)
        };
        match found() {
            Ok(filled) => problems = filled,
            Err(error) => problems.push(tr_fmt("the database cannot be read ({error})", &[("error", &error)])),
        }
    }
    let found = household_files(data)?;
    if found.iter().any(|(_, name)| name.starts_with(ATTACHMENTS)) {
        problems.push(tr("the attachments folder already holds files"));
    }
    if found.iter().any(|(_, name)| name.starts_with(TEMPLATES)) {
        problems.push(tr("the mail_templates folder already holds letter templates"));
    }
    Ok(problems)
}

/// Refuse a name that is not one of the expected files.
fn check_name(name: &str) -> Result<(), BackupError> {
    if belongs(name) {
        return Ok(());
    }
    let leads_elsewhere = name.contains(['\\', '\0', ':']) || name.split('/').any(|p| matches!(p, "" | "." | ".."));
    let text = if leads_elsewhere {
        "The archive is unsafe: it contains the path {path}."
    } else {
        "The archive is unsafe: it contains the unexpected path {path}."
    };
    Err(BackupError::Say(tr_fmt(text, &[("path", &format!("{name:?}"))])))
}

fn read_manifest(text: &[u8]) -> Result<Manifest, BackupError> {
    let unreadable = || say("The backup's manifest.json is unreadable.");
    #[derive(Deserialize)]
    struct Python {
        migrations: Option<IgnoredAny>,
    }
    let python: Python = serde_json::from_slice(text).map_err(|_| unreadable())?;
    if python.migrations.is_some() {
        return Err(python_backup());
    }
    serde_json::from_slice(text).map_err(|_| unreadable())
}

fn python_backup() -> BackupError {
    say("This backup was made by a test version of Unlist that was never released. Unlist cannot restore it.")
}

/// Unpack into `staging`, which is fresh and private. The manifest comes first; after it, only
/// files it lists are written, none larger than it says, and each must have its checksum.
/// Extensions of the tar format other than long names are not read: they are special files here.
fn unpack(archive: &Path, staging: &Path) -> Result<Manifest, BackupError> {
    let unreadable = |error: io::Error| {
        let text = "Cannot read {archive} as an Unlist backup ({error}).";
        BackupError::Say(tr_fmt(text, &[("archive", &archive.display()), ("error", &error)]))
    };
    let mismatch = || say("The archive's files do not match its manifest.");
    let damaged = |name: &str| {
        let text = "Checksum mismatch for {name}: the archive is damaged or was changed.";
        BackupError::Say(tr_fmt(text, &[("name", &name)]))
    };
    let twice =
        |name: &str| BackupError::Say(tr_fmt("The archive lists {path} twice.", &[("path", &format!("{name:?}"))]));

    let file = File::open(archive).map_err(unreadable)?;
    let mut tar = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    let mut manifest: Option<Manifest> = None;
    let mut waiting: HashMap<String, (String, u64)> = HashMap::new(); // listed, not yet unpacked
    let mut seen = HashSet::new();
    let mut long_name = None;
    // shortcut: the sizes have no upper sum, so a hostile archive can fill the disk until the restore fails
    // (and removes what it unpacked); compare with the free space when the standard library can tell it
    // Raw: the library would read a long name of any size into memory.
    for entry in tar.entries().map_err(unreadable)?.raw(true) {
        let mut entry = entry.map_err(unreadable)?;
        let kind = entry.header().entry_type();
        if kind.is_gnu_longname() {
            if entry.size() > MAX_NAME {
                return Err(unreadable(io::ErrorKind::InvalidData.into()));
            }
            let mut name = Vec::new();
            entry.read_to_end(&mut name).map_err(unreadable)?;
            name.truncate(name.iter().position(|&b| b == 0).unwrap_or(name.len()));
            long_name = Some(name);
            continue;
        }
        let name = long_name.take().unwrap_or_else(|| entry.path_bytes().into_owned());
        let name = String::from_utf8_lossy(&name).into_owned(); // other bytes do not belong anyway
        if !kind.is_file() {
            let text = "The archive is unsafe: {path} is a link or special file.";
            return Err(BackupError::Say(tr_fmt(text, &[("path", &format!("{name:?}"))])));
        }
        if name == MANIFEST {
            if manifest.is_some() {
                return Err(twice(&name));
            }
            if entry.size() > MAX_MANIFEST {
                return Err(say("The backup's manifest.json is unreadable."));
            }
            let mut text = Vec::new();
            entry.read_to_end(&mut text).map_err(unreadable)?;
            let read = read_manifest(&text)?;
            if read.files.len() > MAX_FILES {
                return Err(say("The backup's manifest.json is unreadable."));
            }
            for listed in &read.files {
                check_name(&listed.path)?;
                let expected = (listed.sha256.clone(), listed.size);
                if waiting.insert(listed.path.clone(), expected).is_some() {
                    return Err(twice(&listed.path));
                }
            }
            if !waiting.contains_key(db::FILE) {
                return Err(say("The backup holds no database."));
            }
            manifest = Some(read);
            continue;
        }
        check_name(&name)?;
        if manifest.is_none() {
            break;
        }
        let Some((sha256, size)) = waiting.remove(&name) else {
            return Err(if seen.contains(&name) { twice(&name) } else { mismatch() });
        };
        if entry.size() != size {
            return Err(damaged(&name));
        }
        let mut out = files::create_private(&staging.join(&name)).map_err(unreadable)?;
        if storage::copy_hashed(&mut entry, &mut out).map_err(unreadable)? != (sha256, size) {
            return Err(damaged(&name));
        }
        out.sync_all().map_err(unreadable)?;
        seen.insert(name);
    }
    let manifest = manifest.ok_or_else(|| say("This is not an Unlist backup: manifest.json is missing."))?;
    if !waiting.is_empty() {
        return Err(mismatch());
    }
    Ok(manifest)
}

/// Everything a database is made of, as SQLite keeps it.
fn schema(db: &Connection) -> rusqlite::Result<HashSet<[Option<String>; 4]>> {
    db.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master")?
        .query_map([], |row| Ok([row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?]))?
        .collect()
}

/// The database of an archive, checked and brought up to this version. `ours` is the schema of this
/// version: whatever else is in there was made by somebody else, and a trigger would run with Unlist.
fn staged_database(path: &Path, ours: &HashSet<[Option<String>; 4]>) -> Result<Connection, BackupError> {
    let broken = || say("The database in this backup is damaged or is not an Unlist database.");
    let look = || -> rusqlite::Result<(u32, bool, bool)> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.execute_batch("PRAGMA trusted_schema=OFF")?;
        let version = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let python = db.table_exists(None, "django_migrations")?;
        let sound = db.query_row("PRAGMA quick_check(1)", [], |row| row.get::<_, String>(0))? == "ok";
        Ok((version, python, sound))
    };
    match look().map_err(|_| broken())? {
        (0, true, _) => return Err(python_backup()),
        (0, ..) | (_, _, false) => return Err(broken()),
        _ => {}
    }
    let db = db::open(path).map_err(|error| match error {
        db::OpenError::Newer(_) => say("This backup was made by a newer Unlist. Update Unlist, then restore it."),
        db::OpenError::Sqlite(_) => broken(),
    })?;
    if schema(&db).map_err(|_| broken())? != *ours {
        return Err(broken());
    }
    Ok(db)
}

/// Restore an archive into the data folder of an empty instance, and bring an older database up to
/// date. Writes nothing there unless the whole archive verifies.
///
/// The caller must guarantee that nothing else uses the data until this returns: no other page is
/// being served, no background job (mail scan, import, monthly figures) is running, and the caller
/// holds no open transaction. Afterwards, connections opened before must not be trusted to have
/// seen nothing: open new ones. The accounts are those of the backup. `unlist mcp` may run on: it
/// opens the database for each call, and an empty one has no Subject it could prepare anything for.
pub fn restore(data: &Path, archive: &Path) -> Result<Restored, BackupError> {
    files::private_dir(data)?;
    let problems = instance_problems(data)?;
    if !problems.is_empty() {
        let text = "Restore only works into an empty instance, and this one is not empty: {problems}. Start a \
                    fresh instance (new data directory) and restore there.";
        return Err(BackupError::Say(tr_fmt(text, &[("problems", &problems.join("; "))])));
    }
    let staging = Staging::new(data, ".restore-")?;
    let manifest = unpack(archive, &staging.0)?;
    let mut live = db::open(&data.join(db::FILE)).map_err(|error| BackupError::Say(error.to_string()))?;
    let staged = staged_database(&staging.0.join(db::FILE), &schema(&live)?)?;

    // Files first: they mean nothing until the database that names them is in place.
    let mut placed = Vec::new();
    let mut place = || -> Result<(), BackupError> {
        for (file, name) in household_files(&staging.0)? {
            let target = data.join(name);
            if let Some(folder) = target.parent() {
                files::private_dir(folder)?;
            }
            fs::rename(file, &target)?;
            placed.push(target);
        }
        // Into the open database, in one step: other handles to the file stay valid.
        rusqlite::backup::Backup::new(&staged, &mut live)?.run_to_completion(
            i32::MAX,
            Duration::from_millis(50),
            None,
        )?;
        Ok(())
    };
    if let Err(error) = place() {
        for file in placed {
            let _ = fs::remove_file(file);
        }
        return Err(error);
    }
    files::private_dir(&data.join(ATTACHMENTS))?;
    Ok(Restored {
        files: manifest.files.len(),
        // Restored by now: a row that cannot even be read is something to report, not a failure.
        problems: storage::integrity_check(&live, data)
            .unwrap_or_else(|error| vec![tr_fmt("the database cannot be read ({error})", &[("error", &error)])]),
        notes: key_note(&live, manifest.key_check.as_deref())?.into_iter().chain(switch_off(&live)?).collect(),
    })
}

/// An archive may come from somebody else, or from another time: nobody here has agreed to what it says
/// about contacting others.
fn switch_off(db: &Connection) -> rusqlite::Result<Option<String>> {
    let model = db.execute("UPDATE llm_llmsettings SET enabled = 0 WHERE enabled", [])?;
    db.execute("UPDATE llm_llmsettings SET remote_notice_accepted_at = NULL", [])?;
    let scans = db.execute("UPDATE mail_mailboxconnection SET scheduled_rescans = 0 WHERE scheduled_rescans", [])?;
    Ok((model + scans > 0).then(|| {
        tr("The language model and scheduled re-scans were on in this backup. They are off now: check their \
            addresses in the settings, then switch them on again.")
    }))
}

fn key_note(db: &Connection, check: Option<&str>) -> rusqlite::Result<Option<String>> {
    let stored: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM mail_mailboxconnection WHERE password_encrypted != '') \
         OR EXISTS (SELECT 1 FROM llm_llmsettings WHERE api_key_encrypted != '')",
        [],
        |row| row.get(0),
    )?;
    if !stored {
        return Ok(None);
    }
    let fits = match secrets::encrypt("", KEY_CHECK) {
        Err(SecretError::MissingKey(_)) => {
            return Ok(Some(tr(
                "No encryption key is available, so stored credentials cannot be read. Set UNLIST_KEY or provide \
                 the key file you kept. Without it: Mailbox and LLM credentials must be entered again in the \
                 settings.",
            )));
        }
        Err(_) => false,
        Ok(_) => check.is_none_or(|check| secrets::decrypt(check, KEY_CHECK).is_ok()),
    };
    Ok((!fits).then(|| {
        tr("The encryption key here does not match the one used for this backup. Mailbox and LLM credentials must \
            be entered again in the settings.")
    }))
}
