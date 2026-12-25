# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
import datetime
import json
import re

from django.contrib import messages
from django.contrib.auth.decorators import login_required
from django.core.paginator import Paginator
from django.db.models import Q
from django.http import HttpResponse
from django.shortcuts import get_object_or_404, redirect, render
from django.utils.translation import gettext, gettext_noop
from django.utils.translation import gettext as _
from django.views.decorators.http import require_POST

from unlist.core import texts
from unlist.organizations import loading, services
from unlist.organizations.forms import AddListForm, OverrideForm
from unlist.organizations.merge import DOMAINS, FIELDS, LOCAL
from unlist.organizations.models import Domain, LocalOverride, Organization, OrganizationList, PendingContactChange

PAGE_SIZE = 50
KEPT = re.compile(r"kept after a list update on (\d{4}-\d{2}-\d{2})")
MOVED = re.compile(r"moved from (\S+)")


def _note(note):
    """An override's note for this reader: Unlist's own are stored in English, the Operator's stay."""
    if match := KEPT.fullmatch(note):
        day = texts.show(datetime.date.fromisoformat(match[1]), "day")
        return gettext(gettext_noop("kept after a list update on {date}")).format(date=day)
    if match := MOVED.fullmatch(note):
        return _("moved from {slug}").format(slug=match[1])
    return gettext(note) if note else ""


def _source(source):
    """Where a field comes from: list names stay, "local override" is said in the reader's language."""
    return source.replace(LOCAL, gettext(LOCAL))


def _display(value):
    if value is None or value == "" or value == []:
        return ""
    if isinstance(value, bool):
        return _("yes") if value else _("no")
    if isinstance(value, list) and all(isinstance(v, str) for v in value):
        return ", ".join(value)
    if isinstance(value, list) and all(isinstance(v, dict) and "desc" in v for v in value):  # required-elements
        optional = _(" (optional)")
        return ", ".join(f"{v['desc']}{optional if v.get('optional') else ''}" for v in value)
    if isinstance(value, (list, dict)):
        return json.dumps(value, ensure_ascii=False)
    return str(value)


@login_required
def organization_list(request):
    query = request.GET.get("q", "").strip()
    organizations = Organization.objects.filter(obsolete=False)
    if query:
        organizations = organizations.filter(
            Q(name__icontains=query)
            | Q(slug__icontains=query)
            | Q(pk__in=Domain.objects.filter(domain__icontains=query.lower()).values("organization_id"))
        )
    page = Paginator(organizations, PAGE_SIZE).get_page(request.GET.get("page"))
    pending = PendingContactChange.objects.count()
    return render(request, "organizations/list.html", {"page": page, "query": query, "pending": pending})


@login_required
def organization_detail(request, slug):
    organization = get_object_or_404(Organization, slug=slug)
    if organization.obsolete and organization.redirect_to:
        moved = _("{name} ({slug}) is obsolete; showing the record it moved to.")
        messages.info(request, moved.format(name=organization.name, slug=slug))
        return redirect("organizations:detail", slug=organization.redirect_to)
    rows = []
    for name, (attribute, _kind) in FIELDS.items():
        conflicts = organization.conflicts.get(name, [])
        rows.append(
            {
                "field": name,
                "value": _display(getattr(organization, attribute)),
                "source": _source(organization.field_sources.get(name, "")),
                "conflicts": [(list_name, _display(value)) for list_name, value in conflicts],
            }
        )
    rows.insert(
        1,
        {
            "field": DOMAINS,
            "value": _display(organization.domains),
            "source": _source(organization.field_sources.get(DOMAINS, "")),
            "conflicts": [],
        },
    )
    domain_conflicts = (
        Domain.objects.filter(domain__in=organization.domains)
        .exclude(organization=organization)
        .select_related("organization")
        .order_by("domain")
    )
    overrides = LocalOverride.objects.filter(organization_slug=organization.slug)
    for override in overrides:
        override.shown_note = _note(override.note)
    form = OverrideForm()
    return render(
        request,
        "organizations/detail.html",
        {
            "organization": organization,
            "rows": rows,
            "domain_conflicts": domain_conflicts,
            "overrides": overrides,
            "form": form,
            "pending": PendingContactChange.objects.filter(organization=organization).first(),
            "cases": organization.cases.count(),
        },
    )


