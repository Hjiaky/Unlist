# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
from urllib.parse import urlencode

from django.contrib import messages
from django.contrib.auth.decorators import login_required
from django.shortcuts import get_object_or_404, redirect, render
from django.urls import reverse
from django.utils.translation import gettext as _
from django.utils.translation import gettext_lazy, pgettext, pgettext_lazy
from django.views.decorators.http import require_POST

from unlist.backup import service as backup_service
from unlist.core import household
from unlist.subjects.consent import CONSENT_SCOPE, record_consent, withdraw_consent
from unlist.subjects.deletion import delete_subject
from unlist.subjects.forms import ConsentForm, IdentifyingDetailForm, MailboxForm, SubjectForm
from unlist.subjects.models import Subject

# The Subject page's tabs: label, and which board columns each shows (None: all).
TABS = {
    "all": (pgettext_lazy("Cases", "All"), None),
    "needs": (gettext_lazy("Needs you"), {"you"}),
    "open": (pgettext_lazy("Cases", "Open"), {"found", "you", "subject", "waiting"}),
    "done": (pgettext_lazy("Cases", "Done"), {"done"}),
}


@login_required
def subject_list(request):
    return render(request, "subjects/list.html", {"subjects": Subject.objects.all()})


@login_required
def subject_add(request):
    form = SubjectForm(request.POST or None)
    if request.method == "POST" and form.is_valid():
        subject = form.save()
        # Next step of the first run (spec section 13): consent, then mail.
        return redirect("subjects:consent", pk=subject.pk)
    return render(request, "subjects/add.html", {"form": form, "first": not Subject.objects.exists()})


def _query(**params) -> str:
    return "?" + urlencode(params)


@login_required
def subject_detail(request, pk):
    """The Subject's hub: their mail, five counts, and their Cases as a table or a board."""
    from unlist.cases.models import Case
    from unlist.mail.models import Discovery, UnassignedSender

    subject = get_object_or_404(Subject, pk=pk)
    view, remember = household.chosen_view(request)
    tab = request.GET.get("tab", "all")
    if tab not in TABS:
        tab = "all"

    cases = Case.objects.filter(subject=subject).select_related("organization").order_by("organization__name")
    drafts = household.drafts_awaiting(subject)
    rows = household.case_rows(cases, household.reply_case_ids(subject), drafts)
    columns = TABS[tab][1]
    shown = [row for row in rows if columns is None or row["column"] in columns]
    found = household.new_discoveries(subject) if columns is None or "found" in columns else []

    # Every Organization known to hold this Subject's data: those with a Case and those found in the mail.
    organizations = {row["case"].organization for row in rows}
    organizations.update(
        discovery.organization
        for discovery in Discovery.objects.filter(subject=subject)
        .exclude(status=Discovery.Status.IGNORED)
        .select_related("organization")
    )
    discoveries_url = reverse("mail:discoveries", args=[pk])
    cases_url = reverse("cases:list")
    here = reverse("subjects:detail", args=[pk])
    counts = [
        (_("Organizations"), len(organizations), discoveries_url),
        (_("Brokers"), sum(o.broker for o in organizations), discoveries_url + _query(broker="yes")),
        (_("Need you"), sum(row["column"] == "you" for row in rows), here + _query(tab="needs")),
        (
            _("Waiting"),
            sum(row["column"] == "waiting" for row in rows),
            cases_url + _query(subject=pk, state="waiting"),
        ),
        (pgettext("Cases", "Done"), sum(row["column"] == "done" for row in rows), here + _query(tab="done")),
    ]
    context = {
        "subject": subject,
        "mail": household.mail_status(subject),
        "counts": counts,
        "tabs": [(key, label) for key, (label, _columns) in TABS.items()],
        "tab": tab,
        "view": view,
        "toggle_query": f"tab={tab}&" if tab != "all" else "",
        "rows": shown,
        "found": found,
        "has_drafts": bool(drafts),
        "unassigned": UnassignedSender.objects.filter(subject=subject, status=UnassignedSender.Status.OPEN).count(),
        "mailboxes": subject.mailboxes.all(),
        "details": subject.details.all(),
        "consent": subject.consents.filter(withdrawn_at__isnull=True).first(),
        "last_withdrawn": subject.consents.filter(withdrawn_at__isnull=False).order_by("-withdrawn_at").first(),
    }
    if view == "board":
        context["columns"] = household.board(
            shown,
            found,
            found_total=len(found),
            found_url=discoveries_url,
            cases_url=cases_url + _query(subject=pk),
        )
    response = render(request, "subjects/detail.html", context)
    return household.remember_view(response, view) if remember else response


@login_required
def consent_record(request, pk):
    subject = get_object_or_404(Subject, pk=pk)
    if subject.has_active_consent():
        return redirect("subjects:detail", pk=pk)
    form = ConsentForm(request.POST or None, subject=subject)
    if request.method == "POST" and form.is_valid():
        record_consent(subject, form.cleaned_data["given_by"])
        if household.mail_status(subject)["last"] is None:
            return redirect("mail:upload", pk=pk)  # first run: import the mail next
        return redirect("subjects:detail", pk=pk)
    return render(request, "subjects/consent.html", {"subject": subject, "form": form, "scope": _(CONSENT_SCOPE)})


@login_required
@require_POST
def consent_withdraw(request, pk):
    subject = get_object_or_404(Subject, pk=pk)
    withdraw_consent(subject)
    return redirect("subjects:detail", pk=pk)


@login_required
def detail_add(request, pk):
    subject = get_object_or_404(Subject, pk=pk)
    form = IdentifyingDetailForm(request.POST or None, subject=subject)
    if request.method == "POST" and form.is_valid():
        form.save()
        return redirect("subjects:detail", pk=pk)
    return render(request, "subjects/detail_add.html", {"subject": subject, "form": form})


@login_required
@require_POST
def detail_remove(request, pk, detail_pk):
    subject = get_object_or_404(Subject, pk=pk)
    get_object_or_404(subject.details, pk=detail_pk).delete()
    return redirect("subjects:detail", pk=pk)


@login_required
def mailbox_add(request, pk):
    subject = get_object_or_404(Subject, pk=pk)
    form = MailboxForm(request.POST or None, subject=subject)
    if request.method == "POST" and form.is_valid():
        form.save()
        return redirect("subjects:detail", pk=pk)
    return render(request, "subjects/mailbox_add.html", {"subject": subject, "form": form})


@login_required
def subject_delete(request, pk):
    subject = get_object_or_404(Subject, pk=pk)
    archives = backup_service.archives_since(subject.created_at)  # these hold a copy of the Subject
    unreadable = not backup_service.backups_readable()
    if request.method == "POST":
        problems = delete_subject(subject)
        backup_service.clean_up_stale()
        if request.POST.get("delete_backups") == "yes":
            kept, delete_problems = backup_service.delete_archives(archives)
            problems += delete_problems
        else:
            kept = archives
        messages.success(request, _("{name} is deleted.").format(name=subject.name))
        if kept:
            names = ", ".join(path.name for path in kept)
            text = _("Backups that still contain {name}: {names}.")
            messages.warning(request, text.format(name=subject.name, names=names))
        for problem in problems:
            messages.error(request, problem)
        return redirect("subjects:list")
    return render(
        request,
        "subjects/delete.html",
        {"subject": subject, "archives": archives, "unreadable": unreadable},
    )
