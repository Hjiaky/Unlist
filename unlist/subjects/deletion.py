# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Deleting a Subject erases everything about them that Unlist holds, apart from backups.

Backup archives hold the whole household, so they are deleted only when the Operator asks
(`unlist.backup.service.archives_since` lists the ones that contain the Subject).
"""

import logging
import os
from pathlib import Path

from django.db import connection, transaction
from django.utils.translation import gettext as _

log = logging.getLogger("unlist.subjects")

# Callables `f(subject)` run before the delete, for apps that keep files. A hook does not remove
# files itself (the delete may still fail): it may return a function that does so once the rows
# are gone, and which returns one plain sentence per problem.
before_delete = []


def delete_subject(subject) -> list[str]:
    """Erase the Subject. Returns one plain sentence per thing that could not be erased."""
    pk, name = subject.pk, subject.name
    with transaction.atomic():
        after = [step for hook in list(before_delete) if callable(step := hook(subject))]
        subject.delete()  # every FK to Subject is CASCADE; a running import stops at its next progress save
    problems = []
    for step in [lambda: remove_import_files(pk), *after]:
        try:
            problems.extend(step())
        except Exception as error:  # one failed step must not keep the others from erasing
            log.exception("A clean-up step failed after deleting Subject %s", pk)
            text = _("Some files about {name} could not be removed: {error}")
            problems.append(text.format(name=name, error=error))
    problems.extend(_empty_write_ahead_log())
    return problems


def _empty_write_ahead_log() -> list[str]:
    """SQLite's -wal file still holds the rows as they were; copy it into the database and empty it."""
    if connection.in_atomic_block:
        return []  # not possible inside a transaction (tests)
    with connection.cursor() as cursor:
        busy = cursor.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()[0]
    if busy:
        return [_("Unlist was busy, so traces may stay in unlist.sqlite3-wal until Unlist is restarted.")]
    return []


# --- Uploaded mail waiting to be scanned ----------------------------------------------------


def claim_import_file(subject, path) -> Path:
    """Name a stored upload after its Subject, so that deleting the Subject finds it. Returns the new path."""
    path = Path(path)
    return path.rename(path.with_name(f"{subject.pk}-{path.name}"))


def remove_import_files(subject_pk) -> list[str]:
    """Empty and remove a Subject's uploaded mail. Emptied first, so an import still reading it ends at once."""
    from unlist.mail.importer import import_dir

    problems = []
    for path in import_dir().glob(f"{int(subject_pk)}-*"):
        try:
            os.truncate(path, 0)
            path.unlink()
        except FileNotFoundError:
            continue  # the import just finished and removed it
        except OSError as error:
            text = _("Uploaded mail could not be removed. Delete {path} by hand ({error}).")
            problems.append(text.format(path=path, error=error.strerror))
    return problems
