// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::{env, error::Error, fs::File, io, net::IpAddr, path::Path, process::ExitCode, sync::Arc};

use jiff::Timestamp;
use rusqlite::OptionalExtension;

use tokio::{net::TcpListener, runtime::Runtime};
use unlist::{
    VERSION, background, backup, breaches, db, files, log,
    mail::runs,
    mcp,
    organizations::loading,
    paths, secrets,
    web::{self, App, Mode, pages},
};

const HELP: &str = "\
Unlist helps a household get its personal data removed from the organizations that hold it.

  unlist            open Unlist in its own window
  unlist serve      run as a server for a household, on port 8000 (UNLIST_PORT)
  unlist backup     write a backup into the data folder
  unlist restore <file>   restore a backup into an empty Unlist
  unlist password   set a new password for the server's login
  unlist mcp        let an assistant read Cases and prepare drafts; its program starts this
  unlist --version

UNLIST_DATA_DIR and UNLIST_KEY_FILE say where the data and the key are kept.
";

type Outcome = Result<(), Box<dyn Error>>;

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let outcome = match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        #[cfg(feature = "window")]
        [] => app().inspect_err(|error| unlist::window::could_not_open(&error.to_string())),
        ["serve"] => serve(),
        ["backup"] => write_backup(),
        ["restore", archive] => restore(Path::new(archive)),
        ["password"] => password(),
        ["mcp"] => assistant(),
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

/// Only one Unlist may use the data at a time.
fn lock(data: &Path) -> Result<File, Box<dyn Error>> {
    files::private_dir(data)?;
    let lock = File::create(data.join("unlist.lock"))?;
    lock.try_lock().map_err(|_| "Unlist is already running with this data.")?;
    Ok(lock)
}

/// Where the Operator's proxy is, if it is not on this machine.
fn proxy() -> Result<Option<IpAddr>, Box<dyn Error>> {
    let address = env::var("UNLIST_PROXY").unwrap_or_default();
    if address.is_empty() {
        return Ok(None);
    }
    Ok(Some(address.parse().map_err(|_| "UNLIST_PROXY must be the IP address of your proxy, such as 172.20.0.2")?))
}

/// Folders, key and database, ready to use. The lock is held until the program ends.
fn prepare(mode: Mode) -> Result<(Arc<App>, File), Box<dyn Error>> {
    let data = paths::data_dir();
    let lock = lock(&data)?;
    if secrets::ensure_key()? {
        eprintln!("Unlist: made a new key at {}. It is not part of a backup.", paths::key_file().display());
    }
    let mut database = db::open(&data.join(db::FILE))?;
    loading::load_bundled_lists(&mut database, false)?; // both do nothing when nothing changed
    breaches::load_bundled(&mut database, false)?;
    runs::clean_up(&database, &data)?; // this and the next: nothing else can be running
    drop(database);
    backup::clean_up_stale(&data, Timestamp::now(), true);
    let mut app = App::new(mode, data);
    app.proxy = proxy()?;
    Ok((Arc::new(app), lock))
}

#[cfg(feature = "window")]
fn app() -> Outcome {
    let runtime = Runtime::new()?;
    // Only this computer can reach it, on a port that is free right now.
    let listener = runtime.block_on(TcpListener::bind(("127.0.0.1", 0)))?;
    let host = listener.local_addr()?.to_string();
    let (app, _lock) = prepare(Mode::App { host: host.clone() })?;
    log::to_file(&app.data)?;
    let first = format!("/open/{}/", app.sessions.one_time_key());
    let _background = background::start(app.clone())?;
    let data = app.data.clone();
    runtime.spawn(web::serve(listener, app));
    unlist::window::show(format!("http://{host}"), &first, &data)
}

fn write_backup() -> Outcome {
    let archive = backup::create(&paths::data_dir(), None, Timestamp::now())?;
    println!("Backup written to {}. The encryption key is not inside it.", archive.display());
    Ok(())
}

fn restore(archive: &Path) -> Outcome {
    let data = paths::data_dir();
    let _lock = lock(&data)?;
    secrets::ensure_key()?;
    let restored = backup::restore(&data, archive)?;
    println!("Restored {} files.", restored.files);
    for line in restored.problems.iter().chain(&restored.notes) {
        println!("{line}");
    }
    Ok(())
}

fn password() -> Outcome {
    let db = db::connect(&paths::data_dir().join(db::FILE))?;
    let name: Option<String> = db.query_row("SELECT username FROM operator", [], |row| row.get(0)).optional()?;
    let name = name.ok_or("There is no account yet. Open the setup address in the server's log.")?;
    let password = rpassword::prompt_password(format!("New password for {name}: "))?;
    if let Some(problem) = pages::password_problem(&name, &password) {
        return Err(problem.into());
    }
    if rpassword::prompt_password("Again: ")? != password {
        return Err("The two passwords are not the same.".into());
    }
    pages::set_operator(&db, &name, &password).map_err(|failure| format!("{failure:?}"))?;
    println!("Saved. Restart the server to log everybody out.");
    Ok(())
}

/// Runs beside the app or the server, so it takes no lock.
///
/// On Windows a release build has no console, but the pipes of the assistant's program should reach
/// it all the same (docs/agents/rust.md says why; not tried). Started by hand there, it ends at once.
fn assistant() -> Outcome {
    match mcp::serve(&mut mcp::Server::new(paths::data_dir()), io::stdin().lock(), io::stdout().lock()) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error.into()),
        _ => Ok(()), // the assistant's program went away
    }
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
    let _background = background::start(app.clone())?;
    // Behind a proxy on this machine, nobody else needs to reach the port.
    let only_here = matches!(app.mode, Mode::Server { origin: Some(_) }) && app.proxy.is_none();
    Runtime::new()?.block_on(async {
        let listener = TcpListener::bind((if only_here { "127.0.0.1" } else { "0.0.0.0" }, port)).await?;
        eprintln!("Unlist {VERSION} listens on port {port}.");
        if only_here {
            eprintln!(
                "Unlist: only a proxy on this machine can reach it. If yours is on another one, or in another \
                 container, set UNLIST_PROXY to its IP address."
            );
        }
        web::serve(listener, app).await
    })?;
    Ok(())
}
