# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Recorded examples of unlist/llm for tests/llm.rs: what is redacted, what each job sends, which
addresses are local and how answers are read.

    UNLIST_TESTING=1 UNLIST_DATA_DIR=$(mktemp -d) UNLIST_KEY_FILE=$(mktemp -u) \
    PYTHONDONTWRITEBYTECODE=1 python tools/golden/llm.py
"""

import io
import json
import logging
import os
import random
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
os.environ.setdefault("DJANGO_SETTINGS_MODULE", "unlist.settings")

import django  # noqa: E402

django.setup()
logging.disable(logging.CRITICAL)

from django.conf.locale import LANG_INFO  # noqa: E402

from unlist.llm import client, endpoint, fetch, jobs  # noqa: E402
from unlist.llm.models import LlmSettings  # noqa: E402
from unlist.llm.redaction import Redactor  # noqa: E402

TARGET = ROOT / "tests/golden/llm.json"
rng = random.Random(2027)

FIRST = ["Jana", "Jürgen", "Anne-Marie", "Zoë", "Bo", "Max", "ÉLODIE", "Lars", "Maria", "Anna Maria", "Özgür", "Ann"]
LAST = ["Müller", "Schmidt-Rüßel", "O'Neil", "Li", "de la Cruz", "Example", "MAIER", "Weiß", "Maria", "Mann", "Øst"]
DOMAINS = ["example.org", "post.test", "bücher.example"]
DETAILS = [
    "CN-4471-9902", "14.02.1987", "Hauptstr. 1\r\n10115 Berlin", "42", "Müller", "Old Street 1\n12345 Town", "abc",
    "+49 30 1234567", "(a.b)*", "a|b", "$100", "{{NAME}}", "DE89 3704 0044", "  spaced  ", "Jana", "ß-12",
]
REFERENCES = ["", "U-7KQ3", "U-ABCD"]
FILLER = [
    "Dear", "Ms", "hello", "und", "Straße", ",", ".", ":", "(", ")", "<", ">", "\n", "\n\n", "> ", "-", "_", "'",
    "{{NAME}}", "{{EMAIL_2}}", "{{DETAIL_9}}", "{{REFERENCE}}", "{{name}}", "{{", "}}", "🙂", "é", "\u0301", "42",
    "Alexander", "Subject:", "On 3 March 2025 x wrote:",
]


def person():
    name = f"{rng.choice(FIRST)} {rng.choice(LAST)}"
    if rng.random() < 0.1:
        name = rng.choice(["", "Bo", f"  {name}\t Junior ", rng.choice(FIRST), "Li-Bo Xu"])
    plain = "".join(char for char in name.lower() if char.isalnum()) or "x"
    emails = [f"{plain}{rng.choice(['', '.q', '+a'])}@{rng.choice(DOMAINS)}" for _ in range(rng.randint(0, 3))]
    details = rng.sample(DETAILS, rng.randint(0, 4))
    return {"name": name, "emails": emails, "details": details, "reference": rng.choice(REFERENCES)}


def disguise(value):
    return rng.choice(
        [str, str, str.upper, str.lower, str.title, lambda v: v + "s", lambda v: "x" + v, lambda v: v + "_",
         lambda v: v + "9", lambda v: v[:-1], lambda v: v + v]
    )(value)


def text_about(who):
    own = [who["name"], *who["name"].split(), *who["name"].replace("-", " ").split(), *who["emails"],
           *who["details"], who["reference"]]
    pieces = [
        disguise(rng.choice(own)) if own and rng.random() < 0.45 else rng.choice(FILLER)
        for _ in range(rng.randint(0, 25))
    ]
    return "".join(piece + rng.choice([" ", " ", " ", "", "\n", "\r\n"]) for piece in pieces)


def redaction():
    found = []
    for _ in range(1200):
        who = person()
        redactor = Redactor.build(**who)
        text = text_about(who)
        redacted = redactor.redact(text)
        answer = redacted.replace("{{", "{", rng.randint(0, 1))
        with mock.patch.object(jobs.Redactor, "for_subject", return_value=redactor):
            reply = jobs.reply_text(SimpleNamespace(subject=None, body=text))
        found.append(
            {
                **who,
                "text": text,
                "values": list(redactor.values.items()),
                "redacted": redacted,
                "restored": redactor.restore(redacted),
                "typed": redactor.restore(text),
                "answer": answer,
                "missing": sorted(redactor.missing_in(redacted, answer)),
                "reply": reply,
            }
        )
    return found


# --- What the jobs send ------------------------------------------------------------------------


def settings(base_url="http://localhost:11434/v1"):
    return LlmSettings(enabled=True, base_url=base_url, model="llama3.1", is_remote=None)


REMOTE = settings("https://api.provider.example/v1")
REMOTE.remote_notice_accepted_at = "yes"


def run(job, answer):
    """``job``'s result and the request bodies it sent, the model answering ``answer``."""
    sent = []

    def urlopen(request, timeout):
        sent.append(json.loads(request.data))
        return io.BytesIO(json.dumps({"choices": [{"message": {"content": answer}}]}).encode())

    with mock.patch.object(client, "urlopen", urlopen):
        result = job()
    return result, sent


