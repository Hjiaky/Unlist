# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Everything that changes a Case. Views, the scheduler and later tickets call these.

Each service checks the step against the rules (``lifecycle.py``), stores a dated ``CaseEvent``,
prepares any draft the step needs, and recomputes the Case's cached deadline. An illegal step
raises ``IllegalStep`` with the reason in plain words and changes nothing.

``on`` is the day the step happened (for an answer: the day it arrived). It defaults to today.

Nothing here sends anything by itself. A draft leaves only through ``approve`` (which may hand it
to a registered live sender, see ``sending.py``) and is marked sent only through ``mark_sent``,
which needs a draft that was approved and handed over.
"""

import logging
import secrets
from collections.abc import Callable
from datetime import date, timedelta

from django.db import transaction
from django.utils import timezone
from django.utils.translation import gettext as _
from django.utils.translation import gettext_noop, override

from unlist.cases import deadlines, drafting, lifecycle, sending, templating
from unlist.cases.lifecycle import REQUEST_DRAFT, Action, DraftKind, Request, State
from unlist.cases.models import Case, CaseEvent, Draft
from unlist.core.texts import T, add
from unlist.subjects.consent import require_consent

log = logging.getLogger("unlist.cases")

REFERENCE_PREFIX = "U-"
# No 0/O, 1/I: the code is read and typed by people.
REFERENCE_ALPHABET = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ"

# Sends that start a deadline round: the requests, and a reconsider reply (which asks for an
# answer within one month).
ROUND_STARTS = (DraftKind.ACCESS_REQUEST, DraftKind.REMOVAL_REQUEST, DraftKind.RECONSIDER)

# Callables `case -> None`, run after a Case moves to "Complaint draft", inside the same
# transaction. `complaints.on_complaint_drafted` is registered from `hooks.register()`.
complaint_drafters: list[Callable[[Case], None]] = []


class CaseError(Exception):
    """A step that cannot be taken. The message is meant for the Operator."""


class IllegalStep(CaseError):
    """The rules do not allow this step in the Case's current state."""


class ContactNotConfirmed(CaseError):
    pass


class NoContact(CaseError):
    pass


class NoMailbox(CaseError):
    pass


class CaseExists(CaseError):
    def __init__(self, case):
        self.case = case
        super().__init__(
            _("{subject} already has a Case at {organization} ({case}). Reopen it instead.").format(
                subject=case.subject, organization=case.organization, case=case.reference
            )
        )


# --- Reading a Case ----------------------------------------------------------------------


def _today(on: date | None) -> date:
    return on or timezone.localdate()


def _events(case) -> list[CaseEvent]:
    return list(case.events.order_by("occurred_on", "recorded_at", "id"))


def _sent_kind(event) -> str | None:
    return event.details.get("draft_kind") if event.kind == CaseEvent.Kind.SENT else None


def _recorded(events) -> list[CaseEvent]:
    """In the order things were recorded. ``_events`` has them by the day they happened, which for an
    imported answer, a bounce or a missed deadline can lie before what was already known."""
    return sorted(events, key=lambda event: event.pk)


def _without_bounced(events: list[CaseEvent]) -> list[CaseEvent]:
    """The events without the bounces, and without the sends that bounced: for each the latest known then."""
    dropped = set()
    for bounce in _recorded(event for event in events if event.kind == CaseEvent.Kind.BOUNCE):
        sent = [e.pk for e in events if e.kind == CaseEvent.Kind.SENT and e.pk < bounce.pk and e.pk not in dropped]
        dropped |= {bounce.pk, *sorted(sent)[-1:]}
    return [event for event in events if event.pk not in dropped]


REQUESTS = (DraftKind.ACCESS_REQUEST, DraftKind.REMOVAL_REQUEST)
SENDING_TAKES = timedelta(minutes=10)  # far longer than a mail server may take to answer


def reminders_sent(case) -> int:
    """Reminders that arrived since the current request (an Access or Removal Request) was sent."""
    count = 0
    for event in _without_bounced(_events(case)):
        kind = _sent_kind(event)
        if kind in REQUESTS:
            count = 0
        elif kind == DraftKind.REMINDER:
            count += 1
    return count


def _current_round(events: list[CaseEvent]) -> list[CaseEvent]:
    """The events from the latest send of a request (or reconsider reply) on.

    Empty if none was sent, or if it bounced: the Organization never received it. A follow-up
    that bounced is left out, since only the follow-up did not arrive.
    """
    start = None
    for index, event in enumerate(events):
        if _sent_kind(event) in ROUND_STARTS:
            start = index
    if start is None:
        return []
    first, arrived = events[start], _without_bounced(events)
    if first not in arrived:
        return []
    # What was recorded after it belongs to it too, even when it happened a little earlier.
    earlier = [event for event in arrived[: arrived.index(first)] if event.pk > first.pk]
    return [first, *earlier, *arrived[arrived.index(first) + 1 :]]


# Case events that pause the clock, and what the paused Case then waits for.
ASK_EVENTS = {
    CaseEvent.Kind.ID_OR_DETAILS_ASKED: lifecycle.ASKED_ID_OR_DETAILS,
    CaseEvent.Kind.CLARIFICATION_ASKED: lifecycle.ASKED_CLARIFICATION,
}


def demands(case) -> tuple[str | None, bool]:
    """(what the open question asks for, whether an ID pushback was sent) in the current round."""
    asked, pushed_back = None, False
    for event in _recorded(_current_round(_events(case))):
        if event.kind in ASK_EVENTS:
            asked = ASK_EVENTS[event.kind]
        elif _sent_kind(event) in lifecycle.ANSWERS:
            asked = None
            pushed_back = pushed_back or _sent_kind(event) == DraftKind.ID_PUSHBACK
    return asked, pushed_back


def recheck_intervals(case) -> tuple[int | None, int | None]:
    organization = case.organization
    return lifecycle.recheck_intervals(organization.broker, organization.recheck_default, case.recheck_override or None)


def case_state(case) -> lifecycle.CaseState:
    """The Case as the rules see it."""
    pending = case.pending_draft
    after_nothing, after_removed = recheck_intervals(case)
    asked, pushed_back = demands(case)
    events = _events(case)
    last_sent = next((_sent_kind(event) for event in reversed(_recorded(events)) if _sent_kind(event)), None)
    stopped_in, stopped_request = _closed_from(case, events)
    return lifecycle.CaseState(
        state=State(case.state),
        request=Request(case.request) if case.request else None,
        draft=DraftKind(pending.kind) if pending else None,
        draft_back=State(pending.return_state) if pending else None,
        reminders=reminders_sent(case),
        broker=case.organization.broker,
        direct_removal=case.direct_removal,
        recheck_after_nothing=after_nothing,
        recheck_after_removed=after_removed,
        result=case.result,
        suppression_record=case.events.filter(suppression_confirmed=True).exists(),
        asked=asked,
        pushed_back=pushed_back,
        last_sent=DraftKind(last_sent) if last_sent else None,
        stopped_in=stopped_in,
        stopped_request=stopped_request,
    )


