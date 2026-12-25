#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Collect the interface's texts and keep the German catalogues, without the gettext programs.

    python tools/translations/catalog.py            # update every .po and compile every .mo
    python tools/translations/catalog.py cases      # only this app
    python tools/translations/catalog.py --missing  # list what has no German yet
    python tools/translations/catalog.py --unmarked # list shown texts that are not marked at all

Each app has its own catalogue, ``unlist/<app>/locale/de/LC_MESSAGES/django.po``. Edit the
``msgstr`` lines there, then run this again: the ``.mo`` file next to it is what Unlist reads.
Texts no longer used are dropped.
"""

import argparse
import ast
import re
import struct
import sys
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LANGUAGE = "de"
HEADER = "Language: de\nMIME-Version: 1.0\nContent-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: 8bit\n"
HEADER += "Plural-Forms: nplurals=2; plural=(n != 1);\n"
LICENCE = "# SPDX-License-Identifier: AGPL-3.0-or-later\n# Copyright (C) 2026 The Unlist contributors\n"
# function name -> which arguments are the context, the text and the plural
CALLS = {
    "_": (None, 0, None),
    "gettext": (None, 0, None),
    "gettext_lazy": (None, 0, None),
    "gettext_noop": (None, 0, None),
    "T": (None, 0, None),
    "ngettext": (None, 0, 1),
    "ngettext_lazy": (None, 0, 1),
    "pgettext": (0, 1, None),
    "pgettext_lazy": (0, 1, None),
}
_TEMPLATE_CALL = re.compile(r"(?<![\w.])(ngettext|pgettext|gettext|_)\(")
PLACEHOLDER = re.compile(r"%\((\w+)\)s|\{(\w*)\}")


def apps() -> list[str]:
    return sorted(path.parent.name for path in (ROOT / "unlist").glob("*/__init__.py"))


def po_path(app: str) -> Path:
    return ROOT / "unlist" / app / "locale" / LANGUAGE / "LC_MESSAGES" / "django.po"


# --- Collecting ----------------------------------------------------------------------------


def _calls(tree):
    """(context, text, plural) for every translated text in a Python syntax tree."""
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        name = node.func.id if isinstance(node.func, ast.Name) else getattr(node.func, "attr", "")
        if name not in CALLS:
            continue
        values = [arg.value if isinstance(arg, ast.Constant) else None for arg in node.args]
        context, text, plural = CALLS[name]
        if len(values) <= max(text, plural or 0) or not isinstance(values[text], str):
            continue  # a variable: whatever it holds is marked where it is written
        yield (
            values[context] if context is not None else None,
            values[text],
            values[plural] if plural is not None else None,
        )


def python_texts(source: str):
    yield from _calls(ast.parse(source))


def template_texts(source: str):
    from django.utils.translation.template import templatize

    code = templatize(source)
    for match in _TEMPLATE_CALL.finditer(code):
        depth = quote = 0
        for end in range(match.end() - 1, len(code)):  # the closing bracket, outside of quotes
            char = code[end]
            if quote:
                quote = 0 if char == quote and code[end - 1] != "\\" else quote
            elif char in "'\"":
                quote = char
            else:
                depth += {"(": 1, ")": -1}.get(char, 0)
                if depth == 0:
                    break
        yield from _calls(ast.parse(code[match.start() : end + 1].replace("\n", " ")))


def collect(app: str) -> dict:
    """{(context, text): (plural, [files])} in the order of the files."""
    found = {}
    folder = ROOT / "unlist" / app
    shared = (ROOT / "unlist").glob("*.py") if app == "core" else ()  # modules that belong to no app
    for path in sorted([*folder.rglob("*.html"), *folder.rglob("*.py"), *shared]):
        parts = path.relative_to(ROOT / "unlist").parts
        if "tests" in parts or "migrations" in parts or path.name.startswith("test"):
            continue
        read = template_texts if path.suffix == ".html" else python_texts
        for context, text, plural in read(path.read_text(encoding="utf-8")):
            if not text.strip():
                continue
            known, files = found.setdefault((context, text), (plural, []))
            if plural and not known:
                found[context, text] = (plural, files)
            name = path.relative_to(ROOT).as_posix()
            if name not in files:
                files.append(name)
    return found


# --- Texts nobody marked -------------------------------------------------------------------

SPOKEN_ATTRIBUTES = ("title", "aria-label", "placeholder", "alt", "data-label")
NAMES = {"Unlist", "eml", "mbox", "zip", "JSON", "PDF", "IMAP", "SMTP", "LLM", "URL"}
WORD = re.compile(r"[A-Za-zÄÖÜäöüß]{2,}")
SHOWN_ARGUMENTS = ("label", "help_text", "empty_label")


class _Texts(HTMLParser):
    """The words a template shows as they are. Elements with translate="no" keep their language."""

    VOID = {"input", "br", "img", "meta", "link", "hr"}

    def __init__(self, html):
        super().__init__()
        self.found, self.kept = [], []
        self.feed(html)

    def handle_starttag(self, tag, attributes):
        a = dict(attributes)
        if not any(self.kept):
            self.found += [a[name] for name in SPOKEN_ATTRIBUTES if a.get(name)]
        if tag not in self.VOID:
            self.kept.append(tag in ("code", "script", "style") or a.get("translate") == "no")

    def handle_endtag(self, tag):
        if tag not in self.VOID and self.kept:
            self.kept.pop()

    def handle_data(self, data):
        if not any(self.kept):
            self.found.append(data)


def _unmarked_in_template(source: str):
    source = re.sub(r"\{#.*?#\}|\{% (blocktranslate|blocktrans|comment)\b.*?\{% end\1 %\}", " ", source, flags=re.S)
    source = re.sub(r"\{%.*?%\}|\{\{.*?\}\}", "|", source, flags=re.S)
    for text in _Texts(source).found:
        if set(WORD.findall(text)) - NAMES:
            yield " ".join(text.replace("|", " ").split())


def _is_text(node) -> bool:
    if isinstance(node, ast.Constant):
        return isinstance(node.value, str) and bool(WORD.search(node.value)) and " " in node.value
    if isinstance(node, ast.JoinedStr):
        return any(isinstance(part, ast.Constant) and WORD.search(part.value) for part in node.values)
    if isinstance(node, ast.BinOp):
        return _is_text(node.left) or _is_text(node.right)
    return isinstance(node, ast.IfExp) and (_is_text(node.body) or _is_text(node.orelse))


def _unmarked_in_python(source: str):
    if ": not shown in the interface" in source:
        return
    lines = source.splitlines()
    for node in ast.walk(ast.parse(source)):
        shown = []
        if isinstance(node, ast.Call):
            function = node.func
            name = function.id if isinstance(function, ast.Name) else getattr(function, "attr", "")
            owner = getattr(getattr(function, "value", None), "id", "")
            if owner == "messages" and len(node.args) > 1:
                shown.append(node.args[1])
            elif re.search(r"(Error|Problem|Step|Refused)$", name) or name in ("say", "no", "step"):
                shown += node.args
            if owner != "models":  # a model's help_text is for whoever reads the code
                shown += [keyword.value for keyword in node.keywords if keyword.arg in SHOWN_ARGUMENTS]
        elif isinstance(node, ast.ClassDef) and any("TextChoices" in ast.unparse(base) for base in node.bases):
            for part in node.body:
                if isinstance(part, ast.Assign) and isinstance(part.value, ast.Tuple):
                    label = part.value.elts[-1]
                    if isinstance(label, ast.Constant) and label.value not in NAMES:
                        yield f"line {label.lineno}: {label.value}"
        for value in shown:
            marked = "# not shown" in lines[value.lineno - 1] or "# not shown" in lines[value.end_lineno - 1]
            if _is_text(value) and not marked:
                yield f"line {value.lineno}: {ast.unparse(value)[:90]}"


def unmarked(app: str) -> list[str]:
    """Texts people see that are not marked for translation, one line each."""
    lines, folder = [], ROOT / "unlist" / app
    for path in sorted([*folder.rglob("*.html"), *folder.rglob("*.py")]):
        parts = path.relative_to(folder).parts
        if {"tests", "migrations", "commands"} & set(parts) or path.name.startswith("test"):
            continue
        look = _unmarked_in_template if path.suffix == ".html" else _unmarked_in_python
        found = look(path.read_text(encoding="utf-8"))
        lines += [f"{path.relative_to(ROOT).as_posix()}: {text}" for text in found]
    return lines


# --- The .po and .mo files -----------------------------------------------------------------


def _quote(text: str) -> str:
    escaped = text.replace("\\", "\\\\").replace('"', '\\"').replace("\t", "\\t")
    lines = escaped.split("\n")
    if len(lines) == 1:
        return f'"{escaped}"'
    pieces = [line + "\\n" for line in lines[:-1]] + ([lines[-1]] if lines[-1] else [])
    return '""\n' + "\n".join(f'"{piece}"' for piece in pieces)


def _unquote(text: str) -> str:
    return re.sub(r"\\(.)", lambda m: {"n": "\n", "t": "\t"}.get(m[1], m[1]), text)


def read_po(path: Path) -> dict:
    """{(context, text): [translation, or one per plural form]}, without the header."""
    entries, entry, key = {}, {}, None

    def finish():
        if entry.get("msgid"):
            forms = [entry[name] for name in ("msgstr", "msgstr[0]", "msgstr[1]") if name in entry]
            entries[entry.get("msgctxt"), entry["msgid"]] = forms

    if not path.exists():
        return {}
    for line in [*path.read_text(encoding="utf-8").splitlines(), ""]:
        if not line.strip():
            finish()
            entry, key = {}, None
        elif match := re.match(r'(msg\w+(?:\[\d\])?) "(.*)"$', line):
            key = match[1]
            entry[key] = _unquote(match[2])
        elif key and line.startswith('"'):
            entry[key] += _unquote(line[1:-1])
    return entries


def write_po(path: Path, found: dict, translated: dict) -> None:
    out = [LICENCE + 'msgid ""\nmsgstr ' + _quote(HEADER)]
    for (context, text), (plural, files) in found.items():
        forms = translated.get((context, text)) or [""]
        lines = [f"#: {name}" for name in files]
        if context:
            lines.append(f"msgctxt {_quote(context)}")
        lines.append(f"msgid {_quote(text)}")
        if plural:
            forms = (forms * 2)[:2] if len(forms) < 2 else forms
            lines += [f"msgid_plural {_quote(plural)}", *(f"msgstr[{i}] {_quote(f)}" for i, f in enumerate(forms))]
        else:
            lines.append(f"msgstr {_quote(forms[0])}")
        out.append("\n".join(lines))
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n\n".join(out) + "\n", encoding="utf-8")


def compiled(found: dict, translated: dict) -> bytes:
    """The .mo file: sorted texts and translations with a table of their places."""
    pairs = {"": HEADER}
    for (context, text), (plural, _files) in found.items():
        forms = translated.get((context, text)) or []
        if not forms or not all(forms):
            continue
        key = (f"{context}\x04" if context else "") + text + (f"\0{plural}" if plural else "")
        pairs[key] = "\0".join(forms)
    items = sorted((key.encode(), value.encode()) for key, value in pairs.items())
    count, start = len(items), 28
    offset = start + 16 * count
    tables, blobs = [], []
    for column in (0, 1):
        for item in items:
            tables.append(struct.pack("<II", len(item[column]), offset))
            blobs.append(item[column] + b"\0")
            offset += len(item[column]) + 1
    head = struct.pack("<7I", 0x950412DE, 0, count, start, start + 8 * count, 0, offset)
    return head + b"".join(tables) + b"".join(blobs)


def update(app: str) -> list[str]:
    """Write the app's catalogue. Returns the texts without a translation."""
    found, path = collect(app), po_path(app)
    if not found:
        return []
    translated = read_po(path)
    write_po(path, found, translated)
    path.with_suffix(".mo").write_bytes(compiled(found, translated))
    return [text for (context, text) in found if not all(translated.get((context, text)) or [""])]


