// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What Unlist does on its own: one thread that wakes every minute. Nothing here sends email.

use std::{
    error::Error,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::Duration,
};

use crate::{cases, i18n, mail::live, stats, web::App};

const EVERY: Duration = Duration::from_secs(60);

pub type Outcome = Result<(), Box<dyn Error + Send + Sync>>;

/// A job says by itself whether it is due, uses the data only with `App::with_db`, and is quick: the
/// next one waits for it.
type Job = (&'static str, fn(&Arc<App>) -> Outcome);

const JOBS: &[Job] = &[
    ("overdue Cases", overdue_cases),
    ("re-checks", rechecks),
    ("monthly figures", monthly_figures),
    ("mailbox re-scans", live::rescan_live_mailboxes),
];

fn overdue_cases(app: &Arc<App>) -> Outcome {
    app.with_db(|db| cases::jobs::mark_overdue(db, &app.data, i18n::today()))?;
    Ok(())
}

fn rechecks(app: &Arc<App>) -> Outcome {
    app.with_db(|db| cases::jobs::prepare_due_rechecks(db, &app.data, i18n::today()))?;
    Ok(())
}

fn monthly_figures(app: &Arc<App>) -> Outcome {
    app.with_db(|db| stats::record_snapshots(db, i18n::today()))?;
    Ok(())
}

/// Start the thread. It ends with the program, or when what this returns is dropped.
#[must_use = "dropping it ends the background work"]
pub fn start(app: Arc<App>) -> std::io::Result<Sender<()>> {
    let (alive, ended) = channel();
    thread::Builder::new().name("background".to_owned()).spawn(move || work(&app, JOBS, EVERY, &ended))?;
    Ok(alive)
}

fn work(app: &Arc<App>, jobs: &[Job], every: Duration, ended: &Receiver<()>) {
    loop {
        for (name, job) in jobs {
            match catch_unwind(AssertUnwindSafe(|| job(app))) {
                Ok(Ok(())) => {}
                Ok(Err(error)) => eprintln!("Unlist: {name} failed: {error}"),
                Err(_) => eprintln!("Unlist: {name} failed"), // the panic is in the log already
            }
        }
        if ended.recv_timeout(every) != Err(RecvTimeoutError::Timeout) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{db, web::Mode};

    #[test]
    fn jobs_run_again_and_again_also_after_one_panicked_until_the_program_ends() {
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let folder = tempfile::tempdir().unwrap();
        db::open(&folder.path().join(db::FILE)).unwrap();
        let app = Arc::new(App::new(Mode::Server { origin: None }, folder.path().to_owned()));
        let jobs: [Job; 3] = [
            ("panics", |_| panic!("on purpose")),
            ("fails", |_| Err("on purpose".into())),
            ("counts", |_| {
                RUNS.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }),
        ];
        let (alive, ended) = channel();
        let thread = thread::spawn(move || {
            work(&app, &jobs, Duration::from_millis(1), &ended);
            work(&app, JOBS, EVERY, &ended); // the real ones, once
        });
        while RUNS.load(Ordering::Relaxed) < 3 {
            thread::yield_now();
        }
        drop(alive);
        thread.join().unwrap();
    }
}
