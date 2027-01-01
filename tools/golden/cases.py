# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Random households played against the Python services of a Case, for tests/cases_stories.rs.

    UNLIST_TESTING=1 UNLIST_DATA_DIR=$(mktemp -d) UNLIST_KEY_FILE=$(mktemp -u) \
    PYTHONDONTWRITEBYTECODE=1 python tools/golden/cases.py                 # write tests/golden/cases.json
    ... python tools/golden/cases.py --show 17 23                          # print the state after step 23 of story 17

Each story has its own Subjects, Organizations and language of the reader, and 60 steps over up
to two years. A step is [minutes since the step before, name, arguments, result, digest]:

- a day is an offset from today (-3: three days ago); Subjects, Organizations, Cases and drafts are
  the numbers they have in the database;
- the result is null, the number of a sentence in "sentences" (a refusal), or what the step returned;
- the digest covers every row of the Cases, their events and drafts and the state of their replies,
  and, if the step was about one Case, everything ``history`` says about it (``asks``) and its whole
  Complaint (``complaint``): the text, the files in its zip, the authorities, the UK letter.

References and Message-IDs are random, so the state has "U-case3" and "<draft5@...>" in their place.
complaints.py plays more stories, made to end in Complaints.
"""

import email
import email.policy
import hashlib
import io
import json
import os
import random
import sys
import zipfile
from collections import Counter
from datetime import UTC, datetime, timedelta
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "unlist.settings")

from django.utils import timezone  # noqa: E402

START = datetime(2025, 1, 7, 9, 0, tzinfo=UTC)


class Clock:
    now = START


timezone.now = lambda: Clock.now  # before the models take it as the default of their fields

import django  # noqa: E402

django.setup()

import logging  # noqa: E402

from django.core.exceptions import ValidationError  # noqa: E402
from django.core.management import call_command  # noqa: E402
from django.db import connection, transaction  # noqa: E402
from django.utils.translation import override  # noqa: E402

from unlist.cases import complaints, jobs, rechecks, sending, services, storage  # noqa: E402
from unlist.cases.lifecycle import ASKED_CLARIFICATION, OUTCOMES, Action, State  # noqa: E402
from unlist.cases.models import Case, CaseEvent, Draft, Reply  # noqa: E402
from unlist.mail.models import Discovery  # noqa: E402
from unlist.organizations.loading import load_supervisory_authorities  # noqa: E402
from unlist.organizations.models import Organization  # noqa: E402
from unlist.subjects.consent import ConsentRequired, record_consent, withdraw_consent  # noqa: E402
from unlist.subjects.models import IdentifyingDetail, Mailbox, Subject  # noqa: E402

STORIES, STEPS = 320, 60
logging.disable(logging.CRITICAL)


def in_the_letters_language(detail, lang, line=services.detail_line):
    """Python names a detail of kind "other" in the reader's language; Rust in the letter's."""
    with override(lang):
        return line(detail, lang)


services.detail_line = in_the_letters_language


def in_the_complaints_language(case, facts, events, evidence=complaints.evidence):
    """The same for the way a letter went ("Web form"). And a file Python fails to write is None."""
    with override(facts.lang):
        items = evidence(case, facts, events)
        for item in items:
            try:
                content = item.content()
            except ValueError:  # an address that is no email address, or has other letters
                content = None
            item.content = lambda content=content: content
    return items


complaints.evidence = in_the_complaints_language

# --- The households ------------------------------------------------------------------------------

DETAILS = [
    ("customer_number", "K-77", "ACME Ltd"),
    ("customer_number", "OTHER-9", "elsewhere"),
    ("date_of_birth", "1 April 1990", ""),
    ("previous_address", "1 Old Road", ""),
    ("other", "Nickname: Jü", ""),
]
ELEMENTS = [
    {"desc": "Kundennummer", "type": "input"},
    {"desc": "Birth", "type": "birthdate"},
    {"desc": "previous address", "type": "address"},
    {"desc": "Name", "type": "name"},
]
ORGANIZATIONS = [
    {"name": "ACME Ltd", "email": "privacy@acme.example", "relevant_countries": ["de"], "request_language": "en"},
    {"name": "Datenhändler", "email": "dpo@broker.example", "broker": True, "relevant_countries": ["de", "at"]},
    {"name": "Form Ltd", "webform": "https://form.example/privacy", "relevant_countries": ["all"]},
    {"name": "Post GmbH", "address": "Post GmbH\n1 Straße\nDeutschland", "request_language": "de"},
    {"name": "BritCo", "email": "p@britco.example", "relevant_countries": ["gb"], "supervisory_authority": "gbico"},
    {"name": "UK Broker", "email": "p@ukbroker.example", "relevant_countries": ["gb"], "broker": True},
    {"name": "Scraped", "email": "x@scraped.example", "quality": "scraped"},
    {"name": "Confirmed", "email": "x@c.example", "quality": "scraped", "field_sources": {"email": "local override"}},
    {"name": "Nirgends", "relevant_countries": ["fr"]},
    {"name": "Helvetia", "email": "x@helvetia.example", "relevant_countries": ["ch"]},
    {"name": "Yearly {x}", "email": " y@yearly.example ", "recheck_default": 180, "relevant_countries": []},
    {"name": "Both", "email": "b@both.example", "webform": "https://both.example", "preferred_channel": "webform"},
]
CHANGES = [
    {"email": "new@acme.example"},
    {"email": "new@acme.example"},
    {"email": ""},
    {"broker": True},
    {"broker": False},
    {"recheck_default": 30},
    {"recheck_default": None},
    {"supervisory_authority": "gbico"},
    {"supervisory_authority": ""},
    {"relevant_countries": ["ch"]},
    {"relevant_countries": ["gb"]},
    {"relevant_countries": ["de"]},
    {"request_language": "de"},
    {"obsolete": True},
    {"obsolete": False},
]


def household(rng):
    subjects = []
    for name, domain in rng.sample(
        [("Alex Example", "example.org"), ("Jürgen Öz", "jü.example")], rng.choice([1, 1, 2])
    ):
        child = rng.random() < 0.15
        subjects.append(
            {
                "name": name,
                "country": rng.choice(["DE", "DE", "GB", "CH", "FR", ""]),
                "born": 2015 if child else None,
                "parent": "Kim Example" if child else "",
                "mailboxes": [
                    [f"{box}@{domain}", rng.choice(["live", "live", "import"])]
                    for box in ["Me", "second"][: rng.choice([1, 1, 1, 2, 0 if rng.random() < 0.2 else 1])]
                ],
                "details": [list(detail) for detail in DETAILS if rng.random() < 0.6],
                "consent": rng.random() < 0.97,
            }
        )
    organizations = []
    usual = [organization for organization in ORGANIZATIONS[:6] + ORGANIZATIONS[10:]]
    for template in rng.sample(usual, rng.choice([2, 3])) + rng.sample(ORGANIZATIONS[6:10], rng.choice([0, 0, 1])):
        organizations.append(template | {"required_elements": [e for e in ELEMENTS if rng.random() < 0.4]})
    return {"lang": rng.choice(["en", "de"]), "subjects": subjects, "organizations": organizations}


def move_in(home):
    for person in home["subjects"]:
        subject = Subject.objects.create(
            name=person["name"],
            country=person["country"],
            year_of_birth=person["born"],
            parental_responsibility=person["parent"],
        )
        for email, mode in person["mailboxes"]:
            Mailbox.objects.create(subject=subject, email=email, mode=mode)
        for kind, value, label in person["details"]:
            IdentifyingDetail.objects.create(subject=subject, kind=kind, value=value, organization_label=label)
        if person["consent"]:
            record_consent(subject, "subject")
    for number, organization in enumerate(home["organizations"]):
        Organization.objects.create(slug=f"org{number}", **organization)


# --- The steps, as the pages and the background work take them --------------------------------------


def day(offset):
    return timezone.localdate() + timedelta(days=offset)


def case_of(number):
    return Case.objects.get(pk=number)


def draft_of(number):
    return Draft.objects.get(pk=number)


BUTTONS = {
    "prepare_request": services.prepare_request,
    "request_removal": services.request_removal,
    "keep_listing": services.keep_listing,
    "push_back": services.push_back,
    "send_id": services.send_id,
    "fix_contact": services.fix_contact,
    "send_reminder": services.send_reminder,
    "draft_complaint": services.draft_complaint,
    "accept_refusal": services.accept_refusal,
    "ask_reconsider": services.ask_reconsider,
    "reopen": services.reopen,
    "stop": services.stop,
}


class Play:
    """What each step does. Returns what Rust has to return too, or None."""

    def open(self, subject, organization, direct, on):
        subject, organization = Subject.objects.get(pk=subject), Organization.objects.get(pk=organization)
        return services.open_case(subject, organization, direct_removal=direct, on=day(on)).pk

    def act(self, case, action, on):
        BUTTONS[action](case_of(case), on=day(on))

    def details(self, case, chosen, on):
        case = case_of(case)
        if services.demands(case)[0] == ASKED_CLARIFICATION:
            services.send_details(case, on=day(on))
        else:
            services.send_chosen_details(case, IdentifyingDetail.objects.filter(pk__in=chosen), on=day(on))

    def approve(self, draft, seen, on, delivery, meanwhile):
        """``meanwhile`` is a step somebody takes while the email is on its way; its result is added."""
        seen = sending.fingerprint(draft_of(draft)) if seen else "stale"
        others = []

        def sender(sent):
            assert sent.status == Draft.Status.APPROVED
            others.append(run(meanwhile) if meanwhile else None)
            if delivery == "unknown":
                raise sending.DeliveryUnknown("lost")
            return delivery == "sent"

        sending.live_senders[:] = [sender]
        try:
            done = services.approve(draft_of(draft), on=day(on), seen=seen)
            now = Draft.objects.filter(pk=draft).first()  # what it returned may be out of date
            done = (now or done).status
        except services.CaseError as error:
            done = str(error)
            if not others:
                raise
        return [done, *others]

    def mark_sent(self, draft, on):
        services.mark_sent(draft_of(draft), on=day(on))

    def was_not_sent(self, draft):
        services.was_not_sent(draft_of(draft))

    def discard(self, draft, on):
        services.discard(draft_of(draft), on=day(on))

    def edit(self, draft, subject_line, body, on):
        draft = draft_of(draft)
        subject_line = subject_line.replace("{ref}", draft.case.reference)
        services.edit_draft(draft, subject_line=subject_line, body=body, on=day(on))

    def outcome(self, case, outcome, on, suppression, exception, reasons, note):
        details = {"note": note} if note else {}
        if outcome == "removed":
            details["suppression_confirmed"] = suppression
        if outcome == "refused":
            details["exception"] = exception
        if outcome == "extension_announced":
            details["with_reasons"] = reasons
        return services.record_outcome(case_of(case), outcome, on=day(on), **details).pk

    def stop(self, case, reason, on):
        services.stop(case_of(case), reason=reason, on=day(on))

    def lodged(self, case, on):
        services.complaint_lodged(case_of(case), on=day(on))

    def send(self, case, on):
        """Approved and sent by hand in one step."""
        draft = case_of(case).pending_draft
        services.approve(draft, on=day(on), seen=sending.fingerprint(draft))
        services.mark_sent(draft_of(draft.pk), on=day(on))

    def choose(self, case, slug):
        complaints.choose_authority(case_of(case), slug)

    def uk(self, case, step, on):
        if step == "skip":
            complaints.skip_uk_step(case_of(case))
        elif step == "sent":
            complaints.uk_letter_sent(case_of(case), on=day(on))
        else:
            complaints.uk_letter_answered(case_of(case), on=day(on))

    def lodge(self, case, on):
        complaints.mark_lodged(case_of(case), on=day(on))

    def attach(self, case, name, text, linked):
        """A file; ``linked`` to the latest event, as an answer's file is."""
        case = case_of(case)
        event = case.events.order_by("-id").first() if linked else None
        storage.store_attachment(case, name, text.encode(), event=event)

    def portal(self, case, url, on):
        services.hand_over_to_portal(case_of(case), url, on=day(on))

    def authority(self, case, name, on):
        return services.authority_letter(case_of(case), name, on=day(on)).pk

    def take_back(self, case):
        services.take_back(case_of(case))

    def override(self, case, value):
        try:
            services.set_recheck_override(case_of(case), value)
        except ValidationError as error:
            raise services.CaseError(error.messages[0]) from None

    def early(self, case, reason, on):
        rechecks.early_recheck(case_of(case), reason, on=day(on))

    def overdue_job(self):
        summary = jobs.mark_overdue_cases(Clock.now)
        return [int(word) for word in summary.split() if word.isdecimal()] if summary else [0, 0]

    def recheck_job(self):
        summary = rechecks.prepare_due_rechecks(Clock.now) or ""
        numbers = [int(word) for word in summary.split() if word.isdecimal()]
        return [*numbers, 0, 0][:2]

    # What others do to a household

    def organization(self, number, changes):
        organization = Organization.objects.get(pk=number)
        for name, value in changes.items():
            setattr(organization, name, value)
        organization.save()

    def move(self, case, organization):
        """A list moved the Organization to another record."""
        Case.objects.filter(pk=case).update(organization_id=organization)

    def mailbox(self, number, mode):
        Mailbox.objects.filter(pk=number).update(mode=mode)

    def withdraw(self, subject):
        withdraw_consent(Subject.objects.get(pk=subject))

    def consent(self, subject):
        record_consent(Subject.objects.get(pk=subject), "subject")

    def reply(self, case, confirmed):
        """A reply came; ``confirmed`` links it to the latest event, as confirming it does."""
        case = case_of(case)
        event = case.events.order_by("-id").first() if confirmed else None
        number = Reply.objects.count() + 1
        status = "confirmed" if confirmed else "to_confirm"
        Reply.objects.create(
            subject=case.subject, case=case, source="mbox", dedup_key=f"k{number}", received_at=Clock.now,
            status=status, event=event, decided_at=Clock.now if confirmed else None,
        )  # fmt: skip

    def read(self, case):
        Reply.objects.filter(case=case, status="to_confirm").update(status="dismissed")

    def mail(self, case):
        """The scanner saw mail of the Organization today."""
        case = case_of(case)
        Discovery.objects.update_or_create(
            subject=case.subject, organization=case.organization, defaults={"last_seen": Clock.now}
        )

    def forget(self, subject):
        Subject.objects.get(pk=subject).delete()


