# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Host and port presets for live connections, from ``data/mail-providers.json``."""

import json
from functools import cache
from pathlib import Path

from django.utils.translation import gettext_lazy as _

DATA_FILE = Path(__file__).resolve().parent / "data" / "mail-providers.json"
# Microsoft account mail domains and servers: they generally need OAuth for IMAP (not supported).
MICROSOFT_DOMAINS = frozenset({"outlook.com", "hotmail.com", "live.com", "msn.com", "outlook.de", "hotmail.de"})
MICROSOFT_HOSTS = ("outlook.office365.com", "smtp-mail.outlook.com", "smtp.office365.com")

# Where to create the app password, per preset key.
APP_PASSWORD = {
    "gmail": _(
        "Turn on 2-Step Verification for the Google Account, then create an app password at "
        "myaccount.google.com/apppasswords. The option is missing for work and school accounts, for accounts "
        "protected only by security keys and with Advanced Protection: use file import (Google Takeout) then."
    ),
    "gmx": _(
        "In the GMX web mail settings, turn on access by POP3 and IMAP. With two-factor authentication on, "
        "create an application-specific password in the security settings."
    ),
    "webde": _(
        "In the WEB.DE web mail settings, turn on access by POP3 and IMAP. With two-factor authentication "
        "on, create an application-specific password in the security settings."
    ),
    "posteo": _("Posteo uses the account password for IMAP and SMTP; it has no separate app passwords."),
    "mailboxorg": _(
        "Use the account password, or, with two-factor authentication on, an application password created in "
        "the mailbox.org settings."
    ),
    "fastmail": _(
        "Create an app password in Fastmail's settings under Privacy & Security, with access to IMAP and SMTP."
    ),
    "icloud": _(
        "Turn on two-factor authentication for the Apple Account, then create an app-specific password at "
        "account.apple.com under Sign-In and Security."
    ),
}


@cache
def presets():
    with open(DATA_FILE, encoding="utf-8") as handle:
        found = json.load(handle)["providers"]
    return {item["key"]: {**item, "app_password": APP_PASSWORD.get(item["key"], "")} for item in found}


def get(key):
    return presets().get(key or "")


def for_address(address):
    """The preset whose domains include the address's domain, or None."""
    domain = (address or "").rpartition("@")[2].lower()
    for provider in presets().values():
        if domain in provider["domains"]:
            return provider
    return None


def looks_like_microsoft(address="", *hosts):
    domain = (address or "").rpartition("@")[2].lower()
    return domain in MICROSOFT_DOMAINS or any((host or "").lower().endswith(MICROSOFT_HOSTS) for host in hosts)
