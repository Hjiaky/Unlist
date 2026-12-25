# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Complaint drafts (spec section 9, ticket #52). Unlist drafts; the Subject lodges.

``services.draft_complaint`` moves a Case to "Complaint draft" (only where the lifecycle allows
it: gentle first) and runs ``on_complaint_drafted``, which records where the Complaint starts.
The text itself is built on demand by ``build_complaint`` from the Case's history, so it always
matches the events; when the Subject marks it lodged (``mark_lodged``), the text is kept in the
"Complaint lodged" event. Nothing is stored outside ``CaseEvent.details`` and ``Attachment``.

Rules (decided by agent, ticket #52; each can be overturned)
--------------------------------------------------------------
- **Which law**: the one the request invoked (``services.case_law``). An authority only
  enforces its own, so a request under UK law goes to the Information Commission wherever the
  Subject lives, and one under the EU GDPR never goes to the UK or the Swiss authority.
- **Which Supervisory Authority** (``select_authority``): the Subject's own, by their country of
  residence, from the bundled authority records. A Subject living outside the EU and the EEA gets
  the authority of the Organization's country instead.
  - One authority for the country (every country but Germany): that one.
  - Germany has one authority per Land plus the federal one, and Unlist does not know the
    Subject's Land. Church and broadcasting authorities and Bavaria's public-sector authority
    (``DE_NOT_GENERAL``) are left out. Then, in this order: the Operator's choice for this Case;
    the Organization's own authority from its record, if it is a German one (the federal BfDI is
    picked only this way, because it is responsible only for telecoms and postal companies and
    federal bodies); the authority chosen for an earlier Complaint of the same Subject; else no
    authority, and the Operator chooses from the German ones.
  - The UK: the GB record, shown as "Information Commission" (it replaced the Information
    Commissioner's Office on 30 September 2026; the bundled record still has the old name).
  - No record for that country: no authority; the Operator chooses from all of them
    (Art. 77(1) GDPR also allows the authority where the Subject works or where the infringement
    happened).
- **Language** (``complaint_language``): German for Subjects living in Germany, Austria or
  Liechtenstein, English otherwise. A Complaint to the UK regulator is always English.
- **UK first step**: a Subject whose Case runs under UK law is first offered the short complaint
  to the Organization under DPA 2018 s.164A
  (``uk_complaint_to_organization``). It is handed over, never sent by Unlist; one click skips
  it. The regulator draft follows once the Organization's answer is recorded, or 30 days after
  the s.164A complaint was sent.
- **Timeline**: one short line per event of the Case, plus the end of the period for the answer.
  How the deadline was worked out stays on the Case page: it is Unlist's own reasoning.
- **PDF**: no PDF library (that would be a new dependency). The Complaint page prints cleanly
  (``@media print`` in ``complaints.css``), so the browser can print it or save it as PDF.
- **Evidence bundle**: a ``.zip`` (standard library) with ``complaint.txt``, every sent draft
  (``.eml`` with headers for email, ``.txt`` for web forms and letters), the s.164A complaint, and
  the stored replies.
"""

import io
import zipfile
from collections.abc import Callable
from dataclasses import dataclass, field
from datetime import date, timedelta
from email.message import EmailMessage
from email.utils import format_datetime, formataddr
from enum import StrEnum

from django.db import transaction
from django.utils import timezone
from django.utils.translation import gettext as _

from unlist.cases import drafting, lifecycle, sending, storage, templating
from unlist.cases.deadlines import REMINDER_DAYS, Jurisdiction
from unlist.cases.lifecycle import Action, DraftKind, State
from unlist.cases.models import CaseEvent, Draft
from unlist.core.texts import T, add

GERMAN_COUNTRIES = frozenset({"DE", "AT", "LI"})
UK_COUNTRIES = frozenset({"GB", "UK"})
UK_AUTHORITY = "gbico"
# Authorities that do not enforce the EU GDPR.
NOT_EU_GDPR = frozenset({UK_AUTHORITY, "chedoeb"})
# German authority records that do not take a resident's complaint about an Organization in
# general: church data protection, broadcasting, and the Bavarian authority for public bodies.
DE_NOT_GENERAL = frozenset(
    {"dekathbayddsb", "dekathdsz", "dekathffdsz", "dekathnordddsb", "dekathostddsb", "deekdbfd", "derf", "derfdw"}
    | {"debayldb"}
)
DISPLAY_NAMES = {UK_AUTHORITY: "Information Commission"}
UK_WAIT_DAYS = 30
COMPLAINT_STATES = (State.COMPLAINT_DRAFT, State.COMPLAINT_LODGED)

STAGE_KEY = "complaint_stage"
AUTHORITY_KEY = "complaint_authority"
UK_MESSAGE_ID_KEY = "uk_message_id"
NO_AUTHORITY = {"en": "[choose the Supervisory Authority]", "de": "[Aufsichtsbehörde auswählen]"}


class Stage(StrEnum):
    UK_ORGANIZATION = "uk_organization"
    """The s.164A complaint to the Organization is offered."""
    UK_SKIPPED = "uk_organization_skipped"
    UK_SENT = "uk_organization_sent"
    UK_ANSWERED = "uk_organization_answered"
    AUTHORITY = "authority"
    """Straight to the Supervisory Authority."""


class Ground(StrEnum):
    MISSED_DEADLINE = "missed_deadline"
    REFUSAL = "refusal"
    ID_DEMAND = "id_demand"
    RELISTED = "relisted"


def _error(message):
    from unlist.cases import services

    return services.CaseError(message)


def _today(on):
    return on or timezone.localdate()


# --- Authority and language --------------------------------------------------------------


@dataclass(frozen=True)
class AuthorityChoice:
    authority: object | None
    """The SupervisoryAuthority the Complaint is addressed to, or None until the Operator chooses."""
    candidates: tuple
    """The authorities the Operator may choose from."""
    rule: str
    """Why this authority (or why a choice is needed), in plain words."""

    @property
    def name(self) -> str:
        return authority_name(self.authority) if self.authority else ""

    @property
    def options(self) -> list[tuple[str, str]]:
        """(slug, display name) of the candidates, for a chooser."""
        return [(authority.slug, authority_name(authority)) for authority in self.candidates]


def authority_name(authority) -> str:
    return DISPLAY_NAMES.get(authority.slug, authority.name)


def subject_country(subject) -> str:
    code = (subject.country or "").strip().upper()
    return "GB" if code == "UK" else code


def complaint_language(subject) -> str:
    """German for Subjects living in Germany, Austria or Liechtenstein, English otherwise."""
    return "de" if subject_country(subject) in GERMAN_COUNTRIES else "en"


def _remembered_authority(subject, slugs) -> str | None:
    """The authority the Operator chose for an earlier Complaint of this Subject, if still a candidate."""
    events = CaseEvent.objects.filter(case__subject=subject, kind=CaseEvent.Kind.NOTE).order_by(
        "-occurred_on", "-recorded_at", "-id"
    )
    for event in events:
        slug = event.details.get(AUTHORITY_KEY)
        if slug in slugs:
            return slug
    return None


def select_authority(subject, organization, chosen: str = "", *, law: str = "") -> AuthorityChoice:
    """The Supervisory Authority a Complaint goes to (see the module docstring for the rule).

    ``law`` is the one the Case's request invoked (``services.case_law``).
    """
    from unlist.organizations.models import SupervisoryAuthority

    everything = list(SupervisoryAuthority.objects.order_by("name"))
    if (law or drafting.jurisdiction_for(organization, subject)) == Jurisdiction.UK:
        uk = next((a for a in everything if a.slug == UK_AUTHORITY), None)
        return AuthorityChoice(
            uk,
            (uk,) if uk else (),
            _("The request was made under UK law, which the Information Commission enforces."),
        )
    everything = [a for a in everything if a.slug not in NOT_EU_GDPR]
    country, own_country = subject_country(subject), True
    if country in UK_COUNTRIES or drafting.outside_gdpr(subject):
        country, own_country = drafting.country_for(organization) or "", False
    in_country = [a for a in everything if country and country.lower() in [c.lower() for c in a.countries or []]]
    if country == "DE":
        in_country = [a for a in in_country if a.slug not in DE_NOT_GENERAL]
    pool = in_country or everything
    by_slug = {a.slug: a for a in pool}
    candidates = tuple(pool)
    if chosen and chosen in by_slug:
        return AuthorityChoice(by_slug[chosen], candidates, _("Chosen by the Operator."))
    if len(in_country) == 1:
        text = (
            _("The Supervisory Authority of the Subject's country of residence ({country}).")
            if own_country
            else _("The Supervisory Authority of the Organization's country ({country}).")
        )
        return AuthorityChoice(in_country[0], candidates, text.format(country=country))
    if not in_country:
        return AuthorityChoice(
            None,
            candidates,
            _(
                "Unlist knows no Supervisory Authority for this country ({country}). Choose one: Art. 77(1) GDPR "
                "allows the authority where the Subject lives or works, or where the infringement took place."
            ).format(country=country or _("not set")),
        )
    own = (getattr(organization, "supervisory_authority", "") or "").strip().lower()
    if own in by_slug:
        return AuthorityChoice(
            by_slug[own], candidates, _("The German authority responsible for this Organization, from its record.")
        )
    remembered = _remembered_authority(subject, by_slug)
    if remembered:
        return AuthorityChoice(by_slug[remembered], candidates, _("The authority chosen for an earlier Complaint."))
    return AuthorityChoice(
        None,
        candidates,
        _(
            "Germany has a data-protection authority for each Land. Choose the one of the Land of the Subject's home. "
            "The federal authority (BfDI) is only responsible for telecoms and postal companies and federal bodies."
        )
        if own_country
        else _(
            "Germany has a data-protection authority for each Land. Choose the one of the Land of the Organization's "
            "seat. The federal authority (BfDI) is only responsible for telecoms and postal companies and federal "
            "bodies."
        ),
    )


# --- Reading the Case --------------------------------------------------------------------


def _events(case) -> list[CaseEvent]:
    return list(case.events.order_by("occurred_on", "recorded_at", "id"))


def _drafted_index(events) -> int | None:
    for index in range(len(events) - 1, -1, -1):
        if events[index].kind == CaseEvent.Kind.COMPLAINT_DRAFTED:
            return index
    return None


def _history(case, events) -> list[CaseEvent]:
    """The events the Complaint is about: those before the latest "Complaint drafted", if drafted."""
    index = _drafted_index(events) if case.state in COMPLAINT_STATES else None
    return list(events) if index is None else events[:index]


def _since_drafted(events) -> list[CaseEvent]:
    index = _drafted_index(events)
    return [] if index is None else events[index:]


_ROUND_STARTS = (DraftKind.ACCESS_REQUEST, DraftKind.REMOVAL_REQUEST, DraftKind.RECONSIDER)


def _sent_kind(event) -> str | None:
    return event.details.get("draft_kind") if event.kind == CaseEvent.Kind.SENT else None


def complaint_ground(case, events=None) -> Ground | None:
    """What the Complaint is about, from the latest decisive event before it."""
    history = _history(case, events if events is not None else _events(case))
    # As recorded: an answer imported late lies before the missed deadline by its date, but it was
    # the last thing that became known, and the Complaint may not deny it.
    history.sort(key=lambda event: event.pk)
    suppression_before = [i for i, e in enumerate(history) if e.suppression_confirmed]
    for index in range(len(history) - 1, -1, -1):
        kind = history[index].kind
        if kind == CaseEvent.Kind.REFUSED:
            return Ground.REFUSAL
        if kind == CaseEvent.Kind.ID_OR_DETAILS_ASKED:
            return Ground.ID_DEMAND
        if kind == CaseEvent.Kind.LISTING_FOUND and any(i < index for i in suppression_before):
            return Ground.RELISTED
        if kind == CaseEvent.Kind.OVERDUE:
            # Silence after a reconsider reply: the Organization did answer the request itself, so
            # the Complaint is about that answer.
            rounds = [_sent_kind(event) for event in history[:index] if _sent_kind(event) in _ROUND_STARTS]
            return Ground.REFUSAL if rounds and rounds[-1] == DraftKind.RECONSIDER else Ground.MISSED_DEADLINE
    return None


def check_allowed(case) -> None:
    """Gentle first: raise ``IllegalStep`` unless the Case has, or may now have, a Complaint."""
    from unlist.cases import services

    if case.state in COMPLAINT_STATES:
        return
    result = lifecycle.transition(services.case_state(case), Action.DRAFT_COMPLAINT)
    if not result.ok:
        raise services.IllegalStep(result.error)


def _latest(events, kind) -> CaseEvent | None:
    return max((event for event in events if event.kind == kind), key=lambda event: event.pk, default=None)


@dataclass
class _Facts:
    """What the texts need, gathered once."""

    case: object
    lang: str
    law: str
    ground: Ground | None
    request_event: CaseEvent | None = None
    request_draft: Draft | None = None
    request_kind: str = DraftKind.ACCESS_REQUEST
    reminders: list = field(default_factory=list)
    pushbacks: list = field(default_factory=list)
    asks: list = field(default_factory=list)
    clarifications: list = field(default_factory=list)
    reconsiders: list = field(default_factory=list)
    refusal: CaseEvent | None = None
    suppression: CaseEvent | None = None
    listing: CaseEvent | None = None
    last_overdue: CaseEvent | None = None
    deadline: object = None
    uk_sent: CaseEvent | None = None
    uk_answered: CaseEvent | None = None
    current: list = field(default_factory=list)
    """The events since the current request was sent."""
    replies: int = 0
    """Answers in this request's round, whatever they said."""
    reply_files: int = 0

    def sent(self, kind) -> list:
        return [event for event in self.current if _sent_kind(event) == kind]

    def replied_since(self, event) -> bool:
        """Whether the Organization said anything after ``event``, by the day or by the order recorded."""
        later = (e for e in self.current if e.kind in REPLY_KINDS and e.pk != event.pk)
        return any(e.pk > event.pk or e.occurred_on > event.occurred_on for e in later)

    def d(self, day) -> str:
        return drafting.format_date(day, self.lang)


REPLY_KINDS = (
    CaseEvent.Kind.NOTHING_HELD,
    CaseEvent.Kind.LISTING_FOUND,
    CaseEvent.Kind.REMOVED,
    CaseEvent.Kind.REFUSED,
    CaseEvent.Kind.ID_OR_DETAILS_ASKED,
    CaseEvent.Kind.CLARIFICATION_ASKED,
    CaseEvent.Kind.EXTENSION_ANNOUNCED,
)


def _law_name(case, lang) -> str:
    """How the texts cite the law the request invoked."""
    from unlist.cases import services

    if services.case_law(case) == Jurisdiction.UK:
        return "UK GDPR"
    return "DSGVO" if lang == "de" else "GDPR"


def _facts(case, lang, events) -> _Facts:
    from unlist.cases import services

    history = _history(case, events)
    facts = _Facts(case=case, lang=lang, law=_law_name(case, lang), ground=complaint_ground(case, events))
    start = 0
    for index, event in enumerate(history):
        if _sent_kind(event) in (DraftKind.ACCESS_REQUEST, DraftKind.REMOVAL_REQUEST):
            facts.request_event, start = event, index
    if facts.request_event is not None:
        facts.request_kind = _sent_kind(facts.request_event)
        facts.request_draft = case.drafts.filter(pk=facts.request_event.details.get("draft")).first()
    current = facts.current = history[start:]
    facts.reminders = [e for e in current if _sent_kind(e) == DraftKind.REMINDER]
    facts.pushbacks = [e for e in current if _sent_kind(e) == DraftKind.ID_PUSHBACK]
    facts.reconsiders = [e for e in current if _sent_kind(e) == DraftKind.RECONSIDER]
    facts.asks = [e for e in current if e.kind == CaseEvent.Kind.ID_OR_DETAILS_ASKED]
    facts.clarifications = [e for e in current if e.kind == CaseEvent.Kind.CLARIFICATION_ASKED]
    facts.refusal = _latest(current, CaseEvent.Kind.REFUSED)
    facts.listing = _latest(current, CaseEvent.Kind.LISTING_FOUND)
    facts.last_overdue = _latest(current, CaseEvent.Kind.OVERDUE)
    facts.suppression = next((e for e in reversed(history) if e.suppression_confirmed), None)
    facts.replies = sum(1 for e in current if e.kind in REPLY_KINDS)
    facts.reply_files = sum(1 for a in case.attachments.all() if storage.attachment_path(a).is_file())
    facts.deadline = services.case_deadline(case)
    for event in _since_drafted(events):
        stage = event.details.get(STAGE_KEY)
        if stage == Stage.UK_SENT:
            facts.uk_sent = event
        elif stage == Stage.UK_ANSWERED:
            facts.uk_answered = event
    return facts


def _sender(case, facts=None) -> str:
    from unlist.cases import services

    if facts is not None and facts.request_draft is not None:
        return facts.request_draft.sender
    draft = case.drafts.filter(status=Draft.Status.SENT).order_by("-id").first()
    return draft.sender if draft else services._sender(case.subject)


# --- Texts -------------------------------------------------------------------------------

_REQUEST_WORDS = {
    "en": {
        DraftKind.ACCESS_REQUEST: "access request (Article 15 {law})",
        DraftKind.REMOVAL_REQUEST: "erasure request (Article 17 {law})",
    },
    "de": {
        DraftKind.ACCESS_REQUEST: "Auskunftsersuchen (Art. 15 {law})",
        DraftKind.REMOVAL_REQUEST: "Löschersuchen (Art. 17 {law})",
    },
}
_KIND_WORDS = {
    "en": {
        DraftKind.ACCESS_REQUEST: "Access request",
        DraftKind.REMOVAL_REQUEST: "Erasure request",
        DraftKind.REMINDER: "Reminder",
        DraftKind.DETAILS_REPLY: "Reply to the organisation's question",
        DraftKind.ID_PUSHBACK: "Reply to the demand for proof of identity",
        DraftKind.ID_COPY_REPLY: "Reply with a copy of my identity document",
        DraftKind.RECONSIDER: "Request to look at the answer again",
    },
    "de": {
        DraftKind.ACCESS_REQUEST: "Auskunftsersuchen",
        DraftKind.REMOVAL_REQUEST: "Löschersuchen",
        DraftKind.REMINDER: "Erinnerung",
        DraftKind.DETAILS_REPLY: "Antwort auf die Rückfrage",
        DraftKind.ID_PUSHBACK: "Antwort auf die Forderung nach einem Identitätsnachweis",
        DraftKind.ID_COPY_REPLY: "Antwort mit einer Kopie meines Ausweisdokuments",
        DraftKind.RECONSIDER: "Bitte um erneute Prüfung der Antwort",
    },
}


def _request_words(facts) -> str:
    kind = facts.request_kind if facts.request_kind in _REQUEST_WORDS["en"] else DraftKind.ACCESS_REQUEST
    return _REQUEST_WORDS[facts.lang][kind].format(law=facts.law)


def _how(event, drafts, lang) -> str:
    channel = event.details.get("channel", "email")
    recipient = event.details.get("recipient", "")
    draft = drafts.get(event.details.get("draft"))
    sender = event.details.get("sender") or (draft.sender if draft else "")
    if channel == Draft.Channel.WEBFORM:
        return f"über das Webformular {recipient}" if lang == "de" else f"through the web form {recipient}"
    if channel == Draft.Channel.LETTER:
        return "per Post" if lang == "de" else "by post"
    if lang == "de":
        return f"von {sender} an {recipient}"
    return f"from {sender} to {recipient}"


def _event_line(event, drafts, facts) -> str | None:
    lang, law, kind = facts.lang, facts.law, event.kind
    de = lang == "de"
    sent = _sent_kind(event)
    if sent:
        how = _how(event, drafts, lang)
        words = {
            DraftKind.ACCESS_REQUEST: (
                "Auskunftsersuchen (Art. 15 {law}) gesendet",
                "Access request (Article 15 {law}) sent",
            ),
            DraftKind.REMOVAL_REQUEST: (
                "Löschersuchen (Art. 17 {law}) gesendet",
                "Erasure request (Article 17 {law}) sent",
            ),
            DraftKind.REMINDER: ("Erinnerung gesendet", "Reminder sent"),
            DraftKind.DETAILS_REPLY: ("Die Rückfrage beantwortet", "Answered the organisation's question,"),
            DraftKind.ID_PUSHBACK: (
                "Auf die Forderung nach einem Identitätsnachweis geantwortet und andere Wege der Bestätigung angeboten",
                "Replied to the demand for proof of identity, offering other ways to confirm my identity,",
            ),
            DraftKind.ID_COPY_REPLY: (
                "Eine Kopie meines Ausweisdokuments gesendet",
                "Sent a copy of my identity document,",
            ),
            DraftKind.RECONSIDER: (
                "Um erneute Prüfung der Antwort gebeten",
                "Asked the organisation to look at its answer again,",
            ),
        }.get(sent)
        if words is None:
            return None
        text = words[0 if de else 1].format(law=law)
        if sent == DraftKind.REMINDER:
            until = facts.d(event.occurred_on + timedelta(days=REMINDER_DAYS))
            if de:
                return f"{text} ({how}), mit einer Frist von {REMINDER_DAYS} Tagen bis {until}."
            return f"{text} {how}, giving the organisation {REMINDER_DAYS} days, until {until}."
        return f"{text} ({how})." if de else f"{text} {how}."
    if kind == CaseEvent.Kind.NOTHING_HELD:
        return (
            "Der Verantwortliche antwortete, er verarbeite keine Daten über mich."
            if de
            else "The organisation answered that it holds no personal data about me."
        )
    if kind == CaseEvent.Kind.LISTING_FOUND:
        return (
            "Der Verantwortliche übersandte die über mich gespeicherten Daten."
            if de
            else "The organisation sent the personal data it holds about me."
        )
    if kind == CaseEvent.Kind.REMOVED:
        if de:
            text = "Der Verantwortliche bestätigte die Löschung meiner Daten."
            if event.suppression_confirmed:
                text += " Er bestätigte, einen minimalen Sperrvermerk zu führen, damit er mich nicht erneut aufnimmt."
            return text
        text = "The organisation confirmed the erasure of my personal data."
        if event.suppression_confirmed:
            text += " It confirmed that it keeps a minimal suppression record so that it does not list me again."
        return text
    if kind == CaseEvent.Kind.REFUSED:
        exception = " ".join((event.exception_text or "").split())
        if de:
            return (
                f"Der Verantwortliche lehnte ab oder erfüllte nur teilweise und berief sich auf: „{exception}“."
                if exception
                else "Der Verantwortliche lehnte ab oder erfüllte nur teilweise, ohne einen Rechtsgrund zu nennen."
            )
        return (
            f"The organisation refused, or complied only in part, relying on: “{exception}”."
            if exception
            else "The organisation refused, or complied only in part, without naming a legal reason."
        )
    if kind == CaseEvent.Kind.ID_OR_DETAILS_ASKED:
        return (
            "Der Verantwortliche verlangte einen Identitätsnachweis oder weitere Angaben."
            if de
            else "The organisation asked for proof of identity or further details."
        )
    if kind == CaseEvent.Kind.CLARIFICATION_ASKED:
        return (
            "Der Verantwortliche fragte, auf welche Daten sich meine Anfrage bezieht."
            if de
            else "The organisation asked which data my request is about."
        )
    if kind == CaseEvent.Kind.EXTENSION_ANNOUNCED:
        reasons = bool(event.details.get("with_reasons"))
        if de:
            how = "unter Angabe von Gründen" if reasons else "ohne Angabe von Gründen"
            return f"Der Verantwortliche kündigte {how} eine Fristverlängerung an."
        return "The organisation announced an extension of the deadline" + (
            " with reasons." if reasons else " without giving reasons."
        )
    if kind == CaseEvent.Kind.BOUNCE:
        return (
            "Die E-Mail kam als unzustellbar zurück."
            if de
            else "The email bounced; the organisation did not receive it."
        )
    stage = event.details.get(STAGE_KEY)
    if stage == Stage.UK_SENT:
        how = _how(event, drafts, "en")
        return f"Complaint to the organisation under section 164A of the Data Protection Act 2018 sent {how}."
    if stage == Stage.UK_ANSWERED:
        return "The organisation answered the complaint under section 164A of the Data Protection Act 2018."
    return None


def _deadline_lines(deadline, facts) -> list[tuple[date, str]]:
    de, law = facts.lang == "de", facts.law
    if deadline is None:
        return []
    if deadline.paused:
        text = (
            "Seit diesem Tag ist die Frist angehalten, weil der Verantwortliche einen Identitätsnachweis oder weitere "
            "Angaben verlangt."
            if de
            else "The period for the answer has been paused since this day, because the organisation asks for proof of "
            "identity or further details."
        )
        return [(deadline.paused_since, text)]
    if de:
        extended = ", nach einer Verlängerung um zwei Monate" if deadline.extended else ""
        return [(deadline.due_date, f"Ende der Frist für die Antwort (Art. 12 Abs. 3 {law}){extended}.")]
    extended = ", after an extension of two months" if deadline.extended else ""
    return [(deadline.due_date, f"End of the period for the answer (Article 12(3) {law}){extended}.")]


def timeline(case, facts, events) -> list[str]:
    """Dated lines, oldest first: the Case's events and the end of the period for the answer."""
    history = _history(case, events) + [e for e in _since_drafted(events) if e.details.get(STAGE_KEY)]
    drafts = {draft.pk: draft for draft in case.drafts.all()}
    entries = []
    for event in history:
        text = _event_line(event, drafts, facts)
        if text:
            entries.append((event.occurred_on, 0, text))
    # The deadline matters for a missed deadline and for an ID demand; after a refusal or a
    # returned Listing the Organization did answer, so its deadline would only add noise.
    if facts.ground in (Ground.MISSED_DEADLINE, Ground.ID_DEMAND):
        entries.extend((day, 1, text) for day, text in _deadline_lines(facts.deadline, facts))
    entries.sort(key=lambda entry: (entry[0], entry[1]))
    return [f"{facts.d(day)}: {text}" for day, _order, text in entries]


def _answers(facts, who: str) -> str:
    """What the Organization answered and what came of asking again, in the order it became known.

    ``who`` is ``"it"`` for the Supervisory Authority, ``"you"`` for the letter to the Organization.
    """
    de, d = facts.lang == "de" and who == "it", facts.d
    org = facts.case.organization.name
    kinds = (CaseEvent.Kind.REFUSED, CaseEvent.Kind.LISTING_FOUND)
    story = [e for e in facts.current if e.kind in kinds or _sent_kind(e) == DraftKind.RECONSIDER]
    story.sort(key=lambda event: event.pk)
    text, refused = "", False
    for index, event in enumerate(story):
        day = d(event.occurred_on)
        objected = any(_sent_kind(later) for later in story[index + 1 :])  # the Subject asked for the rest
        if event.kind == CaseEvent.Kind.REFUSED:
            exception = " ".join((event.exception_text or "").split()).rstrip(".")
            if de:
                text += f" Am {day} hat {org} es {'erneut ' if refused else ''}abgelehnt oder nur teilweise erfüllt"
                text += (
                    f" und sich dabei auf Folgendes berufen: „{exception}“."
                    if exception
                    else ", ohne einen Rechtsgrund zu nennen."
                )
            else:
                what = "refused my request" if who == "you" else "refused"
                text += f" On {day} {who} {'again ' if refused else ''}{what}, or complied only in part,"
                text += f" relying on: “{exception}”." if exception else " without naming a legal reason."
            refused = True
        elif event.kind == CaseEvent.Kind.LISTING_FOUND:
            if de:
                text += f" Am {day} hat {org} geantwortet{', aus meiner Sicht aber unvollständig' if objected else ''}."
            else:
                text += f" On {day} {who} answered{', but in my view not completely' if objected else ''}."
        elif de:
            text += f" Am {day} habe ich darum gebeten, die Antwort noch einmal zu prüfen."
        else:
            text += f" On {day} I asked {who} to look at {'its' if who == 'it' else 'your'} answer again."
    last = story[-1] if story else None
    silent = last is not None and _sent_kind(last) and not facts.replied_since(last) and facts.last_overdue is not None
    if silent and facts.last_overdue.occurred_on > last.occurred_on:
        text += " Darauf kam keine weitere Antwort in der Sache." if de else ""
        text += "" if de else f" {'It has' if who == 'it' else 'You have'} not answered that."
    return text


def _refusal_text(facts) -> str:
    """A refusal, or an answer that stayed incomplete, and what came of asking again."""
    de, org = facts.lang == "de", facts.case.organization.name
    req = _request_words(facts)
    sent = facts.d(facts.request_event.occurred_on) if facts.request_event else ""
    text = f"Am {sent} habe ich bei {org} ein {req} gestellt." if de else f"I made an {req} to {org} on {sent}."
    text += _answers(facts, "it")
    answers = sorted(filter(None, (facts.refusal, facts.listing)), key=lambda event: event.pk)
    refused = bool(answers) and answers[-1].kind == CaseEvent.Kind.REFUSED
    if de:
        what = "die Ablehnung rechtmäßig" if refused else "die Antwort vollständig"
        return text + f" Ich bitte Sie zu prüfen, ob {what} ist."
    what = "the refusal is lawful" if refused else "the answer is complete"
    return text + f" I ask you to examine whether {what}."


def _given_words(facts, *, early: bool = False) -> str:
    """What the Subject did give the Organization between the pushback and the last demand (``early``: before it)."""
    de, d = facts.lang == "de", facts.d
    words = {
        DraftKind.DETAILS_REPLY: ("die verlangten Angaben geschickt", "I sent the details asked for"),
        DraftKind.ID_COPY_REPLY: ("einen Identitätsnachweis geschickt", "I sent proof of my identity"),
    }
    after, before = (facts.pushbacks[-1].pk if facts.pushbacks else 0), (facts.asks[-1].pk if facts.asks else 0)
    if early:
        after, before = 0, min(after, before)
    given = [e for kind in words for e in facts.sent(kind) if after < e.pk < before]
    text = ""
    for event in sorted(given, key=lambda e: e.pk):
        what = words[_sent_kind(event)]
        text += f" Am {d(event.occurred_on)} habe ich {what[0]}." if de else f" On {d(event.occurred_on)} {what[1]}."
    return text


def _infringement(facts) -> str:
    """What went wrong, in plain words, addressed to the Supervisory Authority."""
    de, d, org = facts.lang == "de", facts.d, facts.case.organization.name
    law = facts.law
    req = _request_words(facts)
    sent = d(facts.request_event.occurred_on) if facts.request_event else ""
    access = facts.request_kind == DraftKind.ACCESS_REQUEST
    deadline = facts.deadline
    if facts.ground is Ground.REFUSAL:
        return _refusal_text(facts)
    if facts.ground is Ground.ID_DEMAND:
        first = d(facts.asks[0].occurred_on) if facts.asks else ""
        again = d(facts.asks[-1].occurred_on) if facts.asks else ""
        pushback = d(facts.pushbacks[-1].occurred_on) if facts.pushbacks else ""
        given, early = _given_words(facts), _given_words(facts, early=True)
        if de:
            return (
                f"Am {sent} habe ich bei {org} ein {req} gestellt. Am {first} verlangte {org} einen Identitätsnachweis "
                f"oder weitere Angaben.{early} Am {pushback} habe ich erklärt, warum ich keine Ausweiskopie schicken "
                f"möchte, und andere Wege angeboten, meine Identität zu bestätigen.{given} Am {again} hat "
                f"{org} die Forderung wiederholt. Nach Art. 12 Abs. 6 {law} darf der Verantwortliche zusätzliche "
                "Informationen nur bei begründeten Zweifeln an der Identität verlangen, und nur soweit sie zur "
                "Bestätigung nötig sind. Die Forderung geht darüber hinaus und verhindert die Beantwortung meiner "
                "Anfrage."
            )
        return (
            f"I made an {req} to {org} on {sent}. On {first} it asked for proof of identity or further details.{early} "
            f"On {pushback} I explained why I would rather not send a copy of an identity document, and offered other "
            f"ways to confirm my identity.{given} On {again} it repeated the demand. Under Article 12(6) {law} it may "
            "ask for additional information only where it has reasonable doubts about my identity, and only as far as "
            "needed to confirm it. I believe the demand goes beyond that and keeps my request from being answered."
        )
    if facts.ground is Ground.RELISTED:
        removed = d(facts.suppression.occurred_on) if facts.suppression else ""
        found = d(facts.listing.occurred_on) if facts.listing else ""
        if de:
            return (
                f"Am {removed} bestätigte {org}, meine personenbezogenen Daten gelöscht zu haben und einen minimalen "
                "Sperrvermerk zu führen, damit meine Daten nicht erneut erhoben und veröffentlicht werden. Auf mein "
                f"neues Auskunftsersuchen vom {sent} zeigte {org} am {found}, dass es meine Daten wieder verarbeitet. "
                f"Ich gehe davon aus, dass meine Daten trotz der bestätigten Löschung (Art. 17 {law}) erneut "
                "verarbeitet werden."
            )
        return (
            f"On {removed} {org} confirmed that it had erased my personal data and that it keeps a minimal "
            "suppression record so that it does not collect and list my data again. In answer to my new access "
            f"request of {sent}, it showed on {found} that it holds my data again. I believe it processes my data "
            f"again despite the erasure it confirmed (Article 17 {law})."
        )
    # Missed deadline (overdue after a reminder)
    if law == "UK GDPR":
        rule = "Art. 12 Abs. 3 und Art. 12A UK GDPR" if de else "Articles 12(3) and 12A UK GDPR"
    else:
        rule = f"Art. 12 Abs. 3 {law}" if de else f"Article 12(3) {law}"
    due = d(deadline.due_date) if deadline is not None and deadline.due_date else ""
    reminder = facts.reminders[-1].occurred_on if facts.reminders else None
    right_de = "mein Recht auf Auskunft (Art. 15" if access else "mein Recht auf Löschung (Art. 17"
    right_en = "my right of access (Article 15" if access else "my right to erasure (Article 17"
    extended = deadline is not None and deadline.extended
    if de:
        text = f"Am {sent} habe ich bei {org} ein {req} gestellt. "
        text += f"Die Antwort war innerhalb eines Monats fällig ({rule})"
        text += _due_words(facts, due, extended)
        text += " Eine Antwort in der Sache habe ich nicht erhalten."
        if reminder and facts.replied_since(facts.reminders[-1]):
            until = d(reminder + timedelta(days=14))
            text += f" Auch meine Erinnerung vom {d(reminder)}, mit Frist bis {until}, hat daran nichts geändert."
        elif reminder:
            text += (
                f" Auf meine Erinnerung vom {d(reminder)}, mit Frist bis {d(reminder + timedelta(days=14))}, kam "
                "ebenfalls keine Antwort."
            )
        return text + f" Das verletzt {right_de} {law}) und {rule}."
    text = f"I made an {req} to {org} on {sent}. It had to answer within one month ({rule})"
    text += _due_words(facts, due, extended)
    if facts.replies:
        text += " It wrote to me, but it has not answered my request."
    else:
        text += " It has not answered my request."
    if reminder and facts.replied_since(facts.reminders[-1]):
        text += (
            f" My reminder of {d(reminder)}, giving it until {d(reminder + timedelta(days=14))}, did not change that."
        )
    elif reminder:
        text += (
            f" I sent a reminder on {d(reminder)}, giving it until {d(reminder + timedelta(days=14))}, and it has not "
            "answered that either."
        )
    return text + f" This infringes {right_en} {law}) and {rule}."


def _due_words(facts, due: str, extended: bool) -> str:
    """The end of the sentence "it had to answer within one month": the date, and why it is later."""
    if not due:
        return "."
    asked = {event.occurred_on for event in (*facts.asks, *facts.clarifications)}
    asked |= {e.occurred_on for kind in lifecycle.ANSWERS for e in facts.sent(kind)}
    # Only questions that did move the date: under EU rules one asked after the deadline does not.
    moved = any(step.moves_deadline and step.on in asked for step in facts.deadline.steps[1:])
    if facts.lang == "de":
        why = {
            (True, True): "Mit der angekündigten Verlängerung und nach den Rückfragen",
            (True, False): "Mit der angekündigten Verlängerung um zwei Monate",
            (False, True): "Nach den Rückfragen",
        }.get((extended, moved))
        return f". {why} endete die Frist am {due}." if why else f", also bis {due}."
    why = {
        (True, True): "With the extension it announced and its questions to me",
        (True, False): "With the extension of two months it announced",
        (False, True): "With its questions to me",
    }.get((extended, moved))
    return f". {why}, the period ended on {due}." if why else f", by {due}."


def _remedy(facts) -> str:
    de, org, law = facts.lang == "de", facts.case.organization.name, facts.law
    access = facts.request_kind == DraftKind.ACCESS_REQUEST
    if facts.ground is Ground.RELISTED:
        want_de = f"{org} anzuweisen, meine Daten erneut zu löschen und nicht wieder zu erheben oder zu veröffentlichen"
        want_en = f"ask {org} to erase my personal data again and to stop collecting and listing it"
    elif access:
        want_de = f"{org} anzuweisen, mein Auskunftsersuchen vollständig zu beantworten (Art. 15 {law})"
        want_en = f"ask {org} to answer my access request in full (Article 15 {law})"
    else:
        want_de = (
            f"{org} anzuweisen, meine personenbezogenen Daten wie verlangt zu löschen und mir dies zu bestätigen "
            f"(Art. 17 {law})"
        )
        want_en = (
            f"ask {org} to erase my personal data as I requested and to confirm the erasure to me (Article 17 {law})"
        )
    if de:
        return (
            f"Bitte prüfen Sie meine Beschwerde. Wenn Sie sie für begründet halten, bitte ich Sie, {want_de}. Bitte "
            "informieren Sie mich über den Stand und das Ergebnis."
        )
    return (
        f"Please examine my complaint and, where you find it justified, {want_en}. Please keep me informed of the "
        "progress and the outcome."
    )


def _prior_contact(facts) -> str:
    de, d, org = facts.lang == "de", facts.d, facts.case.organization.name
    if facts.request_event is None:
        return ""
    words = {
        DraftKind.REMINDER: ("eine Erinnerung", "a reminder"),
        DraftKind.ID_PUSHBACK: (
            "meine Antwort auf die Forderung nach einem Identitätsnachweis",
            "my reply to its demand for proof of identity",
        ),
        DraftKind.DETAILS_REPLY: ("meine Antwort auf die Rückfragen", "my reply to its questions"),
        DraftKind.ID_COPY_REPLY: ("mein Identitätsnachweis", "my proof of identity"),
        DraftKind.RECONSIDER: ("meine Bitte um erneute Prüfung", "my request to look at its answer again"),
    }
    request = facts.request_event
    parts = [f"mein {_request_words(facts)} vom {d(request.occurred_on)}"]
    if not de:
        parts = [f"my {_request_words(facts)} of {d(request.occurred_on)}"]
    for event in sorted((e for kind in words for e in facts.sent(kind)), key=lambda e: (e.occurred_on, e.pk)):
        what = words[_sent_kind(event)]
        parts.append(f"{what[0]} vom {d(event.occurred_on)}" if de else f"{what[1]} of {d(event.occurred_on)}")
    if facts.uk_sent:
        parts.append(
            "a complaint to the organisation under section 164A of the Data Protection Act 2018 of "
            + d(facts.uk_sent.occurred_on)
        )
    listed = ", ".join(parts[:-1]) + (" und " if de else " and ") + parts[-1] if len(parts) > 1 else parts[0]
    if de:
        text = f"Ich habe mich vor dieser Beschwerde an {org} gewandt: {listed}."
        if not facts.replies:
            return text + " Es kam keine Antwort."
        return text + f" Die Antworten sind oben aufgeführt{' und beigefügt' if facts.reply_files else ''}."
    text = f"I contacted {org} before this complaint: {listed}."
    if facts.uk_answered:
        text += f" It answered the section 164A complaint on {d(facts.uk_answered.occurred_on)}."
    if facts.replies:
        text += f" Its replies are listed above{' and attached' if facts.reply_files else ''}."
    elif not facts.uk_answered:
        text += " It has not replied."
    return text


def _organization_contacts(organization, lang) -> list[str]:
    de = lang == "de"
    labels = (
        ("email", "Datenschutzkontakt (E-Mail)" if de else "Privacy contact (email)"),
        ("webform", "Webformular" if de else "Web form"),
        ("address", "Anschrift" if de else "Postal address"),
        ("phone", "Telefon" if de else "Telephone"),
        ("web", "Website"),
    )
    lines = []
    for attribute, label in labels:
        value = " ".join((getattr(organization, attribute, "") or "").replace("\n", ", ").split())
        if value:
            lines.append(f"{label}: {value}")
    if organization.runs:
        lines.append(f"{'Marken und Dienste' if de else 'Brands and services'}: {', '.join(organization.runs)}")
    if organization.domains:
        lines.append(f"Domains: {', '.join(organization.domains)}")
    countries = drafting.countries(organization)
    if countries:
        lines.append(f"{'Land' if de else 'Country'}: {', '.join(countries)}")
    return lines


# --- Evidence ----------------------------------------------------------------------------


@dataclass
class EvidenceItem:
    filename: str
    description: str
    content: Callable[[], bytes | None]


def _draft_text(draft) -> bytes:
    lines = [
        f"Channel: {draft.get_channel_display()}",
        f"From: {draft.case.subject.name} <{draft.sender}>",
        f"To: {draft.recipient}",
        f"Sent on: {draft.sent_on.isoformat() if draft.sent_on else ''}",
        f"Subject: {draft.subject_line}",
        "",
        draft.body,
    ]
    return "\n".join(lines).encode("utf-8")


def _uk_letter_eml(case, event) -> bytes:
    details = event.details
    message = EmailMessage()
    message["From"] = formataddr((case.subject.name, details.get("sender", "")))
    message["To"] = details.get("recipient", "")
    message["Subject"] = details.get("subject_line", "")
    message["Date"] = format_datetime(event.recorded_at)
    if details.get("message_id"):
        message["Message-ID"] = details["message_id"]
    message.set_content(details.get("body", ""))
    return bytes(message)


def _read_attachment(attachment):
    def read():
        path = storage.attachment_path(attachment)
        return path.read_bytes() if path.is_file() else None

    return read


def evidence(case, facts, events) -> list[EvidenceItem]:
    """The files that go with the Complaint, in the order they are listed."""
    de, d = facts.lang == "de", facts.d
    items: list[EvidenceItem] = []

    def name(stem):
        return f"{len(items) + 1:02d}-{stem}"

    sent = case.drafts.filter(status=Draft.Status.SENT).order_by("sent_on", "id")
    for draft in sent:
        words = _KIND_WORDS[facts.lang].get(draft.kind, draft.get_kind_display())
        when = d(draft.sent_on)
        if draft.channel == Draft.Channel.EMAIL:
            description = (
                f"{words} vom {when}, wie gesendet, mit E-Mail-Kopfzeilen (Absender, Empfänger, Datum, Message-ID)"
                if de
                else f"{words} of {when}, as sent, with its email headers (sender, recipient, date, Message-ID)"
            )
            items.append(
                EvidenceItem(
                    name(sending.eml_filename(draft)), description, lambda draft=draft: sending.eml_bytes(draft)
                )
            )
        else:
            how = draft.get_channel_display().lower()
            description = (
                f"{words} vom {when}, Text wie gesendet ({how})"
                if de
                else f"{words} of {when}, the text as sent ({how})"
            )
            items.append(
                EvidenceItem(
                    name(f"{case.reference}-{draft.kind}.txt"), description, lambda draft=draft: _draft_text(draft)
                )
            )
    if facts.uk_sent is not None:
        uk_event = facts.uk_sent
        items.append(
            EvidenceItem(
                name(f"{case.reference}-uk-complaint-to-organization.eml"),
                f"Complaint to the organisation under section 164A of the Data Protection Act 2018 of "
                f"{d(uk_event.occurred_on)}, with its email headers",
                lambda: _uk_letter_eml(case, uk_event),
            )
        )
    for attachment in case.attachments.select_related("event").order_by("uploaded_at", "id"):
        if not storage.attachment_path(attachment).is_file():
            continue
        day = attachment.event.occurred_on if attachment.event else timezone.localdate(attachment.uploaded_at)
        description = (
            f"Schreiben des Verantwortlichen, eingegangen am {d(day)}"
            if de
            else f"Correspondence from the organisation, received on {d(day)}"
        )
        items.append(
            EvidenceItem(name(storage.safe_name(attachment.original_name)), description, _read_attachment(attachment))
        )
    return items


# --- The Complaint -----------------------------------------------------------------------


@dataclass
class Complaint:
    case: object
    ground: Ground | None
    lang: str
    jurisdiction: str
    choice: AuthorityChoice
    subject_line: str
    body: str
    evidence: list[EvidenceItem]
    timeline: list[str]

    @property
    def authority(self):
        return self.choice.authority

    @property
    def text(self) -> str:
        return f"Subject: {self.subject_line}\n\n{self.body}"


def current_authority_slug(case, events=None) -> str:
    """The authority the Operator chose for this Case's current Complaint, or empty."""
    for event in reversed(_since_drafted(events if events is not None else _events(case))):
        if event.details.get(AUTHORITY_KEY):
            return event.details[AUTHORITY_KEY]
    return ""


def build_complaint(case, *, lang: str | None = None) -> Complaint:
    """The Complaint text and its evidence, from the Case's history. Refuses unless allowed (gentle first)."""
    from unlist.cases import services

    check_allowed(case)
    events = _events(case)
    subject, organization = case.subject, case.organization
    jurisdiction = services.case_law(case)
    choice = select_authority(subject, organization, current_authority_slug(case, events), law=jurisdiction)
    lang = templating.template_language("complaint", lang or complaint_language(subject), jurisdiction)
    facts = _facts(case, lang, events)
    items = evidence(case, facts, events)
    lines = timeline(case, facts, events)
    context = {
        "jurisdiction": str(jurisdiction),
        "reference": case.reference,
        "subject_name": subject.name,
        "subject_email": _sender(case, facts),
        "organization_name": organization.name,
        "supervisory_authority_name": choice.name or NO_AUTHORITY.get(lang, NO_AUTHORITY["en"]),
        "parent_name": subject.parental_responsibility if subject.is_child else "",
        "organization_contacts": _organization_contacts(organization, lang),
        "timeline": lines,
        "infringement": _infringement(facts),
        "remedy": _remedy(facts),
        "prior_contact": _prior_contact(facts),
        "attachments": [f"{item.filename}: {item.description}" for item in items],
    }
    subject_line, body = templating.render("complaint", lang, context)
    return Complaint(case, facts.ground, lang, str(jurisdiction), choice, subject_line, body, items, lines)


def evidence_zip(complaint: Complaint) -> bytes:
    """The evidence bundle: ``complaint.txt`` and every file the Complaint lists."""
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("complaint.txt", complaint.text)
        for item in complaint.evidence:
            data = item.content()
            if data is not None:
                archive.writestr(item.filename, data)
    return buffer.getvalue()


def evidence_filename(case) -> str:
    return f"{case.reference}-complaint-evidence.zip"


# --- UK first step and progress ----------------------------------------------------------


def uk_first_step(case) -> bool:
    """The request was made under UK law: offer the s.164A complaint first."""
    from unlist.cases import services

    return services.case_law(case) == Jurisdiction.UK


@dataclass(frozen=True)
class Progress:
    stage: Stage
    sent_on: date | None = None
    """When the s.164A complaint was sent."""
    wait_until: date | None = None
    """Until when the regulator draft waits for the Organization's answer to the s.164A complaint."""
    authority_ready: bool = True
    """Whether the Complaint to the Supervisory Authority is offered now."""


def progress(case, *, today: date | None = None, events=None) -> Progress:
    """Where the Complaint stands; for the UK, whether the s.164A step still comes first."""
    stage, sent_on = Stage.AUTHORITY, None
    for event in _since_drafted(events if events is not None else _events(case)):
        if event.details.get(STAGE_KEY):
            stage = Stage(event.details[STAGE_KEY])
            if stage == Stage.UK_SENT:
                sent_on = event.occurred_on
    if stage == Stage.UK_ORGANIZATION:
        return Progress(stage, authority_ready=False)
    if stage == Stage.UK_SENT:
        wait_until = sent_on + timedelta(days=UK_WAIT_DAYS)
        return Progress(stage, sent_on, wait_until, authority_ready=_today(today) >= wait_until)
    return Progress(stage, sent_on)


def _uk_context(case, events):
    facts = _facts(case, "en", events)
    original = facts.request_kind if facts.request_kind in templating.ORIGINAL_KINDS else DraftKind.ACCESS_REQUEST
    d = facts.d
    org_request = "access request" if original == DraftKind.ACCESS_REQUEST else "erasure request"
    sent = d(facts.request_event.occurred_on) if facts.request_event else ""
    if facts.ground is Ground.REFUSAL:
        infringement = _answers(facts, "you").strip() + " I ask you to review it."
    elif facts.ground is Ground.ID_DEMAND and facts.asks:
        pushback = d(facts.pushbacks[-1].occurred_on) if facts.pushbacks else ""
        infringement = (
            f"You asked for proof of identity or further details on {d(facts.asks[0].occurred_on)}."
            f"{_given_words(facts, early=True)} On {pushback} I "
            "explained why I would rather not send a copy of an identity document, and offered other ways to confirm "
            f"my identity.{_given_words(facts)} But on {d(facts.asks[-1].occurred_on)} you repeated the demand. Under "
            "Article 12(6) UK GDPR you may ask for additional information only where you have reasonable doubts about "
            "my identity."
        )
    elif facts.ground is Ground.RELISTED:
        removed = d(facts.suppression.occurred_on) if facts.suppression else ""
        found = d(facts.listing.occurred_on) if facts.listing else ""
        infringement = (
            f"On {removed} you confirmed that you had erased my personal data and keep a minimal suppression record "
            f"so that you do not collect and list it again. Your answer of {found} to my new access request of {sent} "
            "shows that you hold my data again."
        )
    else:
        due = d(facts.deadline.due_date) if facts.deadline is not None and facts.deadline.due_date else ""
        infringement = f"You did not answer my {org_request} within the period in Articles 12(3) and 12A UK GDPR"
        infringement += f", which ended on {due}" if due else ""
        if facts.reminders and facts.replied_since(facts.reminders[-1]):
            infringement += f", and my reminder of {d(facts.reminders[-1].occurred_on)} did not change that"
        elif facts.reminders:
            infringement += f", and you did not answer my reminder of {d(facts.reminders[-1].occurred_on)} either"
        infringement += "."
    if facts.ground is Ground.RELISTED:
        remedy = (
            "Please erase my personal data again, keep only the minimal suppression record, and tell me how my data "
            "came to be listed again."
        )
    elif original == DraftKind.ACCESS_REQUEST:
        remedy = "Please answer my access request in full."
    else:
        remedy = "Please erase my personal data as I requested and confirm this to me."
    return facts, {
        "jurisdiction": "UK",
        "reference": case.reference,
        "subject_name": case.subject.name,
        "subject_email": _sender(case, facts),
        "organization_name": case.organization.name,
        "original_kind": str(original),
        "original_date": sent,
        "by_email": facts.request_draft is None or facts.request_draft.channel == Draft.Channel.EMAIL,
        "infringement": infringement,
        "remedy": remedy,
    }


@dataclass(frozen=True)
class UkLetter:
    subject_line: str
    body: str
    sender: str
    channel: str
    recipient: str
    message_id: str


def uk_letter(case) -> UkLetter:
    """The short complaint to the Organization under DPA 2018 s.164A (UK only)."""
    check_allowed(case)
    events = _events(case)
    facts, context = _uk_context(case, events)
    subject_line, body = templating.render("uk_complaint_to_organization", "en", context)
    channel, recipient = drafting.choose_channel(case.organization)
    drafted = events[_drafted_index(events)] if _drafted_index(events) is not None else None
    message_id = (drafted.details.get(UK_MESSAGE_ID_KEY) if drafted else "") or ""
    return UkLetter(subject_line, body, context["subject_email"], channel or "email", recipient, message_id)


def uk_letter_eml(case) -> bytes:
    letter = uk_letter(case)
    message = EmailMessage()
    message["From"] = formataddr((case.subject.name, letter.sender))
    message["To"] = letter.recipient
    message["Subject"] = letter.subject_line
    message["Date"] = format_datetime(timezone.now())
    if letter.message_id:
        message["Message-ID"] = letter.message_id
    message.set_content(letter.body)
    return bytes(message)


def uk_letter_mailto(letter: UkLetter) -> str:
    return sending.mailto_link(
        Draft(recipient=letter.recipient, subject_line=letter.subject_line, body=letter.body)  # unsaved, for the link
    )


# --- Steps -------------------------------------------------------------------------------


def _record_note(case, on, text, details):
    from unlist.cases import services

    return services._record(case, CaseEvent.Kind.NOTE, on, text, details=details)


def _require_draft_state(case):
    from unlist.cases import services

    if case.state != State.COMPLAINT_DRAFT:
        raise services.IllegalStep(_("There is no Complaint draft."))
    services.read_first(case)


def on_complaint_drafted(case) -> None:
    """``services.complaint_drafters``: record where the Complaint starts, and check it can be built."""
    from unlist.cases import services

    if case.state != State.COMPLAINT_DRAFT:
        raise services.IllegalStep(_("A Complaint is only drafted where the lifecycle allows it."))
    events = _events(case)
    event = events[_drafted_index(events)]
    complaint = build_complaint(case)
    if uk_first_step(case):
        event.details[STAGE_KEY] = Stage.UK_ORGANIZATION
        event.details[UK_MESSAGE_ID_KEY] = sending.new_message_id(_sender(case))
        add(
            event.details,
            T(
                "First step (UK): a short complaint to the Organization under DPA 2018 s.164A, which the Subject may "
                "skip."
            ),
        )
    else:
        event.details[STAGE_KEY] = Stage.AUTHORITY
    if complaint.authority is not None:
        add(event.details, T("Addressed to {authority}.", authority=complaint.choice.name))
    else:
        add(event.details, T("Choose the Supervisory Authority on the Complaint page."))
    event.save(update_fields=["details"])


def choose_authority(case, slug: str, *, on: date | None = None) -> CaseEvent:
    """The Operator picks the Supervisory Authority (from the candidates) for this Complaint."""
    _require_draft_state(case)
    from unlist.cases import services

    choice = select_authority(case.subject, case.organization, law=services.case_law(case))
    by_slug = {authority.slug: authority for authority in choice.candidates}
    if slug not in by_slug:
        raise _error(_("Choose one of the Supervisory Authorities listed."))
    name = authority_name(by_slug[slug])
    return _record_note(
        case, _today(on), T("Supervisory Authority chosen: {authority}.", authority=name), {AUTHORITY_KEY: slug}
    )


def _require_stage(case, stage):
    _require_draft_state(case)
    if progress(case).stage != stage:
        raise _error(_("This step does not fit where the Complaint stands."))


def skip_uk_step(case, *, on: date | None = None) -> CaseEvent:
    """Skip the s.164A complaint to the Organization and go straight to the regulator draft."""
    with transaction.atomic():
        _require_stage(case, Stage.UK_ORGANIZATION)
        return _record_note(
            case,
            _today(on),
            T("The Subject skipped the complaint to the Organization (DPA 2018 s.164A)."),
            {STAGE_KEY: Stage.UK_SKIPPED},
        )


def uk_letter_sent(case, *, on: date | None = None) -> CaseEvent:
    """The Subject sent the s.164A complaint (handed over, never sent by Unlist)."""
    on = _today(on)
    if on > timezone.localdate():
        raise _error(_("The send date cannot be in the future."))
    with transaction.atomic():
        _require_stage(case, Stage.UK_ORGANIZATION)
        letter = uk_letter(case)
        return _record_note(
            case,
            on,
            T(
                "The Subject sent the complaint to the Organization (DPA 2018 s.164A). The regulator draft follows "
                "after its answer, or from {date}.",
                date=on + timedelta(days=UK_WAIT_DAYS),
            ),
            {
                STAGE_KEY: Stage.UK_SENT,
                "subject_line": letter.subject_line,
                "body": letter.body,
                "sender": letter.sender,
                "channel": letter.channel,
                "recipient": letter.recipient,
                "message_id": letter.message_id,
            },
        )


def uk_letter_answered(case, *, on: date | None = None, upload=None) -> CaseEvent:
    """The Organization answered the s.164A complaint: the regulator draft is offered now."""
    on = _today(on)
    if on > timezone.localdate():
        raise _error(_("The date cannot be in the future."))
    with transaction.atomic():
        _require_stage(case, Stage.UK_SENT)
        if on < progress(case).sent_on:
            raise _error(_("The answer cannot come before the complaint was sent."))
        event = _record_note(
            case,
            on,
            T("The Organization answered the complaint under DPA 2018 s.164A."),
            {STAGE_KEY: Stage.UK_ANSWERED},
        )
        if upload is not None:
            storage.store_upload(case, upload, event=event)
        return event


def mark_lodged(case, *, on: date | None = None) -> CaseEvent:
    """The Subject lodged the Complaint: record it and keep the text that was lodged."""
    from unlist.cases import services

    on = _today(on)
    if on > timezone.localdate():
        raise _error(_("The date cannot be in the future."))
    with transaction.atomic():
        _require_draft_state(case)
        if not progress(case).authority_ready:
            raise _error(
                _("The Complaint to the Supervisory Authority is not offered yet (UK: the s.164A step first).")
            )
        complaint = build_complaint(case)
        if complaint.authority is None:
            raise _error(_("Choose the Supervisory Authority first."))
        event = services.complaint_lodged(case, on=on)
        event.details["complaint"] = {
            "authority": complaint.authority.slug,
            "authority_name": complaint.choice.name,
            "lang": complaint.lang,
            "subject_line": complaint.subject_line,
            "body": complaint.body,
        }
        add(event.details, T("Lodged with {authority}.", authority=complaint.choice.name))
        event.save(update_fields=["details"])
        return event


def lodged_complaint(case) -> CaseEvent | None:
    """The "Complaint lodged" event of the current Complaint (with the text kept), if lodged."""
    if case.state != State.COMPLAINT_LODGED:
        return None
    return case.events.filter(kind=CaseEvent.Kind.COMPLAINT_LODGED).order_by("-occurred_on", "-id").first()
