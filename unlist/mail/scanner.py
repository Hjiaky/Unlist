# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""The discovery scanner: what one message says about who mailed the Subject.

Pure functions, no database. `scan(message)` takes one `email.message.Message` (a full
message from an mbox, or just its headers, as an IMAP scan would fetch them) and returns a
`ScanResult` (spec section 5, docs/research/mailbox-discovery-signals.md):

- Identity: the registrable domain of `From:`, trusted only when the topmost
  `Authentication-Results` header (the one the receiving provider added) shows
  `dmarc=pass`, or `dkim=pass` for a domain with the same registrable domain as `From:`.
- Dates: `Date:`, or when it is missing or absurd, the newest `Received:` header or the mbox
  `From ` line; None when none of them gives a plausible date.
- Bulk: any `List-*` header, `Precedence: bulk|list|junk`, or `Auto-Submitted` other than `no`.
- Evidence, strongest first: schema.org order or booking markup in the HTML body,
  transaction keywords, account keywords, bulk, none.
- Skipped: no usable `From:`, Gmail Takeout's Spam and Trash, personal mail (written from a
  personal-mailbox provider, posted by a person to a discussion list, or from one of the
  Subject's own addresses), and unauthenticated mail.

The body is read only to look for markup, and only for mail that is not skipped. Nothing
from it is returned except the evidence kind.
"""

import datetime
import email.errors
import email.header
import email.utils
import json
import re
from dataclasses import dataclass
from functools import cache
from pathlib import Path

from unlist.mail import psl
from unlist.organizations.domains import is_ambiguous

DATA_DIR = Path(__file__).resolve().parent / "data"

# Evidence kinds, strongest first.
ORDER_MARKUP = "order_markup"
TRANSACTION = "transaction"
ACCOUNT = "account"
BULK = "bulk"
NONE = "none"
EVIDENCE_ORDER = (ORDER_MARKUP, TRANSACTION, ACCOUNT, BULK, NONE)
ACCOUNT_OR_BETTER = (ORDER_MARKUP, TRANSACTION, ACCOUNT)

# Why a message was skipped.
SKIP_NO_SENDER = "no_sender"
SKIP_SPAM = "spam"
SKIP_PERSONAL = "personal"
SKIP_UNAUTHENTICATED = "unauthenticated"

SUBJECT_MAX = 300
HTML_MAX = 2 * 1024 * 1024  # bytes of one HTML part searched for markup
PARTS_MAX = 50
HEADER_MAX = 20_000  # characters of one header value that are read
EARLIEST_DATE = datetime.datetime(1990, 1, 1, tzinfo=datetime.UTC)  # earlier Date headers are broken clocks
# Gmail writes a Takeout export's system labels in the account's language.
SPAM_LABELS = {"spam", "trash", "bin", "junk", "papierkorb", "corbeille", "papelera", "cestino", "prullenbak"}
BULK_PRECEDENCE = {"bulk", "list", "junk"}
MARKUP_TYPE = re.compile(r"^(?:https?://schema\.org/)?(Order|Invoice|ParcelDelivery|\w*Reservation)$", re.IGNORECASE)
MICRODATA = re.compile(
    r"""itemtype\s{0,20}=\s{0,20}["']?\s{0,20}https?://schema\.org/"""
    r"""(?:Order|Invoice|ParcelDelivery|\w{0,40}Reservation)\b""",
    re.IGNORECASE,
)
# HTML comes from strangers: every repeat here is bounded, so that no input takes quadratic time.
SCRIPT_START = re.compile(r"<script\b", re.IGNORECASE)
SCRIPT_END = re.compile(r"</script", re.IGNORECASE)
SCRIPT_TAG_MAX = 1000  # characters of one <script ...> tag
JSON_LD_ATTRIBUTE = re.compile(r"""\btype\s{0,20}=\s{0,20}["']?application/ld\+json""", re.IGNORECASE)
JSON_LD_TYPE = re.compile(
    r""""@type"\s{0,20}:\s{0,20}\[?\s{0,20}"(?:https?://schema\.org/)?"""
    r"""(?:Order|Invoice|ParcelDelivery|\w{0,40}Reservation)\"""",
    re.IGNORECASE,
)
REPLY_SUBJECT = re.compile(r"\s*(?:re|aw|antw|sv|fwd?|wg)\s*:", re.IGNORECASE)
ABSENCE_SUBJECT = re.compile(r"out of (the )?office|automatic reply|abwesen|automatische antwort", re.IGNORECASE)
NO_REPLY = re.compile(r"(?:no|do-?not)[-_.]?reply", re.IGNORECASE)
# Methods an Authentication-Results header may report (RFC 8601 and the IANA registry).
AUTH_METHODS = {
    "arc",
    "auth",
    "bimi",
    "compauth",
    "dkim",
    "dkim-adsp",
    "dkim-atps",
    "dmarc",
    "dnswl",
    "domainkeys",
    "iprev",
    "rrvs",
    "sender-id",
    "smime",
    "spf",
    "vbr",
}