def run(step):
    """What a step returns; a refusal as its sentence."""
    try:
        with transaction.atomic():
            return getattr(Play, step[0])(None, *step[1:])
    except (services.CaseError, ConsentRequired) as error:
        return str(error)


# --- What has to be the same ------------------------------------------------------------------------


def rows(query):
    with connection.cursor() as cursor:
        cursor.execute(query)
        names = [column[0] for column in cursor.description]
        for row in cursor.fetchall():
            row = dict(zip(names, row, strict=True))
            if "details" in row:
                row["details"] = json.loads(row["details"])
            yield row


def plain(value):
    return value.strftime("%Y-%m-%dT%H:%M:%SZ") if isinstance(value, datetime) else value.isoformat()


def asks(case):
    found = rechecks.early_recheck_suggestion(case)
    deadline = services.case_deadline(case)
    pending = case.pending_draft
    number = lambda row: row.pk if row else None  # noqa: E731
    return {
        "actions": services.available_actions(case),
        "outcomes": services.available_outcomes(case),
        "demands": services.demands(case),
        "reminders": services.reminders_sent(case),
        "law": services.case_law(case),
        "deadline": deadline
        and [deadline.due_date, deadline.overdue_from, deadline.reminder_due_date, deadline.paused_since],
        "intervals": services.recheck_intervals(case),
        "take_back": number(services.can_take_back(case)),
        "bounced": services.bounced_address(case),
        "suggestion": found and [found.last_seen, found.answered_on, found.text],
        "returned": number(rechecks.returned_listing(case)),
        "answered": number(services.answered_recently(case)),
        "suggested_details": [detail.pk for detail in services.suggested_details(case)],
        "pending": pending and [pending.pk, sending.will_send(pending), services.being_sent(pending)],
    }


