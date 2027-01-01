# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
# ruff: noqa: E501 (lists of examples)
"""Record what the Python code reads in many messages, for `tests/mail.rs`.

    python tools/golden/mail.py                        # writes tests/golden/*.json
    python tools/golden/mail.py --count 50000 --seed 7 --out /tmp/more   # a larger comparison

Messages are written as Latin-1 text, one character per byte. The dates in them are before 2026,
because a date in the future counts as none.
"""

import argparse
import base64
import datetime
import email
import email.policy
import hashlib
import json
import mailbox
import os
import quopri
import random
import re
import sys
import tempfile
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
os.environ.setdefault("UNLIST_TESTING", "1")
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "unlist.settings")

import django  # noqa: E402

django.setup()

from unlist.cases import replies  # noqa: E402
from unlist.cases.tests import mail as reply_mail  # noqa: E402
from unlist.cases.tests import test_replies  # noqa: E402
from unlist.mail import psl, scanner  # noqa: E402
from unlist.mail.tests import test_imap, test_psl, test_scanner  # noqa: E402
from unlist.organizations import domains  # noqa: E402

OWN = ["alex@own.example"]
FIXTURE = ROOT / "unlist/mail/tests/fixtures/discovery.mbox"


# --- The messages of the Python tests ---


def test_messages():
    """Every message the Python tests make, caught on its way into the code under test."""
    import unittest

    caught = []

    def catch(module, name):
        original = getattr(module, name)

        def wrapped(message, *args, **kwargs):
            try:
                caught.append(message.as_bytes())
            except Exception:
                pass
            return original(message, *args, **kwargs)

        return mock.patch.object(module, name, wrapped)

    names = ["AuthenticationResultsTests", "BulkTests", "EvidenceTests", "SkipTests", "ResultTests", "RawHeaderTests"]
    suite = unittest.TestSuite()
    for name in names:
        suite.addTests(unittest.defaultTestLoader.loadTestsFromTestCase(getattr(test_scanner, name)))
    with catch(scanner, "scan"):
        unittest.TextTestRunner(stream=open(os.devnull, "w")).run(suite)
    for raw in caught:
        if b"utf-7" not in raw and b"unicode-escape" not in raw:  # read differently on purpose
            yield raw, None
    for number in range(1, 8):
        yield test_imap.message(number), None
    box = mailbox.mbox(FIXTURE, create=False)
    for key in box.iterkeys():
        yield box.get_bytes(key), box.get_message(key).get_from()
    box.close()

    make = reply_mail.make_message
    fixed = {"message_id": "<m@acme.example>"}
    bodies = [text for text, _ in RULE_TEXTS]
    for body in bodies:
        yield make(body=body, **fixed).as_bytes(), None
    html = "<html><head><style>p{}</style></head><body><p>We do not hold any data about you.</p>"
    html += "<blockquote>Your request text</blockquote></body></html>"
    yield make(body=None, html=html, **fixed).as_bytes(), None
    yield make(html=html, **fixed).as_bytes(), None
    yield make(attachments=[("export.csv", b"name,email\nAlex,a@b.example\n", "text/csv")], **fixed).as_bytes(), None
    yield make(attachments=[("Köln.pdf", b"%PDF\0\1", "application/pdf")], **fixed).as_bytes(), None
    for subject in ["[Ticket#88213] Re: Access request [Ref U-7KQ3]", "Your case u-7kq3", "Out of Office: x",
                    "Abwesenheitsnotiz: [Ref U-7KQ3]", "Re: [Ref U-ZZZZ]"]:  # fmt: skip
        yield make(subject=subject, authenticated_for="acme.example", **fixed).as_bytes(), None
    for headers in [{"Auto-Submitted": "auto-replied"}, {"X-Autoreply": "yes"}, {"Precedence": "auto_reply"},
                    {"X-Autorespond": ""}, {"List-Unsubscribe": "<mailto:u@acme.example>"}]:  # fmt: skip
        yield make(headers=headers, **fixed).as_bytes(), None
    yield (
        make(in_reply_to="<d1@example.org>", references="<Other@x.example> <d1@example.org>", **fixed).as_bytes(),
        None,
    )
    for action in ["failed", "delayed", "delivered"]:
        yield reply_mail.delivery_report("<d1@example.org>", "Access [Ref U-7KQ3]", action).as_bytes(), None
    codes = " ".join(f"U-{a}{b}ZZ" for a in "ABCDEFGH" for b in "ABCDEFGH")
    yield reply_mail.delivery_report("<d1@example.org>", codes).as_bytes(), None


