// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What went wrong, for whoever looks into it: on standard error, and for the app, which has no
//! console on Windows, also in a file in the data folder.

use std::{
    fmt::Arguments,
    fs::{self, File},
    io::{self, Write},
    panic,
    path::Path,
    sync::{Mutex, OnceLock, PoisonError},
};

use jiff::Timestamp;

use crate::files;

pub const FILE: &str = "unlist.log";
/// A longer file starts anew with the program.
const LONGEST: u64 = 1_000_000;

static OPEN: OnceLock<Mutex<File>> = OnceLock::new();

/// Keep a file from now on, also of panics.
pub fn to_file(data: &Path) -> io::Result<()> {
    let _ = OPEN.set(Mutex::new(open(&data.join(FILE))?));
    let before = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        before(info);
        append(format_args!("{info}"));
    }));
    Ok(())
}

fn open(path: &Path) -> io::Result<File> {
    match fs::metadata(path) {
        Ok(file) if file.len() <= LONGEST => return File::options().append(true).open(path),
        Ok(_) => fs::remove_file(path)?,
        Err(_) => {}
    }
    files::create_private(path)
}

fn append(line: Arguments) {
    if let Some(file) = OPEN.get() {
        let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = writeln!(file, "{:.0} {line}", Timestamp::now()); // nowhere left to complain
    }
}

pub fn write(line: Arguments) {
    eprintln!("Unlist: {line}");
    append(line);
}

#[macro_export]
macro_rules! log {
    ($($part:tt)*) => { $crate::log::write(format_args!($($part)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_grows_until_it_is_too_long() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(FILE);
        for length in [2, 4] {
            open(&path).unwrap().write_all(b"a\n").unwrap();
            assert_eq!(fs::metadata(&path).unwrap().len(), length);
        }
        fs::write(&path, vec![b'x'; LONGEST as usize + 1]).unwrap();
        open(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
    }
}
