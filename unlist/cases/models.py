# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""A Case is one Subject at one Organization (spec section 4).

The rules live in ``lifecycle.py`` and the steps in ``services.py``; change a Case only through
the services, so that every change is checked and leaves a dated ``CaseEvent``.
"""

import re

from django.core.exceptions import ValidationError
from django.db import models
from django.utils import timezone
from django.utils.translation import gettext
from django.utils.translation import gettext_lazy as _

from unlist.cases import lifecycle
from unlist.cases.lifecycle import State
from unlist.core import texts

_RECHECK_OVERRIDE = re.compile(r"^(close|[1-9][0-9]{0,4})?$")


def validate_recheck_override(value):
    if not _RECHECK_OVERRIDE.fullmatch(value or ""):
        raise ValidationError(_("Enter a number of days, “close”, or leave it empty for the default."))


class Case(models.Model):
    STATE_CHOICES = [(state.value, lifecycle.STATE_LABELS[state]) for state in State]
    REQUEST_CHOICES = [("access", _("Access Request")), ("removal", _("Removal Request"))]

    subject = models.ForeignKey("subjects.Subject", on_delete=models.CASCADE, related_name="cases")
    organization = models.ForeignKey("organizations.Organization", on_delete=models.PROTECT, related_name="cases")
    reference = models.CharField(max_length=12, unique=True, help_text="Short code in every subject line, e.g. U-7KQ3.")
    state = models.CharField(max_length=20, choices=STATE_CHOICES, default=State.FOUND)
    request = models.CharField(
        max_length=10, choices=REQUEST_CHOICES, blank=True, help_text="The request in flight, if any."
    )
    result = models.CharField(max_length=200, blank=True, help_text="The last outcome, in plain words.")
    direct_removal = models.BooleanField(
        default=False, help_text="Request removal directly instead of asking first (an Access Request)."
    )
    recheck_override = models.CharField(
        max_length=10,
        blank=True,
        validators=[validate_recheck_override],
        help_text='Days between re-checks, or "close" for none. Empty: the Organization\'s default.',
    )
    recheck_on = models.DateField(null=True, blank=True, help_text="When a resting Case is re-checked.")
    # Cached from the events by services.refresh_deadline, for querying; recomputed on every event.
    due_date = models.DateField(null=True, blank=True)
    overdue_from = models.DateField(null=True, blank=True)
    created_at = models.DateTimeField(default=timezone.now)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["-updated_at", "-id"]
        constraints = [
            models.UniqueConstraint(fields=["subject", "organization"], name="one_case_per_subject_and_organization")
        ]

    def __str__(self):
        return f"{self.reference}: {self.subject} at {self.organization}"

    @property
    def state_label(self):
        return str(lifecycle.STATE_LABELS[State(self.state)])

    @property
    def state_text(self):
        return str(lifecycle.STATE_TEXT[State(self.state)])

    @property
    def next_actor(self):
        """Who acts next, by name: the reader is the Operator, and often the Subject too."""
        return lifecycle.next_actor(State(self.state), gettext("You"), self.subject.name)

    @property
    def result_text(self):
        """The last outcome in the reader's language; it is stored in English."""
        return gettext(self.result) if self.result else ""

    @property
    def is_open(self):
        return self.state not in (State.RESTING, State.CLOSED)

    @property
    def pending_draft(self):
        return self.drafts.filter(status__in=Draft.PENDING).order_by("-id").first()


