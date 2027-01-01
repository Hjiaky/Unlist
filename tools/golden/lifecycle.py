# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
"""Write tests/golden/lifecycle.json: what the Python rules answer, for src/lifecycle.rs.

Run from the repository: ``PYTHONPATH=. python tools/golden/lifecycle.py`` (see docs/agents/rust.md).

``cases``: [the Case's fields in the order of ``fields``, [live, sent, suppression confirmed, reason],
one number for each of ``actions``]. The number points into ``outcomes``: an error in English and
German, or what changed in the Case, what its history then says, and the effects. ``null`` is where
Python fails with an exception, on a Case that cannot exist (a draft is due, but there is none).
"""

import json
import os
import random
from dataclasses import fields
from functools import partial
from pathlib import Path

import django

os.environ.setdefault("DJANGO_SETTINGS_MODULE", "unlist.settings")
django.setup()

from django.utils.translation import override  # noqa: E402

from unlist.cases.lifecycle import (  # noqa: E402
    ACTION_LABELS,
    DRAFT_NAMES,
    OUTCOME_LABELS,
    OUTCOMES,
    STATE_LABELS,
    STATE_TEXT,
    Action,
    CaseState,
    DraftKind,
    Request,
    State,
    next_actor,
    recheck_intervals,
    transition,
)
from unlist.core import texts  # noqa: E402

FIELDS = [field.name for field in fields(CaseState)]
WITH_DRAFT = [State.AWAITING_APPROVAL, State.HANDED_OVER]


def sample(rng):
    """A Case: mostly one that can exist, sometimes any mix of fields."""
    state = rng.choice([*State, *WITH_DRAFT * 4])
    has_draft = rng.random() < (0.97 if state in WITH_DRAFT else 0.1)
    closed = state is State.CLOSED or rng.random() < 0.05
    return CaseState(
        state=state,
        request=rng.choice([Request.ACCESS, Request.REMOVAL, Request.ACCESS, Request.REMOVAL, None]),
        draft=rng.choice(list(DraftKind)) if has_draft else None,
        draft_back=rng.choice(list(State)) if has_draft else None,
        reminders=rng.choice([0, 0, 1, 2]),
        broker=rng.random() < 0.5,
        direct_removal=rng.random() < 0.3,
        recheck_after_nothing=rng.choice([None, None, 1, 30, 90]),
        recheck_after_removed=rng.choice([None, 1, 90, 365, 365]),
        result=rng.choice(["", "", "Nothing held"]),
        suppression_record=rng.random() < 0.4,
        asked=rng.choice([None, "id_or_details", "id_or_details", "clarification"]),
        pushed_back=rng.random() < 0.4,
        last_sent=rng.choice([None, *DraftKind]),
        stopped_in=rng.choice([None, *State]) if closed else None,
        stopped_request=rng.choice([None, *Request]) if closed else None,
    )


def both(text):
    """A text in English and in German."""
    with override("en"):
        english = str(text())
    with override("de"):
        return [english, str(text())]


def outcome(case, action, given):
    live, sent, confirmed, reason = given
    values = {"live": live, "sent": sent, "suppression_confirmed": confirmed, "reason": reason}
    try:
        found = transition(case, action, **values)
    except KeyError:
        return None
    if found.error is not None:
        assert found.case is case
        return {"error": both(lambda: transition(case, action, **values).error)}
    # Rust has no "delivered": it is what was sent last.
    assert found.delivered is None or found.delivered == found.case.last_sent
    after = {name: getattr(found.case, name) for name in FIELDS}
    details = texts.add({}, *found.messages)
    return {
        "changed": {name: value for name, value in after.items() if value != getattr(case, name)},
        "said": details["said"],
        "text": both(lambda: texts.read(details)),
        "new_draft": found.new_draft,
        "discarded_draft": found.discarded_draft,
        "recheck_in_days": found.recheck_in_days,
    }


def main():
    rng = random.Random(47)
    known, outcomes, cases = {}, [], []
    for _ in range(4000):
        case = sample(rng)
        given = [rng.random() < 0.5, rng.random() < 0.5, rng.random() < 0.5, rng.choice(["", "", "Moved {away}, 100%"])]
        numbers = []
        for action in Action:
            found = json.dumps(outcome(case, action, given), ensure_ascii=False, separators=(",", ":"))
            if found not in known:
                known[found] = len(outcomes)
                outcomes.append(found)
            numbers.append(known[found])
        cases.append(json.dumps([[getattr(case, name) for name in FIELDS], given, numbers], separators=(",", ":")))
    labels = ACTION_LABELS | OUTCOME_LABELS
    head = {
        "fields": FIELDS,
        "actions": list(Action),
        "outcome_actions": OUTCOMES,
        "states": {
            state: [
                both(partial(str, STATE_LABELS[state])),
                both(partial(str, STATE_TEXT[state])),
                both(partial(next_actor, state, "Ada", "Björn")),
            ]
            for state in State
        },
        "drafts": {kind: both(partial(str, DRAFT_NAMES[kind])) for kind in DraftKind},
        "labels": {action: both(partial(str, labels[action])) for action in Action if action in labels},
        "recheck_intervals": [
            [broker, default, override_, recheck_intervals(broker, default, override_ or None)]
            for broker in (True, False)
            for default in (None, 0, 1, 30)
            for override_ in ("", "close", "1", "45", "99999")
        ],
    }
    lines = json.dumps(head, ensure_ascii=False, separators=(",", ":"))[:-1]
    lines += ',"outcomes":[\n' + ",\n".join(outcomes) + '\n],"cases":[\n' + ",\n".join(cases) + "\n]}\n"
    out = Path(__file__).resolve().parents[2] / "tests" / "golden" / "lifecycle.json"
    out.write_text(lines, encoding="utf-8")


if __name__ == "__main__":
    main()
