// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Every figure on the statistics page, every query behind it, and the monthly snapshots (spec
//! section 11).
//!
//! Definitions, per Subject and Organization (one Organization is counted once per Subject):
//!
//! - Holding data: a Listing was found at the Organization and has not been removed since (a Case
//!   where the Organization sent the data it holds, and the Subject has not had it removed); or, with
//!   no Listing known, a Discovery with account evidence or better that was not ignored, unless a
//!   Case closed as "nothing held" or "removed".
//! - Removed: the Organization confirmed a removal, and it has not been found listing again.
//!
//! A Case's standing is worked out from its events, in order (`case_standing`). Nothing here scores,
//! ranks or compares Subjects; the figures only count.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::{
    db,
    deadlines::{self, Jurisdiction},
    i18n, letters,
    lifecycle::{DraftKind, Request},
    model::{Case, Event, Organization, Record, Subject},
    text_enum,
};

text_enum!(
    /// How a Case came out, in the order the page shows them.
    Outcome {
        Removed = "removed",
        NothingHeld = "nothing_held",
        Refused = "refused",
        Kept = "kept",
    }
);

impl Outcome {
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Removed => "Removed",
            Self::NothingHeld => "Nothing held",
            Self::Refused => "Refused or partly done",
            Self::Kept => "Kept by choice",
        }
    }
}

/// What the mail showed, the strongest first, with the labels.
pub const EVIDENCE: [(&str, &str); 5] = [
    ("order_markup", "Order or booking confirmation"),
    ("transaction", "Order, receipt, invoice or shipping"),
    ("account", "Account notice"),
    ("bulk", "Newsletter or other bulk mail"),
    ("none", "Unsorted"),
];
pub(crate) const ACCOUNT_OR_BETTER: [&str; 3] = ["order_markup", "transaction", "account"];

/// What an Organization's first answer to a request can be (not a bounce, not an extension).
const ANSWER_KINDS: [&str; 5] = ["nothing_held", "listing_found", "removed", "refused", "id_or_details_asked"];

/// Where a Case stands, as its events tell it.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Standing {
    /// `None` while undecided.
    pub outcome: Option<Outcome>,
    pub listing_known: bool,
    pub suppression_confirmed: bool,
}

/// Replay a Case's events (in order) into its standing.
pub fn case_standing(events: &[Event]) -> Standing {
    let mut now = Standing::default();
    for event in events {
        let decided = |outcome| Standing { outcome: Some(outcome), ..Standing::default() };
        match event.kind.as_str() {
            "listing_found" => now = Standing { listing_known: true, ..Standing::default() },
            "removed" => {
                now = decided(Outcome::Removed);
                now.suppression_confirmed = event.suppression_confirmed == Some(true);
            }
            "nothing_held" => now = decided(Outcome::NothingHeld),
            "refused" => now.outcome = Some(Outcome::Refused),
            "listing_kept" => now.outcome = Some(Outcome::Kept),
            // The question is open again.
            "reopened" if event.details["state"] != "refused" => {
                now.outcome = now.outcome.filter(|outcome| !matches!(outcome, Outcome::Kept | Outcome::Refused));
            }
            _ => {}
        }
    }
    now
}

/// The figures of one Subject, or of the household (the sum of its Subjects).
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Figures {
    /// Discovery evidence kind to Organizations.
    pub evidence: BTreeMap<String, i64>,
    pub discoveries: i64,
    /// Discoveries that are Brokers.
    pub brokers: i64,
    pub cases_by_state: BTreeMap<&'static str, i64>,
    pub outcomes: BTreeMap<&'static str, i64>,
    /// Of the removed, with a confirmed Suppression Record.
    pub removed_confirmed: i64,
    pub holding: i64,
    pub removed: i64,
}

impl Figures {
    pub fn cases(&self) -> i64 {
        self.cases_by_state.values().sum()
    }

