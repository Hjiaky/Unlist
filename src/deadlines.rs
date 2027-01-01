// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! When an Organization has to answer an Access Request or a Removal Request.
//!
//! Pure: no database, no clock, no network. The public holidays are bundled as rules, not dates, so
//! any year can be worked out.
//!
//! Rules (spec section 8; `docs/research/gdpr-request-requirements.md` section 2)
//!
//! - Clock start: the date the request was sent.
//! - One month: the same day-number in the following month, or the last day of that month if that day
//!   does not exist (Reg. 1182/71 Art. 3(2)(c), EDPB 01/2022 paras. 160-161; ICO counting guidance).
//! - EU, ID or details asked: the clock is paused from the ask until the answer is sent, and the due
//!   date moves by the paused days (answer date minus ask date). Clarification of a broad Access
//!   Request pauses the same way (EDPB 01/2022 para. 159). Overlapping pauses count once.
//! - UK, ID or details asked: the month starts afresh from the answer (UK GDPR Art. 12A: the "relevant
//!   time" is the latest of receipt of the request and receipt of the requested identity information).
//!   Clarification of an Access Request: the days from ask to answer, both inclusive, do not count (UK
//!   GDPR Art. 12A(5)), so the due date moves by that many days.
//! - Extension: two further months, accepted only if announced on or before the last day of the first
//!   month (after the working-day roll and any pauses), with reasons, and only once. Any other
//!   announcement is recorded and ignored (GDPR Art. 12(3); UK GDPR Art. 12A(3)-(4)).
//! - A due date on a weekend or a public holiday of the Organization's country moves to the next
//!   working day. Unknown country, or one without bundled data: weekends only.
//! - Grace: overdue from 3 days after the due date. A reminder gives 14 days. Both are fixed.
//!
//! Order of operations
//!
//! 1. Clock start: the send date (UK: replaced by the date the requested ID or details were sent).
//! 2. Months: add 1 month to the clock start, or 3 when an extension was accepted. The extended period
//!    is three months from the clock start, not two months from the end of the first, because Art. 12(3)
//!    extends the one period "by two further months" (and it is the later of the two readings, so Unlist
//!    never calls an answer late too early).
//! 3. Paused and excluded days: added to that date as calendar days. This matches the ICO's worked
//!    example (received 14 May, clarification asked 15 May and answered 18 May: the deadline is extended
//!    by four days, due 18 June).
//! 4. Working-day roll: applied once, to the final date only. Reg. 1182/71 Art. 3(4) and the ICO both
//!    roll the last day of a period; rolling an intermediate date would let one weekend move it twice.
//! 5. Grace and the reminder period are plain calendar days. They are Unlist's own margins, not legal
//!    periods, so they are not rolled.
//!
//! What the law leaves open (decided by agent, https://github.com/Hjiaky/Unlist/issues/42)
//!
//! - An extension announced on the last day of the first month counts as within the month.
//! - EU: a question asked after the deadline has passed does not pause the clock (EDPB 01/2022 para. 159
//!   allows a suspension only if the Organization asked "without undue delay"). UK: a clarification asked
//!   after the deadline changes nothing (the excluded days lie outside the period); an ID request still
//!   restarts the month, because Art. 12A sets no condition on when it is asked, and a step records that
//!   the earlier deadline had already passed.
//! - Only the first send starts the clock; a bounced send should not be passed in.
//! - Events before the clock start, answers with no open question, and a repeated question while the same
//!   one is still open are recorded in the steps and otherwise ignored.
//! - Clarification only matters for an Access Request; for a Removal Request it is recorded and ignored.
//! - While the clock is paused there is no due date: it depends on when the answer is sent.

use std::sync::LazyLock;

use jiff::{
    SignedDuration, ToSpan,
    civil::{Date, Weekday},
};
use serde_json::Value;

use crate::{
    i18n::{Style, fill, show, tr, tr_fmt, trn},
    lifecycle::{Question, Request},
    text_enum,
};

