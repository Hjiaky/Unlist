// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! `letters`: the recorded examples of the Python code (tools/golden/letters.py), and the rules
//! for the Operator's own letters.

use std::{fs, path::Path};

use jiff::Timestamp;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unlist::{
    hex,
    letters::{self, LetterError, render, template_language},
    model::{Detail, Organization, Subject},
};

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/letters.json")).expect("golden file")
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// An Organization from the fields the letters look at, named as Python or as the bundled list does.
fn organization(record: &Value) -> Organization {
    let get = |name: &str| record.get(name).or_else(|| record.get(name.replace('_', "-"))).cloned();
    let string = |name: &str| get(name).as_ref().map(text).unwrap_or_default();
    let list = |name: &str| get(name).unwrap_or_else(|| json!([]));
    Organization {
        id: 1,
        slug: string("slug"),
        name: string("name"),
        runs: list("runs"),
        domains: list("domains"),
        email: String::new(),
        address: string("address"),
        webform: String::new(),
        phone: String::new(),
        web: String::new(),
        preferred_channel: String::new(),
        required_elements: list("required_elements"),
        needs_id_document: false,
        request_language: string("request_language"),
        comments: json!([]),
        notes: json!([]),
        relevant_countries: list("relevant_countries"),
        supervisory_authority: string("supervisory_authority"),
        categories: list("categories"),
        broker: get("broker") == Some(json!(true)),
        recognises_by: json!([]),
        recheck_default: None,
        last_checked: None,
        quality: String::new(),
        sources: json!([]),
        field_sources: json!({}),
        conflicts: json!({}),
        aliases: json!([]),
        obsolete: false,
        redirect_to: String::new(),
        listed: true,
        updated_at: Timestamp::UNIX_EPOCH,
    }
}

fn subject(country: &str) -> Subject {
    Subject {
        id: 1,
        name: "Alex".into(),
        country: country.into(),
        year_of_birth: None,
        parental_responsibility: String::new(),
        created_at: Timestamp::UNIX_EPOCH,
    }
}

/// A letter with the sentences that were changed on purpose as Python has them.
fn on_purpose(kind: &str, body: String) -> String {
    match kind {
        // The day of an answer is the one it arrived on.
        "complaint" => body
            .replace("For each answer, the date is the day I received it.\n\n", "")
            .replace("Bei Antworten ist der Tag angegeben, an dem ich sie erhalten habe.\n\n", ""),
        // A web form has no subject line that could hold the reference.
        "uk_complaint_to_organization" => body.replace("My reference for it is ", "It had the reference "),
        // Data filed under a hash of the email address is asked for too.
        _ => [
            " Please also search for data stored under identifiers made from my email address, such as a hash of it, and \
             include the identifiers under which you store data about me.",
            " It also covers data stored under identifiers made from my email address, such as a hash of it.",
            " Bitte suchen Sie auch nach Daten, die unter Kennungen gespeichert sind, die aus meiner E-Mail-Adresse \
             gebildet wurden, zum Beispiel unter einem Hashwert, und nennen Sie mir die Kennungen, unter denen Sie \
             Daten über mich speichern.",
            " Er umfasst auch Daten, die unter Kennungen gespeichert sind, die aus meiner E-Mail-Adresse gebildet \
             wurden, zum Beispiel unter einem Hashwert.",
        ]
        .iter()
        .fold(body, |body, new| body.replace(new, "")),
    }
}

#[test]
fn every_recorded_letter_is_the_same_to_the_byte() {
    let empty = tempfile::tempdir().expect("folder");
    let golden = golden();
    let examples = golden["renders"].as_array().expect("renders");
    assert!(examples.len() >= 1500);
    let mut differ = Vec::new();
    for example in examples {
        let (kind, lang, context) = (text(&example[0]), text(&example[1]), &example[2]);
        let (subject, body) =
            render(empty.path(), &kind, &lang, context).unwrap_or_else(|error| panic!("{kind} {context}: {error}"));
        let body = on_purpose(&kind, body);
        if hex::encode(&Sha256::digest(format!("{subject}\0{body}"))) != text(&example[3]) {
            differ.push(format!("{kind} {lang} {context}\n{subject}\n{body}"));
        }
    }
    assert!(differ.is_empty(), "{} of {} differ, first:\n{}", differ.len(), examples.len(), differ[0]);
}