def read(data):
    """A file as text, and an email Unlist wrote as what it says, whatever bytes it says it with."""
    if not data.startswith(b"From: "):
        return data.decode()
    message = email.message_from_bytes(data, policy=email.policy.default)
    if "@" not in str(message["To"]):
        return None  # Python makes nonsense of a postal address
    (sender,) = message["From"].addresses
    return {
        "from": [sender.display_name, sender.addr_spec],
        "to": str(message["To"]),
        "subject": str(message["Subject"]),
        "date": int(message["Date"].datetime.timestamp()),
        "message_id": str(message["Message-ID"] or ""),
        "body": message.get_content().replace("\r\n", "\n"),
    }


def complaint(case):
    progress = complaints.progress(case)
    found = {"progress": [progress.stage, progress.sent_on, progress.wait_until, progress.authority_ready]}
    if (case.state, progress.stage) == (State.COMPLAINT_DRAFT, complaints.Stage.UK_ORGANIZATION):
        letter = complaints.uk_letter(case)
        found["uk_letter"] = [*letter.__dict__.values(), complaints.uk_letter_mailto(letter)]
    if case.state == State.COMPLAINT_LODGED:
        return found  # the text is in the event
    try:
        complaint = complaints.build_complaint(case)
    except services.CaseError as error:
        return found | {"refused": str(error)}
    archive = zipfile.ZipFile(io.BytesIO(complaints.evidence_zip(complaint)))
    there = archive.namelist()
    choice = complaint.choice
    COMPLAINTS[complaint.subject_line + complaint.body] = (complaint.ground, complaint.jurisdiction, complaint.lang)
    return found | {
        "ground": complaint.ground,
        "lang": complaint.lang,
        "law": complaint.jurisdiction,
        "authority": choice.authority and choice.authority.slug,
        "rule": choice.rule,
        "options": choice.options,
        "subject_line": complaint.subject_line,
        "body": complaint.body,
        "timeline": complaint.timeline,
        "evidence": [[item.filename, item.description] for item in complaint.evidence],
        "zip": [
            [name, read(archive.read(name)) if name in there else None]
            for name in ["complaint.txt", *(item.filename for item in complaint.evidence)]
        ],
    }