def rule_texts():
    """The texts of the Python tests for the keyword rules."""
    source = Path(test_replies.__file__).read_text(encoding="utf-8")
    source = source[source.index("class RulesTests") : source.index("class MailboxModeTests")]
    for literal in re.findall(r'"(?:[^"\\\n]|\\.)*"', source):
        text = json.loads(literal)
        if " " in text:
            yield text


RULE_TEXTS = [(text, "") for text in rule_texts()]
SUBJECTS_OF_RULES = ["", "Re: request", "Ticket ID 12345", "AW: Auskunftsersuchen nach Art. 15 DSGVO [Ref U-7KQ3]"]


# --- Generated messages ---

NAMES = [
    "Shop",
    "Müller & Söhne",
    "Zoë",
    "Łódź Sklep",
    "食品 店",
    "Big, Shop",
    'A "B" C',
    "x (y) z",
    "",
    "a\\b",
    "Shop.de",
]
HOSTS = ["shop.example", "mail.shop.example", "gmail.com", "web.de", "vodafone.de", "info.vodafone.de", "a_b.shop.example",
         "co.uk", "shop.co.uk", "evil.example", "xn--mller-kva.example", "shop.example.", "someone.github.io", "[192.0.2.1]",
         "SHOP.Example", "hotmail.co.uk", "localhost", "a..b"]  # fmt: skip
LOCALS = ["hello", "orders", "rechnung", "no-reply", "noreply", "security", "ann.b", '"a b"', "mailer-daemon", "MAILER-DAEMON",
          "postmaster", "", "bestellung-x", "a@b"]  # fmt: skip
SUBJECTS = ["Ihre Bestellung", "Your order #12 has shipped", "Re: Rechnung", "Welcome to Shop", "Hello", "Neue Anmeldung bei Ihrem Konto",
            "Änderungen unserer AGB", "Abwesenheitsnotiz", "Out of office", "[Ref U-7KQ3] Auskunft", "Łódź zamówienie", "注文 確認",
            "", "Monatsabrechnung", "AW: Auskunft U-7KQ3 U-ABCD", "Fwd: Konto", "Größe: 5 €", "100 % =?= sure", "Ваш заказ"]  # fmt: skip
CHARSETS = ["utf-8", "UTF-8", "iso-8859-1", "iso-8859-15", "windows-1252", "windows-1251", "iso-8859-2", "iso-2022-jp", "shift_jis",
            "gb2312", "big5", "koi8-r", "us-ascii", "euc-kr", "x-unknown", "utf-16"]  # fmt: skip
AUTH = [
    "mx.example.net; dmarc=pass header.from={d}", "mx.example.net; dkim=pass header.d={d}",
    "mx.example.net; dkim=pass header.i=@mail.{d}; spf=pass smtp.mailfrom=x@{d}",
    "mx.example.net; dkim=pass header.d={d}; dmarc=fail header.from={d}",
    "mx.example.net; dkim=pass header.d={d}; dmarc=none header.from={d}", "mx.example.net; none",
    "mx.google.com;\r\n       dkim=pass header.i=@{d} header.s=s1 header.b=Ab+c;\r\n       dmarc=pass (p=NONE sp=NONE) header.from={d}",
    "spf=pass (sender IP is 192.0.2.1) smtp.mailfrom={d}; dkim=pass (signature was verified) header.d={d};dmarc=pass action=none header.from={d};compauth=pass reason=100",
    'mx.example.net; spf=pass smtp.mailfrom="x dmarc=pass header.from={d} y"@evil.example',
    'mx.example.net; spf=pass (of "x) dmarc=pass header.from={d} ("@evil.example) smtp.mailfrom=x',
    "mx.example.net; dmarc=pass", "mx.example.net; dmarc=pass header.from=", "mx 1; dmarc = PASS header.from = \"{d}\"",
    "mx.example.net; dmarc/1=pass header.from={d}", "mx; dkim=pass header.d=example", "mx; dkim=pass header.d=com",
]  # fmt: skip
AUTH_PIECES = ["mx.example.net", ";", " ", "  ", "\r\n ", "\t", "=", " = ", '"', "\\", '\\"', "(", ")", "dkim=pass", "dmarc=pass", "dmarc=fail",
               "dmarc=none", "dmarc=temperror", "spf=pass", "header.d=", "header.from=", "header.i=@", "{d}", "evil.example", "<{d}>", "x@{d}", "reason=",
               "(p=NONE)", "a", ".", "/1", "DKIM", "pass", "\xe4", "\x0b", "\x1c", ",", "'", "smtp.mailfrom=", '"x y"']  # fmt: skip
