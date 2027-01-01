// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The messages of an mbox file, one at a time: the file can be larger than the memory.

use std::io::{self, BufRead, Read};

use crate::message::Message;

const MESSAGE_MAX: usize = 64 * 1024 * 1024; // bytes; a larger message counts as unreadable
const PIECE_MAX: u64 = 64 * 1024; // bytes read at once; a line can be as long as the file

/// A message as it lies in the file.
pub struct Raw {
    /// The line in front of the message, without "From " and its end.
    pub envelope: Vec<u8>,
    pub bytes: Vec<u8>,
}

impl Raw {
    pub fn read(&self) -> Message<'_> {
        let mut message = Message::read(&self.bytes);
        message.envelope = &self.envelope;
        message
    }
}

/// Every message in the order of the file; None for one that is too large. A message starts at each
/// line that begins with "From ".
pub fn messages(mut file: impl BufRead) -> impl Iterator<Item = io::Result<Option<Raw>>> {
    let mut piece = Vec::new();
    let mut current: Option<Raw> = None;
    let mut too_large = false;
    let mut in_line = false; // whether the next piece continues a line
    let mut in_envelope = false; // and whether that line is the one in front of a message
    let mut done = false;
    std::iter::from_fn(move || {
        while !done {
            piece.clear();
            if let Err(error) = file.by_ref().take(PIECE_MAX).read_until(b'\n', &mut piece) {
                done = true;
                return Some(Err(error));
            }
            done = piece.is_empty();
            let envelope = piece.strip_prefix(b"From ").filter(|_| !in_line);
            in_envelope = envelope.is_some() || in_line && in_envelope;
            in_line = !piece.ends_with(b"\n");
            if done || envelope.is_some() {
                let next = envelope.map(|line| Raw { envelope: line.trim_ascii_end().to_vec(), bytes: Vec::new() });
                let finished = std::mem::replace(&mut current, next);
                let was_too_large = std::mem::take(&mut too_large);
                if let Some(mut raw) = finished {
                    // The empty line in front of the next "From " belongs to the file.
                    if raw.bytes == b"\n" || raw.bytes.ends_with(b"\n\n") {
                        raw.bytes.pop();
                    }
                    return Some(Ok((!was_too_large).then_some(raw)));
                }
            } else if let Some(raw) = current.as_mut().filter(|_| !in_envelope) {
                too_large |= raw.bytes.len() + piece.len() > MESSAGE_MAX;
                if too_large {
                    raw.bytes = Vec::new();
                } else {
                    raw.bytes.extend_from_slice(&piece);
                }
            }
        }
        None
    })
}
