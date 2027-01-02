// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Backup and restore, and what a restore refuses.

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use jiff::Timestamp;
use rusqlite::Connection;
use tempfile::TempDir;
use unlist::{
    backup::{self, BackupError},
    db,
};

const FILES: [(&str, &[u8]); 2] = [
    ("attachments/1/unmatched/reply.eml", b"From: a@example.org\n\nHello\n"),
    ("attachments/2/3/scan.bin", &[7; 10_000]),
];

fn write(data: &Path, name: &str, content: &[u8]) {
    let path = data.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// A data folder as Unlist keeps it. The connection stays open: Unlist keeps running.
fn instance(data: &Path) -> Connection {
    for (name, content) in FILES {
        write(data, name, content);
    }
    let db = db::open(&data.join(db::FILE)).unwrap();
    db.execute_batch(
        "PRAGMA secure_delete=OFF;
         INSERT INTO operator VALUES (1, 'jana', 'hash');
         INSERT INTO subjects_subject (name, country, parental_responsibility, created_at)
             VALUES ('Ada', 'DE', '', '2027-01-01T00:00:00Z'), ('Grace', 'DE', '', '2027-01-01T00:00:00Z');
         INSERT INTO subjects_subject (name, country, parental_responsibility, created_at)
             VALUES ('Forgotten Example', 'DE', '', '2027-01-01T00:00:00Z');
         DELETE FROM subjects_subject WHERE name = 'Forgotten Example';",
    )
    .unwrap();
    db
}

fn names(data: &Path) -> Vec<String> {
    let db = Connection::open(data.join(db::FILE)).unwrap();
    let mut query = db.prepare("SELECT name FROM subjects_subject ORDER BY id").unwrap();
    query.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

/// A folder with an instance in `source` and one backup of it; `target` does not exist yet.
fn backed_up() -> (TempDir, PathBuf, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    drop(instance(&folder.path().join("source")));
    let archive = backup::create(&folder.path().join("source"), None, Timestamp::now()).unwrap();
    let target = folder.path().join("target");
    (folder, archive, target)
}

type Members = Vec<(String, Vec<u8>)>;

fn members(archive: &Path) -> Members {
    let mut tar = tar::Archive::new(GzDecoder::new(File::open(archive).unwrap()));
    tar.entries()
        .unwrap()
        .map(|entry| {
            let mut entry = entry.unwrap();
            let name = String::from_utf8(entry.path_bytes().into_owned()).unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            (name, content)
        })
        .collect()
}

/// An archive with these members, also with names no honest program writes.
fn pack(target: &Path, members: &Members, kind: tar::EntryType) {
    let mut tar = tar::Builder::new(GzEncoder::new(File::create(target).unwrap(), Compression::fast()));
    for (name, content) in members {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o600);
        header.set_entry_type(if name == "manifest.json" { tar::EntryType::Regular } else { kind });
        if name.len() < 100 {
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_cksum();
            tar.append(&header, content.as_slice()).unwrap();
        } else {
            tar.append_data(&mut header, name, content.as_slice()).unwrap();
        }
    }
    tar.into_inner().unwrap().finish().unwrap();
}

fn changed(archive: &Path, edit: impl FnOnce(&mut Members)) -> PathBuf {
    let mut all = members(archive);
    edit(&mut all);
    let target = archive.with_file_name("changed.tar.gz");
    pack(&target, &all, tar::EntryType::Regular);
    target
}

fn edit_manifest(members: &mut Members, edit: impl FnOnce(&mut serde_json::Value)) {
    let mut manifest = serde_json::from_slice(&members[0].1).unwrap();
    edit(&mut manifest);
    members[0].1 = serde_json::to_vec(&manifest).unwrap();
}

/// The restore must fail with this, and leave nothing of the archive behind.
fn refused(target: &Path, archive: &Path, expected: &str) {
    let error = backup::restore(target, archive).unwrap_err();
    assert!(matches!(error, BackupError::Say(_)), "{error}");
    assert!(error.to_string().contains(expected), "{error} should say {expected:?}");
    assert!(!target.join("attachments").exists() && !target.join("mail_templates").exists());
    assert!(names(target).is_empty());
    let left = fs::read_dir(target).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    assert!(left.into_iter().all(|name| name.starts_with(db::FILE)));
}

#[test]
fn round_trip_gives_identical_rows_and_files() {
    let folder = tempfile::tempdir().unwrap();
    let (source, target) = (folder.path().join("source"), folder.path().join("target"));
    let live = instance(&source);
    let long = format!("attachments/1/1/abcdef12-{}.pdf", "n".repeat(96)); // longer than tar's 100
    let own: [(&str, &[u8]); 2] = [
        ("mail_templates/de/access_request.txt", b"Subject: Auskunft\n\nMeine Fassung\n"),
        ("mail_templates/en/uk_complaint_to_organization.txt", b"Subject: Complaint\n\nMine\n"),
    ];
    for (name, content) in own.iter().copied().chain([(long.as_str(), &b"pdf"[..])]) {
        write(&source, name, content);
    }
    for junk in ["mail_templates/notes.txt", "mail_templates/de/access_request.txt~", "attachments/.DS_Store"] {
        write(&source, junk, b"not ours");
    }
    live.execute_batch("BEGIN; INSERT INTO operator VALUES (2, 'x', 'x');").unwrap_err();
    live.execute_batch("UPDATE subjects_subject SET name = 'uncommitted'").unwrap(); // in the open transaction
    let archive = backup::create(&source, None, at("2026-03-04T05:06:07.5Z")).unwrap();
    live.execute_batch("ROLLBACK; UPDATE subjects_subject SET name = 'later'").unwrap();
    assert_eq!(archive.file_name().unwrap(), "unlist-backup-20260304-050607.tar.gz");

    let all = members(&archive);
    let listed: serde_json::Value = serde_json::from_slice(&all[0].1).unwrap();
    assert_eq!(listed["created_at"], "2026-03-04T05:06:07Z");
    assert_eq!(listed["unlist_version"], unlist::VERSION);
    assert_eq!(all[0].0, "manifest.json");
    assert_eq!(all.len(), 7); // manifest, database, three attachments, two templates
    let database = &all.iter().find(|(name, _)| name == db::FILE).unwrap().1;
    let holds = |text: &str| database.windows(text.len()).any(|at| at == text.as_bytes());
    assert!(holds("Grace") && !holds("Forgotten Example"), "what was deleted is not in free pages either");

    let restored = backup::restore(&target, &archive).unwrap();
    assert_eq!((restored.files, restored.problems.len()), (6, 0));
    assert_eq!(names(&target), ["Ada", "Grace"]);
    for (name, content) in FILES.iter().copied().chain(own).chain([(long.as_str(), &b"pdf"[..])]) {
        assert_eq!(fs::read(target.join(name)).unwrap(), content, "{name}");
    }
    assert!(!target.join("attachments/.DS_Store").exists() && !target.join("mail_templates/notes.txt").exists());
    let db = Connection::open(target.join(db::FILE)).unwrap();
    assert_eq!(db.query_row("SELECT username FROM operator", [], |row| row.get::<_, String>(0)).unwrap(), "jana");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for private in [&archive, &target.join(db::FILE), &target.join(&long)] {
            assert_eq!(fs::metadata(private).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
    assert_eq!(fs::read_dir(source.join("backups")).unwrap().count(), 1); // nothing left over
}

#[test]
fn every_template_unlist_looks_for_is_taken() {
    let (folder, _, target) = backed_up();
    let source = folder.path().join("source");
    for kind in [
        "access_request",
        "removal_request",
        "reminder",
        "details_reply",
        "id_pushback",
        "id_copy_reply",
        "reconsider",
        "authority_letter",
        "uk_complaint_to_organization",
        "complaint",
    ] {
        write(&source, &format!("mail_templates/de/{kind}.txt"), b"x");
    }
    let archive = backup::create(&source, None, Timestamp::now()).unwrap();
    assert_eq!(members(&archive).len(), 14);
    backup::restore(&target, &archive).unwrap();
}

#[test]
fn an_instance_with_anything_of_its_own_is_not_overwritten() {
    let (folder, archive, target) = backed_up();
    let source = folder.path().join("source");
    let error = backup::restore(&source, &archive).unwrap_err().to_string();
    for part in ["not empty", "table operator", "table subjects_subject", "attachments folder"] {
        assert!(error.contains(part), "{error}");
    }
    assert_eq!(names(&source), ["Ada", "Grace"]);

    write(&target, "mail_templates/de/reminder.txt", b"x");
    assert!(backup::restore(&target, &archive).unwrap_err().to_string().contains("letter templates"));

    // Bundled data, and a snapshot of nothing do not count; an override does.
    fs::remove_dir_all(target.join("mail_templates")).unwrap();
    let db = db::open(&target.join(db::FILE)).unwrap();
    db.execute_batch(
        "INSERT INTO breaches_breachcatalogue (source, fetched_at, count, bundled) VALUES ('x', 'now', 1, 1);
         INSERT INTO stats_monthlysnapshot (month, holding, removed, counts, updated_at)
             VALUES ('2027-01-01', 0, 0, '{}', 'now');",
    )
    .unwrap();
    assert_eq!(backup::instance_problems(&target).unwrap(), Vec::<String>::new());
    db.execute_batch(
        "INSERT INTO organizations_localoverride (organization_slug, field, note, created_at) \
         VALUES ('a', 'email', '', 'now')",
    )
    .unwrap();
    assert_eq!(backup::instance_problems(&target).unwrap(), ["table organizations_localoverride already holds data"]);
    db.execute_batch("DELETE FROM organizations_localoverride").unwrap();

    // A handle that was open before the restore sees what was restored.
    backup::restore(&target, &archive).unwrap();
    let seen: i64 = db.query_row("SELECT count(*) FROM subjects_subject", [], |row| row.get(0)).unwrap();
    assert_eq!(seen, 2);
}

#[test]
fn a_changed_or_hostile_archive_writes_nothing() {
    let (folder, archive, target) = backed_up();
    db::open(&target.join(db::FILE)).unwrap();
    let reply = FILES[0].0;
    let content = |members: &mut Members, new: &[u8]| {
        members.iter_mut().find(|(name, _)| name == reply).unwrap().1 = new.to_vec();
    };
    let same_size = vec![b'x'; FILES[0].1.len()];
    refused(&target, &changed(&archive, |m| content(m, &same_size)), "Checksum mismatch");
    refused(&target, &changed(&archive, |m| content(m, &[0; 100_000])), "Checksum mismatch"); // larger
    refused(&target, &changed(&archive, |m| m.push(("attachments/evil".into(), b"x".into()))), "manifest");
    refused(&target, &changed(&archive, |m| drop(m.pop())), "manifest");
    refused(&target, &changed(&archive, |m| m.push(m.last().unwrap().clone())), "twice");
    refused(&target, &changed(&archive, |m| m.push(m[0].clone())), "twice");
    refused(&target, &changed(&archive, |m| drop(m.remove(0))), "manifest.json is missing");
    refused(&target, &changed(&archive, |m| m[0].1 = b"{".into()), "unreadable");
    for bad in [
        "../escape.txt",
        "/etc/escape.txt",
        "attachments/../../escape.txt",
        "attachments\\..\\escape.txt",
        "C:/escape.txt",
        "attachments/CON",
        "attachments/dot.",
        "other/file",
        "mail_templates/escape.txt",
        "mail_templates/de/../../../escape.txt",
        "mail_templates/de/more/escape.txt",
        "mail_templates/de/escape.py",
    ] {
        refused(&target, &changed(&archive, |m| m.push((bad.into(), b"x".into()))), "unsafe");
    }
    assert!(!folder.path().join("escape.txt").exists());
    let listed = |m: &mut Members| {
        edit_manifest(m, |manifest| {
            let entry = serde_json::json!({"path": "../escape.txt", "sha256": "0", "size": 0});
            manifest["files"].as_array_mut().unwrap().push(entry);
        });
    };
    refused(&target, &changed(&archive, listed), "unsafe");
    let no_database =
        |m: &mut Members| edit_manifest(m, |manifest| drop(manifest["files"].as_array_mut().unwrap().remove(0)));
    refused(&target, &changed(&archive, no_database), "no database");

    let special = folder.path().join("special.tar.gz");
    for kind in [tar::EntryType::Symlink, tar::EntryType::Link, tar::EntryType::Char, tar::EntryType::XHeader] {
        pack(&special, &vec![("attachments/x".into(), Vec::new())], kind);
        refused(&target, &special, "link or special");
    }
    fs::write(&special, b"not an archive").unwrap();
    refused(&target, &special, "Cannot read");
    let half = fs::read(&archive).unwrap();
    fs::write(&special, &half[..half.len() / 2]).unwrap();
    refused(&target, &special, "Cannot read");
}

/// The archive with its database changed by `sql`, and the manifest to match.
fn with_database(archive: &Path, sql: &str) -> PathBuf {
    changed(archive, |members| {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("db");
        let at = members.iter().position(|(name, _)| name == db::FILE).unwrap();
        fs::write(&path, &members[at].1).unwrap();
        Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        members[at].1 = fs::read(&path).unwrap();
        let size = members[at].1.len();
        let (sha256, _) = unlist::storage::copy_hashed(&mut members[at].1.as_slice(), &mut std::io::sink()).unwrap();
        edit_manifest(members, |manifest| {
            manifest["files"][0]["size"] = size.into();
            manifest["files"][0]["sha256"] = sha256.into();
        });
    })
}

#[test]
fn a_database_that_is_not_ours_is_refused() {
    let (_folder, archive, target) = backed_up();
    db::open(&target.join(db::FILE)).unwrap();
    for (sql, expected) in [
        ("PRAGMA user_version = 99", "newer Unlist"),
        ("PRAGMA user_version = 0", "damaged or is not"),
        ("PRAGMA user_version = 0; CREATE TABLE django_migrations (id)", "never released"),
        ("DROP TABLE cases_reply", "damaged or is not"),
        ("CREATE TRIGGER t AFTER INSERT ON subjects_subject BEGIN DELETE FROM operator; END", "damaged or is not"),
        ("CREATE VIEW v AS SELECT 1", "damaged or is not"),
    ] {
        refused(&target, &with_database(&archive, sql), expected);
    }
}

#[test]
fn a_backup_of_the_python_version_is_refused_with_a_reason() {
    let folder = tempfile::tempdir().unwrap();
    let manifest = br#"{"unlist_version": "1.0.0b1", "created_at": "2026-03-04T05:06:07+00:00",
        "migrations": {"core": ["0001_initial"]}, "files": [{"path": "unlist.sqlite3", "sha256": "0", "size": 1}]}"#;
    let archive = folder.path().join("python.tar.gz");
    let members = vec![("manifest.json".into(), manifest.to_vec()), (db::FILE.into(), b"x".to_vec())];
    pack(&archive, &members, tar::EntryType::Regular);
    let target = folder.path().join("target");
    db::open(&target.join(db::FILE)).unwrap();
    refused(&target, &archive, "never released");
}

#[test]
fn a_restore_reports_stored_files_that_do_not_fit_the_database() {
    let (_folder, archive, target) = backed_up();
    let sql = "INSERT INTO cases_reply VALUES (7, '', 'import', '', 'k', '', '', '', 0, 'now', '', '', '', \
               'attachments/gone', '', '', '', '', '', NULL, NULL, 'to_confirm', 'now', NULL, NULL, NULL, NULL, 1)";
    let restored = backup::restore(&target, &with_database(&archive, sql)).unwrap();
    assert_eq!(restored.problems.len(), 1);
    assert!(restored.problems[0].contains("is missing"));
}

#[test]
fn files_that_come_and_go_meanwhile_and_links() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("source");
    let _live = instance(&data);
    write(&data, "attachments/early", b"was there when the database was copied");
    #[cfg(unix)]
    {
        write(folder.path(), "outside", b"outside");
        std::os::unix::fs::symlink(folder.path().join("outside"), data.join("attachments/link")).unwrap();
        std::os::unix::fs::symlink(folder.path(), data.join("attachments/folder")).unwrap();
    }
    let archive = backup::create_while(&data, Some(&folder.path().join("out")), Timestamp::now(), || {
        write(&data, "attachments/late", b"came with a new reply");
        fs::remove_file(data.join("attachments/early")).unwrap();
    })
    .unwrap();
    let mut found: Vec<_> = members(&archive).into_iter().map(|(name, _)| name).collect();
    found.sort();
    let mut expected = vec!["manifest.json", db::FILE, "attachments/early", "attachments/late"];
    expected.extend(FILES.map(|(name, _)| name));
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn the_archives_and_when_they_were_made() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path();
    let nothing = backup::create(data, None, Timestamp::now()).unwrap_err();
    assert!(nothing.to_string().contains("nothing to back up"));
    drop(instance(data));
    assert_eq!(backup::last_backup(data), None);
    assert!(backup::backups_readable(data));

    let (january, february) = (at("2026-01-01T00:00:00Z"), at("2026-02-01T00:00:00Z"));
    let first = backup::create(data, None, january).unwrap();
    let second = backup::create(data, None, february).unwrap();
    let third = backup::create(data, None, february).unwrap();
    assert_ne!(second, third); // in the same second
    assert_eq!(backup::last_backup(data), Some(february));
    fs::remove_file(data.join("last-backup.txt")).unwrap();
    assert_eq!(backup::last_backup(data), Some(february));

    let renamed = second.with_file_name("before-the-move.tar.gz");
    fs::copy(&second, &renamed).unwrap(); // no date in the name: its modification time counts
    let since = backup::archives_since(data, at("2026-02-01T00:00:00.5Z"));
    assert_eq!(since, [third.clone(), second.clone(), renamed.clone()]);
    assert_eq!(backup::archives_since(data, january).len(), 4);

    // A note that cannot be written does not fail the backup.
    fs::create_dir(data.join("last-backup.txt")).unwrap();
    backup::create(data, Some(&data.join("elsewhere")), january).unwrap();

    let (kept, problems) = backup::delete_archives(&[first.clone(), first.clone(), data.join("elsewhere")]);
    assert!(!first.exists());
    assert_eq!((kept.len(), problems.len()), (1, 1));
}

#[test]
fn a_download_keeps_no_copy() {
    let folder = tempfile::tempdir().unwrap();
    drop(instance(folder.path()));
    let mut download = backup::download(folder.path()).unwrap();
    assert!(download.name.starts_with("unlist-backup-"));
    let mut body = Vec::new();
    download.file.read_to_end(&mut body).unwrap();
    assert_eq!(body.len() as u64, download.size);
    let left: Vec<_> = fs::read_dir(folder.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(!left.iter().any(|name| name.to_string_lossy().starts_with(".download-") || name == "backups"));
    assert!(backup::last_backup(folder.path()).is_some());
}

#[test]
fn unfinished_work_is_removed_after_a_day() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path();
    let unfinished = [".download-a", ".restore-a", "backups/.backup-a", "backups/x.tar.gz.partial"];
    for name in unfinished {
        write(data, &format!("{name}{}", if name.ends_with("partial") { "" } else { "/copy" }), b"copy");
    }
    write(data, "backups/kept.tar.gz", b"x");
    let exist = || unfinished.map(|name| data.join(name).exists());
    backup::clean_up_stale(data, Timestamp::now(), false);
    assert_eq!(exist(), [true; 4]);
    let later = Timestamp::from_second(Timestamp::now().as_second() + 2 * 24 * 3600).unwrap();
    backup::clean_up_stale(data, later, false);
    assert_eq!(exist(), [false; 4]);
    write(data, ".download-b/copy", b"x");
    backup::clean_up_stale(data, Timestamp::now(), true);
    assert!(!data.join(".download-b").exists() && data.join("backups/kept.tar.gz").exists());
}

/// The key comes from the environment, which a test cannot change for itself: each step runs this
/// test again in a process of its own.
#[test]
fn the_key_is_never_in_the_archive_and_a_restore_says_if_it_does_not_fit() {
    if let Ok(step) = std::env::var("BACKUP_TEST_STEP") {
        return key_step(&step, Path::new(&std::env::var("BACKUP_TEST_FOLDER").unwrap()));
    }
    let folder = tempfile::tempdir().unwrap();
    let (one, other) = ("11".repeat(32), "22".repeat(32));
    for (step, key) in [("backup", Some(&one)), ("same", Some(&one)), ("other", Some(&other)), ("none", None)] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", "the_key_is_never_in_the_archive_and_a_restore_says_if_it_does_not_fit"]);
        child.env("BACKUP_TEST_STEP", step).env("BACKUP_TEST_FOLDER", folder.path());
        child.env("UNLIST_KEY_FILE", folder.path().join("no-key"));
        match key {
            Some(key) => child.env("UNLIST_KEY", key),
            None => child.env_remove("UNLIST_KEY"),
        };
        let output = child.output().unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && said.contains("1 passed"), "{step}: {said}");
    }
}