fn facts(org: &Organization, countries: &Value) -> Value {
    let subjects: Vec<Subject> = countries.as_array().expect("countries").iter().map(|c| subject(&text(c))).collect();
    json!([
        subjects.iter().map(|s| letters::jurisdiction_for(org, s)).collect::<Vec<_>>(),
        subjects.iter().map(|s| letters::request_language(org, s)).collect::<Vec<_>>(),
        subjects.iter().map(|s| letters::swiss_only(org, s)).collect::<Vec<_>>(),
        letters::country_for(org),
        letters::asked_detail_kinds(org),
    ])
}

#[test]
fn recorded_drafting_examples() {
    let golden = golden();
    let countries = &golden["countries"];
    let list: Value = serde_json::from_str(include_str!("../assets/organizations.json")).expect("list");
    let records = list["records"].as_array().expect("records");
    // With a new list: what it holds now, as in tests/common/record.rs.
    if std::env::var_os("UNLIST_RECORD").is_some() {
        let mut new = self::golden();
        for record in records {
            new["bundled"][text(&record["slug"])] = facts(&organization(record), countries);
        }
        for made in new["made"].as_array_mut().expect("made") {
            made[1] = facts(&organization(&made[0]), countries);
        }
        fs::write("tests/golden/letters.json", new.to_string() + "\n").expect("written");
        return;
    }
    assert_eq!(records.len(), golden["bundled"].as_object().expect("bundled").len());
    for record in records {
        let slug = text(&record["slug"]);
        assert_eq!(facts(&organization(record), countries), golden["bundled"][&slug], "{slug}");
    }
    for made in golden["made"].as_array().expect("made") {
        assert_eq!(facts(&organization(&made[0]), countries), made[1], "{}", made[0]);
    }
    let org = organization(&golden["lines"]["organization"]);
    for case in golden["lines"]["cases"].as_array().expect("lines") {
        let details: Vec<Detail> = case[0]
            .as_array()
            .expect("details")
            .iter()
            .map(|d| Detail {
                id: 1,
                kind: text(&d["kind"]),
                value: text(&d["value"]),
                organization_label: text(&d["organization_label"]),
                subject_id: 1,
            })
            .collect();
        assert_eq!(json!(letters::identifying_lines(&org, &details, &text(&case[1]))), case[2], "{case}");
    }
    for (country, outside) in golden["outside_gdpr"].as_object().expect("countries") {
        assert_eq!(json!(letters::outside_gdpr(&subject(country))), *outside, "{country:?}");
    }
    for date in golden["dates"].as_array().expect("dates") {
        let day = text(&date[0]).parse().expect("day");
        assert_eq!(letters::format_date(Some(day), &text(&date[1])), text(&date[2]));
    }
    assert_eq!(letters::format_date(None, "de"), "");
}

const KINDS: [&str; 10] = [
    "access_request",
    "removal_request",
    "reminder",
    "details_reply",
    "id_pushback",
    "id_copy_reply",
    "reconsider",
    "authority_letter",
    "uk_complaint_to_organization",
    "complaint",
];

fn context() -> Value {
    json!({
        "jurisdiction": "EU",
        "reference": "U-7KQ3",
        "subject_name": "Alex Example",
        "subject_email": "alex@example.org",
        "organization_name": "Example Data Ltd",
    })
}

fn with(mut context: Value, name: &str, value: Value) -> Value {
    context[name] = value;
    context
}

fn write(folder: &Path, lang: &str, kind: &str, text: &str) {
    let path = folder.join("mail_templates").join(lang);
    fs::create_dir_all(&path).expect("folder");
    fs::write(path.join(format!("{kind}.txt")), text).expect("file");
}

/// The Operator's own access request with this body.
fn own(body: &str) -> Result<(String, String), LetterError> {
    let folder = tempfile::tempdir().expect("folder");
    write(folder.path(), "en", "access_request", &format!("Subject: Mine\n\n{body}\n"));
    render(folder.path(), "access_request", "en", &context())
}

fn bundled_files() -> Vec<(String, String, String)> {
    let mut files = Vec::new();
    for lang in ["en", "de"] {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("letters").join(lang);
        for entry in fs::read_dir(folder).expect("letters") {
            let path = entry.expect("entry").path();
            let kind = path.file_stem().and_then(|name| name.to_str()).expect("name").to_owned();
            files.push((lang.to_owned(), kind, fs::read_to_string(path).expect("letter")));
        }
    }
    files
}

