# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Record what the Python Organization Lists code does, for tests/organizations.rs.

Run from the repository root with UNLIST_TESTING=1, UNLIST_DATA_DIR, UNLIST_KEY_FILE and
PYTHONDONTWRITEBYTECODE=1 set.
"""

import copy
import hashlib
import json
import os
import random
import sys
from pathlib import Path

sys.path.insert(0, os.getcwd())
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "unlist.settings")
import django

django.setup()

from django.core.management import call_command

from unlist.organizations import loading, lookup, merge, services, validation
from unlist.organizations.models import Domain, Organization, SupervisoryAuthority

call_command("migrate", verbosity=0)
rng = random.Random(20270101)
out = {}


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def digest(value):
    return hashlib.sha256(canonical(value).encode()).hexdigest()[:12]


# --- merge -------------------------------------------------------------------------------------


def run_merge(lists, overrides, stubs):
    inputs = [
        merge.ListInput(key=i + 1, name=f"list {i + 1}", records={r["slug"]: r for r in records}, obsolete=obsolete)
        for i, (records, obsolete) in enumerate(lists)
    ]
    result = merge.merge(inputs, overrides, {slug: set(made) for slug, made in stubs.items()})
    return {
        "organizations": [
            {
                "slug": o.slug,
                "values": o.values,
                "sources": o.sources,
                "conflicts": o.conflicts,
                "domains": o.domains,
                "domain_sources": o.domain_sources,
                "members": {str(k): v for k, v in o.members.items()},
                "aliases": o.aliases,
                "local_only": o.local_only,
            }
            for o in result.organizations.values()
        ],
        "obsolete": result.obsolete,
        "claims": sorted(([d, s, o] for d, s, o in result.claims), key=canonical),
        "owners": result.owners,
        "domain_conflicts": result.domain_conflicts,
        "moved": result.moved,
        "overrides": result.overrides,
    }


SLUGS = ["acme", "beta", "gamma", "delta", "old", "oldco"]
DOMAINS = ["x.example", "y.example", "z.example", "w.example"]
VALUES = {
    "name": ["ACME", "Acme GmbH", "Bücher Ärger", ""],
    "email": ["a@x.example", "b@y.example", ""],
    "address": ["1 Road\nTown", "Weg 2"],
    "webform": ["https://x.example/form"],
    "comments": [["slow"], [], ["fast", "slow"]],
    "broker": [True, False],
    "recheck-default": [90, None],
    "quality": ["verified", "scraped"],
    "required-elements": [[{"desc": "Name", "type": "name"}], [{"type": "name", "desc": "Name"}]],
}


def some_record(slug):
    record = {"slug": slug}
    for name, choices in VALUES.items():
        if rng.random() < 0.25:
            record[name] = rng.choice(choices)
    if rng.random() < 0.6:
        record["domains"] = sorted(rng.sample(DOMAINS, rng.randint(1, 2)))
    return record


def some_case():
    lists = []
    for _ in range(rng.randint(1, 4)):
        records = [some_record(slug) for slug in rng.sample(SLUGS, rng.randint(0, 3))]
        obsolete = {}
        for slug in rng.sample(SLUGS, rng.choice([0, 0, 1, 2])):
            entry = {"slug": slug, "name": f"gone {slug}"}
            if rng.random() < 0.8:
                entry["redirect-to"] = rng.choice(SLUGS)
            obsolete[slug] = entry
        lists.append((records, dict(sorted(obsolete.items()))))
    overrides, stubs = {}, {}
    for slug in rng.sample(SLUGS + ["local-shop"], rng.choice([0, 0, 1, 2, 3])):
        fields = {}
        for name in rng.sample(["name", "email", "comments", "domains", "extra-domains"], rng.randint(1, 2)):
            if name in ("domains", "extra-domains"):
                fields[name] = sorted(rng.sample(DOMAINS, rng.randint(0, 2)))
            else:
                fields[name] = rng.choice(VALUES[name])
        if rng.random() < 0.3:
            fields.setdefault("name", "stub")
            fields["domains"] = [rng.choice(DOMAINS)]
            stubs[slug] = rng.choice([["name", "domains"], ["domains"], ["name"]])
        overrides[slug] = fields
    return lists, overrides, stubs


def acme(**more):
    return {"slug": "acme", "name": "ACME", **more}


# The cases of test_merge.py.
fixed = [
    ([([acme(email="p@acme.example")], {}), ([acme(name="Acme", address="1 Road\nTown")], {})], {}, {}),
    ([([acme(email="p@acme.example")], {})], {"acme": {"email": "dpo@acme.example"}}, {}),
    (
        [
            ([acme(domains=["x.example"])], {}),
            ([{"slug": "acme-gmbh", "name": "ACME GmbH", "domains": ["x.example"]}], {}),
        ],
        {"acme-gmbh": {"name": "Acme Mine"}},
        {},
    ),
    (
        [
            ([{"slug": "a", "domains": ["x.example"]}, {"slug": "b", "domains": ["y.example"]}], {}),
            ([{"slug": "c", "domains": ["x.example", "y.example"]}], {}),
        ],
        {"c": {"domains": ["x.example"]}},
        {},
    ),
    ([], {"local-shop": {"name": "Shop", "domains": ["x.example"]}}, {}),
    (
        [
            (
                [{"slug": "c", "name": "C"}],
                {
                    "a": {"name": "A", "redirect-to": "b"},
                    "b": {"name": "B", "redirect-to": "c"},
                    "gone": {"name": "Gone"},
                    "x": {"name": "X", "redirect-to": "y"},
                    "y": {"name": "Y", "redirect-to": "x"},
                },
            )
        ],
        {},
        {},
    ),
    (
        [
            ([], {f"s{i:02}": {"name": "S", "redirect-to": f"s{i + 1:02}"} for i in range(30)}),
            ([{"slug": "s30", "name": "end"}], {}),
        ],
        {},
        {},
    ),
]
cases = []
for lists, overrides, stubs in fixed + [some_case() for _ in range(600)]:
    before = copy.deepcopy((lists, overrides, stubs))
    result = run_merge(lists, overrides, stubs)
    cases.append({"lists": before[0], "overrides": before[1], "stubs": before[2], "result": digest(result)})
    if len(cases) <= 60:
        cases[-1]["full"] = result
out["merge"] = cases

# --- validation ------------------------------------------------------------------------------

BAD = [
    None, True, False, 0, 1, -1, 36500, 36501, 10**6, 1.5, "", " ", "x", "X", " x ", "a b", "a-1", "-a", "ä",
    "2026-02-28", "2026-02-29", "2028-02-29", "0000-01-01", "2026-13-01", "20260101",
    "http://a", "https://a.example/x?y#z", "ftp://a", "http://", "//a", "http://[bad", "http://[::1]/", "a.example",
    "a@b.de", "a@b", "@b.de", "a@b.", "a@.b", "a@@b.de", "a b@c.de", "ä@ö.de", "a@b..c",
    "example.com", "Example.com", "www.example.com", "example.c", "-a.com", "a_b.com", "a" * 64 + ".com",
    "+49 30 1", "+49 30", "+49 30 1 2 ext. 5", "+49  30 1", "49 30 1", "de", "all", "DE", "deu", "email", "fax",
    [], ["x"], ["x", "x"], [""], [1], {}, {"desc": "d", "type": "input"}, [{"desc": "d"}],
    [{"desc": "d", "type": "nope", "optional": 1, "more": 2}], "it's", 'say "x" it\'s', "tab\there", "nul\u0001",
]
properties = validation.schema()["definitions"]["record"]["properties"]
records = []


def check(kind, value):
    errors = getattr(validation, f"{kind}_errors")
    try:
        found = errors(value)[:20]
    except ValueError as error:  # urllib refuses to parse it; loading.py skips the record
        found = [str(error)]
    records.append({"kind": kind, "value": value, "errors": found})


for name in properties:
    for value in BAD:
        check("record", {"slug": "acme", "name": "ACME", name: value})
for value in [{}, {"slug": "a"}, {"name": "A"}, {"slug": "A b", "name": " A"}, {"slug": "a", "name": "A", "zz": 1}]:
    check("record", value)
    check("obsolete", value)
for name in ["reason", "redirect-to", "name"]:
    for value in BAD:
        check("obsolete", {"slug": "a", "name": "A", name: value})
HEADER = {"name": "n", "licence": "CC0-1.0", "version": "1", "date": "2026-11-26", "schema_version": 1}
for name in [*HEADER, "homepage", "sources", "notice", "other"]:
    for value in [*BAD, 99, [{"name": "s", "commit": "abcdef0"}], [{"name": "s", "commit": "XYZ", "url": "x"}]]:
        check("header", {**HEADER, name: value})
    check("header", {k: v for k, v in HEADER.items() if k != name})
out["validation"] = records

# --- the bundled lists ---------------------------------------------------------------------------

loading.load_bundled_lists()
COLUMNS = [f.attname for f in Organization._meta.fields if f.name not in ("id", "updated_at")]
rows = {}
for row in Organization.objects.values(*COLUMNS):
    row["last_checked"] = row["last_checked"] and row["last_checked"].isoformat()
    rows[row["slug"]] = digest(row)
out["organizations"] = rows
claims = sorted([d, s, o] for d, s, o in Domain.objects.values_list("domain", "source__position", "organization__slug"))
out["claims"] = {"count": len(claims), "digest": digest(claims)}
authorities = list(SupervisoryAuthority.objects.order_by("slug").values())
for row in authorities:
    del row["id"]
out["authorities"] = {"count": len(authorities), "digest": digest(authorities)}

# --- by_domain -----------------------------------------------------------------------------------

known = sorted({d for d, _, _ in claims if d.isascii()})
asked = rng.sample(known, 320)
asked += [f"mail.{d}" for d in rng.sample(known, 80)]
asked += [f"someone@www.{d.upper()}" for d in rng.sample(known, 40)]
asked += [f"https://a.b.{d}/path?x=1" for d in rng.sample(known, 40)]
asked += ["", "nonsense", "gmail.com", "a@gmail.com", "x.github.io", "co.uk", "unknown.example", "schufa.de",
          "deloitte.com", "firma.atlassian.net", "zalando.co.uk", "facebookmail.com", "paypal.de", "dhl.de",
          "x@", "http://[bad", "a..b.de", "example.com:80", "user:pw@schufa.de/x", "schufa.de.", "localhost"]
found = [[d, getattr(lookup.by_domain(d), "slug", None)] for d in asked]
out["by_domain"] = found

# --- the Operator's text ---------------------------------------------------------------------------

TEXTS = [
    "", "   ", "yes", "No", "JA", "nein", "true", "maybe", "0", "7", "36500", "36501", "007", "-1", "1.5",
    "9" * 30, "2026-01-31", "2026-02-30", "tomorrow", "a@b.de", "not an address", "two\r\nlines", " one \n\n two ",
    "x.example\ny.example x.example", "HTTPS://www.Shop.example/x", "gmail.com", "nonsense", "it's", "+49 30 1",
    "https://a.example", "[]", '[{"desc": "d", "type": "input"}]', '[{"desc": "d"}]', "{}", "{", "null",
    '"text"', "de", "deu", "email", "letter", "fax", "verified", "best", "de\nat", "all", "a-slug",
]
parsed = []
for field in [*merge.OVERRIDABLE, "slug", "nope"]:
    for text in TEXTS:
        try:
            parsed.append({"field": field, "text": text, "value": services.parse_override(field, text)})
        except services.OverrideError as error:
            parsed.append({"field": field, "text": text, "error": str(error)})
out["parse_override"] = parsed

# --- the methods of an Organization ----------------------------------------------------------------

methods = []
for i in range(300):
    fields = {
        name: rng.choice(["", "", f"{name} x", " spaced \n", " "]) for name in ("email", "address", "webform")
    }
    fields["preferred_channel"] = rng.choice(["", "email", "letter", "webform", "fax"])
    fields["quality"] = rng.choice(["verified", "scraped", "local", "tested"])
    fields["field_sources"] = rng.choice([{}, {"email": "local override"}, {"name": "local override"},
                                          {"address": "Some list"}, {"webform": "local override"}])
    organization = Organization(**fields)
    methods.append({
        **fields,
        "writes_to": list(organization.writes_to),
        "has_contact": organization.has_contact,
        "confirmed": organization.contact_confirmed,
        "stub": organization.is_stub,
    })
out["methods"] = methods

path = Path("tests/golden/organizations.json")
path.write_text(json.dumps(out, ensure_ascii=False, separators=(",", ":")) + "\n", encoding="utf-8")
print(path.stat().st_size, {k: len(v) for k, v in out.items()})
