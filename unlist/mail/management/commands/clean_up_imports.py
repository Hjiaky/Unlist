# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
from django.core.management.base import BaseCommand

from unlist.backup import service as backup_service
from unlist.mail import importer


class Command(BaseCommand):
    help = (
        "Mark imports and scans cut off by a restart as interrupted, and delete their uploaded files and "
        "unfinished backups. "
        "Run only while neither the web server nor the scheduler runs, as the entrypoint does."
    )

    def handle(self, *args, **options):
        importer.clean_up_stale(everything=True)
        backup_service.clean_up_stale(everything=True)