#[test]
fn every_file_in_letters_is_bundled_and_passes_the_rules_for_own_letters() {
    let empty = tempfile::tempdir().expect("folder");
    let files = bundled_files();
    assert_eq!(files.len(), 19);
    for (lang, kind, letter) in &files {
        let jurisdiction = if kind.starts_with("uk_") { "UK" } else { "EU" };
        assert_eq!(template_language(empty.path(), kind, lang, jurisdiction), *lang, "{kind}");
        // A copy of a bundled letter works as the Operator's own.
        let folder = tempfile::tempdir().expect("folder");
        write(folder.path(), lang, kind, letter);
        let mut full = with(context(), "jurisdiction", json!(jurisdiction));
        for name in ["operator_name", "letter_date", "original_date", "deadline_date", "infringement", "remedy"] {
            full[name] = json!("x");
        }
        for name in ["supervisory_authority_name", "prior_contact"] {
            full[name] = json!("x");
        }
        for name in ["organization_contacts", "timeline", "attachments", "erasure_grounds", "details"] {
            full[name] = json!([]);
        }
        full["details"] = json!(["a"]);
        full["original_kind"] = json!("removal_request");
        let own = render(folder.path(), kind, lang, &full).expect("own");
        assert_eq!(own, render(empty.path(), kind, lang, &full).expect("bundled"), "{lang}/{kind}");
    }
}

#[test]
fn no_threats_or_compensation_demands_anywhere() {
    let parts = [
        "compensation",
        "schadenersatz",
        "schadensersatz",
        "entschädigung",
        "damages",
        "lawsuit",
        "legal action",
        "rechtliche schritte",
        "reserve the right",
        "behalte ich mir vor",
        "anwalt",
        "lawyer",
        "solicitor",
        "bußgeld",
        "threat",
    ];
    for (lang, kind, letter) in bundled_files() {
        let letter = letter.to_lowercase();
        let mut words = letter.split(|c: char| !c.is_alphanumeric());
        assert!(!words.any(|w| ["sue", "fine", "fines"].contains(&w) || w.starts_with("klage")), "{lang}/{kind}");
        assert!(!parts.iter().any(|part| letter.contains(part)), "{lang}/{kind}");
    }
}

#[test]
fn a_missing_variable_is_an_error_with_its_name() {
    let empty = tempfile::tempdir().expect("folder");
    let mut without = context();
    without.as_object_mut().expect("object").remove("subject_name");
    assert_eq!(
        render(empty.path(), "access_request", "en", &without),
        Err(LetterError::MissingVariable("access_request: missing subject_name".into()))
    );
    assert_eq!(
        render(empty.path(), "details_reply", "en", &context()),
        Err(LetterError::MissingVariable("details_reply: missing details".into()))
    );
    // A misspelt name in the Operator's own letter.
    let error = own("Hallo {{ subjet_name }}").expect_err("misspelt");
    assert!(matches!(&error, LetterError::MissingVariable(text) if text.ends_with("missing subjet_name")), "{error}");
}

#[test]
fn wrong_requests_are_rejected() {
    let empty = tempfile::tempdir().expect("folder");
    let refused = |kind: &str, context: &Value| {
        assert!(KINDS.contains(&kind) || kind == "threat_letter");
        render(empty.path(), kind, "en", context).expect_err(kind)
    };
    refused("threat_letter", &context());
    refused("access_request", &with(context(), "jurisdiction", json!("US")));
    refused("access_request", &json!({}));
    refused("removal_request", &with(context(), "erasure_grounds", json!(["revenge"])));
    refused("reconsider", &with(context(), "original_kind", json!("complaint")));
    let mut uk = context();
    for name in ["original_date", "infringement", "remedy"] {
        uk[name] = json!("x");
    }
    uk["original_kind"] = json!("access_request");
    assert!(refused("uk_complaint_to_organization", &uk).to_string().contains("only for the UK"));
}

#[test]
fn the_operators_own_letter_wins() {
    let folder = tempfile::tempdir().expect("folder");
    write(folder.path(), "de", "access_request", "Subject: Eigene [Ref {{ reference }}]\r\n\r\nHallo {{ x }}\r\n");
    write(folder.path(), "en", "reminder", "Hello\n");
    write(folder.path(), "fr", "access_request", "Subject: Demande\n\n  {% if uk %}  \nnon\n{% endif %}\nBonjour\n");
    let (subject, body) =
        render(folder.path(), "access_request", "DE-at", &with(context(), "x", json!("Welt"))).expect("own");
    assert_eq!((subject.as_str(), body.as_str()), ("Eigene [Ref U-7KQ3]", "Hallo Welt\n"));
    assert_eq!(render(folder.path(), "access_request", "fr", &context()).expect("new language").1, "Bonjour\n");
    assert!(render(folder.path(), "access_request", "en", &context()).expect("bundled").1.starts_with("Dear"));
    for lang in ["it", "", "../../etc"] {
        assert_eq!(template_language(folder.path(), "access_request", lang, "EU"), "en");
    }
    assert_eq!(template_language(folder.path(), "access_request", "fr", "UK"), "en");
    let reminder = json!({"original_kind": "access_request", "original_date": "x", "deadline_date": "y"});
    let mut full = context();
    full.as_object_mut().expect("object").extend(reminder.as_object().expect("object").clone());
    assert!(render(folder.path(), "reminder", "en", &full).expect_err("no subject").to_string().contains("Subject:"));
}

