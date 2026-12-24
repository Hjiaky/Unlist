# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
import sys

from django.core.management.base import BaseCommand

from unlist.mcp.server import Server, serve
from unlist.mcp.tools import Tools


class Command(BaseCommand):
    help = (
        "Let an assistant read Cases and prepare drafts, over the Model Context Protocol. The assistant's program "
        "starts this command itself and talks to it over standard input and output; it cannot approve or send."
    )

    def handle(self, *args, **options):
        stdin, stdout = sys.stdin.buffer, sys.stdout.buffer
        sys.stdout = sys.stderr  # only protocol messages may go to standard output
        try:
            serve(Server(Tools()), stdin, stdout)
        except (BrokenPipeError, KeyboardInterrupt):
            pass  # the assistant's program went away
