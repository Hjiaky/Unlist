// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Pages to take a copy of everything, and to put one back.

use std::{io::Read, sync::PoisonError};

use axum::{
    body::{Body, Bytes},
    http::{HeaderValue, header},
    response::Response,
};
use minijinja::context;
use rusqlite::Connection;

use super::{Ctx, Failure, redirect, session::Say, view::page};
use crate::{
    backup::{self, BackupError},
    db,
    i18n::{tr, trn},
    mail::runs,
};

pub const RESTORE: &str = "/backup/restore/";
const CHUNK: usize = 256 * 1024;

pub fn overview(ctx: &mut Ctx) -> Result<Response, Failure> {
    let data = &ctx.app.data;
    let last_backup = backup::last_backup(data).map(|at| at.to_string());
    let empty = backup::instance_problems(data)?.is_empty();
    page(ctx, "backup/overview.html", context!(last_backup, empty))
}

/// Make an archive and stream it. No copy stays behind.
pub fn download(ctx: &mut Ctx) -> Result<Response, Failure> {
    let made = backup::download(&ctx.app.data)?;
    let mut response = Response::new(Body::new(FileBody(made.file)));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/gzip"));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(made.size));
    let name = format!("attachment; filename=\"{}\"", made.name); // a name of ours: date and digits
    headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&name)?);
    Ok(response)
}

/// A file as the body of an answer, read piece by piece.
pub struct FileBody(pub std::fs::File);

impl axum::body::HttpBody for FileBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, std::io::Error>>> {
        let mut piece = vec![0; CHUNK];
        std::task::Poll::Ready(match self.0.read(&mut piece) {
            Ok(0) => None,
            Ok(length) => {
                piece.truncate(length);
                Some(Ok(http_body::Frame::data(piece.into())))
            }
            Err(error) => Some(Err(error)),
        })
    }
}

/// Put a backup into an empty Unlist. Waits until no other page uses the data, and keeps them out.
pub fn restore(ctx: &mut Ctx) -> Result<Response, Failure> {
    let Some(upload) = ctx.form.take_file("archive") else {
        ctx.say(Say::Error, tr("Choose a backup file."));
        return Ok(redirect("/backup/"));
    };
    let app = ctx.app.clone();
    let _alone = app.in_use.write().unwrap_or_else(PoisonError::into_inner);
    ctx.db = Connection::open_in_memory()?; // let go of the file that is about to be replaced
    let outcome = backup::restore(&app.data, &upload.path);
    ctx.db = db::connect(&app.data.join(db::FILE))?;
    match outcome {
        Ok(restored) => {
            runs::mark_interrupted(&ctx.db)?; // those of the time the backup was made
            let count = restored.files as i64;
            let text = trn("The backup is restored: {n} file.", "The backup is restored: {n} files.", count);
            ctx.say(Say::Success, text.replace("{n}", &count.to_string()));
            for line in restored.problems.into_iter().chain(restored.key_note) {
                ctx.say(Say::Warning, line);
            }
            Ok(redirect("/"))
        }
        Err(BackupError::Say(text)) => {
            ctx.say(Say::Error, text);
            Ok(redirect("/backup/"))
        }
        Err(error) => Err(error.into()),
    }
}
