# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Recorded examples of unlist/cases/templating.py and drafting.py for tests/letters.rs.

    UNLIST_TESTING=1 UNLIST_DATA_DIR=$(mktemp -d) UNLIST_KEY_FILE=$(mktemp -u) \
    PYTHONDONTWRITEBYTECODE=1 python tools/golden/letters.py

A rendered letter is kept as the SHA-256 of "subject\\0body", to keep the file small.
"""

import hashlib
import itertools
import json
import os
import random
import sys
from datetime import date, timedelta
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "unlist.settings")

import django  # noqa: E402

django.setup()

from unlist.cases import drafting, templating  # noqa: E402

rng = random.Random(2027)

ODD = [
    "Jürgen Öztürk-Weiß",
    'Ann "Annie" O\'Neil',
    "Smith & Sons <privacy@example.com>",
    "Line one\nLine two\r\nBcc: x@example.com",
    "{{ reference }} {% if uk %}x{% endif %} {# c #}",
    "trailing   \n\n\n\nblank lines  ",
    "  padded\u2028and\x1cseparated\u00a0 ",
    "[[missing: x]] \\ %s {name}",
    "Ørsted 東京 🙂",
]


def word():
    return rng.choice(ODD) if rng.random() < 0.5 else rng.choice(["Alex Example", "Example Data Ltd", "U-7KQ3"])


def words(low=1):
    return [word() for _ in range(rng.randint(low, 3))]


ABSENT = object()


def options(kind):
    """The optional variables of a kind (and required ones that choose a wording), each with its choices."""
    flag = [ABSENT, False, True]
    text = [ABSENT, "", word]
    lines = [ABSENT, [], words]
    original = {"original_kind": list(templating.ORIGINAL_KINDS)}
    grounds = [
        list(c) for n in range(5) for c in itertools.combinations(templating.ERASURE_GROUNDS, n)
    ]
    return {
        "access_request": {"identifying_details": lines, "is_broker": flag},
        "removal_request": {
            "identifying_details": [ABSENT, words],
            "erasure_grounds": grounds,
            "objection_grounds": [ABSENT, word],
            "is_broker": [False, True],
        },
        "reminder": original | {"asked_again": flag, "original_body": text, "by_email": flag},
        "details_reply": {"covers_all_data": [False, True], "details": [words], "by_email": flag},
        "id_pushback": {"is_broker": flag, "offered_details": lines, "by_email": flag},
        "id_copy_reply": {"by_email": flag},
        "reconsider": original | {"refusal_date": text, "cited_exception": text, "by_email": flag},
        "authority_letter": {"parent_name": text},
        "uk_complaint_to_organization": original | {"by_email": flag},
        "complaint": {"parent_name": text, "organization_contacts": [words, []], "attachments": [words, []]},
    }[kind]


def render_examples():
    languages = ["en", "de", "de-AT", "fr", "", " DE_ch ", "../.."]
    found = []
    for kind in templating.KINDS:
        choices = options(kind)
        combos = list(itertools.product(*choices.values()))
        for jurisdiction, lang in itertools.product(templating.JURISDICTIONS, ("en", "de")):
            if kind in templating.UK_ONLY_KINDS and jurisdiction != "UK":
                continue
            # At least 60 renderings of each, so that every kind sees every odd value.
            rounds = max(1, -(-60 // len(combos)))
            if len(combos) > 60:
                rounds = 1
            for combo in combos * rounds:
                context = {"jurisdiction": jurisdiction}
                for name in sorted(templating.REQUIRED_VARIABLES[kind] - {"jurisdiction"}):
                    context[name] = words() if name in ("timeline", "organization_contacts", "attachments") else word()
                for name, value in zip(choices, combo):
                    if value is not ABSENT:
                        context[name] = value() if callable(value) else value
                asked = lang if rng.random() < 0.9 else rng.choice(languages)
                subject, body = templating.render(kind, asked, context)
                assert "[[missing" not in (subject + body).replace("[[missing: x]]", ""), (kind, context)
                digest = hashlib.sha256(f"{subject}\0{body}".encode()).hexdigest()
                found.append([kind, asked, context, digest])
    return found


def organization(**values):
    empty = dict(
        name="Example Data Ltd",
        slug="example-data",
        runs=[],
        domains=[],
        address="",
        supervisory_authority="",
        relevant_countries=[],
        request_language="",
        required_elements=[],
        broker=False,
    )
    return empty | values


def bundled_organizations():
    data = json.loads((ROOT / "unlist/organizations/data/organizations.json").read_text(encoding="utf-8"))
    for record in data["records"]:
        yield organization(
            **{
                ours: record[theirs]
                for ours, theirs in (
                    ("name", "name"),
                    ("slug", "slug"),
                    ("runs", "runs"),
                    ("domains", "domains"),
                    ("address", "address"),
                    ("supervisory_authority", "supervisory-authority"),
                    ("relevant_countries", "relevant-countries"),
                    ("request_language", "request-language"),
                    ("required_elements", "required-elements"),
                    ("broker", "broker"),
                )
                if theirs in record
            }
        )


COUNTRIES = ["DE", "gb", " ch ", "US", ""]


def of_organization(values):
    """[jurisdictions, languages and swiss_only per Subject country, country, asked kinds]"""
    org = SimpleNamespace(**values)
    subjects = [SimpleNamespace(country=c) for c in COUNTRIES]
    return [
        [str(drafting.jurisdiction_for(org, s)) for s in subjects],
        [drafting.request_language(org, s) for s in subjects],
        [drafting.swiss_only(org, s) for s in subjects],
        drafting.country_for(org),
        drafting.asked_detail_kinds(org.required_elements),
    ]


def made_organizations():
    addresses = [
        "",
        "  \n ",
        "Street 1\r\nWien\rÖSTERREICH  ",
        "Street\u2028Zürich\u2028Schweiz\n\n",
        "x\x0bThe Netherlands",
        "Berlin, Germany",
        "Madrid\nEſpaña",
    ]
    lists = [[], ["all"], ["ALL", "de"], ["gb"], ["uk", "gb"], ["gb", "de"], ["ch"], ["CH", "all"], ["", "at"], ["ß"]]
    for address, relevant in itertools.product(addresses, lists):
        yield organization(
            address=address,
            relevant_countries=relevant,
            supervisory_authority=rng.choice(["", "", "gbico", "GBICO", "de-bfdi"]),
            request_language=rng.choice(["", "", " EN ", "fr"]),
        )
    pieces = (
        "kunde Customer CLIENT account number no id Kontonummer Mitglied member Vertrag contract numéro de klant "
        "previous former earlier old gold older _old alte halte Alter vorherig FRÜHER frueher Voranschrift vorige "
        "ancienne anterior accoun account\n account_no ſ İ K ß address Straße é . - _ 1"
    ).split(" ")
    for _ in range(600):
        elements = []
        for _ in range(rng.randint(0, 3)):
            desc = "".join(rng.choice(pieces) + rng.choice([" ", "", " ", "-"]) for _ in range(rng.randint(0, 4)))
            element = {"type": rng.choice(["input", "textarea", "address", "birthdate", "name", "email"])}
            if rng.random() < 0.9:
                element["desc"] = desc
            elements.append(element)
        if rng.random() < 0.05:
            elements.append("not an object")
        yield organization(required_elements=elements)


def line_examples():
    org = organization(
        name=" Müller AG ",
        slug="mueller",
        runs=["Brand X"],
        domains=["mueller.example"],
        required_elements=[
            {"type": "birthdate"},
            {"type": "address", "desc": "previous address"},
            {"type": "input", "desc": "customer number"},
        ],
    )
    kinds = ["customer_number", "previous_address", "date_of_birth", "other"]
    labels = ["", "Müller AG", " MÜLLER ag ", "mueller", "brand x", "Mueller.Example", "Someone else"]
    found = []
    for _ in range(200):
        details = [
            dict(kind=rng.choice(kinds), value=word(), organization_label=rng.choice(labels))
            for _ in range(rng.randint(0, 5))
        ]
        lang = rng.choice(["en", "de", "fr"])
        lines = drafting.identifying_lines(
            SimpleNamespace(**org), [SimpleNamespace(**d) for d in details], lang
        )
        found.append([details, lang, lines])
    return {"organization": org, "cases": found}


def main():
    days = [date(1, 1, 1), date(2028, 2, 29), date(9999, 12, 31)]
    days += [date(2026, 1, 1) + timedelta(days=31 * n) for n in range(24)]
    made = list(made_organizations())
    golden = {
        "renders": render_examples(),
        "countries": COUNTRIES,
        "bundled": {o["slug"]: of_organization(o) for o in bundled_organizations()},
        "made": [[o, of_organization(o)] for o in made],
        "lines": line_examples(),
        "outside_gdpr": {
            c: drafting.outside_gdpr(SimpleNamespace(country=c))
            for c in ["", " ", "de", " AT ", "GB", "UK", "CH", "US", "IS", "NO", "LI", "XX", "D", "DE AT"]
        },
        "dates": [[str(d), lang, drafting.format_date(d, lang)] for d in days for lang in ("en", "de", "fr")],
    }
    target = ROOT / "tests/golden/letters.json"
    text = json.dumps(golden, ensure_ascii=False, separators=(",", ":"))
    target.write_text(text + "\n", encoding="utf-8")
    print(len(golden["renders"]), "renderings,", len(golden["bundled"]), "bundled,", len(text.encode()), "bytes")


if __name__ == "__main__":
    main()