    /// The figures as a snapshot keeps them.
    pub fn counts(&self) -> serde_json::Value {
        json!({
            "evidence": self.evidence,
            "discoveries": self.discoveries,
            "brokers": self.brokers,
            "cases": self.cases_by_state,
            "outcomes": self.outcomes,
            "removed_confirmed": self.removed_confirmed,
        })
    }
}

/// The household: the sum of the Subjects' figures.
pub fn combine<'a>(parts: impl IntoIterator<Item = &'a Figures>) -> Figures {
    let mut total = Figures::default();
    for part in parts {
        for (kind, count) in &part.evidence {
            *total.evidence.entry(kind.clone()).or_default() += count;
        }
        for (state, count) in &part.cases_by_state {
            *total.cases_by_state.entry(state).or_default() += count;
        }
        for (outcome, count) in &part.outcomes {
            *total.outcomes.entry(outcome).or_default() += count;
        }
        total.discoveries += part.discoveries;
        total.brokers += part.brokers;
        total.removed_confirmed += part.removed_confirmed;
        total.holding += part.holding;
        total.removed += part.removed;
    }
    total
}

/// Every Case with its events in order, in two queries however many Cases there are.
pub fn cases(db: &Connection) -> rusqlite::Result<Vec<(Case, Vec<Event>)>> {
    let mut events: HashMap<i64, Vec<Event>> = HashMap::new();
    for event in Event::all(db, "ORDER BY case_id, occurred_on, id", [])? {
        events.entry(event.case_id).or_default().push(event);
    }
    let cases = Case::all(db, "ORDER BY id", [])?;
    Ok(cases
        .into_iter()
        .map(|case| {
            let mut events = events.remove(&case.id).unwrap_or_default();
            // By the moment, not by its text: "12:00:00.5Z" sorts before "12:00:00Z".
            events.sort_by_key(|event| (event.occurred_on, event.recorded_at, event.id));
            (case, events)
        })
        .collect())
}

/// Figures for every Subject, by Subject id (a Subject with nothing yet has empty figures).
pub fn compute_all(db: &Connection) -> rusqlite::Result<BTreeMap<i64, Figures>> {
    let mut result: BTreeMap<i64, Figures> =
        Subject::all(db, "", [])?.iter().map(|subject| (subject.id, Figures::default())).collect();

    // (Subject, Organization) to: may the mail alone say that the Organization holds data?
    let mut discoveries: HashMap<(i64, i64), bool> = HashMap::new();
    let mut query = db.prepare(
        "SELECT d.subject_id, d.organization_id, d.evidence, d.status, o.broker FROM mail_discovery d \
         JOIN organizations_organization o ON o.id = d.organization_id",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let (subject, organization): (i64, i64) = (row.get(0)?, row.get(1)?);
        let (evidence, status, broker): (String, String, bool) = (row.get(2)?, row.get(3)?, row.get(4)?);
        let Some(found) = result.get_mut(&subject) else { continue };
        let says = status != "ignored" && ACCOUNT_OR_BETTER.contains(&evidence.as_str());
        discoveries.insert((subject, organization), says);
        *found.evidence.entry(evidence).or_default() += 1;
        found.discoveries += 1;
        found.brokers += i64::from(broker);
    }

    let mut standings: HashMap<(i64, i64), Standing> = HashMap::new();
    for (case, events) in cases(db)? {
        let Some(found) = result.get_mut(&case.subject_id) else { continue };
        *found.cases_by_state.entry(case.state.as_str()).or_default() += 1;
        let standing = case_standing(&events);
        standings.insert((case.subject_id, case.organization_id), standing);
        if let Some(outcome) = standing.outcome {
            *found.outcomes.entry(outcome.as_str()).or_default() += 1;
            let confirmed = outcome == Outcome::Removed && standing.suppression_confirmed;
            found.removed_confirmed += i64::from(confirmed);
        }
    }

    let keys: BTreeSet<&(i64, i64)> = standings.keys().chain(discoveries.keys()).collect();
    for key in keys {
        let Some(found) = result.get_mut(&key.0) else { continue };
        let standing = standings.get(key).copied().unwrap_or_default();
        if standing.outcome == Some(Outcome::Removed) {
            found.removed += 1;
        } else if standing.listing_known
            || (standing.outcome != Some(Outcome::NothingHeld) && discoveries.get(key) == Some(&true))
        {
            found.holding += 1;
        }
    }
    Ok(result)
}