# What closes a Case. A decision records the state it was made in ("was"); an answer does not.
CLOSING_KINDS = (
    CaseEvent.Kind.STOPPED,
    CaseEvent.Kind.LISTING_KEPT,
    CaseEvent.Kind.REFUSAL_ACCEPTED,
    CaseEvent.Kind.NOTHING_HELD,
    CaseEvent.Kind.REMOVED,
)


def _closed_from(case, events) -> tuple[State | None, Request | None]:
    """(state, request) a closed Case had when a decision closed it; (None, None) if an answer did."""
    if case.state != State.CLOSED:
        return None, None
    closing = max((event for event in events if event.kind in CLOSING_KINDS), key=lambda event: event.pk, default=None)
    if closing is None or not closing.details.get("was"):
        return None, None
    request = closing.details.get("was_request")
    return State(closing.details["was"]), Request(request) if request else None


CASE_ACTIONS = (
    Action.PREPARE_REQUEST,
    Action.REQUEST_REMOVAL,
    Action.KEEP_LISTING,
    Action.SEND_DETAILS,
    Action.PUSH_BACK,
    Action.SEND_ID,
    Action.FIX_CONTACT,
    Action.SEND_REMINDER,
    Action.DRAFT_COMPLAINT,
    Action.ACCEPT_REFUSAL,
    Action.ASK_RECONSIDER,
    Action.REOPEN,
    Action.STOP,
)


def available_actions(case) -> list[Action]:
    """The Case-level steps (buttons) legal right now."""
    actions = lifecycle.allowed(case_state(case), CASE_ACTIONS)
    if has_unread_reply(case):
        actions = [action for action in actions if action not in AFTER_READING]
    return actions


# Both say that no (proper) answer came, so a reply that waits to be read has to be read first.
AFTER_READING = (Action.SEND_REMINDER, Action.DRAFT_COMPLAINT)


def has_unread_reply(case) -> bool:
    from unlist.cases.models import Reply

    return case.replies.filter(status=Reply.Status.TO_CONFIRM).exists()


def read_first(case) -> None:
    if has_unread_reply(case):
        text = _("A reply from {organization} waits to be confirmed. Read it before this step.")
        raise CaseError(text.format(organization=case.organization))


def available_outcomes(case) -> list[Action]:
    """The answers from the Organization that can be recorded right now."""
    return lifecycle.allowed(case_state(case), lifecycle.OUTCOMES)


def _deadline_input(case):
    """(request kind, deadline events) of the current round, or None when no clock runs."""
    events = _events(case)
    current = _current_round(events)
    if not current:
        return None
    kind = Request.REMOVAL  # a reconsider reply is about the request before it
    for event in events[: events.index(current[0]) + 1]:
        kind = lifecycle.DRAFT_REQUEST.get(_sent_kind(event), kind)
    result = [deadlines.Event(deadlines.EventKind.SENT, current[0].occurred_on)]
    open_ask = None  # the deadline engine's kind of the question an answer replies to
    for event in current[1:]:
        sent_kind = _sent_kind(event)
        if sent_kind == DraftKind.REMINDER:
            result.append(deadlines.Event(deadlines.EventKind.REMINDER_SENT, event.occurred_on))
        elif sent_kind in lifecycle.ANSWERS:
            answer = (
                deadlines.EventKind.CLARIFICATION_ANSWERED
                if open_ask is deadlines.EventKind.CLARIFICATION_ASKED
                else deadlines.EventKind.ID_OR_DETAILS_ANSWERED
            )
            result.append(deadlines.Event(answer, event.occurred_on))
            open_ask = None
        elif event.kind == CaseEvent.Kind.ID_OR_DETAILS_ASKED:
            open_ask = deadlines.EventKind.ID_OR_DETAILS_ASKED
            result.append(deadlines.Event(open_ask, event.occurred_on))
        elif event.kind == CaseEvent.Kind.CLARIFICATION_ASKED:
            open_ask = deadlines.EventKind.CLARIFICATION_ASKED
            result.append(deadlines.Event(open_ask, event.occurred_on))
        elif event.kind == CaseEvent.Kind.EXTENSION_ANNOUNCED:
            result.append(
                deadlines.Event(
                    deadlines.EventKind.EXTENSION_ANNOUNCED,
                    event.occurred_on,
                    with_reasons=bool(event.details.get("with_reasons")),
                )
            )
    return kind, result


def case_law(case) -> str:
    """The law the current request invoked; before one was sent, the law a new request would invoke.

    Lists change and Cases move between records, but a request that was made under one law stays
    under it, with its reminders, its deadline and its Complaint.
    """
    request = case.drafts.filter(kind__in=REQUESTS, status=Draft.Status.SENT).order_by("-id").first()
    known = request.jurisdiction if request is not None else ""
    return deadlines.Jurisdiction(known or drafting.jurisdiction_for(case.organization, case.subject))


def case_deadline(case) -> deadlines.Deadline | None:
    """The deadline of the Case's current request, worked out from its events; None if nothing was sent."""
    found = _deadline_input(case)
    if found is None:
        return None
    kind, events = found
    organization = case.organization
    return deadlines.compute_deadline(case_law(case), drafting.country_for(organization), events, kind=kind)


def effective_overdue_from(deadline: deadlines.Deadline | None, last_answer: date | None = None) -> date | None:
    """When the Case counts as overdue: the latest of the dates below, each plus the grace days.

    Never before the legal deadline. After a reminder, its 14 days run too; after the Subject
    answered a question (``last_answer``), the Organization also gets 14 days to work with it.
    """
    if deadline is None or deadline.paused:
        return None
    dates = [deadline.overdue_from]
    if deadline.reminder_due_date:
        dates.append(deadline.reminder_due_date + timedelta(days=deadlines.GRACE_DAYS))
    if last_answer:
        dates.append(last_answer + timedelta(days=deadlines.REMINDER_DAYS + deadlines.GRACE_DAYS))
    return max(dates)


