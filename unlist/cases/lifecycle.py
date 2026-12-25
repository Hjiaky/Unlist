# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""The Case state machine: which step may follow which, and why not.

A port of the pure ``UnlistCase`` module in ``docs/prototypes/request-lifecycle.html`` (spec
section 4, decisions on https://github.com/Hjiaky/Unlist/issues/4). Pure: no Django, no dates.

    result = transition(case_state, Action.APPROVE, sent=False)
    if result.error: ...            # plain words, the state is unchanged
    else: result.case               # the new CaseState

Dates and deadlines live elsewhere: the deadline engine (``deadlines.py``) works out when an
answer is due, and the services (``services.py``) turn "the deadline has passed" into
``Action.MARK_OVERDUE`` and "the re-check date has come" into ``Action.RECHECK_DUE``. The
result tells the caller what to do outside the state: which draft to prepare
(``new_draft``), which draft went out (``delivered``), which pending draft to drop
(``discarded_draft``) and after how many days to re-check (``recheck_in_days``).

Rules kept from the prototype
-----------------------------
- Ask, then delete: a Case starts with an Access Request; a Removal Request follows only once a
  Listing is known, unless the Case was set to "request removal directly".
- Every email is a draft that waits for approval. Approving either sends it (a live sender took
  it) or hands it over to the Subject, who marks it sent; only then does the clock start.
- Gentle first: overdue leads to a reminder, and only after a reminder to a Complaint draft. A
  refusal may go straight to a Complaint draft.
- Late answers still move a Case on, also after a Complaint draft or a lodged Complaint.
- A bounce means the clock never started; the contact is fixed and the request prepared again.
- After a Listing is found the Subject removes or keeps; after a refusal the Subject accepts,
  asks again, or drafts a Complaint.
- After "nothing held", Brokers rest until a re-check and others close; after "removed" every
  Organization rests. Both are overridable per Organization or per Case (``recheck_intervals``).

Changes to the prototype (decided by agent, ticket #47)
-------------------------------------------------------
- An answer from the Organization is also taken while a follow-up draft (a reminder, details
  reply, ID pushback or reconsider reply) waits for approval or for the Subject to send it.
  The pending draft is then discarded. Without this, a reminder prepared by the scheduler
  would block a late answer.
- "Nothing held" also answers a Removal Request (a Case that asked for removal directly, or an
  Organization that deleted the data before it answered).

Changes for re-checks (decided by agent, ticket #51)
----------------------------------------------------
- A returned Listing: when a re-check finds a Listing at a Broker that had confirmed a
  Suppression Record (``suppression_record``), the Subject may go straight to a Complaint draft
  besides removing or keeping (spec section 8).

Changes for Complaints (decided by agent, ticket #52)
-----------------------------------------------------
- Persistent ID demands (spec section 9): a Complaint may be drafted while the Case is paused if
  the Subject already pushed back on an ID demand in the current request (``pushed_back``) and the
  Organization asked again. Gentle first: the pushback comes before the Complaint.

ID and details demands (decided by agent, ticket #50)
-----------------------------------------------------
- A clarification request ("please specify which data") is its own outcome,
  ``CLARIFICATION_ASKED``. It pauses the clock like an ID or details demand, but only for an
  Access Request (the deadline engine's rule), and it is answered with a details reply: no
  pushback, no ID.
- The Subject may decide to send an ID document anyway (``SEND_ID``). Unlist drafts a reply
  saying it is attached; the Subject attaches it from their own device when sending, so that
  draft is always handed over. Unlist never stores the document.
- Unlist pushes back once per request. A second ID demand after the pushback (``pushed_back``)
  leaves the Subject's choice: send ID, or draft a Complaint.

Revision before the household trial (decided by agent, ticket #58)
------------------------------------------------------------------
- Imported mail is read late. An ID demand, a clarification, an extension or a bounce is also
  taken once the Case is overdue; the deadline engine decides what it does to the clock.
- An answer may still change after a refusal or a Listing ("we have now deleted it"), and may
  arrive although an email bounced.
- "Removed" also answers an Access Request: some Organizations erase instead of sending a copy.
- Gentle first for Access Requests too: after a refused or incomplete answer Unlist can ask the
  Organization to complete it (``ASK_RECONSIDER``) before a Complaint. After a refused Access
  Request the Subject may also ask for removal.
- A clarification is answered without details: the request covers all data.
- When a follow-up bounces, the request itself did arrive: its clock is kept and the follow-up
  is prepared again (``last_sent``).
- Reopening a Case that was closed by a decision takes it back to where that decision was made
  (``stopped_in``), so an answer to a request that already went out can still be recorded.
"""

from dataclasses import dataclass, replace
from enum import StrEnum

from django.utils.translation import gettext as _
from django.utils.translation import gettext_lazy, gettext_noop

from unlist.core.texts import T, join

BROKER_RECHECK_DAYS = 90
OTHER_RECHECK_DAYS = 365
CLOSE = "close"


class State(StrEnum):
    FOUND = "found"
    AWAITING_APPROVAL = "awaiting_approval"
    HANDED_OVER = "handed_over"
    WAITING = "waiting"
    PAUSED = "paused"
    OVERDUE = "overdue"
    UNDELIVERABLE = "undeliverable"
    LISTING_FOUND = "listing_found"
    REFUSED = "refused"
    COMPLAINT_DRAFT = "complaint_draft"
    COMPLAINT_LODGED = "complaint_lodged"
    RESTING = "resting"
    CLOSED = "closed"


STATE_LABELS = {
    State.FOUND: gettext_lazy("Found"),
    State.AWAITING_APPROVAL: gettext_lazy("Draft awaiting approval"),
    State.HANDED_OVER: gettext_lazy("Approved, not sent yet"),
    State.WAITING: gettext_lazy("Waiting"),
    State.PAUSED: gettext_lazy("Paused"),
    State.OVERDUE: gettext_lazy("Overdue"),
    State.UNDELIVERABLE: gettext_lazy("Undeliverable"),
    State.LISTING_FOUND: gettext_lazy("Listing found"),
    State.REFUSED: gettext_lazy("Refused or partly done"),
    State.COMPLAINT_DRAFT: gettext_lazy("Complaint draft"),
    State.COMPLAINT_LODGED: gettext_lazy("Complaint lodged"),
    State.RESTING: gettext_lazy("Resting"),
    State.CLOSED: gettext_lazy("Closed"),
}

STATE_TEXT = {
    State.FOUND: gettext_lazy("No request is running."),
    State.AWAITING_APPROVAL: gettext_lazy("A draft is ready and waits for approval."),
    State.HANDED_OVER: gettext_lazy("Nothing has left yet. Send it by hand, then mark it sent."),
    State.WAITING: gettext_lazy("Sent. Waiting for the Organization's answer."),
    State.PAUSED: gettext_lazy("The Organization asked something back and waits for the answer."),
    State.OVERDUE: gettext_lazy("No answer by the deadline."),
    State.UNDELIVERABLE: gettext_lazy("The email bounced. The contact needs fixing."),
    State.LISTING_FOUND: gettext_lazy("A Listing was found. The Subject decides: remove or keep."),
    State.REFUSED: gettext_lazy("The Organization refused, or did only part. The Subject decides what next."),
    State.COMPLAINT_DRAFT: gettext_lazy("A Complaint draft is ready. The Subject lodges it themselves."),
    State.COMPLAINT_LODGED: gettext_lazy("A Complaint was lodged with the Supervisory Authority."),
    State.RESTING: gettext_lazy("Done for now. Resting until the re-check."),
    State.CLOSED: gettext_lazy("Closed."),
}

# Who acts next: the Operator, the Subject, or (None) neither of them. Then what they do.
OPERATOR, SUBJECT = "Operator", "Subject"
NEXT = {
    State.FOUND: (OPERATOR, gettext_lazy("prepare the request, or stop")),
    State.AWAITING_APPROVAL: (OPERATOR, gettext_lazy("approve or discard")),
    State.HANDED_OVER: (SUBJECT, gettext_lazy("send it, then mark it sent")),
    State.WAITING: (None, gettext_lazy("The Organization")),
    State.PAUSED: (SUBJECT, gettext_lazy("answer, or push back")),
    State.OVERDUE: (OPERATOR, gettext_lazy("a reminder first, then a Complaint draft")),
    State.UNDELIVERABLE: (OPERATOR, gettext_lazy("fix the contact")),
    State.LISTING_FOUND: (SUBJECT, gettext_lazy("remove or keep, or ask for what is missing")),
    State.REFUSED: (SUBJECT, gettext_lazy("accept, ask again, or draft a Complaint")),
    State.COMPLAINT_DRAFT: (SUBJECT, gettext_lazy("lodge the Complaint")),
    State.COMPLAINT_LODGED: (None, gettext_lazy("The Supervisory Authority, outside Unlist")),
    State.RESTING: (None, gettext_lazy("Nobody, until the re-check date")),
    State.CLOSED: (None, gettext_lazy("Nobody (it can be reopened)")),
}


def next_actor(state: State, operator: str = OPERATOR, subject: str = SUBJECT) -> str:
    """Who acts next and what they do, with the names to use for the Operator and the Subject."""
    who, what = NEXT[state]
    return str(what) if who is None else f"{operator if who == OPERATOR else subject} ({what})"


class Request(StrEnum):
    ACCESS = "access"
    REMOVAL = "removal"


class DraftKind(StrEnum):
    """What a draft is. The values are the mail template kinds (``templating.KINDS``)."""

    ACCESS_REQUEST = "access_request"
    REMOVAL_REQUEST = "removal_request"
    REMINDER = "reminder"
    DETAILS_REPLY = "details_reply"
    ID_PUSHBACK = "id_pushback"
    ID_COPY_REPLY = "id_copy_reply"
    RECONSIDER = "reconsider"


REQUEST_DRAFT = {Request.ACCESS: DraftKind.ACCESS_REQUEST, Request.REMOVAL: DraftKind.REMOVAL_REQUEST}
DRAFT_REQUEST = {kind: request for request, kind in REQUEST_DRAFT.items()}

DRAFT_NAMES = {
    DraftKind.ACCESS_REQUEST: gettext_lazy("Access Request"),
    DraftKind.REMOVAL_REQUEST: gettext_lazy("Removal Request"),
    DraftKind.REMINDER: gettext_lazy("Reminder"),
    DraftKind.DETAILS_REPLY: gettext_lazy("Reply with the details asked for"),
    DraftKind.ID_PUSHBACK: gettext_lazy("Reply pushing back on the ID demand"),
    DraftKind.ID_COPY_REPLY: gettext_lazy("Reply the Subject sends with their ID attached"),
    DraftKind.RECONSIDER: gettext_lazy("Reply asking the Organization to reconsider or complete its answer"),
}


class Action(StrEnum):
    PREPARE_REQUEST = "prepare_request"
    REQUEST_REMOVAL = "request_removal"
    KEEP_LISTING = "keep_listing"
    APPROVE = "approve"
    MARK_SENT = "mark_sent"
    DISCARD = "discard"
    # The Organization answers
    NOTHING_HELD = "nothing_held"
    LISTING_FOUND = "listing_found"
    REMOVED = "removed"
    REFUSED = "refused"
    ID_OR_DETAILS_ASKED = "id_or_details_asked"
    CLARIFICATION_ASKED = "clarification_asked"
    EXTENSION_ANNOUNCED = "extension_announced"
    BOUNCE = "bounce"
    # Follow-ups
    SEND_DETAILS = "send_details"
    PUSH_BACK = "push_back"
    SEND_ID = "send_id"
    FIX_CONTACT = "fix_contact"
    MARK_OVERDUE = "mark_overdue"
    SEND_REMINDER = "send_reminder"
    DRAFT_COMPLAINT = "draft_complaint"
    COMPLAINT_LODGED = "complaint_lodged"
    ACCEPT_REFUSAL = "accept_refusal"
    ASK_RECONSIDER = "ask_reconsider"
    STOP = "stop"
    REOPEN = "reopen"
    RECHECK_DUE = "recheck_due"


OUTCOMES = (
    Action.NOTHING_HELD,
    Action.LISTING_FOUND,
    Action.REMOVED,
    Action.REFUSED,
    Action.ID_OR_DETAILS_ASKED,
    Action.CLARIFICATION_ASKED,
    Action.EXTENSION_ANNOUNCED,
    Action.BOUNCE,
)

OUTCOME_LABELS = {
    Action.NOTHING_HELD: gettext_lazy('"We hold nothing"'),
    Action.LISTING_FOUND: gettext_lazy("Sent the data it holds (a Listing exists)"),
    Action.REMOVED: gettext_lazy("Confirmed removal"),
    Action.REFUSED: gettext_lazy("Refused, or did only part"),
    Action.ID_OR_DETAILS_ASKED: gettext_lazy("Asked for ID or more details"),
    Action.CLARIFICATION_ASKED: gettext_lazy("Asked which data the Access Request is about (clarification)"),
    Action.EXTENSION_ANNOUNCED: gettext_lazy("Announced an extension"),
    Action.BOUNCE: gettext_lazy("The email bounced"),
}

ACTION_LABELS = {
    Action.PREPARE_REQUEST: gettext_lazy("Prepare the request"),
    Action.REQUEST_REMOVAL: gettext_lazy("Ask for removal"),
    Action.KEEP_LISTING: gettext_lazy("Keep the Listing"),
    Action.SEND_DETAILS: gettext_lazy("Send the details asked for"),
    Action.PUSH_BACK: gettext_lazy("Push back on the ID demand"),
    Action.SEND_ID: gettext_lazy("The Subject sends ID anyway"),
    Action.FIX_CONTACT: gettext_lazy("Contact fixed: prepare the email again"),
    Action.SEND_REMINDER: gettext_lazy("Prepare a reminder"),
    Action.DRAFT_COMPLAINT: gettext_lazy("Draft a Complaint"),
    Action.COMPLAINT_LODGED: gettext_lazy("Mark the Complaint as lodged"),
    Action.ACCEPT_REFUSAL: gettext_lazy("Accept the refusal"),
    Action.ASK_RECONSIDER: gettext_lazy("Ask the Organization to reconsider or complete its answer"),
    Action.STOP: gettext_lazy("Stop pursuing this Organization"),
    Action.REOPEN: gettext_lazy("Reopen the Case"),
}

# States in which an answer from the Organization is still expected or still welcome.
LATE_OK = (
    State.WAITING,
    State.PAUSED,
    State.OVERDUE,
    State.UNDELIVERABLE,
    State.LISTING_FOUND,
    State.REFUSED,
    State.COMPLAINT_DRAFT,
    State.COMPLAINT_LODGED,
)
# States in which the Organization can ask something back, announce an extension, or an email can
# bounce. Overdue counts: mail is often imported long after it came.
ASK_OK = (State.WAITING, State.OVERDUE)
FOLLOW_UPS = (
    DraftKind.REMINDER,
    DraftKind.DETAILS_REPLY,
    DraftKind.ID_PUSHBACK,
    DraftKind.ID_COPY_REPLY,
    DraftKind.RECONSIDER,
)
# Drafts that answer an ID, details or clarification demand: sending one lets the clock run again.
ANSWERS = (DraftKind.DETAILS_REPLY, DraftKind.ID_PUSHBACK, DraftKind.ID_COPY_REPLY)
# What a paused Case waits for (``CaseState.asked``).
ASKED_ID_OR_DETAILS = "id_or_details"
ASKED_CLARIFICATION = "clarification"
# States where the Organization's clock matters.
CLOCK_STATES = (State.WAITING, State.PAUSED, State.OVERDUE)


@dataclass(frozen=True)
class CaseState:
    """Everything the rules look at. ``draft`` and ``draft_back`` describe the pending draft, if any."""

    state: State = State.FOUND
    request: Request | None = None
    draft: DraftKind | None = None
    draft_back: State | None = None
    reminders: int = 0
    broker: bool = False
    direct_removal: bool = False
    recheck_after_nothing: int | None = None
    """Days until the re-check after "nothing held"; ``None`` closes the Case instead."""
    recheck_after_removed: int | None = BROKER_RECHECK_DAYS
    """Days until the re-check after "removed" or an accepted partial removal; ``None`` closes."""
    result: str = ""
    suppression_record: bool = False
    """A Suppression Record was confirmed earlier in this Case, so a Listing found now has returned."""
    asked: str | None = None
    """For a paused Case: ``"id_or_details"`` or ``"clarification"``; None if unknown."""
    pushed_back: bool = False
    """An ID pushback was sent for the current request."""
    last_sent: DraftKind | None = None
    """What was sent last: after a bounce, this is what did not arrive."""
    stopped_in: State | None = None
    """For a Case closed by a decision (stopped, kept, accepted): the state to go back to when reopened."""
    stopped_request: Request | None = None
    """The request that was in flight when the Case was closed."""


@dataclass(frozen=True)
class Transition:
    case: CaseState
    error: str | None = None
    messages: tuple[T, ...] = ()
    new_draft: DraftKind | None = None
    delivered: DraftKind | None = None
    discarded_draft: DraftKind | None = None
    recheck_in_days: int | None = None

    @property
    def ok(self) -> bool:
        return self.error is None

    @property
    def text(self) -> str:
        return join(self.messages)


def recheck_intervals(
    broker: bool, organization_default: int | None = None, case_override: int | str | None = None
) -> tuple[int | None, int | None]:
    """Days until the re-check after (nothing held, removed); ``None`` means close instead.

    Spec section 8: Brokers 90 days after either; others 365 days after "removed" and none after
    "nothing held". The Organization's re-check default replaces both; a Case override (days, or
    ``"close"`` for never) beats it.
    """
    if case_override == CLOSE:
        return None, None
    if case_override not in (None, ""):
        days = int(case_override)
        return days, days
    if organization_default:
        return organization_default, organization_default
    if broker:
        return BROKER_RECHECK_DAYS, BROKER_RECHECK_DAYS
    return None, OTHER_RECHECK_DAYS


def initial(
    *, broker: bool = False, direct_removal: bool = False, organization_default=None, case_override=None
) -> CaseState:
    nothing, removed = recheck_intervals(broker, organization_default, case_override)
    return CaseState(
        broker=broker,
        direct_removal=direct_removal,
        recheck_after_nothing=nothing,
        recheck_after_removed=removed,
    )


def transition(
    s: CaseState,
    action: Action | str,
    *,
    sent: bool = False,
    live: bool = False,
    suppression_confirmed: bool = False,
    reason: str = "",
) -> Transition:
    """Apply ``action`` to ``s``. On an illegal action, ``error`` says why and ``case`` is ``s``.

    ``sent`` (for MARK_SENT): Unlist sent the draft, not the Subject.
    ``live`` (for APPROVE): Unlist sends the draft now, so it is not handed over to the Subject.
    ``suppression_confirmed`` (for REMOVED): the Broker confirmed a Suppression Record.
    ``reason`` (for STOP): why the Case was stopped, kept as its result.
    """
    try:
        action = Action(action)
    except ValueError:
        return Transition(s, error=_("Unknown action."))

    changes: dict = {}
    messages: list[T] = []
    effects: dict = {}

    def say(text: T):
        messages.append(text)

    def ok():
        return Transition(replace(s, **changes), None, tuple(messages), **effects)

    def no(why):
        return Transition(s, error=why)

    def make_draft(kind: DraftKind):
        changes.update(state=State.AWAITING_APPROVAL, draft=kind, draft_back=s.state)
        effects["new_draft"] = kind

    def rest(result, days):
        changes.update(result=result, request=None, draft=None, draft_back=None)
        if days is None:
            changes["state"] = State.CLOSED
            say(T("Case closed. No re-check is planned."))
        else:
            changes["state"] = State.RESTING
            effects["recheck_in_days"] = days
            say(
                T("Done for now. Re-check in 1 day.")
                if days == 1
                else T("Done for now. Re-check in {days} days.", days=days)
            )

    def close(result, back: State):
        """Closed by a decision, not by an answer: reopening goes ``back``."""
        changes.update(state=State.CLOSED, result=result, request=None, draft=None, draft_back=None)
        changes.update(stopped_in=back, stopped_request=s.request)

    def deliver(kind: DraftKind):
        effects["delivered"] = kind
        changes.update(draft=None, draft_back=None, state=State.WAITING, last_sent=kind)
        if kind in DRAFT_REQUEST:
            changes.update(request=DRAFT_REQUEST[kind], reminders=0, result="", pushed_back=False, asked=None)
        elif kind is DraftKind.REMINDER:
            changes["reminders"] = s.reminders + 1
        elif kind in ANSWERS:
            changes["asked"] = None
            if kind is DraftKind.ID_PUSHBACK:
                changes["pushed_back"] = True
            say(T("The clock runs again."))
        say(T("{draft} sent.", draft=DRAFT_NAMES[kind]))

    # The state an answer from the Organization is judged against: while a follow-up draft is
    # pending, the state it was prepared in.
    effective = s.state
    pending_follow_up = (
        s.state in (State.AWAITING_APPROVAL, State.HANDED_OVER) and s.draft in FOLLOW_UPS and s.draft_back in LATE_OK
    )
    if action in OUTCOMES and pending_follow_up:
        effective = s.draft_back

    def drop_pending_follow_up():
        if pending_follow_up:
            effects["discarded_draft"] = s.draft
            changes.update(draft=None, draft_back=None)
            say(
                T(
                    "The pending draft ({draft}) was discarded because the Organization answered.",
                    draft=DRAFT_NAMES[s.draft],
                )
            )

    not_open = _("The Organization has not been asked anything that is still open.")

    match action:
        case Action.PREPARE_REQUEST:
            if s.state is not State.FOUND:
                return no(_("A request is only prepared for a Case where nothing is in flight."))
            kind = DraftKind.REMOVAL_REQUEST if s.direct_removal else DraftKind.ACCESS_REQUEST
            make_draft(kind)
            if s.direct_removal:
                say(T("Unlist prepared a Removal Request directly, as chosen for this Case. It waits for approval."))
            else:
                say(T("Unlist prepared an Access Request. It waits for approval."))

        case Action.REQUEST_REMOVAL:
            access_refused = s.state is State.REFUSED and s.request is Request.ACCESS
            if s.state is not State.LISTING_FOUND and not access_refused:
                return no(
                    _(
                        "Ask, then delete: a Removal Request is only sent after the Organization answered an Access "
                        "Request."
                    )
                )
            make_draft(DraftKind.REMOVAL_REQUEST)
            if s.broker:
                say(
                    T(
                        "The Subject chose removal. Unlist prepared a Removal Request that also asks the Broker to "
                        "keep a minimal Suppression Record, so the Subject is not listed again."
                    )
                )
            else:
                say(T("The Subject chose removal. Unlist prepared a Removal Request."))

        case Action.KEEP_LISTING:
            if s.state is not State.LISTING_FOUND:
                return no(_("There is no Listing to decide about right now."))
            close(
                gettext_noop("Kept by choice (the Subject still wants this Organization to hold the data)"),
                State.LISTING_FOUND,
            )
            say(T("The Subject chose to keep the Listing. Case closed, no re-check."))

        case Action.APPROVE:
            if s.state is not State.AWAITING_APPROVAL:
                return no(_("Nothing is waiting for approval."))
            changes["state"] = State.HANDED_OVER
            if live:
                say(T("Approved. Unlist sends it from the Subject's mailbox."))
            else:
                say(T("Approved. Unlist handed the email to the Subject to send from their own mail app."))

        case Action.MARK_SENT:
            if s.state is not State.HANDED_OVER:
                return no(_("No email is waiting to be sent by hand."))
            say(T("Unlist sent it.") if sent else T("The Subject sent it and marked it as sent."))
            deliver(s.draft)

        case Action.DISCARD:
            if s.state not in (State.AWAITING_APPROVAL, State.HANDED_OVER):
                return no(_("There is no draft to discard."))
            say(T("Draft discarded ({draft}).", draft=DRAFT_NAMES[s.draft]))
            effects["discarded_draft"] = s.draft
            changes.update(state=s.draft_back, draft=None, draft_back=None)

        case Action.NOTHING_HELD:
            if effective not in LATE_OK:
                return no(not_open)
            drop_pending_follow_up()
            say(T("The Organization answered: it holds nothing about the Subject."))
            rest(gettext_noop("Nothing held"), s.recheck_after_nothing)

        case Action.LISTING_FOUND:
            if effective not in LATE_OK:
                return no(not_open)
            if s.request is not Request.ACCESS:
                return no(_("A copy of the data answers an Access Request, and none is open."))
            drop_pending_follow_up()
            changes["state"] = State.LISTING_FOUND
            say(T("The Organization sent the data it holds. A Listing exists. The Subject decides what to do."))

        case Action.REMOVED:
            if effective not in LATE_OK:
                return no(not_open)
            drop_pending_follow_up()
            if s.request is Request.ACCESS:
                say(T("The Organization erased the data instead of sending a copy."))
            if s.broker and suppression_confirmed:
                say(
                    T(
                        "The Broker confirmed the removal and that it keeps a minimal Suppression Record, so it will "
                        "not list the Subject again."
                    )
                )
                rest(gettext_noop("Removed, Suppression Record confirmed"), s.recheck_after_removed)
            elif s.broker:
                say(
                    T(
                        "The Broker confirmed the removal but said nothing about a Suppression Record. It may list the "
                        "Subject again; the re-check will show it."
                    )
                )
                rest(gettext_noop("Removed, no Suppression Record confirmed"), s.recheck_after_removed)
            else:
                say(T("The Organization confirmed the removal."))
                rest(gettext_noop("Removed"), s.recheck_after_removed)

        case Action.REFUSED:
            if effective not in LATE_OK:
                return no(not_open)
            drop_pending_follow_up()
            changes["state"] = State.REFUSED
            say(T("The Organization refused, or did only part."))

        case Action.ID_OR_DETAILS_ASKED:
            if effective not in ASK_OK:
                return no(_("The Organization can only ask for ID or details while a request is open."))
            drop_pending_follow_up()
            changes.update(state=State.PAUSED, asked=ASKED_ID_OR_DETAILS)
            if s.pushed_back:
                say(
                    T(
                        "The Organization asked again after the pushback. The clock is paused. The Subject chooses: "
                        "send ID, or draft a Complaint."
                    )
                )
            else:
                say(T("The Organization asked for ID or more details. The clock is paused until the Subject answers."))

        case Action.CLARIFICATION_ASKED:
            if effective not in ASK_OK:
                return no(_("The Organization can only ask for clarification while a request is open."))
            if s.request is not Request.ACCESS:
                return no(
                    _(
                        "A clarification of which data is meant only applies to an Access Request. Record a question "
                        "about a Removal Request as asking for ID or details."
                    )
                )
            drop_pending_follow_up()
            changes.update(state=State.PAUSED, asked=ASKED_CLARIFICATION)
            say(
                T(
                    "The Organization asked which data the Access Request is about. The clock is paused until the "
                    "Subject answers."
                )
            )

        case Action.EXTENSION_ANNOUNCED:
            if effective not in ASK_OK:
                return no(_("An extension notice only matters while a request is open."))
            drop_pending_follow_up()
            changes["state"] = State.WAITING
            say(T("The Organization announced an extension. Whether it counts is worked out in the deadline."))

        case Action.BOUNCE:
            if effective not in ASK_OK:
                return no(_("Only a sent email can bounce."))
            drop_pending_follow_up()
            changes["state"] = State.UNDELIVERABLE
            if s.last_sent in FOLLOW_UPS and s.last_sent is not DraftKind.RECONSIDER:
                say(
                    T(
                        "The email bounced ({draft}). The request itself had arrived, so its deadline stays.",
                        draft=DRAFT_NAMES[s.last_sent],
                    )
                )
            else:
                say(T("The email bounced. The clock never started: the Organization did not receive it."))

        case Action.SEND_DETAILS:
            if s.state is not State.PAUSED:
                return no(_("The Organization has not asked for anything."))
            make_draft(DraftKind.DETAILS_REPLY)
            if s.asked == ASKED_CLARIFICATION:
                say(T("Unlist prepared a reply saying that the request covers all data."))
            else:
                say(T("Unlist prepared a reply with the details asked for."))

        case Action.PUSH_BACK:
            if s.state is not State.PAUSED or s.asked == ASKED_CLARIFICATION:
                return no(_("There is no ID demand to push back on."))
            if s.pushed_back:
                return no(_("Unlist already pushed back once. The Subject chooses: send ID, or draft a Complaint."))
            make_draft(DraftKind.ID_PUSHBACK)
            say(T("Unlist prepared a reply saying the ID demand goes too far."))

        case Action.SEND_ID:
            if s.state is not State.PAUSED or s.asked == ASKED_CLARIFICATION:
                return no(_("There is no ID demand to answer."))
            make_draft(DraftKind.ID_COPY_REPLY)
            say(
                T(
                    "The Subject decided to send ID. Unlist prepared a reply saying it is attached. The Subject "
                    "attaches the document from their own device when sending; Unlist never stores it."
                )
            )

        case Action.FIX_CONTACT:
            if s.state is not State.UNDELIVERABLE:
                return no(_("No email has bounced."))
            kind = s.last_sent or REQUEST_DRAFT[s.request]
            make_draft(kind)
            say(T("Contact corrected. Unlist prepared the {draft} again.", draft=DRAFT_NAMES[kind]))

        case Action.MARK_OVERDUE:
            if s.state is not State.WAITING:
                return no(_("Only a Case waiting for an answer can become overdue."))
            changes["state"] = State.OVERDUE
            say(T("No answer by the deadline plus grace. The Case is overdue."))

        case Action.SEND_REMINDER:
            if s.state is not State.OVERDUE:
                return no(_("A reminder is only for an Organization that has missed its deadline."))
            make_draft(DraftKind.REMINDER)
            say(T("Unlist prepared a polite reminder. It waits for approval."))

        case Action.DRAFT_COMPLAINT:
            if s.state is State.REFUSED:
                say(T("Unlist drafts a Complaint about the refusal. The Subject lodges it; Unlist does not."))
            elif s.state is State.PAUSED:
                if not (s.pushed_back and s.asked == ASKED_ID_OR_DETAILS):
                    return no(
                        _(
                            "Gentle first: push back on the ID demand before drafting a Complaint. A Complaint about "
                            "an ID demand is only drafted when the Organization insists after the pushback."
                        )
                    )
                say(
                    T(
                        "The Organization insists on ID after the pushback. Unlist drafts a Complaint. The Subject "
                        "lodges it; Unlist does not."
                    )
                )
            elif s.state is State.OVERDUE:
                if s.reminders < 1:
                    return no(_("Gentle first: send a reminder before drafting a Complaint."))
                say(T("Unlist drafts a Complaint about the missed deadline. The Subject lodges it; Unlist does not."))
            elif s.state is State.LISTING_FOUND and s.suppression_record:
                say(
                    T(
                        "The Broker lists the Subject again although it confirmed a Suppression Record. Unlist drafts "
                        "a Complaint about it. The Subject lodges it; Unlist does not."
                    )
                )
            else:
                return no(
                    _(
                        "A Complaint is only drafted after a missed deadline plus a reminder, after a refusal, after "
                        "an ID demand repeated despite a pushback, or when a Broker lists the Subject again despite a "
                        "Suppression Record."
                    )
                )
            changes["state"] = State.COMPLAINT_DRAFT

        case Action.COMPLAINT_LODGED:
            if s.state is not State.COMPLAINT_DRAFT:
                return no(_("There is no Complaint draft."))
            changes["state"] = State.COMPLAINT_LODGED
            say(T("The Subject lodged the Complaint and marked it as lodged."))

        case Action.ACCEPT_REFUSAL:
            if s.state is not State.REFUSED:
                return no(_("There is no refusal to accept."))
            if s.request is Request.REMOVAL:
                say(T("The Subject accepted the outcome."))
                rest(gettext_noop("Partly removed or refused (accepted)"), s.recheck_after_removed)
            else:
                close(gettext_noop("Access refused (accepted)"), State.REFUSED)
                say(T("The Subject accepted the refusal. Case closed."))

        case Action.ASK_RECONSIDER:
            if s.state not in (State.REFUSED, State.LISTING_FOUND):
                return no(_("There is no refusal or incomplete answer to reply to."))
            make_draft(DraftKind.RECONSIDER)
            if s.request is Request.ACCESS:
                say(T("Unlist prepared a reply asking the Organization to complete its answer."))
            else:
                say(T("Unlist prepared a reply asking the Organization to reconsider."))

        case Action.STOP:
            if s.state is State.CLOSED:
                return no(_("The Case is already closed."))
            if s.draft:
                effects["discarded_draft"] = s.draft
            back = s.draft_back if s.draft else s.state
            close(reason or gettext_noop("Stopped by choice"), State.FOUND if back is State.RESTING else back)
            say(
                T(
                    "The Operator stopped pursuing this Organization ({reason}).",
                    reason=T(reason or gettext_noop("by choice")),
                )
            )

        case Action.REOPEN:
            if s.state is not State.CLOSED:
                return no(_("Only a closed Case can be reopened."))
            back = s.stopped_in or State.FOUND
            changes.update(state=back, result="", request=s.stopped_request, stopped_in=None, stopped_request=None)
            if back is State.FOUND:
                say(T("Case reopened. Nothing in flight."))
            else:
                say(T("Case reopened where it was stopped: {state}.", state=STATE_LABELS[back]))

        case Action.RECHECK_DUE:
            if s.state is not State.RESTING:
                return no(_("Only a resting Case has a re-check."))
            make_draft(DraftKind.ACCESS_REQUEST)
            say(T("Re-check due. Unlist prepared a fresh Access Request. It waits for approval like any other email."))

    return ok()


def can(s: CaseState, action: Action | str) -> bool:
    return transition(s, action).ok


def allowed(s: CaseState, actions=tuple(Action)) -> list[Action]:
    """The actions from ``actions`` that are legal in ``s``, in the given order."""
    return [action for action in actions if can(s, action)]