@login_required
@require_POST
def add_override(request, slug):
    organization = get_object_or_404(Organization, slug=slug)
    form = OverrideForm(request.POST)
    if organization.obsolete:
        gone = _("{name} no longer exists, so there is nothing to change.")
        messages.error(request, gone.format(name=organization.name))
        return redirect("organizations:detail", slug=organization.slug)
    if form.is_valid():
        services.set_override(
            organization.slug, form.cleaned_data["field"], form.cleaned_data["parsed"], form.cleaned_data["note"]
        )
        organization = Organization.objects.filter(slug=slug).first() or organization
        if form.cleaned_data["field"] == "email" and form.cleaned_data["parsed"]:
            if organization.writes_to[0] != "email":  # entering an address means: write there
                services.set_override(slug, "suggested-transport-medium", "email")
            saved = _("Saved. Unlist writes to {name} at {address}.")
            messages.success(request, saved.format(name=organization.name, address=form.cleaned_data["parsed"]))
        else:
            saved = _("Local override for {field} saved.")
            messages.success(request, saved.format(field=form.cleaned_data["field"]))
    else:
        for errors in form.errors.values():
            for error in errors:
                messages.error(request, error)
    return redirect("organizations:detail", slug=organization.slug)


@login_required
@require_POST
def delete_override(request, slug, pk):
    override = get_object_or_404(LocalOverride, pk=pk, organization_slug=slug)
    services.delete_override(override)
    messages.success(request, _("Local override for {field} removed.").format(field=override.field))
    return redirect("organizations:detail", slug=slug)


@login_required
def export_contribution(request, slug):
    organization = get_object_or_404(Organization, slug=slug)
    record = services.contribution(organization)
    response = HttpResponse(
        json.dumps(record, ensure_ascii=False, indent=2) + "\n", content_type="application/json; charset=utf-8"
    )
    response["Content-Disposition"] = f'attachment; filename="{organization.slug}.json"'
    return response


@login_required
def lists(request):
    return render(
        request,
        "organizations/lists.html",
        {"lists": OrganizationList.objects.order_by("position", "id"), "form": AddListForm()},
    )


@login_required
@require_POST
def add_list(request):
    form = AddListForm(request.POST)
    if not form.is_valid():
        for errors in form.errors.values():
            for error in errors:
                messages.error(request, error)
        return redirect("organizations:lists")
    if OrganizationList.objects.filter(url=form.cleaned_data["url"]).exists():
        messages.error(request, _("That list is already subscribed."))
        return redirect("organizations:lists")
    organization_list = services.add_list(form.cleaned_data["url"])
    if organization_list.last_error:
        failed = _("Added, but it could not be loaded: {error}")
        messages.error(request, failed.format(error=organization_list.last_error))
    else:
        messages.success(request, _("Added {name}.").format(name=organization_list.name))
    return redirect("organizations:lists")


@login_required
@require_POST
def remove_list(request, pk):
    organization_list = get_object_or_404(OrganizationList, pk=pk, bundled=False)
    services.remove_list(organization_list)
    messages.success(request, _("Removed {name}.").format(name=organization_list.name))
    return redirect("organizations:lists")


@login_required
@require_POST
def move_list(request, pk):
    organization_list = get_object_or_404(OrganizationList, pk=pk)
    services.move_list(organization_list, "up" if request.POST.get("direction") == "up" else "down")
    return redirect("organizations:lists")


@login_required
@require_POST
def toggle_list(request, pk):
    organization_list = get_object_or_404(OrganizationList, pk=pk)
    services.set_list_enabled(organization_list, not organization_list.enabled)
    return redirect("organizations:lists")


@login_required
@require_POST
def update_lists(request):
    results = loading.update_lists()
    failed = [pk for pk, ok in results.items() if not ok]
    if not results:
        nothing = _("No subscribed lists to update. Bundled lists change only with a new Unlist release.")
        messages.info(request, nothing)
    elif failed:
        kept = _("{failed} of {total} lists could not be updated; their previous version is kept.")
        messages.error(request, kept.format(failed=len(failed), total=len(results)))
    else:
        messages.success(request, _("Updated {n} lists.").format(n=len(results)))
    return redirect("organizations:lists")


@login_required
def pending_changes(request):
    changes = PendingContactChange.objects.select_related("organization")
    return render(request, "organizations/pending.html", {"changes": changes})


@login_required
@require_POST
def decide_change(request, pk):
    change = get_object_or_404(PendingContactChange, pk=pk)
    name = change.organization.name
    if request.POST.get("decision") == "accept":
        services.accept_contact_change(change)
        messages.success(request, _("New contact for {name} accepted.").format(name=name))
    else:
        services.reject_contact_change(change)
        messages.success(request, _("Kept the old contact for {name} as a local override.").format(name=name))
    return redirect("organizations:pending")
