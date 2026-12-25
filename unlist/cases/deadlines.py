# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Deadline engine: when an Organization has to answer an Access Request or Removal Request.

Pure functions: no database, no network. The only file read is the bundled holiday data
(``data/holidays.json``), which holds rules rather than dates, so any year can be computed.

Call :func:`compute_deadline` with the jurisdiction (``"EU"`` or ``"UK"``, by the Organization's
Supervisory Authority), the Organization's country (ISO 3166 alpha-2, or ``None``) and the dated
events of one request. It returns a :class:`Deadline` with the due date, the overdue date, the
reminder date, whether the clock is paused, what happened to each announced extension, and a list
of plain-English :class:`Step` objects that a Complaint draft can quote as the timeline.

Rules (spec section 8; ``docs/research/gdpr-request-requirements.md`` section 2)
----------------------------------------------------------------------------------
- Clock start: the date the request was sent.
- One month: the same day-number in the following month, or the last day of that month if that
  day does not exist (Reg. 1182/71 Art. 3(2)(c), EDPB 01/2022 paras. 160-161; ICO counting guidance).
- EU, ID or details asked: the clock is paused from the ask until the answer is sent, and the due
  date moves by the paused days (answer date minus ask date). Clarification of a broad Access
  Request pauses the same way (EDPB 01/2022 para. 159). Overlapping pauses count once.
- UK, ID or details asked: the month starts afresh from the answer (UK GDPR Art. 12A: the
  "relevant time" is the latest of receipt of the request and receipt of the requested identity
  information). Clarification of an Access Request: the days from ask to answer, both inclusive,
  do not count (UK GDPR Art. 12A(5)), so the due date moves by that many days.
- Extension: two further months, accepted only if announced on or before the last day of the first
  month (after the working-day roll and any pauses) and with reasons, and only once. Any other
  announcement is recorded and ignored.
- Working days: a due date on a Saturday, Sunday or public holiday of the Organization's country
  moves to the next working day. Unknown country, or one without bundled data: weekends only.
- Grace: overdue from 3 days after the due date. A reminder gives 14 days. Both are fixed.

Order of operations
-------------------
1. Clock start: the send date (UK: replaced by the date the requested ID or details were sent).
2. Months: add 1 month to the clock start, or 3 months when an extension was accepted. The
   extended period is counted as three months from the clock start, not two months from the
   end of the first month, because Art. 12(3) extends the one period "by two further months"
   (and it is the later of the two readings, so Unlist never calls an answer late too early).
3. Paused and excluded days: added to that date as calendar days. This is what "the due date
   moves by the paused days" means, and matches the ICO's worked example (received 14 May,
   clarification asked 15 May and answered 18 May: the one-month deadline is extended by four
   days, due 18 June).
4. Working-day roll: applied once, to the final date only. Reg. 1182/71 Art. 3(4) and the ICO
   both roll the last day of a period; rolling an intermediate date would let one weekend move
   the deadline twice.
5. Grace (3 days) and the reminder period (14 days) are plain calendar days added to the due
   date and to the reminder date; they are Unlist's own margins, not legal periods, so they are
   not rolled.

