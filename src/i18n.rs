// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The interface in English and German, texts that are stored and read later in either, and dates.
//!
//! The language belongs to the thread: `with_lang` sets it for one page or one letter. English is
//! what the code says; the German is in the `.po` files, read once.

use std::{cell::Cell, collections::HashMap, fmt::Display, sync::LazyLock};

use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde_json::{Map, Value, json};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    De,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::De => "de",
        }
    }

    pub fn from_code(code: &str) -> Self {
        if code.get(..2).is_some_and(|start| start.eq_ignore_ascii_case("de")) { Lang::De } else { Lang::En }
    }

    /// The first language of an `Accept-Language` header that Unlist speaks; English if none.
    pub fn from_header(header: &str) -> Self {
        let mut asked: Vec<(f32, &str)> = header
            .split(',')
            .filter_map(|item| {
                let (tag, rest) = item.trim().split_once(';').unwrap_or((item.trim(), ""));
                let weight = rest.trim().strip_prefix("q=").map_or(1.0, |q| q.parse().unwrap_or(0.0));
                let primary = tag.split('-').next()?;
                (weight > 0.0 && ["de", "en"].iter().any(|known| primary.eq_ignore_ascii_case(known)))
                    .then_some((weight, primary))
            })
            .collect();
        asked.sort_by(|a, b| b.0.total_cmp(&a.0)); // stable: the header's order among equals
        asked.first().map_or(Lang::En, |(_, tag)| Lang::from_code(tag))
    }
}

thread_local!(static LANG: Cell<Lang> = const { Cell::new(Lang::En) });

pub fn lang() -> Lang {
    LANG.get()
}

/// Run `work` in a language, and go back to the one before, also after a panic.
pub fn with_lang<R>(lang: Lang, work: impl FnOnce() -> R) -> R {
    struct Back(Lang);
    impl Drop for Back {
        fn drop(&mut self) {
            LANG.set(self.0);
        }
    }
    let _back = Back(LANG.replace(lang));
    work()
}

// --- The catalogue ---------------------------------------------------------------------------

type Catalogue = HashMap<(String, String), Vec<String>>; // (context, English) -> German forms

static GERMAN: LazyLock<Catalogue> = LazyLock::new(|| {
    [
        include_str!("../i18n/de.po"),
        include_str!("../unlist/backup/locale/de/LC_MESSAGES/django.po"),
        include_str!("../unlist/breaches/locale/de/LC_MESSAGES/django.po"),
        include_str!("../unlist/cases/locale/de/LC_MESSAGES/django.po"),
        include_str!("../unlist/core/locale/de/LC_MESSAGES/django.po"),
        include_str!("../unlist/legal/locale/de/LC_MESSAGES/django.po"),
        include_str!("../unlist/llm/locale/de/LC_MESSAGES/django.po"),
        include_str!("../unlist/mail/locale/de/LC_MESSAGES/django.po"),
        include_str!("../unlist/organizations/locale/de/LC_MESSAGES/django.po"),
        include_str!("../unlist/stats/locale/de/LC_MESSAGES/django.po"),
        include_str!("../unlist/subjects/locale/de/LC_MESSAGES/django.po"),
    ]
    .iter()
    .flat_map(|file| read_po(file))
    .collect()
});

fn read_po(file: &str) -> Catalogue {
    let mut found = Catalogue::new();
    for entry in file.split("\n\n") {
        let (mut context, mut text, mut forms) = (String::new(), None::<String>, Vec::<String>::new());
        let mut field = "";
        for line in entry.lines().filter(|line| !line.starts_with('#')) {
            let (key, quoted) = match line.find('"') {
                Some(0) => (field, line),
                Some(at) => (line[..at].trim(), &line[at..]),
                None => continue,
            };
            let value = serde_json::from_str::<String>(quoted.trim()).unwrap_or_default();
            let starts = quoted.len() != line.len();
            field = key;
            match key {
                "msgctxt" => context.push_str(&value),
                "msgid" => text.get_or_insert_default().push_str(&value),
                "msgid_plural" => {}
                _ if starts => forms.push(value),
                _ => forms.last_mut().expect("a continued translation").push_str(&value),
            }
        }
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            found.insert((context, text), forms);
        }
    }
    found
}

