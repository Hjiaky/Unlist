# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""What goes into a draft: jurisdiction, language, recipient and the identifying details.

Pure functions over plain values or duck-typed objects (an Organization, IdentifyingDetails),
so they can be tested without the database.
"""

import re
from datetime import date

from unlist.cases.deadlines import Jurisdiction

FALLBACK_LANGUAGE = "en"
# Spec section 6, research: the grounds for a service no longer used. Overridable per draft.
DEFAULT_ERASURE_GROUNDS = ("no_longer_necessary", "consent_withdrawn", "objection")
# A Broker usually got the data elsewhere: the Subject never was its customer.
BROKER_ERASURE_GROUNDS = ("objection", "unlawful", "consent_withdrawn")
# Supervisory Authority slugs (supervisory-authorities.json) that apply the UK GDPR.
UK_SUPERVISORY_AUTHORITIES = frozenset({"gbico"})
_UK_COUNTRIES = frozenset({"GB", "UK"})

_MONTHS = {
    "en": (
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ),
    "de": (
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ),
}

# Which list entries without a request language are written to in German, and by whom. A Subject
# elsewhere would be asked to send a letter they may not be able to read.
GERMAN_SPEAKING_ORGANIZATIONS = frozenset({"DE", "AT", "LI"})
GERMAN_SPEAKING_SUBJECTS = frozenset({"DE", "AT", "LI", "CH", "LU"})

# The EU, the EEA (IS, LI, NO) and the UK.
GDPR_COUNTRIES = frozenset(
    "AT BE BG CY CZ DE DK EE ES FI FR GR HR HU IE IT LT LU LV MT NL PL PT RO SE SI SK IS LI NO GB UK".split()
)

# How the last line of a postal address names a country (English, and the local names in the lists).
_COUNTRY_NAMES = {
    name.casefold(): code
    for code, names in {
        "AT": ("Austria", "Österreich"),
        "BE": ("Belgium", "België", "Belgique", "Belgien"),
        "BG": ("Bulgaria",),
        "CH": ("Switzerland", "Schweiz", "Suisse", "Svizzera"),
        "CY": ("Cyprus",),
        "CZ": ("Czech Republic", "Czechia"),
        "DE": ("Germany", "Deutschland"),
        "DK": ("Denmark", "Danmark"),
        "EE": ("Estonia",),
        "ES": ("Spain", "España"),
        "FI": ("Finland", "Suomi"),
        "FR": ("France",),
        "GB": ("United Kingdom", "UK", "Great Britain", "England", "Scotland", "Wales", "Northern Ireland"),
        "GR": ("Greece",),
        "HR": ("Croatia",),
        "HU": ("Hungary",),
        "IE": ("Ireland",),
        "IS": ("Iceland",),
        "IT": ("Italy", "Italia"),
        "LI": ("Liechtenstein",),
        "LT": ("Lithuania",),
        "LU": ("Luxembourg", "Luxemburg"),
        "LV": ("Latvia",),
        "MT": ("Malta",),
        "NL": ("Netherlands", "The Netherlands", "Nederland"),
        "NO": ("Norway", "Norge"),
        "PL": ("Poland", "Polska"),
        "PT": ("Portugal",),
        "RO": ("Romania",),
        "SE": ("Sweden", "Sverige"),
        "SI": ("Slovenia",),
        "SK": ("Slovakia",),
        "US": ("United States of America", "United States", "USA"),
    }.items()
    for name in names
}

# IdentifyingDetail kind -> label per language, for the "Other details you may need" lines.
DETAIL_LABELS = {
    "customer_number": {"en": "Customer number", "de": "Kundennummer"},
    "previous_address": {"en": "Previous address", "de": "Frühere Anschrift"},
    "date_of_birth": {"en": "Date of birth", "de": "Geburtsdatum"},
}

# Words in a required field's description (several languages, as the lists hold them).
_CUSTOMER_NUMBER_WORDS = re.compile(
    r"kunde|customer|client|account.?(number|no|id)|kontonummer|mitglied|member|vertrag|contract|"
    r"numéro de client|cliente|klant",
    re.IGNORECASE,
)
_PREVIOUS_ADDRESS_WORDS = re.compile(
    r"previous|former|earlier|\bold\b|vorherig|früher|frueher|voranschrift|vorige|\balte|ancienne|anterior",
    re.IGNORECASE,
)


def countries(organization) -> list[str]:
    """The Organization's relevant countries in upper case, without "all"."""
    return [code.upper() for code in (organization.relevant_countries or []) if code and code.lower() != "all"]


def address_country(organization) -> str | None:
    """The country named on the last line of the postal address, if Unlist knows the name."""
    lines = [line.strip() for line in (organization.address or "").splitlines() if line.strip()]
    return _COUNTRY_NAMES.get(lines[-1].casefold()) if lines else None


def lives_in(subject, codes) -> bool:
    return (subject.country or "").strip().upper() in codes