@dataclass(frozen=True)
class ScanResult:
    sender_address: str = ""  # the From: address, lowercased
    sender_host: str | None = None  # its domain, lowercase ASCII
    sender_domain: str | None = None  # the registrable domain of sender_host
    display_name: str = ""
    date: datetime.datetime | None = None  # timezone-aware
    message_id: str = ""
    subject: str = ""  # the subject line, only for messages that are not skipped
    authenticated: bool = False
    is_bulk: bool = False
    evidence: str = NONE
    skip: str | None = None

    @property
    def discoverable(self):
        return self.skip is None


def evidence_rank(kind):
    """0 for the strongest evidence kind, higher for weaker ones."""
    try:
        return EVIDENCE_ORDER.index(kind)
    except ValueError:
        return len(EVIDENCE_ORDER)


def stronger(a, b):
    """The stronger of two evidence kinds."""
    return a if evidence_rank(a) <= evidence_rank(b) else b


# Data files -----------------------------------------------------------------------------


@cache
def personal_mail_providers():
    with open(DATA_DIR / "personal-mail-domains.json", encoding="utf-8") as handle:
        data = json.load(handle)
    return frozenset(data["domains"]), frozenset(data["names"])


def is_personal_domain(domain):
    """True if the domain belongs to a personal-mailbox provider such as gmail.com or hotmail.co.uk."""
    registrable = psl.registrable_domain(domain or "")
    if not registrable:
        return False
    domains, names = personal_mail_providers()
    return registrable in domains or registrable.split(".", 1)[0] in names


@cache
def keyword_rules():
    """{kind: (subject regex or None, sender prefixes)} for the transaction and account kinds."""
    with open(DATA_DIR / "evidence-keywords.json", encoding="utf-8") as handle:
        data = json.load(handle)
    rules = {}
    for kind in (TRANSACTION, ACCOUNT):
        phrases = sorted({p.lower() for p in data[kind]["subject"]}, key=len, reverse=True)
        pattern = re.compile(r"(?<!\w)(?:" + "|".join(re.escape(p) for p in phrases) + ")") if phrases else None
        rules[kind] = (pattern, tuple(p.lower() for p in data[kind]["sender"]))
    return rules


# Headers --------------------------------------------------------------------------------


def _storable(text):
    """`text` without the lone surrogates some charsets decode to, which no database can store."""
    return text.encode("utf-8", errors="replace").decode("utf-8")


def _raw_header(value):
    """A header with bytes above 127 and no declared charset, as many shops send it: UTF-8, else Latin-1."""
    parts = []
    for part, _charset in email.header.decode_header(value):
        if isinstance(part, bytes):
            try:
                part = part.decode("utf-8")
            except UnicodeDecodeError:
                part = part.decode("latin-1")
        parts.append(part)
    text = "".join(parts)
    if "=?" not in text:
        return text
    # Some mix both: "=?utf-8?q?Best=C3=A4tigung?= für Sie". The standard library turns what is not
    # an encoded word into bytes this way, and nothing but this way turns it back.
    words = email.header.decode_header(text)
    return "".join(w if isinstance(w, str) else w.decode(charset or "raw-unicode-escape") for w, charset in words)


def _header_text(value):
    """A header value as text, with RFC 2047 encoded words decoded and whitespace collapsed."""
    if value is None:
        return ""
    raw = str(value)[:HEADER_MAX]
    try:
        if isinstance(value, email.header.Header):
            return " ".join(_storable(_raw_header(value)).split())[:HEADER_MAX]
        text = str(email.header.make_header(email.header.decode_header(raw)))
    except (UnicodeError, LookupError, ValueError, email.errors.HeaderParseError):
        text = raw
    return " ".join(_storable(text).split())


