# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
from django.contrib.auth.decorators import login_required
from django.http import FileResponse
from django.shortcuts import render
from django.views.decorators.http import require_GET, require_POST

from unlist.backup import service


@login_required
@require_GET
def overview(request):
    return render(request, "backup/overview.html", {"last_backup": service.last_backup()})


@login_required
@require_POST
def download(request):
    """Create a fresh archive and stream it. No copy stays on the server."""
    with service.temporary_backup() as archive:
        # The open file stays readable after the block removes it; closing the response frees the space.
        response = FileResponse(
            open(archive, "rb"), as_attachment=True, filename=archive.name, content_type="application/gzip"
        )
    response["Cache-Control"] = "no-store"
    return response