// --- Per Organization (this instance only) -------------------------------------------------------

#[derive(Debug)]
pub struct OrganizationFigures {
    pub organization: Organization,
    pub cases: i64,
    /// Days to the first answer, of each answered request, in ascending order.
    pub days: Vec<i64>,
    /// Requests that were answered, or should have been by now.
    pub due: i64,
    pub on_time: i64,
    pub id_demands: i64,
}

impl OrganizationFigures {
    pub fn answered(&self) -> usize {
        self.days.len()
    }

    pub fn median_days(&self) -> Option<f64> {
        let middle = self.days.len() / 2;
        let high = *self.days.get(middle)?;
        let low = if self.days.len().is_multiple_of(2) { self.days[middle - 1] } else { high };
        Some((low + high) as f64 / 2.0)
    }

    pub fn on_time_percent(&self) -> Option<i64> {
        // Halves go to the even number, as Python's `round` does.
        (self.due > 0).then(|| (100.0 * self.on_time as f64 / self.due as f64).round_ties_even() as i64)
    }
}

/// The draft a send made, if it starts a deadline round: the requests, and a reconsider reply
/// (which asks for an answer within one month).
fn round_start(event: &Event) -> Option<DraftKind> {
    let kind = DraftKind::parse(event.details["draft_kind"].as_str()?)?;
    let starts = matches!(kind, DraftKind::AccessRequest | DraftKind::RemovalRequest | DraftKind::Reconsider);
    (event.kind == "sent" && starts).then_some(kind)
}

/// Count the rounds of a Case that were answered, or whose deadline passed without an answer.
fn count_rounds(row: &mut OrganizationFigures, subject: &Subject, events: &[Event]) {
    let mut starts: Vec<(usize, DraftKind)> =
        events.iter().enumerate().filter_map(|(at, event)| Some((at, round_start(event)?))).collect();
    starts.push((events.len(), DraftKind::Reminder)); // the end of the last round
    for pair in starts.windows(2) {
        let (start, kind) = pair[0];
        let group = &events[start..pair[1].0];
        let Some((sent, rest)) = group.split_first() else { continue };
        if rest
            .iter()
            .find(|event| matches!(event.kind.as_str(), "bounce" | "sent"))
            .is_some_and(|e| e.kind == "bounce")
        {
            continue; // it never arrived: the clock never started
        }
        let Some(at) = rest.iter().position(|event| ANSWER_KINDS.contains(&event.kind.as_str())) else {
            row.due += i64::from(group.iter().any(|event| event.kind == "overdue"));
            continue;
        };
        let answered_on = rest[at].occurred_on;
        // The send and any extension. A reminder does not move the deadline here: an answer that
        // needed a reminder came late.
        let mut before = vec![deadlines::Event { kind: deadlines::EventKind::Sent, on: sent.occurred_on }];
        before.extend(rest[..at].iter().filter(|event| event.kind == "extension_announced").map(|event| {
            let with_reasons = event.details["with_reasons"].as_bool().unwrap_or_default();
            deadlines::Event { kind: deadlines::EventKind::ExtensionAnnounced { with_reasons }, on: event.occurred_on }
        }));
        let organization = &row.organization;
        let jurisdiction = sent.details["jurisdiction"]
            .as_str()
            .and_then(Jurisdiction::parse)
            .or_else(|| Jurisdiction::parse(letters::jurisdiction_for(organization, subject)))
            .unwrap_or(Jurisdiction::Eu);
        let deadline = deadlines::compute_deadline(
            jurisdiction,
            letters::country_for(organization).as_deref(),
            kind.request().unwrap_or(Request::Removal),
            &before,
        );
        let on_time = deadline.and_then(|deadline| deadline.overdue_from).is_none_or(|from| answered_on < from);
        row.due += 1;
        row.on_time += i64::from(on_time);
        row.days.push((answered_on - sent.occurred_on).get_days().into());
    }
}

