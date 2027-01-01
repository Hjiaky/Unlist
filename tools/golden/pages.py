# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Record what a person sees on every page of the Python build, for tests/pages.rs.

Writes tests/golden/household.sqlite3 (the example household of unlist/core/test_ui.py, and a bit
more) and tests/golden/pages.json. Run from the repository root; it uses a data folder of its own.
"""

import html.parser
import json
import os
import shutil
import sqlite3
import sys
import tempfile
from datetime import UTC, datetime
from pathlib import Path

NOW = datetime(2027, 1, 1, 12, 0, tzinfo=UTC)
ROOT = Path(__file__).resolve().parents[2]
work = Path(tempfile.mkdtemp())
(work / "data").mkdir()
os.environ.update(
    UNLIST_TESTING="1",
    UNLIST_DATA_DIR=str(work / "data"),
    UNLIST_KEY_FILE=str(work / "key"),
    TZ="UTC",
    DJANGO_SETTINGS_MODULE="unlist.settings",
)
os.environ.pop("UNLIST_SOURCE_URL", None)
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT))

# --- What a person sees ------------------------------------------------------------------------
# The same reduction as tests/common/mod.rs; the samples below are reduced by both.

BLOCKS = set(
    "address article aside blockquote body br caption dd details dialog div dl dt fieldset figure footer form "
    "h1 h2 h3 h4 h5 h6 head header hr html li main nav ol option p pre section summary table tbody td th thead "
    "title tr ul".split()
)


class Tokens(html.parser.HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.tokens = []

    def handle_starttag(self, tag, attrs):
        self.tokens.append(("start", tag, {name: value or "" for name, value in attrs}))

    def handle_endtag(self, tag):
        self.tokens.append(("end", tag))

    def handle_data(self, data):
        self.tokens.append(("text", data))


def squeeze(text):
    return " ".join(text.split())


def address(url):
    return "/static/" + url.rsplit("/", 1)[1] if url.startswith("/static/") else url


def labels(tokens):
    """The text of each label, by the id it is for or by the controls inside it."""
    by_id, inside, current, target, controls = {}, {}, None, "", []
    for index, token in enumerate(tokens):
        if token[0] == "start" and token[1] == "label":
            current, target, controls = [], token[2].get("for", ""), []
        elif current is not None:
            if token[0] == "text":
                current.append(token[1])
            elif token[0] == "start" and token[1] in ("input", "select", "textarea"):
                controls.append(index)
            elif token == ("end", "label"):
                text = squeeze("".join(current))
                by_id[target] = text
                inside.update({control: text for control in controls})
                current = None
    return by_id, inside


def seen(page):
    parser = Tokens()
    parser.feed(page)
    parser.close()
    tokens = parser.tokens
    by_id, inside = labels(tokens)
    out, links, form, button, area, select, skip = [], [], "", None, None, None, 0

    def field(index, kind, attrs, value):
        label = by_id.get(attrs.get("id", "\0"), inside.get(index, ""))
        checked = " checked" if "checked" in attrs else ""
        out.append(f"{{{kind} {attrs.get('name', '')}={squeeze(value)}{checked} label={label}}}")

    for index, token in enumerate(tokens):
        if token[0] == "text":
            if area is not None:
                area[2].append(token[1])
            elif not skip:
                out.append(token[1].replace("\n", " "))
            continue
        kind, tag = token[0], token[1]
        if tag in ("script", "style"):
            skip += 1 if kind == "start" else -1
            continue
        if tag in BLOCKS:
            out.append("\n")
        if kind == "start":
            attrs = token[2]
            for name in ("aria-label", "title"):
                if name in attrs:
                    out.append(f"{{{name} {attrs[name]}}}")
            if tag == "a" and "href" in attrs:
                out.append("[")
                links.append(address(attrs["href"]))
            elif tag == "form":
                form = attrs.get("action", "")
            elif tag == "img":
                out.append(f"{{image {attrs.get('alt', '')}}}")
            elif tag == "button":
                value = f" {attrs['name']}={attrs.get('value', '')}" if "name" in attrs else ""
                button = f"{value} -> {attrs.get('formaction', form)}}}"
                out.append("{button ")
            elif tag == "input":
                if attrs.get("name") != "csrfmiddlewaretoken":
                    field(index, attrs.get("type", "text"), attrs, attrs.get("value", ""))
            elif tag == "textarea":
                area = (index, attrs, [])
            elif tag == "select":
                select = attrs
                field(index, "select", attrs, "")
            elif tag == "option" and select is not None:
                selected = " selected" if "selected" in attrs else ""
                out.append(f"{{option {attrs.get('value', '')}{selected}}} ")
        else:
            if tag == "a" and links:
                out.append(f"]({links.pop()})")
            elif tag == "form":
                form = ""
            elif tag == "button" and button is not None:
                out.append(button)
                button = None
            elif tag == "textarea" and area is not None:
                field(area[0], "textarea", area[1], "".join(area[2]))
                area = None
            elif tag == "select":
                select = None
    return [line for line in map(squeeze, "".join(out).split("\n")) if line]


SAMPLES = [
    "<!doctype html><html><head><title>A &amp; B</title><style>p{}</style><script src=x></script></head>"
    "<body><p>one\n   two<br>three</p><!-- not <b>seen</b> --></body></html>",
    '<p>See <a href="/x/?a=1&amp;b=2">the <b>page</b></a>. <a name="y">no link</a> '
    '<a href="/static/unlist/copy.js">s</a></p>',
    '<form method="post" action="/do/"><input type="hidden" name="csrfmiddlewaretoken" value="z">'
    '<input type="hidden" name="h" value="1"><label for="id_q">Search:</label> '
    '<input id="id_q" name="q" value="a &quot;b&quot;" required>'
    '<label>Tick <input type="checkbox" name="c" checked></label><button type="submit">Go &lt;now&gt;</button></form>'
    '<form><button name="d" value="up" aria-label="Move A up">↑</button></form>',
    '<label for="id_t">Text:</label><textarea name="t" id="id_t" rows="3">\nfirst\n  second &amp; third</textarea>'
    '<select name="s"><option value="">Choose</option><option value="de" selected>'
    "Germany &#x27;DE&#x27;</option></select>",
    '<div title="tip > here"><img src="a.png" alt="A picture"><span class="visually-hidden">hidden words</span>'
    "<details><summary>More</summary><ul><li>a</li><li>b &#246; &nbsp; c</li></ul></details></div>",
    "<table><tr><th>h</th><td>d</td></tr></table>5 < 6 and > 4",
]


# --- The household -----------------------------------------------------------------------------


def record():
    import django
    from django.utils import timezone

    timezone.now = lambda: NOW  # before the models bind it as a default
    django.setup()

    from django.conf import settings
    from django.contrib.auth import get_user_model
    from django.core.management import call_command
    from django.test import Client
    from django.test.utils import setup_test_environment
    from django.urls import reverse

    from unlist.breaches.models import Breach, BreachAssignment, BreachCatalogue
    from unlist.cases import services
    from unlist.cases.tests.helpers import DAY0, make_organization, send
    from unlist.core.test_ui import PagesMixin
    from unlist.mail.models import Discovery
    from unlist.organizations import loading
    from unlist.organizations import services as organizations
    from unlist.organizations.models import Domain, Organization, OrganizationList, PendingContactChange
    from unlist.organizations.tests.helpers import document

    setup_test_environment()
    call_command("migrate", verbosity=0)
    household = PagesMixin()

    # Two lists that disagree, first: merging them again later would take the other Organizations off the lists.
    high = OrganizationList.objects.create(name="High", url="https://lists.example/high.json", position=1)
    low = OrganizationList.objects.create(name="Low", url="https://lists.example/low.json", position=2)
    record = {
        "slug": "twice",
        "name": "Twice Ltd",
        "email": "privacy@twice.example",
        "domains": ["twice.example", "databroker.example"],
        "broker": True,
        "runs": ["Twice", "Again"],
        "required-elements": [{"desc": "name", "type": "name"}, {"desc": "birth", "type": "input", "optional": True}],
    }
    loading.apply_list_document(high, document([record, {"slug": "bad"}], name="High", version="2"))
    other = {**record, "email": "other@twice.example", "phone": "+49 30 1", "quality": "scraped"}
    loading.apply_list_document(
        low, document([other, {"slug": "web", "name": "Web Only", "email": "web@web.example"}], name="Low")
    )
    loading.recompute()
    organizations.set_override("twice", "web", "https://twice.example", note="seen on the site")
    organizations.set_override("twice", "address", "Twice Ltd\n1 Road\nTown")
    organizations.set_override("twice", "fax", "", note="")
    OrganizationList.objects.filter(pk=low.pk).update(last_error="HTTP Error 404: Not Found", enabled=True)

    household.build()
    subject = household.subject
    for slug, name, outcome, extra in (
        ("gone-data", "Removed Inc", "removed", {"suppression_confirmed": True}),
        ("nothing", "Nothing Held KG", "nothing_held", {}),
    ):
        case = services.open_case(subject, make_organization(slug, name), direct_removal=True, on=DAY0)
        send(case, DAY0)
        services.record_outcome(case, outcome, on=DAY0, **extra)
        case.refresh_from_db()
        print(slug, case.state)

    organizations.create_stub("no-list.example", "On No List")
    make_organization("scraped", "Scraped SE", quality="scraped", email="info@scraped.example")
    make_organization("letter", "Letter Only", email="", address="Letter Only\nStreet 2\n10115 Berlin")
    make_organization("form", "Form Only", email="", webform="https://form.example/privacy", aliases=["formular"])
    make_organization("old", "Old Name", obsolete=True, redirect_to="acme")
    make_organization("defunct", "Defunct", obsolete=True, listed=False)
    PendingContactChange.objects.create(
        organization=household.broker,
        old={"email": "dp@broker.example", "address": "", "webform": ""},
        new={"email": "new@broker.example", "address": "Broker\nStreet 1", "webform": ""},
    )
    Domain.objects.create(domain="databroker.example", organization=household.broker)
    household.broker.domains = ["databroker.example"]
    household.broker.save()
    Domain.objects.create(domain="acme.example", organization=household.shop)
    household.shop.domains = ["acme.example"]
    household.shop.save()
    Discovery.objects.create(
        subject=subject,
        organization=household.shop,
        first_seen=datetime(2020, 1, 1, tzinfo=UTC),
        last_seen=datetime(2022, 1, 1, tzinfo=UTC),
    )
    for name, title, domain, day, extra in (
        ("Acme2021", "ACME 2021", "acme.example", "2021-06-01", {}),
        ("Acme2019", "ACME 2019", "acme.example", "2019-06-01", {}),
        ("Broker", "Broker Leak", "databroker.example", None, {"attribution": "Thanks to Example Researcher"}),
        ("Nameless", "Nameless Leak", "", "2024-02-29", {}),
        ("Spam", "Spam List", "", None, {"is_spam_list": True}),
    ):
        Breach.objects.create(
            name=name,
            title=title,
            domain=domain,
            breach_date=day,
            data_classes=["Email addresses", "Passwords"] if day else [],
            description='In 2021 <a href="https://x.example">they</a> lost &quot;data&quot;.' if day else "",
            **extra,
        )
    BreachAssignment.objects.create(breach_name="Nameless", organization=household.refuser)
    BreachCatalogue.objects.create(pk=1, source="test", fetched_at=NOW, count=6, bundled=False)
    assert Organization.objects.get(slug="twice").conflicts, "the lists must disagree"

    pages = dict(household.urls())
    detail = lambda slug: reverse("organizations:detail", args=[slug])  # noqa: E731
    for slug in ("twice", "acme", "local-no-list-example", "scraped", "letter", "form", "web", "old", "defunct"):
        pages[f"organizations:detail/{slug}"] = detail(slug)
    assign = reverse("breaches:assign", args=["Nameless"])
    pages.update(
        {
            "organizations:index/search": "/organizations/?q=databroker.example",
            "organizations:index/none": "/organizations/?q=%3Cnothing%3E",
            "organizations:export/twice": reverse("organizations:export", args=["twice"]),
            "organizations:detail/unknown": detail("unknown"),
            "breaches:subject/other": reverse("breaches:subject", args=[household.other.pk]),
            "breaches:assign_list/search": "/breaches/assign/?q=name",
            "breaches:assign/assigned": assign,
            "breaches:assign/nothing": assign + "?q=zzz",
            "breaches:assign/spam": reverse("breaches:assign", args=["Spam"]),
        }
    )

    user = get_user_model().objects.get_or_create(username="operator")[0]

    def look(url, language):
        client = Client(HTTP_ACCEPT_LANGUAGE=language)
        client.force_login(user)
        response = client.get(url)
        lines = []
        if response.status_code in (301, 302):
            lines = [f"redirect {response['Location']}"]
            if "/organizations/" in url:  # the message it leaves is part of the page
                response = client.get(response["Location"])
            else:
                return lines
        if response.status_code != 200:
            return lines + [f"status {response.status_code}"]
        kind = response["Content-Type"].split(";")[0]
        if kind == "text/html":
            return lines + seen(response.content.decode())
        disposition = response.get("Content-Disposition", "")
        body = b"".join(response) if response.streaming else response.content
        return [f"type {kind}", f"disposition {disposition}", *body.decode("utf-8", "replace").splitlines()]

    assert settings.TIME_ZONE == "UTC"
    out = {name: {"address": url, "en": look(url, "en"), "de": look(url, "de")} for name, url in pages.items()}
    for language in ("en", "de"):  # the Rust build has notices of its own
        del out["legal:notices"][language][2:]
    return out


def save(database):
    """The Django file as a database of the Rust build: its tables only, its way of writing times."""
    database.unlink(missing_ok=True)
    new = sqlite3.connect(database)
    new.executescript((ROOT / "src" / "schema.sql").read_text(encoding="utf-8"))
    new.execute("PRAGMA foreign_keys=OFF")
    new.execute("ATTACH ? AS old", [str(work / "data" / "unlist.sqlite3")])
    tables = [row[0] for row in new.execute("SELECT name FROM sqlite_schema WHERE type='table'")]
    for table in tables:
        if table.startswith("sqlite_") or table == "operator":
            continue
        columns = list(new.execute(f'PRAGMA table_info("{table}")'))
        names = ", ".join(f'"{column[1]}"' for column in columns)
        values = ", ".join(
            f"replace(\"{column[1]}\", ' ', 'T') || 'Z'" if column[2] == "datetime" else f'"{column[1]}"'
            for column in columns
        )
        new.execute(f'INSERT INTO "{table}" ({names}) SELECT {values} FROM old."{table}"')
    new.execute("PRAGMA user_version=1")
    new.commit()
    new.execute("DETACH old")
    new.execute("VACUUM")
    new.close()


if __name__ == "__main__":
    golden = ROOT / "tests" / "golden"
    pages = record()
    save(golden / "household.sqlite3")
    out = {"today": NOW.date().isoformat(), "samples": [[sample, seen(sample)] for sample in SAMPLES], "pages": pages}
    (golden / "pages.json").write_text(json.dumps(out, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    shutil.rmtree(work)
    print(len(pages), "pages")
