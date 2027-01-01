# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Random households with mail, played against the Python build's replies, for tests/replies_stories.rs.

    UNLIST_TESTING=1 UNLIST_DATA_DIR=$(mktemp -d) UNLIST_KEY_FILE=$(mktemp -u) \
    PYTHONDONTWRITEBYTECODE=1 python tools/golden/replies.py             # write tests/golden/replies.json
    ... python tools/golden/replies.py --show 17 23                      # print the state after step 23 of story 17
    ... python tools/golden/replies.py --stories 2000 --out /tmp/more.json   # a larger comparison

It stands on ``cases.py``: its clock, and its steps that open a Case, send and so on. A step is
[minutes since the step before, name, arguments, result, digest]. A message is a list of numbers of
"lines", joined by line feeds. The digest covers every row of the Cases, their events, drafts,
replies and attachments, and every file on the disk by folder, name and SHA-256.

References and Message-IDs are random, so they are replaced right after they are made.

Where Rust does otherwise on purpose, the Python code is changed here to do the same (``patch``).
"""

import argparse
import email
import email.policy
import email.utils
import hashlib
import json
import random
import shutil
import tempfile
from datetime import timedelta
from pathlib import Path

import cases  # sets up Django and the clock
from cases import ROOT, START, Clock, day
from django.db import connection, transaction
from django.utils.translation import override

from unlist import paths
from unlist.cases import jobs, replies, services
from unlist.cases.lifecycle import OUTCOMES
from unlist.cases.models import Case, Draft, Reply
from unlist.core.texts import T
from unlist.organizations.models import Domain, Organization
from unlist.subjects.consent import ConsentRequired
from unlist.subjects.models import Subject

STORIES = 240

# --- What Rust does otherwise on purpose ----------------------------------------------------------


def patch():
    rules = replies.suggest
    original_dismiss, original_note, original_bytes = replies.dismiss, services.add_note, replies._message_bytes
    store = replies.storage.store_attachment

    def suggest(reply):
        """It is known from the start whether files are attached, also for a reply without a Case."""
        found = rules(reply)
        if found is None and replies.file_parts(Mail.message):
            found = replies.rules_suggestion(reply.subject_line, reply.body, has_files=True)
        return found

    def dismiss(reply):
        """The suggestion quotes the text, so it goes with it."""
        original_dismiss(reply)
        Reply.objects.filter(pk=reply.pk).update(
            suggested_outcome="", suggestion_source="", suggestion_note="", suggested_exception="",
            suggested_suppression=None, suggested_with_reasons=None,
        )  # fmt: skip

    def add_note(case, text, **more):
        """The note of a reply kept without an outcome is stored with its values."""
        if isinstance(text, str) and text.startswith("Reply from "):
            reply = Reply.objects.get(pk=more["details"]["reply"])
            sender = reply.from_address or case.organization.name
            text = T("Reply from {sender} attached ({subject}).", sender=sender, subject=reply.subject_line)
        return original_note(case, text, **more)

    def store_attachment(case, name, *rest, **more):
        """The name people see has no folders in front either."""
        return store(case, name.replace("\\", "/").split("/")[-1], *rest, **more)

    replies.storage.store_attachment = store_attachment
    replies.suggest, replies.dismiss, services.add_note = suggest, dismiss, add_note
    # The bytes that came, not what Python writes for them.
    replies._message_bytes = lambda message: getattr(message, "raw", None) or original_bytes(message)
    replies.suggesters[:] = [model]


class Mail:
    message = None  # the one being read


def model(reply):
    """A language model that is sure of itself. The same is in tests/replies_stories.rs."""
    if "beep" in reply.body:
        return replies.Suggestion("refused", "llm", f"Model: {reply.subject_line}", exception="§ 147 AO")
    if "boop" in reply.body:
        return replies.Suggestion("nonsense", "llm", "?")
    return None


def read(text):
    raw = text.encode("latin-1")
    message = email.message_from_bytes(raw, policy=email.policy.compat32)
    message.raw = raw
    return message


# --- The households -------------------------------------------------------------------------------

ORGANIZATIONS = [
    {"name": "ACME Ltd", "email": "privacy@acme.example", "domains": ["acme.example"]},
    {"name": "ACME Sales", "email": "sales@mail.acme.example"},
    {"name": "ACME Shop", "email": "shop@helper.example", "web": "https://www.acme.example/shop?x=1"},
    {"name": "Beta GmbH", "email": "p@beta.example", "claims": ["beta-mail.example"], "request_language": "de"},
    {"name": "Gamma", "email": "gamma@gmail.com", "domains": ["gamma.co.uk"], "relevant_countries": ["gb"]},
    {"name": "Delta", "email": "delta@freshdesk.com", "domains": ["delta.example", "github.io"]},
    {"name": "Händler", "email": "dpo@bröker.example", "broker": True, "claims": ["acme.example"]},
    {"name": "Epsilon", "address": "1 Street", "web": "epsilon.example"},
]
DOMAINS = ["acme.example", "mail.acme.example", "beta.example", "beta-mail.example", "gamma.co.uk", "delta.example",
           "epsilon.example", "gmail.com", "freshdesk.com", "xn--brker-kua.example", "helper.example"]  # fmt: skip


def household(rng):
    people = [("Alex Example", ["Alex@example.org"]), ("Sam Öz", ["sam@example.net", "s.oez@example.net"])]
    organizations = rng.sample(ORGANIZATIONS, rng.randint(4, 7))
    return {
        "lang": rng.choice(["en", "de"]),
        "subjects": [
            {"name": name, "country": "DE", "born": None, "parent": "", "details": [], "consent": True,
             "mailboxes": [[box, "import"] for box in boxes]}
            for name, boxes in people[: rng.choice([1, 2, 2])]
        ],
        "organizations": [{"relevant_countries": ["de"]} | organization for organization in organizations],
    }  # fmt: skip


def move_in(home):
    cases.move_in({**home, "organizations": []})
    for number, fields in enumerate(home["organizations"]):
        fields = dict(fields)
        claims = fields.pop("claims", [])
        organization = Organization.objects.create(slug=f"org{number}", **fields)
        for domain in claims:
            Domain.objects.create(domain=domain, organization=organization)


# --- The mail -------------------------------------------------------------------------------------

BODIES = [
    "We do not hold any personal data about you.",
    "Zu Ihrer Person sind keine Daten gespeichert.\n\nMit freundlichen Grüßen",
    "Please find attached a copy of your personal data.",
    "Wir haben Ihre Anfrage erhalten und melden uns.",
    "Thank you for your message. Your personal data is safe with us.",
    "To verify your identity, please send us a copy of your passport.",
    "Auf welche Daten bezieht sich Ihre Anfrage?",
    "We need to extend the deadline by two further months because of the number of requests.",
    "We cannot delete your data. We must retain invoices for ten years under § 147 AO.",
    "Ihre Daten wurden gelöscht und auf die Sperrliste gesetzt.",
    "Hello",
    "",
    "beep: We have deleted your data.",
    "boop: We have deleted your data.",
    "Thanks.\n\nOn Mon, 3 Mar 2025, Alex wrote:\n> Please delete my data\n> [Ref U-7KQ3]",
]
SUBJECTS = ["Your request", "Ihre Anfrage", "Re: Access request", "", "=?utf-8?q?Gr=C3=BC=C3=9Fe?=", "Ticket ID 123"]
AUTOMATIC = ["Out of Office: your mail", "Abwesenheitsnotiz: Ihre Anfrage", "Automatic reply"]
# No name with a "/": what get_filename() makes of one is not the same in every Python. See tests/replies.rs.
FILES = [
    ("application/pdf", "export.pdf"),
    ("text/csv", "=?utf-8?q?Daten_=C3=BCber_Sie.csv?="),
    ("application/json", ""),
    ("image/png", "C:\\x\\scan.png"),
]


class Postman:
    """Writes the messages. ``kinds`` says how often each comes."""

    def __init__(self, rng, home, seed):
        self.rng, self.home, self.seed, self.count, self.old = rng, home, seed, 0, []

    def drafts(self, subject):
        return list(Draft.objects.filter(case__subject=subject).exclude(message_id="").order_by("id"))

    def write(self, subject):
        rng = self.rng
        if self.old and rng.random() < 0.08:
            return rng.choice(self.old)  # a second copy, perhaps of another Subject's mail
        kinds = {
            self.answer: 7, self.ticket: 3, self.by_domain: 7, self.newsletter: 2, self.bounce: 4,
            self.automatic: 2, self.own: 1, self.forged: 1,
        }  # fmt: skip
        kind = rng.choices(list(kinds), list(kinds.values()))[0]
        text = kind(subject).encode().decode("latin-1")
        self.old.append(text)
        return text

    def date(self):
        rng = self.rng
        when = Clock.now - timedelta(minutes=rng.choice([0, 30, 300, 1500, 3000, 9000]))
        chance = rng.random()
        if chance < 0.06:
            when -= timedelta(days=rng.choice([40, 200, 3000]))
        elif chance < 0.10:
            when += timedelta(days=rng.choice([1, 30]))
        elif chance < 0.13:
            return []
        elif chance < 0.16:
            return ["Date: " + rng.choice(["yesterday", "Mon, 32 Foo 2025 99:99", "Mon, 1 Jan 1970 00:00:00 +0000"])]
        zone = rng.choice([" +0000", " +0000", " +0200", " -0800"])
        return [f"Date: {when:%a, %d %b %Y %H:%M:%S}{zone}"]

    def message(self, sender, subject, more=(), body=None, files=None):
        """``subject`` is the subject line."""
        rng = self.rng
        self.count += 1
        head = [f"From: {sender}", "To: alex@example.org", f"Subject: {subject}", *self.date()]
        if rng.random() < 0.94:
            head.append(f"Message-ID: <M{self.count}.{self.seed}@mail.example>")
        head += more
        if any(line.startswith("Content-Type:") for line in head):
            return "\n".join([*head, "", body])
        body = rng.choice(BODIES) if body is None else body
        files = files if files is not None else rng.sample(FILES, rng.choice([0, 0, 0, 1, 1, 2]))
        plain = ["Content-Type: text/plain; charset=utf-8", "Content-Transfer-Encoding: 8bit", "", body]
        if rng.random() < 0.15:
            html = "<p>" + body.replace("\n\n", "</p><p>") + "</p><blockquote>Your request</blockquote>"
            plain = ["Content-Type: text/html; charset=utf-8", "Content-Transfer-Encoding: 8bit", "", html]
        head.append("MIME-Version: 1.0")
        if not files:
            return "\n".join([*head, *plain, ""])
        parts = ["Content-Type: multipart/mixed; boundary=BB", "", "--BB", *plain]
        for content_type, name in files:
            quoted = name.replace("\\", "\\\\")
            parts += ["--BB", f"Content-Type: {content_type}", "Content-Transfer-Encoding: base64"]
            parts += [
                f'Content-Disposition: attachment; filename="{quoted}"' if name else "Content-Disposition: attachment"
            ]
            parts += ["", rng.choice(["eCx5Cg==", "JVBERi0xLjQK"])]
        return "\n".join([*head, *parts, "--BB--", ""])

    def proof(self, domain):
        """A header that says whether the sender is real."""
        chance = self.rng.random()
        if chance < 0.7:
            return [f"Authentication-Results: mx.example.org; dkim=pass header.d={domain}; dmarc=pass"]
        if chance < 0.85:
            return ["Authentication-Results: mx.example.org; dkim=pass header.d=evil.example; dmarc=fail"]
        return []

    def sender(self, domain=None):
        name = self.rng.choice(["Privacy Team ", "=?utf-8?q?M=C3=BCller?= ", ""])
        return f"{name}<{self.rng.choice(['privacy', 'Support', 'noreply'])}@{domain or self.rng.choice(DOMAINS)}>"

    def answer(self, subject):
        rng, drafts = self.rng, self.drafts(subject)
        name = rng.choice(["In-Reply-To", "References"])
        known = rng.choice(drafts).message_id if drafts and rng.random() < 0.9 else "<nobody@knows.example>"
        known = rng.choice([known, known, known.lower(), f"<other@x.example> {known}"])
        return self.message(self.sender(), rng.choice(SUBJECTS), [f"{name}: {known}"])

    def code(self, subject):
        rng, references = self.rng, list(Case.objects.order_by("id").values_list("reference", flat=True))
        code = rng.choice([*references, *references, "U-ZZZZ"])
        return rng.choice([code, code.lower(), f"[Ref {code}]", f"[Ref {code}]", f"x{code}"])

    def ticket(self, subject):
        return self.message(self.sender(), f"[Ticket#88] {self.code(subject)}")

    def by_domain(self, subject):
        rng, domain = self.rng, self.rng.choice(DOMAINS[:7])
        more = self.proof(domain.split(".", 1)[1] if domain.startswith("mail.") else domain)
        if rng.random() < 0.15:
            more.append("List-Unsubscribe: <mailto:u@acme.example>")
        return self.message(self.sender(domain), rng.choice(SUBJECTS), more)

    def newsletter(self, subject):
        more = [*self.proof("unrelated.example"), "Precedence: bulk"]
        return self.message(self.sender("unrelated.example"), "Big sale", more[self.rng.choice([0, 1, 1]) :])

    def bounce(self, subject):
        rng, drafts = self.rng, self.drafts(subject)
        chance = rng.random()
        if drafts and chance < 0.5:
            returned = drafts[-1].message_id
        elif drafts and chance < 0.85:
            returned = rng.choice(drafts).message_id
        else:
            returned = "<unknown@example.org>"
        action = rng.choice(["failed"] * 5 + ["delayed", "Failed (bad address)", ""])
        original = rng.choice(["Access request", f"Access request [Ref {self.code(subject)}]"])
        body = "\n".join(
            ["--BB", "Content-Type: text/plain; charset=utf-8", "", "Your message could not be delivered.", "",
             "--BB", "Content-Type: message/delivery-status", "", "Reporting-MTA: dns; mail.example.org", "",
             "Final-Recipient: rfc822; privacy@acme.example", *([f"Action: {action}"] if action else []), "",
             "--BB", "Content-Type: message/rfc822", "", "From: alex@example.org", f"Subject: {original}",
             f"Message-ID: {returned}", "", "The request text.", "", "--BB--", ""]
        )  # fmt: skip
        more = ['Content-Type: multipart/report; report-type=delivery-status; boundary="BB"']
        if rng.random() < 0.2:
            more.append(f"References: {returned}")
        sender = rng.choice(["Mail Delivery System <MAILER-DAEMON@mail.example.org>", "x@acme.example", "<>"])
        return self.message(sender, "Undelivered Mail Returned to Sender", more, body)

    def automatic(self, subject):
        rng, drafts = self.rng, self.drafts(subject)
        more = [f"In-Reply-To: {rng.choice(drafts).message_id}"] if drafts and rng.random() < 0.8 else []
        if rng.random() < 0.5:
            return self.message(self.sender(), rng.choice(AUTOMATIC), more)
        more.append(rng.choice(["Auto-Submitted: auto-replied; x", "X-Autoreply: yes", "Precedence: auto_reply"]))
        return self.message(rng.choice([self.sender(), "nobody"]), rng.choice(SUBJECTS), more)

    def own(self, subject):
        rng, drafts = self.rng, self.drafts(subject)
        if drafts and rng.random() < 0.5:
            text = self.message(self.sender(), "A copy", files=[])
            return "\n".join(line for line in text.split("\n") if not line.startswith("Message-ID")).replace(
                "MIME-Version", f"Message-ID: {rng.choice(drafts).message_id}\nMIME-Version", 1
            )
        own = rng.choice(self.home["subjects"])["mailboxes"][0][0]
        return self.message(f"Alex <{own}>", f"Request [Ref {self.code(subject)}]")

    def forged(self, subject):
        more = ["Authentication-Results: mx.example.org; dmarc=fail", *self.proof("acme.example")]
        sender = self.rng.choice(['"privacy@acme.example" <x@evil.example>', "a@acme.example, b@evil.example"])
        return self.message(sender, self.rng.choice(SUBJECTS), more)


# --- The steps ------------------------------------------------------------------------------------


def sql(query, *values):
    with connection.cursor() as cursor:
        cursor.execute(query, values)


class Play:
    def open(self, subject, organization, direct, code):
        case = services.open_case(
            Subject.objects.get(pk=subject), Organization.objects.get(pk=organization), direct_removal=direct
        )
        old = case.reference
        Case.objects.filter(pk=case.pk).update(reference=code)
        sql("UPDATE cases_draft SET subject_line = replace(subject_line, %s, %s), body = replace(body, %s, %s)",
            old, code, old, code)  # fmt: skip
        sql("UPDATE cases_caseevent SET details = replace(details, %s, %s)", old, code)
        return case.pk

    def approve(self, draft, message_id):
        """Hands the draft over: no mailbox here is live."""
        services.approve(Draft.objects.get(pk=draft))
        Draft.objects.filter(pk=draft).exclude(message_id="").update(message_id=message_id)

    def mark_sent(self, draft, on):
        services.mark_sent(Draft.objects.get(pk=draft), on=day(on))

    def act(self, case, action, on):
        cases.BUTTONS[action](Case.objects.get(pk=case), on=day(on))

    def outcome(self, case, outcome, on):
        services.record_outcome(Case.objects.get(pk=case), outcome, on=day(on))

    def take_back(self, case):
        services.take_back(Case.objects.get(pk=case))

    def overdue_job(self):
        jobs.mark_overdue_cases(Clock.now)

    withdraw, consent = cases.Play.withdraw, cases.Play.consent

    def ingest(self, subject, source, case, text):
        Mail.message = message = read(text)
        case = Case.objects.get(pk=case) if case else None
        return replies.ingest(
            Subject.objects.get(pk=subject), message, source=source, raw=message.raw, case=case
        ).reason

    def import_(self, subject, texts):
        """A file with several messages, which share what is known about the Cases."""

        def messages():
            for text in texts:
                Mail.message = read(text)
                yield Mail.message

        list(replies.ingest_each(Subject.objects.get(pk=subject), messages()))

    def confirm(self, reply, outcome, on, suppression, exception, reasons, note):
        """``on`` is None for the day the reply came."""
        details = {"note": note} if note else {}
        if outcome == "removed":
            details["suppression_confirmed"] = suppression
        if outcome == "refused":
            details["exception"] = exception
        if outcome == "extension_announced":
            details["with_reasons"] = reasons
        reply = Reply.objects.get(pk=reply)
        on = None if on is None else day(on)
        return replies.confirm(reply, outcome or replies.ATTACH_ONLY, on=on, **(details if outcome else {})).pk

    def assign(self, reply, case):
        reply = Reply.objects.get(pk=reply)
        Mail.message = replies.parse_bytes(replies.storage.read_file(reply.raw_path) if reply.raw_path else b"")
        replies.assign(reply, Case.objects.get(pk=case))

    def dismiss(self, reply):
        replies.dismiss(Reply.objects.get(pk=reply))


def run(step):
    """What a step returns; a refusal as its sentence."""
    try:
        with transaction.atomic():
            return getattr(Play(), "import_" if step[0] == "import" else step[0])(*step[1:])
    except (services.CaseError, ConsentRequired) as error:
        return str(error)


# --- What has to be the same ----------------------------------------------------------------------

YES_OR_NO = ("suppression_confirmed", "suggested_suppression", "suggested_with_reasons", "authenticated")


def place(path):
    """Folder and name of a stored file, without what is random."""
    folder, name = path.rsplit("/", 1)
    return [folder, name.split("-", 1)[1]]


def state():
    """Everything there is, as text with sorted keys."""
    everything = {
        name: list(cases.rows(f"SELECT * FROM cases_{name} ORDER BY id"))
        for name in ("case", "caseevent", "draft", "reply", "attachment")
    }
    for row in (row for table in everything.values() for row in table):
        for name in YES_OR_NO:
            if row.get(name) is not None:
                row[name] = bool(row[name])
        for name in ("raw_path", "stored_path"):
            if row.get(name):
                row[name] = place(row[name])
        row.pop("uploaded_at", None)
        if row.get("message_id") == "":
            row.pop("dedup_key", None)  # made from a date, which Rust writes otherwise
    root = Path(paths.DATA_DIR)
    everything["files"] = sorted(
        [*place(path.relative_to(root).as_posix()), hashlib.sha256(path.read_bytes()).hexdigest()]
        for path in root.rglob("*")
        if path.is_file()
    )
    return json.dumps(everything, default=cases.plain, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


# --- What the household does next -----------------------------------------------------------------

ADVANCE = [1, 60, 300, 1440, 2880, 7200, 14400, 28800, 50400]
ALPHABET = services.REFERENCE_ALPHABET


class Household:
    def __init__(self, seed):
        self.rng = random.Random(f"replies {seed}")
        self.home = household(self.rng)
        self.post = Postman(self.rng, self.home, seed)
        self.mail = self.rng.randint(10, 40)  # messages still to come

    def reply_step(self, reply):
        rng = self.rng
        own = list(Case.objects.filter(subject=reply.subject_id).order_by("id"))
        every = list(Case.objects.order_by("id"))
        chance = rng.random()
        if chance < 0.15:
            return ["dismiss", reply.pk]
        if every and (reply.case_id is None) == (rng.random() < 0.9):
            return ["assign", reply.pk, rng.choice(own if own and rng.random() < 0.9 else every).pk]
        outcomes = services.available_outcomes(reply.case) if reply.case_id else []
        if not outcomes or rng.random() < 0.15:
            outcomes = OUTCOMES
        outcome = str(rng.choice(outcomes)) if rng.random() < 0.8 else None
        if reply.suggested_outcome and rng.random() < 0.4:
            outcome = reply.suggested_outcome
        yes = lambda: rng.random() < 0.6  # noqa: E731
        on = rng.choice([None] * 8 + [0, -1, -9, 1])
        note = rng.choice(["", "", "Ärger"]) if outcome else ""
        return ["confirm", reply.pk, outcome, on, yes(), rng.choice(["", "We keep invoices."]), yes(), note]

    def next(self):
        rng = self.rng
        subjects = list(Subject.objects.order_by("id"))
        all_cases = list(Case.objects.order_by("id"))
        if (len(all_cases) < 3 and rng.random() < 0.7) or rng.random() < 0.05:
            number = len(all_cases)
            code = "U-" + "".join(
                ALPHABET[(number * 7 + self.post.seed * place + place) % 32] for place in (1, 3, 5, 0)
            )
            subject, organizations = rng.choice(subjects), Organization.objects.order_by("id")
            new = organizations.exclude(cases__subject=subject)
            organization = rng.choice(new if new and rng.random() < 0.95 else organizations)
            return ["open", subject.pk, organization.pk, rng.random() < 0.2, code + ALPHABET[number % 32]]
        waiting = list(Reply.objects.filter(status="to_confirm").order_by("id"))
        pending = list(Draft.objects.filter(status__in=Draft.PENDING).order_by("id"))
        chance = rng.random()
        for subject in subjects:
            if not subject.has_active_consent() and rng.random() < 0.3:
                return ["consent", subject.pk]
        if pending and chance < 0.28:
            draft = rng.choice(pending)
            if draft.status == "awaiting_approval":
                return ["approve", draft.pk, f"<Draft{draft.pk}.{self.post.seed}@Example.org>"]
            return ["mark_sent", draft.pk, rng.choice([0, 0, 0, 0, -1, -3])]
        if waiting and chance < 0.45:
            return self.reply_step(rng.choice(waiting))
        if all_cases and chance < 0.60:
            return self.case_step(rng.choice(all_cases))
        if chance > 0.99:
            return ["withdraw", rng.choice(subjects).pk]
        if chance > 0.975 and Reply.objects.exists():
            return self.reply_step(rng.choice(Reply.objects.order_by("id")))
        if not all_cases:
            return ["overdue_job"]
        if self.mail <= 0:
            return None
        subject = rng.choice(subjects)
        if rng.random() < 0.35:
            count = rng.randint(2, 6)
            self.mail -= count
            return ["import", subject.pk, [self.post.write(subject) for _ in range(count)]]
        self.mail -= 1
        own = [case.pk for case in all_cases if case.subject_id == subject.pk]
        source = rng.choice(["imap", "imap", "mbox", "upload"]) if own else "imap"
        return ["ingest", subject.pk, source, rng.choice(own) if source == "upload" else None, self.post.write(subject)]

    def case_step(self, case):
        rng = self.rng
        actions = [str(action) for action in services.available_actions(case)]
        actions = [action for action in actions if action in cases.BUTTONS and action != "stop"]
        outcomes = services.available_outcomes(case)
        chance = rng.random()
        if actions and chance < 0.6:
            return ["act", case.pk, rng.choice(actions), 0]
        if outcomes and chance < 0.75:
            return ["outcome", case.pk, str(rng.choice(outcomes)), 0]
        if chance < 0.85:
            return ["take_back", case.pk]
        return ["overdue_job"] if chance < 0.95 else ["act", case.pk, "stop", 0]


def play(seed, show=None):
    """One story. With ``show``: print the state after that step."""
    story = Household(seed)
    steps, last = [], START
    Clock.now = START
    paths.DATA_DIR = Path(tempfile.mkdtemp())
    with transaction.atomic(), override(story.home["lang"]):
        move_in(story.home)
        while step := story.next():
            result = run(step)
            text = state()
            steps.append([int((Clock.now - last).total_seconds()) // 60, *step, result])
            last = Clock.now
            if show == len(steps) - 1:
                print(json.dumps(steps[-1], ensure_ascii=False), text, sep="\n")
                break
            steps[-1].append(hashlib.sha256(text.encode()).hexdigest()[:10])
            if story.rng.random() < 0.4:
                Clock.now += timedelta(minutes=story.rng.choice(ADVANCE))
        transaction.set_rollback(True)
    shutil.rmtree(paths.DATA_DIR)
    return {**story.home, "steps": steps}


def main():
    options = argparse.ArgumentParser()
    options.add_argument("--show", nargs=2, type=int)
    options.add_argument("--stories", type=int, default=STORIES)
    options.add_argument("--out", type=Path, default=ROOT / "tests/golden/replies.json")
    options = options.parse_args()
    cases.call_command("migrate", verbosity=0)
    Organization.objects.all().delete()
    sql("DELETE FROM sqlite_sequence")
    patch()
    if options.show:
        play(*options.show)
        return
    numbers = {"sentences": {}, "lines": {}}

    def number(kind, text):
        return numbers[kind].setdefault(text, len(numbers[kind]))

    def message(text):
        return [number("lines", line) for line in text.split("\n")]

    stories = []
    for seed in range(options.stories):
        story = play(seed)
        for step in story["steps"]:
            if step[1] == "ingest":
                step[5] = message(step[5])
            elif step[1] == "import":
                step[3] = [message(text) for text in step[3]]
            if isinstance(step[-2], str):
                step[-2] = f"#{number('sentences', step[-2])}"
        stories.append(story)
    dump = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))  # noqa: E731
    lists = [f'"{kind}":{dump(list(texts))}' for kind, texts in numbers.items()]
    told = ",\n".join(map(dump, stories))
    options.out.write_text("{" + ",\n".join(lists) + f',\n"stories":[\n{told}\n]}}\n', encoding="utf-8")
    steps = [step for story in stories for step in story["steps"]]
    mail = sum(1 if step[1] == "ingest" else len(step[3]) for step in steps if step[1] in ("ingest", "import"))
    print(f"{len(stories)} stories, {len(steps)} steps, {mail} messages, {options.out.stat().st_size} bytes")
    words, found = list(numbers["sentences"]), {}
    for step in steps:
        told = isinstance(step[-2], str) and words[int(step[-2][1:])]
        key = f"{step[1]}: {told if step[1] == 'ingest' else 'refused' if told else 'done'}"
        found[key] = found.get(key, 0) + 1
    print(*(f"{count:6} {what}" for what, count in sorted(found.items())), sep="\n")


if __name__ == "__main__":
    main()