DATES = ["Mon, 03 Mar 2025 10:15:00 +0100", "3 Mar 2025 10:15 GMT", "Mon,03 Mar 2025 10:15:00 -0500", "03-Mar-25 10:15:00 PST",
         "Monday, 03-Mar-25 10:15:00 GMT", "Mar 3 2025 10:15:00", "Mon Mar  3 10:15:00 2025", "Sat, 29 Feb 2024 23:59:59 +1400",
         "Sat, 29 Feb 2023 10:00:00 +0000", "someday", "", "Thu, 01 Jan 1970 00:00:00 +0000", "31 Dec 1989 23:59:59 +0000", "1 Jan 1990 00:00:00 +0000",
         "Mon, 3 Mar 2025 24:00:00 +0000", "Mon, 3 Mar 2025 10.15.00 +0000", "Mon, 3 Mar 2025 10:15:60 +0000", "3 Mar 99 10:15:00 EST",
         "3 Mar 2025 10:15:00 +9999", "3 Mar 2025 10:15:00 -0000", "3 Mar 2025 10:15:00 (CET)", "3 March, 2025, 10:15:00, +0100", "3 Mar 2025 10:15:00+0100",
         "2025-03-03T10:15:00Z", "Mon, 03 Mar 2025 10:15:00 +0100 (CET)", "3 M\xe4r 2025 10:15:00", "Mon, 32 Jan 2025 10:15:00", "3 Mar 20250 10:15:00"]  # fmt: skip
HTML = [
    '<html><body><script type="application/ld+json">{"@type": "Order", "n": "1"}</script><p>Danke</p></body></html>',
    '<div itemscope itemtype="http://schema.org/Order"><span>1</span></div>', "<p>Hallo &amp; <b>willkommen</b><br>Gr&uuml;&szlig;e&nbsp;!</p>",
    '<script type="application/ld+json">{"@graph": [{"@type": ["Thing", "http://schema.org/FlightReservation"]}]}</script>',
    '<SCRIPT TYPE=application/ld+json>{"@type": "Invoice", broken</SCRIPT>', '<script type="application/ld+json">{"@type": "Person"}</script>',
    "<p>Ihre Daten wurden gel\xf6scht.</p><blockquote><p>Bitte l\xf6schen<br>Danke</blockquote>", "<ul><li>eins<li>zwei</ul><!-- x > y --><p title='a>b'>drei</p>",
    "a < b &copy 2024 &#8364; &#x20AC &#128; &unknown; & &#1; &lt;p&gt;", "<head><title>T</title><style>p{}</style></head><p>Hi</p>", "<p>offen", "<p class='x>zu",
    "x<br/>y<hr />z<p/>", "<textarea>&lt;b&gt;</textarea><![CDATA[ x ]]>y<!DOCTYPE html>z<?pi ?>w</>v</ x>u",
]  # fmt: skip
ID_SUBJECT = [
    "<a@b.example>",
    "<A.1@Mail.Example> <b@c.example>",
    "a@b.example c@d.example",
    "",
    "<no-at>",
    "garbage",
    "<a@b.example>\r\n\t<c@d.example>",
]


