// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Attachment files: where they go, and stored paths that point elsewhere.

use std::{fs, path::Path};

use rusqlite::Connection;
use unlist::{
    db,
    model::{Case, Record},
    storage::{self, Content},
    subjects,
    web::forms::Upload,
};

fn case(data: &Path) -> (Connection, Case) {
    let mut db = db::open(&data.join(db::FILE)).unwrap();
    let subject = subjects::add(&mut db, "Ada", "DE", "ada@example.org", None, "").unwrap();
    db.execute_batch(
        "INSERT INTO organizations_organization VALUES (1, 'shop', 'Shop', '[]', '[]', '', '', '', '', '', '', '[]', \
         0, '', '[]', '[]', '[]', '', '[]', 0, NULL, NULL, '', '[]', '{}', '[]', '[]', 0, '', 1, \
         '2027-01-01T00:00:00Z', '[]');",
    )
    .unwrap();
    db.execute(
        "INSERT INTO cases_case VALUES (1, 'U-TEST', 'found', 'removal', '', 0, '', NULL, NULL, NULL, \
         '2027-01-01T00:00:00Z', '2027-01-01T00:00:00Z', 1, ?1)",
        [subject],
    )
    .unwrap();
    let case = Case::get(&db, 1).unwrap();
    (db, case)
}

#[test]
fn names_are_safe_on_every_system() {
    for (given, safe) in [
        ("../../etc/passwd", "passwd"),
        ("C:\\Users\\a\\Antwort von Müller.pdf", "Antwort_von_M_ller.pdf"),
        ("a/b/", "b"),
        ("", "file"),
        ("..", "file"),
        ("CON", "_CON"),
        ("nul.tar.gz", "_nul.tar.gz"),
        ("LPT1.txt", "_LPT1.txt"),
        ("console.log", "console.log"),
        ("report. . ", "report"),
        ("a:b", "a_b"),
        ("Re_ [2].eml", "Re__2_.eml"),
        (".hidden", "hidden"),
    ] {
        assert_eq!(storage::safe_name(given), safe, "{given:?}");
    }
    let long = storage::safe_name(&format!("{}.{}", "a".repeat(200), "b".repeat(99)));
    assert_eq!(long, "b".repeat(99)); // cut to 100, without the dot that came first
}

#[test]
fn a_stored_path_outside_the_attachments_folder_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("data");
    fs::create_dir_all(data.join("attachments")).unwrap();
    let secret = folder.path().join("unlist.key");
    fs::write(&secret, "key").unwrap();
    let absolute = secret.to_str().unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(folder.path(), data.join("attachments/out")).unwrap();
    for bad in ["../unlist.key", "attachments/../../unlist.key", absolute, "attachments", "attachments/out/unlist.key"]
    {
        if bad.contains("out/") && !cfg!(unix) {
            continue;
        }
        assert!(storage::read_file(&data, bad).is_err(), "{bad}");
        assert!(storage::delete_file(&data, bad).is_err(), "{bad}");
    }
    assert!(secret.exists());
}

#[test]
fn files_are_stored_recorded_and_checked() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path();
    let (db, case) = case(data);

    let bytes = Content::Bytes { name: "a b.txt", content_type: "text/plain", data: b"a" };
    let first = storage::store(&db, data, &case, bytes, None, None).unwrap();
    assert!(first.stored_path.starts_with("attachments/1/1/") && first.stored_path.ends_with("-a_b.txt"));
    assert_eq!((first.original_name.as_str(), first.size), ("a b.txt", 1));
    assert_eq!(storage::read_file(data, &first.stored_path).unwrap(), b"a");

    let path = data.join("incoming.upload");
    fs::write(&path, b"scan").unwrap();
    let upload = Upload { name: "CON".into(), content_type: "image/png".into(), size: 4, path: path.clone() };
    let second = storage::store(&db, data, &case, Content::Upload(&upload), None, None).unwrap();
    drop(upload);
    assert!(!path.exists());
    assert_eq!(storage::read_file(data, &second.stored_path).unwrap(), b"scan");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(data.join(&first.stored_path)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let (unmatched, sha256) = storage::store_unmatched(data, 1, "reply-7.eml", b"From: x").unwrap();
    db.execute(
        "INSERT INTO cases_reply VALUES (7, '', 'import', '', 'k', '', '', '', 0, '2027-01-01T00:00:00Z', '', '', '', \
         ?1, ?2, '', '', '', '', NULL, NULL, 'to_confirm', '2027-01-01T00:00:00Z', NULL, NULL, NULL, NULL, 1)",
        [&unmatched, &sha256],
    )
    .unwrap();
    assert_eq!(storage::integrity_check(&db, data).unwrap(), Vec::<String>::new());

    fs::write(data.join(&first.stored_path), b"b").unwrap();
    storage::delete_file(data, &second.stored_path).unwrap();
    storage::delete_file(data, &second.stored_path).unwrap(); // a missing file is fine
    db.execute("UPDATE cases_reply SET raw_path = '../outside'", []).unwrap();
    let problems = storage::integrity_check(&db, data).unwrap();
    assert_eq!(problems.len(), 3, "{problems:?}");
    assert!(problems[0].contains("has changed") && problems[0].contains("U-TEST"));
    assert!(problems[1].contains("is missing"));
    assert!(problems[2].contains("Unmatched reply 7 points outside"));
}

#[test]
fn attachment_files_stay_when_the_delete_fails() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path();
    let (mut db, case) = case(data);
    let bytes = Content::Bytes { name: "a.txt", content_type: "", data: b"a" };
    let stored = storage::store(&db, data, &case, bytes, None, None).unwrap();
    db.execute_batch("CREATE TRIGGER no BEFORE DELETE ON subjects_subject BEGIN SELECT RAISE(ABORT, 'no'); END")
        .unwrap();
    let subject = subjects::all(&db).unwrap().remove(0);
    assert!(subjects::delete(&mut db, data, &subject).is_err());
    assert!(data.join(stored.stored_path).is_file());
}
