# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
from django import forms
from django.utils import timezone
from django.utils.text import format_lazy
from django.utils.translation import gettext_lazy as _

from unlist.cases import lifecycle, replies, services
from unlist.cases.models import Case, validate_recheck_override
from unlist.cases.storage import MAX_UPLOAD_BYTES
from unlist.organizations.models import Organization
from unlist.subjects.models import Subject

ID_WARNING = _(
    "Never upload an ID document (passport, identity card, driving licence) or a message with one attached: "
    "Unlist cannot recognise one and would keep it. If the Subject sends ID, they attach it from their own device."
)


class DateInput(forms.DateInput):
    """The browser's date field. Its value is always ISO, however the browser shows it."""

    input_type = "date"

    def __init__(self, attrs=None):
        super().__init__(attrs, format="%Y-%m-%d")


def _not_in_future(day):
    if day > timezone.localdate():
        raise forms.ValidationError(_("The date cannot be in the future."))
    return day


def _check_size(upload):
    if upload and upload.size > MAX_UPLOAD_BYTES:
        raise forms.ValidationError(
            _("The file is larger than {size} MB.").format(size=MAX_UPLOAD_BYTES // (1024 * 1024))
        )
    return upload


class OpenCaseForm(forms.Form):
    subject = forms.ModelChoiceField(queryset=Subject.objects.all())
    organization = forms.ModelChoiceField(queryset=Organization.objects.filter(obsolete=False), to_field_name="slug")
    direct_removal = forms.BooleanField(
        required=False,
        label=_("Request removal directly"),
        help_text=_("Skip the Access Request and ask for removal straight away. By default Unlist asks first."),
    )


class OutcomeForm(forms.Form):
    outcome = forms.ChoiceField(label=_("What happened"))
    occurred_on = forms.DateField(label=_("On"), widget=DateInput, help_text=_("The day the answer arrived."))
    suppression_confirmed = forms.BooleanField(
        required=False, label=_("The Broker confirmed it keeps a Suppression Record"), help_text=_("For a removal.")
    )
    exception = forms.CharField(
        required=False,
        widget=forms.Textarea(attrs={"rows": 3}),
        label=_("Exception cited"),
        help_text=_("For a refusal: the reason or legal duty the Organization names, in its own words."),
    )
    with_reasons = forms.BooleanField(
        required=False, label=_("The extension notice gives reasons"), help_text=_("For an extension.")
    )
    note = forms.CharField(required=False, widget=forms.Textarea(attrs={"rows": 2}), label=_("Note"))
    file = forms.FileField(
        required=False,
        label=_("The reply (.eml) or another file"),
        help_text=format_lazy("{} {}", _("Kept as evidence."), ID_WARNING),
    )

    def __init__(self, *args, outcomes=(), **kwargs):
        super().__init__(*args, **kwargs)
        labels = [(o.value, lifecycle.OUTCOME_LABELS[o]) for o in outcomes]
        self.fields["outcome"].choices = [("", _("Choose what happened…")), *labels]
        self.fields["occurred_on"].initial = timezone.localdate()

    def clean_occurred_on(self):
        return _not_in_future(self.cleaned_data["occurred_on"])

    def clean_file(self):
        return _check_size(self.cleaned_data.get("file"))


class MarkSentForm(forms.Form):
    sent_on = forms.DateField(label=_("Sent on"), widget=DateInput)

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.fields["sent_on"].initial = timezone.localdate()


class DraftEditForm(forms.Form):
    subject_line = forms.CharField(max_length=500, label=_("Subject line"))
    body = forms.CharField(label=_("Body"), widget=forms.Textarea(attrs={"rows": 24}))


class RecheckForm(forms.Form):
    recheck_override = forms.CharField(
        required=False,
        max_length=10,
        validators=[validate_recheck_override],
        label=_("Re-check for this Case"),
        help_text=_('Days between re-checks, "close" to close instead, or empty for the default.'),
    )


class ReplyUploadForm(forms.Form):
    """An ``.eml`` of the Organization's reply, uploaded on the Case page (import-only mode)."""

    eml = forms.FileField(
        label=_("Upload a reply (.eml)"),
        help_text=format_lazy("{} {}", _("The Organization's email, saved as .eml."), ID_WARNING),
    )

    def clean_eml(self):
        upload = _check_size(self.cleaned_data.get("eml"))
        data = b"".join(upload.chunks())
        message = replies.parse_bytes(data)
        if not (message.get("From") or message.get("Subject")):
            raise forms.ValidationError(_("This does not look like an email (.eml) file."))
        self.raw = data
        return message


class ReplyConfirmForm(forms.Form):
    """The Operator's decision on one reply: the suggested outcome is pre-selected, never applied."""

    outcome = forms.ChoiceField(label=_("What the reply says"))
    occurred_on = forms.DateField(label=_("Arrived on"), widget=DateInput)
    suppression_confirmed = forms.BooleanField(
        required=False, label=_("The Broker confirmed it keeps a Suppression Record"), help_text=_("For a removal.")
    )
    exception = forms.CharField(
        required=False,
        widget=forms.Textarea(attrs={"rows": 2}),
        label=_("Exception cited"),
        help_text=_("For a refusal: the reason or legal duty the Organization names."),
    )
    with_reasons = forms.BooleanField(required=False, label=_("The extension notice gives reasons"))
    note = forms.CharField(required=False, widget=forms.Textarea(attrs={"rows": 2}), label=_("Note"))

    def __init__(self, *args, reply, **kwargs):
        super().__init__(*args, **kwargs)
        outcomes = services.available_outcomes(reply.case) if reply.case else []
        choices = [(o.value, lifecycle.OUTCOME_LABELS[o]) for o in outcomes]
        choices.append((replies.ATTACH_ONLY, _("Keep it on the Case, no outcome (for example an acknowledgement)")))
        self.fields["outcome"].choices = choices
        values = {value for value, label in choices}
        self.fields["outcome"].initial = (
            reply.suggested_outcome if reply.suggested_outcome in values else replies.ATTACH_ONLY
        )
        self.fields["occurred_on"].initial = reply.received_on
        self.fields["exception"].initial = reply.suggested_exception
        self.fields["suppression_confirmed"].initial = bool(reply.suggested_suppression)
        self.fields["with_reasons"].initial = bool(reply.suggested_with_reasons)

    def clean_occurred_on(self):
        return _not_in_future(self.cleaned_data["occurred_on"])

    def outcome_details(self) -> dict:
        data = self.cleaned_data
        details = {"note": data["note"]} if data["note"] else {}
        outcome = data["outcome"]
        if outcome == lifecycle.Action.REMOVED:
            details["suppression_confirmed"] = data["suppression_confirmed"]
        elif outcome == lifecycle.Action.REFUSED:
            details["exception"] = data["exception"]
        elif outcome == lifecycle.Action.EXTENSION_ANNOUNCED:
            details["with_reasons"] = data["with_reasons"]
        return details


class AssignReplyForm(forms.Form):
    case = forms.ModelChoiceField(queryset=Case.objects.none(), label=_("Case"))

    def __init__(self, *args, reply, **kwargs):
        super().__init__(*args, **kwargs)
        self.fields["case"].queryset = Case.objects.filter(subject_id=reply.subject_id).select_related("organization")
        self.fields["case"].label_from_instance = lambda case: f"{case.reference}: {case.organization.name}"


class DetailsChoiceForm(forms.Form):
    """Which of the Subject's identifying details go into the details reply. No file field: ID is never uploaded."""

    details = forms.ModelMultipleChoiceField(
        queryset=None,
        widget=forms.CheckboxSelectMultiple,
        label=_("Details to send"),
        error_messages={"required": _("Choose at least one detail to send.")},
    )

    def __init__(self, *args, case, **kwargs):
        super().__init__(*args, **kwargs)
        self.covers_all_data = services.demands(case)[0] == lifecycle.ASKED_CLARIFICATION
        lang = services.details_language(case)
        field = self.fields["details"]
        field.queryset = case.subject.details.all()
        field.label_from_instance = lambda detail: services.detail_line(detail, lang)
        field.initial = [detail.pk for detail in services.suggested_details(case)]
        field.required = not self.covers_all_data


class SendIdForm(forms.Form):
    """The Subject's decision to send ID themselves. No file field: the document never reaches Unlist."""

    decided = forms.BooleanField(
        label=_("The Subject decided to send a copy of their ID and will attach it from their own device"),
        error_messages={"required": _("Tick the box to confirm the Subject's decision.")},
    )


class PortalForm(forms.Form):
    url = forms.CharField(
        max_length=1000, label=_("Portal or web form link"), help_text=_("Where the Organization wants the request.")
    )


class AuthorityLetterForm(forms.Form):
    operator_name = forms.CharField(
        max_length=200, label=_("Operator's name"), help_text=_("The person the letter authorises (you).")
    )