class Maker:
    def __init__(self, seed):
        self.rng = random.Random(seed)

    def pick(self, options):
        return self.rng.choice(options)

    def chance(self, probability):
        return self.rng.random() < probability

    def in_charset(self, text, chance):
        """A charset that can hold the text, or a label nobody knows, and the bytes."""
        charset = self.pick(CHARSETS) if self.chance(chance) else "utf-8"
        try:
            return charset, text.encode(charset)
        except LookupError:
            return charset, text.encode("utf-8")
        except UnicodeError:
            return "utf-8", text.encode("utf-8")

    def words(self, text):
        """A header text as encoded words, raw bytes, or a mix, sometimes broken. Gives bytes."""
        how = self.rng.random()
        charset, data = self.in_charset(text, 0.6)
        if how < 0.25:
            return data
        if how < 0.35:
            return text.encode("latin-1", "replace")
        size = self.pick([1000, 7, 20])
        out = []
        for start in range(0, max(len(data), 1), size):
            piece = data[start : start + size]
            if self.chance(0.5):
                coded = base64.b64encode(piece).decode()
                if self.chance(0.1):
                    coded = coded.rstrip("=") if self.chance(0.5) else coded[:-1]
                out.append(f"=?{charset}?{self.pick('bB')}?{coded}?=")
            else:
                coded = "".join(
                    chr(b) if chr(b).isalnum() and b < 128 else "_" if b == 32 else f"={b:02X}" for b in piece
                )
                out.append(f"=?{charset}?{self.pick('qQ')}?{coded}?=")
        if self.chance(0.2):
            out.insert(self.rng.randrange(len(out) + 1), self.pick(["plain", "(x)", "ü", "=?utf-8?q?", "?=", "a=b"]))
        return self.pick([" ", " ", "\r\n ", "", "\n\t", "  "]).join(out).encode("utf-8")

    def sender(self):
        address = f"{self.pick(LOCALS)}@{self.pick(HOSTS)}" if self.chance(0.7) else f"{self.pick(LOCALS)}@shop.example"
        name = self.pick(NAMES)
        quoted = '"' + name.replace("\\", "\\\\").replace('"', '\\"') + '"'
        forms = [
            lambda: self.words(name) + f" <{address}>".encode(), lambda: quoted.encode() + f" <{address}>".encode(),
            lambda: address.encode(), lambda: f"<{address}>".encode(), lambda: f"{address} ({name})".encode(),
            lambda: f"bob@evil.example <{address}>".encode(), lambda: f'"bob@evil.example" <{address}>'.encode(),
            lambda: f"Group: {address}, b@shop.example;".encode(), lambda: f"{name} <{address}>, B <b@evil.example>".encode(),
            lambda: f"<@relay.example:{address}>".encode(), lambda: f"{name} <{address}".encode(), lambda: f"{address}@evil.example".encode(),
            lambda: f"{name} (c <b@evil.example> (d)) <{address}>".encode(), lambda: f"({name} <{address}>".encode(), lambda: self.soup(ADDRESS_PIECES),
        ]  # fmt: skip
        form = forms[0] if self.chance(0.4) else self.pick(forms)
        return form(), address

    def soup(self, pieces, domain="shop.example"):
        chosen = self.rng.choices(pieces, k=self.rng.randint(1, 14))
        return "".join(chosen).replace("{d}", domain).encode("latin-1", "replace")

    def part(self, depth=0):
        """(headers, body) of one MIME part."""
        kind = self.rng.random()
        eol = self.eol
        if depth < 3 and kind < (0.45 if depth == 0 else 0.25):
            return self.multipart(depth, eol)
        if depth and kind < 0.35:
            inner = self.message(depth + 1)
            head = f"Content-Type: {self.pick(['message/rfc822', 'message/rfc822', 'text/rfc822-headers', 'message/global'])}"
            if self.chance(0.4):
                head += f'{eol}Content-Disposition: attachment; filename="{self.pick(["mail.eml", "x y.eml"])}"'
            return head.encode(), inner
        if kind < 0.6:
            text, mime = self.pick(HTML), "text/html"
        elif kind < 0.9 or not depth:
            text, mime = self.pick(BODIES), "text/plain"
        else:
            return self.attachment(eol)
        charset, data = self.in_charset(text, 0.3)
        if self.chance(0.1):
            data += b"\xff\xfe\x80"
        data = data.replace(b"\n", eol.encode()) if charset != "utf-16" else data
        name = self.pick(["Content-Type", "content-type", "CONTENT-TYPE"])
        mark = self.pick(
            [
                f"; charset={charset}",
                f'; charset="{charset}"',
                f";{eol} charset={charset}",
                "",
                f"; format=flowed; charset={charset}",
            ]
        )
        head = f"{name}: {self.pick([mime, mime, mime, mime.upper()])}{mark}"
        if self.chance(0.06):
            head = self.pick(["", "Content-Type: text", "Content-Type: text/html/x", "X-Nothing: 1"])
        if self.chance(0.1):
            head += f"{eol}Content-Disposition: {self.pick(['inline', 'attachment', 'attachment; filename=a.html', 'ATTACHMENT'])}"
        return self.encoded(head, data, eol)

    def encoded(self, head, data, eol):
        how = self.pick(
            ["", "", "7bit", "8bit", "base64", "base64", "quoted-printable", "quoted-printable", "x-strange", "BASE64"]
        )
        if how:
            head += f"{eol if head else ''}Content-Transfer-Encoding: {how}"
        if how.lower() == "base64":
            data = base64.encodebytes(data).replace(b"\n", eol.encode())
        elif how == "quoted-printable":
            data = quopri.encodestring(data)
            if self.chance(0.1):
                data += self.pick([b"=4", b"=ZZ", b"=c3=a4"])
        return head.encode(), data

    def attachment(self, eol):
        mime = self.pick(
            [
                "application/pdf",
                "image/png",
                "application/octet-stream",
                "text/csv",
                "application/zip",
                "application/x-thing",
            ]
        )
        name = self.pick(["daten.pdf", "Meine Daten.zip", "export.csv", "a;b.txt", "x"])
        names = [
            f'; filename="{name}"', "", f"; filename={name.split()[0].split(';')[0]}", "; filename*=utf-8''K%C3%B6ln.pdf", "; filename*=iso-8859-1'de'K%F6ln.pdf",
            '; filename="=?utf-8?q?K=C3=B6ln.pdf?="', "; filename*0=lang; filename*1=name.pdf", f'; FileName = "{name}"', '; filename="a\\"b.pdf"',
        ]  # fmt: skip
        head = f"Content-Type: {mime}"
        if self.chance(0.3):
            head += f'; name="{name}"'
        if self.chance(0.8):
            head += f"{eol}Content-Disposition: {self.pick(['attachment', 'attachment', 'inline'])}{self.pick(names)}"
        if self.chance(0.3):
            head += f"{eol}Content-ID: <i1@x>"
        return self.encoded(head, self.rng.randbytes(self.rng.randint(0, 20)).replace(b"\r", b""), eol)

    def multipart(self, depth, eol):
        boundary = self.pick(["b1", "=_x", "a b", "----=_Part_1.2", "b"]) + str(depth)
        kind = self.pick(
            [
                "mixed",
                "alternative",
                "related",
                "digest",
                "report; report-type=delivery-status",
                "report; report-type=x",
            ]
        )
        quote = '"' if " " in boundary or "=" in boundary or self.chance(0.5) else ""
        head = f"Content-Type: multipart/{kind}; boundary={quote}{boundary}{quote}"
        if self.chance(0.04):
            head = self.pick([f"Content-Type: multipart/{kind}", f"Content-Type: multipart/{kind}; boundary=other"])
        parts = [self.part(depth + 1) for _ in range(self.rng.randint(0, 3))]
        if "delivery" in kind or self.chance(0.05):
            parts.append((b"Content-Type: message/delivery-status", self.status(eol)))
            if self.chance(0.7):
                inner = f"From: a@example.org{eol}Subject: Auskunft [Ref U-7KQ3]{eol}Message-ID: <D{self.rng.randint(1, 99)}@example.org>{eol}{eol}Hi".encode()
                parts.append((f"Content-Type: {self.pick(['message/rfc822', 'text/rfc822-headers'])}".encode(), inner))
        out = [self.pick([b"", b"", b"This is a multi-part message."])]
        for headers, body in parts:
            out.append(
                f"--{boundary}{self.pick(['', '', '', ' '])}{eol}".encode()
                + (headers + eol.encode() if headers else b"")
                + eol.encode()
                + body
            )
        end = "" if self.chance(0.05) else f"{eol}--{boundary}--{eol}"
        return head.encode(), eol.encode().join(out) + end.encode()

    def status(self, eol):
        blocks = ["Reporting-MTA: dns; mail.example.org"]
        for _ in range(self.rng.randint(0, 3)):
            action = self.pick(["failed", "Failed", "delayed", "delivered", "relayed", "failed (x)", ""])
            blocks.append(
                f"Final-Recipient: rfc822; p@acme.example{eol}{self.pick(['Action', 'action'])}: {action}{eol}Status: 5.1.1"
            )
        return (eol + eol).join(blocks).encode()

    def message(self, depth=0):
        self.eol = eol = self.pick(["\n", "\n", "\r\n"])
        sender, address = self.sender()
        domain = (
            address.rsplit("@", 1)[1].split(".", address.count(".") - 1 if "mail." in address else 0)[-1]
            or "shop.example"
        )
        headers = []
        for _ in range(self.pick([0, 1, 1, 1, 1, 2])):
            value = (
                self.soup(AUTH_PIECES, domain) if self.chance(0.25) else self.pick(AUTH).replace("{d}", domain).encode()
            )
            headers.append(self.pick([b"Authentication-Results", b"authentication-results"]) + b": " + value)
        headers.append(b"From: " + sender)
        if self.chance(0.03):
            headers.append(b"From: " + self.sender()[0])
        if self.chance(0.95):
            headers.append(b"Subject: " + self.words(self.pick(SUBJECTS)))
        if self.chance(0.95):
            headers.append(b"Date: " + self.pick(DATES[:1] * 9 + DATES).encode("latin-1"))
        if self.chance(0.95):
            headers.append(
                b"Message-ID: "
                + self.pick(
                    [b"<m1@x.example>", b"<M1@x.example>", b"no brackets", b"", b"<\xe4@x>", b"\r\n <folded@x.example>"]
                )
            )
        extras = [
            b"Received: from a.example by mx.example.net; " + self.pick(DATES).encode("latin-1"), b"Received: nonsense", b"Precedence: " + self.pick([b"bulk", b"List", b"first-class", b"auto_reply"]),
            b"List-Id: <news.shop.example>", b"List-Post: <mailto:" + self.pick([b"users@list.example>", b"x@shop.co.uk>", b"NO"]), b"List-Unsubscribe: <https://x/u>",
            b"Auto-Submitted: " + self.pick([b"no", b"auto-generated", b"auto-replied; x=y", b"Auto-Replied", b""]), b"X-Autoreply: yes",
            b"X-Gmail-Labels: " + self.pick([b"Inbox,Spam", b"Papierkorb,Ungelesen", b"Inbox", self.words("Gelöscht,Trash")]),
            b"In-Reply-To: " + self.pick(ID_SUBJECT).encode(), b"References: " + self.pick(ID_SUBJECT).encode(), b"X-Empty:", b"X-Long: " + b"a" * 90 + b"\r\n  b", b"MIME-Version: 1.0",
        ]  # fmt: skip
        headers += self.rng.sample(extras, self.pick([0, 1, 1, 2, 3, 5]))
        if depth == 0 and self.chance(0.06):
            broken = [
                b"no colon here",
                b": empty name",
                b"From x Mon Mar 3 10:15:00 2025",
                b"Space : x",
                b" folded first",
                b"\xe4: x",
                b"X:\rAuthentication-Results: mx; dmarc=pass",
            ]
            headers.insert(self.rng.randrange(len(headers) + 1), self.pick(broken))
        if self.chance(0.3):
            self.rng.shuffle(headers)
        mine = eol
        head, body = self.part(depth)
        if head:
            headers.append(head)
        end = mine.encode()
        return end.join(headers) + end + (b"" if self.chance(0.01) else end) + body

    def mutated(self, raw):
        data = bytearray(raw)
        for _ in range(self.rng.randint(1, 4)):
            at = self.rng.randrange(len(data) + 1)
            how = self.rng.randrange(4)
            if how == 0:
                del data[at : at + self.rng.randint(1, 30)]
            elif how == 1:
                data[at:at] = self.pick(
                    [
                        b"\n",
                        b"\r",
                        b"\r\n\r\n",
                        b"\0",
                        b'"',
                        b"(",
                        b":",
                        b"=",
                        b"\xff",
                        b"--b10",
                        b"<",
                        b">",
                        b"?=",
                        b";",
                        b" ",
                    ]
                )
            elif how == 2 and data:
                data[at % len(data)] = self.rng.randrange(256)
            else:
                data[at:at] = data[at : at + self.rng.randint(1, 60)]
        return bytes(data)


