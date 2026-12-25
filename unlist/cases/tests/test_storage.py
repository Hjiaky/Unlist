# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Attachment files: removal with their Subject, and stored paths that point elsewhere."""

import tempfile
from pathlib import Path
from unittest import mock

from django.core.exceptions import SuspiciousFileOperation
from django.test import TestCase

from unlist import paths
from unlist.cases import services, storage
from unlist.cases.models import Attachment
from unlist.cases.tests.helpers import make_organization, make_subject
from unlist.subjects.deletion import delete_subject


class StorageTests(TestCase):
    def setUp(self):
        self.subject = make_subject()
        self.organization = make_organization()

    def test_attachment_files_stay_when_the_delete_fails(self):
        with tempfile.TemporaryDirectory() as data_dir, mock.patch.object(paths, "DATA_DIR", Path(data_dir)):
            case = services.open_case(self.subject, self.organization)
            path = storage.attachment_path(storage.store_attachment(case, "a.txt", b"a"))
            with (
                mock.patch.object(type(self.subject), "delete", side_effect=RuntimeError),
                self.assertRaises(RuntimeError),
            ):
                delete_subject(self.subject)
            self.assertTrue(path.is_file())

    def test_files_that_cannot_be_removed_are_reported(self):
        with tempfile.TemporaryDirectory() as data_dir, mock.patch.object(paths, "DATA_DIR", Path(data_dir)):
            case = services.open_case(self.subject, self.organization)
            path = storage.attachment_path(storage.store_attachment(case, "a.txt", b"a"))
            with mock.patch("os.unlink", side_effect=PermissionError("no")):
                problems = delete_subject(self.subject)
            self.assertTrue(path.is_file())
            self.assertEqual(len(problems), 1)
            self.assertIn(str(storage.subject_folder(case.subject_id)), problems[0])

    def test_a_stored_path_outside_the_attachments_folder_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            data_dir = Path(tmp) / "data"
            (data_dir / "attachments").mkdir(parents=True)
            secret = Path(tmp) / "unlist.key"
            secret.write_text("key")
            with mock.patch.object(paths, "DATA_DIR", data_dir):
                for bad in ("../unlist.key", "attachments/../../unlist.key", str(secret)):
                    with self.assertRaises(SuspiciousFileOperation):
                        storage.read_file(bad)
                    with self.assertRaises(SuspiciousFileOperation):
                        storage.delete_file(bad)
                    with self.assertRaises(SuspiciousFileOperation):
                        storage.attachment_path(Attachment(stored_path=bad))
                problems = storage.attachment_problems([("k", "../unlist.key", "", "U-TEST")], data_dir)
            self.assertIn("points outside", problems[0])
            self.assertTrue(secret.exists())