pub const GRACE_DAYS: i64 = 3;
pub const REMINDER_DAYS: i64 = 14;

text_enum!(
    /// Which rule book applies, by the Organization's Supervisory Authority.
    Jurisdiction {
        Eu = "EU",
        Uk = "UK",
    }
);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EventKind {
    Sent,
    Asked(Question),
    Answered(Question),
    ExtensionAnnounced { with_reasons: bool },
    ReminderSent,
}

/// One dated thing that happened to a request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Event {
    pub kind: EventKind,
    pub on: Date,
}

text_enum!(
    /// Why an announced extension does not count.
    Ignored {
        Late = "late",
        NoReasons = "no_reasons",
        SecondExtension = "second_extension",
    }
);

/// One line of the explanation: what happened on a day and which rule was applied.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Step {
    pub on: Date,
    pub text: String,
    /// This step started, paused, restarted or moved the deadline.
    pub moves_deadline: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Deadline {
    pub jurisdiction: Jurisdiction,
    /// In capitals, and `GB` for the United Kingdom.
    pub country: Option<String>,
    /// Whether public holidays were applied; if not, only weekends were skipped.
    pub holidays_known: bool,
    /// `None` while the clock is paused.
    pub due_date: Option<Date>,
    pub overdue_from: Option<Date>,
    pub reminder_due_date: Option<Date>,
    /// Set while a question waits for its answer.
    pub paused_since: Option<Date>,
    pub extended: bool,
    /// For each announced extension, in order: it counts, or why not.
    pub extensions: Vec<Result<(), Ignored>>,
    /// In the language that was set when the deadline was worked out.
    pub steps: Vec<Step>,
}

// --- Calendar arithmetic -----------------------------------------------------------------------

// Dates come from forms and from mail: one at the end of the calendar must not panic.
fn plus_days(day: Date, days: i64) -> Date {
    day.saturating_add(SignedDuration::from_hours(24 * days))
}

/// The same day-number in a later month, or the last day of that month if the day does not exist.
fn plus_months(day: Date, months: i32) -> Date {
    day.saturating_add(months.months())
}

fn days_between(from: Date, to: Date) -> i64 {
    from.duration_until(to).as_hours() / 24
}

/// Western (Gregorian) Easter Sunday, by the anonymous Gregorian algorithm (Meeus/Jones/Butcher).
fn easter_sunday(year: i16) -> Option<Date> {
    let y = i32::from(year);
    let a = y % 19;
    let (b, c) = (y / 100, y % 100);
    let (d, e) = (b / 4, b % 4);
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let (i, k) = (c / 4, c % 4);
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month_and_day = h + l - 7 * m + 114;
    Date::new(year, (month_and_day / 31) as i8, (month_and_day % 31 + 1) as i8).ok()
}

fn weekday_date(day: Date) -> String {
    show(day, Style::Weekday)
}

// --- Public holidays ---------------------------------------------------------------------------

static COUNTRIES: LazyLock<Value> = LazyLock::new(|| {
    let mut file: Value = serde_json::from_str(include_str!("../unlist/cases/data/holidays.json"))
        .expect("the bundled holidays are valid JSON");
    file["countries"].take()
});

const SUBSTITUTE: &str = "substitute day for ";

fn weekday(name: &str) -> Option<Weekday> {
    let names = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
    let at = names.iter().position(|known| *known == name)?;
    Weekday::from_monday_zero_offset(at as i8).ok()
}

