# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Write tests/golden/stats.json: what the Python statistics answer, for src/stats.rs and src/chart.rs.

Run from the repository root: ``python tools/golden/stats.py`` (see docs/agents/rust.md).

``standings``: [events as [kind, the state of a reopening, suppression confirmed], [outcome, listing
known, suppression confirmed]]. ``households``: a description both sides insert into a database, and
what Python computes from it; some with the <main> of the page as a person sees it. ``charts``:
[points, title, description, the SVG in English, in German].
"""

import json
import random
import sys
from datetime import UTC, date, datetime, timedelta
from pathlib import Path
from types import SimpleNamespace

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import pages  # noqa: E402  (sets up the environment, and says what a person sees)

import django  # noqa: E402

NOW = pages.NOW
TODAY = NOW.date()

rng = random.Random(55)


def main():
    from django.utils import timezone

    timezone.now = lambda: NOW
    django.setup()

    from django.contrib.auth import get_user_model
    from django.core.management import call_command
    from django.db import transaction
    from django.test import Client
    from django.test.utils import setup_test_environment
    from django.utils.translation import override

    from unlist.cases.lifecycle import State
    from unlist.cases.models import Case, CaseEvent
    from unlist.mail.models import Discovery, Evidence
    from unlist.organizations.models import Organization
    from unlist.stats import charts, figures, snapshots
    from unlist.stats.models import MonthlySnapshot
    from unlist.subjects.models import Subject

    setup_test_environment()
    call_command("migrate", verbosity=0)
    kinds = [kind.value for kind in CaseEvent.Kind]
    answers = [kind.value for kind in figures.ANSWER_KINDS]

    # --- Standings ---------------------------------------------------------------------------
    standings = []
    telling = [*answers, "listing_kept", "reopened", "reopened", "listing_found", "removed"]
    for _ in range(3000):
        events = []
        for _ in range(rng.randrange(0, 9)):
            kind = rng.choice(telling if rng.random() < 0.8 else kinds)
            state = rng.choice([None, "refused", "closed", "waiting"]) if kind == "reopened" else None
            events.append([kind, state, rng.choice([None, True, False])])
        found = figures.case_standing(
            [
                SimpleNamespace(kind=kind, details={} if state is None else {"state": state}, suppression_confirmed=ok)
                for kind, state, ok in events
            ]
        )
        standings.append([events, [found.outcome, found.listing_known, found.suppression_confirmed]])

    # --- Households --------------------------------------------------------------------------
    names = ["Acme", "acme", "Bürger Daten", "Ärger & Söhne", 'The "Best" <Data>', "Zed", "O'Neil", "Ömer AG"]

    def history(start):
        """A Case that mostly could exist: sends, answers, silence, and sometimes anything."""
        events, day = [], start

        def add(kind, details=None, suppression=None):
            nonlocal day
            events.append([kind, day.isoformat(), details or {}, suppression])
            day += timedelta(days=rng.choice([0, 1, 3, 9, 20, 27, 31, 33, 45, 95]))

        add("opened")
        for _ in range(rng.choice([0, 1, 1, 1, 2, 3])):
            sent = {"draft_kind": rng.choice(["access_request", "removal_request", "removal_request", "reconsider"])}
            if rng.random() < 0.5:
                sent["jurisdiction"] = rng.choice(["EU", "UK", ""])
            add("sent", sent)
            for _ in range(rng.choice([0, 1, 1, 2, 2, 4])):
                kind = rng.choice([*answers, "extension_announced", "overdue", "sent", "bounce", "listing_kept", "x"])
                if kind == "x":
                    kind = rng.choice(kinds)
                if kind == "sent":
                    add(kind, {"draft_kind": rng.choice(["reminder", "id_pushback", "details_reply"])})
                elif kind == "extension_announced":
                    add(kind, rng.choice([{}, {"with_reasons": True}, {"with_reasons": False}]))
                elif kind == "reopened":
                    add(kind, rng.choice([{}, {"state": "refused"}, {"state": "closed"}]))
                else:
                    add(kind, None, rng.choice([True, False]) if kind == "removed" else None)
        if rng.random() < 0.1:  # recorded out of the order of the days
            rng.shuffle(events)
        return events

    def describe(number):
        subjects = [rng.choice(["Alex", "Jürgen <J>", "Sam & Co", "Zoë"]) + f" {i}" for i in range(rng.randrange(0, 5))]
        if number == 0:
            subjects = []
        organizations = [
            {
                "slug": f"org-{i}",
                "name": rng.choice(names) + rng.choice(["", "", " Ltd"]),
                "broker": rng.random() < 0.3,
                "authority": rng.choice(["", "", "de-bfdi", "gb-ico", "GB-ICO"]),
                "countries": rng.choice([[], ["all"], ["de"], ["gb"], ["uk"], ["de", "gb"], ["ch"], ["nl", "de"]]),
                "address": rng.choice(["", "", "1 Road\nLondon\nUnited Kingdom", "Weg 1\n10115 Berlin\nDeutschland"]),
            }
            for i in range(rng.randrange(1, 9))
        ]
        countries = [rng.choice(["", "DE", "GB", "US", "CH"]) for _ in subjects]
        cases, discoveries, months = [], [], []
        for subject in range(len(subjects)):
            for organization in range(len(organizations)):
                if rng.random() < 0.65:
                    start = date(2025, 1, 1) + timedelta(days=rng.randrange(600))
                    cases.append([subject, organization, rng.choice(list(State)).value, history(start)])
                if rng.random() < 0.4:
                    evidence = rng.choice([kind.value for kind in Evidence])
                    discoveries.append([subject, organization, evidence, rng.choice(["new", "pursued", "ignored"])])
        for subject in [None, *range(len(subjects))]:
            for year, month in [(2025, 11), (2025, 12), (2026, 1), (2026, 3), (2026, 12), (2027, 1)]:
                if rng.random() < 0.4:
                    months.append([subject, f"{year}-{month:02}-01", rng.randrange(0, 30), rng.randrange(0, 9)])
        return {
            "subjects": [list(pair) for pair in zip(subjects, countries, strict=True)],
            "organizations": organizations,
            "cases": cases,
            "discoveries": discoveries,
            "snapshots": months,
        }

    def insert(household):
        subjects = [Subject.objects.create(name=name, country=country) for name, country in household["subjects"]]
        organizations = [
            Organization.objects.create(
                slug=item["slug"],
                name=item["name"],
                broker=item["broker"],
                supervisory_authority=item["authority"],
                relevant_countries=item["countries"],
                address=item["address"],
            )
            for item in household["organizations"]
        ]
        for number, (subject, organization, state, events) in enumerate(household["cases"]):
            case = Case.objects.create(
                reference=f"R{number}", subject=subjects[subject], organization=organizations[organization], state=state
            )
            for order, (kind, on, details, suppression) in enumerate(events):
                CaseEvent.objects.create(
                    case=case,
                    kind=kind,
                    occurred_on=on,
                    recorded_at=datetime(2026, 1, 1, tzinfo=UTC) + timedelta(seconds=order),
                    details=details,
                    suppression_confirmed=suppression,
                )
        for subject, organization, evidence, status in household["discoveries"]:
            Discovery.objects.create(
                subject=subjects[subject], organization=organizations[organization], evidence=evidence, status=status
            )
        for subject, month, holding, removed in household["snapshots"]:
            MonthlySnapshot.objects.create(
                month=month, subject=None if subject is None else subjects[subject], holding=holding, removed=removed
            )
        return subjects

    def figure(found):
        return {**found.counts(), "holding": found.holding, "removed": found.removed}

    def main_of(address, language):
        client = Client(HTTP_ACCEPT_LANGUAGE=language)
        client.force_login(get_user_model().objects.get_or_create(username="operator")[0])
        html = client.get(address).content.decode()
        return pages.seen("<main" + html.split("<main", 1)[1].split("</main>", 1)[0] + "</main>")

    households = []
    for number in range(80):
        household = describe(number)
        with transaction.atomic():
            subjects = insert(household)
            per_subject = figures.compute_all()
            total = figures.combine(per_subject.values())
            expected = {
                "subjects": [figure(per_subject[subject.pk]) for subject in subjects],
                "household": figure(total),
                "organizations": [
                    [
                        row.organization.slug,
                        row.cases,
                        row.answered,
                        row.median_days,
                        row.due,
                        row.on_time,
                        row.on_time_percent,
                        row.id_demands,
                    ]
                    for row in figures.organization_figures()
                ],
                "history": [[str(m), h, r] for m, h, r in snapshots.history(None, total, TODAY)],
            }
            entry = {"household": household, "expected": expected}
            if number < 12:
                addresses = ["/statistics/"]
                if subjects:  # the second Subject is the number `1` in both databases
                    addresses.append(f"/statistics/?subject={subjects[-1].pk}")
                entry["pages"] = [
                    {"subject": len(subjects) - 1 if "?" in address else None, "en": main_of(address, "en"),
                     "de": main_of(address, "de")}
                    for address in addresses
                ]
            households.append(entry)
            transaction.set_rollback(True)

    # --- Charts ------------------------------------------------------------------------------
    series = [
        [],
        [["2026-10-01", 7, 3]],
        [["2026-10-01", 0, 0]],
        [[f"2026-{m:02}-01", m, m // 2] for m in range(1, 13)],
        [[f"{2025 + i // 12}-{i % 12 + 1:02}-01", i, i // 2] for i in range(30)],
        [["2026-01-01", 2_000_000_000, 5], ["2026-02-01", 123_456, 99_999]],
    ]
    for count in [2, 5, 6, 7, 11, 12, 13, 14, 23, 24, 25, 36, 37, 61] + [rng.randrange(1, 40) for _ in range(30)]:
        start = rng.randrange(12 * 2019, 12 * 2030)
        top = rng.choice([3, 4, 5, 9, 11, 40, 99, 101, 5000, 10**7])
        series.append(
            [
                [f"{(start + i) // 12}-{(start + i) % 12 + 1:02}-01", rng.randrange(top + 1), rng.randrange(top + 1)]
                for i in range(count)
            ]
        )
    charted = []
    for number, points in enumerate(series):
        title = rng.choice(["T", "A & B <x>", 'Two "series" & it\'s', "Ein sehr langer Name " * 20])
        description = f"{rng.choice(names)} {number}: <&>"
        drawn = []
        for language in ("en", "de"):
            with override(language):
                values = [(date.fromisoformat(m), h, r) for m, h, r in points]
                drawn.append(charts.line_chart(values, uid="stats-history", title=title, description=description))
        charted.append([points, title, description, *drawn])

    return {"today": TODAY.isoformat(), "standings": standings, "households": households, "charts": charted}


if __name__ == "__main__":
    out = main()
    golden = pages.ROOT / "tests" / "golden" / "stats.json"
    golden.write_text(json.dumps(out, ensure_ascii=False, separators=(",", ":")) + "\n", encoding="utf-8")
    pages.shutil.rmtree(pages.work)
    print({name: len(value) for name, value in out.items() if name != "today"}, golden.stat().st_size)
