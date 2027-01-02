// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Recorded stories, and how to record them again after a rule was changed on purpose:
//!
//!     UNLIST_RECORD=1 cargo test --test cases_stories --test replies_stories
//!
//! That writes what the program does now. It says how many steps changed; look at some of them with
//! `git diff` and make sure that they are the ones the new rule is about.

use std::{env, fs, sync::Mutex};

use serde_json::{Value, json};

pub struct Recorder {
    path: String,
    /// (story, step, result, digest)
    found: Mutex<Vec<(usize, usize, Value, String)>>,
}

impl Recorder {
    /// None, unless somebody asked for a new record.
    pub fn of(path: &str) -> Option<Self> {
        env::var_os("UNLIST_RECORD")?;
        Some(Self { path: path.to_owned(), found: Mutex::new(Vec::new()) })
    }

    pub fn note(&self, story: usize, step: usize, result: &Value, digest: &str) {
        self.found.lock().unwrap().push((story, step, result.clone(), digest.to_owned()));
    }

    pub fn write(self) {
        let mut golden: Value = serde_json::from_slice(&fs::read(&self.path).unwrap()).unwrap();
        let mut sentences: Vec<Value> = golden["sentences"].as_array().unwrap().clone();
        let mut changed = Vec::new();
        let mut found = self.found.into_inner().unwrap();
        found.sort_by_key(|(story, step, ..)| (*story, *step));
        for (story, at, result, digest) in found {
            let step = golden["stories"][story]["steps"][at].as_array_mut().unwrap();
            let new = [numbered(&result, &mut sentences), json!(digest)];
            let end = step.len() - 2;
            if step[end..] != new {
                step.splice(end.., new);
                changed.push((story, at));
            }
        }
        golden["sentences"] = json!(sentences);
        println!("{}: {} steps changed: {changed:?}", self.path, changed.len());
        // A line for each sentence and each story, so that a difference can be read.
        let parts = golden.as_object().unwrap().iter().map(|(name, list)| {
            let lines: Vec<String> = list.as_array().unwrap().iter().map(Value::to_string).collect();
            format!("{}:[\n{}\n]", json!(name), lines.join(",\n"))
        });
        fs::write(&self.path, format!("{{{}}}\n", parts.collect::<Vec<_>>().join(",\n"))).unwrap();
    }
}

/// A result with the numbers of its sentences in their place.
fn numbered(result: &Value, sentences: &mut Vec<Value>) -> Value {
    match result {
        Value::String(_) => {
            let at = sentences.iter().position(|known| known == result).unwrap_or_else(|| {
                sentences.push(result.clone());
                sentences.len() - 1
            });
            json!(format!("#{at}"))
        }
        Value::Array(parts) => parts.iter().map(|part| numbered(part, sentences)).collect(),
        other => other.clone(),
    }
}