def sorting(who, sender_name, domain, line, answer, current=None):
    item = SimpleNamespace(display_name=sender_name, domain=domain, evidence="none", strongest_subject=line, subject=0)
    with mock.patch.object(jobs.Redactor, "for_subject", return_value=Redactor.build(**who)):
        return run(lambda: jobs.sort_leftover(item, current or settings()), answer)


def draft(who, lang, subject_line, body, sender):
    case = SimpleNamespace(organization=lang, subject=0, reference=who["reference"])
    status = SimpleNamespace(AWAITING_APPROVAL="awaiting")
    return SimpleNamespace(
        status="awaiting", Status=status, case=case, lang="--", subject_line=subject_line, body=body, sender=sender
    )


def adapting(who, lang, subject_line, body, sender, answer):
    # for_subject adds the draft's sender and the Case's reference to what Unlist holds.
    def for_subject(subject, *, emails=(), reference=""):
        return Redactor.build(
            name=who["name"], emails=[*who["emails"], *emails], details=who["details"], reference=reference
        )

    with (
        mock.patch.object(jobs.Redactor, "for_subject", side_effect=for_subject),
        mock.patch.object(jobs.drafting, "request_language", return_value=lang),
    ):
        return run(lambda: jobs.adapt_draft(draft(who, lang, subject_line, body, sender), settings()), answer)


def replying(who, body, answer, current=None):
    reply = SimpleNamespace(subject=0, body=body)
    with mock.patch.object(jobs.Redactor, "for_subject", return_value=Redactor.build(**who)):
        return run(lambda: jobs.suggest_reply_outcome(reply, current or settings()), answer)


def finding(page, answer):
    with mock.patch.object(fetch, "page_text", return_value=page):
        return run(lambda: jobs.find_privacy_contact("https://shop.example/p", settings()), answer)


def requests():
    found = []
    for index in range(20):
        who = person()
        line, body = text_about(who)[:200], text_about(who)
        name, domain = rng.choice([("Shop", "shop.example"), ("", "x.example"), ("Ü GmbH", ""), ("N" * 600, "d.de")])
        if index == 0:
            line = "Ü" * 700
        _, sent = sorting(who, name, domain, line, "{}")
        found.append({"job": "sort", "who": who, "name": name, "domain": domain, "line": line, "sent": sent})
        lang = rng.choice(["fr", "it", "pl", "el", "zz", "nds", "pt"])
        sender = who["emails"][0] if who["emails"] else "me@sender.test"
        _, sent = adapting(who, lang, line, body, sender, "x")
        given = {"who": who, "lang": lang, "line": line, "body": body, "sender": sender, "sent": sent}
        found.append({"job": "adapt", **given})
        _, sent = replying(who, body, "{}")
        found.append({"job": "reply", "who": who, "body": body, "sent": sent})
        _, sent = finding(body, "{}")
        found.append({"job": "contact", "page": body, "sent": sent})
    return found


def languages():
    codes = [code for code in LANG_INFO if len(code) in (2, 3) and "name" in LANG_INFO[code]]
    return {code: jobs.language_name(code) for code in sorted(codes) + ["zz", "xyz"]}


# --- Reading answers ---------------------------------------------------------------------------

ANSWERS = [
    "", "no json here", "{", "}", "{}", "[]", "[1, 2]", '"{"', "null", '{"a": 1}', 'Sure! ```json\n{"a": 1}\n```',
    'first {broken then {"a": 2} and {"a": 3}', '{"a": {"b": [1, {"c": "}"}]}}', '[{"in": "a list"}]',
    '{"a": "line\nbreak"}', '{"a": 1,}', "{'a': 1}", '{"a": 1} trailing {', '{"a": 1, "a": 2}',
    '{"a":' + "[" * 30_000, '{"a":' * 100 + "1" + "}" * 100, "{{{{{{", '{"ü": "🙂 \\u00fc"}',
    '```\n{"evidence": "bulk"}\n```', '{"evidence": "account", "reason": "welcome mail"}',
    '{"evidence": "  Transaction ", "reason": "  a\\n\\n b  "}', '{"evidence": "order_markup"}',
    '{"evidence": "none"}', '{"evidence": 5}', '{"evidence": null, "reason": "x"}',
    '{"evidence": "bulk", "reason": ' + json.dumps("long " * 200) + "}", '{"evidence": "bulk", "reason": 7}',
    '{"outcome": "none"}', '{"outcome": "bounce"}', '{"outcome": "REMOVED", "reason": "erased"}',
    '{"outcome": "removed"}', '{"outcome": "refused", "reason": "tax"}', '{"outcome": "extension_announced"}',
    '{"outcome": "nothing_held", "reason": ": "}', '{"outcome": "listing_found"}',
    '{"outcome": "id_or_details_asked"}', '{"outcome": "clarification_asked"}', '{"outcome": "approve"}',
    '{"email": "dpo@shop.example", "address": " A \\n\\n B \\r\\n C ", "webform": "https://x.example/f"}',
    '{"email": "mailto:dpo@shop.example ", "address": "", "webform": "javascript:alert(1)"}',
    '{"email": "not an email", "address": "", "webform": "http://nodot"}', '{"address": "Only\\u2028lines"}',
    '{"webform": "https://a.b c"}', '{"email": null, "address": null, "webform": null}',
]
REPLIES = [
    "We have now erased your account. You will stay on our suppression list.",
    "We cannot delete your invoices because we must retain them for 10 years under § 147 AO.\n> quoted",
    "We extend the deadline by two months because of the number of requests.",
    "Gelöscht.\n\nAm 1. März schrieb Jana:\n> Nicht löschen",
]
TRANSLATIONS = [
    "Subject: Bonjour {{REFERENCE}}\n\nCorps {{NAME}}", "```\nSubject: x\n\ny\n```", "```text\nSubject: x\ny\n```",
    "**Subject**: Objet\n\n\nTexte\n\n\n", "Objet : demande [{{REFERENCE}}]\nTexte", "Objet : demande\nTexte",
    "Subject: only", "Subject: x\n\n   \n", "no colon\nbody", "Subject:\nbody", "  SUBJECT :  a   b  \n  body  ",
    "Here is it:\nSubject: x\n\ny", "",
]