/// One row per Organization with at least one Case, the slowest to answer first. All Subjects of
/// this instance.
pub fn organization_figures(db: &Connection) -> rusqlite::Result<Vec<OrganizationFigures>> {
    let subjects: HashMap<i64, Subject> =
        Subject::all(db, "", [])?.into_iter().map(|subject| (subject.id, subject)).collect();
    let which = "WHERE id IN (SELECT organization_id FROM cases_case)";
    let mut rows: HashMap<i64, OrganizationFigures> = Organization::all(db, which, [])?
        .into_iter()
        .map(|organization| {
            let id = organization.id;
            let row =
                OrganizationFigures { organization, cases: 0, days: Vec::new(), due: 0, on_time: 0, id_demands: 0 };
            (id, row)
        })
        .collect();
    for (case, events) in cases(db)? {
        let (Some(row), Some(subject)) = (rows.get_mut(&case.organization_id), subjects.get(&case.subject_id)) else {
            continue;
        };
        row.cases += 1;
        row.id_demands += events.iter().filter(|event| event.kind == "id_or_details_asked").count() as i64;
        count_rounds(row, subject, &events);
    }
    let mut rows: Vec<_> = rows.into_values().collect();
    for row in &mut rows {
        row.days.sort_unstable();
    }
    // Where nothing was due yet: last.
    rows.sort_by_cached_key(|row| {
        let share = row.on_time_percent();
        let twice_median = row.median_days().map_or(0, |median| (median * 2.0) as i64);
        let organization = &row.organization;
        (share.is_none(), share, -twice_median, organization.name.to_lowercase(), organization.id)
    });
    Ok(rows)
}

// --- Monthly snapshots ---------------------------------------------------------------------------

/// Write (or rewrite) this month's snapshots. Once a day: a second call the same day does nothing.
/// Returns whether anything was written. It only keeps counts, never a name.
pub fn record_snapshots(db: &mut Connection, today: Date) -> rusqlite::Result<bool> {
    let month = today.first_of_month();
    let change = db::write(db)?;
    let last: Option<jiff::Timestamp> = change
        .query_row(
            "SELECT updated_at FROM stats_monthlysnapshot WHERE month = ?1 AND subject_id IS NULL",
            [month],
            |row| row.get(0),
        )
        .optional()?;
    if last.is_some_and(|at| at.to_zoned_datetime(i18n::zone()).date() >= today) {
        return Ok(false);
    }
    let per_subject = compute_all(&change)?;
    change.execute("DELETE FROM stats_monthlysnapshot WHERE month = ?1", [month])?;
    // With nobody in the household there is nothing to record. A row of zeros would make an empty
    // instance look used, and a backup could not be restored into it.
    if !per_subject.is_empty() {
        let household = combine(per_subject.values());
        let rows = per_subject.iter().map(|(id, found)| (Some(*id), found)).chain([(None, &household)]);
        for (subject, found) in rows {
            change.execute(
                "INSERT INTO stats_monthlysnapshot (month, subject_id, holding, removed, counts, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![month, subject, found.holding, found.removed, found.counts(), i18n::now()],
            )?;
        }
    }
    change.commit()?;
    Ok(!per_subject.is_empty())
}

/// (month, holding, removed) for each earlier month with a snapshot, then the live current month.
/// `subject` is `None` for the household.
pub fn history(
    db: &Connection,
    subject: Option<i64>,
    live: &Figures,
    today: Date,
) -> rusqlite::Result<Vec<(Date, i64, i64)>> {
    let current = today.first_of_month();
    let mut months: Vec<(Date, i64, i64)> = db
        .prepare(
            "SELECT month, holding, removed FROM stats_monthlysnapshot WHERE subject_id IS ?1 AND month < ?2 \
             ORDER BY month",
        )?
        .query_map(params![subject, current], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    months.push((current, live.holding, live.removed));
    Ok(months)
}
