# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Answers and bounces that come late, out of order, or while something else moved the Case (#58).

In import-only mode mail is read long after it came, so by then the scheduler has often marked
the Case overdue and drafted a reminder.
"""

import tempfile
from datetime import UTC, datetime, timedelta
from pathlib import Path
from unittest import mock

from django.contrib.auth import get_user_model
from django.test import TestCase
from django.utils import timezone

from unlist import paths
from unlist.cases import jobs, rechecks, replies, services, storage
from unlist.cases.lifecycle import Action, State
from unlist.cases.models import Case, Reply
from unlist.cases.tests.helpers import DAY0, make_organization, make_subject, send
from unlist.subjects.consent import ConsentRequired, withdraw_consent


def days(n):
    return DAY0 + timedelta(days=n)


def tick(n):
    """One run of the scheduler's Case jobs on day n."""
    day = days(n)
    now = datetime(day.year, day.month, day.day, 12, tzinfo=UTC)
    jobs.mark_overdue_cases(now)
    rechecks.prepare_due_rechecks(now)


class LateCase(TestCase):
    def setUp(self):
        self.subject = make_subject()

    def sent_case(self, **organization):
        case = services.open_case(self.subject, make_organization(**organization), on=DAY0)
        send(case, DAY0)
        return case

    def after_tick(self, case, n):
        tick(n)
        return Case.objects.get(pk=case.pk)


class OverdueTests(LateCase):
    def test_a_question_found_after_the_reminder_was_drafted(self):
        for outcome in ("id_or_details_asked", "clarification_asked"):
            with self.subTest(outcome):
                case = self.after_tick(self.sent_case(slug=outcome, name=outcome), 40)
                self.assertEqual(case.pending_draft.kind, "reminder")
                services.record_outcome(case, outcome, on=days(5))
                self.assertEqual(case.state, State.PAUSED)
                self.assertIsNone(case.pending_draft)  # the reminder said no answer came
                services.send_details(case, ["Customer number: 1"], on=days(41))
                send(case, days(41))
                self.assertEqual(case.state, State.WAITING)
                self.assertGreater(case.overdue_from, days(41 + 28))  # paused from day 5 to day 41

    def test_a_timely_extension_found_late_moves_the_deadline(self):
        case = self.after_tick(self.sent_case(), 40)
        services.record_outcome(case, "extension_announced", on=days(20), with_reasons=True)
        case = self.after_tick(case, 41)
        self.assertEqual(case.state, State.WAITING)
        self.assertIsNone(case.pending_draft)

    def test_a_late_extension_changes_nothing(self):
        case = self.after_tick(self.sent_case(), 40)
        services.record_outcome(case, "extension_announced", on=days(39), with_reasons=True)
        self.assertEqual(self.after_tick(case, 41).state, State.AWAITING_APPROVAL)
        self.assertEqual(case.pending_draft.kind, "reminder")  # the one that was there, still right

    def test_a_bounce_found_late_stops_the_reminder(self):
        case = self.after_tick(self.sent_case(), 40)
        services.record_outcome(case, "bounce", on=DAY0)
        self.assertEqual((case.state, case.due_date), (State.UNDELIVERABLE, None))
        self.assertEqual(services.fix_contact(case, on=days(41)).kind, "access_request")


class DeadlineTests(LateCase):
    def test_never_overdue_before_the_legal_deadline(self):
        """UK law starts the month again after an ID demand, also in the 14 days after a reminder."""
        self.subject.country = "GB"
        self.subject.save()
        case = self.after_tick(self.sent_case(relevant_countries=["gb"]), 40)
        send(case, days(40))
        services.record_outcome(case, "id_or_details_asked", on=days(45))
        services.push_back(case, on=days(46))
        send(case, days(46))
        deadline = services.case_deadline(case)
        self.assertEqual(case.overdue_from, deadline.overdue_from)
        self.assertGreater(case.overdue_from, days(46 + 28))

    def test_the_organization_gets_time_after_the_subject_answered(self):
        case = self.after_tick(self.sent_case(), 40)
        send(case, days(40))
        services.record_outcome(case, "id_or_details_asked", on=days(45))
        services.push_back(case, on=days(60))
        send(case, days(60))
        self.assertEqual(case.overdue_from, days(60 + 14 + 3))
        self.assertEqual(self.after_tick(case, 60).state, State.WAITING)


