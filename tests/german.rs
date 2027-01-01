// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Every sentence the program can show has its German, and no value gets lost in it.

use std::{collections::BTreeSet, fs, path::Path, sync::LazyLock};

use regex::Regex;
use unlist::i18n::catalogue;

/// Shown to nobody, or the same in both languages.
const SAME: &[&str] = &["SSL/TLS", "STARTTLS", "Unlist", "Status", "{error}", "{first} {second}"];

fn files(folder: &Path, ending: &str, found: &mut Vec<(String, String)>) {
    for entry in fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, ending, found);
        } else if path.extension().is_some_and(|extension| extension == ending) {
            found.push((path.display().to_string(), fs::read_to_string(&path).unwrap()));
        }
    }
}

/// What a string in the source means: a backslash at the end of a line joins the lines.
fn unquote(literal: &str) -> String {
    let joined = Regex::new(r"\\\n\s*").unwrap().replace_all(literal, "");
    serde_json::from_str(&format!("\"{}\"", joined.replace("\\'", "'").replace('\n', "\\n")))
        .unwrap_or_else(|why| panic!("{literal:?}: {why}"))
}

fn names(text: &str) -> BTreeSet<&str> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%\(\w+\)[sd]|\{\w+\}").unwrap());
    NAME.find_iter(text).map(|found| found.as_str()).collect()
}

#[test]
fn every_sentence_has_its_german() {
    const TEXT: &str = r#""((?:[^"\\]|\\[\s\S])*)""#;
    let calls = [
        format!(r"\b(?:tr|tr_fmt|trn|t|tn)\(\s*{TEXT}"),
        format!(r"\bText::new\(\s*{TEXT}"),
        format!(r"\btrn\(\s*{TEXT}"),
    ]
    .map(|pattern| Regex::new(&pattern).unwrap());
    let with_context = Regex::new(&format!(r"\b(?:trc|tc)\(\s*{TEXT},\s*{TEXT}")).unwrap();
    let (mut sources, mut missing, mut count) = (Vec::new(), BTreeSet::new(), 0);
    files(Path::new("src"), "rs", &mut sources);
    files(Path::new("templates"), "html", &mut sources);
    let mut look = |file: &str, context: &str, text: String| {
        count += 1;
        let known = catalogue().get(&(context.to_owned(), text.clone()));
        match known.filter(|forms| forms.iter().all(|form| !form.is_empty())) {
            None if !SAME.contains(&text.as_str()) => {
                missing.insert(format!("{file}: {text}"));
            }
            _ => {}
        }
    };
    for (file, source) in &sources {
        let source = source.split("#[cfg(test)]").next().unwrap();
        for pattern in &calls {
            for call in pattern.captures_iter(source) {
                look(file, "", unquote(&call[1]));
            }
        }
        for call in with_context.captures_iter(source) {
            look(file, &unquote(&call[1]), unquote(&call[2]));
        }
    }
    assert!(count > 1200, "{count}");
    assert!(
        missing.is_empty(),
        "{} without German:\n{}",
        missing.len(),
        missing.into_iter().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn no_value_is_lost_in_the_german() {
    for ((_, text), forms) in catalogue() {
        for form in forms {
            let (wanted, given) = (names(text), names(form));
            let only_number = |name: &&&str| !["%(n)s", "{n}", "%(size)d"].contains(*name);
            let lost: Vec<_> = wanted.symmetric_difference(&given).filter(|name| only_number(name)).collect();
            assert!(lost.is_empty(), "{text:?} and {form:?}: {lost:?}");
        }
    }
}