def _sender(message):
    """(display name, address) of the first From: address."""
    values = [_storable(str(v)[:HEADER_MAX]) for v in message.get_all("From", [])[:PARTS_MAX]]
    if not values:
        return "", ""
    try:
        addresses = email.utils.getaddresses(values)
    except (TypeError, ValueError):
        return "", ""
    for name, address in addresses:
        if "@" in address:
            return _header_text(name), address.strip().lower()
    return "", ""


def _plausible_date(value):
    """A date header as an aware datetime, or None if it is unreadable, before 1990 or in the future."""
    try:
        date = email.utils.parsedate_to_datetime(str(value)[:200])
        if date.tzinfo is None:
            date = date.replace(tzinfo=datetime.UTC)
        latest = datetime.datetime.now(datetime.UTC) + datetime.timedelta(days=1)  # clocks differ a little
        return date if EARLIEST_DATE <= date <= latest else None
    except (AttributeError, TypeError, ValueError, IndexError, OverflowError):
        return None


def _date(message):
    """When the message was sent: `Date:`, else when it arrived (`Received:`, the mbox `From ` line), else None."""
    values = [message.get("Date")]
    received = message.get("Received")  # the topmost one, added last
    if received:
        values.append(str(received)[:HEADER_MAX].rpartition(";")[2])
    get_from = getattr(message, "get_from", None)  # only on messages read from an mbox
    if get_from is not None:
        values.append((get_from() or "").partition(" ")[2])
    for value in values:
        date = _plausible_date(value) if value else None
        if date is not None:
            return date
    return None


def is_bulk(message):
    """Any List-* header, Precedence: bulk|list|junk, or Auto-Submitted other than "no"."""
    if any(name.lower().startswith("list-") for name in message.keys()):
        return True
    precedence = str(message.get("Precedence", "")).strip().lower()
    if precedence in BULK_PRECEDENCE:
        return True
    auto = message.get("Auto-Submitted")
    if auto is not None:
        keyword = str(auto).split(";", 1)[0].strip().lower()
        if keyword and keyword != "no":
            return True
    return False


def is_posted_by_a_person(message, sender_domain):
    """True for a message someone posted to a discussion list.

    Such a list says where to post (`List-Post: <mailto:...>`), and the author's domain is not
    the list's. The list may matter to the Subject; the author is a private person. A company's
    own newsletter differs: its post address is at the same name in another country (shop.co.uk).
    """
    post = re.search(r"mailto:[^>?\s@]{1,200}@([^>?\s]{1,253})", str(message.get("List-Post", ""))[:HEADER_MAX])
    listed = psl.registrable_domain(post[1]) if post is not None else None
    return listed is not None and listed.partition(".")[0] != (sender_domain or "").partition(".")[0]


def is_absence_note(message):
    """An automatic answer from a person's own mailbox."""
    auto = str(message.get("Auto-Submitted", "")).split(";", 1)[0].strip().lower()
    return auto == "auto-replied" or ABSENCE_SUBJECT.search(_header_text(message.get("Subject"))) is not None


def is_shop_mail(message, address):
    """A shop's own message, also one that reached the Subject through a family's mail group.

    The subject line proves nothing here: club members write "Rechnung vom Grillfest" too.
    """
    return has_order_markup(message) or _sender_evidence(address) is not None


def is_personal(message, address, host, domain):
    """True for mail a person wrote, judged by the headers alone.

    A person's mailbox is at the provider's domain itself: `info.vodafone.de` or
    `notify.proton.me` is the provider's own mail. So is a no-reply address, and `rechnung@` at a
    provider that is mostly something else (a phone company), though not at a freemail domain.
    """
    if is_posted_by_a_person(message, domain) and not is_shop_mail(message, address):
        return True
    if host != domain or not is_personal_domain(domain):
        return False
    if is_bulk(message) and not is_absence_note(message):
        return False  # a newsletter; an absence note is personal, whatever else it is marked with
    if NO_REPLY.match(address):
        return False
    return is_ambiguous(domain) or _sender_evidence(address) is None


def _is_spam(message):
    labels = message.get("X-Gmail-Labels")
    if not labels:
        return False
    return any(label.strip().lower() in SPAM_LABELS for label in _header_text(labels).split(","))


# Authentication-Results (RFC 8601) --------------------------------------------------------


class _Suspicious(ValueError):
    """An Authentication-Results header whose quoting may hide results the sender wrote."""