def jurisdiction_for(organization, subject) -> Jurisdiction:
    """The law a request invokes: the UK GDPR or the EU GDPR.

    The Organization's Supervisory Authority decides if it is known, else its relevant countries:
    only the UK means UK. Most list entries name no authority, so for a Subject living in the UK
    an Organization that is relevant in the UK, or everywhere, is asked under UK law too.
    """
    authority = (organization.supervisory_authority or "").lower()
    if authority:
        return Jurisdiction.UK if authority in UK_SUPERVISORY_AUTHORITIES else Jurisdiction.EU
    found = set(countries(organization))
    if found and found <= _UK_COUNTRIES:
        return Jurisdiction.UK
    if lives_in(subject, _UK_COUNTRIES) and (not found or found & _UK_COUNTRIES):
        return Jurisdiction.UK
    return Jurisdiction.EU


def country_for(organization) -> str | None:
    """Where the Organization sits, for public holidays: its address, else its first relevant country."""
    found = countries(organization)
    return address_country(organization) or (found[0] if found else None)


def request_language(organization, subject) -> str:
    """The language to write in: the one the list names, else German between German speakers, else English."""
    named = (organization.request_language or "").strip().lower()
    if named:
        return named
    if lives_in(subject, GERMAN_SPEAKING_SUBJECTS) and country_for(organization) in GERMAN_SPEAKING_ORGANIZATIONS:
        return "de"
    return FALLBACK_LANGUAGE


def outside_gdpr(subject) -> bool:
    """True for a Subject living outside the EU, the EEA and the UK."""
    country = (subject.country or "").strip().upper()
    return bool(country) and country not in GDPR_COUNTRIES


def swiss_only(organization, subject) -> bool:
    """A Subject outside the GDPR's countries at an Organization relevant only in Switzerland.

    Swiss law applies there, and Unlist has no letters for it.
    """
    return outside_gdpr(subject) and countries(organization) == ["CH"]


def default_erasure_grounds(organization) -> tuple[str, ...]:
    return BROKER_ERASURE_GROUNDS if organization.broker else DEFAULT_ERASURE_GROUNDS


def format_date(day: date | None, lang: str) -> str:
    """A date as the templates expect it: ``2 October 2026`` or ``2. Oktober 2026``."""
    if day is None:
        return ""
    if lang == "de":
        return f"{day.day}. {_MONTHS['de'][day.month - 1]} {day.year}"
    return f"{day.day} {_MONTHS['en'][day.month - 1]} {day.year}"


def choose_channel(organization) -> tuple[str, str]:
    """(channel, recipient): the preferred channel if its contact is known, else email, web form, letter."""
    contacts = {"email": organization.email, "webform": organization.webform, "letter": organization.address}
    preferred = organization.preferred_channel
    if preferred in contacts and contacts[preferred]:
        return preferred, contacts[preferred].strip()
    for channel in ("email", "webform", "letter"):
        if contacts[channel]:
            return channel, contacts[channel].strip()
    return "", ""


def _organization_names(organization) -> set[str]:
    names = {organization.name, organization.slug, *(organization.runs or []), *(organization.domains or [])}
    return {name.strip().lower() for name in names if name and name.strip()}


def asked_detail_kinds(required_elements) -> list[str]:
    """Which IdentifyingDetail kinds the Organization's required identification fields ask for.

    Name and email are always in the request already. A plain "address" asks for the current
    address, which Unlist does not store, so only an address field that says "previous" (or
    similar) matches previous addresses. Free-text fields match customer numbers by their words.
    """
    kinds: list[str] = []
    for element in required_elements or []:
        if not isinstance(element, dict):
            continue
        kind_of_field = element.get("type", "")
        desc = element.get("desc", "") or ""
        if kind_of_field == "birthdate":
            found = "date_of_birth"
        elif kind_of_field == "address" and _PREVIOUS_ADDRESS_WORDS.search(desc):
            found = "previous_address"
        elif kind_of_field in ("input", "textarea") and _CUSTOMER_NUMBER_WORDS.search(desc):
            found = "customer_number"
        else:
            continue
        if found not in kinds:
            kinds.append(found)
    return kinds


def identifying_lines(organization, details, lang: str) -> list[str]:
    """``identifying_details`` for a request: only what the Organization asks for, nothing else.

    Customer numbers are per Organization: only those whose label names this Organization (its
    name, slug, a brand or a domain) are used. Dates of birth and previous addresses belong to the
    Subject and are used whenever asked for.
    """
    asked = asked_detail_kinds(organization.required_elements)
    names = _organization_names(organization)
    lines = []
    for kind in asked:
        label = DETAIL_LABELS[kind].get(lang, DETAIL_LABELS[kind][FALLBACK_LANGUAGE])
        for detail in details:
            if detail.kind != kind:
                continue
            if kind == "customer_number" and (detail.organization_label or "").strip().lower() not in names:
                continue
            lines.append(f"{label}: {detail.value}")
    return lines
