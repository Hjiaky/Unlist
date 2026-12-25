# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""What the Cases app plugs into other apps' hooks. Registered from ``CasesConfig.ready()``."""

from django.utils.translation import gettext_noop

from unlist.backup import hooks as backup_hooks
from unlist.cases import storage
from unlist.organizations import hooks as organization_hooks
from unlist.subjects import consent, deletion

CONSENT_WITHDRAWN = gettext_noop("consent withdrawn")


def organization_has_case(slug: str) -> bool:
    """``organizations.hooks.has_case``: True when any Case refers to the Organization with this slug."""
    from unlist.cases.models import Case

    return Case.objects.filter(organization__slug=slug).exists()


def organizations_in_use():
    """``organizations.hooks.in_use``: every Organization a Case refers to."""
    from unlist.cases.models import Case

    return Case.objects.values_list("organization_id", flat=True)


def move_cases(old, new) -> None:
    """``organizations.hooks.moved``: Cases follow the Organization, with their history and deadlines.

    A Case keeps its events, cached deadline and drafts as they are; a dated note says where it
    went. A Subject has at most one Case per Organization, so where they already have one at
    ``new`` both stay, and a note on each (written once) names the other.
    """
    from unlist.cases import services
    from unlist.cases.models import Case, CaseEvent

    def note(case, text):
        noted = case.events.filter(kind=CaseEvent.Kind.NOTE, details__moved_to=new.slug, details__moved_from=old.slug)
        if not noted.exists():
            services.add_note(case, text, details={"moved_from": old.slug, "moved_to": new.slug})

    renamed = "" if old.name == new.name else f", formerly {old.name}"
    for case in Case.objects.filter(organization=old).select_related("subject"):
        other = Case.objects.filter(subject=case.subject, organization=new).first()
        if other is not None:
            text = f"The Organization Lists say that {old.name} ({old.slug}) moved to {new.name} ({new.slug})."
            note(case, f"{text} This Case stays here, because {case.subject} already has Case {other.reference} there.")
            note(other, f"{text} Case {case.reference} there stays separate.")
            continue
        case.organization = new
        case.save(update_fields=["organization", "updated_at"])
        note(
            case,
            f"The Organization Lists now have this Organization as {new.name} ({new.slug}){renamed}. The Case moved "
            "with its history and deadline. A new draft goes to the contact listed there.",
        )


def stop_cases_on_withdrawal(subject, withdrawn_consent) -> None:
    """``subjects.consent.on_withdrawn``: close every Case of the Subject that is not closed yet.

    Resting Cases close too: a re-check would act in the Subject's name. Pending drafts are discarded.
    """
    from unlist.cases import services
    from unlist.cases.lifecycle import State

    for case in subject.cases.exclude(state=State.CLOSED):
        services.stop(case, reason=CONSENT_WITHDRAWN)


def register() -> None:
    from unlist.cases import complaints, services

    for registry, hook in (
        (services.complaint_drafters, complaints.on_complaint_drafted),
        (organization_hooks.has_case, organization_has_case),
        (organization_hooks.in_use, organizations_in_use),
        (organization_hooks.moved, move_cases),
        (consent.on_withdrawn, stop_cases_on_withdrawal),
        (deletion.before_delete, storage.delete_subject_attachments),
        (backup_hooks.integrity_checks, storage.integrity_check),
    ):
        if hook not in registry:
            registry.append(hook)