def problems(app: str) -> list[str]:
    """What is wrong with the app's catalogue, one line each. Used by the tests."""
    found, path = collect(app), po_path(app)
    translated = read_po(path)
    lines = []
    for (context, text), (plural, files) in found.items():
        forms = translated.get((context, text)) or []
        if not forms or not all(forms) or bool(plural) != (len(forms) == 2):
            lines.append(f"{files[0]}: no German for {text!r}")
            continue
        for english, german in zip([text, plural or text][-len(forms) :], forms, strict=True):
            wanted, given = (sorted(set(PLACEHOLDER.findall(t))) for t in (english, german))
            if wanted != given and not (plural and set(given) <= set(wanted)):
                lines.append(f"{files[0]}: the values differ in {german!r}")
    lines += [f"{path.name} of {app}: {text!r} is no longer used" for _c, text in translated.keys() - found.keys()]
    if found and (not path.exists() or path.with_suffix(".mo").read_bytes() != compiled(found, translated)):
        lines.append(f"{app}: django.mo is out of date; run tools/translations/catalog.py")
    return lines


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("apps", nargs="*", help="apps to update (default: all)")
    parser.add_argument("--missing", action="store_true", help="list what has no German yet")
    parser.add_argument("--unmarked", action="store_true", help="list shown texts that are not marked at all")
    options = parser.parse_args()
    total = 0
    for app in options.apps or apps():
        missing = update(app)
        total += len(missing)
        if missing:
            print(f"{app}: {len(missing)} without German")
            if options.missing:
                print("\n".join(f"  {text!r}" for text in missing))
        if options.unmarked:
            print("\n".join(unmarked(app)))
    print(f"{total} text(s) without German." if total else "Every text has its German.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