class CaseEvent(models.Model):
    class Kind(models.TextChoices):
        OPENED = "opened", _("Case opened")
        DRAFTED = "drafted", _("Draft prepared")
        APPROVED = "approved", _("Draft approved")
        DISCARDED = "discarded", _("Draft discarded")
        SENT = "sent", _("Sent")
        NOTHING_HELD = "nothing_held", _("Nothing held")
        LISTING_FOUND = "listing_found", _("Listing found")
        REMOVED = "removed", _("Removed")
        REFUSED = "refused", _("Refused or partly done")
        ID_OR_DETAILS_ASKED = "id_or_details_asked", _("ID or details asked")
        CLARIFICATION_ASKED = "clarification_asked", _("Clarification asked")
        ID_SENT = "id_sent", _("ID sent")
        PORTAL_HANDED_OVER = "portal_handed_over", _("Portal handed over")
        AUTHORITY_LETTER = "authority_letter", _("Letter of authority")
        EXTENSION_ANNOUNCED = "extension_announced", _("Extension announced")
        BOUNCE = "bounce", _("Bounced")
        LISTING_KEPT = "listing_kept", _("Listing kept")
        REFUSAL_ACCEPTED = "refusal_accepted", _("Refusal accepted")
        OVERDUE = "overdue", _("Overdue")
        COMPLAINT_DRAFTED = "complaint_drafted", _("Complaint drafted")
        COMPLAINT_LODGED = "complaint_lodged", _("Complaint lodged")
        STOPPED = "stopped", _("Stopped")
        REOPENED = "reopened", _("Reopened")
        RECHECK_DUE = "recheck_due", _("Re-check due")
        NOTE = "note", _("Note")

    case = models.ForeignKey(Case, on_delete=models.CASCADE, related_name="events")
    kind = models.CharField(max_length=30, choices=Kind.choices)
    occurred_on = models.DateField(help_text="The day it happened (for an answer: the day it arrived).")
    recorded_at = models.DateTimeField(default=timezone.now)
    details = models.JSONField(default=dict, blank=True)
    exception_text = models.TextField(blank=True, help_text="For a refusal: the exception the Organization cites.")
    suppression_confirmed = models.BooleanField(
        null=True, blank=True, help_text="For a removal: whether a Suppression Record was confirmed."
    )

    class Meta:
        ordering = ["occurred_on", "recorded_at", "id"]

    def __str__(self):
        return f"{self.occurred_on}: {self.get_kind_display()}"

    @property
    def text(self):
        return texts.read(self.details)


class Draft(models.Model):
    """One email (or web-form text, or letter) prepared for a Case. Nothing leaves before approval."""

    class Status(models.TextChoices):
        AWAITING_APPROVAL = "awaiting_approval", _("Awaiting approval")
        APPROVED = "approved", _("Approved")
        HANDED_OVER = "handed_over", _("Approved, not sent yet")
        SENT = "sent", _("Sent")
        DISCARDED = "discarded", _("Discarded")

    class Channel(models.TextChoices):
        EMAIL = "email", _("Email")
        WEBFORM = "webform", _("Web form")
        LETTER = "letter", _("Letter")

    PENDING = (Status.AWAITING_APPROVAL, Status.APPROVED, Status.HANDED_OVER)
    KIND_CHOICES = [(kind.value, lifecycle.DRAFT_NAMES[kind]) for kind in lifecycle.DraftKind]

    case = models.ForeignKey(Case, on_delete=models.CASCADE, related_name="drafts")
    kind = models.CharField(max_length=30, choices=KIND_CHOICES, help_text="The mail template kind.")
    lang = models.CharField(max_length=10)
    jurisdiction = models.CharField(max_length=2, blank=True, help_text="The law it invokes: EU or UK GDPR.")
    channel = models.CharField(max_length=10, choices=Channel.choices, default=Channel.EMAIL)
    recipient = models.TextField(help_text="Email address, web-form URL or postal address.")
    sender = models.CharField(max_length=254, help_text="The Subject's address the draft is sent from.")
    subject_line = models.CharField(max_length=500)
    body = models.TextField()
    status = models.CharField(max_length=20, choices=Status.choices, default=Status.AWAITING_APPROVAL)
    return_state = models.CharField(
        max_length=20, choices=Case.STATE_CHOICES, help_text="The Case's state before the draft, for discarding."
    )
    created_at = models.DateTimeField(default=timezone.now)
    approved_at = models.DateTimeField(null=True, blank=True)
    sent_on = models.DateField(null=True, blank=True)
    message_id = models.CharField(max_length=300, blank=True, help_text="Set on approval; used to match replies.")

    class Meta:
        ordering = ["created_at", "id"]

    def __str__(self):
        return f"{self.get_kind_display()} for {self.case.reference}"

    @property
    def is_pending(self):
        return self.status in self.PENDING


class Attachment(models.Model):
    """A file kept as evidence: a reply's ``.eml``, a letter scan. Never an ID document (spec section 7)."""

    case = models.ForeignKey(Case, on_delete=models.CASCADE, related_name="attachments")
    event = models.ForeignKey(CaseEvent, on_delete=models.SET_NULL, null=True, blank=True, related_name="attachments")
    reply = models.ForeignKey(
        "Reply", on_delete=models.SET_NULL, null=True, blank=True, related_name="attachments", help_text="Came with it."
    )
    original_name = models.CharField(max_length=255)
    stored_path = models.CharField(max_length=500, help_text="Relative to the data directory.")
    sha256 = models.CharField(max_length=64)
    size = models.PositiveBigIntegerField()
    content_type = models.CharField(max_length=200, blank=True)
    uploaded_at = models.DateTimeField(default=timezone.now)

    class Meta:
        ordering = ["uploaded_at", "id"]

    def __str__(self):
        return self.original_name