def _strip_comments(value):
    """Remove (nested) parenthesised comments outside quoted strings.

    Raises _Suspicious for a quote inside a comment or one that is never closed: providers copy
    the envelope sender into comments, and `"x) dmarc=pass ("@evil.example` would end the
    comment early and pass for the provider's own result.
    """
    out, depth, quoted, escaped = [], 0, False, False
    for char in value:
        if escaped:
            if depth == 0:
                out.append(char)
            escaped = False
        elif char == "\\":
            escaped = True
            if depth == 0:
                out.append(char)
        elif quoted:
            out.append(char)
            if char == '"':
                quoted = False
        elif char == '"':
            if depth:
                raise _Suspicious(value[:200])
            quoted = True
            out.append(char)
        elif char == "(":
            depth += 1
        elif char == ")" and depth:
            depth -= 1
        elif depth == 0:
            out.append(char)
    if quoted:
        raise _Suspicious(value[:200])
    return "".join(out)


# A ";" or one token; whitespace and ";" inside a quoted string belong to the token.
_AUTH_TOKEN = re.compile(r""";|(?:[^\s";\\]|\\.|"(?:[^"\\]|\\.)*")+""")
_AUTH_SPACED_EQUALS = re.compile(r"""("(?:[^"\\]|\\.)*")|\s?=\s?""")


def parse_authentication_results(value):
    """(authserv-id or "", [(method, result, {property: value})]) from one header value.

    Tolerant: comments are dropped, spaces around "=" are allowed, the authserv-id may be
    missing (as in some Microsoft headers), and results are recognised by their method
    name even where a ";" between them is missing. What is inside a quoted string stays one
    value. A header with misleading quotes gives no results at all.
    """
    try:
        text = " ".join(_strip_comments(" ".join(str(value)[:HEADER_MAX].split())).split())
    except _Suspicious:
        return "", []
    text = _AUTH_SPACED_EQUALS.sub(lambda match: match[1] or "=", text)
    tokens = _AUTH_TOKEN.findall(text)
    authserv_id = ""
    if tokens and tokens[0] != ";" and "=" not in tokens[0]:
        authserv_id = tokens[0].lower()
    results = []
    for token in tokens:
        key, sep, val = token.partition("=")
        if not sep:
            continue
        key, val = key.lower(), val.strip('"')
        method = key.split("/", 1)[0]
        if "." not in key and method in AUTH_METHODS:
            results.append((method, val.lower(), {}))
        elif results:
            results[-1][2].setdefault(key, val)
    return authserv_id, results


def _domain_of(value):
    value = (value or "").strip().strip("<>")
    if "@" in value:
        value = value.rsplit("@", 1)[1]
    return psl.registrable_domain(value)


def is_authenticated(message, sender_domain):
    """True if the topmost Authentication-Results shows DMARC pass, or a DKIM pass aligned with `sender_domain`.

    A DMARC failure anywhere in that header beats every pass. A sender without a DMARC policy
    (`none`, `bestguesspass`) can still pass by its aligned DKIM signature.
    """
    if not sender_domain:
        return False
    headers = message.get_all("Authentication-Results") or []
    if not headers:
        return False
    _, results = parse_authentication_results(headers[0])
    dmarc = {result for method, result, _ in results if method == "dmarc"}
    if not dmarc <= {"pass", "none", "bestguesspass", "temperror"}:
        return False
    for method, result, properties in results:
        if result != "pass":
            continue
        if method == "dmarc" and dmarc == {"pass"}:
            header_from = properties.get("header.from")
            if not header_from or _domain_of(header_from) == sender_domain:
                return True
        elif method == "dkim":
            signer = properties.get("header.d") or properties.get("header.i")
            if signer and _domain_of(signer) == sender_domain:
                return True
    return False


# Evidence -------------------------------------------------------------------------------


def _html_parts(message):
    """The text/html parts of a message, not descending into attached messages."""
    found = []

    def visit(part):
        if len(found) >= PARTS_MAX:
            return
        if part.is_multipart():
            for sub in part.get_payload() or []:
                if hasattr(sub, "get_content_maintype") and sub.get_content_maintype() != "message":
                    visit(sub)
        elif part.get_content_type() == "text/html":
            found.append(part)

    visit(message)
    return found