class BouncedFollowUpTests(LateCase):
    def test_a_bounced_reminder_keeps_the_requests_clock(self):
        case = self.after_tick(self.sent_case(), 40)
        due = services.case_deadline(case).due_date
        send(case, days(40))
        event = services.record_outcome(case, "bounce", on=days(40))
        self.assertIn("The request itself had arrived", event.text)
        self.assertEqual(services.case_deadline(case).due_date, due)
        self.assertEqual(services.reminders_sent(case), 0)  # so no Complaint before it arrives
        self.assertEqual(services.fix_contact(case, on=days(41)).kind, "reminder")
        send(case, days(41))
        self.assertEqual((case.state, services.reminders_sent(case)), (State.WAITING, 1))
        self.assertIn(Action.DRAFT_COMPLAINT, services.available_actions(self.after_tick(case, 60)))

    def test_a_bounced_answer_leaves_the_question_open(self):
        case = self.sent_case()
        services.record_outcome(case, "id_or_details_asked", on=days(5))
        services.push_back(case, on=days(6))
        send(case, days(6))
        services.record_outcome(case, "bounce", on=days(6))
        self.assertEqual(services.demands(case), ("id_or_details", False))
        self.assertTrue(services.case_deadline(case).paused)
        self.assertEqual(services.fix_contact(case, on=days(7)).kind, "id_pushback")


class ChangedAnswerTests(LateCase):
    def test_deleted_after_a_refusal(self):
        case = self.sent_case()
        services.record_outcome(case, "listing_found", on=days(5))
        services.request_removal(case, on=days(5))
        send(case, days(5))
        services.record_outcome(case, "refused", on=days(10))
        services.ask_reconsider(case, on=days(11))
        services.record_outcome(case, "removed", on=days(12))
        self.assertEqual((case.state, case.pending_draft), (State.RESTING, None))

    def test_deleted_instead_of_answering_the_access_request(self):
        case = self.sent_case()
        event = services.record_outcome(case, "removed", on=days(5))
        self.assertIn("instead of sending a copy", event.text)
        self.assertEqual(case.state, State.RESTING)

    def test_a_clarification_is_answered_without_details(self):
        case = self.sent_case()
        services.record_outcome(case, "clarification_asked", on=days(5))
        self.client.force_login(get_user_model().objects.create_user("operator", password="x"))
        self.assertContains(self.client.get(f"/cases/{case.pk}/"), "Answer the question")
        self.client.post(f"/cases/{case.pk}/details/")
        draft = case.pending_draft
        self.assertEqual(draft.kind, "details_reply")
        self.assertIn("covers all personal data concerning me", draft.body)
        self.assertNotIn("missing", draft.body)


class ReopenTests(LateCase):
    def test_a_stopped_case_goes_back_to_where_it_was(self):
        case = self.sent_case()
        services.stop(case, on=days(3))
        services.reopen(case, on=days(4))
        self.assertEqual((case.state, case.request), (State.WAITING, "access"))
        self.assertIsNotNone(case.due_date)
        services.record_outcome(case, "nothing_held", on=days(5))

    def test_stopping_drops_the_draft_and_goes_back_before_it(self):
        case = services.open_case(self.subject, make_organization(), on=DAY0)
        services.stop(case, on=DAY0)
        services.reopen(case, on=DAY0)
        self.assertEqual((case.state, case.pending_draft), (State.FOUND, None))
        services.prepare_request(case, on=DAY0)

    def test_asking_again_soon_after_an_answer_needs_a_reason(self):
        case = self.sent_case()
        services.record_outcome(case, "nothing_held", on=days(5))
        services.reopen(case, on=days(6))
        with self.assertRaisesMessage(services.CaseError, "needs a reason"):
            services.prepare_request(case, on=days(6))
        self.client.force_login(get_user_model().objects.create_user("operator", password="x"))
        with mock.patch("django.utils.timezone.localdate", return_value=days(6)):
            self.assertContains(self.client.get(f"/cases/{case.pk}/"), "Asking again so soon needs a reason")
        rechecks.early_recheck(case, "New mail since", on=days(6))
        self.assertEqual(case.state, State.AWAITING_APPROVAL)
        self.assertIn("New mail since", case.events.last().text)

    def test_after_the_interval_no_reason_is_needed(self):
        case = self.sent_case()
        services.record_outcome(case, "nothing_held", on=days(5))
        services.reopen(case, on=days(400))
        services.prepare_request(case, on=days(400))


