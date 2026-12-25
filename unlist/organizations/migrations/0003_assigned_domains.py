# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Sender assignments used to freeze an Organization's domains; now they only add to them."""

from django.db import migrations


def add_instead_of_replace(apps, schema_editor):
    LocalOverride = apps.get_model("organizations", "LocalOverride")
    for row in LocalOverride.objects.filter(field="domains", note__endswith="assigned from mail discovery"):
        extra = LocalOverride.objects.filter(organization_slug=row.organization_slug, field="extra-domains").first()
        if extra is None:
            row.field = "extra-domains"
            row.save(update_fields=["field"])
        else:
            extra.value = sorted({*(extra.value or []), *(row.value or [])})
            extra.save(update_fields=["value"])
            row.delete()


class Migration(migrations.Migration):
    dependencies = [("organizations", "0002_extra_domains")]
    operations = [migrations.RunPython(add_instead_of_replace, migrations.RunPython.noop)]
