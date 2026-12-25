# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Backup and restore of an Unlist data directory (spec section 14).

An archive holds exactly: `unlist.sqlite3` (a consistent online copy), `attachments/`, the
Operator's own letter templates (`mail_templates/<lang>/<kind>.txt`) and `manifest.json`. The
encryption key is never part of it, and nothing outside the data directory is ever read. Login
sessions and Django's signing secret stay out too, so a stolen archive holds no working login; a
fresh instance makes its own secret on first start (`unlist.bootstrap`).
"""

import hashlib
import io
import json
import logging
import os
import re
import shutil
import sqlite3
import tarfile
import tempfile
import tomllib
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
from pathlib import Path, PurePosixPath

from django.utils.translation import gettext as _

from unlist import paths

log = logging.getLogger("unlist.backup")

DB_NAME = "unlist.sqlite3"
SECRET_NAME = "django_secret"  # only in archives of 1.0.0b1 and earlier; ignored on restore
ATTACHMENTS = "attachments"
TEMPLATE_RE = re.compile(r"mail_templates/[a-z]{2,3}/[a-z0-9_]+\.txt")  # as unlist.cases.templating looks them up
BACKUPS = "backups"
MANIFEST = "manifest.json"
LAST_BACKUP = "last-backup.txt"  # when the last backup was made, as one line of text
DOWNLOAD_PREFIX = ".download-"
STALE_AFTER = timedelta(days=1)  # an unfinished archive this old was cut off by a crash or restart
ARCHIVE_RE = re.compile(r"^unlist-backup-(\d{8}-\d{6})(?:-(\d+))?\.tar\.gz$")

# Tables that exist in an instance that was only migrated, or that hold no household data.
BOOKKEEPING_TABLES = {"django_migrations", "django_content_type", "auth_permission", "django_session"}

# Data every instance loads on start from files shipped with the release (the entrypoint runs
# load_bundled_lists and load_breaches before any command). Not the Operator's data: a restore
# replaces it with the archived database anyway. Local overrides, pending contact changes and
# hand-made breach assignments are the Operator's own and still make an instance non-empty.
BUNDLED_DATA_TABLES = {
    "organizations_organizationlist",
    "organizations_listrecord",
    "organizations_organization",
    "organizations_domain",
    "organizations_supervisoryauthority",
    "breaches_breach",
    "breaches_breachcatalogue",
}

# Emptied in the archived copy: they would let its holder in, or say who tried to log in.
UNARCHIVED_TABLES = ("django_session", "core_loginfailure")


class BackupError(Exception):
    """Something the Operator can read and act on; never a traceback."""


def data_dir() -> Path:
    return Path(paths.DATA_DIR)


def database_path() -> Path:
    return data_dir() / DB_NAME


def backups_dir() -> Path:
    return data_dir() / BACKUPS


def unlist_version() -> str:
    try:
        with open(paths.BASE_DIR / "pyproject.toml", "rb") as f:
            return tomllib.load(f)["project"]["version"]
    except (OSError, KeyError, tomllib.TOMLDecodeError):
        return "unknown"


def sha256_of(path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


# ---------------------------------------------------------------- backup


def _copy_database(source: Path, target: Path):
    """Consistent copy while other connections keep reading and writing (SQLite online backup)."""
    src = sqlite3.connect(f"file:{source}?mode=ro", uri=True, timeout=20)
    try:
        dst = sqlite3.connect(target)
        try:
            src.backup(dst)
            dst.execute("PRAGMA journal_mode=DELETE")  # one self-contained file, no -wal sidecar
            tables = {name for (name,) in dst.execute("SELECT name FROM sqlite_master WHERE type='table'")}
            for table in UNARCHIVED_TABLES:
                if table in tables:
                    dst.execute(f'DELETE FROM "{table}"')
            dst.commit()
            dst.execute("VACUUM")  # deleted rows, also earlier ones, leave no trace in free pages
        finally:
            dst.close()
    finally:
        src.close()


def _applied_migrations(db_copy: Path) -> dict[str, list[str]]:
    con = sqlite3.connect(db_copy)
    try:
        rows = con.execute("SELECT app, name FROM django_migrations ORDER BY app, id").fetchall()
    except sqlite3.OperationalError:
        return {}
    finally:
        con.close()
    applied: dict[str, list[str]] = {}
    for app, name in rows:
        applied.setdefault(app, []).append(name)
    return applied


def _snapshot(base: Path, target: Path) -> None:
    """Hold on to every attachment as it is now (by a hard link, or a copy on another disk).

    Called before and after the database is copied, because Unlist keeps running meanwhile: so
    every file the copied database mentions is there, and none disappears while it is packed.
    """
    for path, name in _attachment_files(base):
        held = target / name
        if held.exists():
            continue
        held.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        try:
            try:
                os.link(path, held)
            except FileNotFoundError:
                raise
            except OSError:
                shutil.copy2(path, held)
        except FileNotFoundError:
            continue  # deleted just now


def _attachment_files(base: Path):
    """Regular files below `base`, never following symlinks, as (path, archive name)."""
    for dirpath, dirnames, filenames in os.walk(base, followlinks=False):
        dirnames.sort()
        for name in sorted(filenames):
            full = Path(dirpath) / name
            if full.is_file() and not full.is_symlink():
                yield full, f"{ATTACHMENTS}/{full.relative_to(base).as_posix()}"


def _template_files(root: Path):
    """The Operator's letter templates below the data directory, as (path, archive name)."""
    for path in sorted(root.glob("mail_templates/*/*.txt")):
        name = path.relative_to(root).as_posix()
        if TEMPLATE_RE.fullmatch(name) and path.is_file() and path.resolve().is_relative_to(root.resolve()):
            yield path, name


