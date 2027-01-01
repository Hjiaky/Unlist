# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""More random households for tests/cases_stories.rs, whose Organizations give reason to complain.

    UNLIST_TESTING=1 UNLIST_DATA_DIR=$(mktemp -d) UNLIST_KEY_FILE=$(mktemp -u) \
    PYTHONDONTWRITEBYTECODE=1 python tools/golden/complaints.py            # write tests/golden/complaints.json
    ... python tools/golden/complaints.py --show 17 23                     # print the state after step 23 of story 17

cases.py explains the steps and what is compared: here mostly the whole Complaint after each step.
"""

import cases  # the clock has to stand still before anything else of Unlist is loaded
from cases import WORDS, Household

from unlist.cases import complaints, services
from unlist.cases.lifecycle import OUTCOMES, State
from unlist.cases.models import Case
from unlist.organizations.models import Organization
from unlist.subjects.models import IdentifyingDetail

STORIES, STEPS = 330, 80
DAY = 1440
NAMES = ["Alex Example", 'Jürgen "Jü" Öz-Groß', "Sinéad O'Neill", "Müller & Söhne <b>", "Ægir {x} %(y)s"]
COUNTRIES = ["DE"] * 5 + ["AT", "AT", "LI", "GB", "GB", "GB", "UK", "FR", "IE", "BE", "CH", "US", ""]
FULL = {
    "address": "Datenschutz\r\n  1 Straße \n\n20095 Hamburg\nDeutschland",
    "phone": "+49 40 123",
    "web": "https://acme.example/?a=1&b=2",
    "runs": ["Marke „Eins“", "B & C"],
    "domains": ["acme.example", "b-und-c.example"],
}
ORGANIZATIONS = [
    {"name": 'ACME & Söhne "Daten" GmbH', "email": "privacy@acme.example", "relevant_countries": ["de"], **FULL},
    {"name": "Hanse", "email": "p@h.example", "relevant_countries": ["de"], "supervisory_authority": "dehmbbfdi"},
    {"name": "Telefon AG", "email": "p@t.example", "relevant_countries": ["DE"], "supervisory_authority": "debfdi"},
    {"name": "Datenhändler", "email": "dpo@broker.example", "broker": True, "relevant_countries": ["de", "at"]},
    {"name": "Overall Inc.", "email": "p@overall.example", "broker": True, "relevant_countries": ["all"]},
    {"name": "O'Neill Data Ltd", "email": "p@neill.example", "supervisory_authority": "gbico", "phone": "+44 1"},
    {"name": "UK Broker", "email": "p@ukbroker.example", "relevant_countries": ["gb"], "broker": True},
    {"name": "UK Form", "webform": "https://form.example/uk?a=1", "relevant_countries": ["gb"], "runs": ["<i>"]},
    {"name": "UK Post", "address": "UK Post Ltd\n1 Road\nLondon\nUnited Kingdom", "relevant_countries": ["gb"]},
    {"name": "Formulaire SARL", "webform": "https://form.example/fr", "relevant_countries": ["fr", "be"]},
    {"name": "Post GmbH", "address": "Post GmbH, 1 Straße, Österreich", "relevant_countries": ["at"]},
    {"name": "Ads {org} Ltd", "email": "p@ads.example", "relevant_countries": ["ie"], "supervisory_authority": "iedpc"},
    {"name": "Nirgends", "email": "p@nirgends.example", "relevant_countries": []},
]
CHANGES = [
    {"email": "new@acme.example"},
    {"name": "Neuer Name & Co."},
    {"supervisory_authority": "gbico"},
    {"supervisory_authority": "debaylda"},
    {"supervisory_authority": ""},
    {"relevant_countries": ["gb"]},
    {"relevant_countries": ["de"]},
]
FILES = ["Antwort von Müller.pdf", "../../reply_ [2].eml", "..", "", "a" * 90 + ".b.txt", "Re: Auskunft.eml", "x.PDF"]
ANSWERS = {
    "refused": 6,
    "id_or_details_asked": 7,
    "listing_found": 4,
    "clarification_asked": 3,
    "extension_announced": 3,
    "removed": 3,
    "bounce": 1.5,
    "nothing_held": 0.5,
}


class Complaining(Household):
    whole_state = False  # cases.py looks at the rest; this way the test takes seconds
    jobs = []  # `next` runs the one that matters
    advance = [1, 300, DAY, DAY, 2 * DAY, 5 * DAY, 10 * DAY, 20 * DAY, 35 * DAY, 35 * DAY, 60 * DAY]

    def __init__(self, seed):
        super().__init__(f"complaints {seed}")
        rng = self.rng
        name, child = rng.choice(NAMES), rng.random() < 0.2
        self.home["subjects"] = [
            {
                "name": name,
                "country": rng.choice(COUNTRIES),
                "born": 2015 if child else rng.choice([None, 1990]),
                "parent": rng.choice(["Kim & Jo Öz", "Kim & Jo Öz", ""]) if child else rng.choice(["", "Not needed"]),
                "mailboxes": [["me@example.org", "import"]],
                "details": [["customer_number", "K-77", ""], ["other", "Jü", ""]],
                "consent": True,
            }
        ]
        self.home["organizations"] = rng.sample(ORGANIZATIONS, 5)

    def pick(self, choices):
        return self.rng.choices(list(choices), list(choices.values()))[0]

    def answer(self, case, among=ANSWERS):
        possible = {name: weight for name, weight in among.items() if name in services.available_outcomes(case)}
        if not possible:
            return None
        step = self.outcome(case, self.pick(possible))
        step[4] = self.rng.random() < 0.9  # the Suppression Record
        step[5] = self.rng.choice([*WORDS, "We must\n keep invoices (§ 147 AO).", "Art. 17(3)(b)"])
        return step

    def next(self):
        rng = self.rng
        cases = list(Case.objects.order_by("id"))
        if len(cases) < 5 and rng.random() < 0.25 or not cases:
            return ["open", 1, len(cases) + 1, rng.random() < 0.3, 0]
        case = rng.choice(cases)
        return self.seldom(case) or self.usual(case) or ["overdue_job"]

    def seldom(self, case):
        rng = self.rng
        organizations = list(Organization.objects.order_by("id").values_list("pk", flat=True))
        chance = rng.random()
        if chance < 0.05:
            return ["attach", case.pk, rng.choice(FILES), f"Inhalt {rng.randrange(99)}", rng.random() < 0.7]
        if chance < 0.07:
            return ["organization", case.organization_id, rng.choice(CHANGES)]
        if chance < 0.08:
            free = [pk for pk in organizations if not Case.objects.filter(organization=pk).exists()]
            return ["move", case.pk, rng.choice(free)] if free else None
        if chance < 0.10:
            return ["reply", case.pk, False]
        if chance < 0.12:
            return ["portal", case.pk, "https://portal.example/ä", 0]
        if chance < 0.13:
            return ["take_back", case.pk]
        if chance < 0.14:
            return ["stop", case.pk, "", 0]
        return None

    def usual(self, case):
        rng, pk = self.rng, case.pk
        act = lambda action: ["act", pk, action, 0]  # noqa: E731
        if case.pending_draft is not None:
            return self.pick_step({"send": 9, "answer": 0.7, "discard": 0.3}, case)
        if services.has_unread_reply(case):
            return ["read", pk] if rng.random() < 0.6 else None
        can = services.available_actions(case)
        if "draft_complaint" in can and rng.random() < 0.8:
            return act("draft_complaint")
        match case.state:
            case State.WAITING:
                if services.demands(case)[1] and rng.random() < 0.4:
                    return self.answer(case, {"id_or_details_asked": 1})  # it insists
                if rng.random() < 0.4 and case.events.filter(suppression_confirmed=True).exists():
                    return self.answer(case, {"listing_found": 3, "refused": 1})  # it lists the Subject again
                return self.answer(case) if rng.random() < 0.45 else None
            case State.OVERDUE:
                return act("send_reminder") if rng.random() < 0.8 else self.answer(case)
            case State.PAUSED:
                action = self.pick({name: 1 + 2 * (name == "push_back") for name in ("push_back", "send_id", "send_details") if name in can})
                if action != "send_details":
                    return act(action)
                own = IdentifyingDetail.objects.order_by("id").values_list("pk", flat=True)
                return ["details", pk, [number for number in own if rng.random() < 0.7], 0]
            case State.UNDELIVERABLE:
                return act("fix_contact")
            case State.FOUND:
                return act("prepare_request") if rng.random() < 0.5 else ["early", pk, "New mail", 0]
            case State.RESTING:
                return ["early", pk, "New mail", 0]
            case State.LISTING_FOUND | State.REFUSED:
                return act(rng.choice([name for name in can if name in ("request_removal", "ask_reconsider")] or can))
            case State.CLOSED:
                return act("reopen")
            case State.COMPLAINT_DRAFT:
                return self.complaint(case)
            case State.COMPLAINT_LODGED:
                return self.answer(case, {"refused": 2, "listing_found": 1, "removed": 1, "nothing_held": 0.2})

    def pick_step(self, choices, case):
        name = self.pick(choices)
        if name == "send":
            return ["send", case.pk, self.rng.choice([0, 0, 0, 0, 0, 0, 0, -1])]
        return self.answer(case) if name == "answer" else ["discard", case.pending_draft.pk, 0]

    def complaint(self, case):
        """What can happen to a Complaint. Python also takes days before it was drafted; Rust does not."""
        rng, pk = self.rng, case.pk
        events = complaints._since_drafted(complaints._events(case))
        days = (cases.day(0) - events[0].occurred_on).days
        on = -rng.choice([0, 0, rng.randint(0, max(0, days))]) if rng.random() < 0.97 else 1
        stage = complaints.progress(case).stage
        candidates = complaints.select_authority(case.subject, case.organization, law=services.case_law(case))
        slugs = [authority.slug for authority in candidates.candidates] or ["gbico"]
        name = self.pick(
            {
                "choose": 3 if len(slugs) > 1 else 0.1,
                "uk_step": 6 if stage.startswith("uk") and stage != "uk_organization_skipped" else 0.1,
                "lodge": 4,
                "answer": 2.5,
            }
        )
        if name == "choose":
            return ["choose", pk, rng.choice([*slugs, "frcnil", "nobody"] if rng.random() < 0.05 else slugs)]
        if name == "uk_step":
            steps = ["answered"] if stage == "uk_organization_sent" else ["sent", "sent", "skip"]
            return ["uk", pk, rng.choice(steps), on]
        if name == "lodge":
            return ["lodge", pk, on]
        return self.answer(case, {outcome: 1 for outcome in OUTCOMES})


if __name__ == "__main__":
    cases.main(Complaining, STORIES, STEPS, "complaints.json")
