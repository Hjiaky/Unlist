# How the code works and is changed

Read `AGENTS.md`, `GLOSSARY.md` and the spec (`docs/spec/v1.0.0-rc1.md`) first. Why Rust: `docs/adr/0002-rust-app.md`.

## Where things are

| Path | What it holds |
|---|---|
| `src/main.rs` | the commands: app, `serve`, `backup`, `restore`, `password`, `mcp` |
| `src/window.rs` | the app's window (feature `window`; without it the server alone is built) |
| `src/web/`, `templates/`, `static/` | requests, sessions, forms, pages (minijinja), styles and the one script |
| `src/paths.rs`, `log.rs`, `files.rs` | where data, key and log are; private files |
| `src/db.rs`, `schema.sql`, `model.rs` | the database and its tables. A new version adds a step to `STEPS`, never changes one |
| `src/lifecycle.rs`, `cases/`, `deadlines.rs`, `replies.rs`, `complaints/` | the rules of a Case |
| `src/mail/`, `mbox.rs`, `scanner.rs`, `imap`, `smtp` | imports, live scans, sending |
| `src/organizations/` | Organization Lists: loading, merging, overrides |
| `src/background.rs` | the thread that wakes every minute; it never sends |
| `src/mcp/` | `unlist mcp`. What it may do is decided in `mcp/tools.rs`; `tests/mcp.rs` lists every function it may use |
| `src/backup.rs`, `secrets.rs`, `updates.rs` | backup and restore, stored passwords, the update button |
| `letters/`, `assets/` | letter templates and bundled data, each with its licence |
| `packaging/`, `Dockerfile`, `.github/workflows/` | the downloads and the container |

## Rules

- Every source file starts with the SPDX line `AGPL-3.0-or-later` and the copyright line.
- **Less code.** Leave out what nothing uses. No traits with one implementation, no options, no wrappers. Plain functions and the structs of `src/model.rs`.
- Use the words of `GLOSSARY.md` in names. Never `user` for a Subject, `company` for an Organization, `opt-out` for a Removal Request.
- **Dates:** `jiff::civil::Date` for days, `jiff::Timestamp` for moments, `i18n::today()`, `i18n::show`.
- **Database:** `model::Record` to read, plain SQL to write. Whatever reads and then writes runs inside `db::write`, which holds the lock. Functions take `&Connection` (a transaction is one too). Never talk to the network, a language model or a slow file inside a transaction.
- **Errors:** what the reader can act on is a sentence from `tr`; everything else is an error that is logged (`log!`). No `unwrap` outside tests, no `unsafe`, no panic on input from outside. Slicing text from outside by bytes can panic: use `get`, `chars` or `split`.
- **Input from strangers** (mail, lists, web pages, model answers) has a limit in size and in nesting, and no step that takes quadratic time.
- Nothing in the library prints to standard output: `unlist mcp` speaks its protocol there.
- Nothing contacts another host unless the Operator pressed a button or switched it on. Tests do not touch the network.
- **Dependencies:** a new one needs a reason and a licence that `deny.toml` allows. After a change of `Cargo.lock`, run `tools/notices.sh`.
- Comments say why, in plain English. Keep the legal sources next to the rules they explain.

## Pages

- Pages extend `unlist/base.html` (with sidebar) or `unlist/base_narrow.html`. Mark Brokers with `unlist/_broker.html`.
- No inline `<script>` or `style=""`: the Content-Security-Policy forbids them. A page works without JavaScript. Another script needs a row in the table on the About page.
- On a phone, tables become cards: `class="table stack"`, the name in the first cell, a `data-label` on the others.

## Two languages

English is what the code says; the German is in `i18n/de.po`. The language follows the browser; there is no setting.

- Templates: `t("…")`, `tc(context, "…")`, `tn(one, many, n)`. Rust: `tr`, `tr_fmt("… {name} …", &[("name", &value)])`, `trc`, `trn`. What is stored in a Case's history: `Text::new("… {day} …").with("day", day)`.
- Keep whole sentences together, with their tags: German word order differs, so never join a sentence from pieces.
- A new sentence needs its German in `i18n/de.po`; `tests/german.rs` fails otherwise.
- Not translated: letters and Complaints (they have their own language), names, code, log lines, commands, the assistant connection, and what lists or Organizations wrote. Where a page shows English on purpose, set `translate="no" lang="en"`.
- German: the words of the table in `GLOSSARY.md`, "Sie", short sentences, no exclamation marks. Say what the English says about sending, approving and deleting. `{name}` cannot be inflected, so write around it.

Letter templates: `letters/README.md`.

## Checks

`cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, `cargo build --locked --no-default-features` and `cargo deny check` must pass (CI runs them). Building the window on Linux needs `libwebkit2gtk-4.1-dev`.

After changing pages, `cargo build && node tools/walk.mjs` walks through the first run in a browser (needs Playwright).

To try the program without touching real data, set `UNLIST_DATA_DIR`, `UNLIST_KEY_FILE` and `UNLIST_PORT`.

### Recorded examples

`tests/golden/` holds what the earlier Python build answered, and the tests compare with it (`tests/golden/README.md`). `tests/pages.rs` compares every page of a recorded household, in both languages; a difference on purpose goes into `DIFFERENT` or `on_purpose()` with its reason.

After a rule was changed on purpose, record again with `UNLIST_RECORD=1 cargo test --test cases_stories --test replies_stories --test lifecycle --test deadlines --test pages -- --nocapture`. Read what changed: it must be what the new rule is about.

## Where behaviour differs from the Python build

Only what a later reader might take for a mistake in the recorded examples:

- Backups of the Python build are refused. It was never released.
- A missing value in a letter is an error the Operator sees, never a letter with a gap.
- An approval names the text that was on screen and is stored before the email leaves, so that a power cut cannot lead to a second email.
- A mail answer that makes no sense after the text was handed over counts as "nobody knows", never "not sent".
- A reply is taken in completely or not at all. Ordinary bounces are seen by the live scan too.
- A remote language model needs https, and a stored API key is never sent to another address than the one it was entered for.
- A UK letter to the Organization before a Complaint exists only while that step is offered.
- While a Case is paused, a further question and an extension notice can be recorded; an answer can be recorded while a Removal Request still waits.
- Only its headers make a message an automatic reply, not a word in the subject line.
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

## Commits

One commit per ticket (or a few), the message starting with the ticket's title and naming its number, ending with the attribution lines the session asks for.