#[test]
fn an_own_letter_cannot_hang_or_exhaust_unlist() {
    for body in [
        "{{ \"a\" * 999999999999 }}",
        "{% set x = \"a\" %}",
        "{% for x in [reference ~ reference] %}{% endfor %}",
        "{% raw %}{# {% endraw %}{{ \"a\" * 9 }} #}",
        "{{ reference|center(999999999) }}",
        "{{ range(999999999) }}",
        "{{ '}}' }}{{ 1 + 1 }}",
        "{% include \"x\" %}",
    ] {
        assert!(own(body).is_err(), "{body}");
    }
    // Loops over text, which need no operator: fuel and the letter's length end them.
    let long = with(context(), "subject_name", json!("n".repeat(100_000)));
    let folder = tempfile::tempdir().expect("folder");
    let run = |body: &str| {
        write(folder.path(), "en", "access_request", &format!("Subject: x\n\n{body}\n"));
        render(folder.path(), "access_request", "en", &long).expect_err("stopped").to_string()
    };
    let loops = "{% for a in subject_name %}{% for b in subject_name %}{% endfor %}{% endfor %}";
    assert!(run(loops).contains("fuel"));
    assert!(run("{% for a in subject_name %}{{ subject_name }}{% endfor %}").contains("too long"));
    assert!(own(&"x".repeat(40_000)).expect_err("size").to_string().contains("larger"));
}

#[test]
fn deeply_nested_own_letters_do_not_overflow_the_stack() {
    // The size of the largest file, on a thread with the stack of a server's worker.
    let fill = |piece: &str| piece.repeat(32_000 / piece.len());
    let bodies = [
        format!("{{{{ {}1 }}}}", fill("(")),
        format!("{{{{ {}1 }}}}", fill("not ")),
        format!("{{{{ 1{} }}}}", fill("==1")),
        format!("{{{{ 1{} }}}}", fill(" or 1")),
        format!("{{{{ 1{} }}}}", fill(" and 1")),
        format!("{{{{ uk{} }}}}", fill(".a")),
        format!("{{{{ uk{} }}}}", fill("()")),
        format!("{{{{ 1{} }}}}", fill(" if 1")),
        fill("{% if 1 %}"),
        format!("{{% if 1 %}}{}{{% endif %}}", fill("{% elif 1 %}")),
        format!("{}{}", fill("{%for a in 'a'%}"), "x"),
        // The worst that is still within the limits of one tag and of their number.
        format!("{}{}", format!("{{% if {}1 %}}", "not ".repeat(48)).repeat(50), "{% endif %}".repeat(50)),
        format!("{{% if 1 %}}{}{{% endif %}}", format!("{{% elif {}1 %}}", "not ".repeat(48)).repeat(98)),
        format!("{}{}", "{% for a in 'a' %}".repeat(50), "{% endfor %}".repeat(50)),
        format!("{{{{ {}1{} }}}}", "(".repeat(98), ")".repeat(98)),
        format!("{{{{ 1{} }}}}", "==1".repeat(65)),
    ];
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            for body in bodies {
                let _ = own(&body); // an error or a letter, never a crash
            }
        })
        .expect("thread")
        .join()
        .expect("no crash");
}

#[test]
fn an_address_goes_only_to_who_needs_it() {
    let asks = |record: Value| letters::asked_detail_kinds(&organization(&record));
    let optional = json!([{"desc": "Address", "type": "address", "optional": true}]);
    assert!(
        asks(json!({"slug": "a", "name": "A", "required-elements": optional, "required_elements": optional}))
            .is_empty()
    );
    let broker = |more: Value| {
        let mut record = json!({"slug": "a", "name": "A", "broker": true, "categories": ["addresses"]});
        record.as_object_mut().expect("a record").extend(more.as_object().expect("fields").clone());
        asks(record)
    };
    assert_eq!(broker(json!({})), ["address"]);
    assert_eq!(broker(json!({"required-elements": optional, "required_elements": optional})), ["address"]);
    assert!(broker(json!({"categories": ["ads"]})).is_empty());
    let email = json!([{"desc": "Email", "type": "email"}]);
    assert!(broker(json!({"required-elements": email, "required_elements": email})).is_empty());
}