/// The day a rule of `holidays.json` means in one year; the rules are in `HOLIDAYS-README.md`.
fn rule_date(rule: &Value, year: i16) -> Option<Date> {
    let number = |field: &Value| field.as_i64().and_then(|n| i8::try_from(n).ok());
    let in_month = |day: i8| Date::new(year, number(&rule["month"])?, day).ok();
    match rule["rule"].as_str()? {
        "fixed" => in_month(number(&rule["day"])?),
        "easter" => Some(plus_days(easter_sunday(year)?, rule["offset"].as_i64()?)),
        "nth_weekday" => {
            if let Some(unless) = rule.get("unless_day_falls_on") {
                let day = in_month(number(&unless["day"])?)?;
                if day.weekday() == weekday(unless["weekday"].as_str()?)? {
                    return Some(day);
                }
            }
            in_month(1)?.nth_weekday_of_month(number(&rule["nth"])?, weekday(rule["weekday"].as_str()?)?).ok()
        }
        "weekday_on_or_after" => {
            let wanted = weekday(rule["weekday"].as_str()?)?;
            in_month(number(&rule["day"])?)?.series(1.day()).find(|day| day.weekday() == wanted)
        }
        _ => None,
    }
}

/// The public holidays of a country in one year, with their English and local names.
fn holidays(country: &str, year: i16) -> Vec<(Date, String)> {
    let mut found: Vec<(Date, String)> = Vec::new();
    let mut substitutes = Vec::new();
    for rule in COUNTRIES[country]["holidays"].as_array().into_iter().flatten() {
        let limit = |field: &str| rule[field].as_i64().unwrap_or(year.into());
        if i64::from(year) < limit("from_year") || i64::from(year) > limit("until_year") {
            continue;
        }
        let (Some(day), Some(name)) = (rule_date(rule, year), rule["name"].as_str()) else { continue };
        let label = match rule["local_name"].as_str() {
            Some(local) if local != name => format!("{name} ({local})"),
            _ => name.to_owned(),
        };
        if rule["substitute"] == true && is_weekend(day) {
            substitutes.push((day, label.clone()));
        }
        match found.iter_mut().find(|(other, _)| *other == day) {
            Some((_, both)) => *both = format!("{both} / {label}"),
            None => found.push((day, label)),
        }
    }
    // England and Wales: a bank holiday on a weekend gets the next weekday that is not already a
    // holiday ("bank holiday in lieu"), e.g. Christmas on Saturday and Boxing Day on Sunday give
    // Monday 27 and Tuesday 28 December.
    substitutes.sort();
    for (day, label) in substitutes {
        let free = day.series(1.day()).find(|day| !is_weekend(*day) && !found.iter().any(|(other, _)| other == day));
        found.extend(free.map(|free| (free, format!("{SUBSTITUTE}{label}"))));
    }
    found
}

/// A holiday's label in the reader's language: `Good Friday (Karfreitag)`, `Karfreitag`.
///
/// As in Python, a local name that itself has ` / ` in it (Belgium, Switzerland) is cut there too, which
/// puts a bracket in the wrong place.
fn spoken(label: &str) -> String {
    if let Some(holiday) = label.strip_prefix(SUBSTITUTE) {
        return tr_fmt("substitute day for {holiday}", &[("holiday", &spoken(holiday))]);
    }
    if label.contains(" / ") {
        return label.split(" / ").map(spoken).collect::<Vec<_>>().join(" / ");
    }
    let (name, local) = label.split_once(" (").unwrap_or((label, ""));
    let (known, local) = (tr(name), local.strip_suffix(')').unwrap_or(local));
    if local.is_empty() || local == known { known } else { format!("{known} ({local})") }
}

fn is_weekend(day: Date) -> bool {
    matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday)
}

fn non_working_reason(day: Date, country: Option<&str>) -> Option<String> {
    if is_weekend(day) {
        return Some(tr("a weekend day"));
    }
    let country = country?;
    let (_, holiday) = holidays(country, day.year()).into_iter().find(|(other, _)| *other == day)?;
    let name = tr(COUNTRIES[country]["name"].as_str().unwrap_or(country));
    Some(tr_fmt("a public holiday in {country}: {holiday}", &[("country", &name), ("holiday", &spoken(&holiday))]))
}

/// `day` itself if it is a working day, else the first working day after it.
fn next_working_day(day: Date, country: Option<&str>) -> Date {
    day.series(1.day()).find(|day| non_working_reason(*day, country).is_none()).unwrap_or(day)
}

// --- The engine --------------------------------------------------------------------------------

