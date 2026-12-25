# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Dates in the reader's language: ``{{ case.due_date|day }}``. The styles are in ``core/texts.py``."""

from django import template

from unlist.core import texts

register = template.Library()


def _add(style):
    register.filter(style, lambda value: texts.show(value, style), expects_localtime=True)


for _style in texts.FORMATS["en"]:
    _add(_style)