COMPLAINTS = {}  # every text so far, with what it is about


def tidy(text):
    """Without what is random."""
    for number, reference in Case.objects.values_list("pk", "reference"):
        text = text.replace(reference, f"U-case{number}")
    for number, message_id in Draft.objects.exclude(message_id="").values_list("pk", "message_id"):
        text = text.replace(message_id.split("@")[0], f"<draft{number}")
    for event in CaseEvent.objects.filter(kind="complaint_drafted"):
        if message_id := event.details.get("uk_message_id"):
            text = text.replace(message_id.split("@")[0], f"<uk{event.pk}")
    return text


def state(case, whole=True):
    """Everything there is, as text with sorted keys; or only this Case's events and its Complaint."""
    sending.live_senders[:] = [lambda draft: True]
    case = Case.objects.filter(pk=case).first() if case else None
    everything = {
        "events": list(rows(f"SELECT * FROM cases_caseevent WHERE case_id = {case.pk if case else 0} ORDER BY id")),
        "complaint": complaint(case) if case else None,
    }
    if whole:
        everything |= {
            "cases": list(rows("SELECT * FROM cases_case ORDER BY id")),
            "events": list(rows("SELECT * FROM cases_caseevent ORDER BY id")),
            "drafts": list(rows("SELECT * FROM cases_draft ORDER BY id")),
            "replies": list(rows("SELECT id, status, event_id, decided_at FROM cases_reply ORDER BY id")),
            "asks": asks(case) if case else None,
        }
    for event in everything["events"]:
        if event["suppression_confirmed"] is not None:
            event["suppression_confirmed"] = bool(event["suppression_confirmed"])
    return tidy(json.dumps(everything, default=plain, ensure_ascii=False, sort_keys=True, separators=(",", ":")))