fn key_step(step: &str, folder: &Path) {
    let archive = folder.join("out/unlist-backup-20260101-000000.tar.gz");
    if step == "backup" {
        let db = instance(&folder.join("source"));
        db.execute_batch("INSERT INTO llm_llmsettings VALUES (1, 0, '', '', 'sealed', NULL, NULL, 'now')").unwrap();
        backup::create(&folder.join("source"), Some(&folder.join("out")), at("2026-01-01T00:00:00Z")).unwrap();
        let key = "11".repeat(32);
        for (name, content) in members(&archive) {
            assert!(!content.windows(key.len()).any(|at| at == key.as_bytes()), "{name}");
        }
        return;
    }
    let note = backup::restore(&folder.join(step), &archive).unwrap().notes.pop();
    match step {
        "same" => assert_eq!(note, None),
        "other" => assert!(note.unwrap().contains("does not match")),
        _ => assert!(note.unwrap().contains("No encryption key")),
    }
}

#[test]
fn a_backup_of_an_older_version_can_be_restored() {
    let folder = tempfile::tempdir().unwrap();
    let (source, target) = (folder.path().join("source"), folder.path().join("target"));
    fs::create_dir(&source).unwrap();
    // From the first version, with a table that new databases never had.
    fs::copy("tests/golden/household.sqlite3", source.join(db::FILE)).unwrap();
    drop(db::open(&source.join(db::FILE)).unwrap());
    let archive = backup::create(&source, None, Timestamp::now()).unwrap();
    backup::restore(&target, &archive).unwrap();
    assert_eq!(names(&target), names(&source));
    // Also one that was made before the update.
    fs::copy("tests/golden/household.sqlite3", source.join(db::FILE)).unwrap();
    let archive = backup::create(&source, None, Timestamp::now()).unwrap();
    backup::restore(&folder.path().join("second"), &archive).unwrap();
}
