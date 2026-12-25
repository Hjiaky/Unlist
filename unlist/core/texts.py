# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Texts that are kept and read later, possibly in another language, and dates for people.

A Case's history says what happened in whole sentences. They are written once, by a page or by
the scheduler, and read by someone whose browser may ask for another language. So the sentence is
stored as it is in the code, with its values beside it, and put together when it is shown:

    T("The re-check moves to {date}.", date=new)
"""

from datetime import date, datetime

from django.utils import formats, timezone
from django.utils.functional import Promise
from django.utils.translation import get_language, gettext, override

STORED = "said"  # the key in a CaseEvent's details, beside the plain English "text"

FORMATS = {
    "en": {
        "day": "j F Y",
        "short": "j M Y",
        "weekday": "l j F Y",
        "day_month": "j M",
        "month": "M Y",
        "time": "j F Y H:i",
        "short_time": "j M Y H:i",
    },
    "de": {
        "day": "j. F Y",
        "short": "j. N Y",
        "weekday": "l, j. F Y",
        "day_month": "j. N",
        "month": "N Y",
        "time": "j. F Y, H:i",
        "short_time": "j. N Y, H:i",
    },
}


def show(day, style: str = "day") -> str:
    """A date (or a moment, in local time) in the reader's language. Empty for None."""
    if not day:
        return ""
    if isinstance(day, datetime) and timezone.is_aware(day):
        day = timezone.localtime(day)
    language = (get_language() or "en").split("-")[0]
    return formats.date_format(day, FORMATS.get(language, FORMATS["en"])[style])


class T:
    """A sentence with named values, put together in the language of whoever reads it.

    Values may be text, numbers, dates (shown with the weekday), other ``T`` and lazy
    translations such as the labels in ``lifecycle``.
    """

    def __init__(self, sentence: str, **values):
        self.sentence, self.values = sentence, values

    def __str__(self) -> str:
        if not self.sentence:
            return ""
        shown = {k: show(v, "weekday") if isinstance(v, date) else str(v) for k, v in self.values.items()}
        translated = gettext(self.sentence)
        return translated.format(**shown) if shown else translated

    def __repr__(self) -> str:
        return f"T({self.sentence!r}, {self.values!r})"

    def stored(self) -> list:
        """As JSON: the sentence and its values."""
        return [self.sentence, {name: _store(value) for name, value in self.values.items()}]

    @classmethod
    def read(cls, data) -> "T":
        sentence, values = data
        return cls(sentence, **{name: _read(value) for name, value in values.items()})


def _store(value):
    if isinstance(value, T):
        return {"text": value.stored()}
    if isinstance(value, Promise):
        with override("en"):
            return {"text": [str(value), {}]}
    if isinstance(value, date):
        return {"date": value.isoformat()[:10]}
    return value if isinstance(value, int) else str(value)


def _read(value):
    if isinstance(value, dict):
        return T.read(value["text"]) if "text" in value else date.fromisoformat(value["date"])
    return value


def join(texts) -> str:
    return " ".join(filter(None, (str(text) for text in texts)))


def add(details: dict, *texts) -> dict:
    """Add sentences to what an event says: as ``T`` for people, and in English as plain text."""
    details[STORED] = [*details.get(STORED, []), *(text.stored() for text in texts if text.sentence)]
    with override("en"):
        details["text"] = join([details.get("text", ""), *texts])
    return details


def read(details: dict) -> str:
    """What an event says, in the reader's language. Older events have only the plain text."""
    if details.get(STORED):
        return join(T.read(data) for data in details[STORED])
    return gettext(details["text"]) if details.get("text") else ""
