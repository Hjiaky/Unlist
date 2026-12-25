# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Hooks other apps register so this app can ask about them without importing them.

`has_case` holds callables `slug -> bool`. The Cases app appends one that says whether a
Case exists for the Organization with that slug. With nothing registered, no Organization
has a Case.

`in_use` holds callables `() -> primary keys` of the Organizations an app still refers to. Such
an Organization stays (as unlisted) when no list has it any more.

`moved` holds callables `(old, new) -> None`, run when a list redirects the Organization `old`
to `new`, or when the same Organization now goes by another slug. Each app moves what it keeps
about `old` over to `new`. Whatever it leaves behind keeps `old` in use, so a hook must cope with
being called again for the same pair.
"""

has_case = []
in_use = []
moved = []


def organization_has_case(slug):
    return any(check(slug) for check in has_case)


def organizations_in_use():
    return {pk for hook in in_use for pk in hook()}
