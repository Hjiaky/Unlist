# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Opt-in scheduled re-scans of live mailboxes (spec section 5).

Only connections whose ``scheduled_rescans`` the Operator switched on, of Subjects with active
consent, each at most once every 6 hours (counted from the last attempt, so a failing connection
is not retried more often).
A re-scan reads mail; it never sends anything.
"""

import datetime

from django.db.models import Q

from unlist.core.scheduler import job

RESCAN_HOURS = 6
RESCAN_EVERY = datetime.timedelta(hours=RESCAN_HOURS)


def due_connections(now):
    from unlist.mail.models import MailboxConnection
    from unlist.subjects.models import Consent, Mailbox

    return (
        MailboxConnection.objects.filter(scheduled_rescans=True, mailbox__mode=Mailbox.Mode.LIVE)
        .filter(mailbox__subject__in=Consent.objects.filter(withdrawn_at__isnull=True).values("subject"))
        .filter(Q(last_attempt_at__isnull=True) | Q(last_attempt_at__lte=now - RESCAN_EVERY))
        .select_related("mailbox__subject")
        .order_by("last_attempt_at", "pk")
    )


@job
def rescan_live_mailboxes(now):
    from unlist.mail import imap, importer
    from unlist.subjects.consent import ConsentRequired

    importer.clean_up_stale(now)  # a scan cut off by a restart must not block re-scans

    scanned = failed = 0
    for connection in due_connections(now):
        try:
            run = imap.scan_connection(connection, now=now)
        except importer.ImportRunning:
            continue  # it is still due at the next tick
        except ConsentRequired:
            continue  # withdrawn since this job started
        if run.failure:
            failed += 1
        else:
            scanned += 1
    if not scanned and not failed:
        return None
    return f"{scanned} live mailbox(es) re-scanned, {failed} failed"