def _last_answer_sent(case) -> date | None:
    """When the Subject last answered a question of the Organization in the current round."""
    answers = [event.occurred_on for event in _current_round(_events(case)) if _sent_kind(event) in lifecycle.ANSWERS]
    return max(answers, default=None)


def refresh_deadline(case) -> deadlines.Deadline | None:
    """Recompute the cached ``due_date`` and ``overdue_from`` from the events."""
    deadline = case_deadline(case)
    if deadline is not None and case.state in lifecycle.CLOCK_STATES:
        case.due_date, case.overdue_from = deadline.due_date, effective_overdue_from(deadline, _last_answer_sent(case))
    else:
        case.due_date = case.overdue_from = None
    case.save(update_fields=["due_date", "overdue_from", "updated_at"])
    return deadline


# --- Drafting ----------------------------------------------------------------------------


def new_reference() -> str:
    """A short unique code such as ``U-7KQ3``; longer if the short ones run out."""
    for attempt in range(40):
        length = 4 + attempt // 10
        code = REFERENCE_PREFIX + "".join(secrets.choice(REFERENCE_ALPHABET) for _ in range(length))
        if not Case.objects.filter(reference=code).exists():
            return code
    raise CaseError(_("Could not find a free reference code."))


def _sender(subject) -> str:
    mailbox = subject.mailboxes.order_by("id").first()
    if mailbox is None:
        text = _("{subject} has no email address yet. Add one before anything is drafted.")
        raise NoMailbox(text.format(subject=subject))
    return mailbox.email


def _check_contact(organization) -> tuple[str, str]:
    if not organization.contact_confirmed:
        text = _(
            "The contact of {organization} has not been confirmed. Confirm it on the Organization's page (add it as "
            "a local override) before the first request."
        )
        raise ContactNotConfirmed(text.format(organization=organization))
    channel, recipient = drafting.choose_channel(organization)
    if not recipient:
        text = _("Unlist knows no email address, web form or postal address for {organization}. Add one first.")
        raise NoContact(text.format(organization=organization))
    return channel, recipient


def _check_law(subject, organization) -> None:
    """Refuse where the letters' law plainly does not apply."""
    if drafting.swiss_only(organization, subject):
        raise CaseError(
            _(
                "{organization} is only relevant in Switzerland, where Swiss law applies between it and {subject}. "
                "Unlist's letters rest on the GDPR, so it does not write this one."
            ).format(organization=organization, subject=subject)
        )


def letter_rules(case, kind) -> tuple[str, str]:
    """(jurisdiction, language) of a letter of this kind. A new request is made under today's rules."""
    subject, organization = case.subject, case.organization
    jurisdiction = drafting.jurisdiction_for(organization, subject) if kind in REQUESTS else case_law(case)
    return jurisdiction, templating.template_language(
        kind, drafting.request_language(organization, subject), jurisdiction
    )


def _round_start_draft(case) -> tuple[Draft | None, CaseEvent | None]:
    start = None
    for event in _events(case):
        if _sent_kind(event) in ROUND_STARTS:
            start = event
    if start is None:
        return None, None
    return case.drafts.filter(pk=start.details.get("draft")).first(), start


def _context(case, kind: DraftKind, lang: str, jurisdiction: str, sender: str, extra: dict) -> dict:
    """What the letter's template needs. Called with the letter's language active, not the reader's."""
    subject, organization = case.subject, case.organization
    context = {
        "jurisdiction": jurisdiction,
        "reference": case.reference,
        "subject_name": subject.name,
        "subject_email": sender,
        "organization_name": organization.name,
        "is_broker": organization.broker,
    }
    original, sent_event = _round_start_draft(case)
    context["by_email"] = original is None or original.channel == Draft.Channel.EMAIL
    if kind in REQUESTS:
        context["identifying_details"] = drafting.identifying_lines(organization, list(subject.details.all()), lang)
    if kind is DraftKind.REMOVAL_REQUEST:
        context["erasure_grounds"] = list(
            extra.get("erasure_grounds") or drafting.default_erasure_grounds(organization)
        )
        if extra.get("objection_grounds"):
            context["objection_grounds"] = extra["objection_grounds"]
    if kind is DraftKind.REMINDER:
        deadline = case_deadline(case)
        context.update(
            original_kind=str(REQUEST_DRAFT[Request(case.request)] if case.request else DraftKind.ACCESS_REQUEST),
            asked_again=original is not None and original.kind == DraftKind.RECONSIDER,
            original_date=drafting.format_date(sent_event.occurred_on if sent_event else None, lang),
            deadline_date=drafting.format_date(deadline.due_date if deadline else None, lang),
            original_body=original.body if original else "",
        )
    if kind is DraftKind.RECONSIDER:
        context["original_kind"] = str(REQUEST_DRAFT[Request(case.request)])
        answers = (CaseEvent.Kind.REFUSED, CaseEvent.Kind.LISTING_FOUND)
        answer = case.events.filter(kind__in=answers).order_by("-occurred_on", "-id").first()
        if answer:
            context.update(
                refusal_date=drafting.format_date(answer.occurred_on, lang),
                cited_exception=answer.exception_text.strip().rstrip("."),  # the letters end the sentence
            )
    if kind is DraftKind.DETAILS_REPLY and extra.get("covers_all_data"):
        context["covers_all_data"] = True
    elif kind is DraftKind.DETAILS_REPLY:
        details = extra.get("details") or drafting.identifying_lines(organization, list(subject.details.all()), lang)
        if details:
            context["details"] = list(details)
    if kind is DraftKind.ID_PUSHBACK and extra.get("offered_details"):
        context["offered_details"] = list(extra["offered_details"])
    return context


def _create_draft(case, kind: DraftKind, return_state: State, extra: dict | None = None, again=None) -> Draft:
    """``again`` is a follow-up that bounced: its text goes out once more as it was approved."""
    require_consent(case.subject)
    sender = _sender(case.subject)
    _check_law(case.subject, case.organization)
    channel, recipient = _check_contact(case.organization)
    if again is not None:
        jurisdiction, lang, subject_line, body = again.jurisdiction, again.lang, again.subject_line, again.body
    else:
        jurisdiction, lang = letter_rules(case, kind)
        with override(lang):
            context = _context(case, kind, lang, jurisdiction, sender, extra or {})
        subject_line, body = templating.render(kind, lang, context)
    return Draft.objects.create(
        case=case,
        kind=kind,
        lang=lang,
        jurisdiction=str(jurisdiction),
        channel=channel,
        recipient=recipient,
        sender=sender,
        subject_line=subject_line,
        body=body,
        return_state=return_state,
    )


# --- The step machinery ------------------------------------------------------------------


