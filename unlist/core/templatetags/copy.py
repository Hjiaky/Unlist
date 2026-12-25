# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""A small "Copy" button, for inside a hidden ``.copies`` element that ``copy.js`` shows.

Without the script nothing appears, and people select the text themselves."""

from django import template
from django.utils.html import format_html
from django.utils.translation import gettext as _

register = template.Library()


@register.simple_tag
def copy_button(element_id, label):
    return format_html(
        '<button type="button" class="small copy" data-copy="{}" data-done="{}" data-select="{}">{}</button>',
        element_id,
        _("Copied"),
        _("Selected: press Ctrl+C"),
        label,
    )
