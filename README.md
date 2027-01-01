# Unlist

Unlist helps a household find out which organizations hold their personal data, and ask them in writing to show it and delete it. You import old mail, Unlist finds the senders, drafts the requests, counts the deadlines and asks again later. It uses your own mail and your own rights under the GDPR and the UK GDPR. It is a free alternative to paid services such as DeleteMe and Incogni, and it runs on your own computer.

One person, the **Operator**, runs it for the people in the household, the **Subjects**, with their consent.

## What it stands for

- **Free software.** Unlist is AGPL-3.0-or-later, and everything it ships with carries a free licence. Online services that are not free software are optional, off by default, and marked as such.
- **Nothing leaves without approval.** Every email sent in a person's name waits for the Operator to approve it. Unlist reads, matches and counts days on its own, but it never sends by itself.
- **It contacts nobody unless you turn that on.** No telemetry, no account with anyone, no CDNs, no automatic list updates.
- **Import first.** You can use Unlist without giving it a mailbox password: export your mail to a file and import it. A live mailbox connection is an optional extra.

## Status

**Pre-release, and there is no release yet.** All features planned for the first release candidate exist, but no real household has used it for the four weeks the release needs. Expect rough edges, back up often, and read every draft before you approve it.

Unlist is not a law firm and does not give legal advice. See [what Unlist does and does not do](docs/guide/legal.md) ([auf Deutsch](docs/guide/de/rechtliches.md)).

## Install

Unlist can be used in two ways. Both keep data in the same format, and you can move from one to the other with a backup.

**As an app.** One program with its own window, for Windows, macOS and Linux. It works while it is open. Download it from the project's [releases page](https://github.com/Hjiaky/Unlist/releases) once the first release is out. It needs nothing else, with two exceptions: Windows needs Microsoft's WebView2 (part of Windows 11 and nearly all Windows 10), and Linux needs WebKitGTK. WebView2 on Windows and WebKit on macOS show the window and are not free software. The server with a free browser avoids them.

The app is not signed, and that will stay so. Windows and macOS warn when you open it the first time. [The install guide](docs/guide/install.md#open-it-the-first-time) says how to open it and how to check the download.

**As a server** for the household, in a container or with `unlist serve`. It runs all the time, and any browser in your home network opens it. With a container:

```sh
git clone https://github.com/Hjiaky/Unlist.git
cd Unlist
docker compose up -d --build
docker compose logs unlist
```

The log shows the address where you create the first account. Then open it in a browser. See [install](docs/guide/install.md#the-server) and [first run](docs/guide/first-run.md).

## Build it yourself

You need Rust (from <https://rustup.rs>; it fetches the right version by itself) and, on Linux, the WebKitGTK development files (Debian and Ubuntu: `sudo apt install libwebkit2gtk-4.1-dev`).

```sh
git clone https://github.com/Hjiaky/Unlist.git
cd Unlist
cargo build --release
```

The program is `target/release/unlist` (`unlist.exe` on Windows). `cargo build --release --no-default-features` builds the server only, without the window.

## The guide

| Page | What it covers |
|---|---|
| [Install and run](docs/guide/install.md) | The app and the server, where your data lives, updates, every setting |
| [First run](docs/guide/first-run.md) | From the first login to your first Case, replies, deadlines and complaints |
| [Live mailbox connection](docs/guide/live-connection.md) | Optional: read-only IMAP and sending through SMTP |
| [Optional language model](docs/guide/llm.md) | Optional: a local model for suggestions |
| [Connect an assistant](docs/guide/mcp.md) | Optional: an assistant reads Cases and prepares drafts over MCP; you approve |
| [Backup and restore](docs/guide/backup.md) | What a backup holds, how to restore, how to test it |
| [What Unlist does and does not do](docs/guide/legal.md) | The legal basis, its limits, and what data Unlist keeps |
| [Organization Lists](docs/guide/organization-lists.md) | Where the contact data comes from, and how to update or improve it |
| [Schnellstart](docs/guide/de/schnellstart.md), [Rechtliches](docs/guide/de/rechtliches.md) | The two most important pages in German. The app itself is in English and German and follows your browser |

The index is [docs/guide/README.md](docs/guide/README.md). For contributors: the specification is `docs/spec/v1.0.0-rc1.md`, the vocabulary is `GLOSSARY.md`, the principles are in `AGENTS.md`, and [how the code works](docs/agents/rust.md) is in `docs/agents/rust.md`.

## Licence

Unlist's own code is **AGPL-3.0-or-later** (see `LICENSE`). Third-party software and data, with their licences, are listed in `THIRD-PARTY-NOTICES.txt` and on the About page (the link at the foot of every page). If you change Unlist and let other people use your instance, the AGPL asks you to offer them your source: set `UNLIST_SOURCE_URL` (see [install](docs/guide/install.md#settings)).

## Reporting problems

Open an issue at <https://github.com/Hjiaky/Unlist/issues>. Unlist itself never depends on GitHub; that is only where the project talks.

**Do not put personal data in an issue.** No real names, addresses, case references or screenshots of replies. Describe what happened with made-up examples. If you think you found a security problem, say so in the issue without details and ask for a private way to send them.