fn asks_for(question: Question) -> String {
    tr(match question {
        Question::IdOrDetails => "proof of identity or further details",
        Question::Clarification => "clarification of what the Access Request covers",
    })
}

fn in_days(n: i64) -> String {
    fill(&trn("{n} day", "{n} days", n), &[("n", &n)])
}

/// Running state while the events are replayed in the order of their dates.
struct Clock<'a> {
    jurisdiction: Jurisdiction,
    country: Option<&'a str>,
    request: Request,
    /// The day the current period runs from: the send date, or in the UK the date ID was sent.
    start: Date,
    /// Paused and excluded days so far.
    shift: i64,
    open: Vec<(Question, Date)>,
    /// EU: the start of the current pause, which overlapping questions share.
    pause_began: Option<Date>,
    extensions: Vec<Result<(), Ignored>>,
    reminder_due: Option<Date>,
    steps: Vec<Step>,
}

impl Clock<'_> {
    fn eu(&self) -> bool {
        self.jurisdiction == Jurisdiction::Eu
    }

    fn law(&self, eu: &str, uk: &str) -> String {
        tr(if self.eu() { eu } else { uk })
    }

    fn step(&mut self, on: Date, text: String, moves_deadline: bool) {
        self.steps.push(Step { on, text, moves_deadline });
    }

    fn extended(&self) -> bool {
        self.extensions.contains(&Ok(()))
    }

    /// The end of the period before it is moved to a working day.
    fn raw_due(&self, months: i32) -> Date {
        plus_days(plus_months(self.start, months), self.shift)
    }

    fn months(&self) -> i32 {
        if self.extended() { 3 } else { 1 }
    }

    fn due(&self, months: i32) -> Date {
        next_working_day(self.raw_due(months), self.country)
    }

    fn due_sentence(&self) -> String {
        if self.open.is_empty() {
            let end = weekday_date(self.raw_due(self.months()));
            tr_fmt("The period now ends on {date}.", &[("date", &end)])
        } else {
            tr("The clock stays paused while another question is unanswered.")
        }
    }

    fn sent(&mut self) {
        let text = self.law(
            "Request sent on {date}; the clock starts on that day. Art. 12(3) GDPR: the Organization must answer \
             within one month of receipt, counted under Reg. 1182/71 as EDPB Guidelines 01/2022 paras. 160-161 \
             explain.",
            "Request sent on {date}; the clock starts on that day. UK GDPR Arts. 12(3) and 12A: the Organization must \
             answer within one month beginning with receipt, counted as the ICO's guidance explains.",
        );
        let text = fill(&text, &[("date", &weekday_date(self.start))]);
        let one_month = plus_months(self.start, 1);
        let day = self.start.day();
        let end = if one_month.day() == day {
            tr_fmt("One month later is {date}.", &[("date", &weekday_date(one_month))])
        } else {
            tr_fmt(
                "The month after has no day {day}, so the period ends on the last day of that month, {date}.",
                &[("day", &day), ("date", &weekday_date(one_month))],
            )
        };
        self.step(self.start, format!("{text} {end}"), true);
    }

    fn sent_again(&mut self, on: Date) {
        let text = tr_fmt(
            "Sent again on {date}. The clock still runs from the first send date, {start}.",
            &[("date", &weekday_date(on)), ("start", &weekday_date(self.start))],
        );
        self.step(on, text, false);
    }

    fn asked(&mut self, question: Question, on: Date) {
        let (what, date) = (asks_for(question), weekday_date(on));
        if question == Question::Clarification && self.request == Request::Removal {
            let text = tr_fmt(
                "On {date} the Organization asked for {what}. A clarification only pauses the clock for an Access \
                 Request, so the deadline does not move.",
                &[("date", &date), ("what", &what)],
            );
            return self.step(on, text, false);
        }
        if let Some((_, earlier)) = self.open.iter().find(|(open, _)| *open == question) {
            let text = tr_fmt(
                "On {date} the Organization asked again for {what} while the earlier question, of {earlier}, was \
                 still unanswered. The clock stays paused.",
                &[("date", &date), ("what", &what), ("earlier", &weekday_date(*earlier))],
            );
            return self.step(on, text, false);
        }
        // While another question is open there is no deadline that could have passed.
        let deadline = self.open.is_empty().then(|| self.due(self.months()));
        let passed = deadline.filter(|due| on > *due).map(weekday_date);
        if let Some(passed) = passed.as_ref().filter(|_| self.eu() || question == Question::Clarification) {
            let text = self.law(
                "On {date} the Organization asked for {what}, after the deadline of {deadline} had passed. This does \
                 not pause the clock: a pause needs the question to be asked without undue delay (EDPB Guidelines \
                 01/2022 para. 159).",
                "On {date} the Organization asked for {what}, after the deadline of {deadline} had passed. This does \
                 not pause the clock: the days excluded by UK GDPR Art. 12A(5) would lie after the period had already \
                 ended.",
            );
            let text = fill(&text, &[("date", &date), ("what", &what), ("deadline", passed)]);
            return self.step(on, text, false);
        }

        self.open.push((question, on));
        let sentence = if self.eu() {
            self.pause_began.get_or_insert(on);
            "On {date} the Organization asked for {what}. The clock is paused from this day until the answer is sent \
             (EDPB Guidelines 01/2022 para. 159)."
        } else if question == Question::IdOrDetails {
            "On {date} the Organization asked for {what}. Under UK GDPR Art. 12A the month starts afresh on the day \
             the requested information is received."
        } else {
            "On {date} the Organization asked for {what}. Under UK GDPR Art. 12A(5) the days from this day until the \
             day the answer is received, both inclusive, do not count."
        };
        let mut text = tr_fmt(sentence, &[("date", &date), ("what", &what)]);
        if let Some(passed) = passed {
            text += " ";
            text += &tr_fmt(
                "The deadline of {deadline} had already passed when it asked; UK GDPR Art. 12A still restarts the \
                 month.",
                &[("deadline", &passed)],
            );
        }
        self.step(on, text, true);
    }

    fn answered(&mut self, question: Question, on: Date) {
        let (what, date) = (asks_for(question), weekday_date(on));
        let Some(at) = self.open.iter().position(|(open, _)| *open == question) else {
            let text = tr_fmt(
                "On {date} the Subject answered about {what}. No question had paused the clock, so nothing moves.",
                &[("date", &date), ("what", &what)],
            );
            return self.step(on, text, false);
        };
        let (_, asked_on) = self.open.remove(at);
        let mut parts = vec![tr_fmt(
            "On {date} the Subject answered the Organization's question of {asked} ({what}).",
            &[("date", &date), ("asked", &weekday_date(asked_on)), ("what", &what)],
        )];
        if self.eu() {
            // While another question is open, the pause goes on.
            if let Some(began) = self.pause_began.take_if(|_| self.open.is_empty()) {
                let paused = days_between(began, on);
                self.shift += paused;
                parts.push(tr_fmt(
                    "The clock was paused from {began} to {date}, {days}, so the deadline moves by {days}.",
                    &[("began", &weekday_date(began)), ("date", &date), ("days", &in_days(paused))],
                ));
            }
        } else if question == Question::IdOrDetails {
            self.start = on;
            self.shift = 0;
            let sentence = if self.extended() {
                "Under UK GDPR Art. 12A this is the new start: the period is three months (one month and the \
                 two-month extension) from {date}."
            } else {
                "Under UK GDPR Art. 12A this is the new start: the period is one month from {date}."
            };
            parts.push(tr_fmt(sentence, &[("date", &date)]));
        } else {
            // Days before a new start, set by an answer with ID, lie outside the period.
            let counted_from = asked_on.max(self.start);
            let excluded = days_between(counted_from, on) + 1;
            self.shift += excluded;
            parts.push(tr_fmt(
                "The days from {began} to {date}, both inclusive, do not count (UK GDPR Art. 12A(5)): {days}, so the \
                 deadline moves by {days}.",
                &[("began", &weekday_date(counted_from)), ("date", &date), ("days", &in_days(excluded))],
            ));
        }
        parts.push(self.due_sentence());
        self.step(on, parts.join(" "), true);
    }

    fn extension(&mut self, with_reasons: bool, on: Date) {
        let date = weekday_date(on);
        if self.extended() {
            self.extensions.push(Err(Ignored::SecondExtension));
            let text = tr_fmt(
                "On {date} the Organization announced another extension. Only one extension of two months is allowed \
                 ({law}), so it is recorded and ignored.",
                &[("date", &date), ("law", &self.law("Art. 12(3) GDPR", "UK GDPR Art. 12A(3)"))],
            );
            return self.step(on, text, false);
        }

        // While the clock is paused, the first month has not ended.
        let first_month_end = self.open.is_empty().then(|| self.due(1));
        let end = first_month_end.map(weekday_date).unwrap_or_default();
        let late = first_month_end.is_some_and(|end| on > end);
        let sentence = match (late, with_reasons) {
            (true, false) => {
                "On {date} the Organization announced an extension, but it came after the first month ended on {end} \
                 and it gave no reasons for the delay."
            }
            (true, true) => {
                "On {date} the Organization announced an extension, but it came after the first month ended on {end}."
            }
            (false, false) => {
                "On {date} the Organization announced an extension, but it gave no reasons for the delay."
            }
            (false, true) if first_month_end.is_none() => {
                "On {date} the Organization announced an extension with reasons, while the clock was paused, so within \
                 the first month."
            }
            (false, true) => {
                "On {date} the Organization announced an extension with reasons, within the first month, which ended \
                 on {end}."
            }
        };
        let mut parts = vec![
            tr_fmt(sentence, &[("date", &date), ("end", &end)]),
            self.law(
                "Art. 12(3) GDPR allows two further months only if the Organization says so within one month of \
                 receipt, with the reasons.",
                "UK GDPR Art. 12A(3)-(4) allows two further months only if the Organization says so before the end of \
                 the first month, stating the reasons.",
            ),
        ];
        let counts = !late && with_reasons;
        if counts {
            self.extensions.push(Ok(()));
            let start = weekday_date(self.start);
            parts.push(tr_fmt("The period is now three months from {start}.", &[("start", &start)]));
            parts.push(self.due_sentence());
        } else {
            self.extensions.push(Err(if late { Ignored::Late } else { Ignored::NoReasons }));
            parts.push(tr("So the extension is recorded and ignored."));
        }
        self.step(on, parts.join(" "), counts);
    }

    fn reminder(&mut self, on: Date) {
        let until = plus_days(on, REMINDER_DAYS);
        self.reminder_due = Some(until);
        let text = tr_fmt(
            "Reminder sent on {date}, giving the Organization {days} days, until {until}. This does not change the \
             legal deadline.",
            &[("date", &weekday_date(on)), ("days", &REMINDER_DAYS), ("until", &weekday_date(until))],
        );
        self.step(on, text, false);
    }

    /// The end: paused, or the due date with why it is that day.
    fn finish(mut self) -> Deadline {
        let holidays_known = self.country.is_some_and(|country| COUNTRIES.get(country).is_some());
        let first_open = self.open.iter().map(|(_, on)| *on).min();
        let paused_since = first_open.map(|first| self.pause_began.unwrap_or(first));
        let due_date = match paused_since {
            Some(since) => {
                self.explain_pause(since);
                None
            }
            None => Some(self.explain_due(holidays_known)),
        };
        Deadline {
            jurisdiction: self.jurisdiction,
            country: self.country.map(str::to_owned),
            holidays_known,
            due_date,
            overdue_from: due_date.map(|due| plus_days(due, GRACE_DAYS)),
            reminder_due_date: self.reminder_due,
            paused_since,
            extended: self.extended(),
            extensions: self.extensions,
            steps: self.steps,
        }
    }

    fn explain_pause(&mut self, since: Date) {
        let waiting: Vec<String> = self.open.iter().map(|(question, _)| asks_for(*question)).collect();
        let text = tr_fmt(
            "The clock has been paused since {date}, waiting for the Subject to send {what}. The deadline is set \
             again once the answer is sent.",
            &[("date", &weekday_date(since)), ("what", &waiting.join(&tr(" and ")))],
        );
        self.step(since, text, false);
    }

    fn explain_due(&mut self, holidays_known: bool) -> Date {
        let raw = self.raw_due(self.months());
        let due = next_working_day(raw, self.country);
        match self.country {
            None => {
                let text = tr("The Organization's country is unknown, so only weekends count as non-working days.");
                self.step(raw, text, false);
            }
            Some(country) if !holidays_known => {
                let text = tr_fmt(
                    "Unlist has no public holidays for country {country}, so only weekends count as non-working days.",
                    &[("country", &country)],
                );
                self.step(raw, text, false);
            }
            Some(_) => {}
        }
        if due == raw {
            let date = weekday_date(due);
            self.step(raw, tr_fmt("{date} is a working day, so the deadline is {date}.", &[("date", &date)]), false);
        } else {
            let skipped: Vec<String> = raw
                .series(1.day())
                .take_while(|day| *day < due)
                .filter_map(|day| {
                    let reason = non_working_reason(day, self.country)?;
                    Some(tr_fmt("{date} is {reason}", &[("date", &weekday_date(day)), ("reason", &reason)]))
                })
                .collect();
            let law = self.law("Reg. 1182/71 Art. 3(4), EDPB Guidelines 01/2022 para. 161", "ICO guidance");
            let text = tr_fmt(
                "{skipped}. A deadline on a weekend or public holiday moves to the next working day ({law}): the \
                 deadline is {date}.",
                &[("skipped", &skipped.join("; ")), ("law", &law), ("date", &weekday_date(due))],
            );
            self.step(raw, text, true);
        }
        let text = tr_fmt(
            "Unlist treats the request as overdue from {date}, {days} days after the deadline, to allow for \
             differences in counting.",
            &[("date", &weekday_date(plus_days(due, GRACE_DAYS))), ("days", &GRACE_DAYS)],
        );
        self.step(due, text, false);
        due
    }
}