def _record(case, kind, on, *said, details=None, exception_text="", suppression_confirmed=None) -> CaseEvent:
    """Add an event. ``said`` are its sentences (``T``), or plain text that is the same in every language."""
    texts = [text if isinstance(text, T) else T("{text}", text=text) for text in said if text]
    return CaseEvent.objects.create(
        case=case,
        kind=kind,
        occurred_on=on,
        details=add({"text": "", "state": str(case.state), **(details or {})}, *texts),
        exception_text=exception_text or "",
        suppression_confirmed=suppression_confirmed,
    )


def _step(
    case,
    action: Action,
    on: date,
    *,
    event_kind,
    details=None,
    exception_text="",
    suppression_confirmed=None,
    draft_extra=None,
    **transition_args,
):
    """Check and apply one step. Returns (transition, event, new draft or None).

    Runs inside the caller's transaction, which holds SQLite's write lock. The Case is read again
    first: the scheduler, another tab or a long import may have moved it since it was loaded.
    """
    case.refresh_from_db()
    before = case_state(case)
    if action in lifecycle.OUTCOMES or (action is Action.MARK_SENT and not transition_args.get("sent")):
        details = {**(details or {}), "before": _snapshot(case)}  # what take_back() restores
    if action is Action.REMOVED:
        transition_args["suppression_confirmed"] = bool(suppression_confirmed)
    result = lifecycle.transition(before, action, **transition_args)
    if not result.ok:
        raise IllegalStep(result.error)
    if result.discarded_draft:
        case.drafts.filter(status__in=Draft.PENDING).update(status=Draft.Status.DISCARDED)
    after = result.case
    case.state = after.state
    case.request = after.request or ""
    case.result = after.result
    if result.recheck_in_days is not None:
        case.recheck_on = on + timedelta(days=result.recheck_in_days)
    elif after.state is not State.RESTING:
        case.recheck_on = None
    case.save()
    draft = None
    if result.new_draft:
        again = _bounced_follow_up(case) if action is Action.FIX_CONTACT else None
        draft = _create_draft(case, result.new_draft, before.state, draft_extra, again)
        details = {**(details or {}), "draft": draft.pk, "draft_kind": str(draft.kind)}
    if after.stopped_in is not None and after.state is State.CLOSED:
        details = {**(details or {}), "was": str(after.stopped_in), "was_request": str(after.stopped_request or "")}
    event = _record(
        case,
        event_kind,
        on,
        *result.messages,
        details=details,
        exception_text=exception_text,
        suppression_confirmed=suppression_confirmed,
    )
    refresh_deadline(case)
    return result, event, draft


def _last_sent(case) -> CaseEvent | None:
    """The send recorded last: after a bounce, what did not arrive."""
    return case.events.filter(kind=CaseEvent.Kind.SENT).order_by("-id").first()


def _bounced_follow_up(case) -> Draft | None:
    sent = _last_sent(case)
    draft = case.drafts.filter(pk=sent.details.get("draft")).first() if sent is not None else None
    return draft if draft is not None and draft.kind not in REQUESTS else None


def _draft_name(draft):
    return lifecycle.DRAFT_NAMES[DraftKind(draft.kind)]


def _snapshot(case) -> dict:
    pending = case.pending_draft
    return {
        "state": str(case.state),
        "request": case.request,
        "result": case.result,
        "recheck_on": case.recheck_on.isoformat() if case.recheck_on else None,
        "draft": pending.pk if pending else None,
        "draft_status": str(pending.status) if pending else None,
    }


# Events that say something about a Case without moving it.
_REMARKS = (
    CaseEvent.Kind.NOTE,
    CaseEvent.Kind.ID_SENT,
    CaseEvent.Kind.AUTHORITY_LETTER,
    CaseEvent.Kind.PORTAL_HANDED_OVER,
)


def can_take_back(case) -> CaseEvent | None:
    """The latest step, if the Operator entered it by hand (an answer, or "sent") and nothing followed it."""
    latest = case.events.exclude(kind__in=_REMARKS).order_by("-id").first()
    return latest if latest is not None and latest.details.get("before") else None


def take_back(case) -> CaseEvent:
    """Undo the latest step because it was entered by mistake. The Case is as before; a note says so."""
    from unlist.cases import storage
    from unlist.cases.models import Reply

    with transaction.atomic():
        case.refresh_from_db()
        require_consent(case.subject)
        event = can_take_back(case)
        if event is None:
            raise IllegalStep(_("There is no step to take back: something happened after it."))
        before = event.details["before"]
        what, day = CaseEvent.Kind(event.kind).label, event.occurred_on
        case.state, case.request, case.result = before["state"], before["request"], before["result"]
        case.recheck_on = date.fromisoformat(before["recheck_on"]) if before["recheck_on"] else None
        case.save()
        if before["draft"]:
            case.drafts.filter(pk=before["draft"]).update(status=before["draft_status"], sent_on=None)
            case.events.filter(kind=CaseEvent.Kind.ID_SENT, details__draft=before["draft"]).delete()
        Reply.objects.filter(event=event).update(status=Reply.Status.TO_CONFIRM, event=None, decided_at=None)
        uploads = list(event.attachments.filter(reply=None))  # came with the mistaken entry; a reply keeps its own
        event.delete()
        text = T("Taken back: “{what}” of {date} was entered by mistake.", what=what, date=day)
        note = _record(case, CaseEvent.Kind.NOTE, _today(None), text)
        refresh_deadline(case)
    for attachment in uploads:
        storage.delete_attachment(attachment)
    return note


def _draft_step(case, action, on, event_kind=CaseEvent.Kind.DRAFTED, **extra) -> Draft:
    with transaction.atomic():
        require_consent(case.subject)
        _result, _event, draft = _step(case, action, _today(on), event_kind=event_kind, draft_extra=extra)
        return draft


def _sent_details(draft) -> dict:
    details = {
        "draft": draft.pk,
        "draft_kind": str(draft.kind),
        "channel": draft.channel,
        "recipient": draft.recipient,
        "message_id": draft.message_id,
        "jurisdiction": draft.jurisdiction,
    }
    if draft.kind in lifecycle.DRAFT_REQUEST:
        details["request"] = str(lifecycle.DRAFT_REQUEST[DraftKind(draft.kind)])
    return details


def _approved_on(draft) -> date:
    """The day the draft was approved, as recorded on the Case (the ``on`` given to ``approve``)."""
    for event in reversed(_events(draft.case)):
        if event.kind == CaseEvent.Kind.APPROVED and event.details.get("draft") == draft.pk:
            return event.occurred_on
    return timezone.localdate(draft.approved_at)


