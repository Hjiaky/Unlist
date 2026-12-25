# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""What the mail app plugs into other apps' hooks. Registered from ``MailConfig.ready()``."""

import sqlite3

from unlist.backup import hooks as backup_hooks
from unlist.backup import service as backup_service
from unlist.cases import sending
from unlist.mail import smtp
from unlist.organizations import hooks as organization_hooks
from unlist.subjects import consent, deletion


def connection_passwords():
    """``backup.hooks.stored_secrets``: every stored (encrypted) mailbox app password.

    Reads the database file in the data directory directly (read-only), so a restore checks
    exactly what it restored, whatever database the running process has open.
    """
    database = backup_service.database_path()
    if not database.is_file():
        return []
    connection = sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)
    try:
        rows = connection.execute(
            "SELECT password_encrypted FROM mail_mailboxconnection WHERE password_encrypted != ''"
        ).fetchall()
    except sqlite3.OperationalError:
        return []  # no connections table (yet)
    finally:
        connection.close()
    return [token for (token,) in rows]


def stop_scheduled_rescans(subject, withdrawn_consent) -> None:
    """``subjects.consent.on_withdrawn``: no mailbox of the Subject is scanned on its own any more."""
    from unlist.mail.models import MailboxConnection

    MailboxConnection.objects.filter(mailbox__subject=subject).update(scheduled_rescans=False)


def organizations_in_use():
    """``organizations.hooks.in_use``: Organizations found in a Subject's mail, or assigned to a sender."""
    from unlist.mail.models import Discovery, UnassignedSender

    yield from Discovery.objects.values_list("organization_id", flat=True)
    yield from UnassignedSender.objects.exclude(organization=None).values_list("organization_id", flat=True)


def move_discoveries(old, new) -> None:
    """``organizations.hooks.moved``: discoveries and sender assignments follow the Organization.

    Where the Subject has a discovery at both, they become one: the counts add up, and the
    decision taken at either stays (pursued before ignored before new).
    """
    from unlist.mail.importer import add_to_discovery, tally_of
    from unlist.mail.models import Discovery, UnassignedSender

    decided = (Discovery.Status.PURSUED, Discovery.Status.IGNORED, Discovery.Status.NEW)
    for discovery in Discovery.objects.filter(organization=old).select_related("subject"):
        merged = add_to_discovery(discovery.subject, new, tally_of(discovery))
        merged.status = min(discovery.status, merged.status, key=decided.index)
        merged.save(update_fields=["status", "updated_at"])
        discovery.delete()
    UnassignedSender.objects.filter(organization=old).update(organization=new)


def forget_stubs(subject):
    """``subjects.deletion.before_delete``: Organizations known only from this Subject's mail go with it."""
    from unlist.organizations.services import remove_unused_stubs

    def after():
        remove_unused_stubs()
        return []

    return after


def register() -> None:
    for registry, hook in (
        (backup_hooks.stored_secrets, connection_passwords),
        (sending.live_senders, smtp.send_draft),
        (consent.on_withdrawn, stop_scheduled_rescans),
        (deletion.before_delete, forget_stubs),
        (organization_hooks.in_use, organizations_in_use),
        (organization_hooks.moved, move_discoveries),
    ):
        if hook not in registry:
            registry.append(hook)
