// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! A two-series line chart drawn as SVG text. No library, no script, no inline style.
//!
//! Colours, dashes and text sizes come from the classes in `stats.css`. The two series differ in
//! more than colour: dashed against solid line, and circle against square marker.

use std::fmt::{Display, Write};

use jiff::civil::Date;

use crate::{
    i18n::{self, Lang, Style, tr},
    web::view::escape,
};

const WIDTH: i64 = 640;
const HEIGHT: i64 = 280;
const LEFT: i64 = 44;
const RIGHT: i64 = 24;
const TOP: i64 = 28;
const BOTTOM: i64 = 72;
const MARKER: f64 = 5.0;
const MAX_LABELLED_POINTS: usize = 12;

// Three letters in both languages, without the dots of `i18n::Style::DayMonth`.
const MONTHS_EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS_DE: [&str; 12] = ["Jan", "Feb", "Mär", "Apr", "Mai", "Jun", "Jul", "Aug", "Sep", "Okt", "Nov", "Dez"];

/// Just the month, with the year where it starts: twelve full labels would run into each other.
fn short_label(month: Date, first: bool) -> String {
    let names = if i18n::lang() == Lang::De { MONTHS_DE } else { MONTHS_EN };
    let name = names[month.month() as usize - 1];
    if first || month.month() == 1 { format!("{name} ’{:02}", month.year() % 100) } else { name.to_owned() }
}

/// The top of the y axis: the largest value rounded up to 4, 5, 10, 20, 50, ... (at least 4).
fn nice_top(largest: i64) -> i64 {
    if largest <= 4 {
        return 4;
    }
    let mut step: i64 = 1;
    while step.saturating_mul(10) < largest {
        step *= 10;
    }
    [1, 2, 5, 10].map(|factor| step.saturating_mul(factor)).into_iter().find(|top| *top >= largest).unwrap_or(largest)
}

fn text(svg: &mut String, x: f64, y: f64, content: impl Display, class: &str, anchor: &str) {
    let content = escape(&content.to_string());
    let _ = write!(svg, r#"<text class="{class}" x="{x:.1}" y="{y:.1}" text-anchor="{anchor}">{content}</text>"#);
}

/// `points` is a list of (month, holding, removed); returns an `<svg>` element as text. `uid` is a
/// word of ours that keeps the ids apart.
pub fn line_chart(points: &[(Date, i64, i64)], uid: &str, title: &str, description: &str) -> String {
    let (plot_width, plot_height) = ((WIDTH - LEFT - RIGHT) as f64, (HEIGHT - TOP - BOTTOM) as f64);
    let top = nice_top(points.iter().map(|point| point.1.max(point.2)).max().unwrap_or(0));
    let last = points.len().saturating_sub(1);
    let x_at = |index: usize| {
        let along = if last == 0 { plot_width / 2.0 } else { plot_width * index as f64 / last as f64 };
        LEFT as f64 + along
    };
    let y_at = |value: i64| TOP as f64 + plot_height * (1.0 - value as f64 / top as f64);

    let mut svg = format!(
        r#"<svg class="stats-chart" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {HEIGHT}" role="img" aria-labelledby="{uid}-title" aria-describedby="{uid}-desc"><title id="{uid}-title">{}</title><desc id="{uid}-desc">{}</desc>"#,
        escape(title),
        escape(description),
    );
    for tick in [0, top / 2, top] {
        let y = y_at(tick);
        let right = WIDTH - RIGHT;
        let _ = write!(svg, r#"<line class="chart-grid" x1="{LEFT}" y1="{y:.1}" x2="{right}" y2="{y:.1}"/>"#);
        text(&mut svg, (LEFT - 8) as f64, y + 4.0, tick, "chart-text", "end");
    }

    let every = points.len().div_ceil(MAX_LABELLED_POINTS).max(1);
    // Below the value labels, which sit up to 18 units under the axis.
    for (index, point) in points.iter().enumerate() {
        if index % every == 0 || index == last {
            let label =
                if points.len() <= 6 { i18n::show(point.0, Style::Month) } else { short_label(point.0, index == 0) };
            // see stats.css
            let class = if (last - index) / every % 2 == 1 { "chart-text chart-other" } else { "chart-text" };
            text(&mut svg, x_at(index), (HEIGHT - BOTTOM + 34) as f64, label, class, "middle");
        }
    }

    for (class, holding) in [("chart-holding", true), ("chart-removed", false)] {
        let value = |point: &(Date, i64, i64)| if holding { point.1 } else { point.2 };
        let places: Vec<(f64, f64)> =
            points.iter().enumerate().map(|(index, point)| (x_at(index), y_at(value(point)))).collect();
        if places.len() > 1 {
            let joined: Vec<String> = places.iter().map(|(x, y)| format!("{x:.1},{y:.1}")).collect();
            let _ = write!(svg, r#"<polyline class="chart-line {class}" points="{}"/>"#, joined.join(" "));
        }
        for (index, ((x, y), point)) in places.into_iter().zip(points).enumerate() {
            let _ = if holding {
                write!(svg, r#"<circle class="chart-mark {class}" cx="{x:.1}" cy="{y:.1}" r="{MARKER}"/>"#)
            } else {
                let (left, up, side) = (x - MARKER, y - MARKER, 2.0 * MARKER);
                write!(
                    svg,
                    r#"<rect class="chart-mark {class}" x="{left:.1}" y="{up:.1}" width="{side}" height="{side}"/>"#
                )
            };
            if points.len() <= MAX_LABELLED_POINTS || index == last {
                let offset = if holding { -10.0 } else { 18.0 };
                text(&mut svg, x, y + offset, value(point), &format!("chart-value {class}-value"), "middle");
            }
        }
    }

    // Legend, as text under the axis.
    let y = HEIGHT - 14;
    for (class, name, x) in [("chart-holding", tr("Holding data"), LEFT), ("chart-removed", tr("Removed"), LEFT + 190)]
    {
        let (line, end) = (y - 4, x + 28);
        let _ = write!(svg, r#"<line class="chart-line {class}" x1="{x}" y1="{line}" x2="{end}" y2="{line}"/>"#);
        text(&mut svg, (x + 36) as f64, y as f64, name, "chart-text", "start");
    }
    svg.push_str("</svg>");
    svg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_top() {
        let tops = [0, 4, 5, 9, 11, 40, 120, i64::MAX].map(nice_top);
        assert_eq!(tops, [4, 4, 5, 10, 20, 50, 200, i64::MAX]);
    }

    #[test]
    fn texts_are_escaped_and_nothing_is_inline() {
        let day = jiff::civil::date(2026, 10, 1);
        for points in [vec![], vec![(day, 1, 0)], vec![(day, 1, 0); 30]] {
            let svg = line_chart(&points, "t", "A & B <x>", "<script>");
            assert!(svg.contains("A &amp; B &lt;x&gt;") && svg.contains("&lt;script&gt;"), "{svg}");
            assert!(!svg.contains("<script") && !svg.contains("style="), "{svg}");
        }
    }
}