def _check_pending(draft):
    pending = draft.case.pending_draft
    if pending is None or pending.pk != draft.pk:
        raise IllegalStep(_("This draft is no longer the Case's pending draft."))


# --- Public services ---------------------------------------------------------------------


def open_case(subject, organization, *, direct_removal: bool = False, on: date | None = None) -> Case:
    """Open a Case for a Subject at an Organization and draft its first request.

    The first draft is an Access Request (ask, then delete), or a Removal Request when
    ``direct_removal``. Raises ``ConsentRequired`` without active consent, ``ContactNotConfirmed``
    for a scraped record or stub whose contact the Operator has not confirmed, ``NoContact``,
    ``NoMailbox``, or ``CaseExists``.
    """
    on = _today(on)
    require_consent(subject)
    _check_law(subject, organization)
    if organization.obsolete:
        text = _("{organization} no longer exists. Use the Organization that took it over.")
        raise CaseError(text.format(organization=organization))
    existing = Case.objects.filter(subject=subject, organization=organization).first()
    if existing:
        raise CaseExists(existing)
    _check_contact(organization)
    _sender(subject)
    with transaction.atomic():
        case = Case.objects.create(
            subject=subject, organization=organization, reference=new_reference(), direct_removal=direct_removal
        )
        text = (
            gettext_noop("Case opened for {subject} at {organization}, asking removal directly.")
            if direct_removal
            else gettext_noop("Case opened for {subject} at {organization}, asking an Access Request first.")
        )
        text = T(text, subject=subject.name, organization=organization.name)
        _record(case, CaseEvent.Kind.OPENED, on, text)
        prepare_request(case, on=on)
    return case


def answered_recently(case, *, on: date | None = None) -> CaseEvent | None:
    """For a reopened Case: the answer whose re-check interval has not passed yet, else None.

    Where the interval is "none", the ordinary 365 days count: a second Access Request soon after
    an answer may be called excessive (Art. 12(5) GDPR).
    """
    from unlist.cases import rechecks

    if case.state != State.FOUND:
        return None
    answers = [event for event in _events(case) if event.kind in rechecks.RESTING_KINDS]
    if not answers:
        return None
    days = rechecks.interval_for(case, answers[-1]) or lifecycle.OTHER_RECHECK_DAYS
    return answers[-1] if _today(on) < answers[-1].occurred_on + timedelta(days=days) else None


def prepare_request(case, *, on: date | None = None, reason: str = "") -> Draft:
    """Draft the Case's request (Access, or Removal for direct removal) when nothing is in flight.

    Soon after an answer (``answered_recently``) it needs a reason, like an early re-check.
    """
    reason = " ".join((reason or "").split())
    recent = answered_recently(case, on=on)
    if recent is not None and not reason:
        raise CaseError(
            _(
                "The Organization answered on {date}. Asking again so soon needs a reason (use “Early re-check” on "
                "the Case page)."
            ).format(date=deadlines.format_date(recent.occurred_on))
        )
    with transaction.atomic():
        draft = _draft_step(case, Action.PREPARE_REQUEST, on)
        if recent is not None:
            text = T("Asked again early, by the Operator: {reason}", reason=reason)
            _record(case, CaseEvent.Kind.NOTE, _today(on), text, details={"early": True})
    return draft


def approve(draft, *, on: date | None = None, seen: str | None = None) -> Draft:
    """Approve a draft. A registered live sender may send it; otherwise it is handed over to the Subject.

    ``seen`` is the ``sending.fingerprint`` of what the Operator had on screen: if the draft was
    changed since, nothing is approved.

    An email is sent in three steps, so it can never go out twice and a slow mail server does not
    hold the database: the approval is stored (the draft is "approved": being sent), then the
    email is sent outside the transaction, then the result is stored. If the last step is lost,
    or the mail server's answer is, the draft stays "approved" and the Operator is asked to check
    (``mark_sent`` or ``not_sent``).
    """
    on = _today(on)
    with transaction.atomic():
        draft.refresh_from_db()
        case = draft.case
        require_consent(case.subject)
        if draft.status != Draft.Status.AWAITING_APPROVAL:
            raise IllegalStep(_("Only a draft awaiting approval can be approved."))
        _check_pending(draft)
        if seen is not None and seen != sending.fingerprint(draft):
            raise CaseError(_("The draft was changed after this page was loaded. Read it again, then approve it."))
        live = sending.will_send(draft)
        draft.status = Draft.Status.APPROVED if live else Draft.Status.HANDED_OVER
        draft.approved_at = timezone.now()
        if draft.channel == Draft.Channel.EMAIL:
            draft.message_id = sending.new_message_id(draft.sender)
        draft.save()
        _step(case, Action.APPROVE, on, event_kind=CaseEvent.Kind.APPROVED, details={"draft": draft.pk}, live=live)
    if not live:
        return draft
    try:
        sent = sending.try_live_send(draft)
    except sending.DeliveryUnknown:
        log.warning("Case %s: the mail server's answer was lost while sending", case.reference)
        return draft
    except Exception:  # unforeseen, so not known either; never offer it for approval again
        log.exception("Case %s: sending failed", case.reference)
        return draft
    try:
        if not sent:
            return not_sent(draft)
        try:
            _settle(draft, on, by_unlist=True)
        except IllegalStep:  # the Case was changed meanwhile
            draft.refresh_from_db()
            if draft.status == Draft.Status.DISCARDED:
                _sent_after_all(draft, on)
    except Draft.DoesNotExist:
        text = (
            _("The Case was deleted while its email was being sent. The email had already left.")
            if sent
            else _("The Case was deleted while its email was being sent. The email was not sent.")
        )
        raise CaseError(text) from None
    return draft


def _sent_after_all(draft, on: date) -> None:
    """An answer or a withdrawn consent dropped the draft while the mail server was taking it.

    The email did leave, so the history has to say so. A Case that was closed meanwhile stays
    closed; reopened, it waits for the answer to this email.
    """
    with transaction.atomic():
        case = draft.case
        case.refresh_from_db()
        draft.status, draft.sent_on = Draft.Status.SENT, on
        draft.save()
        text = T("This had already left when the Case was changed: {draft}.", draft=_draft_name(draft))
        _record(case, CaseEvent.Kind.SENT, on, text, details=_sent_details(draft))
        closing = case.events.filter(kind=CaseEvent.Kind.STOPPED).order_by("-id").first()
        if case.state == State.CLOSED and closing is not None:
            request = lifecycle.DRAFT_REQUEST.get(DraftKind(draft.kind)) or closing.details.get("was_request", "")
            closing.details |= {"was": str(State.WAITING), "was_request": str(request)}
            closing.save(update_fields=["details"])
        refresh_deadline(case)


