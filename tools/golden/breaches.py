# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Record what the Python breach code does, for tests/breaches.rs.

Run from the repository root with UNLIST_TESTING=1, UNLIST_DATA_DIR, UNLIST_KEY_FILE and
PYTHONDONTWRITEBYTECODE=1 set.
"""

import datetime
import hashlib
import json
import os
import random
import re
import sys
from pathlib import Path

sys.path.insert(0, os.getcwd())
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "unlist.settings")
import django

django.setup()

from django.core.management import call_command

from unlist.breaches import catalogue, matching
from unlist.breaches.models import Breach, BreachAssignment
from unlist.mail.models import Discovery
from unlist.organizations import loading
from unlist.organizations.models import Organization
from unlist.subjects.models import Subject

call_command("migrate", verbosity=0)
rng = random.Random(20270101)
out = {}
UTC = datetime.UTC


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def digest(value):
    return hashlib.sha256(canonical(value).encode()).hexdigest()[:12]


def stamp(value):
    return value and value.astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")


def fields_of(values):
    return {
        **values,
        "breach_date": values["breach_date"] and values["breach_date"].isoformat(),
        "added_date": stamp(values["added_date"]),
    }


# --- one record ----------------------------------------------------------------------------------

ODD = [
    None, True, False, 0, 3, "", " ", "x", " Shop.Example ", "ÄÖÜ.Example", "é" * 600, "2020-02-29", "nope",
    "2021-01-02T03:04:05Z", "2021-01-02T03:04:05+02:00", "2021-01-02T03:04:05", [], ["a", 1, None, "b"], {},
]
KEYS = ["Name", "Title", "Domain", "BreachDate", "AddedDate", "DataClasses", "IsVerified", "IsSpamList",
        "IsMalware", "IsFabricated", "IsSensitive", "Attribution", "Description"]
records = [None, 3, "x", [], {}]
for _ in range(400):
    record = {"Name": rng.choice(["Acme", "Über Shop", "n" * 400])} if rng.random() < 0.9 else {}
    for key in rng.sample(KEYS, rng.randint(0, 6)):
        record[key] = rng.choice(ODD)
    records.append(record)
out["records"] = []
for record in records:
    values = catalogue._fields(record)
    out["records"].append({"record": record, "fields": values and fields_of(values)})

# --- plain text ------------------------------------------------------------------------------------

HTML = [
    "", "plain", "a <b>b</b> c", "<a href='https://evil.example/?a=1&b=2'>breach</a> &amp; more.",
    '<a href="x>y" target=_blank>t</a>', "1 < 2 > 0", "&lt;script&gt;", "&quot;q&quot; &#39;s&#x27; &nbsp;&ndash;",
    "&hellip;&rsquo;&euro;", "R&D and a & b", "<!-- c -->after", "line<br/>break", "&unknown; &;",
]
out["plain"] = [[html, Breach(description=html).plain_description] for html in HTML]

# --- timing ------------------------------------------------------------------------------------------


def day():
    return datetime.date(2019, 12, 28) + datetime.timedelta(days=rng.randrange(8))


def moment():
    if rng.random() < 0.2:
        return None
    return datetime.datetime.combine(day(), datetime.time(rng.choice([0, 12, 23]), 59), UTC)


timings = []
for _ in range(300):
    breach_date, first, last = day() if rng.random() < 0.85 else None, moment(), moment()
    timings.append(
        [breach_date and breach_date.isoformat(), stamp(first), stamp(last), matching.timing(breach_date, first, last)]
    )
out["timing"] = timings

# --- the bundled catalogue against the bundled lists ------------------------------------------------

loading.load_bundled_lists()
catalogue.load_bundled()
rows, plain, owners = {}, {}, {}
for breach in Breach.objects.order_by("name"):
    values = {f.attname: getattr(breach, f.attname) for f in Breach._meta.fields if f.name != "id"}
    rows[breach.name] = digest(fields_of(values))
    # Django's strip_tags adds a ";" to a bare "AT&T" in the text; Rust does not (a difference on purpose).
    plain[breach.name] = re.sub(r"&(T|Clients|W|B);", r"&\1", breach.plain_description)
    organization = matching.organization_for(breach)
    if organization:
        owners[breach.name] = organization.slug
out["breaches"] = {"count": len(rows), "rows": digest(rows), "plain": plain and digest(plain), "owners": owners}

# --- what a Subject is shown ---------------------------------------------------------------------

without = list(matching.usable_breaches().filter(domain="")[:4])
matched = sorted(set(owners.values()))
subjects = []
for number in range(6):
    subject = Subject.objects.create(name=f"S{number}", country="de")
    chosen = rng.sample(matched, 25) + rng.sample(["schufa", "infoscore", "zalando", "paypal"], 2)
    seen = []
    for slug in dict.fromkeys(chosen):
        organization = Organization.objects.get(slug=slug)
        first, last = moment(), moment()
        Discovery.objects.create(subject=subject, organization=organization, first_seen=first, last_seen=last)
        seen.append([slug, stamp(first), stamp(last)])
    assigned = []
    BreachAssignment.objects.all().delete()
    for breach in rng.sample(without, 2) + [Breach.objects.get(name=rng.choice(sorted(owners)))]:
        slug = rng.choice(chosen)
        BreachAssignment.objects.update_or_create(
            breach_name=breach.name, defaults={"organization": Organization.objects.get(slug=slug)}
        )
        assigned.append([breach.name, slug])
    shown = [[r["organization"].slug, r["breach"].name, r["timing"]] for r in matching.rows_for_subject(subject)]
    subjects.append({"discoveries": seen, "assigned": assigned, "rows": shown})
out["subjects"] = subjects

path = Path("tests/golden/breaches.json")
path.write_text(json.dumps(out, ensure_ascii=False, separators=(",", ":")) + "\n", encoding="utf-8")
print(path.stat().st_size, out["breaches"]["count"], len(owners), [len(s["rows"]) for s in subjects])
