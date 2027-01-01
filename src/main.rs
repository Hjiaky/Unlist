// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::{env, error::Error, process::ExitCode, sync::Arc};

use tokio::{net::TcpListener, runtime::Runtime};
use unlist::{
    VERSION, db, files, paths, secrets,
    web::{self, App, Mode, pages, session::Sessions},
};

const HELP: &str = "\
Unlist helps a household get its personal data removed from the organizations that hold it.

  unlist            open Unlist in its own window
  unlist serve      run as a server for a household, on port 8000 (UNLIST_PORT)
  unlist --version

UNLIST_DATA_DIR and UNLIST_KEY_FILE say where the data and the key are kept.
";

type Outcome = Result<(), Box<dyn Error>>;

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let outcome = match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        #[cfg(feature = "window")]
        [] => app(),
        ["serve"] => serve(),
        ["--version"] => {
            println!("Unlist {VERSION}");
            Ok(())
        }
        _ => {
            print!("{HELP}");
            Ok(())
        }
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Unlist: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Folders, key and database, ready to use. The lock is held until the program ends.
fn prepare(mode: Mode) -> Result<(Arc<App>, std::fs::File), Box<dyn Error>> {
    let data = paths::data_dir();
    files::private_dir(&data)?;
    let lock = std::fs::File::create(data.join("unlist.lock"))?;
    lock.try_lock().map_err(|_| "Unlist is already running with this data.")?;
    if secrets::ensure_key()? {
        eprintln!("Unlist: made a new key at {}. It is not part of a backup.", paths::key_file().display());
    }
    drop(db::open(&data.join(db::FILE))?);
    Ok((Arc::new(App { mode, data, sessions: Sessions::default() }), lock))
}

#[cfg(feature = "window")]
fn app() -> Outcome {
    let runtime = Runtime::new()?;
    // Only this computer can reach it, on a port that is free right now.
    let listener = runtime.block_on(TcpListener::bind(("127.0.0.1", 0)))?;
    let host = listener.local_addr()?.to_string();
    let (app, _lock) = prepare(Mode::App { host: host.clone() })?;
    let first = format!("/open/{}/", app.sessions.one_time_key());
    runtime.spawn(web::serve(listener, app));
    unlist::window::show(format!("http://{host}"), &first)
}

fn serve() -> Outcome {
    let port: u16 = env::var("UNLIST_PORT").map_or(Ok(8000), |port| port.parse())?;
    let origin = env::var("UNLIST_PUBLIC_ORIGIN").ok().filter(|origin| !origin.is_empty());
    if origin.as_ref().is_some_and(|origin| !origin.starts_with("https://")) {
        return Err("UNLIST_PUBLIC_ORIGIN must start with https://".into());
    }
    let origin = origin.map(|origin| origin.trim_end_matches('/').to_owned());
    let (app, _lock) = prepare(Mode::Server { origin: origin.clone() })?;
    if !pages::has_operator(&db::connect(&app.data.join(db::FILE))?)? {
        let address = origin.unwrap_or_else(|| format!("http://localhost:{port}"));
        eprintln!("Unlist: create the account at {address}/setup/{}/", app.sessions.one_time_key());
    }
    Runtime::new()?.block_on(async {
        let listener = TcpListener::bind(("0.0.0.0", port)).await?;
        eprintln!("Unlist {VERSION} listens on port {port}.");
        web::serve(listener, app).await
    })?;
    Ok(())
}