class RecheckTests(LateCase):
    def resting(self):
        case = self.sent_case(broker=True)
        services.record_outcome(case, "nothing_held", on=days(5))
        return case

    def test_a_discarded_recheck_comes_back_after_the_interval(self):
        case = self.after_tick(self.resting(), 95)
        services.discard(case.pending_draft, on=days(95))
        case = self.after_tick(case, 96)
        self.assertEqual((case.state, case.recheck_on), (State.RESTING, days(95 + 90)))
        self.assertEqual(self.after_tick(case, 95 + 90).state, State.AWAITING_APPROVAL)

    def test_a_discarded_early_recheck_keeps_the_planned_date(self):
        case = self.resting()
        rechecks.early_recheck(case, "New mail", on=days(10))
        services.discard(case.pending_draft, on=days(10))
        case.refresh_from_db()
        self.assertEqual(case.recheck_on, days(95))

    def test_a_recheck_that_cannot_be_drafted_is_shown(self):
        case = self.resting()
        case.organization.email = ""
        case.organization.save()
        self.assertEqual(self.after_tick(case, 96).state, State.RESTING)
        self.client.force_login(get_user_model().objects.create_user("operator", password="x"))
        self.assertContains(self.client.get("/"), "could not be drafted")


class StaleCopyTests(LateCase):
    """The scheduler and the web process each hold a Case for a while; the database decides."""

    def test_the_scheduler_does_not_undo_an_answer(self):
        stale = self.sent_case()
        services.record_outcome(Case.objects.get(pk=stale.pk), "nothing_held", on=days(39))
        self.assertFalse(services.mark_overdue_if_due(stale, today=days(40)))
        self.assertEqual(Case.objects.get(pk=stale.pk).state, State.CLOSED)

    def test_an_answer_drops_the_reminder_drafted_meanwhile(self):
        stale = self.sent_case()
        tick(40)
        services.record_outcome(stale, "listing_found", on=days(39))
        self.assertIsNone(Case.objects.get(pk=stale.pk).pending_draft)


class OutsideTheGdprTests(TestCase):
    def test_a_swiss_subject_at_a_swiss_organization_is_not_written_for(self):
        subject = make_subject()
        subject.country = "CH"
        subject.save()
        with self.assertRaisesMessage(services.CaseError, "Swiss law applies"):
            services.open_case(subject, make_organization(relevant_countries=["ch"]))
        case = services.open_case(subject, make_organization(slug="de", name="DE GmbH"))
        self.client.force_login(get_user_model().objects.create_user("operator", password="x"))
        self.assertContains(self.client.get(f"/cases/{case.pk}/"), "Another law may apply")

    def test_an_obsolete_organization_is_refused(self):
        with self.assertRaisesMessage(services.CaseError, "no longer exists"):
            services.open_case(make_subject(), make_organization(obsolete=True))


class UnreadReplyTests(LateCase):
    """Nobody is reminded or complained about while their reply lies unread."""

    def reply(self, case, **fields):
        fields = {"source": "mbox", "dedup_key": "k", "received_at": timezone.now(), **fields}
        return Reply.objects.create(subject=case.subject, case=case, **fields)

    def test_reminder_and_complaint_wait(self):
        case = self.sent_case()
        self.reply(case)
        case = self.after_tick(case, 40)
        self.assertEqual((case.state, case.pending_draft), (State.OVERDUE, None))
        self.assertNotIn(Action.SEND_REMINDER, services.available_actions(case))
        for step in (services.send_reminder, services.draft_complaint):
            with self.assertRaisesMessage(services.CaseError, "waits to be confirmed"):
                step(case, on=days(41))
        replies.dismiss(Reply.objects.get())
        self.assertIn(Action.SEND_REMINDER, services.available_actions(case))
        services.send_reminder(case, on=days(41))


