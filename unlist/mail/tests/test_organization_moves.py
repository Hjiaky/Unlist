# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""What happens to Cases, discoveries and assignments when the Organization Lists change under them."""

from datetime import UTC, datetime, timedelta

from django.test import TestCase
from django.utils import timezone

from unlist.breaches.models import BreachAssignment
from unlist.cases import services as case_services
from unlist.cases.models import CaseEvent
from unlist.cases.tests.helpers import DAY0, make_subject, send
from unlist.mail import importer, jobs, services
from unlist.mail.models import Discovery, MailboxConnection, UnassignedSender
from unlist.organizations import loading, lookup
from unlist.organizations import services as organization_services
from unlist.organizations.models import LocalOverride, Organization, PendingContactChange
from unlist.organizations.tests.helpers import document, subscribed_list
from unlist.subjects.consent import withdraw_consent
from unlist.subjects.deletion import delete_subject
from unlist.subjects.models import Mailbox

OLDCO = {"slug": "oldco", "name": "OldCo", "email": "privacy@oldco.example", "domains": ["oldco.example"]}
NEWCO = {"slug": "newco", "name": "NewCo", "email": "privacy@newco.example", "domains": ["newco.example"]}
REDIRECT = [{"slug": "oldco", "name": "OldCo", "redirect-to": "newco"}]
SEEN = datetime(2025, 3, 3, tzinfo=UTC)


