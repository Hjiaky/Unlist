# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""What the breaches app plugs into other apps' hooks. Registered from ``BreachesConfig.ready()``."""

from unlist.organizations import hooks as organization_hooks


def organizations_in_use():
    """``organizations.hooks.in_use``: Organizations the Operator assigned a breach to."""
    from unlist.breaches.models import BreachAssignment

    return BreachAssignment.objects.values_list("organization_id", flat=True)


def move_assignments(old, new):
    """``organizations.hooks.moved``: hand assignments follow the Organization."""
    from unlist.breaches.models import BreachAssignment

    BreachAssignment.objects.filter(organization=old).update(organization=new)


def register() -> None:
    for registry, hook in (
        (organization_hooks.in_use, organizations_in_use),
        (organization_hooks.moved, move_assignments),
    ):
        if hook not in registry:
            registry.append(hook)