ADDRESS_PIECES = [
    "a",
    "b@shop.example",
    "@",
    "<",
    ">",
    '"',
    "(",
    ")",
    ",",
    ";",
    ":",
    "\\",
    " ",
    ".",
    "shop.example",
    "[",
    "]",
    "\r\n ",
    "Shop",
    "'",
    "<x@evil.example>",
    "=?utf-8?q?a=40b?=",
]
BODIES = [
    "Hallo Alex", "We do not hold any data about you.\n\nOn Mon, Alex wrote:\n> delete my data", "Ihre Daten wurden gelöscht.\n-- \nGrüße", "",
    "We cannot delete your data. We must retain invoices for ten years under § 147 AO. Sorry!", "Bitte senden Sie eine Kopie Ihres Ausweises.", "食品 注文",
]  # fmt: skip


# --- What the Python code makes of them ---


def moment(date):
    return None if date is None else date.astimezone(datetime.UTC).strftime("%Y-%m-%dT%H:%M:%SZ")


def digest(data):
    return hashlib.sha256(data).hexdigest()[:12]


def scanned(message):
    """The fields of the ScanResult that say something; None if the code failed."""
    try:
        found = scanner.scan(message, frozenset(OWN))
    except Exception:
        return None
    result = {name: getattr(found, name) for name in found.__dataclass_fields__}
    result["date"] = moment(found.date)
    return said(result)