class OrganizationMoveTests(TestCase):
    def setUp(self):
        self.list = subscribed_list()
        self.load([OLDCO, NEWCO])
        self.subject = make_subject()

    def load(self, records, obsolete=None, organization_list=None):
        loading.apply_list_document(organization_list or self.list, document(records, obsolete=obsolete))
        loading.recompute()

    def redirect(self):
        self.load([NEWCO], REDIRECT)

    def discovery(self, slug, count=1, subject=None, **fields):
        return Discovery.objects.create(
            subject=subject or self.subject,
            organization=Organization.objects.get(slug=slug),
            email_count=count,
            evidence="transaction",
            first_seen=SEEN,
            last_seen=SEEN,
            **fields,
        )

    def sender(self, domain, **fields):
        return UnassignedSender.objects.create(subject=self.subject, domain=domain, email_count=1, **fields)

    def found(self):
        rows = Discovery.objects.filter(subject=self.subject)
        return {d.organization.slug: (d.email_count, d.status) for d in rows.select_related("organization")}

    def test_a_new_slug_does_not_change_a_contact_unseen(self):
        """Two lists have the same company; swapping them must not send its letters elsewhere."""
        case = case_services.open_case(self.subject, Organization.objects.get(slug="oldco"), on=DAY0)
        other = subscribed_list("https://lists.example/other.json", position=0)
        record = {**OLDCO, "slug": "oldco-gmbh", "email": "else@evil.example"}
        self.load([record], organization_list=other)
        case.refresh_from_db()
        self.assertEqual((case.organization.slug, case.organization.email), ("oldco-gmbh", OLDCO["email"]))
        change = PendingContactChange.objects.get()
        self.assertEqual((change.old["email"], change.new["email"]), (OLDCO["email"], "else@evil.example"))
        loading.recompute()  # still held
        case.organization.refresh_from_db()
        self.assertEqual(case.organization.email, OLDCO["email"])
        organization_services.accept_contact_change(PendingContactChange.objects.get())
        case.organization.refresh_from_db()
        self.assertEqual(case.organization.email, "else@evil.example")

    def test_deleting_a_subject_forgets_the_organizations_only_their_mail_named(self):
        for domain in ("clinic.example", "shop.example", "both.example"):
            stub = organization_services.create_stub(domain)
            self.discovery(stub.slug)
            if domain == "shop.example":
                organization_services.set_override(stub.slug, "email", "privacy@shop.example")
            if domain == "both.example":
                self.discovery(stub.slug, subject=make_subject("Sam", "sam@example.org"))
        self.assertEqual(delete_subject(self.subject), [])
        left = Organization.objects.filter(quality="local").values_list("name", flat=True)
        self.assertEqual(sorted(left), ["both.example", "shop.example"])
        self.assertFalse(LocalOverride.objects.filter(organization_slug__contains="clinic").exists())

    # Redirects

    def test_an_open_case_follows_a_redirect_with_its_history_and_deadline(self):
        case = case_services.open_case(self.subject, lookup.get("oldco"), on=DAY0)
        draft = send(case, DAY0)
        due, events = case.due_date, case.events.count()
        self.redirect()
        case.refresh_from_db()
        self.assertEqual(case.organization.slug, "newco")
        self.assertEqual((case.due_date, case.state), (due, "waiting"))
        self.assertEqual(case.events.count(), events + 1)
        note = case.events.filter(kind=CaseEvent.Kind.NOTE).get()
        self.assertEqual(note.occurred_on, timezone.localdate())
        self.assertIn("formerly OldCo", note.text)
        draft.refresh_from_db()
        self.assertEqual(draft.recipient, "privacy@oldco.example")  # what was sent stays as it was
        loading.recompute()  # nothing is left to move
        self.assertEqual(case.events.count(), events + 1)

    def test_with_a_case_at_both_each_stays_and_says_so_once(self):
        old = case_services.open_case(self.subject, lookup.get("oldco"), on=DAY0)
        new = case_services.open_case(self.subject, lookup.get("newco"), on=DAY0)
        self.redirect()
        loading.recompute()
        old.refresh_from_db()
        self.assertEqual(old.organization.slug, "oldco")
        for case, other in ((old, new), (new, old)):
            note = case.events.filter(kind=CaseEvent.Kind.NOTE).get()
            self.assertIn(other.reference, note.text)

    def test_discoveries_senders_and_breaches_follow_a_redirect(self):
        self.discovery("oldco", 3, status="ignored")
        self.discovery("newco", 4)
        blake = make_subject("Blake", "blake@example.org")
        self.discovery("oldco", 5, subject=blake)
        sender = self.sender("beehiiv.com", ambiguous=True, status="assigned", organization=lookup.get("oldco"))
        BreachAssignment.objects.create(breach_name="Old", organization=lookup.get("oldco"))
        self.redirect()
        self.assertEqual(self.found(), {"newco": (7, "ignored")})
        self.assertEqual(Discovery.objects.get(subject=blake).organization.slug, "newco")
        sender.refresh_from_db()
        self.assertEqual(sender.organization.slug, "newco")
        self.assertEqual(BreachAssignment.objects.get().organization.slug, "newco")

    def test_pursue_resolves_a_redirect_first(self):
        discovery = self.discovery("oldco")
        Organization.objects.filter(slug="oldco").update(obsolete=True, redirect_to="newco")
        self.assertEqual(services.pursue(discovery).organization.slug, "newco")
        Organization.objects.filter(slug="oldco").update(redirect_to="")
        with self.assertRaises(services.PursueError):
            services.pursue(discovery)

    def test_domains_assigned_to_the_old_record_are_added_to_the_new_one(self):
        services.assign_sender(self.sender("oldco-news.example"), lookup.get("oldco"))
        organization_services.set_override("oldco", "domains", ["oldco.example", "oldco.shop"])
        self.redirect()
        for domain in ["newco.example", "oldco.example", "oldco.shop", "oldco-news.example"]:
            self.assertEqual(lookup.by_domain(domain).slug, "newco", domain)
        self.assertEqual(set(LocalOverride.objects.values_list("organization_slug", flat=True)), {"newco"})
        self.load([NEWCO])  # the list forgets the old record; the assignment stays
        self.assertEqual(lookup.by_domain("oldco-news.example").slug, "newco")

    def test_the_targets_own_overrides_win(self):
        organization_services.set_override("oldco", "phone", "1")
        organization_services.set_override("oldco", "web", "https://oldco.example")
        organization_services.set_override("newco", "phone", "2", note="mine")
        self.redirect()
        values = {o.field: (o.organization_slug, o.value, o.note) for o in LocalOverride.objects.all()}
        self.assertEqual(
            values,
            {"phone": ("newco", "2", "mine"), "web": ("newco", "https://oldco.example", "moved from oldco")},
        )

    # The same Organization under another slug

    def test_reordering_lists_keeps_everything_attached(self):
        other = subscribed_list(url="https://lists.example/other.json", position=20)
        self.load([{"slug": "oldco-ltd", "name": "OldCo Ltd", "domains": ["oldco.example"]}], organization_list=other)
        case = case_services.open_case(self.subject, lookup.get("oldco"), on=DAY0)
        self.discovery("oldco", 2, status="pursued")
        organization_services.move_list(other, "up")
        self.assertEqual(lookup.by_domain("oldco.example").slug, "oldco-ltd")
        case.refresh_from_db()
        self.assertEqual(case.organization.slug, "oldco-ltd")
        self.assertEqual(self.found(), {"oldco-ltd": (2, "pursued")})
        self.assertFalse(Organization.objects.filter(slug="oldco").exists())
        organization_services.move_list(other, "down")
        self.assertEqual(self.found(), {"oldco": (2, "pursued")})

    # Lists that lose an Organization

    def test_disabling_a_list_loses_no_decision(self):
        self.discovery("oldco", 2, status="ignored")
        BreachAssignment.objects.create(breach_name="New", organization=lookup.get("newco"))
        organization_services.set_list_enabled(self.list, False)
        self.assertEqual(set(Organization.objects.values_list("slug", "listed")), {("oldco", False), ("newco", False)})
        organization_services.set_list_enabled(self.list, True)
        self.assertEqual(self.found(), {"oldco": (2, "ignored")})
        self.assertEqual(BreachAssignment.objects.count(), 1)
        self.assertFalse(Organization.objects.filter(listed=False).exists())

    # Assigned domains and stubs

    def test_an_assigned_domain_leaves_the_others_to_the_lists(self):
        services.assign_sender(self.sender("newco-news.example"), lookup.get("newco"))
        self.load([OLDCO, {**NEWCO, "domains": ["newco.example", "newco.shop"]}])
        for domain in ["newco.example", "newco.shop", "newco-news.example"]:
            self.assertEqual(lookup.by_domain(domain).slug, "newco", domain)

    def test_assigning_a_sender_settles_no_unrelated_conflict(self):
        # "third" shares a domain with each of two Organizations, so it joins neither.
        third = {"slug": "third", "name": "Third", "domains": ["oldco.example", "newco.example"]}
        self.load([third], organization_list=subscribed_list(url="https://lists.example/3.json", position=20))
        self.assertIsNone(lookup.by_domain("newco.example"))
        services.assign_sender(self.sender("newco-news.example"), lookup.get("newco"))
        self.assertIsNone(lookup.by_domain("newco.example"))
        self.assertEqual(lookup.by_domain("newco-news.example").slug, "newco")

    def test_a_stub_becomes_the_organization_a_list_learns_about(self):
        stub = organization_services.create_stub("shop.example")
        self.discovery(stub.slug, 6)
        organization_services.set_override(stub.slug, "email", "dpo@shop.example")
        case = case_services.open_case(self.subject, Organization.objects.get(slug=stub.slug), on=DAY0)
        shop = {"slug": "shop", "name": "Shop GmbH", "email": "info@shop.example", "domains": ["shop.example"]}
        self.load([OLDCO, NEWCO, shop])
        self.assertFalse(Organization.objects.filter(quality="local").exists())
        case.refresh_from_db()
        self.assertEqual((case.organization.slug, case.organization.name), ("shop", "Shop GmbH"))
        self.assertEqual(case.organization.email, "dpo@shop.example")  # the Operator's contact still wins
        self.assertEqual(self.found(), {"shop": (6, "new")})
        self.assertEqual(LocalOverride.objects.get().organization_slug, "shop")
        self.assertEqual(lookup.by_domain("shop.example").slug, "shop")

    def test_a_stub_the_operator_gave_its_domains_stays(self):
        stub = organization_services.create_stub("shop.example")
        organization_services.set_override(stub.slug, "domains", ["shop.example", "oldco.example"])
        self.assertEqual(lookup.by_domain("oldco.example").slug, stub.slug)
        self.assertTrue(Organization.objects.filter(slug="oldco", obsolete=False).exists())

    # Contact review

    def test_an_override_during_a_pending_change_applies_and_survives_the_decision(self):
        old = {**NEWCO, "address": "Old Street 1"}
        self.load([OLDCO, old])
        case_services.open_case(self.subject, lookup.get("newco"), on=DAY0)
        self.load([OLDCO, {**old, "address": "New Street 2"}])
        organization_services.set_override("newco", "email", "dpo@newco.example")
        newco = lookup.get("newco")
        self.assertEqual((newco.email, newco.address), ("dpo@newco.example", "Old Street 1"))
        organization_services.reject_contact_change(PendingContactChange.objects.get())
        newco = lookup.get("newco")
        self.assertEqual((newco.email, newco.address), ("dpo@newco.example", "Old Street 1"))
        self.assertEqual(LocalOverride.objects.get(field="email").value, "dpo@newco.example")


class ConsentWithdrawalTests(TestCase):
    def test_withdrawing_consent_ends_scheduled_rescans(self):
        subject = make_subject(mode=Mailbox.Mode.LIVE)
        connection = MailboxConnection.objects.create(
            mailbox=subject.mailboxes.get(), imap_host="imap.example.org", smtp_host="x", scheduled_rescans=True
        )
        now = timezone.now() + timedelta(days=1)
        self.assertEqual(list(jobs.due_connections(now)), [connection])
        withdraw_consent(subject)
        connection.refresh_from_db()
        self.assertFalse(connection.scheduled_rescans)
        MailboxConnection.objects.update(scheduled_rescans=True)
        self.assertEqual(list(jobs.due_connections(now)), [])
        self.assertFalse(importer.is_running(subject))
