#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
# Writes THIRD-PARTY-NOTICES-RUST.txt from the crates in Cargo.lock and their own licence files.
# Run it whenever Cargo.lock changes; tests/notices.rs fails until you do. Needs cargo and python3.
set -eu
cd "$(dirname "$0")/.."
cargo metadata --format-version 1 --locked | python3 -I -c '
import json, pathlib, re, sys

FILES = re.compile(r"(?i)^(licen[cs]e|copying|copyright|notice|unlicense)")
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction, including
without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the
following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial
portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT
LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO
EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
USE OR OTHER DEALINGS IN THE SOFTWARE."""
mpl = pathlib.Path("unlist/mail/data/LICENSE.MPL-2.0").read_text(encoding="utf-8")

crates, texts = [], {}
for package in sorted(json.load(sys.stdin)["packages"], key=lambda p: (p["name"], p["version"])):
    if package["name"] == "unlist":
        continue
    name = f"{package['\''name'\'']} {package['\''version'\'']}"
    licence = package["license"] or "see the text below"
    crates.append(f"- {name} ({licence})")
    folder = pathlib.Path(package["manifest_path"]).parent
    found = [path for path in sorted(folder.iterdir()) if path.is_file() and FILES.match(path.name)]
    for path in found:
        texts.setdefault(path.read_text(encoding="utf-8", errors="replace").strip(), []).append(f"{name}: {path.name}")
    if not found:
        who = ", ".join(package["authors"]) or "the authors"
        standard = mpl if licence == "MPL-2.0" else MIT
        assert licence == "MPL-2.0" or "MIT" in licence, f"{name}: no licence file and no standard text for {licence}"
        note = f"{name} ships no licence file. Copyright (c) {who}, {package['\''repository'\'']}\n\n{standard.strip()}"
        texts.setdefault(note, []).append(f"{name}: standard text of its licence")

data = pathlib.Path("THIRD-PARTY-NOTICES").read_text(encoding="utf-8")
data = data[data.index("=== Public Suffix List") :].strip()
out = [
    "Third-party software and data in Unlist",
    "Written by tools/notices.sh. Do not edit.",
    "",
    "Also part of the program: the Rust standard library (MIT OR Apache-2.0, https://www.rust-lang.org)",
    "and SQLite (public domain, https://sqlite.org), which libsqlite3-sys builds in.",
    "",
    "=== Data ===",
    "",
    data,
    "",
    "--- The Mozilla Public License 2.0 of the Public Suffix List ---",
    "",
    mpl.strip(),
    "",
    "=== Crates ===",
    "",
    *crates,
    "",
    "=== Their licence files, each text once ===",
]
for text, users in texts.items():
    out += ["", "-" * 70, *users, "-" * 70, "", text]
pathlib.Path("THIRD-PARTY-NOTICES-RUST.txt").write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
print(len(crates), "crates,", len(texts), "texts")
'
