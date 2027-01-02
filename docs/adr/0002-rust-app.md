# 2. An app in Rust, with a server mode

Date: 2027-01-01
Status: Accepted (by the human). Replaces [ADR 0001](0001-python-django-sqlite.md).

## Context

When this was decided, the Python build was complete, but it ran in Docker. Docker is the biggest hurdle for the people Unlist is for: a household, not an administrator. Unlist suits a desktop app well. It does not have to run all the time, because deadlines and re-checks can be caught up when it is opened, and it already hands letters to the Subject's own mail app.

The human chose: rewrite in Rust, harden it, an app first with a server mode in the same program, its own window, and no release of the Python build.

## Decision

- **One program in Rust.** Started without arguments it opens its own window; `unlist serve` runs it as a server.
- **The pages stay web pages**, served by the program to its own window over `127.0.0.1`, on a free port, with a key that only the window has. So the app and the server share every page.
- **The window uses the web view of the operating system** (`wry` and `tao`). On Windows (WebView2) and macOS (WebKit) that part is **not free software**. It comes with those systems and sends nothing to anybody for Unlist; on Linux it is WebKitGTK, which is free. The documentation says so, and server mode with a free browser avoids it.
- **SQLite stays**, with the tables of the Python build, which let the tests compare whole pages while both existed.
- **The Python build was the reference** until the Rust build gave the same deadlines, letters, Complaints, list merging and mail scanning, checked with recorded examples (commit 3bfeb6c). The Python code was then removed (commit 097a1ac). The examples stay in `tests/golden/` and now guard against changes nobody wanted.

## Consequences

- No Docker and no Python for most people. The container stays as one way to run the server.
- Mail parsing, IMAP, SMTP and TLS now come from libraries instead of a standard library, so there are more dependencies. `cargo deny` checks their licences and known holes on every push.
- The app is **not signed, for good** (decided by the human, 2027-01-01). Windows and macOS warn when it is first opened. The guide shows how to open it and how to check the checksum. Whoever does not want the warning runs the server, for example on a Linux machine, and opens it in any browser.
- **Updates:** a button "Look for updates" asks when somebody presses it, and never otherwise (decided by the human). It names the service it asks.
- Windows and Linux are tried first and most thoroughly, because the household uses them.
- Unlist only works while it is open. Whoever wants replies fetched at night, or wants to use it from a phone, runs the server.

## Hardening that comes with it (decided by agent)

- App: reachable from this computer only, no login page, a one-time key for the window.
- Server: the first account needs a key from the server's log; unknown host names are refused; changes are accepted only from Unlist's own pages; the password is stored with Argon2.
- Logins are kept in memory, so no copy of the data holds one.
- No `unsafe` code in Unlist itself. Uploads go to private files with a size limit. Nothing talks to the network while it holds the database.
