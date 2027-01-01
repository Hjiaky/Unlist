# Moving Unlist from Python to Rust

Why: `docs/adr/0002-rust-app.md`. The Python code in `unlist/` is the reference for what Unlist does. The Rust code in `src/` must do the same, unless a difference is listed below.

## How to move a module

1. Read the Python module, its tests, and who calls it.
2. Write recorded examples: a small Python script `tools/golden/<module>.py` that calls the Python code with many inputs and writes `tests/golden/<module>.json` (input and output). Take the inputs from the Python tests, and add random ones with a fixed seed. Aim for what could go wrong: empty, leap days, umlauts, broken mail. Keep the file under 2 MB.
3. Write the Rust module and `tests/<module>.rs`, which runs every recorded example.
4. Port the Python tests that say something the examples do not (rules about the database, errors, hostile input). Do not port tests that only repeat an example.

Run Python with a virtual environment of your own that has `requirements.txt`, and `UNLIST_TESTING=1 UNLIST_DATA_DIR=<temporary folder> UNLIST_KEY_FILE=<temporary file> PYTHONDONTWRITEBYTECODE=1`.

## Rules

- **Less code.** Leave out what nothing uses. No traits with one implementation, no options, no wrappers. Plain functions and the structs of `src/model.rs`.
- **Texts:** the English sentence exactly as in Python, because it is the key to the German in the `.po` files: `tr("…")`, `tr_fmt("… {name} …", &[("name", &value)])`, `trc(context, …)` for `pgettext`, `trn` for `ngettext`, `Text::new("… {day} …").with("day", day)` for what is stored in a Case's history. A new sentence needs its German in `i18n/de.po`; the `.po` files in `unlist/` belong to the Python build and stay as they are.
- **Dates:** `jiff::civil::Date` for days, `jiff::Timestamp` for moments, `i18n::today()`, `i18n::show`.
- **Database:** `model::Record` to read, plain SQL to write. Whatever reads and then writes runs inside `db::write`, which holds the lock. Functions take `&Connection` (a transaction is one too). Never talk to the network, a language model or a slow file inside a transaction.
- **Errors:** what the reader can act on is a sentence from `tr`; everything else is an error that is logged. No `unwrap` outside tests, no `unsafe`, no panic on input from outside. Slicing text from outside by bytes can panic: use `get`, `chars` or `split`.
- **Input from strangers** (mail, lists, web pages, model answers) has a limit in size and in nesting, and no step that takes quadratic time.
- **Dependencies:** only what is in `Cargo.toml`. If you need another one, say why in your report; it needs a licence that `deny.toml` allows.
- Comments say why, in plain English, as in the Python code. Keep the legal sources next to the rules they explain.
- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test` must pass.

## Comparing whole pages

`tests/pages.rs` opens the recorded household (`tests/golden/household.sqlite3`) and compares what a person sees on every page with the Python build, in English and German. A difference on purpose goes into `DIFFERENT` or `on_purpose()` with its reason. After a change of `Cargo.lock`, run `tools/notices.sh`.

## Where things are

`i18n` texts, languages, dates · `model` the tables · `db` opening and transactions · `lifecycle` the rules of a Case · `web/` requests, sessions, forms, pages · `templates/` the pages (minijinja) · `mail/` imports, live scans and what they found · `background` the thread that wakes every minute · `window` the app's window · `mcp/` the assistant connection (`unlist mcp`); what it may do is decided in `mcp/tools.rs`, and `tests/mcp.rs` lists every function it may use.

## Changing a rule on purpose

At commit 3bfeb6c the Rust build did everything the Python build did, and the recorded examples proved it. From then on the Rust build leads, and the examples guard against changes nobody wanted. After a rule was changed on purpose, `UNLIST_RECORD=1 cargo test --test cases_stories --test replies_stories --test lifecycle --test deadlines --test pages -- --nocapture` records them again and says what changed. Look at some of them: they must be the ones the new rule is about.

## Differences on purpose

- Times are stored as `2027-01-01T12:00:00Z`; Python wrote `2027-01-01 12:00:00`.
- Logins are in memory. The server's first account needs the key from its log.
- From the last review of the Python code: a reply that could not be stored is fetched again at the next scan; the language model is asked once and never inside a transaction; message numbers are asked for in ranges, so very large mailboxes work; there is one process, so an import cannot be left behind by a dead one; every text of a Case's history is stored with its values.
- Letters: a missing value is an error the Operator sees, never a letter with a gap. An Operator's own version of a letter may use only `if`, `for` and comments, and has a size limit (`letters/README.md`).
- Lists and the breach catalogue: addresses with control characters are refused, dates must be `YYYY-MM-DD`, and there are limits on the number and size of records. An impossible date in the breach catalogue leaves the date empty instead of failing.
- Backups of the Python build are refused. It was never released.
- Mail servers: headers are fetched by ranges of message numbers, and every line, answer, message and wait has a limit. The computer's name is no longer told to the mail server. After the text of an email was handed over, an answer that makes no sense counts as "nobody knows", never as "not sent".
- The footer's source link names the version as Rust writes it (`v1.0.0-beta.1`), so the release tag must be called that.
- Reading mail: letters without a stated charset are UTF-8, else Latin-1, also in names; charset names mean what browsers mean by them; damaged parts are read as far as possible; attached messages keep their original bytes. Whether a sender is real is never judged more trusting than before. `FilePart.name` is what the sender wrote: clean it with `storage::safe_name` before it becomes a file.
- Steps of a Case: an approval always names the text that was on screen, and is on the disk for certain before the email leaves, so that a power cut cannot lead to a second email. If the result of sending cannot be stored, or the sender crashes, the Operator is asked to look. A "being sent" draft cannot be discarded. Control characters are taken out of subject lines, reasons and names.
- Language model: a remote one needs https; the stored API key is never sent to another address than the one it was entered for; "Find privacy contact" connects only to the public address it checked, and uses no proxy; names are also found when their umlauts are written in two parts.
- Case pages: an answer and its file are recorded together or not at all; after a bounce, a new address is kept only if the email could be prepared again; one failing draft does not stop the others of a batch.
- Replies: a message is taken in completely or not at all, and the live scan comes back to one that could not be stored. Files count for the suggestion from the start. Dismissing also removes the suggestion, because it quotes the text. A note is kept also without an outcome. Ordinary bounces are seen by the live scan, which the Python build missed.
- Mail import: every import and scan runs on a thread, also in tests of the pages. What was interrupted is marked and cleaned up at the next start, not after a day. A reply that could not be stored is said, and fetched again. Scheduled re-scans each have a thread, so a slow server holds nothing up. A Message-ID of `<>` counts as none. A sender whose domain became a shared one, or stopped being one, no longer makes the import fail. Settings changed during a scan get no message numbers of the old mailbox.
- Complaints: the letter to the Organization under UK law exists only while that step is offered (Python writes one for any Case, also for a request under EU law). Neither it nor the evidence can be downloaded while a reply waits to be read. A step of a Complaint cannot be dated before the Complaint was drafted. The evidence of a lodged Complaint stays as it was lodged. How a letter went ("Web form") is named in the Complaint's language, not the reader's.
- Assistant connection: each call opens the database, works in one transaction (the reading tools cannot write at all), and closes it, so it can run beside the app, an update and a restore. It takes no lock, never makes or migrates a database, and says so when there is none or it is of another version. Capital umlauts in a Subject's name are the same letters. A search whose rows were cut always says that there are more. Characters that show nothing (variation selectors, fillers) are left out of names; Python kept them. Nesting deeper than 128, half a character pair (`\ud800`) and numbers beyond 64 bits are refused. Nothing in the library may print to standard output (a clippy rule in `lib.rs`), because the protocol runs there.

Changed after the comparison, because the rule was wrong in Python too:

- While a Case is paused, a further question and an extension notice can be recorded.
- An answer can be recorded while a Removal Request still waits; the draft is dropped, as other drafts are.
- An extension recorded after a later one is judged by its own day.
- A dropped draft that may have left stays in the history.
- An email that left after all no longer changes an old "Stopped" event.
- Only its headers make a message an automatic reply, not a word like "holiday" in the subject line.
- The names of Belgian and Swiss holidays have their bracket in the right place.
- A Complaint and the UK letter claim nothing that the history does not show (`tests/complaints.rs`, "Each of these sentences was untrue once"). Left out: that the Organization "has not replied", gave no legal reason or gave no reasons for an extension; that its answers are attached; how many days a reminder gave and what a pushback offered (the Operator can edit both); where the Organization sits (the lists only know where it is relevant); that the period is paused; the day it ended, if a letter went by post. Said otherwise: email headers only for what Unlist sent itself; a stored file by what it was recorded with; an answer by the day it arrived; letters that crossed in the order of their days; infringements as the Subject's view. New: a referral to a portal is in the timeline, a child's parent is named in both letters (or a place is left for the name), and the page lists what to check before sending (`complaints::checks`).

## Security

`tests/security.rs` holds the attacks of the review of 2027-01-01; none of them may work again. What they led to:

- A restored database must have exactly the schema of this version, and the language model and scheduled re-scans are off after a restore.
- `X-Forwarded-For` is believed only from this machine or from `UNLIST_PROXY`. With `UNLIST_PUBLIC_ORIGIN` and no `UNLIST_PROXY`, the server listens on 127.0.0.1 only. IPv6 addresses are counted by /64.
- The server runs on hyper directly, because axum sets no limits: 20 seconds for the headers, 30 for each piece of a form, 400 connections, 50 from one address. One password is checked at a time.
- A list may redirect only to a public server, never from https to http, and a redirected Organization with another contact waits for review.
- A stored app password opens only for the servers it was entered for.
- A translation may not contain a placeholder that was not in the letter, and names of files show no invisible characters.

## The assistant connection on Windows

A release build there has no console (`windows_subsystem = "windows"`). By the documentation this does not matter for `unlist mcp`, but nobody has tried it on Windows yet:

- The program that starts it hands over its pipes in [STARTUPINFO](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/ns-processthreadsapi-startupinfow) (`STARTF_USESTDHANDLES`), whatever the subsystem.
- [GetStdHandle](https://learn.microsoft.com/en-us/windows/console/getstdhandle) returns what was handed over. It is NULL only for a program that was given nothing, and the page names `/SUBSYSTEM:WINDOWS` programs that use standard handles.
- Rust's standard library asks GetStdHandle at each use, reads and writes a pipe as a file, and treats a missing handle as empty input (`library/std/src/sys/stdio/windows.rs`).
