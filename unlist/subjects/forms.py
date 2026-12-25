# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
import unicodedata

from django import forms
from django.utils import timezone
from django.utils.translation import gettext_lazy as _
from django.utils.translation import pgettext_lazy

from unlist.subjects.countries import COUNTRIES
from unlist.subjects.models import Consent, IdentifyingDetail, Mailbox, Subject


def _countries():
    """The countries by name in the reader's language, with accents where people look for them (Ägypten, Åland)."""

    def plain(name):
        return "".join(c for c in unicodedata.normalize("NFKD", name) if not unicodedata.combining(c)).casefold()

    named = sorted(((code, str(name)) for code, name in COUNTRIES), key=lambda country: plain(country[1]))
    return [("", _("Choose a country")), *named]


class SubjectForm(forms.ModelForm):
    country = forms.ChoiceField(label=_("Country"), choices=_countries)
    email = forms.EmailField(label=_("Email address"))

    class Meta:
        model = Subject
        fields = ["name", "country", "year_of_birth", "parental_responsibility"]
        labels = {
            "name": _("Name"),
            "year_of_birth": _("Year of birth (optional)"),
            "parental_responsibility": _("Parental responsibility"),
        }

    field_order = ["name", "country", "email", "year_of_birth", "parental_responsibility"]

    def clean_year_of_birth(self):
        year = self.cleaned_data["year_of_birth"]
        if year is not None and not 1900 <= year <= timezone.localdate().year:
            raise forms.ValidationError(_("Enter a plausible year of birth."))
        return year

    def save(self, commit=True):
        subject = super().save(commit)
        if commit:
            Mailbox.objects.create(subject=subject, email=self.cleaned_data["email"])
        return subject


class MailboxForm(forms.ModelForm):
    class Meta:
        model = Mailbox
        fields = ["email"]
        labels = {"email": _("Email address")}

    def __init__(self, *args, subject, **kwargs):
        super().__init__(*args, **kwargs)
        self.subject = subject

    def clean_email(self):
        email = self.cleaned_data["email"]
        if self.subject.mailboxes.filter(email__iexact=email).exists():
            raise forms.ValidationError(_("This address is already listed."))
        return email

    def save(self, commit=True):
        self.instance.subject = self.subject
        return super().save(commit)


class IdentifyingDetailForm(forms.ModelForm):
    class Meta:
        model = IdentifyingDetail
        fields = ["kind", "value", "organization_label"]
        labels = {
            "kind": _("Kind"),
            "value": pgettext_lazy("detail", "Value"),
            "organization_label": _("Organization (optional)"),
        }

    def __init__(self, *args, subject, **kwargs):
        super().__init__(*args, **kwargs)
        self.subject = subject

    def save(self, commit=True):
        self.instance.subject = self.subject
        return super().save(commit)


class ConsentForm(forms.Form):
    given_by = forms.ChoiceField(label=_("Who agreed"), choices=Consent.GivenBy.choices)
    confirm = forms.BooleanField(
        label=_("I confirm that this person agreed to the scope above."),
        error_messages={"required": _("Confirm that consent was given.")},
    )

    def __init__(self, *args, subject, **kwargs):
        super().__init__(*args, **kwargs)
        self.subject = subject
        who = Consent.GivenBy.PARENT if subject.is_child else Consent.GivenBy.SUBJECT
        self.fields["given_by"].choices = [(who.value, who.label)]
        name = subject.parental_responsibility if subject.is_child else subject.name
        label = _("{name} knows this and agrees").format(name=name) if name else _("A parent knows this and agrees")
        self.fields["confirm"].label = label