# --- What the household does next --------------------------------------------------------------------

WORDS = ["", "", "  New \n mail ", "We keep invoices.", "Ärger “{x}” %(y)s", "Trade secret..."]
ADVANCE = [1, 15, 60, 300, 1440, 1440, 2880, 7200, 14400, 28800, 50400, 57600, 144000]
SEVERAL = ["sent"] * 6 + ["not_sent", "not_sent", "unknown", "unknown"]


class Household:
    advance, jobs = ADVANCE, ["overdue_job", "recheck_job"]
    whole_state = True

    def __init__(self, seed):
        self.rng = random.Random(f"case stories {seed}")
        self.home = household(self.rng)

    def on(self):
        return self.rng.choice([0] * 20 + [-1, -1, -2, -5, -12, -30, 1])

    def draft_step(self, draft, *, wild):
        rng, status = self.rng, draft.status
        if wild:
            name = rng.choice(["approve", "mark_sent", "was_not_sent", "discard", "edit"])
        elif status == "awaiting_approval":
            name = rng.choices(["approve", "edit", "discard"], [12, 1, 1])[0]
        else:
            name = rng.choices(["mark_sent", "discard", "was_not_sent"], [12, 1, 8 if status == "approved" else 0])[0]
        if name == "approve":
            meanwhile = self.case_step(draft.case, wild=rng.random() < 0.5) if rng.random() < 0.35 else None
            if rng.random() < 0.06:
                meanwhile = [rng.choice(["forget", "withdraw"]), draft.case.subject_id]
            if meanwhile and meanwhile[0] == "approve":
                meanwhile = ["mark_sent", draft.pk, 0]
            return ["approve", draft.pk, rng.random() < 0.95, 0, rng.choice(SEVERAL), meanwhile]
        if name == "edit":
            line = rng.choice(["Hello\r\nBcc: x [Ref {ref}]", "Hello", "  Re:  {ref} ä "])
            return ["edit", draft.pk, line, rng.choice(["Other\r\ntext", "", "x"]), 0]
        if name == "was_not_sent":
            return [name, draft.pk]
        return [name, draft.pk, self.on()]

    def outcome(self, case, outcome):
        rng = self.rng
        on = rng.choice([0, 0, 0, 0, -1, -3, -10, -30, 1])
        yes = lambda: rng.random() < 0.6  # noqa: E731
        return ["outcome", case.pk, str(outcome), on, yes(), rng.choice(WORDS), yes(), rng.choice(WORDS)]

    def case_step(self, case, *, wild):
        rng, pending = self.rng, case.pending_draft
        if wild:
            name = rng.choice(
                ["act"] * 4 + ["outcome", "outcome", "details", "draft", "draft", "stop", "lodged", "portal"]
                + ["authority", "take_back", "override", "early", "reply", "read", "mail"]
            )  # fmt: skip
        elif pending is not None:
            name = rng.choices(["draft", "outcome", "stop", "take_back"], [20, 2, 0.3, 0.7])[0]
        else:
            actions, outcomes = services.available_actions(case), services.available_outcomes(case)
            actions = [action for action in actions if action != "stop"]
            waits = case.state in (State.WAITING, State.COMPLAINT_LODGED)
            choices = {
                "act": (5 if case.state != State.CLOSED else 1) if actions else 0,
                "outcome": (6 if waits else 1) if outcomes else 0,
                "lodged": 3 if case.state == State.COMPLAINT_DRAFT else 0,
                "early": 2 if case.state in (State.RESTING, State.FOUND) else 0,
                "stop": 0.1,
                "take_back": 0.5,
                "override": 0.5,
                "portal": 0.3,
                "authority": 0.2,
                "reply": 0.4,
                "read": 0.5,
                "mail": 0.4,
            }
            name = rng.choices(list(choices), list(choices.values()))[0]
            if name == "act":
                action = rng.choice(actions)
                if action != Action.SEND_DETAILS:
                    return ["act", case.pk, str(action), self.on()]
                name = "details"
            elif name == "outcome":
                return self.outcome(case, rng.choice(outcomes))
        if name == "act":
            return ["act", case.pk, rng.choice([action for action in BUTTONS if action != "stop"]), self.on()]
        if name == "outcome":
            return self.outcome(case, rng.choice(OUTCOMES))
        if name == "details":
            own = list(
                IdentifyingDetail.objects.filter(subject=case.subject_id).order_by("id").values_list("pk", flat=True)
            )
            chosen = [pk for pk in own if rng.random() < 0.6]
            if rng.random() < 0.05:
                chosen = list(IdentifyingDetail.objects.order_by("id").values_list("pk", flat=True))
            return ["details", case.pk, chosen, self.on()]
        if name == "draft":
            drafts = list(case.drafts.order_by("id"))
            if not drafts:
                return ["take_back", case.pk]
            draft = pending if pending is not None and not (wild and rng.random() < 0.3) else rng.choice(drafts)
            return self.draft_step(draft, wild=wild)
        return {
            "stop": lambda: ["stop", case.pk, rng.choice(["", "consent withdrawn", "no longer"]), self.on()],
            "lodged": lambda: ["lodged", case.pk, self.on()],
            "portal": lambda: ["portal", case.pk, rng.choice(["https://portal.example/ä", " "]), self.on()],
            "authority": lambda: ["authority", case.pk, rng.choice(["Kim  Example", " "]), self.on()],
            "take_back": lambda: ["take_back", case.pk],
            "override": lambda: ["override", case.pk, rng.choice(["", "30", " CLOSE", "400", "99999", "0", "x", "7"])],
            "early": lambda: ["early", case.pk, rng.choice(WORDS), self.on()],
            "reply": lambda: ["reply", case.pk, rng.random() < 0.5],
            "read": lambda: ["read", case.pk],
            "mail": lambda: ["mail", case.pk],
        }[name]()

    def next(self):
        rng = self.rng
        subjects = list(Subject.objects.order_by("id").values_list("pk", flat=True))
        organizations = list(Organization.objects.order_by("id").values_list("pk", flat=True))
        cases = list(Case.objects.order_by("id"))
        if not subjects:
            return None
        for subject in Subject.objects.order_by("id"):
            if not subject.has_active_consent() and rng.random() < 0.4:
                return ["consent", subject.pk]
        chance = rng.random()
        taken = {(case.subject_id, case.organization_id) for case in cases}
        new = [pair for subject in subjects for pair in ((subject, o) for o in organizations) if pair not in taken]
        if not cases or chance < 0.16:
            pair = rng.choice(new) if new and chance < 0.14 else (rng.choice(subjects), rng.choice(organizations))
            if new or chance > 0.14:
                return ["open", *pair, rng.random() < 0.25, self.on()]
        if 0.25 < chance < 0.30:
            return ["organization", rng.choice(organizations), rng.choice(CHANGES)]
        if 0.30 < chance < 0.32:
            boxes = list(Mailbox.objects.order_by("id").values_list("pk", flat=True))
            if boxes:
                return ["mailbox", rng.choice(boxes), rng.choice(["live", "import"])]
        if 0.32 < chance < 0.327:
            return ["withdraw", rng.choice(subjects)]
        if 0.33 < chance < 0.335:
            case, organization = rng.choice(cases), rng.choice(organizations)
            if not Case.objects.filter(subject=case.subject_id, organization=organization).exists():
                return ["move", case.pk, organization]
        return self.case_step(rng.choice(cases), wild=rng.random() < 0.25)


