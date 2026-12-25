# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""The interface in German: nothing forgotten, nothing half translated, and no letter changed by it."""

import html
import importlib.util
import json
import re
from datetime import date, datetime

from django.template import engines
from django.test import SimpleTestCase, TestCase
from django.utils import timezone
from django.utils.translation import deactivate, gettext_lazy, override

from unlist.breaches.models import Breach
from unlist.cases import complaints, deadlines, services, templating
from unlist.cases.models import Attachment, Case, CaseEvent, Draft, Reply
from unlist.cases.tests.helpers import DAY0, make_organization, make_subject, send
from unlist.core import texts
from unlist.core.test_ui import PagesMixin, login
from unlist.core.texts import T
from unlist.mail import providers
from unlist.mcp.tools import Tools
from unlist.organizations.loading import load_supervisory_authorities
from unlist.organizations.merge import OVERRIDABLE
from unlist.organizations.models import Organization, OrganizationList, SupervisoryAuthority
from unlist.paths import BASE_DIR
from unlist.subjects.models import Subject


def load_catalog():
    path = BASE_DIR / "tools" / "translations" / "catalog.py"
    spec = importlib.util.spec_from_file_location("translations_catalog", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


catalog = load_catalog()
APPS = [app for app in catalog.apps() if app != "mcp"]  # what the Assistant reads stays English


class CatalogueTests(SimpleTestCase):
    def test_every_text_is_marked(self):
        for app in APPS:
            with self.subTest(app=app):
                self.assertEqual(catalog.unmarked(app), [])

    def test_every_text_has_its_german(self):
        for app in APPS:
            with self.subTest(app=app):
                self.assertEqual(catalog.problems(app), [])

    def test_one_text_has_one_german(self):
        """The apps' catalogues are read as one, so the same English may not mean two things."""
        seen = {}
        for app in catalog.apps():
            for key, forms in catalog.read_po(catalog.po_path(app)).items():
                known = seen.setdefault(key, (app, forms[0]))
                self.assertEqual(known[1], forms[0], f"{key} in {known[0]} and {app}")

    def test_the_holidays_have_german_names(self):
        rules = json.loads(deadlines.HOLIDAYS_FILE.read_text(encoding="utf-8"))["countries"].values()
        self.assertEqual({country["name"] for country in rules} - set(deadlines._COUNTRY_NAMES), set())
        names = {holiday["name"] for country in rules for holiday in country["holidays"]}
        self.assertEqual(names - set(deadlines._HOLIDAY_NAMES), set())


class StoredTextTests(SimpleTestCase):
    def test_a_sentence_is_read_in_the_readers_language(self):
        details = texts.add({}, T("Done for now. Re-check in {days} days.", days=90))
        texts.add(details, T("It counts: the deadline is now {date}.", date=date(2026, 10, 5)))
        details = json.loads(json.dumps(details))
        english = "Done for now. Re-check in 90 days. It counts: the deadline is now Monday 5 October 2026."
        self.assertEqual((details["text"], texts.read(details)), (english, english))
        with override("de"):
            self.assertEqual(
                texts.read(details),
                "Vorerst erledigt. Erneute Prüfung in 90 Tagen. Sie zählt: Die Frist endet jetzt am Montag, "
                "5. Oktober 2026.",
            )

    def test_labels_and_strangers_words_inside(self):
        with override("de"):  # written while someone reads German: English is stored all the same
            details = texts.add({}, T("{draft} sent.", draft=gettext_lazy("Reminder")), T("{text}", text="{x} 100%"))
        self.assertEqual(texts.read(json.loads(json.dumps(details))), "Reminder sent. {x} 100%")

    def test_older_events_have_only_the_plain_text(self):
        with override("de"):
            self.assertEqual(texts.read({"text": "The clock runs again."}), "Die Frist läuft weiter.")
            self.assertEqual(texts.read({"text": "Something else"}), "Something else")
            self.assertEqual(texts.read({}), "")

    def test_dates(self):
        moment = datetime(2026, 3, 1, 9, 5, tzinfo=timezone.get_default_timezone())
        shown = {
            "en": ["1 March 2026", "1 Mar 2026", "Sunday 1 March 2026", "1 Mar", "Mar 2026", "1 March 2026 09:05"],
            "de": [
                "1. März 2026",
                "1. März 2026",
                "Sonntag, 1. März 2026",
                "1. März",
                "März 2026",
                "1. März 2026, 09:05",
            ],
        }
        styles = ["day", "short", "weekday", "day_month", "month", "time"]
        for language, expected in shown.items():
            with override(language):
                self.assertEqual([texts.show(moment, style) for style in styles], expected)
                source = "{% load dates %}{{ d|day }}{{ none|day }}"
                page = engines["django"].from_string(source).render({"d": moment, "none": None})
                self.assertEqual(page, expected[0])


class LetterTests(TestCase):
    """What the interface speaks never changes what leaves in a Subject's name."""

    def history(self, language):
        """The same Case played through in one language: every letter, and what the approval covers."""
        with override(language):
            subject = make_subject(f"Alex {language}", "alex@example.org")
            subject.details.create(kind="customer_number", value="77")
            organization = make_organization(language, "ACME Ltd", request_language="de", email="p@acme.example")
            case = services.open_case(subject, organization, on=DAY0)
            send(case, DAY0)
            services.record_outcome(case, "id_or_details_asked", on=date(2025, 3, 5))
            services.push_back(case, on=date(2025, 3, 6))
            send(case, date(2025, 3, 6))
            services.record_outcome(case, "id_or_details_asked", on=date(2025, 3, 8))
            services.draft_complaint(case, on=date(2025, 3, 9))
            complaint = complaints.build_complaint(case)
            event = services.authority_letter(case, "Sam", on=date(2025, 3, 9))
            letters = [(d.subject_line, d.body) for d in case.drafts.order_by("id")]
            letters += [(complaint.subject_line, complaint.body), ("", event.details["letter"])]
            letters += [("", item.description) for item in complaint.evidence]
        change = lambda text: text.replace(case.reference, "U-REF").replace(subject.name, "NAME")  # noqa: E731
        return case, [(change(subject_line), change(body)) for subject_line, body in letters]

    def test_letters_are_the_same_whatever_the_browser_speaks(self):
        load_supervisory_authorities()
        english, german = self.history("en"), self.history("de")
        self.assertEqual(len(english[1]), 6)
        self.assertEqual(english[1], german[1])
        # The history was written in both languages, and is stored the same.
        stored = [[e.details["text"] for e in case.events.order_by("id")] for case in (english[0], german[0])]
        self.assertEqual([t.replace("Alex en", "").replace("Alex de", "") for t in stored[0]],
                         [t.replace("Alex en", "").replace("Alex de", "") for t in stored[1]])  # fmt: skip

    def test_templates_do_not_follow_the_browser(self):
        context = {"jurisdiction": "EU", "reference": "U-1", "subject_name": "A", "subject_email": "a@example.org"}
        context |= {"organization_name": "B", "operator_name": "C", "letter_date": "1 March 2026"}
        with override("de"):
            german = templating.render("authority_letter", "en", context)
        self.assertEqual(german, templating.render("authority_letter", "en", context))


class GermanPageTests(PagesMixin, TestCase):
    """Every page is shown in both languages; a text that is the same in both was forgotten."""

    # Names, addresses, numbers and what the lists, letters and replies say are the same in every language.
    KEEP = re.compile(
        r"unlist|status|website|domains?|version|json|\.eml|imap|smtp|api|llm|https?:|@|\bu-[2-9a-z]{4}|gdpr|port\b|"
        r"alex|sam|acme|broker\b.*(ltd|gmbh)|name|details|code|start|link|e-?mail|agpl|cc0|cc by|mit\b|"
        r"\b(gmbh|ltd|ag|inc|sa|bv)\b",
        re.IGNORECASE,
    )

    def setUp(self):
        super().setUp()
        self.build()
        login(self)
        self.addCleanup(deactivate)  # a request leaves its language behind in this thread

    def texts_of(self, page):
        body = page.content.decode().split("<body", 1)[1]
        body = re.sub(r"<(script|style|code|pre|textarea)\b.*?</\1>", " ", body, flags=re.S)
        body = re.sub(r'<(\w+)[^>]*(translate="no"|lang="\w+")[^>]*>.*?</\1>', " ", body, flags=re.S)
        spoken = re.findall(r'(?:title|aria-label|placeholder|alt|data-label)="([^"]+)"', body)
        spoken += re.sub(r"<[^>]+>", "\n", body).split("\n")
        return {" ".join(html.unescape(text).split()) for text in spoken if re.search(r"[A-Za-z]{3}", text)}

    def test_no_english_is_left(self):
        pages = dict(self.urls())
        known = set(self.names())
        for case in Case.objects.all():  # each state has its own texts
            pages[f"{case.state} {case.pk}"] = f"/cases/{case.pk}/"
            pages[f"{case.state} {case.pk} answer"] = f"/cases/{case.pk}/outcome/"
        for name, url in pages.items():
            with self.subTest(page=name):
                english = self.client.get(url)
                if english.status_code != 200:
                    continue
                german = self.client.get(url, headers={"accept-language": "de"})
                self.assertEqual(german.status_code, english.status_code)
                if "text/html" not in german.get("Content-Type", ""):
                    continue
                self.assertEqual(german["Content-Language"], "de")
                self.assertContains(german, '<html lang="de">')
                same = {t for t in self.texts_of(english) & self.texts_of(german) if not self.KEEP.search(t)}
                self.assertEqual({t for t in same if t not in known}, set())

    def names(self):
        """What people, companies and their mail are called, and words that German shares with English."""
        yield from Organization.objects.values_list("name", flat=True)
        yield from Organization.objects.values_list("slug", flat=True)
        yield from Subject.objects.values_list("name", flat=True)
        yield from Reply.objects.values_list("subject_line", flat=True)
        yield from Draft.objects.values_list("subject_line", flat=True)
        yield from Attachment.objects.values_list("original_name", flat=True)
        yield from SupervisoryAuthority.objects.values_list("name", flat=True)
        yield from OrganizationList.objects.values_list("name", flat=True)
        yield from Breach.objects.values_list("title", flat=True)
        yield from ("Have I Been Pwned (haveibeenpwned.com)", "Ollama", "llama.cpp", "465, SSL/TLS")
        yield from (preset["name"] for preset in providers.presets().values())
        yield from OVERRIDABLE  # the fields of a list file
        for app in APPS:
            for (_context, text), forms in catalog.read_po(catalog.po_path(app)).items():
                if text in forms:
                    yield text

    def test_another_language_gets_english(self):
        page = self.client.get("/", headers={"accept-language": "fr"})
        self.assertContains(page, '<html lang="en">')
        self.assertIn("Accept-Language", page["Vary"])

    def test_the_assistant_and_the_history_stay_english(self):
        with override("de"):
            services.stop(self.awaiting, reason="")
        event = CaseEvent.objects.filter(case=self.awaiting).order_by("-id").first()
        self.assertIn("The Operator stopped pursuing this Organization", event.details["text"])
        self.assertIn("The Operator stopped", event.text)
        shown = Tools().call("show_case", {"case": self.awaiting.reference})["structuredContent"]
        self.assertEqual(shown["state_name"], "Closed")


class GermanFormTests(PagesMixin, TestCase):
    """Using the pages in German: what a browser gets from a form it can send back."""

    def setUp(self):
        super().setUp()
        self.build()
        login(self)
        self.addCleanup(deactivate)  # a request leaves its language behind in this thread

    def test_date_fields_keep_the_form_browsers_understand(self):
        for case in Case.objects.all():
            for page in (f"/cases/{case.pk}/", f"/cases/{case.pk}/outcome/", "/cases/replies/"):
                response = self.client.get(page, headers={"accept-language": "de"})
                fields = re.findall(r'<input type="date"[^>]*>', response.content.decode())
                for field in fields:
                    self.assertRegex(field, r'value="\d{4}-\d\d-\d\d"')

    def test_mark_a_letter_sent_in_german(self):
        page = self.client.post(
            f"/cases/drafts/{self.handed_draft.pk}/sent/",
            {"sent_on": timezone.localdate().isoformat()},
            headers={"accept-language": "de"},
            follow=True,
        )
        self.assertContains(page, "Als gesendet markiert")
        self.handed_draft.refresh_from_db()
        self.assertEqual(self.handed_draft.status, Draft.Status.SENT)
        event = self.handed_draft.case.events.get(kind="sent")
        self.assertIn("als gesendet markiert", event.text)
        deactivate()
        self.assertIn("The Subject sent it and marked it as sent.", event.text)
