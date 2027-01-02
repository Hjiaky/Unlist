// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! How fast an import is, and how long it holds the database:
//! `cargo test --release --lib mail::tests::speed -- --ignored --nocapture`

use std::{
    io::{BufWriter, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

use super::*;
use crate::replies::Source;

#[test]
#[ignore = "takes a while, and says something only in a release build"]
fn two_hundred_thousand_messages_from_three_thousand_senders() {
    let size: usize = std::env::var("UNLIST_MAIL_SIZE").map_or(20_000, |size| size.parse().unwrap()); // of a message
    let world = World::new();
    let path = world.app.data.join("big.mbox");
    let mut file = BufWriter::new(fs::File::create(&path).unwrap());
    let html = format!("<p>{}</p>\n", "word ".repeat(14)).repeat(size / 78);
    for number in 0..200_000_u32 {
        let from = format!("Shop <info@mail.shop-{}.example>", number % 3000);
        let subject = if number % 7 == 0 { "Ihre Bestellung" } else { "News" };
        file.write_all(mail(number, &from, subject, &format!("{BULK}Content-Type: text/html\n\n{html}")).as_bytes())
            .unwrap();
    }
    file.into_inner().unwrap().sync_all().unwrap();

    // Another connection writes all the time, as pages do: how long does it ever wait?
    let (app, done) = (world.app.clone(), Arc::new(AtomicBool::new(false)));
    let stop = done.clone();
    let writer = thread::spawn(move || {
        let mut db = db::connect(&app.data.join(db::FILE)).unwrap();
        let mut longest = Duration::ZERO;
        while !stop.load(Ordering::Relaxed) {
            let start = Instant::now();
            db::write(&mut db).unwrap().commit().unwrap();
            longest = longest.max(start.elapsed());
            thread::sleep(Duration::from_millis(2));
        }
        longest
    });
    let row = runs::start(&world.db, &world.alex, "mbox", None, "").unwrap();
    let id = row.id;
    let take = runs::replies(&world.app, world.alex.id, Source::Mbox);
    let start = Instant::now();
    Run::new(&world.app, row, world.alex.clone(), None).work(|run| run.read_mbox(&path, take));
    let took = start.elapsed();
    done.store(true, Ordering::Relaxed);
    let run = ImportRun::get(&world.db, id).unwrap();
    assert_eq!((run.failure.as_str(), run.authenticated), ("", 200_000));
    let megabytes = fs::metadata(&path).unwrap().len() as f64 / 1e6;
    println!(
        "{megabytes:.0} MB in {took:.1?}: {:.0} messages and {:.0} MB per second; others waited at most {:.0?}",
        200_000.0 / took.as_secs_f64(),
        megabytes / took.as_secs_f64(),
        writer.join().unwrap(),
    );
    let start = Instant::now();
    assert_eq!(discovery::found(&world.db, world.alex.id).unwrap().len(), 3000);
    println!("the list of 3000 Organizations is read in {:.0?}", start.elapsed());
}