def parsed(message, damaged):
    """The fields of the Parsed message, and what else an answer is read for; None if the code failed.

    Without what depends on the parts when the message is damaged: nobody can say what they are then.
    """
    try:
        found = replies.parse(message)
        result = {name: getattr(found, name) for name in found.__dataclass_fields__}
        result["date"] = moment(found.date)
        if found.message_id:
            result["dedup_key"] = found.dedup_key
        if damaged:
            del result["report"], result["auto_reply"]
            return said(result)
        result["report"] = found.report and dict(vars(found.report))
        result["codes"] = found.codes
        result["body"] = body = replies.body_text(message)
        files = replies.file_parts(message)
        result["files"] = [
            # Python writes an attached message anew, so its bytes differ.
            [part.name, part.content_type] + ([] if part.content_type == "message/rfc822" else [digest(part.data)])
            for part in files
        ]
        result["suggestion"] = suggestion(replies.rules_suggestion(found.subject_line, body, has_files=bool(files)))
        return said(result)
    except Exception:
        return None


def said(fields):
    """The fields that say something, to keep the file small."""
    return {name: value for name, value in fields.items() if value not in (None, "", False, [], scanner.NONE)}


def suggestion(found):
    if found is None:
        return None
    return [found.outcome, found.note, found.exception, found.suppression_confirmed, found.with_reasons]