def _unique_archive_path(output: Path, now: datetime) -> Path:
    stamp = now.strftime("%Y%m%d-%H%M%S")
    path = output / f"unlist-backup-{stamp}.tar.gz"
    n = 1
    while path.exists():
        n += 1
        path = output / f"unlist-backup-{stamp}-{n}.tar.gz"
    return path


def create_backup(output: Path | None = None, now: datetime | None = None) -> Path:
    """Write one archive and return its path (mode 0600). Unlist can keep running meanwhile."""
    root, db = data_dir(), database_path()
    if not db.exists():
        raise BackupError(_("No database at {db}: nothing to back up.").format(db=db))
    now = now or datetime.now(UTC)
    clean_up_stale(now)
    output = Path(output) if output else backups_dir()
    output.mkdir(parents=True, exist_ok=True, mode=0o700)

    with tempfile.TemporaryDirectory(dir=output, prefix=".backup-") as tmp:
        db_copy = Path(tmp) / DB_NAME
        _snapshot(root / ATTACHMENTS, Path(tmp))
        _copy_database(db, db_copy)
        _snapshot(root / ATTACHMENTS, Path(tmp))
        sources: list[tuple[Path, str]] = [(db_copy, DB_NAME)]
        sources.extend(_attachment_files(Path(tmp) / ATTACHMENTS))
        sources.extend(_template_files(root))

        manifest = {
            "unlist_version": unlist_version(),
            "created_at": now.isoformat(timespec="seconds"),
            "migrations": _applied_migrations(db_copy),
            "files": [{"path": name, "sha256": sha256_of(src), "size": src.stat().st_size} for src, name in sources],
        }
        manifest_bytes = json.dumps(manifest, indent=2).encode("utf-8")

        final = _unique_archive_path(output, now)
        partial = final.with_name(final.name + ".partial")
        fd = os.open(partial, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        try:
            with os.fdopen(fd, "wb") as raw, tarfile.open(fileobj=raw, mode="w:gz") as tar:
                info = tarfile.TarInfo(MANIFEST)
                info.size, info.mtime, info.mode = len(manifest_bytes), int(now.timestamp()), 0o600
                tar.addfile(info, io.BytesIO(manifest_bytes))
                for src, name in sources:
                    info = tar.gettarinfo(str(src), arcname=name)
                    info.uid = info.gid = 0
                    info.uname = info.gname = ""
                    info.mode = 0o600
                    with open(src, "rb") as f:
                        tar.addfile(info, f)
            os.replace(partial, final)
        except BaseException:
            partial.unlink(missing_ok=True)
            raise
    os.chmod(final, 0o600)
    try:
        (root / LAST_BACKUP).write_text(now.isoformat(timespec="seconds") + "\n", encoding="utf-8")
    except OSError:  # the archive counts, not the note about it
        log.warning("Could not write %s", root / LAST_BACKUP, exc_info=True)
    return final


@contextmanager
def temporary_backup():
    """An archive that exists only inside the ``with`` block (in the data directory, never the system temp folder)."""
    with tempfile.TemporaryDirectory(dir=data_dir(), prefix=DOWNLOAD_PREFIX) as folder:
        yield create_backup(Path(folder))


def clean_up_stale(now: datetime | None = None, *, everything: bool = False) -> None:
    """Remove unfinished archives that a crash or restart left behind: each is a full copy of the data.

    ``everything`` also takes recent ones: at container start no backup can be running.
    """
    cutoff = float("inf") if everything else ((now or datetime.now(UTC)) - STALE_AFTER).timestamp()
    leftovers = [*data_dir().glob(f"{DOWNLOAD_PREFIX}*"), *backups_dir().glob(".backup-*")]
    leftovers += backups_dir().glob("*.tar.gz.partial")
    for path in leftovers:
        try:
            if path.stat().st_mtime < cutoff:
                shutil.rmtree(path) if path.is_dir() else path.unlink()
        except OSError:
            log.warning("Could not remove the unfinished backup %s", path, exc_info=True)


def _archive_date(path: Path) -> datetime:
    """When an archive was made: by its name, else (renamed files) by its modification time."""
    match = ARCHIVE_RE.match(path.name)
    if match:
        try:
            return datetime.strptime(match[1], "%Y%m%d-%H%M%S").replace(tzinfo=UTC)
        except ValueError:
            pass
    return datetime.fromtimestamp(path.stat().st_mtime, UTC)


def backups_readable() -> bool:
    """False when Unlist may not look into the backups folder (someone made it as root)."""
    folder = backups_dir()
    return not folder.exists() or os.access(folder, os.R_OK | os.X_OK)


def archives_since(moment: datetime) -> list[Path]:
    """The archives in the backups folder made at or after ``moment``, oldest first."""
    folder = backups_dir()
    if not folder.is_dir():
        return []
    dated = [(_archive_date(path), path) for path in folder.glob("*.tar.gz") if path.is_file()]
    return [path for when, path in sorted(dated) if when >= moment.replace(microsecond=0)]


def delete_archives(archives: list[Path]) -> tuple[list[Path], list[str]]:
    """Delete these archives. Returns the ones that are still there and one sentence per problem."""
    kept, problems = [], []
    for path in archives:
        try:
            path.unlink(missing_ok=True)
        except OSError as error:
            kept.append(path)
            text = _("The backup {name} could not be deleted ({error}). Delete it by hand.")
            problems.append(text.format(name=path.name, error=error.strerror))
    return kept, problems


def last_backup() -> datetime | None:
    """When the last backup was made (download or command): the marker file, else the newest archive."""
    try:
        return datetime.fromisoformat((data_dir() / LAST_BACKUP).read_text(encoding="utf-8").strip())
    except (OSError, ValueError):
        archives = archives_since(datetime.min.replace(tzinfo=UTC))  # made before the marker existed
        return _archive_date(archives[-1]) if archives else None


# ---------------------------------------------------------------- restore


def _safe_name(name: str) -> str:
    """Return `name` if it can only land inside the data directory as an expected file."""
    pure = PurePosixPath(name)
    if (
        not name
        or "\\" in name
        or "\x00" in name
        or pure.is_absolute()
        or any(part in ("", ".", "..") for part in name.split("/"))
        or re.match(r"^[A-Za-z]:", name)
    ):
        raise BackupError(_("The archive is unsafe: it contains the path {path}.").format(path=repr(name)))
    in_attachments = pure.parts[0] == ATTACHMENTS and len(pure.parts) > 1
    if not (name in (DB_NAME, SECRET_NAME) or in_attachments or TEMPLATE_RE.fullmatch(name)):
        raise BackupError(_("The archive is unsafe: it contains the unexpected path {path}.").format(path=repr(name)))
    return name


def read_manifest(archive: Path) -> dict:
    """Open the archive, check its members and every file's SHA-256. Writes nothing."""
    try:
        with tarfile.open(archive, "r:gz") as tar:
            members = {}
            for member in tar.getmembers():
                name = member.name
                if member.isdir():
                    if name.rstrip("/") != ATTACHMENTS:
                        _safe_name(name.rstrip("/"))
                    continue
                if not member.isreg():
                    text = _("The archive is unsafe: {path} is a link or special file.")
                    raise BackupError(text.format(path=repr(name)))
                if name != MANIFEST:
                    _safe_name(name)
                if name in members:
                    raise BackupError(_("The archive lists {path} twice.").format(path=repr(name)))
                members[name] = member
            if MANIFEST not in members:
                raise BackupError(_("This is not an Unlist backup: manifest.json is missing."))
            try:
                manifest = json.load(tar.extractfile(members[MANIFEST]))
                listed = {entry["path"]: entry["sha256"] for entry in manifest["files"]}
            except (ValueError, KeyError, TypeError):
                raise BackupError(_("The backup's manifest.json is unreadable.")) from None
            for name in listed:
                _safe_name(name)
            if DB_NAME not in listed:
                raise BackupError(_("The backup holds no database."))
            if set(listed) != set(members) - {MANIFEST}:
                raise BackupError(_("The archive's files do not match its manifest."))
            for name, expected in listed.items():
                digest = hashlib.sha256()
                f = tar.extractfile(members[name])
                for chunk in iter(lambda f=f: f.read(1 << 20), b""):
                    digest.update(chunk)
                if digest.hexdigest() != expected:
                    text = _("Checksum mismatch for {name}: the archive is damaged or was changed.")
                    raise BackupError(text.format(name=name))
            return manifest
    except (tarfile.TarError, OSError, EOFError) as error:
        text = _("Cannot read {archive} as an Unlist backup ({error}).")
        raise BackupError(text.format(archive=archive, error=error)) from None


def instance_problems(root: Path, db: Path) -> list[str]:
    """Why this instance is not empty. Empty means: no Operator account, no row in any table
    except Django's own bookkeeping (migrations, content types, permissions, sessions), and
    no file in `attachments/` and no letter template. Bundled data loaded on every start does not count. A missing
    database file counts as empty."""
    problems = []
    if db.exists():
        con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
        try:
            tables = [r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table'")]
            for table in tables:
                if table.startswith("sqlite_") or table in BOOKKEEPING_TABLES or table in BUNDLED_DATA_TABLES:
                    continue
                if con.execute(f'SELECT 1 FROM "{table}" LIMIT 1').fetchone():
                    problems.append(_("table {table} already holds data").format(table=table))
        except sqlite3.DatabaseError as error:
            problems.append(_("the database cannot be read ({error})").format(error=error))
        finally:
            con.close()
    if any(_attachment_files(root / ATTACHMENTS)):
        problems.append(_("the attachments folder already holds files"))
    if any(_template_files(root)):
        problems.append(_("the mail_templates folder already holds letter templates"))
    return problems


def restore_backup(archive: Path) -> dict:
    """Restore into the (empty) instance. Returns the manifest. Raises BackupError and writes
    nothing unless the archive verifies and the instance is empty."""
    root, db = data_dir(), database_path()
    problems = instance_problems(root, db)
    if problems:
        text = _(
            "Restore only works into an empty instance, and this one is not empty: {problems}. "
            "Start a fresh instance (new data directory) and restore there."
        )
        raise BackupError(text.format(problems="; ".join(problems)))
    manifest = read_manifest(Path(archive))

    root.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(dir=root, prefix=".restore-"))
    try:
        with tarfile.open(archive, "r:gz") as tar:
            for entry in manifest["files"]:
                name = entry["path"]
                if name == SECRET_NAME:
                    continue  # this instance keeps its own signing secret
                target = staging / name
                target.parent.mkdir(parents=True, exist_ok=True)
                digest = hashlib.sha256()
                src = tar.extractfile(name)
                with open(target, "wb") as out:
                    for chunk in iter(lambda src=src: src.read(1 << 20), b""):
                        digest.update(chunk)
                        out.write(chunk)
                if digest.hexdigest() != entry["sha256"]:
                    raise BackupError(_("Checksum mismatch for {name} while writing.").format(name=name))
        for sidecar in (db, Path(f"{db}-wal"), Path(f"{db}-shm")):
            sidecar.unlink(missing_ok=True)
        os.replace(staging / DB_NAME, db)
        for src, name in [*_attachment_files(staging / ATTACHMENTS), *_template_files(staging)]:
            dest = root / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            os.replace(src, dest)
    finally:
        shutil.rmtree(staging, ignore_errors=True)
    (root / ATTACHMENTS).mkdir(exist_ok=True)
    return manifest


def check_restored(manifest: dict) -> list[str]:
    """Every file the manifest lists must exist in the data directory after restore.
    The database is excluded from the hash check because migrations legitimately change it."""
    root = data_dir()
    problems = []
    for entry in manifest["files"]:
        if entry["path"] == SECRET_NAME:
            continue
        path = root / entry["path"]
        if not path.is_file():
            problems.append(_("{path} is missing after restore.").format(path=entry["path"]))
        elif entry["path"] != DB_NAME and sha256_of(path) != entry["sha256"]:
            problems.append(_("{path} differs from the backup.").format(path=entry["path"]))
    return problems
