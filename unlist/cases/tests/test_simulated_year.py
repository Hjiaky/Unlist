# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""A simulated year: someone presses random buttons on the real pages while answers and time come in.

Every button a page offers has to work, and after every step the promises of the spec have to
hold (``check``). The run is random but repeatable. A longer one (runs, days, first seed):

    UNLIST_SIMULATE=20x365x0 UNLIST_TESTING=1 python manage.py test unlist.cases.tests.test_simulated_year
"""

import os
import random
from collections import Counter
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
from html.parser import HTMLParser
from unittest import mock

from django.contrib.auth import get_user_model
from django.core.files.uploadedfile import SimpleUploadedFile
from django.test import TestCase
from django.utils import timezone

from unlist.cases import complaints, jobs, rechecks, replies, services
from unlist.cases.lifecycle import State
from unlist.cases.models import Case, CaseEvent, Draft, Reply
from unlist.cases.tests.helpers import make_organization, make_subject
from unlist.cases.tests.mail import DataDirMixin, delivery_report, make_message
from unlist.core import household
from unlist.organizations.models import SupervisoryAuthority

RUNS, DAYS, FIRST = (int(n) for n in os.environ.get("UNLIST_SIMULATE", "1x150x1").split("x"))
START = datetime(2025, 1, 7, 9, 0, tzinfo=UTC)

ANSWERS = [
    "We do not hold any personal data about you.",
    "Please find attached a copy of your personal data.",
    "Ihre Daten wurden gelöscht. Ihre Adresse steht auf unserer Sperrliste.",
    "We cannot delete your data because we must retain it under tax law.",
    "Please send us a copy of your passport to verify your identity.",
    "Auf welche Daten bezieht sich Ihre Anfrage?",
    "We need more time and extend the deadline by two further months because of the number of requests.",
    "We have received your request and will answer soon.",
    "Hello! Buy one, get one free.",
]


class Forms(HTMLParser):
    """The forms of a page as a browser would submit them: (method, action, fields, buttons)."""

    def __init__(self, html):
        super().__init__()
        self.forms, self.form, self.select, self.textarea = [], None, None, None
        self.feed(html)

    def handle_starttag(self, tag, attributes):
        a = dict(attributes)
        if tag == "form":
            self.form = {"method": a.get("method", "get"), "action": a.get("action", ""), "fields": {}, "buttons": []}
            self.form.update(choices={}, checks=[], files=[], dates=[], texts=[])
            self.forms.append(self.form)
        if self.form is None:
            return
        name, kind, form = a.get("name"), a.get("type", "text"), self.form
        if tag == "input" and name:
            if kind in ("checkbox", "radio"):
                form["checks"].append((name, a.get("value", "on")))
            elif kind == "file":
                form["files"].append(name)
            else:
                form["fields"][name] = a.get("value") or ""
                if kind == "date":
                    form["dates"].append(name)
                elif kind != "hidden":
                    form["texts"].append((name, kind))
        elif tag == "select":
            self.select = name
            form["choices"][name] = []
        elif tag == "option" and self.select:
            form["choices"][self.select].append(a.get("value", ""))
        elif tag == "textarea":
            form["texts"].append((name, "textarea"))
            form["fields"][name] = ""
            self.textarea = name
        elif tag == "button" and kind != "button":
            form["buttons"].append((a.get("formaction"), name, a.get("value", "")))

    def handle_data(self, data):
        if self.textarea:
            self.form["fields"][self.textarea] += data

    def handle_endtag(self, tag):
        if tag == "form":
            self.form = None
        elif tag == "select":
            self.select = None
        elif tag == "textarea":
            self.textarea = None


class SimulatedYearTests(DataDirMixin, TestCase):
    def setUp(self):
        super().setUp()
        patcher = mock.patch("django.utils.timezone.now", lambda: self.now)
        self.now = START
        patcher.start()
        self.addCleanup(patcher.stop)
        self.operator = get_user_model().objects.create_user("operator", password="a long enough passphrase")
        self.client.raise_request_exception = True

    def household(self):
        SupervisoryAuthority.objects.create(
            slug="de-by", name="BayLDA", countries=["de"], email="poststelle@example.org"
        )
        subjects = [make_subject("Alex Example", "alex@example.org"), make_subject("Sam Example", "sam@example.org")]
        subjects[1].country = "GB"
        subjects[1].save()
        organizations = [
            make_organization("acme", "ACME Ltd", domains=["acme.example"]),
            make_organization("broker", "Data Broker", broker=True, email="dpo@broker.example"),
            make_organization("form", "Form Ltd", email="", webform="https://form.example/privacy"),
            make_organization("post", "Post GmbH", email="", address="Post GmbH\n1 Street", request_language="de"),
            make_organization("britco", "BritCo", email="p@britco.example", relevant_countries=["gb"]),
        ]
        for subject in subjects:
            for organization in organizations:
                services.open_case(subject, organization, on=self.today)

    @property
    def today(self):
        return timezone.localdate(self.now)

    # What the household does ---------------------------------------------------------------

    @staticmethod
    def weight(action):
        """How likely a button is, next to the others: people mostly take the next step."""
        rare = {"stop": 0.02, "discard": 0.05, "recheck": 0.02, "reply-upload": 0.05, "authority-letter": 0.02}
        rare |= {"take-back": 0.05, "portal": 0.02, "dismiss": 0.2, "early-recheck": 0.05, "contact": 0.5}
        rare |= {"approve": 4, "sent": 4, "confirm": 2, "draft_complaint": 6, "lodged": 0.3}
        return next((weight for part, weight in rare.items() if action.endswith(f"/{part}/")), 1)

    def press(self, url):
        """Fill in one form of the page at ``url`` at random and press one of its buttons."""
        page = self.client.get(url)
        self.assertEqual(page.status_code, 200, url)
        html = page.content.decode().split("<main", 1)[1]
        forms = [f for f in Forms(html).forms if f["method"].lower() == "post" and f["buttons"]]
        forms = [f for f in forms if not f["action"].startswith(("/settings", "/subjects", "/logout"))]
        if not forms:
            return
        buttons = [(form, *button) for form in forms for button in form["buttons"]]
        weights = [self.weight(button[1] or button[0]["action"]) for button in buttons]
        form, action, name, value = self.random.choices(buttons, weights)[0]
        action = action or form["action"] or url
        data = dict(form["fields"])
        for field, values in form["choices"].items():
            data[field] = self.random.choice(values or [""])
        for field, checked in form["checks"]:
            if self.random.random() < 0.5:
                data.setdefault(field, []).append(checked)
        for field in form["dates"]:
            data[field] = (self.today - timedelta(days=self.random.choice([0, 0, 0, 0, 1, 5, -3]))).isoformat()
        for field, kind in form["texts"]:
            if not data.get(field) and self.random.random() < 0.8:
                data[field] = {"email": "new@acme.example", "url": "https://portal.example/x"}.get(kind, "Some text")
        for field in form["files"]:
            if self.random.random() < 0.5:
                data[field] = SimpleUploadedFile("reply.eml", bytes(self.answer(self.random.choice(self.cases()))))
        if name:
            data[name] = value
        if "/approve/" in action:
            self.approved.update(int(pk) for pk in [action.split("/")[-3]] if pk.isdecimal())
            self.approved.update(int(pk) for pk in ([data["draft"]] if "draft" in data else []))
        self.log.append(
            f"{self.today} {url} -> {action} { ({k: v for k, v in data.items() if k != 'csrfmiddlewaretoken'}) }"
        )
        response = self.client.post(action, data, follow=True)
        self.assertIn(response.status_code, (200, 400), action)
        self.pressed[f"{action.strip('/').split('/')[-1]} {value}".strip()] += 1

    def cases(self):
        return list(Case.objects.select_related("subject", "organization"))

    def answer(self, case):
        """Some message about a Case, dated within the last days."""
        sent = case.drafts.exclude(message_id="").order_by("-id").first()
        if sent and self.random.random() < 0.15:
            return delivery_report(sent.message_id, sent.subject_line)
        return make_message(
            sender=f"Privacy <privacy@{self.random.choice(['acme.example', 'elsewhere.example'])}>",
            subject=f"Re: Your request [Ref {case.reference}]",
            body=self.random.choice(ANSWERS),
            date=self.now - timedelta(days=self.random.choice([0, 0, 1, 4, 20])),
        )

    def mail_comes_in(self):
        case = self.random.choice(self.cases())
        found = replies.ingest(case.subject, self.answer(case), source="mbox")
        self.log.append(
            f"{self.today} mail about {case.reference}: {found.reply and found.reply.status} {found.reason}"
        )

    # What has to hold after every step ------------------------------------------------------

    def check(self, only=None):
        jobs.mark_overdue_cases(self.now)  # it runs every few minutes, so a missed deadline never stays "waiting"
        if only:
            only.refresh_from_db()
        listed = household.needs_you()
        shown = {item["draft"].case_id for key in ("drafts", "to_send") for item in listed[key]}
        shown |= {self.pk_of(row) for key in ("attention", "decisions") for row in listed[key]}
        for case in [only] if only else self.cases():
            events = list(case.events.order_by("occurred_on", "recorded_at", "id"))
            drafts = list(case.drafts.order_by("id"))
            with self.explain(case):
                # Nothing leaves without approval.
                for draft in drafts:
                    if draft.status in (Draft.Status.APPROVED, Draft.Status.HANDED_OVER, Draft.Status.SENT):
                        self.assertIn(draft.pk, self.approved)
                        self.assertIsNotNone(draft.approved_at)
                pending = [draft for draft in drafts if draft.is_pending]
                self.assertLessEqual(len(pending), 1)
                self.assertEqual(bool(pending), case.state in (State.AWAITING_APPROVAL, State.HANDED_OVER))
                # Ask first, then delete.
                sent = [e.details.get("draft_kind") for e in events if e.kind == CaseEvent.Kind.SENT]
                if sent:
                    self.assertEqual(sent[0], "access_request")
                # Gentle first: a Complaint never comes before a request.
                if case.state in (State.COMPLAINT_DRAFT, State.COMPLAINT_LODGED):
                    self.assertTrue(sent)
                    said = {e.kind for e in events} & set(complaints.REPLY_KINDS)
                    body = complaints.build_complaint(case).body
                    self.assertFalse(said and "It has not replied" in body)
                    self.assertNotIn(" on .", body)
                    self.assertNotIn("Am  ", body)
                # The stored deadline is the one worked out from the history.
                stored = (case.due_date, case.overdue_from)
                services.refresh_deadline(case)
                self.assertEqual((case.due_date, case.overdue_from), stored)
                # Nobody is forgotten: a Case is done, shown to someone, or has a day on which it comes back.
                unread = case.replies.filter(status=Reply.Status.TO_CONFIRM).exists()
                if case.state in (State.CLOSED, State.COMPLAINT_LODGED) or unread or case.pk in shown:
                    continue
                comes_back = case.overdue_from if case.state == State.WAITING else case.recheck_on
                self.assertIsNotNone(comes_back)
                self.assertGreater(comes_back, self.today)

    @contextmanager
    def explain(self, case):
        try:
            yield
        except AssertionError as error:
            raise AssertionError(f"Case {case.pk} {case.reference} ({case.state}) on {self.today}: {error}") from error

    @staticmethod
    def pk_of(row):
        return row["case"].pk if isinstance(row, dict) else row.pk

    def simulate(self, seed, days):
        self.random, self.now = random.Random(seed), START
        self.approved, self.log, self.pressed = set(), [], Counter()
        self.household()
        while self.now < START + timedelta(days=days):
            self.now += timedelta(days=self.random.choice([1, 1, 2, 3, 6]))
            self.client.force_login(self.operator)  # a session ends after two weeks
            jobs.mark_overdue_cases(self.now)
            rechecks.prepare_due_rechecks(self.now)
            if self.random.random() < 0.3:
                self.mail_comes_in()
            self.check()
            for _press in range(self.random.choice([0, 1, 1, 2, 4])):
                case = self.random.choice(self.cases())
                pages = [f"/cases/{case.pk}/"] * 6 + ["/cases/replies/", "/?view=table"]
                if services.available_outcomes(case):
                    pages.append(f"/cases/{case.pk}/outcome/")
                if case.state == State.COMPLAINT_DRAFT:
                    pages += [f"/cases/{case.pk}/complaint/"] * 6
                self.press(self.random.choice(pages))
                case.refresh_from_db()
                self.check(only=case)

    def test_a_simulated_year(self):
        for seed in range(FIRST, FIRST + RUNS):
            with self.subTest(seed=seed):
                try:
                    self.simulate(seed, DAYS)
                except BaseException:
                    print("\n".join(self.log[-6:]))
                    raise
                finally:
                    if os.environ.get("UNLIST_SIMULATE"):
                        states = Counter(Case.objects.values_list("state", flat=True))
                        print(seed, dict(states), dict(self.pressed.most_common()))
                Case.objects.all().delete()
                Reply.objects.all().delete()
                for case_subject in {c.subject for c in self.cases()}:
                    case_subject.delete()