class TakeBackTests(LateCase):
    def test_a_wrong_answer(self):
        case = self.sent_case()
        due = case.due_date
        services.record_outcome(case, "nothing_held", on=days(5))
        self.assertEqual(case.state, State.CLOSED)
        note = services.take_back(case)
        self.assertEqual((case.state, case.request, case.result, case.due_date), (State.WAITING, "access", "", due))
        self.assertIn("“Nothing held”", note.text)
        self.assertFalse(case.events.filter(kind="nothing_held").exists())
        services.record_outcome(case, "listing_found", on=days(5))

    def test_the_reminder_it_discarded_comes_back(self):
        case = self.after_tick(self.sent_case(), 40)
        reminder = case.pending_draft
        services.record_outcome(case, "nothing_held", on=days(41))
        services.take_back(case)
        self.assertEqual((case.state, case.pending_draft), (State.AWAITING_APPROVAL, reminder))

    def test_marked_sent_by_mistake(self):
        case = services.open_case(self.subject, make_organization(), on=DAY0)
        draft = send(case, DAY0)
        services.take_back(case)
        draft.refresh_from_db()
        self.assertEqual(
            (case.state, draft.status, draft.sent_on, case.due_date), ("handed_over", "handed_over", None, None)
        )
        services.mark_sent(draft, on=DAY0)

    def test_a_confirmed_reply_waits_again(self):
        case = self.sent_case()
        reply = Reply.objects.create(
            subject=case.subject, case=case, source="mbox", dedup_key="k", received_at=timezone.now(), body="Hello"
        )
        replies.confirm(reply, "refused", on=days(5), exception="No")
        services.take_back(case)
        reply.refresh_from_db()
        self.assertEqual((reply.status, reply.event), ("to_confirm", None))

    def test_not_without_consent(self):
        case = self.sent_case()
        services.record_outcome(case, "nothing_held", on=days(5))
        withdraw_consent(self.subject)
        with self.assertRaises(ConsentRequired):
            services.take_back(case)
        case.refresh_from_db()
        self.assertEqual(case.state, State.CLOSED)

    def test_the_file_uploaded_with_it_goes_too(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(paths, "DATA_DIR", Path(folder)):
            case = self.sent_case()
            event = services.record_outcome(case, "refused", on=days(5))
            path = storage.attachment_path(storage.store_attachment(case, "wrong.pdf", b"x", event=event))
            kept = storage.store_attachment(case, "right.pdf", b"y")
            services.take_back(case)
            self.assertEqual((path.exists(), list(case.attachments.all())), (False, [kept]))

    def test_an_extension_that_does_not_count(self):
        case = self.after_tick(self.sent_case(), 40)
        reminder = case.pending_draft
        services.record_outcome(case, "extension_announced", on=days(39))
        services.take_back(case)
        self.assertEqual((case.pending_draft, case.events.filter(kind="extension_announced").count()), (reminder, 0))

    def test_not_after_something_else_happened(self):
        case = self.sent_case()
        services.record_outcome(case, "listing_found", on=days(5))
        services.request_removal(case, on=days(5))
        with self.assertRaisesMessage(services.IllegalStep, "something happened after it"):
            services.take_back(case)
        self.assertIsNone(services.can_take_back(self.after_tick(self.sent_case(slug="b", name="B"), 40)))


class AnswerDayTests(LateCase):
    def test_an_answer_comes_after_the_request_and_not_in_the_future(self):
        case = self.sent_case()
        for day in (days(-1), timezone.localdate() + timedelta(days=1)):
            with self.assertRaises(services.CaseError):
                services.record_outcome(case, "nothing_held", on=day)
        services.record_outcome(case, "nothing_held", on=DAY0)
