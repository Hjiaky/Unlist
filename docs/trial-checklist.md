# Household trial checklist (before v1.0.0-rc1)

The release candidate is tagged only after one real household has used a pre-release on real mailboxes for at least four weeks, sending real requests (spec section 17, item 6). This page lists what the trial should cover and what to record. File every problem as a GitHub issue, or fix it, before the tag.

Tracked in https://github.com/Hjiaky/Unlist/issues/58; the open mailbox questions are https://github.com/Hjiaky/Unlist/issues/25.

Try **Windows and Linux first and most thoroughly**: the household uses them.

## Before you start

- [ ] **Windows:** install the app by following `docs/guide/install.md` exactly: checksum, "Windows protected your PC", first window. Note every step that was unclear or wrong.
- [ ] **Linux:** the same with the `.deb` (or the `.tar.gz`), and, if the household uses a server, with the container and one other device in the home network.
- [ ] Check that the language is right, that downloads land in the Downloads folder, and that links and `mailto:` open outside the window.
- [ ] Open `unlist.log` in the data folder: note anything in it.
- [ ] macOS, if anyone has one: "Open Anyway", first window.
- [ ] Copy the key somewhere safe (`docs/guide/install.md`, "Where your data is").
- [ ] Take a backup right away and restore it into a throwaway second data folder (`docs/guide/backup.md`, "Test a restore").
- [ ] If a server is used later: move from the app to the server with a backup, as the guide says.
- [ ] Press "Look for updates" once and note what it says.

## Week 1: import and discovery

- [ ] **Google Takeout** (issue #25, point 1): export Mail only, as mbox, and import it. Record whether it is one file or several, its size, how long the import took, and whether anything looked wrong.
- [ ] **Another provider's export**, if anyone in the household uses one (GMX, WEB.DE, Posteo, Thunderbird's local folders exported as mbox...).
- [ ] **Discovery quality** (issue #25, point 5): go through the discovery list per Subject.
  - Note Organizations that are clearly wrong: misgraded evidence, newsletters shown as accounts, personal contacts that slipped through.
  - Note obvious ones that are missing.
  - Count how many messages had order markup, using the evidence kind "order markup".
- [ ] **Unassigned senders:** assign a few; check that a re-import keeps the assignments and the ignores.
- [ ] **Optional live connection** (issue #25, points 2 to 4): connect one Gmail mailbox with an app password.
  - Check mail stays unread and a scan finishes.
  - Note what Unlist shows for `\All` / All Mail.
  - If anyone has Outlook.com, try an app password and record what happens.

## Weeks 1 to 2: requests

- [ ] Open Cases for 10 to 20 Organizations, including at least two Brokers.
- [ ] Read every draft before approving it. Note wording that is wrong, unclear or too long, in English and German, and any Organization that got the wrong language.
- [ ] Send in import-only mode (`.eml` or `mailto:`), and in live mode if connected. Check that the reference code arrives in the subject line, and that From is the Subject's own address.
- [ ] Check the computed deadlines against a calendar, especially around public holidays.

## Weeks 2 to 4: answers

- [ ] Feed replies in by re-importing, uploading `.eml` files or a live scan. Note every mis-match and every wrong suggested outcome.
- [ ] Note how each Organization answered: data sent, nothing held, ID demanded, portal only, refused, silence.
- [ ] Use at least one reminder, and if it comes to it, look at (do not necessarily lodge) one Complaint draft and its evidence bundle.
- [ ] If an ID document is demanded, walk the pushback. Check that no ID document ends up in Unlist.
- [ ] **Optional assistant** (`docs/guide/mcp.md`): connect one, ask what is overdue and let it prepare a reminder. Note whether the steps worked as written, and anything it misunderstood.
- [ ] Look at the statistics and the breach list. Note anything confusing.

## Legal and data checks before the tag

These are open from the build and need a human eye. Each is listed on its GitHub ticket.

- [ ] **Holiday data** in `assets/holidays.json`: compared in December 2026 with the independent Python `holidays` package for all 17 countries, 2024 to 2040, and no entry was wrong or missing. Left to check at the source: the days that only count for legal time limits, which that package does not know (NL 5 May every year; SE Midsummer, Christmas and New Year's Eve).
- [ ] **Deadline rules marked uncertain** in #42: the late UK ID request, the UK day-of-receipt count, the EU pause and the extension cut-off.
- [ ] **Template legal statements** in `letters/LEGAL-CHECK.md`. The GDPR, UK GDPR, DPA 2018 and EDPB references were compared with EUR-Lex, legislation.gov.uk and the Guidelines in December 2026. Left: the ICO quote in the UK ID pushback and the ICO form link (its site refuses automated reading), and the official German text of the EDPB Guidelines.
- [ ] **Licence of the template texts:** CC0, decided by agent in #43; confirm.
- [ ] **Which law applies:** requests use UK law when the Organization is relevant only in the UK, or when the Subject lives in the UK and the Organization is relevant there or everywhere; the s.164A step and the Information Commission follow from that (#58); confirm.
- [ ] **Organization List:** decide the 7 borderline Brokers, and confirm the `[S]` contacts (#41).
- [ ] **Mail provider presets**, all marked unverified, in `assets/mail-providers.json` (#48).
- [ ] A native German speaker proofreads `docs/guide/de/` and the German templates.

## Then

- [ ] Fix or file everything found.
- [ ] Set the version to `1.0.0-rc.1` in `Cargo.toml` (and `compose.yaml`).
- [ ] Push the tag `v1.0.0-rc.1`; the tag must match the version exactly. The release workflow builds the downloads, publishes the container image, and leaves the release as a draft.
- [ ] Look at the draft, try its downloads, then publish it.