def being_sent(draft) -> bool:
    """Whether Unlist may be handing this email to the mail server at this moment."""
    recent = draft.approved_at is not None and draft.approved_at > timezone.now() - SENDING_TAKES
    return draft.status == Draft.Status.APPROVED and recent


def not_sent(draft) -> Draft:
    """An approved email that Unlist could not send: hand it over, with the same Message-ID."""
    Draft.objects.filter(pk=draft.pk, status=Draft.Status.APPROVED).update(status=Draft.Status.HANDED_OVER)
    draft.refresh_from_db()
    return draft


def discard(draft, *, on: date | None = None) -> Draft:
    """Drop a pending draft; the Case goes back to where it was before the draft."""
    with transaction.atomic():
        if not draft.is_pending:
            raise IllegalStep(_("This draft is not pending."))
        if being_sent(draft):
            raise CaseError(_("Unlist is sending this email right now. Look again in a few minutes."))
        _check_pending(draft)
        case = draft.case
        _step(case, Action.DISCARD, _today(on), event_kind=CaseEvent.Kind.DISCARDED, details={"draft": draft.pk})
        _plan_recheck(case, _today(on))
    draft.refresh_from_db()
    return draft


def _plan_recheck(case, on: date) -> None:
    """Give a Case that came back to rest its next re-check date, so it is not forgotten.

    The planned date if it is still ahead (an early re-check was discarded), else one interval
    from now (a due one was).
    """
    from unlist.cases import rechecks

    event = rechecks.resting_event(case)
    if event is None or case.recheck_on is not None:
        return
    days = rechecks.interval_for(case, event)
    if days is None:
        stop(case, on=on, reason=rechecks.NO_RECHECK)
        return
    planned = event.occurred_on + timedelta(days=days)
    case.recheck_on = planned if planned > on else on + timedelta(days=days)
    case.save(update_fields=["recheck_on", "updated_at"])


def was_not_sent(draft) -> Draft:
    """The Operator looked: an email whose sending was interrupted did not leave. The Subject sends it."""
    if draft.status != Draft.Status.APPROVED or being_sent(draft):
        raise CaseError(_("This email is not waiting for that answer."))
    not_sent(draft)
    text = T("Sending was interrupted, and the Operator found that the email had not left.")
    _record(draft.case, CaseEvent.Kind.NOTE, _today(None), text, details={"draft": draft.pk})
    return draft


def mark_sent(draft, *, on: date | None = None) -> Draft:
    """An approved draft was sent on ``on``: record it and start (or move) the clock."""
    return _settle(draft, _today(on))


def _settle(draft, on: date, *, by_unlist: bool = False) -> Draft:
    with transaction.atomic():
        draft.refresh_from_db()
        if draft.status not in (Draft.Status.HANDED_OVER, Draft.Status.APPROVED) or draft.approved_at is None:
            raise IllegalStep(_("Only a draft that was approved and handed over can be marked sent."))
        _check_pending(draft)
        if on > timezone.localdate():
            raise CaseError(_("The send date cannot be in the future."))
        if on < _approved_on(draft):
            raise CaseError(_("The send date cannot be before the day the draft was approved."))
        draft.status, draft.sent_on = Draft.Status.SENT, on
        _step(
            draft.case,
            Action.MARK_SENT,
            on,
            event_kind=CaseEvent.Kind.SENT,
            details=_sent_details(draft),
            sent=by_unlist,
        )
        draft.save()
        if draft.kind == DraftKind.ID_COPY_REPLY:
            _record(
                draft.case,
                CaseEvent.Kind.ID_SENT,
                on,
                T(
                    "ID sent on {date}. The Subject attached it from their own device; Unlist keeps no copy.",
                    date=on,
                ),
                details={"draft": draft.pk},
            )
    return draft


def record_outcome(case, outcome: Action | str, *, on: date | None = None, **details) -> CaseEvent:
    """Record an answer from the Organization (or a bounce).

    ``outcome`` is one of ``lifecycle.OUTCOMES``: ``nothing_held``, ``listing_found``, ``removed``
    (``suppression_confirmed=bool``), ``refused`` (``exception="..."``: the exception it cites),
    ``id_or_details_asked``, ``clarification_asked`` (which data an Access Request is about),
    ``extension_announced`` (``with_reasons=bool``) or ``bounce``. Other keyword arguments (JSON
    values, such as ``note`` or ``reply``) are stored in the event's details.
    """
    try:
        action = Action(outcome)
    except ValueError:
        action = None
    if action not in lifecycle.OUTCOMES:
        raise CaseError(f"Unknown outcome {outcome!r}.")  # not shown
    on = _today(on)
    exception = ""
    suppression = None
    if action is Action.REMOVED:
        suppression = bool(details.pop("suppression_confirmed", False))
    if action is Action.REFUSED:
        exception = (details.pop("exception", "") or details.pop("exception_text", "") or "").strip()
    if action is Action.EXTENSION_ANNOUNCED:
        details["with_reasons"] = bool(details.get("with_reasons", False))
    with transaction.atomic():
        case.refresh_from_db()
        _check_answer_day(case, action, on)
        if action is Action.EXTENSION_ANNOUNCED and _is_overdue(case) and not _extension_counts(case, on, details):
            text = T("The Organization announced an extension. It does not count, so the Case stays overdue.")
            return _record(case, action.value, on, text, details={**details, "before": _snapshot(case)})
        _result, event, _draft = _step(
            case,
            action,
            on,
            event_kind=action.value,
            details=details,
            exception_text=exception,
            suppression_confirmed=suppression,
        )
        if action is Action.EXTENSION_ANNOUNCED:
            deadline = case_deadline(case)
            decision = deadline.extensions[-1] if deadline and deadline.extensions else None
            if decision is not None:
                if decision.accepted:
                    event.details["extension"] = "accepted"
                    add(event.details, T("It counts: the deadline is now {date}.", date=deadline.due_date))
                else:
                    event.details["extension"] = f"ignored: {decision.ignored_reason}"
                    add(event.details, T("It does not count, so the deadline stays as it was."))
                event.save(update_fields=["details"])
    return event


