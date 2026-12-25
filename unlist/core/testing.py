# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
from django.test.runner import DiscoverRunner
from django.test.utils import override_settings


class Runner(DiscoverRunner):
    """The usual test runner, with a cheap password hash: the real one is slow on purpose, for every login."""

    def run_tests(self, *args, **kwargs):
        with override_settings(PASSWORD_HASHERS=["django.contrib.auth.hashers.MD5PasswordHasher"]):
            return super().run_tests(*args, **kwargs)
