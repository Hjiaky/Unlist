# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Write tests/golden/deadlines.json: what the Python deadline engine answers, for src/deadlines.rs.

Run from the repository: ``PYTHONPATH=. python tools/golden/deadlines.py`` (see docs/agents/rust.md).

``cases``: [law, country, request kind, events, result]. An event is a letter and a date, as in
``S2026-03-02``. The steps' texts are kept whole for a few hundred cases; for the others as a hash,
or the file would be five times as large. ``days``: for each country a letter for each send date from
``first_day`` on, telling how many days later a plain request is due (``A`` is 28).
"""

import hashlib
import json
import os
import random
from datetime import date, timedelta
from pathlib import Path

import django

os.environ.setdefault("DJANGO_SETTINGS_MODULE", "unlist.settings")
django.setup()

from django.utils.translation import override  # noqa: E402

from unlist.cases.deadlines import (  # noqa: E402
    Event,
    EventKind,
    add_months,
    compute_deadline,
    holiday_countries,
    public_holidays,
)

LETTERS = {
    "S": (EventKind.SENT, False),
    "I": (EventKind.ID_OR_DETAILS_ASKED, False),
    "i": (EventKind.ID_OR_DETAILS_ANSWERED, False),
    "C": (EventKind.CLARIFICATION_ASKED, False),
    "c": (EventKind.CLARIFICATION_ANSWERED, False),
    "E": (EventKind.EXTENSION_ANNOUNCED, True),
    "e": (EventKind.EXTENSION_ANNOUNCED, False),
    "R": (EventKind.REMINDER_SENT, False),
}
COUNTRIES = [*sorted(holiday_countries()), None, "", " uk ", "de", "US", "LI", "xx"]
FIRST, LAST = date(2020, 1, 1), date(2035, 12, 31)
DAY = timedelta(days=1)
WHOLE_TEXTS = 300

# The sequences of unlist/cases/tests/test_deadlines.py.
FROM_TESTS = [
    ("EU", None, "access", "S2026-01-31"),
    ("EU", None, "access", "S2024-01-31"),
    ("EU", "DE", "access", "S2026-09-03"),
    ("UK", "GB", "access", "S2026-04-04"),
    ("UK", "GB", "access", "S2027-11-27"),
    ("EU", "SE", "access", "S2026-05-19"),
    ("EU", None, "access", "S2026-03-02 I2026-03-10 i2026-03-17"),
    ("EU", None, "access", "S2026-03-02 I2026-03-05 C2026-03-07 i2026-03-10 c2026-03-12"),
    ("EU", "DE", "access", "S2026-03-02 I2026-03-05"),
    ("EU", None, "access", "S2026-03-02 I2026-04-10"),
    ("UK", "GB", "access", "S2026-03-02 I2026-03-05 i2026-03-20"),
    ("UK", "GB", "access", "S2026-03-02 I2026-03-05"),
    ("UK", "GB", "access", "S2026-03-02 I2026-04-10 i2026-04-14"),
    ("UK", "GB", "access", "S2026-05-14 C2026-05-15 c2026-05-18"),
    ("UK", None, "removal", "S2026-05-14 C2026-05-15 c2026-05-18"),
    ("EU", "DE", "access", "S2026-03-02 E2026-03-20"),
    ("EU", None, "access", "S2026-03-02 E2026-04-02"),
    ("EU", None, "access", "S2026-10-07 E2026-11-09"),
    ("EU", None, "access", "S2026-03-02 E2026-04-10"),
    ("UK", "GB", "access", "S2026-03-02 e2026-03-20"),
    ("EU", "DE", "access", "S2026-03-02 E2026-03-20 E2026-03-25"),
    ("EU", None, "access", "S2026-03-02 E2026-03-20 I2026-03-23 i2026-03-30"),
    ("EU", None, "access", "S2026-03-02 R2026-04-08"),
    ("EU", None, "access", "R2026-03-02"),  # never sent
    ("EU", None, "access", ""),
    ("EU", None, "access", "i2026-03-17 S2026-03-02 I2026-03-10 E2026-02-20"),
    ("EU", None, "access", "S2026-03-02 c2026-03-10"),
]


def on_holidays():
    """One request per country and holiday whose month ends on that holiday, on a working day's weekday."""
    seen = set()
    for country in sorted(holiday_countries()):
        for year in range(FIRST.year, LAST.year + 1):
            for day, name in sorted(public_holidays(country, year).items()):
                start = add_months(day, -1)
                if (country, name) in seen or day.weekday() >= 5 or add_months(start, 1) != day:
                    continue
                seen.add((country, name))
                yield ("UK" if country == "GB" else "EU", country, "access", f"S{start}")


