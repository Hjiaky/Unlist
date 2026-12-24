# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
from django.apps import AppConfig


class BreachesConfig(AppConfig):
    name = "unlist.breaches"
    label = "breaches"

    def ready(self):
        from unlist.breaches import hooks

        hooks.register()
