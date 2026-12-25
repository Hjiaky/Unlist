# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Remember which law each letter invoked, so that later list changes cannot switch it."""

from django.db import migrations, models


def read_from_the_letters(apps, schema_editor):
    Draft, CaseEvent = apps.get_model("cases", "Draft"), apps.get_model("cases", "CaseEvent")
    laws = {}
    for draft in Draft.objects.filter(jurisdiction="").order_by("id").iterator():
        # Only the requests always name their law; a follow-up is made under that of its request.
        if draft.kind in ("access_request", "removal_request") or draft.case_id not in laws:
            text = f"{draft.subject_line}\n{draft.body}"
            laws[draft.case_id] = "UK" if "UK GDPR" in text or "UK General Data" in text else "EU"
        draft.jurisdiction = laws[draft.case_id]
        draft.save(update_fields=["jurisdiction"])
        for event in CaseEvent.objects.filter(case_id=draft.case_id, kind="sent"):
            if event.details.get("draft") == draft.pk and "jurisdiction" not in event.details:
                event.details["jurisdiction"] = draft.jurisdiction
                event.save(update_fields=["details"])


class Migration(migrations.Migration):
    dependencies = [("cases", "0005_plainer_labels")]
    operations = [
        migrations.AddField(
            model_name="draft",
            name="jurisdiction",
            field=models.CharField(blank=True, help_text="The law it invokes: EU or UK GDPR.", max_length=2),
            preserve_default=False,
        ),
        migrations.RunPython(read_from_the_letters, migrations.RunPython.noop),
    ]
