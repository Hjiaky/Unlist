// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Replacing a Subject's identifying data with placeholders before text goes to the model, and back.
//!
//! What counts: the Subject's name (whole, then each part of three letters or more), their email
//! addresses, the values of their identifying details, and a Case's reference code. Each becomes
//! `{{NAME}}`, `{{NAME_2}}`, `{{EMAIL}}` and so on. Matching ignores case and takes whole words only,
//! the longest value first.

use std::sync::LazyLock;

use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;
use rusqlite::Connection;

use crate::model::Subject;

const MIN_LENGTH: usize = 3;
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{[A-Z]+(?:_\d+)?\}\}").expect("a valid pattern"));

/// One letter as it is compared when case does not matter: `ſ` is an `s`, `İ` an `i`.
fn fold(char: char) -> char {
    let mut upper = char.to_uppercase();
    let upper = match (upper.next(), upper.next()) {
        (Some(one), None) => one,
        _ => char,
    };
    upper.to_lowercase().next().unwrap_or(upper)
}

/// "ü" written as one letter and as "u" with two dots after it look the same, and are made the same:
/// some mail programs on a Mac write names the second way.
pub fn composed(text: &str) -> String {
    ComposingNormalizerBorrowed::new_nfc().normalize(&text.replace("\r\n", "\n")).into_owned()
}

fn is_word(char: char) -> bool {
    char.is_alphanumeric() || char == '_'
}

/// Placeholders for one Subject's values.
#[derive(Default, Debug, Clone)]
pub struct Redactor {
    /// (placeholder, the real value)
    pub values: Vec<(String, String)>,
}

impl Redactor {
    pub fn build<T: AsRef<str>>(name: &str, emails: &[T], details: &[T], reference: &str) -> Self {
        let mut redactor = Self::default();
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        redactor.add("NAME", &name);
        for part in name.split(|char: char| char.is_whitespace() || char == '-') {
            if part.to_lowercase() != name.to_lowercase() {
                redactor.add("NAME", part);
            }
        }
        emails.iter().for_each(|address| redactor.add("EMAIL", address.as_ref()));
        details.iter().for_each(|value| redactor.add("DETAIL", value.as_ref()));
        redactor.add("REFERENCE", reference);
        redactor
    }

    /// Everything Unlist holds that identifies `subject`, plus `emails` and `reference`.
    pub fn for_subject(db: &Connection, subject: &Subject, emails: &[&str], reference: &str) -> rusqlite::Result<Self> {
        let mut addresses: Vec<String> = subject.mailboxes(db)?.into_iter().map(|mailbox| mailbox.email).collect();
        addresses.extend(emails.iter().map(|&address| address.to_owned()));
        let details: Vec<String> = subject.details(db)?.into_iter().map(|detail| detail.value).collect();
        Ok(Self::build(&subject.name, &addresses, &details, reference))
    }

    fn add(&mut self, kind: &str, value: &str) {
        let value = composed(value);
        let value = value.trim();
        let lower = value.to_lowercase();
        // A shorter value identifies nobody and would make the text unreadable.
        if value.chars().count() < MIN_LENGTH || self.values.iter().any(|(_, known)| known.to_lowercase() == lower) {
            return;
        }
        let start = format!("{{{{{kind}");
        let count = self.values.iter().filter(|(placeholder, _)| placeholder.starts_with(&start)).count();
        let number = if count == 0 { String::new() } else { format!("_{}", count + 1) };
        self.values.push((format!("{start}{number}}}}}"), value.to_owned()));
    }

    pub fn redact(&self, text: &str) -> String {
        let text: Vec<char> = composed(text).chars().collect();
        let mut ordered: Vec<(&str, Vec<char>)> = self
            .values
            .iter()
            .map(|(placeholder, value)| (placeholder.as_str(), value.chars().map(fold).collect()))
            .collect();
        ordered.sort_by_key(|(_, value)| std::cmp::Reverse(value.len()));
        let (mut out, mut at) = (String::new(), 0);
        while let Some(&char) = text.get(at) {
            let starts_word = at == 0 || !is_word(text[at - 1]);
            let found = ordered.iter().filter(|_| starts_word).find(|(_, value)| {
                text.get(at..at + value.len()).is_some_and(|here| here.iter().zip(value).all(|(a, b)| fold(*a) == *b))
                    && !text.get(at + value.len()).copied().is_some_and(is_word)
            });
            match found {
                Some((placeholder, value)) => {
                    out.push_str(placeholder);
                    at += value.len();
                }
                None => {
                    out.push(char);
                    at += 1;
                }
            }
        }
        out
    }

    pub fn restore(&self, text: &str) -> String {
        let real = |found: &regex::Captures| {
            let known = self.values.iter().find(|(placeholder, _)| *placeholder == found[0]);
            known.map_or_else(|| found[0].to_owned(), |(_, value)| value.clone())
        };
        PLACEHOLDER.replace_all(text, real).into_owned()
    }

    /// Placeholders the sent text had that the answer lost (a translation must keep all of them).
    pub fn missing_in(&self, sent: &str, answer: &str) -> Vec<&str> {
        let holds = |text: &str, wanted: &str| PLACEHOLDER.find_iter(text).any(|found| found.as_str() == wanted);
        let placeholders = self.values.iter().map(|(placeholder, _)| placeholder.as_str());
        placeholders.filter(|placeholder| holds(sent, placeholder) && !holds(answer, placeholder)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_however_its_umlauts_are_written() {
        let redactor = Redactor::build::<&str>("J\u{fc}rgen B\u{f6}ll", &[], &[], "");
        assert_eq!(redactor.redact("Lieber Ju\u{308}rgen Bo\u{308}ll,"), "Lieber {{NAME}},");
        let redactor = Redactor::build::<&str>("Ju\u{308}rgen Bo\u{308}ll", &[], &[], "");
        assert_eq!(redactor.redact("Herr B\u{f6}ll"), "Herr {{NAME_3}}");
    }
}
