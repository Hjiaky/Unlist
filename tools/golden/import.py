# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Write tests/golden/import.json.gz: what Python's import found in random mailboxes.

Run from the repository root: ``python tools/golden/import.py`` (see docs/agents/rust.md);
``--households 200 --seed 7 --out /tmp/more.json.gz`` makes a larger comparison.

Each household has two Subjects and goes through steps, one after another: imports of whole mailboxes
(Latin-1 text, one character per byte), senders assigned or ignored, Organizations ignored, local
stubs made, and a list that learns about more Organizations. After each step stands what Python has
in its database, for src/mail/tests/recorded.rs.
"""

import argparse
import gzip
import hashlib
import json
import os
import random
import sys
import tempfile
from datetime import UTC
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
work = Path(tempfile.mkdtemp())
(work / "data").mkdir()
os.environ.update(
    UNLIST_TESTING="1",
    UNLIST_DATA_DIR=str(work / "data"),
    UNLIST_KEY_FILE=str(work / "key"),
    TZ="UTC",
    DJANGO_SETTINGS_MODULE="unlist.settings",
)
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT))

import django  # noqa: E402

django.setup()

from django.core.files.uploadedfile import SimpleUploadedFile  # noqa: E402
from django.core.management import call_command  # noqa: E402
from django.db import transaction  # noqa: E402

from unlist.mail import importer, scanner, services  # noqa: E402
from unlist.mail.models import Discovery, SeenMessage, UnassignedSender  # noqa: E402
from unlist.organizations import loading  # noqa: E402
from unlist.organizations import services as organization_services  # noqa: E402
from unlist.organizations.models import Organization  # noqa: E402
from unlist.organizations.tests.helpers import document, subscribed_list  # noqa: E402
from unlist.subjects.consent import record_consent  # noqa: E402
from unlist.subjects.models import Subject  # noqa: E402

# Rust keeps moments without their time zone, so a message without a Message-ID is known by its UTC time.
read_date = scanner._date
scanner._date = lambda message: (date := read_date(message)) and date.astimezone(UTC)

# Some are on the list from the start, some are added to it later, some are never known. Two are
# claimed by two Organizations, so they belong to none.
DOMAINS = [
    *["bigshop.de", "pay.example", "brand.example", "streamly.example", "shop.co.uk", "news.example"],
    *["tinystore.example", "clinic.example", "verein.example", "bücher.example", "club.example", "both.example"],
    *["twice.example", "late.example", "shop-a.myshopify.com", "shop-b.myshopify.com", "x.example", "y-z.example"],
]
SHARED = ["beehiiv.com", "gmail.com", "mailchimpapp.net", "github.io", "sendgrid.net", "substack.com"]
HOSTS = ["", "", "", "mail.", "news.", "a.b."]
LOCALS = ["info", "noreply", "newsletter", "rechnung", "security", "hello", "jana.meyer", "orders"]
NAMES = ["", "Big Shop", "Cool Podcast", '"Meyer, Jana"', "=?utf-8?q?B=C3=BCcher?=", "The Daily", "the daily"]
SUBJECTS = [
    *["Ihre Bestellung 1", "Your receipt", "Reset your password", "Newsletter", "Hello", "", "Re: Rechnung"],
    *["=?utf-8?q?Ihre_Bestellbest=C3=A4tigung?=", "Welcome", "Security alert", "Sale!", "Rechnung Nr. 4"],
]
ORDER = '<script type="application/ld+json">{"@type": "Order"}</script>'


def ascii_host(name):
    return name.encode("idna").decode()


def message(rng, number):
    """One message of an mbox file. Most are authenticated; some are broken, personal or spam."""
    shared = rng.random() < 0.25
    domain = ascii_host(rng.choice(SHARED if shared else DOMAINS))
    host = rng.choice(HOSTS) + domain
    day = f"{rng.randrange(1, 29):02} {rng.choice(['Jan', 'Mar', 'Oct'])} {rng.randrange(2019, 2026)}"
    sender = f"{rng.choice(NAMES)} <{rng.choice(LOCALS)}@{host}>"
    lines = [f"From x Wed Oct 01 09:00:{number % 60:02} 2025"]
    verdict = rng.choice(["dmarc=pass"] * 8 + [f"dkim=pass header.d={domain}", "dmarc=fail", "spf=pass"])
    if rng.random() < 0.97:
        lines.append(f"Authentication-Results: mx.example.org; {verdict} header.from={host}")
    if rng.random() < 0.98:
        lines.append(f"From: {sender}")
    lines.append(f"Subject: {rng.choice(SUBJECTS)}")
    if rng.random() < 0.95:
        lines.append(f"Date: {day} {rng.randrange(24):02}:00:00 {rng.choice(['+0000', '+0200', '-0500'])}")
    if rng.random() < 0.9:
        # Few numbers, so that the same message comes again in later mailboxes.
        lines.append(f"Message-ID: {rng.choice(['', ' '])}<{rng.choice('mM')}{rng.randrange(900)}@{domain}>")
    if rng.random() < 0.5:
        lines.append("List-Unsubscribe: <https://x.example/u>")
    if rng.random() < 0.03:
        lines.append("X-Gmail-Labels: " + rng.choice(["Spam", "Papierkorb,Inbox", "Inbox"]))
    order = rng.random() < 0.08
    lines.append(f"Content-Type: text/{'html' if order else 'plain'}; charset=utf-8")
    lines += ["", ORDER if order else f"Text {number}", rng.choice(["", ">From here", "\xe4\xff"]), ""]
    return rng.choice(["\n", "\n", "\n", "\r\n"]).join(lines) + "\n"


def state():
    """Everything the import wrote, in an order that both builds have."""

    def when(moment):
        return moment and moment.strftime("%Y-%m-%dT%H:%M:%SZ")

    discoveries = [
        [d.subject.name, d.organization.slug, when(d.first_seen), when(d.last_seen), d.email_count, d.evidence]
        + [d.strongest_subject, d.status]
        for d in Discovery.objects.select_related("subject", "organization")
    ]
    senders = [
        [
            s.subject.name,
            s.domain,
            s.display_name,
            int(s.ambiguous),
            when(s.first_seen),
            when(s.last_seen),
            s.email_count,
        ]
        + [s.evidence, s.strongest_subject, s.status, s.organization.slug if s.organization else None]
        for s in UnassignedSender.objects.select_related("subject", "organization")
    ]
    digests = sorted(SeenMessage.objects.values_list("subject__name", "digest"))
    return {
        "discoveries": sorted(discoveries, key=lambda row: row[:2]),
        "senders": sorted(senders, key=lambda row: row[:3]),
        "digests": [len(digests), hashlib.sha256(json.dumps(digests, separators=(",", ":")).encode()).hexdigest()],
    }


def record(slug, *domains):
    return {"slug": slug, "name": slug.title(), "domains": list(domains)}


RECORDS = [
    record("bigshop", "bigshop.de"),
    record("payco", "pay.example"),
    record("brand", "brand.example", "news.brand.example"),
    record("streamly", "streamly.example"),
    record("uk", "shop.co.uk"),
    record("news", "news.example", "shop-a.myshopify.com"),
    record("one", "both.example", "one.example"),
    record("two", "both.example", "two.example"),
    record("three", "twice.example", "one.example", "two.example"),
]
LATER = [record("late", "late.example"), record("club", "club.example"), record("verein", "verein.example")]


def household(rng, steps):
    organization_list = subscribed_list()
    known = list(RECORDS)
    loading.apply_list_document(organization_list, document(known))
    loading.recompute()
    subjects = []
    for name in ("Alex", "Blake"):
        subject = Subject.objects.create(name=name, country="DE")
        subject.mailboxes.create(email=f"{name.lower()}@own.example")
        record_consent(subject, "subject")
        subjects.append(subject)

    done = []
    for number in range(steps):
        step = {"do": "import"}
        senders = list(UnassignedSender.objects.order_by("subject__name", "domain", "display_name"))
        found = list(Discovery.objects.order_by("subject__name", "organization__slug"))
        if number and rng.random() < 0.55:
            step["do"] = rng.choice(["assign"] * 3 + ["sender", "sender", "discovery", "stub", "list"])
        if step["do"] in ("assign", "sender") and senders:
            sender = rng.choice(senders)
            step.update(subject=sender.subject.name, domain=sender.domain, name=sender.display_name)
            if step["do"] == "assign":
                slugs = list(
                    Organization.objects.filter(obsolete=False).order_by("slug").values_list("slug", flat=True)
                )
                step["slug"] = rng.choice(slugs)
                try:
                    services.assign_sender(sender, Organization.objects.get(slug=step["slug"]))
                    step["refused"] = False
                except services.AssignError:
                    step["refused"] = True
            elif sender.status != "assigned":
                step["ignored"] = rng.random() < 0.7
                (services.ignore_sender if step["ignored"] else services.unignore_sender)(sender)
            else:
                continue
        elif step["do"] == "discovery" and found:
            discovery = rng.choice(found)
            ignored = rng.random() < 0.7
            step.update(subject=discovery.subject.name, slug=discovery.organization.slug, ignored=ignored)
            (services.ignore if ignored else services.unignore)(discovery)
        elif step["do"] == "stub":
            step["domain"] = ascii_host(rng.choice(DOMAINS + SHARED))
            try:
                step["slug"] = organization_services.create_stub(step["domain"]).slug
            except ValueError:
                step["slug"] = None
        elif step["do"] == "list" and len(known) < len(RECORDS) + len(LATER):
            known.append(LATER[len(known) - len(RECORDS)])
            step["records"] = known[:]
            loading.apply_list_document(organization_list, document(known))
            loading.recompute()
        else:
            subject = rng.choice(subjects)
            text = "".join(message(rng, n) for n in range(rng.randrange(20, 301)))
            upload = SimpleUploadedFile("mail.mbox", text.encode("latin-1"))
            run = importer.import_mbox(subject, upload, background=False)
            assert not run.failure, run.failure
            counts = {name: getattr(run, name) for name in importer.COUNT_FIELDS}
            step = {"do": "import", "subject": subject.name, "mbox": text, "counts": counts}
        done.append({**step, "then": state()})
    return done


class Undo(Exception):
    pass


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--households", type=int, default=9)
    parser.add_argument("--steps", type=int, default=26)
    parser.add_argument("--seed", type=int, default=12)
    parser.add_argument("--out", default=ROOT / "tests/golden/import.json.gz")
    options = parser.parse_args()
    call_command("migrate", verbosity=0)
    Organization.objects.all().delete()
    rng = random.Random(options.seed)
    households = []
    for _ in range(options.households):
        try:
            with transaction.atomic():
                households.append(household(rng, options.steps))
                raise Undo  # the next one starts empty again
        except Undo:
            pass
    steps = [step for household in households for step in household]
    imports = [step for step in steps if step["do"] == "import"]
    data = json.dumps({"records": RECORDS, "households": households}, ensure_ascii=False, separators=(",", ":"))
    with open(options.out, "wb") as raw, gzip.GzipFile("", "wb", 9, raw, 0) as out:  # the same bytes every time
        out.write(data.encode())
    print(
        f"{len(steps)} steps, {len(imports)} of them imports with {sum(s['counts']['total'] for s in imports)} messages"
    )


main()