def read(raw, envelope):
    message = mailbox.mboxMessage(raw) if envelope is not None else email.message_from_bytes(raw)
    if envelope is not None:
        message.set_from(envelope)
    return message


def messages(count, seed, mutated):
    for raw, envelope in test_messages():
        yield raw, envelope, False
    maker = Maker(seed)
    for _ in range(count):
        raw, damaged = maker.message(), maker.chance(mutated)
        if damaged:
            raw = maker.mutated(raw)
        envelope = None
        if maker.chance(0.2):
            envelope = maker.pick(["123@xxx Mon Mar 03 09:15:00 +0000 2025", "a@b Mon Mar  3 09:15:00 2025", "", "x"])
        yield raw, envelope, damaged


# --- Texts, domains, mbox files ---


def text_examples(seed):
    maker = Maker(seed)
    words = re.findall(r"\S+", " ".join(text for text, _ in RULE_TEXTS))
    bodies = [text for text, _ in RULE_TEXTS]
    for _ in range(500):
        pieces = [
            maker.pick(words) if maker.chance(0.7) else maker.pick(TRIGGERS) for _ in range(maker.rng.randint(1, 25))
        ]
        bodies.append("".join(piece + maker.pick([" ", " ", " ", " ", "\n", ". ", "\n\n", "\n> "]) for piece in pieces))
    suggestions = []
    for body in bodies:
        subject, files = maker.pick(SUBJECTS_OF_RULES), maker.chance(0.2)
        suggestions.append([subject, body, files, suggestion(replies.rules_suggestion(subject, body, has_files=files))])
    html = list(HTML)
    for _ in range(600):
        html.append("".join(maker.rng.choices(HTML_PIECES, k=maker.rng.randint(1, 15))))
    codes = [
        "".join(maker.rng.choices(["U-", "u-", "7KQ3", "ABCD", "1", "I", " ", "x", "-", "AAAAAAAA", "ä"], k=6))
        for _ in range(200)
    ]
    auth = [maker.soup(AUTH_PIECES).decode("latin-1") for _ in range(1500)]
    return {
        "suggestions": suggestions,
        "strip_quoted": [[body, replies.strip_quoted(body)] for body in bodies[:200]],
        "cited_exception": [[body, replies.cited_exception(body)] for body in bodies[:200]],
        "html_to_text": [[text, replies.html_to_text(text), scanner.html_has_order_markup(text)] for text in html],
        "reference_codes": [[text, replies.reference_codes(text)] for text in codes],
        "authentication_results": [[text, scanner.parse_authentication_results(text)[1]] for text in auth],
    }


TRIGGERS = ["ID", "Ticket-ID", "welche Daten", "Welche Informationen", "meinen Sie", "wir", "gespeichert", "Ihre", "suppression list", "deleted", "your data",
            "nicht", "können", "löschen", "müssen", "aufbewahren", "§ 17", "Art. 17 (3)", "because", "extension", "verlängern", "Frist", "Ausweis", "customer number",
            "no data", "about you", "Auskunft", "anbei", "keine Daten", "Am Montag schrieb Alex:", "On Monday Alex wrote:", "-- Original Message --"]  # fmt: skip
HTML_PIECES = ["<p>", "</p>", "<div class=x>", "<br>", "<br/>", "a", "b ", " ", "\n", "<blockquote>", "</blockquote>", "<li>", "<td>", "<script>", "</script>", "<style>", "</style>",
               "<title>", "</title>", "<textarea>", "</TEXTAREA >", "<!--", "-->", "--!>", "<!-->", "<", ">", "&", "&amp;", "&nbsp", "&auml;", "&notit;", "&#", "&#x", "&#228", ";", "&#xe4;",
               "&copy=1", "&#150;", "&#0;", "&#55296;", "&#99999999;", "<a href='x>y'>", '<a b="', "'", '"', "/", "=", "</", "</ x>", "</>", "<?x>", "<!x>", "<![CDATA[", "]]>", "<a =b>", "<a b = c/>", "<x/y>",
               'itemtype="https://schema.org/Order"', '<script type="application/ld+json">', '{"@type": "Order"}', '{"@type":"HotelReservation"', "[" * 30, "<iframe>", "</iframe>"]  # fmt: skip