def _has_type(node, depth=0):
    if depth > 20:
        return False
    if isinstance(node, list):
        return any(_has_type(item, depth + 1) for item in node)
    if isinstance(node, dict):
        types = node.get("@type")
        for kind in types if isinstance(types, list) else [types]:
            if isinstance(kind, str) and MARKUP_TYPE.match(kind.strip()):
                return True
        return any(_has_type(value, depth + 1) for value in node.values() if isinstance(value, (dict, list)))
    return False


def _json_ld_blocks(html):
    """The contents of each `<script type="application/ld+json">`, in one pass over the HTML."""
    position = 0
    while (start := SCRIPT_START.search(html, position)) is not None:
        position = start.end()
        tag_end = html.find(">", position, position + SCRIPT_TAG_MAX)
        if tag_end < 0 or not JSON_LD_ATTRIBUTE.search(html, position, tag_end):
            continue
        end = SCRIPT_END.search(html, tag_end)
        if end is None:
            return
        yield html[tag_end + 1 : end.start()]
        position = end.end()


def html_has_order_markup(html):
    """True if HTML carries schema.org Order, Invoice, ParcelDelivery or *Reservation (JSON-LD or Microdata)."""
    if MICRODATA.search(html):
        return True
    for block in _json_ld_blocks(html):
        try:
            if _has_type(json.loads(block.strip())):
                return True
        except (ValueError, RecursionError):
            if JSON_LD_TYPE.search(block):
                return True
    return False


def has_order_markup(message):
    for part in _html_parts(message):
        try:
            payload = part.get_payload(decode=True)
        except (ValueError, TypeError, AssertionError):
            continue
        if not payload:
            continue
        charset = part.get_content_charset() or "utf-8"
        try:
            html = payload[:HTML_MAX].decode(charset, errors="replace")
        except LookupError:
            html = payload[:HTML_MAX].decode("utf-8", errors="replace")
        if html_has_order_markup(html):
            return True
    return False


def _local_words(address):
    local = address.rsplit("@", 1)[0]
    return [word for word in re.split(r"[^a-z0-9äöüß]+", local.lower()) if word]


def _sender_evidence(sender_address):
    """TRANSACTION, ACCOUNT or None from the From: local part alone."""
    words = _local_words(sender_address)
    for kind, (_, prefixes) in keyword_rules().items():
        if any(word.startswith(prefix) for word in words for prefix in prefixes):
            return kind
    return None


def keyword_evidence(subject, sender_address):
    """TRANSACTION, ACCOUNT or None from the subject line and the From: local part."""
    lowered = subject.lower()
    by_sender = _sender_evidence(sender_address)
    for kind, (pattern, _) in keyword_rules().items():
        if kind == by_sender or (pattern is not None and pattern.search(lowered)):
            return kind
    return None


# The scan -------------------------------------------------------------------------------


def scan(message, own_addresses=()):
    """Scan one message. `own_addresses` are the Subject's own addresses (lowercase); mail from them is personal."""
    display_name, address = _sender(message)
    host = psl.normalize_host(address.rsplit("@", 1)[1]) if address else None
    domain = psl.registrable_domain(host) if host else None
    if domain and "_" in host:  # not a valid host name, and no Organization List can hold it
        host = domain
    date = _date(message)
    message_id = _header_text(message.get("Message-ID")).strip()
    base = {
        "sender_address": address,
        "sender_host": host,
        "sender_domain": domain,
        "display_name": display_name[:200],
        "date": date,
        "message_id": message_id[:500],
    }
    if not domain:
        return ScanResult(**base, skip=SKIP_NO_SENDER)
    if _is_spam(message):
        return ScanResult(**base, skip=SKIP_SPAM)
    bulk = is_bulk(message)
    if address in own_addresses or is_personal(message, address, host, domain):
        return ScanResult(**base, is_bulk=bulk, skip=SKIP_PERSONAL)
    if not is_authenticated(message, domain):
        return ScanResult(**base, is_bulk=bulk, skip=SKIP_UNAUTHENTICATED)
    subject = _header_text(message.get("Subject"))[:SUBJECT_MAX]
    if has_order_markup(message):
        evidence = ORDER_MARKUP
    elif not bulk and (REPLY_SUBJECT.match(subject) or message.get("In-Reply-To")):
        # A conversation: "Re: Rechnung" from someone's own domain is a person, not an account.
        evidence = _sender_evidence(address) or NONE
    else:
        evidence = keyword_evidence(subject, address) or (BULK if bulk else NONE)
    return ScanResult(**base, subject=subject, authenticated=True, is_bulk=bulk, evidence=evidence)
