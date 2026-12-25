# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""A small "Copy" button, for inside a hidden ``.copies`` element that ``copy.js`` shows.

Without the script nothing appears, and people select the text themselves."""

from django import template
from django.utils.html import format_html

register = template.Library()


@register.simple_tag
def copy_button(element_id, what):
    return format_html(
        ' <button type="button" class="small copy" data-copy="{}">Copy the {}</button>', element_id, what
    )