def domain_examples(seed):
    maker = Maker(seed)
    hosts = [host for host, _ in test_psl.CASES if host is not None]
    rules = [
        line.split()[0]
        for line in psl.PSL_FILE.read_text(encoding="utf-8").splitlines()
        if line.strip() and line[:2] != "//"
    ]
    for rule in maker.rng.sample(rules, 1500) + [rule for rule in rules if rule[0] in "!*" or not rule.isascii()]:
        name = rule.lstrip("!").replace("*", "w")
        hosts.append(maker.pick(["", "a.", "a.b.", "x.y.z."]) + name)
    hosts += [
        "a." * 200 + "example.com",
        " example.com ",
        "EXAMPLE.Com.",
        "a_b.example.com",
        "x" * 300,
        "...",
        "ex ample.com",
    ]
    values = ["https://news.shop.co.uk/a", "Orders@Mail.Example.COM", "not a domain", "http://u:p@www.shop.de:8080/x?y#z", "//shop.de", "shop.de/path",
              "ftp:shop.de", "mailto:a@shop.de", "www.www.shop.de", "shop", "-a.de", "a-.de", "a.d", "shop.de?x=1", "http://[::1]/", "HTTP://WWW.SHOP.DE", "a//b.de", "x:y//z.de",
              "1http://a.de", "müller.de", "https://www.müller.de/ü", "a..de", "shop.de.", "", "@", "a@b", "a@b.c/d", "someone.github.io", "bounces.sendgrid.net", "shop.co.uk",
              "http://shop.de\\@evil.example/", "a" * 64 + ".de", "a" * 63 + ".de", "a.b.example.co.uk", "co.uk", "gmail.com", "x.hotmail.co.uk"]  # fmt: skip
    values += maker.rng.sample(sorted(domains.ambiguous_domains()), 40)
    values += [
        "".join(
            maker.rng.choices(["a", "shop.de", "://", "//", "/", "@", ":", "http", ".", "www.", "?", "-", " "], k=5)
        )
        for _ in range(300)
    ]
    return {
        "hosts": [
            [host, psl.normalize_host(host), psl.registrable_domain(host), scanner.is_personal_domain(host)]
            for host in hosts
        ],
        "values": [
            [value, domains.normalize_domain(value), domains.registrable_domain(value), domains.is_ambiguous(value)]
            for value in values
        ],
        "candidates": [
            [value, domains.candidates(value)] for value in values if domains.normalize_domain(value) == value
        ],
    }


def mbox_examples(seed):
    maker = Maker(seed)
    lines = [
        b"From a@b Mon Mar  3 09:15:00 2025\n",
        b"From \n",
        b"From x\r\n",
        b"\n",
        b"\n",
        b"\r\n",
        b"Subject: x\n",
        b">From y\n",
        b"from z\n",
        b"text",
        b"text\n",
        b"From",
    ]
    examples = []
    for _ in range(300):
        data = b"".join(maker.rng.choices(lines, k=maker.rng.randint(0, 12)))
        with tempfile.NamedTemporaryFile(suffix=".mbox") as file:
            file.write(data)
            file.flush()
            box = mailbox.mbox(file.name, create=False)
            found = [[box.get_message(key).get_from(), box.get_bytes(key).decode("latin-1")] for key in box.iterkeys()]
            box.close()
        examples.append([data.decode("latin-1"), found])
    return examples


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--count", type=int, default=2000)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--mutated", type=float, default=0.25, help="the part of the messages that is damaged")
    parser.add_argument("--out", type=Path, default=ROOT / "tests/golden")
    options = parser.parse_args()
    random.seed(options.seed)  # the email package draws its boundaries from here
    raws, scans, parses = [], [], []
    for raw, envelope, damaged in messages(options.count, options.seed, options.mutated):
        raws.append([raw.decode("latin-1"), envelope, damaged])
        scans.append(scanned(read(raw, envelope)))
        parses.append(parsed(read(raw, envelope), damaged))
    write(options.out / "messages.json", raws)
    write(options.out / "scanner.json", scans)
    write(options.out / "reply_text.json", parses)
    write(options.out / "mail_texts.json", text_examples(options.seed))
    write(options.out / "domains.json", domain_examples(options.seed))
    write(options.out / "mbox.json", mbox_examples(options.seed))


def write(path, examples):
    path.parent.mkdir(parents=True, exist_ok=True)
    rows = examples if isinstance(examples, list) else None
    with open(path, "w", encoding="utf-8") as file:
        if rows is None:
            json.dump(examples, file, ensure_ascii=False, separators=(",", ":"))
        else:
            file.write(
                "[\n" + ",\n".join(json.dumps(r, ensure_ascii=False, separators=(",", ":")) for r in rows) + "\n]\n"
            )
    print(f"{path.name}: {path.stat().st_size} bytes", file=sys.stderr)


if __name__ == "__main__":
    main()