/// Replay what happened to a request and work out its deadline; `None` if it was never sent.
///
/// The events may come in any order. On the same day a send comes first; otherwise the given order is
/// kept. `country` is the Organization's (ISO 3166 alpha-2), if known.
pub fn compute_deadline(
    jurisdiction: Jurisdiction,
    country: Option<&str>,
    request: Request,
    events: &[Event],
) -> Option<Deadline> {
    let mut events = events.to_vec();
    events.sort_by_key(|event| (event.on, event.kind != EventKind::Sent));
    let first_sent = events.iter().position(|event| event.kind == EventKind::Sent)?;
    let code = country.unwrap_or_default().trim().to_uppercase();
    let code = if code == "UK" { "GB" } else { code.as_str() };
    let mut clock = Clock {
        jurisdiction,
        country: Some(code).filter(|code| !code.is_empty()),
        request,
        start: events[first_sent].on,
        shift: 0,
        open: Vec::new(),
        pause_began: None,
        extensions: Vec::new(),
        reminder_due: None,
        steps: Vec::new(),
    };
    for event in &events[..first_sent] {
        let text = tr_fmt(
            "Something recorded for {date} lies before the request was sent, and is ignored.",
            &[("date", &weekday_date(event.on))],
        );
        clock.step(event.on, text, false);
    }
    clock.sent();
    for event in &events[first_sent + 1..] {
        match event.kind {
            EventKind::Sent => clock.sent_again(event.on),
            EventKind::Asked(question) => clock.asked(question, event.on),
            EventKind::Answered(question) => clock.answered(question, event.on),
            EventKind::ExtensionAnnounced { with_reasons } => clock.extension(with_reasons, event.on),
            EventKind::ReminderSent => clock.reminder(event.on),
        }
    }
    Some(clock.finish())
}