def _check_answer_day(case, action: Action, on: date) -> None:
    """An answer comes after the request, and not in the future: the deadline is worked out from these days.

    A bounce may be older than the day the email was marked sent: it proves that it left earlier.
    """
    if on > timezone.localdate():
        raise CaseError(_("The day an answer arrived cannot be in the future."))
    sent = [event.occurred_on for event in _events(case) if _sent_kind(event) in REQUESTS]
    if sent and on < sent[-1] and action is not Action.BOUNCE:
        day = deadlines.format_date(sent[-1])
        text = _(
            "The request was sent on {date}, so this answer cannot have arrived before. If it was sent earlier, take "
            "back “Sent” on the Case page and enter the right day."
        )
        raise CaseError(text.format(date=day))


def _is_overdue(case) -> bool:
    """Overdue, also while the reminder about it waits for approval or to be sent."""
    pending = case.pending_draft
    return case.state == State.OVERDUE or (pending is not None and pending.return_state == State.OVERDUE)


def _extension_counts(case, on: date, details: dict) -> bool:
    """Whether an extension announced on ``on`` would move the deadline (in time, and with reasons)."""
    found = _deadline_input(case)
    if found is None:
        return False
    kind, events = found
    announced = deadlines.Event(deadlines.EventKind.EXTENSION_ANNOUNCED, on, with_reasons=details["with_reasons"])
    law, country = case_law(case), drafting.country_for(case.organization)
    return deadlines.compute_deadline(law, country, [*events, announced], kind=kind).extensions[-1].accepted


def keep_listing(case, *, on: date | None = None) -> CaseEvent:
    """The Subject keeps the Listing (still a customer): close, no re-check."""
    with transaction.atomic():
        return _step(case, Action.KEEP_LISTING, _today(on), event_kind=CaseEvent.Kind.LISTING_KEPT)[1]


def request_removal(case, *, on: date | None = None, erasure_grounds=None, objection_grounds="") -> Draft:
    """After a Listing was found: draft a Removal Request (asking a Broker for a Suppression Record)."""
    return _draft_step(
        case, Action.REQUEST_REMOVAL, on, erasure_grounds=erasure_grounds, objection_grounds=objection_grounds
    )


def accept_refusal(case, *, on: date | None = None) -> CaseEvent:
    """Accept a refusal: a refused Removal Request rests until the re-check, a refused Access Request closes."""
    with transaction.atomic():
        return _step(case, Action.ACCEPT_REFUSAL, _today(on), event_kind=CaseEvent.Kind.REFUSAL_ACCEPTED)[1]


def ask_reconsider(case, *, on: date | None = None) -> Draft:
    """After a refused or incomplete answer: draft a reply asking to reconsider it, or to complete it."""
    return _draft_step(case, Action.ASK_RECONSIDER, on)


def send_reminder(case, *, on: date | None = None) -> Draft:
    """For an overdue Case: draft a polite reminder (gentle first)."""
    read_first(case)
    return _draft_step(case, Action.SEND_REMINDER, on)


def send_details(case, details: list[str] | None = None, *, on: date | None = None) -> Draft:
    """For a paused Case: draft a reply with the details asked for (default: those the Organization's quirks name).

    A question about which data is meant is answered with "all of it", without details.
    """
    covers_all_data = demands(case)[0] == lifecycle.ASKED_CLARIFICATION
    return _draft_step(case, Action.SEND_DETAILS, on, details=details, covers_all_data=covers_all_data)


def push_back(case, *, on: date | None = None, offered_details: list[str] | None = None) -> Draft:
    """For a paused Case with an ID demand: draft the pushback."""
    return _draft_step(case, Action.PUSH_BACK, on, offered_details=offered_details)


def send_id(case, *, on: date | None = None) -> Draft:
    """The Subject decided to send ID: draft the reply saying it is attached.

    The draft is always handed over (``sending.hands_over``): the Subject attaches the document
    from their own device when sending. Marking it sent records "ID sent on <date>"; Unlist
    never receives or stores the document.
    """
    return _draft_step(case, Action.SEND_ID, on)


def details_language(case) -> str:
    """The language a details reply for this Case is written in."""
    return letter_rules(case, DraftKind.DETAILS_REPLY)[1]


def detail_line(detail, lang: str) -> str:
    """One IdentifyingDetail as a line of a details reply, such as ``Customer number: 12345``."""
    labels = drafting.DETAIL_LABELS.get(detail.kind)
    label = labels.get(lang, labels[drafting.FALLBACK_LANGUAGE]) if labels else detail.get_kind_display()
    return f"{label}: {detail.value}"


def suggested_details(case) -> list:
    """The Subject's IdentifyingDetails the Organization is known to ask for (pre-selected in the picker)."""
    details = list(case.subject.details.all())
    lang = details_language(case)
    wanted = set(drafting.identifying_lines(case.organization, details, lang))
    return [detail for detail in details if detail_line(detail, lang) in wanted]


def send_chosen_details(case, chosen, *, on: date | None = None) -> Draft:
    """Draft a details reply with exactly the chosen IdentifyingDetails of the Case's Subject."""
    chosen = list(chosen)
    if not chosen:
        raise CaseError(_("Choose at least one detail to send."))
    if any(detail.subject_id != case.subject_id for detail in chosen):
        raise CaseError(_("Only the Subject's own details can be sent."))
    lang = details_language(case)
    return send_details(case, [detail_line(detail, lang) for detail in chosen], on=on)


PORTAL_STATES = (State.WAITING, State.PAUSED, State.OVERDUE)


def hand_over_to_portal(case, url: str, *, on: date | None = None) -> CaseEvent:
    """The Organization insists on its own portal or web form: hand that step to the Subject.

    Records the portal link on the Case. Nothing else changes: the Subject uses the portal, and
    the Organization's answer is recorded as usual.
    """
    url = (url or "").strip()
    if not url:
        raise CaseError(_("Enter the link to the Organization's portal or web form."))
    if case.state not in PORTAL_STATES:
        raise IllegalStep(_("A portal demand only matters while a request is open."))
    return _record(
        case,
        CaseEvent.Kind.PORTAL_HANDED_OVER,
        _today(on),
        T(
            "The Organization insists on its own portal or web form. Handed over to the Subject to use it: {url}",
            url=url,
        ),
        details={"url": url},
    )