def case_touched(step):
    """The Case a step was about, for ``asks``."""
    if step[0] in ("approve", "mark_sent", "was_not_sent", "discard", "edit"):
        return Draft.objects.filter(pk=step[1]).values_list("case_id", flat=True).first()
    if step[0] == "open":
        return Case.objects.order_by("-id").values_list("pk", flat=True).first()
    about_none = ("organization", "mailbox", "withdraw", "consent", "overdue_job", "recheck_job", "forget")
    return None if step[0] in about_none else step[1]


def play(story, length, show=None):
    """The steps of one story. With ``show``: print the state after that step."""
    steps, last = [], START
    Clock.now = START
    with transaction.atomic(), override(story.home["lang"]):
        move_in(story.home)
        waiting = []
        while len(steps) < length:
            if not waiting and story.rng.random() < 0.55:
                Clock.now += timedelta(minutes=story.rng.choice(story.advance))
                waiting = [[job] for job in story.jobs] if story.rng.random() < 0.25 else []
            step = waiting.pop(0) if waiting else story.next()
            if step is None:
                break
            result = json.loads(tidy(json.dumps(run(step), ensure_ascii=False)))
            text = state(case_touched(step), story.whole_state)
            digest = hashlib.sha256(text.encode()).hexdigest()[:12]
            steps.append([int((Clock.now - last).total_seconds()) // 60, *step, result, digest])
            last = Clock.now
            if show == len(steps) - 1:
                print(json.dumps(steps[-1], ensure_ascii=False), text, sep="\n")
                break
        transaction.set_rollback(True)
    return {**story.home, "steps": steps}


def main(household, count, length, target):
    call_command("migrate", verbosity=0)
    load_supervisory_authorities()
    Organization.objects.all().delete()
    with connection.cursor() as cursor:
        cursor.execute("DELETE FROM sqlite_sequence")
    if "--show" in sys.argv:
        play(household(int(sys.argv[-2])), length, int(sys.argv[-1]))
        return
    sentences = {}

    def short(result):
        if isinstance(result, list):
            return [short(part) for part in result]
        return f"#{sentences.setdefault(result, len(sentences))}" if isinstance(result, str) else result

    stories = []
    for seed in range(count):
        story = play(household(seed), length)
        for step in story["steps"]:
            step[-2] = short(step[-2])
        stories.append(story)
    lines = ",\n".join(json.dumps(story, ensure_ascii=False, separators=(",", ":")) for story in stories)
    words = json.dumps(list(sentences), ensure_ascii=False, indent=0)
    target = ROOT / "tests/golden" / target
    target.write_text(f'{{"sentences":{words},\n"stories":[\n{lines}\n]}}\n', encoding="utf-8")
    print(f"{len(stories)} stories, {sum(len(s['steps']) for s in stories)} steps, {target.stat().st_size} bytes")
    print(len(COMPLAINTS), "different Complaints:")
    for about, number in sorted(Counter(COMPLAINTS.values()).items(), key=str):
        print(" ", *about, number)


if __name__ == "__main__":
    main(Household, STORIES, STEPS, "cases.json")