Decisions the law leaves open (decided by agent, see ticket #42)
-----------------------------------------------------------------
- An extension announced on the last day of the first month counts as within the month.
- EU: a question asked after the deadline has passed does not pause the clock (EDPB 01/2022
  para. 159 allows a suspension only if the Organization asked "without undue delay").
  UK: a clarification asked after the deadline has passed changes nothing (the excluded days lie
  outside the period); an ID request asked after the deadline still restarts the month, because
  Art. 12A sets no condition on when it is asked, and a step records that the earlier deadline
  had already passed.
- Only the first ``SENT`` event starts the clock; a bounced send should not be passed in.
- Events dated before the clock start, answers with no open question, and a repeated question
  while the same question is still open are recorded in the steps and otherwise ignored.
- Clarification events only apply to Access Requests; for a Removal Request they are recorded
  and ignored.
- While the clock is paused there is no due date (``due_date`` is ``None``): it depends on when
  the answer is sent.
"""

import calendar
import json
from dataclasses import dataclass
from datetime import date, timedelta
from enum import StrEnum
from functools import cache
from pathlib import Path

from django.utils.translation import gettext as _
from django.utils.translation import gettext_lazy, gettext_noop, ngettext

from unlist.core.texts import show

HOLIDAYS_FILE = Path(__file__).resolve().parent / "data" / "holidays.json"

GRACE_DAYS = 3
_SUBSTITUTE = "substitute day for "
REMINDER_DAYS = 14
EXTENSION_MONTHS = 2

_WEEKDAY_NAMES = ("Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday")
_WEEKDAYS = {name.lower(): number for number, name in enumerate(_WEEKDAY_NAMES)}
_COUNTRY_ALIASES = {"UK": "GB"}


class Jurisdiction(StrEnum):
    """Which rule book applies, by the Organization's Supervisory Authority."""

    EU = "EU"
    UK = "UK"


class RequestKind(StrEnum):
    ACCESS = "access"
    REMOVAL = "removal"


class EventKind(StrEnum):
    SENT = "sent"
    ID_OR_DETAILS_ASKED = "id_or_details_asked"
    ID_OR_DETAILS_ANSWERED = "id_or_details_answered"
    CLARIFICATION_ASKED = "clarification_asked"
    CLARIFICATION_ANSWERED = "clarification_answered"
    EXTENSION_ANNOUNCED = "extension_announced"
    REMINDER_SENT = "reminder_sent"


_ANSWER_TO_ASK = {
    EventKind.ID_OR_DETAILS_ANSWERED: EventKind.ID_OR_DETAILS_ASKED,
    EventKind.CLARIFICATION_ANSWERED: EventKind.CLARIFICATION_ASKED,
}
_ASK_WORDS = {
    EventKind.ID_OR_DETAILS_ASKED: gettext_lazy("proof of identity or further details"),
    EventKind.CLARIFICATION_ASKED: gettext_lazy("clarification of what the Access Request covers"),
}


@dataclass(frozen=True)
class Event:
    """One dated thing that happened to a request. ``with_reasons`` matters only for extensions."""

    kind: EventKind
    on: date
    with_reasons: bool = False


class ExtensionIgnoredReason(StrEnum):
    LATE = "late"
    NO_REASONS = "no_reasons"
    SECOND_EXTENSION = "second_extension"


@dataclass(frozen=True)
class ExtensionDecision:
    announced_on: date
    accepted: bool
    ignored_reason: ExtensionIgnoredReason | None = None


@dataclass(frozen=True)
class Step:
    """One line of the timeline: what happened on ``on`` and which rule was applied.

    ``moves_deadline`` is true when this step started, paused, restarted or moved the deadline.
    """

    on: date
    text: str
    moves_deadline: bool = False


@dataclass(frozen=True)
class Deadline:
    jurisdiction: Jurisdiction
    country: str | None
    """Normalised country code (``"UK"`` becomes ``"GB"``), or ``None``."""
    holidays_known: bool
    """Whether public holidays were applied; if false, only weekends were skipped."""
    clock_start: date
    """The day the current period runs from: the send date, or in the UK the date ID was sent."""
    due_date: date | None
    """``None`` while the clock is paused."""
    overdue_from: date | None
    reminder_due_date: date | None
    paused_since: date | None
    paused_by: tuple[EventKind, ...]
    """The unanswered questions keeping the clock paused (``*_ASKED`` kinds)."""
    extended: bool
    extensions: tuple[ExtensionDecision, ...]
    steps: tuple[Step, ...]

    @property
    def paused(self) -> bool:
        return self.paused_since is not None


# --- Calendar arithmetic -----------------------------------------------------------------


def add_months(start: date, months: int) -> date:
    """Same day-number ``months`` later, or the last day of that month if the day does not exist."""
    years, month_index = divmod(start.month - 1 + months, 12)
    year = start.year + years
    month = month_index + 1
    return date(year, month, min(start.day, calendar.monthrange(year, month)[1]))


def easter_sunday(year: int) -> date:
    """Western (Gregorian) Easter Sunday, by the anonymous Gregorian algorithm (Meeus/Jones/Butcher)."""
    a = year % 19
    b, c = divmod(year, 100)
    d, e = divmod(b, 4)
    f = (b + 8) // 25
    g = (b - f + 1) // 3
    h = (19 * a + b - d - g + 15) % 30
    i, k = divmod(c, 4)
    ell = (32 + 2 * e + 2 * i - h - k) % 7
    m = (a + 11 * h + 22 * ell) // 451
    month, day = divmod(h + ell - 7 * m + 114, 31)
    return date(year, month, day + 1)


def format_date(day: date) -> str:
    """The long form in the reader's language: ``Monday 5 October 2026``."""
    return show(day, "weekday")


# --- Public holidays ---------------------------------------------------------------------


@cache
def _holiday_rules() -> dict:
    with HOLIDAYS_FILE.open(encoding="utf-8") as fh:
        return json.load(fh)["countries"]


def normalise_country(country: str | None) -> str | None:
    if not country or not country.strip():
        return None
    code = country.strip().upper()
    return _COUNTRY_ALIASES.get(code, code)


def holiday_countries() -> frozenset[str]:
    """Country codes with bundled public-holiday data."""
    return frozenset(_holiday_rules())


def country_name(country: str) -> str:
    rules = _holiday_rules().get(country)
    return rules["name"] if rules else country


def _nth_weekday(year: int, month: int, weekday: int, nth: int) -> date:
    if nth > 0:
        first = date(year, month, 1)
        day = first + timedelta(days=(weekday - first.weekday()) % 7 + 7 * (nth - 1))
    else:
        last = date(year, month, calendar.monthrange(year, month)[1])
        day = last - timedelta(days=(last.weekday() - weekday) % 7 + 7 * (-nth - 1))
    if day.month != month:
        raise ValueError(f"no weekday number {nth} in {year}-{month:02d}")  # not shown
    return day


def _rule_date(rule: dict, year: int) -> date:
    kind = rule["rule"]
    if kind == "fixed":
        return date(year, rule["month"], rule["day"])
    if kind == "easter":
        return easter_sunday(year) + timedelta(days=rule["offset"])
    if kind == "nth_weekday":
        unless = rule.get("unless_day_falls_on")
        if unless:
            alternative = date(year, rule["month"], unless["day"])
            if alternative.weekday() == _WEEKDAYS[unless["weekday"]]:
                return alternative
        return _nth_weekday(year, rule["month"], _WEEKDAYS[rule["weekday"]], rule["nth"])
    if kind == "weekday_on_or_after":
        start = date(year, rule["month"], rule["day"])
        return start + timedelta(days=(_WEEKDAYS[rule["weekday"]] - start.weekday()) % 7)
    raise ValueError(f"unknown holiday rule {kind!r}")  # not shown


def _holiday_label(rule: dict) -> str:
    local = rule.get("local_name")
    return f"{rule['name']} ({local})" if local and local != rule["name"] else rule["name"]


@cache
def _holidays(country: str, year: int) -> dict[date, str]:
    rules = _holiday_rules().get(country)
    if rules is None:
        return {}
    found: dict[date, str] = {}
    substitutes: list[tuple[date, str]] = []
    for rule in rules["holidays"]:
        if not rule.get("from_year", year) <= year <= rule.get("until_year", year):
            continue
        day = _rule_date(rule, year)
        label = _holiday_label(rule)
        found[day] = f"{found[day]} / {label}" if day in found else label
        if rule.get("substitute"):
            substitutes.append((day, label))
    # England and Wales: a bank holiday on a weekend gets the next weekday that is not
    # already a holiday ("bank holiday in lieu"), e.g. Christmas on Saturday and Boxing Day
    # on Sunday give Monday 27 and Tuesday 28 December.
    for day, label in sorted(substitutes):
        if day.weekday() < 5:
            continue
        candidate = day + timedelta(days=1)
        while candidate.weekday() >= 5 or candidate in found:
            candidate += timedelta(days=1)
        found[candidate] = f"{_SUBSTITUTE}{label}"
    return found


def public_holidays(country: str | None, year: int) -> dict[date, str]:
    """Bundled public holidays (date -> English name) for one country and year; empty if unknown."""
    code = normalise_country(country)
    return dict(_holidays(code, year)) if code else {}


# The names in data/holidays.json, for the catalogue (a test compares the two).
_HOLIDAY_NAMES = (
    gettext_noop("All Saints' Day"),
    gettext_noop("Armistice Day"),
    gettext_noop("Ascension Day"),
    gettext_noop("Assumption Day"),
    gettext_noop("August bank holiday"),
    gettext_noop("Bastille Day"),
    gettext_noop("Boxing Day"),
    gettext_noop("Christmas Day"),
    gettext_noop("Christmas Eve"),
    gettext_noop("Constitution Day"),
    gettext_noop("Corpus Christi"),
    gettext_noop("Czech Statehood Day"),
    gettext_noop("Early May bank holiday"),
    gettext_noop("Easter Monday"),
    gettext_noop("Easter Sunday"),
    gettext_noop("Epiphany"),
    gettext_noop("Europe Day"),
    gettext_noop("Freedom Day"),
    gettext_noop("General Prayer Day"),
    gettext_noop("German Unity Day"),
    gettext_noop("Good Friday"),
    gettext_noop("Immaculate Conception"),
    gettext_noop("Independence Day"),
    gettext_noop("Independent Czechoslovak State Day"),
    gettext_noop("Jan Hus Day"),
    gettext_noop("June bank holiday"),
    gettext_noop("King's Day"),
    gettext_noop("Labour Day"),
    gettext_noop("Liberation Day"),
    gettext_noop("Maundy Thursday"),
    gettext_noop("May Day"),
    gettext_noop("May bank holiday"),
    gettext_noop("Midsummer Day"),
    gettext_noop("Midsummer Eve"),
    gettext_noop("National Day"),
    gettext_noop("New Year's Day"),
    gettext_noop("New Year's Day and Restoration Day of the Independent Czech State"),
    gettext_noop("New Year's Eve"),
    gettext_noop("October bank holiday"),
    gettext_noop("Portugal Day"),
    gettext_noop("Republic Day"),
    gettext_noop("Restoration of Independence"),
    gettext_noop("Saint Brigid's Day"),
    gettext_noop("Saint Francis of Assisi Day"),
    gettext_noop("Saint Patrick's Day"),
    gettext_noop("Saint Stephen's Day"),
    gettext_noop("Saints Cyril and Methodius Day"),
    gettext_noop("Second Day of Christmas"),
    gettext_noop("Spring bank holiday"),
    gettext_noop("St Stephen's Day"),
    gettext_noop("Struggle for Freedom and Democracy Day"),
    gettext_noop("Summer bank holiday"),
    gettext_noop("Swiss National Day"),
    gettext_noop("Victory in Europe Day"),
    gettext_noop("Whit Monday"),
    gettext_noop("Whit Sunday"),
)
_COUNTRY_NAMES = (
    gettext_noop("Austria"),
    gettext_noop("Belgium"),
    gettext_noop("Czechia"),
    gettext_noop("Denmark"),
    gettext_noop("Finland"),
    gettext_noop("France"),
    gettext_noop("Germany"),
    gettext_noop("Ireland"),
    gettext_noop("Italy"),
    gettext_noop("Luxembourg"),
    gettext_noop("Poland"),
    gettext_noop("Portugal"),
    gettext_noop("Spain"),
    gettext_noop("Sweden"),
    gettext_noop("Switzerland"),
    gettext_noop("the Netherlands"),
    gettext_noop("the United Kingdom (England and Wales)"),
)


def _spoken(label: str) -> str:
    """A holiday's label in the reader's language: ``Good Friday (Karfreitag)``, ``Karfreitag``."""
    if label.startswith(_SUBSTITUTE):
        return _("substitute day for {holiday}").format(holiday=_spoken(label.removeprefix(_SUBSTITUTE)))
    if " / " in label:
        return " / ".join(_spoken(part) for part in label.split(" / "))
    name, _bracket, local = label.partition(" (")
    known, local = _(name), local.removesuffix(")")
    return f"{known} ({local})" if local and local != known else known


def _non_working_reason(day: date, country: str | None) -> str | None:
    if day.weekday() >= 5:
        return _("a weekend day")
    if country:
        holiday = _holidays(country, day.year).get(day)
        if holiday:
            return _("a public holiday in {country}: {holiday}").format(
                country=_(country_name(country)), holiday=_spoken(holiday)
            )
    return None


def is_working_day(day: date, country: str | None) -> bool:
    return _non_working_reason(day, normalise_country(country)) is None


def next_working_day(day: date, country: str | None) -> date:
    """``day`` itself if it is a working day, else the first working day after it."""
    code = normalise_country(country)
    while _non_working_reason(day, code) is not None:
        day += timedelta(days=1)
    return day


# --- The engine --------------------------------------------------------------------------


def _days(n: int) -> str:
    return ngettext("{n} day", "{n} days", n).format(n=n)


class _Clock:
    """Running state while the events are replayed in date order."""

    def __init__(self, jurisdiction: Jurisdiction, country: str | None, kind: RequestKind):
        self.jurisdiction = jurisdiction
        self.country = country
        self.kind = kind
        self.start: date | None = None
        self.months = 1
        self.shift = 0
        self.open_asks: dict[EventKind, date] = {}
        self.pause_began: date | None = None  # EU: start of the current (merged) pause
        self.extensions: list[ExtensionDecision] = []
        self.reminder_due: date | None = None
        self.steps: list[Step] = []

    # Helpers

    @property
    def eu(self) -> bool:
        return self.jurisdiction is Jurisdiction.EU

    def law(self, eu: str, uk: str) -> str:
        return eu if self.eu else uk

    def step(self, on: date, text: str, moves: bool = False) -> None:
        self.steps.append(Step(on=on, text=text, moves_deadline=moves))

    def raw_due(self, months: int | None = None) -> date:
        return add_months(self.start, self.months if months is None else months) + timedelta(days=self.shift)

    def due(self, months: int | None = None) -> date:
        return next_working_day(self.raw_due(months), self.country)

    def due_sentence(self) -> str:
        if self.open_asks:
            return _("The clock stays paused while another question is unanswered.")
        return _("The period now ends on {date}.").format(date=format_date(self.raw_due()))

    # Events

    def sent(self, event: Event) -> None:
        when = format_date(event.on)
        if self.start is not None:
            text = _("Sent again on {date}. The clock still runs from the first send date, {start}.")
            self.step(event.on, text.format(date=when, start=format_date(self.start)))
            return
        self.start = event.on
        text = self.law(
            _(
                "Request sent on {date}; the clock starts on that day. Art. 12(3) GDPR: the Organization must answer "
                "within one month of receipt, counted under Reg. 1182/71 as EDPB Guidelines 01/2022 paras. 160-161 "
                "explain."
            ),
            _(
                "Request sent on {date}; the clock starts on that day. UK GDPR Arts. 12(3) and 12A: the Organization "
                "must answer within one month beginning with receipt, counted as the ICO's guidance explains."
            ),
        ).format(date=when)
        one_month = add_months(event.on, 1)
        if one_month.day != event.on.day:
            end = _("The month after has no day {day}, so the period ends on the last day of that month, {date}.")
        else:
            end = _("One month later is {date}.")
        self.step(event.on, f"{text} {end.format(day=event.on.day, date=format_date(one_month))}", moves=True)

    def asked(self, event: Event) -> None:
        values = {"what": _ASK_WORDS[event.kind], "date": format_date(event.on)}
        if event.kind is EventKind.CLARIFICATION_ASKED and self.kind is RequestKind.REMOVAL:
            text = _(
                "On {date} the Organization asked for {what}. A clarification only pauses the clock for an Access "
                "Request, so the deadline does not move."
            )
            self.step(event.on, text.format(**values))
            return
        if event.kind in self.open_asks:
            text = _(
                "On {date} the Organization asked again for {what} while the earlier question, of {earlier}, was "
                "still unanswered. The clock stays paused."
            )
            self.step(event.on, text.format(**values, earlier=format_date(self.open_asks[event.kind])))
            return
        passed_deadline = None
        if not self.open_asks and event.on > self.due():
            passed_deadline = self.due()
        if passed_deadline and (self.eu or event.kind is EventKind.CLARIFICATION_ASKED):
            text = self.law(
                _(
                    "On {date} the Organization asked for {what}, after the deadline of {deadline} had passed. This "
                    "does not pause the clock: a pause needs the question to be asked without undue delay (EDPB "
                    "Guidelines 01/2022 para. 159)."
                ),
                _(
                    "On {date} the Organization asked for {what}, after the deadline of {deadline} had passed. This "
                    "does not pause the clock: the days excluded by UK GDPR Art. 12A(5) would lie after the period "
                    "had already ended."
                ),
            )
            self.step(event.on, text.format(**values, deadline=format_date(passed_deadline)))
            return

        self.open_asks[event.kind] = event.on
        if self.eu:
            if self.pause_began is None:
                self.pause_began = event.on
            text = _(
                "On {date} the Organization asked for {what}. The clock is paused from this day until the answer is "
                "sent (EDPB Guidelines 01/2022 para. 159)."
            )
        elif event.kind is EventKind.ID_OR_DETAILS_ASKED:
            text = _(
                "On {date} the Organization asked for {what}. Under UK GDPR Art. 12A the month starts afresh on the "
                "day the requested information is received."
            )
            if passed_deadline:
                late = _(
                    "The deadline of {deadline} had already passed when it asked; UK GDPR Art. 12A still restarts "
                    "the month."
                )
                text += " " + late.format(deadline=format_date(passed_deadline))
        else:
            text = _(
                "On {date} the Organization asked for {what}. Under UK GDPR Art. 12A(5) the days from this day until "
                "the day the answer is received, both inclusive, do not count."
            )
        self.step(event.on, text.format(**values), moves=True)

    def answered(self, event: Event) -> None:
        ask_kind = _ANSWER_TO_ASK[event.kind]
        values = {"what": _ASK_WORDS[ask_kind], "date": format_date(event.on)}
        asked_on = self.open_asks.pop(ask_kind, None)
        if asked_on is None:
            text = _("On {date} the Subject answered about {what}. No question had paused the clock, so nothing moves.")
            self.step(event.on, text.format(**values))
            return
        parts = [
            _("On {date} the Subject answered the Organization's question of {asked} ({what}).").format(
                **values, asked=format_date(asked_on)
            )
        ]
        if self.eu:
            if not self.open_asks:
                paused, began = (event.on - self.pause_began).days, self.pause_began
                self.pause_began = None
                self.shift += paused
                parts.append(
                    _("The clock was paused from {began} to {date}, {days}, so the deadline moves by {days}.").format(
                        began=format_date(began), date=values["date"], days=_days(paused)
                    )
                )
        elif ask_kind is EventKind.ID_OR_DETAILS_ASKED:
            self.start = event.on
            self.shift = 0
            text = (
                _(
                    "Under UK GDPR Art. 12A this is the new start: the period is three months (one month and the "
                    "two-month extension) from {date}."
                )
                if self.months > 1
                else _("Under UK GDPR Art. 12A this is the new start: the period is one month from {date}.")
            )
            parts.append(text.format(date=values["date"]))
        else:
            counted_from = max(asked_on, self.start)
            excluded = (event.on - counted_from).days + 1 if event.on >= self.start else 0
            self.shift += excluded
            parts.append(
                _(
                    "The days from {began} to {date}, both inclusive, do not count (UK GDPR Art. 12A(5)): {days}, so "
                    "the deadline moves by {days}."
                ).format(began=format_date(counted_from), date=values["date"], days=_days(excluded))
            )
        self.step(event.on, " ".join([*parts, self.due_sentence()]), moves=True)

    def extension(self, event: Event) -> None:
        when = format_date(event.on)
        if any(decision.accepted for decision in self.extensions):
            self.extensions.append(ExtensionDecision(event.on, False, ExtensionIgnoredReason.SECOND_EXTENSION))
            text = _(
                "On {date} the Organization announced another extension. Only one extension of two months is allowed "
                "({law}), so it is recorded and ignored."
            )
            law = self.law(_("Art. 12(3) GDPR"), _("UK GDPR Art. 12A(3)"))
            self.step(event.on, text.format(date=when, law=law))
            return

        first_month_end = None if self.open_asks else self.due(months=1)
        late = first_month_end is not None and event.on > first_month_end
        rule = self.law(
            _(
                "Art. 12(3) GDPR allows two further months only if the Organization says so within one month of "
                "receipt, with the reasons."
            ),
            _(
                "UK GDPR Art. 12A(3)-(4) allows two further months only if the Organization says so before the end of "
                "the first month, stating the reasons."
            ),
        )
        if late or not event.with_reasons:
            reason = ExtensionIgnoredReason.LATE if late else ExtensionIgnoredReason.NO_REASONS
            self.extensions.append(ExtensionDecision(event.on, False, reason))
            if late and not event.with_reasons:
                text = _(
                    "On {date} the Organization announced an extension, but it came after the first month ended on "
                    "{end} and it gave no reasons for the delay."
                )
            elif late:
                text = _(
                    "On {date} the Organization announced an extension, but it came after the first month ended on "
                    "{end}."
                )
            else:
                text = _("On {date} the Organization announced an extension, but it gave no reasons for the delay.")
            end = format_date(first_month_end) if first_month_end else ""
            ignored = _("So the extension is recorded and ignored.")
            self.step(event.on, " ".join([text.format(date=when, end=end), rule, ignored]))
            return

        self.extensions.append(ExtensionDecision(event.on, True))
        self.months = 1 + EXTENSION_MONTHS
        if first_month_end is None:
            text = _(
                "On {date} the Organization announced an extension with reasons, while the clock was paused, so "
                "within the first month."
            ).format(date=when)
        else:
            text = _(
                "On {date} the Organization announced an extension with reasons, within the first month, which ended "
                "on {end}."
            ).format(date=when, end=format_date(first_month_end))
        now = _("The period is now three months from {start}.").format(start=format_date(self.start))
        self.step(event.on, " ".join([text, rule, now, self.due_sentence()]), moves=True)

    def reminder(self, event: Event) -> None:
        self.reminder_due = event.on + timedelta(days=REMINDER_DAYS)
        text = _(
            "Reminder sent on {date}, giving the Organization {days} days, until {until}. This does not change the "
            "legal deadline."
        )
        self.step(
            event.on,
            text.format(date=format_date(event.on), days=REMINDER_DAYS, until=format_date(self.reminder_due)),
        )

    def finish(self) -> Deadline:
        due = overdue = paused_since = None
        if self.open_asks:
            paused_since = self.pause_began if self.eu else min(self.open_asks.values())
            text = _(
                "The clock has been paused since {date}, waiting for the Subject to send {what}. The deadline is set "
                "again once the answer is sent."
            )
            waiting = _(" and ").join(str(_ASK_WORDS[kind]) for kind in self.open_asks)
            self.step(paused_since, text.format(date=format_date(paused_since), what=waiting))
        else:
            raw = self.raw_due()
            due = next_working_day(raw, self.country)
            if self.country is None:
                self.step(raw, _("The Organization's country is unknown, so only weekends count as non-working days."))
            elif self.country not in holiday_countries():
                text = _(
                    "Unlist has no public holidays for country {country}, so only weekends count as non-working days."
                )
                self.step(raw, text.format(country=self.country))
            if due != raw:
                skipped = []
                day = raw
                while day < due:
                    skipped.append(
                        _("{date} is {reason}").format(
                            date=format_date(day), reason=_non_working_reason(day, self.country)
                        )
                    )
                    day += timedelta(days=1)
                text = _(
                    "{skipped}. A deadline on a weekend or public holiday moves to the next working day ({law}): the "
                    "deadline is {date}."
                )
                law = self.law(_("Reg. 1182/71 Art. 3(4), EDPB Guidelines 01/2022 para. 161"), _("ICO guidance"))
                self.step(raw, text.format(skipped="; ".join(skipped), law=law, date=format_date(due)), moves=True)
            else:
                self.step(raw, _("{date} is a working day, so the deadline is {date}.").format(date=format_date(due)))
            overdue = due + timedelta(days=GRACE_DAYS)
            text = _(
                "Unlist treats the request as overdue from {date}, {days} days after the deadline, to allow for "
                "differences in counting."
            )
            self.step(due, text.format(date=format_date(overdue), days=GRACE_DAYS))
        return Deadline(
            jurisdiction=self.jurisdiction,
            country=self.country,
            holidays_known=self.country in holiday_countries() if self.country else False,
            clock_start=self.start,
            due_date=due,
            overdue_from=overdue,
            reminder_due_date=self.reminder_due,
            paused_since=paused_since,
            paused_by=tuple(self.open_asks),
            extended=self.months > 1,
            extensions=tuple(self.extensions),
            steps=tuple(self.steps),
        )


def compute_deadline(
    jurisdiction: Jurisdiction | str,
    country: str | None,
    events: list[Event] | tuple[Event, ...],
    *,
    kind: RequestKind | str = RequestKind.ACCESS,
) -> Deadline:
    """Replay a request's events and work out its deadline.

    ``events`` may come in any order; they are sorted by date, keeping the given order for events on
    the same day. Raises ``ValueError`` if no event is ``SENT``: an unsent request has no deadline.
    """
    jurisdiction = Jurisdiction(jurisdiction)
    clock = _Clock(jurisdiction, normalise_country(country), RequestKind(kind))
    # Sort by date; on the same day a send comes first, otherwise the given order is kept.
    ordered = sorted(
        (Event(EventKind(event.kind), event.on, event.with_reasons) for event in events),
        key=lambda event: (event.on, event.kind is not EventKind.SENT),
    )
    first_sent = next((event for event in ordered if event.kind is EventKind.SENT), None)
    if first_sent is None:
        raise ValueError("the request was never sent, so it has no deadline")  # not shown

    handlers = {
        EventKind.SENT: clock.sent,
        EventKind.ID_OR_DETAILS_ASKED: clock.asked,
        EventKind.CLARIFICATION_ASKED: clock.asked,
        EventKind.ID_OR_DETAILS_ANSWERED: clock.answered,
        EventKind.CLARIFICATION_ANSWERED: clock.answered,
        EventKind.EXTENSION_ANNOUNCED: clock.extension,
        EventKind.REMINDER_SENT: clock.reminder,
    }
    for event in ordered:
        if clock.start is None and event is not first_sent:
            text = _("Something recorded for {date} lies before the request was sent, and is ignored.")
            clock.step(event.on, text.format(date=format_date(event.on)))
            continue
        handlers[event.kind](event)
    return clock.finish()