def authority_letter(case, operator_name: str, *, on: date | None = None) -> CaseEvent:
    """Write a dated letter of authority for this Case's Organization only, and record it.

    A fresh letter each time: never reused for another Organization or a later date. The text is
    kept in the event so it can be printed again for this Case.
    """
    operator_name = " ".join((operator_name or "").split())
    if not operator_name:
        raise CaseError(_("Enter the Operator's name for the letter."))
    on = _today(on)
    require_consent(case.subject)
    organization, subject = case.organization, case.subject
    jurisdiction, lang = letter_rules(case, "authority_letter")
    context = {
        "jurisdiction": jurisdiction,
        "reference": case.reference,
        "subject_name": subject.name,
        "subject_email": _sender(subject),
        "organization_name": organization.name,
        "operator_name": operator_name,
        "letter_date": drafting.format_date(on, lang),
    }
    if subject.is_child and subject.parental_responsibility:
        context["parent_name"] = subject.parental_responsibility
    subject_line, body = templating.render("authority_letter", lang, context)
    return _record(
        case,
        CaseEvent.Kind.AUTHORITY_LETTER,
        on,
        T("Letter of authority for {organization} written, dated {date}.", organization=organization.name, date=on),
        details={
            "organization": organization.slug,
            "operator_name": operator_name,
            "lang": lang,
            "subject_line": subject_line,
            "letter": body,
        },
    )


def bounced_address(case) -> str:
    """Where the email went that came back, for a Case whose email bounced."""
    if case.state != State.UNDELIVERABLE:
        return ""
    sent = _last_sent(case)
    return sent.details.get("recipient", "") if sent is not None else ""


def fix_contact(case, *, on: date | None = None) -> Draft:
    """After a bounce, once the Organization's contact is corrected: draft what bounced again."""
    return _draft_step(case, Action.FIX_CONTACT, on)


def prepare_recheck(case, *, on: date | None = None, reason: str = "") -> Draft:
    """For a resting Case: draft the fresh Access Request of a re-check (``rechecks.py`` schedules it).

    Never before ``recheck_on``, unless the Operator asks with a ``reason`` (an early re-check),
    which is recorded in the event.
    """
    on = _today(on)
    reason = " ".join((reason or "").split())
    details = {}
    if case.state == State.RESTING and (case.recheck_on is None or on < case.recheck_on):
        if not reason:
            text = (
                _(
                    "Too early: the re-check is on {date}. A fresh Access Request before then needs a reason (use "
                    "“Early re-check” on the Case page)."
                ).format(date=deadlines.format_date(case.recheck_on))
                if case.recheck_on
                else _(
                    "Too early: the re-check is not planned. A fresh Access Request before then needs a reason (use "
                    "“Early re-check” on the Case page)."
                )
            )
            raise CaseError(text)
        details = {"early": True, "reason": reason}
    with transaction.atomic():
        require_consent(case.subject)
        _result, event, draft = _step(
            case, Action.RECHECK_DUE, on, event_kind=CaseEvent.Kind.RECHECK_DUE, details=details
        )
        if details:
            add(event.details, T("Early re-check, asked by the Operator: {reason}", reason=reason))
            event.save(update_fields=["details"])
    return draft


def draft_complaint(case, *, on: date | None = None) -> CaseEvent:
    """Move to "Complaint draft": after overdue plus a reminder, after a refusal, after an ID demand
    repeated despite a pushback, or after a returned Listing (a Suppression Record was confirmed).

    The registered ``complaint_drafters`` (``complaints.on_complaint_drafted``) then prepare it.
    """
    read_first(case)
    with transaction.atomic():
        require_consent(case.subject)
        event = _step(case, Action.DRAFT_COMPLAINT, _today(on), event_kind=CaseEvent.Kind.COMPLAINT_DRAFTED)[1]
        for drafter in list(complaint_drafters):
            drafter(case)
    return event


def complaint_lodged(case, *, on: date | None = None) -> CaseEvent:
    with transaction.atomic():
        return _step(case, Action.COMPLAINT_LODGED, _today(on), event_kind=CaseEvent.Kind.COMPLAINT_LODGED)[1]


def stop(case, *, on: date | None = None, reason: str = "") -> CaseEvent:
    """Close the Case and discard any pending draft."""
    with transaction.atomic():
        return _step(
            case, Action.STOP, _today(on), event_kind=CaseEvent.Kind.STOPPED, details={"reason": reason}, reason=reason
        )[1]


def reopen(case, *, on: date | None = None) -> CaseEvent:
    """Reopen a closed Case: where a decision closed it, or, after an answer, with nothing in flight."""
    with transaction.atomic():
        require_consent(case.subject)
        return _step(case, Action.REOPEN, _today(on), event_kind=CaseEvent.Kind.REOPENED)[1]


def mark_overdue_if_due(case, *, today: date | None = None) -> bool:
    """Mark a waiting Case overdue once ``overdue_from`` has come. True if it was marked."""
    today = _today(today)
    with transaction.atomic():
        case.refresh_from_db()
        refresh_deadline(case)
        if case.state != State.WAITING or case.overdue_from is None or today < case.overdue_from:
            return False
        _step(case, Action.MARK_OVERDUE, case.overdue_from, event_kind=CaseEvent.Kind.OVERDUE)
    return True


def set_recheck_override(case, value: str) -> Case:
    """Days between re-checks for this Case, ``"close"``, or empty for the Organization's default.

    For a resting Case the re-check date is worked out again from the day it came to rest
    (``rechecks.reschedule``); with no re-check left, the Case closes.
    """
    from unlist.cases import rechecks
    from unlist.cases.models import validate_recheck_override

    value = (value or "").strip().lower()
    validate_recheck_override(value)
    with transaction.atomic():
        case.recheck_override = value
        case.save(update_fields=["recheck_override", "updated_at"])
        rechecks.reschedule(case)
    return case


def add_note(case, text: T | str, *, on: date | None = None, details: dict | None = None) -> CaseEvent:
    """Record a dated note on the Case. Changes nothing else (no state, no clock)."""
    return _record(case, CaseEvent.Kind.NOTE, _today(on), text, details=details)


@transaction.atomic
def edit_draft(draft, *, subject_line: str, body: str, on: date | None = None) -> Draft:
    """Change the text of a draft awaiting approval. The reference code must stay in the subject line."""
    subject_line = " ".join((subject_line or "").split())
    draft.refresh_from_db()
    if draft.status != Draft.Status.AWAITING_APPROVAL:
        raise IllegalStep(_("Only a draft awaiting approval can be changed."))
    if draft.case.reference not in subject_line:
        raise CaseError(
            _("Keep the reference code {case} in the subject line, so replies can be matched.").format(
                case=draft.case.reference
            )
        )
    draft.subject_line = subject_line
    draft.body = (body or "").replace("\r\n", "\n")
    draft.save(update_fields=["subject_line", "body"])
    _record(
        draft.case, CaseEvent.Kind.NOTE, _today(on), T("The Operator edited the draft."), details={"draft": draft.pk}
    )
    return draft