def answers():
    who = {"name": "Jana Müller", "emails": ["jana@example.org"], "details": [], "reference": "U-7KQ3"}
    found = []
    for answer in ANSWERS:
        try:
            parsed, nested = client.parse_json_object(answer), False
        except client.LlmError as error:
            parsed, nested = None, "nested" in str(error)
        sort, _ = sorting(who, "S", "s.example", "line", answer)
        outcomes = []
        for body in REPLIES:
            for current in (settings(), REMOTE):
                suggestion, _ = replying(who, body, answer, current)
                outcomes.append(
                    suggestion
                    and [
                        suggestion.outcome,
                        suggestion.note,
                        suggestion.exception,
                        suggestion.suppression_confirmed,
                        suggestion.with_reasons,
                    ]
                )
        contact, _ = finding("page", answer)
        found.append(
            {
                "answer": answer,
                "object": parsed,
                "nested": nested,
                "sort": sort and [sort.evidence, sort.reason],
                "outcomes": outcomes,
                "contact": contact and [contact.email, contact.address, contact.webform, contact.reason],
            }
        )
    return {"replies": REPLIES, "found": found}


def translations():
    redactor = Redactor.build(name="Jana Müller", reference="U-7KQ3")
    return [[answer, jobs._split_email(answer)] for answer in TRANSLATIONS], list(redactor.values.items())


# --- Local or remote ---------------------------------------------------------------------------


def local():
    hosts = [
        "", ".", "localhost", "LOCALHOST.", "a.localhost", "localhost.example.com", "ollama", "gpu-box.local",
        "llm.lan", "x.internal", "r.home.arpa", "home.arpa", "evil.local.example.com", "api.openai.com",
        "host.docker.internal", "127.0.0.1", "127.5.6.7", "10.1.2.3", "172.16.0.1", "172.31.255.254", "172.32.0.1",
        "192.168.1.20", "192.169.0.1", "11.0.0.1", "8.8.8.8", "169.254.1.1", "100.64.0.1", "0.0.0.0", "::1",
        "[::1]", "::", "fd12:3456::1", "fc00::", "fe80::1", "fe80::1%eth0", "fd00::1%eth0", "2001:db8::1",
        "::ffff:192.168.0.5", "::ffff:8.8.8.8", "127.1", "192.168.01.1", "ü", "bücher.example", "2130706433",
        "134744072", "0x08080808",
    ]
    for _ in range(300):
        octets = [rng.choice([0, 10, 127, 172, 192, 168, 16, 31, 32, 255, rng.randint(0, 255)]) for _ in range(4)]
        hosts.append(".".join(map(str, octets)))
        hosts.append(":".join(rng.choice(["", "0", "1", "fc00", "fd00", "fe80", "2001"]) for _ in range(3)) + "::1")
    urls = [
        "", "not a url", "http://localhost:11434/v1", "http://LOCALHOST./v1", "http://[::1]:11434/v1",
        "http://[::ffff:192.168.0.5]/v1", "https://api.openai.com/v1", "localhost:11434/v1", " http://ollama:11434/v1 ",
        "https://API.Mistral.AI./v1", "http://8.8.8.8/v1?x=1#y", "http://localhost.example.com", "//ollama/v1",
        "http://", "http:///v1", "https://[2001:db8::1]:8/v1",
    ]
    return {
        "hosts": [[host, endpoint.is_local_host(host)] for host in hosts],
        "urls": [[url, endpoint.host_of(url), endpoint.chat_url(url)] for url in urls],
    }


data = {
    "redaction": redaction(),
    "requests": requests(),
    "languages": languages(),
    "answers": answers(),
    "translations": translations(),
    "local": local(),
    "sends": [[str(job), str(sent)] for job, sent in jobs.SENDS],
    "common": str(jobs.COMMON),
}
TARGET.write_text(json.dumps(data, ensure_ascii=False, separators=(",", ":")) + "\n", encoding="utf-8")
print(TARGET, TARGET.stat().st_size)