class Reply(models.Model):
    """A message from an Organization (or its mail server) taken in for a Subject (spec section 7).

    Only mail matched to a Case, or plausibly related to one, is kept (``replies.py``). A reply
    without a Case waits in the unmatched queue until the Operator assigns or dismisses it; its
    ``.eml`` then lives at ``raw_path`` until it can become an Attachment of the Case.
    """

    class Kind(models.TextChoices):
        REPLY = "reply", _("Reply")
        BOUNCE = "bounce", _("Bounce (delivery status notification)")
        AUTO_REPLY = "auto_reply", _("Automatic reply")

    class Status(models.TextChoices):
        TO_CONFIRM = "to_confirm", _("To confirm")
        CONFIRMED = "confirmed", _("Confirmed")
        DISMISSED = "dismissed", _("Dismissed")
        AUTO_RECORDED = "auto_recorded", _("Recorded automatically")

    class Source(models.TextChoices):
        IMAP = "imap", _("Live mailbox (IMAP)")
        MBOX = "mbox", _("Mailbox import (mbox)")
        UPLOAD = "upload", _("Uploaded .eml")

    class MatchedBy(models.TextChoices):
        IN_REPLY_TO = "in_reply_to", _("It answers Unlist's email")
        REFERENCE = "reference", _("Its subject line has the reference code")
        SENDER_DOMAIN = "sender_domain", _("It comes from this Organization's domain")
        OPERATOR = "operator", _("You put it on this Case")

    class SuggestionSource(models.TextChoices):
        RULES = "rules", _("Keyword rules")
        LLM = "llm", _("LLM")

    OUTCOME_CHOICES = [(action.value, lifecycle.OUTCOME_LABELS[action]) for action in lifecycle.OUTCOMES]

    subject = models.ForeignKey("subjects.Subject", on_delete=models.CASCADE, related_name="replies")
    case = models.ForeignKey(Case, on_delete=models.CASCADE, null=True, blank=True, related_name="replies")
    kind = models.CharField(max_length=20, choices=Kind.choices, default=Kind.REPLY)
    source = models.CharField(max_length=10, choices=Source.choices)
    message_id = models.CharField(max_length=500, blank=True)
    dedup_key = models.CharField(max_length=64, help_text="Normalised Message-ID (or headers) digest.")
    from_address = models.CharField(max_length=320, blank=True)
    from_name = models.CharField(max_length=200, blank=True)
    sender_domain = models.CharField(max_length=253, blank=True)
    authenticated = models.BooleanField(default=False)
    received_at = models.DateTimeField(help_text="The message's Date header, or when it was taken in.")
    subject_line = models.CharField(max_length=500, blank=True)
    body = models.TextField(blank=True, help_text="The text part, or the HTML part converted to text.")
    matched_by = models.CharField(max_length=20, choices=MatchedBy.choices, blank=True)
    raw_attachment = models.ForeignKey(
        Attachment, on_delete=models.SET_NULL, null=True, blank=True, related_name="+", help_text="The .eml."
    )
    raw_path = models.CharField(max_length=500, blank=True, help_text="The .eml of an unmatched reply.")
    raw_sha256 = models.CharField(max_length=64, blank=True)
    suggested_outcome = models.CharField(max_length=30, choices=OUTCOME_CHOICES, blank=True)
    suggestion_source = models.CharField(max_length=10, choices=SuggestionSource.choices, blank=True)
    suggestion_note = models.CharField(max_length=500, blank=True, help_text="Why this outcome was suggested.")
    suggested_exception = models.TextField(blank=True)
    suggested_suppression = models.BooleanField(null=True, blank=True)
    suggested_with_reasons = models.BooleanField(null=True, blank=True)
    status = models.CharField(max_length=20, choices=Status.choices, default=Status.TO_CONFIRM)
    event = models.ForeignKey(
        CaseEvent, on_delete=models.SET_NULL, null=True, blank=True, related_name="replies", help_text="As recorded."
    )
    created_at = models.DateTimeField(default=timezone.now)
    decided_at = models.DateTimeField(null=True, blank=True)

    class Meta:
        ordering = ["-received_at", "-id"]
        constraints = [models.UniqueConstraint(fields=["subject", "dedup_key"], name="one_reply_per_message")]

    def __str__(self):
        return f"{self.received_at:%Y-%m-%d} {self.from_address}: {self.subject_line}"

    @property
    def received_on(self):
        return timezone.localdate(self.received_at)

    @property
    def is_unmatched(self):
        return self.case_id is None and self.status == self.Status.TO_CONFIRM

    @property
    def suggested_label(self):
        try:
            return str(lifecycle.OUTCOME_LABELS[lifecycle.Action(self.suggested_outcome)])
        except (KeyError, ValueError):
            return ""