/// All English texts that have German, for the tests.
pub fn catalogue() -> &'static Catalogue {
    &GERMAN
}

fn german(context: &str, text: &str, form: usize) -> Option<&'static str> {
    if lang() == Lang::En {
        return None;
    }
    let forms = GERMAN.get(&(context.to_owned(), text.to_owned()))?;
    forms.get(form).or(forms.first()).map(String::as_str).filter(|text| !text.is_empty())
}

pub fn tr(text: &str) -> String {
    german("", text, 0).unwrap_or(text).to_owned()
}

/// A text that means two things in English (`context` tells them apart).
pub fn trc(context: &str, text: &str) -> String {
    german(context, text, 0).unwrap_or(text).to_owned()
}

pub fn trn(one: &str, many: &str, n: i64) -> String {
    let form = usize::from(n != 1);
    german("", one, form).unwrap_or(if form == 0 { one } else { many }).to_owned()
}

/// Put values into a sentence: `{name}` as the code writes it, `%(name)s` as the templates do.
pub fn fill(sentence: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(sentence.len() + 32);
    let mut rest = sentence;
    while let Some(at) = rest.find(['{', '%']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let (open, close) = if rest.starts_with('{') { ("{", "}") } else { ("%(", ")s") };
        let value = rest.strip_prefix(open).and_then(|inner| {
            let end = inner.find(close)?;
            let (_, value) = values.iter().find(|(name, _)| *name == &inner[..end])?;
            Some((value, end + open.len() + close.len()))
        });
        match value {
            Some((value, length)) => {
                out.push_str(&value.to_string());
                rest = &rest[length..];
            }
            None => {
                out.push_str(&rest[..1]);
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

pub fn tr_fmt(text: &str, values: &[(&str, &dyn Display)]) -> String {
    fill(&tr(text), values)
}

// --- Dates -----------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Day,
    Short,
    Weekday,
    DayMonth,
    Month,
}

const MONTHS: [[&str; 12]; 2] = [
    [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ],
];
const SHORT_MONTHS: [[&str; 12]; 2] = [
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
    ["Jan.", "Feb.", "März", "April", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.", "Dez."],
];
const WEEKDAYS: [[&str; 7]; 2] = [
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"],
    ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag"],
];

/// A date for people, in the reader's language.
pub fn show(day: Date, style: Style) -> String {
    let (index, dot, comma) = if lang() == Lang::De { (1, ".", ",") } else { (0, "", "") };
    let (number, year, month) = (day.day(), day.year(), day.month() as usize - 1);
    let (long, short) = (MONTHS[index][month], SHORT_MONTHS[index][month]);
    match style {
        Style::Day => format!("{number}{dot} {long} {year}"),
        Style::Short => format!("{number}{dot} {short} {year}"),
        Style::Weekday => {
            let weekday = WEEKDAYS[index][day.weekday().to_monday_zero_offset() as usize];
            format!("{weekday}{comma} {number}{dot} {long} {year}")
        }
        Style::DayMonth => format!("{number}{dot} {short}"),
        Style::Month => format!("{short} {year}"),
    }
}

/// A moment in local time; `style` is for its date.
pub fn show_time(moment: Timestamp, style: Style) -> String {
    let local = moment.to_zoned_datetime(zone());
    let comma = if lang() == Lang::De { "," } else { "" };
    format!("{}{comma} {:02}:{:02}", show(local.date(), style), local.hour(), local.minute())
}

#[cfg(debug_assertions)]
thread_local!(static CLOCK: Cell<Option<Timestamp>> = const { Cell::new(None) });

/// For tests: what this thread takes for the present, in UTC. A release build does not have it.
#[cfg(debug_assertions)]
pub fn set_clock(moment: Option<Timestamp>) {
    CLOCK.set(moment);
}

fn stopped() -> Option<Timestamp> {
    #[cfg(debug_assertions)]
    return CLOCK.get();
    #[cfg(not(debug_assertions))]
    None
}

/// This moment, to the second: times are stored as text, and must sort like one.
pub fn now() -> Timestamp {
    let now = || Timestamp::from_second(Timestamp::now().as_second()).unwrap_or(Timestamp::UNIX_EPOCH);
    stopped().unwrap_or_else(now)
}

/// The time zone days and times are shown in.
pub fn zone() -> TimeZone {
    if stopped().is_some() { TimeZone::UTC } else { TimeZone::system() }
}

/// The day a moment lies in, where this computer is.
pub fn local_date(moment: Timestamp) -> Date {
    moment.to_zoned_datetime(zone()).date()
}

pub fn today() -> Date {
    local_date(now())
}

// --- Texts that are stored ---------------------------------------------------------------------

/// A sentence with named values, put together in the language of whoever reads it.
///
/// A Case's history is written once, by a page or in the background, and read by someone whose
/// language may be another. So the sentence is stored as the code has it, with its values beside it.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub sentence: String,
    pub values: Vec<(String, TextValue)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TextValue {
    Plain(String),
    Number(i64),
    Day(Date),
    Text(Text),
}

impl From<&str> for TextValue {
    fn from(value: &str) -> Self {
        Self::Plain(value.to_owned())
    }
}
impl From<String> for TextValue {
    fn from(value: String) -> Self {
        Self::Plain(value)
    }
}
impl From<i64> for TextValue {
    fn from(value: i64) -> Self {
        Self::Number(value)
    }
}
impl From<Date> for TextValue {
    fn from(value: Date) -> Self {
        Self::Day(value)
    }
}
impl From<Text> for TextValue {
    fn from(value: Text) -> Self {
        Self::Text(value)
    }
}

impl Text {
    pub fn new(sentence: &str) -> Self {
        Self { sentence: sentence.to_owned(), values: Vec::new() }
    }

    pub fn with(mut self, name: &str, value: impl Into<TextValue>) -> Self {
        self.values.push((name.to_owned(), value.into()));
        self
    }

    fn stored(&self) -> Value {
        let values: Map<String, Value> = self
            .values
            .iter()
            .map(|(name, value)| {
                let value = match value {
                    TextValue::Plain(text) => json!(text),
                    TextValue::Number(number) => json!(number),
                    TextValue::Day(day) => json!({"date": day.to_string()}),
                    TextValue::Text(text) => json!({"text": text.stored()}),
                };
                (name.clone(), value)
            })
            .collect();
        json!([self.sentence, values])
    }

    /// For a column that holds one sentence, such as the last problem of a mailbox; `kept` shows it.
    pub fn keep(&self) -> String {
        self.stored().to_string()
    }

    fn read(data: &Value) -> Option<Self> {
        let values = data.get(1)?.as_object()?.iter().filter_map(|(name, value)| {
            let value = match value {
                Value::Object(object) => match (object.get("text"), object.get("date")) {
                    (Some(text), _) => TextValue::Text(Text::read(text)?),
                    (None, Some(day)) => TextValue::Day(day.as_str()?.parse().ok()?),
                    _ => return None,
                },
                Value::Number(number) => TextValue::Number(number.as_i64()?),
                other => TextValue::Plain(other.as_str()?.to_owned()),
            };
            Some((name.clone(), value))
        });
        Some(Self { sentence: data.get(0)?.as_str()?.to_owned(), values: values.collect() })
    }
}

impl Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let shown: Vec<(&str, String)> = self
            .values
            .iter()
            .map(|(name, value)| {
                let value = match value {
                    TextValue::Plain(text) => text.clone(),
                    TextValue::Number(number) => number.to_string(),
                    TextValue::Day(day) => show(*day, Style::Weekday),
                    TextValue::Text(text) => text.to_string(),
                };
                (name.as_str(), value)
            })
            .collect();
        let values: Vec<(&str, &dyn Display)> = shown.iter().map(|(name, value)| (*name, value as _)).collect();
        f.write_str(&tr_fmt(&self.sentence, &values))
    }
}

fn join(texts: impl IntoIterator<Item = String>) -> String {
    texts.into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ")
}

/// What `Text::keep` stored, in the reader's language. Plain words are shown as they are.
pub fn kept(column: &str) -> String {
    let text = serde_json::from_str(column).ok().and_then(|data| Text::read(&data));
    text.map_or_else(|| tr(column), |text| text.to_string())
}

/// Add sentences to an event's details: for people under `said`, and in English as plain `text`.
pub fn add_said(details: &mut Map<String, Value>, texts: &[Text]) {
    let said = details.entry("said").or_insert_with(|| json!([]));
    if let Value::Array(said) = said {
        said.extend(texts.iter().filter(|text| !text.sentence.is_empty()).map(Text::stored));
    }
    let before = details.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
    let english = with_lang(Lang::En, || join(std::iter::once(before).chain(texts.iter().map(Text::to_string))));
    details.insert("text".to_owned(), json!(english));
}

/// What an event says, in the reader's language.
pub fn read_said(details: &Map<String, Value>) -> String {
    match details.get("said").and_then(Value::as_array).filter(|said| !said.is_empty()) {
        Some(said) => join(said.iter().filter_map(Text::read).map(|text| text.to_string())),
        None => tr(details.get("text").and_then(Value::as_str).unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_browser_chooses_the_language() {
        for (header, wanted) in [
            ("de-DE,de;q=0.9,en;q=0.8", Lang::De),
            ("en-GB,de;q=0.5", Lang::En),
            ("fr,de;q=0.3,en;q=0.2", Lang::De),
            ("de;q=0,en", Lang::En),
            ("fr", Lang::En),
            ("", Lang::En),
        ] {
            assert_eq!(Lang::from_header(header), wanted, "{header}");
        }
    }

    #[test]
    fn german_and_back() {
        assert_eq!(tr("Needs you"), "Needs you");
        with_lang(Lang::De, || {
            assert_eq!(tr("Needs you"), "Zu erledigen");
            assert_eq!(tr("no such text"), "no such text");
            with_lang(Lang::En, || assert_eq!(tr("Needs you"), "Needs you"));
            assert_eq!(lang(), Lang::De);
        });
        assert!(std::panic::catch_unwind(|| with_lang(Lang::De, || panic!("a page failed"))).is_err());
        assert_eq!(lang(), Lang::En);
    }

    #[test]
    fn values_are_put_in_once() {
        assert_eq!(fill("{a} and %(b)s, {c}, 5 %", &[("a", &"{b}"), ("b", &2)]), "{b} and 2, {c}, 5 %");
    }

    #[test]
    fn a_stored_text_reads_in_both_languages() {
        let day = jiff::civil::date(2026, 3, 4);
        let mut details = Map::new();
        add_said(&mut details, &[Text::new("The re-check moves to {date}.").with("date", day)]);
        add_said(&mut details, &[Text::new("{draft} sent.").with("draft", Text::new("Access Request"))]);
        assert!(details["text"].as_str().is_some_and(|text| text.ends_with("Access Request sent.")));
        let stored: Map<String, Value> = serde_json::from_str(&Value::Object(details).to_string()).unwrap();
        assert!(read_said(&stored).contains("Wednesday 4 March 2026"));
        assert!(with_lang(Lang::De, || read_said(&stored)).ends_with("Verschickt: Auskunftsantrag."));
        let column = Text::new("{draft} sent.").with("draft", Text::new("Access Request")).keep();
        assert_eq!(kept(&column), "Access Request sent.");
        assert_eq!(with_lang(Lang::De, || kept(&column)), "Verschickt: Auskunftsantrag.");
        assert_eq!(kept("{not} [json"), "{not} [json");
    }
}
