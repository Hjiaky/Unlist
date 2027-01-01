# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Recorded examples of build_message and mailto_link (unlist/cases/sending.py) for tests/outgoing.rs.

    UNLIST_TESTING=1 UNLIST_DATA_DIR=$(mktemp -d) UNLIST_KEY_FILE=$(mktemp -u) \
    PYTHONDONTWRITEBYTECODE=1 python tools/golden/outgoing.py

An example is the draft and what Python reads in the email it makes of it. With a folder as its
argument, the script instead reads emails the Rust build wrote there (`<number>.eml`, see
tests/outgoing.rs) and says where they differ.
"""

import email
import email.policy
import json
import os
import random
import sys
from datetime import UTC, datetime, timedelta
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "unlist.settings")

import django  # noqa: E402

django.setup()

from unlist.cases import sending  # noqa: E402

TARGET = ROOT / "tests/golden/outgoing.json"
rng = random.Random(2027)

NAMES = [
    "Alex Example",
    "Jürgen Öztürk-Weiß",
    'Ann "Annie" O\'Neil',
    "Example, Alex",
    "Alex (private) <x@example.com>",
    "back\\slash",
    "Dr. A. Example; x: y",
    "山田 太郎",
    "Zoë 🙂 " * 12 + "end",
    "An ASCII name that is much longer than one line of an email may be, so that it has to be folded somewhere",
    "A",
    "",
]
WORDS = (
    "Auskunft nach Art. 15 DSGVO Löschung meiner Daten Straße Größe Removal request under the GDPR [Ref U-7KQ3] "
    "a=b = =3D . .. \t 🙂 東京 café naïve x@example.com https://example.com/a?b=c&d=%20 + / % 100% \\ \" ' <b> §"
).split(" ")
LINES = [
    "",
    ".",
    "..",
    ".leading dot",
    "From the start of a line",
    "trailing space ",
    "trailing tab\t",
    "Grüße",
    "-- ",
    "x" * 76,
    "x" * 77,
    "x" * 78,
    "x" * 79,
    "ü" * 200,
    "y" * 998,
    "z" * 1500,
    "🙂" * 300,
    "=" * 90,
    " " * 85,
]
SUBJECTS = [
    "",
    "x" * 300,
    "ü" * 120,
    "Auskunft [Ref U-7KQ3]",
    "a  two  spaces",
    "a " * 60 + "b",
    "=20 not encoded",
]


def draft():
    day = datetime(2026, 1, 1, tzinfo=UTC) + timedelta(seconds=rng.randrange(3 * 365 * 86400))
    low = rng.choice([1, 5, 20])
    lines = [
        rng.choice(LINES) if rng.random() < 0.4 else " ".join(rng.choices(WORDS, k=rng.randint(1, 25)))
        for _ in range(rng.randint(0, 8))
    ]
    if rng.random() < 0.3:  # plain ASCII
        lines = [line.encode("ascii", "ignore").decode() for line in lines]
    subject = " ".join(rng.choices(WORDS, k=rng.randint(low, low + 5))).strip()
    return {
        "name": rng.choice(NAMES),
        "sender": rng.choice(["alex@example.org", "a.very.long+address@mail.subdomain.example.org", "o'x_y=z@e-x.de"]),
        "recipient": rng.choice(["privacy@acme.example", "datenschutz+1/2&3@bigshop.de", "a" * 64 + "@example.com"]),
        "subject_line": rng.choice(SUBJECTS) if rng.random() < 0.3 else subject,
        "body": rng.choice(["\n", "\n", "\r\n", "\r"]).join(lines) + rng.choice(["", "\n", "\n\n\n"]),
        "approved_at": day.strftime("%Y-%m-%dT%H:%M:%SZ"),
        "message_id": rng.choice(["", f"<{rng.getrandbits(64)}.1.{rng.getrandbits(64)}@example.org>"]),
    }


def read(raw):
    """What an email says, whatever bytes it says it with."""
    message = email.message_from_bytes(raw, policy=email.policy.default)
    assert not message.defects and message.get_content_type() == "text/plain", message.defects
    for line in raw.split(b"\r\n"):
        assert len(line) <= 998 and b"\r" not in line and b"\n" not in line, line
    (sender,) = message["From"].addresses
    (to,) = message["To"].addresses
    return {
        "from": [sender.display_name, sender.addr_spec],
        "to": to.addr_spec,
        "subject": str(message["Subject"]),
        "date": message["Date"].datetime.isoformat(),
        "message_id": str(message["Message-ID"] or ""),
        "body": message.get_content().replace("\r\n", "\n"),
        "unsent": message["X-Unsent"],
    }


def python(values):
    subject = SimpleNamespace(name=values["name"])
    made = SimpleNamespace(**values, case=SimpleNamespace(subject=subject))
    made.approved_at = datetime.fromisoformat(values["approved_at"])
    return read(sending.build_message(made).as_bytes(policy=email.policy.SMTP)), sending.mailto_link(made)


def record():
    examples = []
    for _ in range(350):
        values = draft()
        means, mailto = python(values)
        examples.append({"draft": values, "means": means, "mailto": mailto})
    text = json.dumps(examples, ensure_ascii=False, separators=(",", ":"))
    TARGET.write_text(text + "\n", encoding="utf-8")
    print(len(examples), "emails,", len(text.encode()), "bytes")


def compare(folder):
    examples = json.loads(TARGET.read_text(encoding="utf-8"))
    differ = 0
    for number, example in enumerate(examples):
        found = read((folder / f"{number}.eml").read_bytes())
        for field, wanted in example["means"].items():
            if found[field] != wanted:
                differ += 1
                print(number, field, repr(wanted)[:300], repr(found[field])[:300], sep="\n  ")
    print(len(examples), "emails compared,", differ, "differences")
    return bool(differ)


if __name__ == "__main__":
    sys.exit(compare(Path(sys.argv[1])) if sys.argv[1:] else record())
