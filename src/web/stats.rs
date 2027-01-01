// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The statistics page.

use axum::response::Response;
use minijinja::{Value, context};
use serde_json::json;

use super::{
    Ctx, Failure,
    view::{page, value},
};
use crate::{
    chart,
    i18n::{self, Lang, Style, tr, tr_fmt},
    lifecycle::State,
    stats::{self, EVIDENCE, Figures, Outcome},
    subjects,
};

/// The Case list with the exact filters behind a figure: Subject, state, result, Organization.
fn cases_url(subject: Option<i64>, filter: &str) -> String {
    let query: Vec<String> = subject
        .map(|id| format!("subject={id}"))
        .into_iter()
        .chain((!filter.is_empty()).then(|| filter.to_owned()))
        .collect();
    if query.is_empty() { "/cases/".to_owned() } else { format!("/cases/?{}", query.join("&")) }
}

fn days(median: f64) -> String {
    let text = median.to_string();
    if i18n::lang() == Lang::De { text.replace('.', ",") } else { text }
}

pub fn index(ctx: &mut Ctx) -> Result<Response, Failure> {
    let db = &ctx.db;
    let subjects = subjects::all(db)?;
    let asked: Option<i64> = ctx.query.get("subject").trim().parse().ok();
    let selected = subjects.iter().find(|subject| Some(subject.id) == asked);
    let subject_id = selected.map(|subject| subject.id);

    let per_subject = stats::compute_all(db)?;
    let shown: Vec<_> =
        subjects.iter().filter(|subject| selected.is_none() || Some(subject.id) == subject_id).collect();
    let none = Figures::default();
    let columns: Vec<_> = shown
        .iter()
        .map(|subject| {
            let url = format!("/mail/subjects/{}/discoveries/", subject.id);
            (*subject, per_subject.get(&subject.id).unwrap_or(&none), url)
        })
        .collect();
    let found = stats::combine(columns.iter().map(|column| column.1));

    let evidence_rows: Vec<_> = EVIDENCE
        .iter()
        .map(|(kind, label)| {
            let cells: Vec<_> = columns
                .iter()
                .map(|(_, figures, url)| {
                    (figures.evidence.get(*kind).copied().unwrap_or(0), format!("{url}?evidence={kind}"))
                })
                .collect();
            json!({"label": tr(label), "cells": cells})
        })
        .collect();
    let all: Vec<_> = columns.iter().map(|(_, figures, url)| (figures.discoveries, url.clone())).collect();
    let brokers: Vec<_> =
        columns.iter().map(|(_, figures, url)| (figures.brokers, format!("{url}?broker=yes"))).collect();
    let discovery_rows = [
        json!({"label": tr("All Organizations found"), "cells": all}),
        json!({"label": tr("Of them Brokers"), "cells": brokers}),
    ];

    let state_rows: Vec<_> = State::ALL
        .iter()
        .filter_map(|state| {
            let count = *found.cases_by_state.get(state.as_str())?;
            let url = cases_url(subject_id, &format!("state={}", state.as_str()));
            Some(json!({"label": state.label(), "count": count, "url": url}))
        })
        .collect();
    let outcome_rows: Vec<_> = Outcome::ALL
        .iter()
        .map(|outcome| {
            let count = found.outcomes.get(outcome.as_str()).copied().unwrap_or(0);
            let url = cases_url(subject_id, &format!("result={}", outcome.as_str()));
            json!({"label": tr(outcome.label_en()), "count": count, "url": url})
        })
        .collect();

    let points = stats::history(db, subject_id, &found, i18n::today())?;
    let title = match selected {
        Some(subject) => {
            tr_fmt("Organizations holding data and removed, by month, for {name}", &[("name", &subject.name)])
        }
        None => tr("Organizations holding data and removed, by month, for the household"),
    };
    let by_month: Vec<String> = points
        .iter()
        .map(|(month, holding, removed)| {
            let month = i18n::show(*month, Style::Month);
            let values: [(&str, &dyn std::fmt::Display); 3] =
                [("month", &month), ("holding", holding), ("removed", removed)];
            tr_fmt("{month}: {holding} holding, {removed} removed", &values)
        })
        .collect();
    let description = tr("Two lines by month: Organizations holding the data, and Organizations that removed it.");
    let description = format!("{description} {}.", by_month.join("; "));
    let chart = chart::line_chart(&points, "stats-history", &title, &description);

    let organization_rows: Vec<_> = stats::organization_figures(db)?
        .into_iter()
        .map(|row| {
            let slug = &row.organization.slug;
            let on_time = row.on_time_percent().map(|percent| {
                let values: [(&str, &dyn std::fmt::Display); 3] =
                    [("on_time", &row.on_time), ("due", &row.due), ("percent", &percent)];
                tr_fmt("{on_time} of {due} ({percent}%)", &values)
            });
            json!({
                "url": format!("/organizations/o/{slug}/"),
                "cases_url": cases_url(None, &format!("organization={slug}")),
                "cases": row.cases,
                "median": row.median_days().map(days),
                "on_time": on_time,
                "id_demands": row.id_demands,
                "organization": row.organization,
            })
        })
        .collect();

    // What the mail shows, with and without a Case; for the household, the table per Subject below.
    let holding_url = match subject_id {
        Some(id) => format!("/mail/subjects/{id}/discoveries/"),
        None => "/statistics/#found".to_owned(),
    };
    let columns: Vec<_> = shown.iter().map(|subject| context!(subject => value(subject))).collect();
    let context = context! {
        subjects => value(&subjects),
        selected => selected.map(value),
        found => context!(holding => found.holding, removed => found.removed, cases => found.cases()),
        columns,
        evidence_rows => value(evidence_rows),
        discovery_rows => value(discovery_rows),
        state_rows => value(state_rows),
        all_cases_url => cases_url(subject_id, ""),
        holding_url,
        outcome_rows => value(outcome_rows),
        removed_confirmed => found.removed_confirmed,
        removed_confirmed_url => cases_url(subject_id, "result=removed_suppression"),
        removed_url => cases_url(subject_id, "result=removed"),
        chart => Value::from_safe_string(chart),
        organization_rows => value(organization_rows),
    };
    page(ctx, "stats/index.html", context)
}
