# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""What an assistant may do in Unlist: read where things stand, and prepare drafts. Nothing else.

The boundary is this file. Every email still needs the Operator's approval in Unlist, so there is
no tool that approves, sends, marks sent, discards, deletes, records an answer, gives consent or
changes a setting (a test checks that no tool can reach those).

An assistant may run on someone else's computer, and it may follow instructions hidden in what it
reads. So the tools leave out:

- everything strangers wrote: replies, their subject lines, reasons for a refusal, notes that
  quote them, and the subject lines of discovered mail. Only names of Organizations remain,
  shortened to one line; they come from the lists, or from a sender for one on no list;
- what is not needed to follow a Case: email addresses, identifying details, the text of letters.
"""

import json
import logging
from contextlib import contextmanager
from dataclasses import dataclass, field

from django.utils import timezone

from unlist.cases import lifecycle, services
from unlist.cases.lifecycle import Action, State
from unlist.cases.models import Case, Draft, Reply
from unlist.core import household
from unlist.mail import scanner
from unlist.mail.models import Evidence
from unlist.organizations import lookup
from unlist.organizations.models import Organization
from unlist.stats import figures
from unlist.subjects.consent import ConsentRequired
from unlist.subjects.models import Subject

log = logging.getLogger("unlist.mcp")

PAGE = 50
NAME_MAX = 100
WAITING_MAX = 50  # an assistant cannot pile up more drafts than the Operator will want to read
NOTE = "Prepared through an assistant (MCP)."
WAITS = "The draft waits for the Operator's approval in Unlist. Nothing was sent."

# What prepare_draft can prepare: the step's name for the assistant, and the service behind it.
INTERRUPTED = (
    "Sending was interrupted: the email may or may not have left. The Operator looks in the mailbox and says on the "
    "Case page whether it was sent."
)
STEPS = {
    "first_request": (Action.PREPARE_REQUEST, services.prepare_request),
    "removal_request": (Action.REQUEST_REMOVAL, services.request_removal),
    "reminder": (Action.SEND_REMINDER, services.send_reminder),
    "ask_again": (Action.ASK_RECONSIDER, services.ask_reconsider),
    "push_back_on_id": (Action.PUSH_BACK, services.push_back),
}


class ToolError(Exception):
    """Something the assistant can read and act on."""


@dataclass(frozen=True)
class Tool:
    title: str
    description: str
    properties: dict = field(default_factory=dict)
    required: tuple = ()
    reads_only: bool = True


SUBJECT = {"type": "string", "description": "The Subject's name, or their id from needs_you."}
CASE = {"type": "string", "description": "The Case's reference, such as U-7KQ3."}
OFFSET = {"type": "integer", "minimum": 0, "description": f"Skip this many rows; {PAGE} are given at a time."}

TOOLS = {
    "needs_you": Tool(
        "What needs you",
        "What waits for the Operator now, across the household: drafts to approve, replies to confirm, overdue or "
        "bounced Cases, and newly found Organizations. Also lists the Subjects. Start here.",
    ),
    "list_cases": Tool(
        "List Cases",
        "Cases with their state, who acts next and the next date. Filter by Subject, by state or by part of the "
        "Organization's name.",
        {
            "subject": SUBJECT,
            "state": {"type": "string", "enum": [state.value for state in State]},
            "organization": {"type": "string", "description": "Part of the Organization's name."},
            "offset": OFFSET,
        },
    ),
    "show_case": Tool(
        "Show a Case",
        "One Case: state, deadline, what happened when, drafts, replies (only what they were recorded as, not their "
        "text), and which drafts prepare_draft can prepare now.",
        {"case": CASE},
        ("case",),
    ),
    "found_organizations": Tool(
        "Organizations found in the mail",
        "Organizations found in a Subject's imported mail that have no Case yet, strongest evidence first.",
        {"subject": SUBJECT, "offset": OFFSET},
        ("subject",),
    ),
    "search_organizations": Tool(
        "Search Organizations",
        "Find Organizations in the lists by name or domain, to get the id open_case needs.",
        {"query": {"type": "string", "minLength": 2}},
        ("query",),
    ),
    "statistics": Tool(
        "Statistics",
        "How many Organizations hold data and how many removed it, Cases by state, and outcomes, for one Subject or "
        "the household.",
        {"subject": SUBJECT},
    ),
    "open_case": Tool(
        "Open a Case",
        "Open a Case for a Subject at an Organization and prepare its first Access Request. The draft waits for the "
        "Operator's approval in Unlist; nothing is sent.",
        {"subject": SUBJECT, "organization": {"type": "string", "description": "The Organization's id."}},
        ("subject", "organization"),
        reads_only=False,
    ),
    "prepare_draft": Tool(
        "Prepare a draft",
        "Prepare the next letter of a Case: first_request, removal_request, reminder (once overdue), ask_again (the "
        "answer was a refusal or incomplete) or push_back_on_id (the Organization demanded an ID copy). The draft "
        "waits for the Operator's approval in Unlist; nothing is sent. show_case says which are possible.",
        {"case": CASE, "draft": {"type": "string", "enum": list(STEPS)}},
        ("case", "draft"),
        reads_only=False,
    ),
}


class Tools:
    def describe(self) -> list[dict]:
        return [
            {
                "name": name,
                "title": tool.title,
                "description": tool.description,
                "inputSchema": {
                    "type": "object",
                    "properties": tool.properties,
                    "required": list(tool.required),
                    "additionalProperties": False,
                },
                "annotations": {"readOnlyHint": tool.reads_only, "destructiveHint": False, "openWorldHint": False},
            }
            for name, tool in TOOLS.items()
        ]

    def call(self, name: str, arguments: dict) -> dict:
        try:
            check_arguments(TOOLS[name], arguments)
            found = getattr(self, name)(**arguments)
        except (ToolError, services.CaseError, ConsentRequired) as error:
            return {"content": [{"type": "text", "text": _line(str(error), 500)}], "isError": True}
        except Exception:
            log.exception("MCP tool %s failed", name)
            text = "Something went wrong inside Unlist. The Operator finds the reason in the output of this command."
            return {"content": [{"type": "text", "text": text}], "isError": True}
        text = json.dumps(found, ensure_ascii=False)
        return {"content": [{"type": "text", "text": text}], "structuredContent": found, "isError": False}

    # Reading

    def needs_you(self) -> dict:
        waiting = household.needs_you()
        new = {item["subject"].pk: item["new"] for item in waiting["finds"]}
        return {
            "subjects": [
                {
                    "id": str(subject.pk),
                    "name": subject.name,
                    "consent": subject.has_active_consent(),
                    "new_organizations_found": new.get(subject.pk, 0),
                }
                for subject in Subject.objects.order_by("name", "pk")
            ],
            "drafts_to_approve": [
                {**_case(item["draft"].case), "draft": item["draft"].get_kind_display()} for item in waiting["drafts"]
            ],
            "replies_to_confirm": [
                {**_case(reply.case), "received": _day(reply.received_on), "looks_like": reply.suggested_label or None}
                for reply in waiting["replies"]
            ],
            "replies_without_a_case": len(waiting["unmatched"]),
            "overdue_bounced_or_stuck": [_case_row(case) for case in waiting["attention"]],
            "contact_changes_to_review": len(waiting["contact_changes"]),
        }

    def list_cases(self, subject=None, state=None, organization=None, offset=0) -> dict:
        cases = Case.objects.select_related("subject", "organization")
        if subject is not None:
            cases = cases.filter(subject=_subject(subject))
        if state is not None:
            cases = cases.filter(state=state)
        if organization is not None:
            cases = cases.filter(organization__name__icontains=organization)
        cases = cases.order_by("subject__name", "organization__name", "pk")
        return _page([_case_row(case) for case in cases[offset : offset + PAGE]], cases.count(), offset, "cases")

    def show_case(self, case) -> dict:
        case = _find_case(case)
        deadline = services.case_deadline(case) if case.state in lifecycle.CLOCK_STATES else None
        interrupted = case.drafts.filter(status=Draft.Status.APPROVED).exists()
        possible = set(services.available_actions(case))
        if services.answered_recently(case) is not None:  # asking again so soon is the Operator's decision
            possible.discard(Action.PREPARE_REQUEST)
        return {
            **_case_row(case),
            "meaning": INTERRUPTED if interrupted else case.state_text,
            "request_in_flight": case.get_request_display() or None,
            "deadline": None
            if deadline is None
            else {
                "due": _day(deadline.due_date),
                "overdue_from": _day(case.overdue_from),
                "paused_since": _day(deadline.paused_since),
                "extended": deadline.extended,
            },
            "history": [
                {"on": _day(event.occurred_on), "what": event.get_kind_display()} for event in case.events.all()
            ],
            "drafts": [
                {
                    "draft": draft.get_kind_display(),
                    "status": draft.get_status_display(),
                    "sent_on": _day(draft.sent_on),
                }
                for draft in case.drafts.exclude(status=Draft.Status.DISCARDED)
            ],
            "replies": [
                {
                    "received": _day(reply.received_on),
                    "kind": reply.get_kind_display(),
                    "status": reply.get_status_display(),
                    "looks_like": reply.suggested_label or None,
                }
                for reply in case.replies.exclude(status=Reply.Status.DISMISSED)
            ],
            "can_prepare": [name for name, (action, _service) in STEPS.items() if action in possible],
        }

    def found_organizations(self, subject, offset=0) -> dict:
        found = household.new_discoveries(_subject(subject))
        rows = [
            {
                **_organization(discovery.organization),
                "evidence": str(Evidence(discovery.evidence).label),
                "account_likely": discovery.evidence in scanner.ACCOUNT_OR_BETTER,
                "emails": discovery.email_count,
                "last_mail": _day(discovery.last_seen and timezone.localdate(discovery.last_seen)),
            }
            for discovery in found[offset : offset + PAGE]
        ]
        return _page(rows, len(found), offset, "organizations")

    def search_organizations(self, query) -> dict:
        query = query.strip()
        by_name = Organization.objects.filter(obsolete=False, name__icontains=query).order_by("name")
        rows = list(by_name[:PAGE])
        owner = lookup.by_domain(query) if "." in query else None
        if owner is not None:
            rows = [owner, *(row for row in rows if row.pk != owner.pk)][:PAGE]
        return {"organizations": [_organization(row) for row in rows], "more": by_name.count() > PAGE}

    def statistics(self, subject=None) -> dict:
        found = figures.compute(_subject(subject).pk if subject is not None else None)
        return {
            "holding_data": found.holding,
            "removed": found.removed,
            "removed_with_suppression_record": found.removed_confirmed,
            "organizations_found": found.discoveries,
            "of_them_brokers": found.brokers,
            "cases_by_state": {str(lifecycle.STATE_LABELS[State(s)]): n for s, n in found.cases_by_state.items() if n},
            "outcomes": {str(label): found.outcomes[outcome] for outcome, label in figures.OUTCOME_LABELS.items()},
        }

    # Preparing

    def open_case(self, subject, organization) -> dict:
        subject = _subject(subject)
        found = lookup.get(organization)
        if found is None:
            raise ToolError(
                "There is no Organization with this id. search_organizations and found_organizations give it."
            )

        _room_for_a_draft()
        with _short_names(found):
            case = services.open_case(subject, found)
        services.add_note(case, NOTE)
        return {**_case_row(case), "note": WAITS}

    def prepare_draft(self, case, draft) -> dict:
        case = _find_case(case)
        _room_for_a_draft()
        _action, service = STEPS[draft]
        with _short_names(case.organization):
            service(case)
        services.add_note(case, NOTE)
        return {**_case_row(case), "note": WAITS}


# --- Arguments ---------------------------------------------------------------------------


def check_arguments(tool: Tool, arguments: dict) -> None:
    """The part of JSON Schema that ``TOOLS`` uses. Raises ToolError in words the assistant can act on."""
    for name in tool.required:
        if name not in arguments:
            raise ToolError(f"{name} is missing.")
    for name, value in arguments.items():
        rule = tool.properties.get(name)
        if rule is None:
            raise ToolError(f"There is no argument {name}.")
        if rule["type"] == "string" and not isinstance(value, str):
            raise ToolError(f"{name} must be text.")
        if rule["type"] == "integer" and (isinstance(value, bool) or not isinstance(value, int)):
            raise ToolError(f"{name} must be a whole number.")
        if "enum" in rule and value not in rule["enum"]:
            raise ToolError(f"{name} must be one of: {', '.join(rule['enum'])}.")
        if "minimum" in rule and not rule["minimum"] <= value < 10**9:
            raise ToolError(f"{name} is out of range.")
        if "minLength" in rule and len(value.strip()) < rule["minLength"]:
            raise ToolError(f"{name} needs at least {rule['minLength']} characters.")


def _subject(text: str) -> Subject:
    text = text.strip()
    found = list(Subject.objects.filter(name__iexact=text))
    if not found and text.isdecimal():
        found = list(Subject.objects.filter(pk=int(text))) if len(text) < 10 else []
    if len(found) == 1:
        return found[0]
    raise ToolError(
        "Two Subjects have this name; use the id from needs_you."
        if found
        else "There is no such Subject. needs_you lists them."
    )


def _find_case(reference: str) -> Case:
    case = Case.objects.select_related("subject", "organization").filter(reference=reference.strip().upper()).first()
    if case is None:
        raise ToolError("There is no such Case. list_cases gives their references.")
    return case


def _room_for_a_draft() -> None:
    if Draft.objects.filter(status=Draft.Status.AWAITING_APPROVAL).count() >= WAITING_MAX:
        raise ToolError(
            f"{WAITING_MAX} drafts already wait for approval. The Operator should go through them in Unlist first."
        )


# --- Answers -----------------------------------------------------------------------------


@contextmanager
def _short_names(organization):
    """Error messages name the Organization. Its name comes from strangers, so it is cut here as elsewhere."""
    try:
        yield
    except (services.CaseError, ConsentRequired) as error:
        raise ToolError(str(error).replace(organization.name, _line(organization.name))) from error


def _day(day) -> str | None:
    return day.isoformat() if day else None


def _line(text: str, longest: int = NAME_MAX) -> str:
    """One line of printable text. Invisible characters could hide instructions from the person watching."""
    text = " ".join("".join(char if char.isprintable() else " " for char in text).split())
    return text if len(text) <= longest else text[: longest - 1] + "…"


def _case(case) -> dict:
    return {
        "case": case.reference,
        "subject": case.subject.name,
        "organization": _line(case.organization.name),
        "open_in_unlist": f"/cases/{case.pk}/",
    }


def _case_row(case) -> dict:
    label, on = household.next_date(case)
    return {
        **_case(case),
        "broker": case.organization.broker,
        "state": case.state,
        "state_name": case.state_label,
        "acts_next": lifecycle.next_actor(State(case.state)),
        "next_date": {"what": label, "on": _day(on)} if on else None,
    }


def _organization(organization) -> dict:
    return {
        "id": organization.slug,
        "name": _line(organization.name),
        "broker": organization.broker,
        # Without a confirmed contact a Case cannot be opened; the Operator adds it in Unlist.
        "ready_for_a_case": organization.has_contact and organization.contact_confirmed,
    }


def _page(rows, total, offset, what) -> dict:
    more = offset + len(rows) < total
    return {what: rows, "total": total, "next_offset": offset + len(rows) if more else None}