def send_day(rng, country):
    day = FIRST + rng.randrange((LAST - FIRST).days) * DAY
    how = rng.random()
    if how < 0.2:  # the last days of a month
        return date(day.year, day.month, 1) + 31 * DAY - rng.randrange(4) * DAY
    if how < 0.3:  # around the end of February, mostly in leap years
        return date(rng.choice([2020, 2023, 2024, 2028, 2032]), rng.choice([1, 2, 11]), 28) + rng.randrange(4) * DAY
    if how < 0.6 and (holidays := sorted(public_holidays(country, day.year))):
        return add_months(rng.choice(holidays), -rng.choice([1, 1, 3])) - rng.choice([0, 0, 1, 2]) * DAY
    return day


def sequence(rng):
    country = rng.choice(COUNTRIES)
    law = "UK" if (country or "").strip().upper() in ("GB", "UK") and rng.random() < 0.8 else rng.choice(["EU", "UK"])
    start = send_day(rng, country)
    events = [("S", start)]

    def later():
        """A day that matters: soon, around the end of the first month, or of the third."""
        around = rng.choice([0, 3, 10, 20, 31, 31, 34, 40, 92, 120])
        return start + max(rng.randint(around - 4, around + 4), -3) * DAY

    for _ in range(rng.choice([0, 1, 1, 2, 2, 3, 4, 5])):
        what = rng.choice("IICCEEeRSic")
        on = later()
        events.append((what, on))
        if what in "IC" and rng.random() < 0.8:
            events.append((what.lower(), on + rng.choice([0, 1, 2, 7, 14, 30, 45]) * DAY))
    if rng.random() < 0.3:
        rng.shuffle(events)
    kind = "access" if rng.random() < 0.75 else "removal"
    return law, country, kind, " ".join(f"{letter}{on}" for letter, on in events)


def result(law, country, kind, events, whole):
    parsed = [Event(LETTERS[e[0]][0], date.fromisoformat(e[1:]), LETTERS[e[0]][1]) for e in events.split()]
    try:
        found = compute_deadline(law, country, parsed, kind=kind)
    except ValueError:
        return None
    with override("de"):
        german = compute_deadline(law, country, parsed, kind=kind)
    assert german.due_date == found.due_date

    def texts(deadline):
        lines = [step.text for step in deadline.steps]
        return lines if whole else hashlib.sha256("\n".join(lines).encode()).hexdigest()[:16]

    def day(value):
        return value and str(value)

    return [
        found.jurisdiction,
        found.country,
        found.holidays_known,
        day(found.due_date),
        day(found.overdue_from),
        day(found.reminder_due_date),
        day(found.paused_since),
        found.extended,
        [str(extension.ignored_reason or "counts") for extension in found.extensions],
        " ".join(f"{step.on}{'!' if step.moves_deadline else ''}" for step in found.steps),
        texts(found),
        texts(german),
    ]


def main():
    rng = random.Random(42)
    inputs = [*FROM_TESTS, *on_holidays(), *(sequence(rng) for _ in range(4000))]
    cases = []
    for index, (law, country, kind, events) in enumerate(inputs):
        whole = index < len(FROM_TESTS) or rng.random() < WHOLE_TEXTS / len(inputs)
        cases.append([law, country, kind, events, result(law, country, kind, events, whole)])
    days = {}
    for country in [*sorted(holiday_countries()), ""]:
        letters = ""
        for offset in range((LAST - FIRST).days + 1):
            start = FIRST + offset * DAY
            due = compute_deadline("EU", country, [Event(EventKind.SENT, start)]).due_date
            letters += chr(ord("A") + (due - start).days - 28)
        days[country] = letters
    lines = ",\n".join(json.dumps(case, ensure_ascii=False, separators=(",", ":")) for case in cases)
    head = json.dumps({"first_day": str(FIRST), "days": days}, separators=(",", ":"))
    out = Path(__file__).resolve().parents[2] / "tests" / "golden" / "deadlines.json"
    out.write_text(f'{head[:-1]},"cases":[\n{lines}\n]}}\n', encoding="utf-8")


if __name__ == "__main__":
    main()
