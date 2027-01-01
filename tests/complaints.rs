// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The promises of a Complaint: true in every sentence, gentle first, and never sent by Unlist.
//! `cases_stories.rs` compares many random Complaints with the Python build; these say what has to hold.
#![cfg(debug_assertions)] // the clock the tests set does not exist in a release build

use std::{fs, path::Path, sync::Arc};

use axum::{
    body::Body,
    extract::State as Shared,
    http::{Method, Request, header},
    response::Response,
};
use http_body_util::BodyExt;
use jiff::{
    ToSpan,
    civil::{Date, date},
};
use rawzip::ZipArchive;
use rusqlite::Connection;
use serde_json::json;
use unlist::{
    cases::{self, Answer, CaseError, EventKind, act, change, jobs, record_outcome, sending},
    complaints::{
        self, Complaint, Ground, Stage, build, choose_authority, mark_lodged, progress, select_authority, skip_uk_step,
        uk_letter, uk_letter_answered, uk_letter_sent,
    },
    db,
    deadlines::Jurisdiction,
    i18n::{set_clock, today},
    lifecycle::{Action, State},
    model::{Case, Event, Organization, Record, Subject},
    organizations::loading::load_supervisory_authorities,
    storage::{self, Content},
    subjects,
    web::{App, Mode, complaints::panel, forms::Upload, respond},
};

/// A Monday.
const DAY0: Date = date(2025, 3, 3);

fn days(n: i64) -> Date {
    DAY0 + n.days()
}

/// Alex, who agreed, and an Organization for each Case. The clock follows the steps.
struct Home {
    db: Connection,
    alex: i64,
    folder: tempfile::TempDir,
}

fn plain(_: &mut Organization) {}

fn british(new: &mut Organization) {
    new.relevant_countries = json!(["gb"]);
}

impl Home {
    fn new(country: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut db = db::open(&folder.path().join(db::FILE)).unwrap();
        load_supervisory_authorities(&db).unwrap();
        let alex = subjects::add(&mut db, "Alex Example", country, "alex@example.org", None, "").unwrap();
        let subject = Subject::get(&db, alex).unwrap();
        subjects::record_consent(&mut db, &subject, "subject").unwrap();
        Self { db, alex, folder }
    }

    fn data(&self) -> &Path {
        self.folder.path()
    }

    fn at(&self, n: i64) -> Date {
        set_clock(Some(format!("{}T12:00:00Z", days(n)).parse().unwrap()));
        days(n)
    }

    fn change<R>(
        &mut self,
        work: impl FnOnce(&rusqlite::Transaction, &Path) -> Result<R, CaseError>,
    ) -> Result<R, CaseError> {
        let data = self.folder.path();
        change(&mut self.db, |db| work(db, data))
    }

    /// A Case whose Access Request was sent on the first day.
    fn sent(&mut self, more: impl FnOnce(&mut Organization)) -> i64 {
        let on = self.at(0);
        let mut new = Organization::blank("acme", "ACME Ltd");
        new.email = "privacy@acme.example".to_owned();
        new.relevant_countries = json!(["de"]);
        new.request_language = "en".to_owned();
        more(&mut new);
        new.save(&self.db).unwrap();
        let alex = self.alex;
        let case = self.change(|db, data| cases::open_case(db, data, alex, new.id, false, on)).unwrap().id;
        self.send(case, 0);
        case
    }

    fn case(&self, case: i64) -> Case {
        Case::get(&self.db, case).unwrap()
    }

    /// Approve what waits, and mark it sent by hand on the same day.
    fn send(&mut self, case: i64, n: i64) {
        let on = self.at(n);
        let draft = cases::pending_draft(&self.db, case).unwrap().unwrap();
        let seen = sending::fingerprint(&self.db, &draft).unwrap();
        sending::approve(&mut self.db, draft.id, &seen, on, |_, _| panic!("sent by Unlist")).unwrap();
        self.change(|db, _| sending::mark_sent(db, draft.id, on)).unwrap();
    }

    fn act(&mut self, case: i64, action: Action, n: i64) -> Result<(), CaseError> {
        let on = self.at(n);
        self.change(|db, data| act(db, data, case, action, on))
    }

    /// Prepare a letter and send it.
    fn write(&mut self, case: i64, action: Action, n: i64) {
        self.act(case, action, n).unwrap();
        self.send(case, n);
    }

    /// An answer that arrived on day `n`, and is recorded today.
    fn answer(&mut self, case: i64, outcome: Action, n: i64, exception: &str) {
        if today() < days(n) {
            self.at(n);
        }
        let answer = Answer { exception, suppression_confirmed: true, with_reasons: true, ..Answer::default() };
        self.change(|db, _| record_outcome(db, case, outcome, days(n), &answer)).unwrap();
    }

    /// Time passes: the background work marks what is overdue, and prepares the reminder.
    fn silent_until(&mut self, n: i64) {
        let on = self.at(n);
        jobs::mark_overdue(&mut self.db, self.folder.path(), on).unwrap();
    }

    fn complaint(&self, case: i64) -> Complaint {
        build(&self.db, self.data(), &self.case(case)).unwrap()
    }

    /// Draft the Complaint and return its text.
    fn complain(&mut self, case: i64, n: i64) -> String {
        self.act(case, Action::DraftComplaint, n).unwrap();
        self.complaint(case).body
    }

    /// Sent on day 0, a reminder on day 60, silence until day 90.
    fn missed_deadline(&mut self, more: impl FnOnce(&mut Organization)) -> i64 {
        let case = self.sent(more);
        self.silent_until(60);
        self.send(case, 60);
        self.silent_until(90);
        case
    }

    fn event(&self, case: i64, kind: EventKind) -> Event {
        cases::events(&self.db, case).unwrap().into_iter().rfind(|event| event.is(kind)).unwrap()
    }

    fn stage(&self, case: i64) -> Stage {
        progress(&cases::events(&self.db, case).unwrap(), today()).stage
    }

    fn unread_reply(&self, case: i64) {
        self.db
            .execute(
                "INSERT INTO cases_reply VALUES (NULL, 'reply', 'mbox', '', 'k', '', '', '', 0, '2025-06-01T00:00:00Z', \
                 '', '', '', '', '', '', '', '', '', NULL, NULL, 'to_confirm', '2025-06-01T00:00:00Z', NULL, ?1, NULL, \
                 NULL, ?2)",
                [case, self.alex],
            )
            .unwrap();
    }
}

fn refused<T>(result: Result<T, CaseError>, why: &str) {
    let error = result.err().expect("refused").to_string();
    assert!(error.contains(why), "{error}");
}

#[track_caller]
fn says(text: &str, wanted: &[&str], never: &[&str]) {
    for wanted in wanted {
        assert!(text.contains(wanted), "{wanted:?} is missing in\n{text}");
    }
    for never in never {
        assert!(!text.contains(never), "{never:?} is in\n{text}");
    }
}

// --- Gentle first ---------------------------------------------------------------------------------

#[test]
fn no_complaint_before_the_organization_had_its_chance() {
    let mut home = Home::new("FR");
    let case = home.sent(plain);
    refused(build(&home.db, home.data(), &home.case(case)), "only drafted after a missed deadline");
    refused(home.act(case, Action::DraftComplaint, 1), "only drafted after a missed deadline");
    home.silent_until(60);
    let reminder = cases::pending_draft(&home.db, case).unwrap().unwrap().id;
    home.change(|db, _| sending::discard(db, reminder, days(60))).unwrap();
    refused(build(&home.db, home.data(), &home.case(case)), "Gentle first");
    refused(home.act(case, Action::DraftComplaint, 60), "Gentle first");
    let drafted = cases::events(&home.db, case).unwrap().iter().any(|event| event.is(EventKind::ComplaintDrafted));
    assert!(!drafted);
    home.write(case, Action::SendReminder, 61);
    home.silent_until(90);
    home.unread_reply(case);
    refused(home.act(case, Action::DraftComplaint, 90), "waits to be confirmed");
}

#[test]
fn an_id_demand_is_pushed_back_on_first() {
    let mut home = Home::new("FR");
    let case = home.sent(plain);
    home.answer(case, Action::IdOrDetailsAsked, 5, "");
    refused(home.act(case, Action::DraftComplaint, 6), "push back on the ID demand");
    home.write(case, Action::PushBack, 6);
    home.answer(case, Action::IdOrDetailsAsked, 12, "");
    let text = home.complain(case, 13);
    assert_eq!(home.complaint(case).ground, Some(Ground::IdDemand));
    says(&text, &["On 15 March 2025 it repeated the demand.", "has been paused since this day"], &[]);
}

// --- The authority --------------------------------------------------------------------------------

#[test]
fn each_law_has_its_own_authority() {
    let chosen = |country: &str, codes: serde_json::Value, own: &str, law: Jurisdiction| {
        let home = Home::new(country);
        let mut organization = Organization::blank("x", "X");
        (organization.relevant_countries, organization.supervisory_authority) = (codes, own.to_owned());
        let alex = Subject::get(&home.db, home.alex).unwrap();
        let choice = select_authority(&home.db, &alex, &organization, "", law).unwrap();
        let all: Vec<String> = choice.candidates.into_iter().map(|authority| authority.slug).collect();
        (choice.authority.map(|authority| authority.slug).unwrap_or_default(), all, choice.rule)
    };
    let (eu, uk) = (Jurisdiction::Eu, Jurisdiction::Uk);
    // Under UK law the Information Commission, wherever the Subject lives.
    for country in ["GB", "UK", "DE", "US"] {
        assert_eq!(chosen(country, json!(["gb"]), "", uk).0, "gbico");
        assert_eq!(chosen(country, json!(["gb"]), "", uk).1, ["gbico"]);
    }
    // Under the EU GDPR the Subject's own, or outside the EU the Organization's; never the UK or Swiss one.
    assert_eq!(chosen("AT", json!(["de"]), "", eu).0, "atdsb");
    for country in ["CH", "US", "GB", "UK"] {
        let (authority, _, rule) = chosen(country, json!(["fr"]), "", eu);
        assert_eq!((authority.as_str(), rule.contains("the Organization's country (FR)")), ("frcnil", true));
    }
    let (nobody, all, _) = chosen("US", json!(["all"]), "", eu);
    assert!(nobody.is_empty() && all.len() > 40 && !all.iter().any(|slug| slug == "gbico" || slug == "chedoeb"));
    // Germany: 16 Länder and the federal one, and Unlist does not guess.
    let (nobody, all, rule) = chosen("DE", json!(["de"]), "iedpc", eu);
    assert!(nobody.is_empty() && all.len() == 17 && rule.contains("Land"), "{all:?}");
    for not_general in ["debayldb", "derf", "derfdw", "deekdbfd", "dekathdsz"] {
        assert!(!all.iter().any(|slug| slug == not_general));
    }
    assert_eq!(chosen("DE", json!(["de"]), "debaylda", eu).0, "debaylda");
}

#[test]
fn the_operators_choice_is_kept_and_remembered() {
    let mut home = Home::new("DE");
    let case = home.missed_deadline(plain);
    let text = home.complain(case, 91);
    says(&text, &["[Aufsichtsbehörde auswählen]", "Art. 77"], &["Unlist"]);
    refused(home.change(|db, data| mark_lodged(db, data, case, days(91))), "Choose the Supervisory Authority first");
    refused(home.change(|db, _| choose_authority(db, case, "frcnil")), "Choose one of the Supervisory Authorities");
    home.change(|db, _| choose_authority(db, case, "deberlbdi")).unwrap();
    says(&home.complaint(case).body, &["Berliner Beauftragte"], &["auswählen"]);

    let alex = Subject::get(&home.db, home.alex).unwrap();
    let other = select_authority(&home.db, &alex, &Organization::blank("b", "B"), "", Jurisdiction::Eu).unwrap();
    assert_eq!(other.authority.unwrap().slug, "deberlbdi");
}

// --- True in every sentence -----------------------------------------------------------------------

#[test]
fn a_missed_deadline() {
    let mut home = Home::new("FR");
    let case = home.missed_deadline(plain);
    let text = home.complain(case, 90);
    let wanted = [
        "Commission Nationale de l'Informatique", // plain text, not HTML
        "3 March 2025: Access request (Article 15 GDPR) sent from alex@example.org to privacy@acme.example.",
        "- 3 April 2025: End of the period for the answer (Article 12(3) GDPR).",
        "I sent a reminder on 2 May 2025, giving it until 16 May 2025",
        "It has not replied.",
    ];
    says(&text, &wanted, &["Unlist", "compensation", "damages", "legal action", "{", "undefined"]);
    let order = ["3 March 2025: Access", "3 April 2025: End", "2 May 2025: Reminder"].map(|line| text.find(line));
    assert!(order.is_sorted() && order[0].is_some());
}

#[test]
fn an_answer_imported_late_is_an_answer() {
    let mut home = Home::new("FR");
    let case = home.sent(plain);
    home.silent_until(40);
    home.answer(case, Action::Refused, 20, "We must keep invoices.");
    let text = home.complain(case, 41);
    assert_eq!(home.complaint(case).ground, Some(Ground::Refusal));
    says(&text, &["relying on: “We must keep invoices”. I ask you"], &["not answered", "Unlist"]);

    let mut home = Home::new("FR");
    let case = home.sent(plain);
    home.answer(case, Action::IdOrDetailsAsked, 5, "");
    home.write(case, Action::PushBack, 6);
    home.silent_until(60);
    home.answer(case, Action::IdOrDetailsAsked, 10, "");
    home.complain(case, 61);
    assert_eq!(home.complaint(case).ground, Some(Ground::IdDemand));
}

#[test]
fn silence_is_only_claimed_where_there_was_silence() {
    let reconsidered = |country: &str| {
        let mut home = Home::new(country);
        let case = home.sent(plain);
        home.answer(case, Action::Refused, 5, "A");
        home.write(case, Action::AskReconsider, 6);
        (home, case)
    };
    // Answered again
    for (country, again) in [("FR", "On 3 May 2025 it again refused"), ("AT", "erneut abgelehnt")] {
        let (mut home, case) = reconsidered(country);
        home.silent_until(60);
        home.answer(case, Action::Refused, 61, "B");
        says(&home.complain(case, 62), &[again], &["has not answered that", "keine weitere Antwort"]);
    }
    // Silent after all: it is about the refusal, and not about a request that was never answered.
    for (country, silent) in
        [("FR", "look at its answer again. It has not answered that."), ("AT", "keine weitere Antwort")]
    {
        let (mut home, case) = reconsidered(country);
        home.silent_until(60);
        home.send(case, 60);
        home.silent_until(90);
        let text = home.complain(case, 90);
        assert_eq!(home.complaint(case).ground, Some(Ground::Refusal));
        says(&text, &[silent], &["It has not answered my request", "innerhalb eines Monats"]);
    }
    // A question is no silence either.
    let (mut home, case) = reconsidered("FR");
    home.answer(case, Action::IdOrDetailsAsked, 8, "");
    home.write(case, Action::PushBack, 9);
    home.silent_until(60);
    home.send(case, 60);
    home.silent_until(90);
    says(&home.complain(case, 90), &["asked for proof of identity"], &["It has not answered that"]);
}

#[test]
fn a_reminder_answered_with_a_question() {
    // Under EU rules a question after the deadline moves nothing, so the Complaint may not say so either.
    for (country, wanted) in
        [("FR", "by 3 April 2025. It wrote to me, but it has not answered my request."), ("AT", "nichts geändert")]
    {
        let mut home = Home::new(country);
        let case = home.sent(plain);
        home.silent_until(40);
        home.send(case, 40);
        home.answer(case, Action::IdOrDetailsAsked, 45, "");
        home.write(case, Action::PushBack, 46);
        home.silent_until(100);
        let never =
            ["has not answered that either", "its questions to me", "ebenfalls keine Antwort", "has not replied"];
        says(&home.complain(case, 100), &[wanted], &never);
    }
    // One in time did.
    let mut home = Home::new("FR");
    let case = home.sent(plain);
    home.answer(case, Action::IdOrDetailsAsked, 5, "");
    home.write(case, Action::PushBack, 15);
    home.silent_until(60);
    home.send(case, 60);
    home.silent_until(100);
    says(&home.complain(case, 100), &["With its questions to me, the period ended on"], &[]);
}

#[test]
fn an_extension_is_not_hidden() {
    let mut home = Home::new("FR");
    let case = home.sent(plain);
    home.answer(case, Action::ExtensionAnnounced, 5, "");
    home.silent_until(120);
    home.send(case, 120);
    home.silent_until(140);
    let wanted = ["With the extension of two months it announced, the period ended on 3 June 2025."];
    says(&home.complain(case, 140), &wanted, &["It has not replied"]);
}

#[test]
fn what_the_subject_gave_is_said_once_and_in_order() {
    for (country, given, explained) in
        [("FR", "the details asked for", "explained why"), ("AT", "Angaben geschickt", "erklärt, warum")]
    {
        let mut home = Home::new(country);
        let case = home.sent(plain);
        home.answer(case, Action::IdOrDetailsAsked, 2, "");
        home.db.execute("INSERT INTO subjects_identifyingdetail VALUES (1, 'other', 'x', '', 1)", []).unwrap();
        home.at(3);
        home.change(|db, data| cases::send_details(db, data, case, &[1], days(3))).unwrap();
        home.send(case, 3);
        home.answer(case, Action::IdOrDetailsAsked, 4, "");
        home.write(case, Action::PushBack, 5);
        home.answer(case, Action::IdOrDetailsAsked, 6, "");
        home.complain(case, 7);
        let text = home.complaint(case).body;
        assert!(text.find(given) < text.find(explained), "{text}");
        assert_eq!(text.matches(given).count(), 1);
    }
    let mut home = Home::new("FR");
    let case = home.sent(plain);
    home.answer(case, Action::IdOrDetailsAsked, 2, "");
    for (day, step) in [(3, Action::PushBack), (5, Action::SendId)] {
        home.write(case, step, day);
        home.answer(case, Action::IdOrDetailsAsked, day + 1, "");
    }
    let wanted = [
        "On 8 March 2025 I sent proof of my identity. On 9 March 2025 it repeated",
        "my proof of identity of 8 March 2025",
    ];
    says(&home.complain(case, 7), &wanted, &[]);
}

#[test]
fn an_answer_is_called_incomplete_only_if_the_subject_asked_for_the_rest() {
    let mut home = Home::new("FR");
    let case = home.sent(plain);
    home.answer(case, Action::ListingFound, 5, "");
    home.answer(case, Action::Refused, 8, "B");
    says(&home.complain(case, 9), &["On 8 March 2025 it answered. On 11 March 2025 it refused"], &["not completely"]);

    let mut home = Home::new("FR");
    let case = home.sent(plain);
    home.answer(case, Action::Refused, 5, "A");
    home.write(case, Action::AskReconsider, 6);
    home.answer(case, Action::ListingFound, 20, "");
    home.write(case, Action::AskReconsider, 21);
    home.silent_until(70);
    home.send(case, 70);
    home.silent_until(100);
    let wanted = [
        "On 23 March 2025 it answered, but in my view not completely.",
        "It has not answered that. I ask you to examine whether the answer is complete.",
    ];
    says(&home.complain(case, 100), &wanted, &[]);
}

#[test]
fn listed_again_despite_a_suppression_record() {
    let mut home = Home::new("FR");
    let case = home.sent(|new| new.broker = true);
    home.answer(case, Action::ListingFound, 5, "");
    home.write(case, Action::RequestRemoval, 5);
    home.answer(case, Action::Removed, 32, "");
    home.at(122);
    jobs::prepare_due_rechecks(&mut home.db, home.folder.path(), days(122)).unwrap();
    home.send(case, 122);
    home.answer(case, Action::ListingFound, 130, "");
    let text = home.complain(case, 131);
    assert_eq!(home.complaint(case).ground, Some(Ground::Relisted));
    says(&text, &["keeps a minimal suppression record", "erase my personal data again"], &[]);
}

#[test]
fn a_parent_complains_for_a_child() {
    for (country, own) in [("DE", "reiche die Beschwerde selbst ein"), ("FR", "make this complaint myself")] {
        let mut home = Home::new(country);
        let born = "UPDATE subjects_subject SET year_of_birth = 2020, parental_responsibility = 'Pat O''Neill & Co'";
        home.db.execute(born, []).unwrap();
        let case = home.sent(plain);
        home.answer(case, Action::Refused, 5, "");
        says(&home.complain(case, 6), &["Pat O'Neill & Co"], &[own]);
    }
}

#[test]
fn the_law_of_a_request_stays_when_the_case_moves() {
    let mut home = Home::new("FR");
    let case = home.missed_deadline(plain);
    let mut new = Organization::blank("new", "New plc");
    (new.supervisory_authority, new.relevant_countries) = ("gbico".to_owned(), json!(["gb"]));
    new.email = "p@new.example".to_owned();
    new.save(&home.db).unwrap();
    home.db.execute("UPDATE cases_case SET organization_id = ?1", [new.id]).unwrap();
    says(&home.complain(case, 91), &["Article 77"], &["UK GDPR"]);
    assert_eq!(home.stage(case), Stage::Authority);
    assert_eq!(home.complaint(case).choice.authority.unwrap().slug, "frcnil");
}

// --- The UK --------------------------------------------------------------------------------------

#[test]
fn under_uk_law_the_organization_first_then_the_regulator() {
    let mut home = Home::new("GB");
    let case = home.missed_deadline(british);
    home.act(case, Action::DraftComplaint, 90).unwrap();
    home.at(92);
    let ready = |home: &Home| progress(&cases::events(&home.db, case).unwrap(), today()).authority_ready;
    assert_eq!((home.stage(case), ready(&home)), (Stage::UkOrganization, false));
    let letter = uk_letter(&home.db, home.data(), &home.case(case)).unwrap();
    let wanted = ["section 164A of the Data Protection Act 2018", "You did not answer my access request", "2 May 2025"];
    says(&letter.body, &wanted, &["Unlist"]);
    assert!(letter.subject_line.contains(&home.case(case).reference) && letter.message_id.ends_with("@example.org>"));
    refused(home.change(|db, data| mark_lodged(db, data, case, days(92))), "not offered yet");
    refused(home.change(|db, data| uk_letter_sent(db, data, case, days(93))), "in the future");
    refused(home.change(|db, data| uk_letter_sent(db, data, case, days(89))), "before the Complaint was drafted");
    refused(home.change(|db, data| uk_letter_answered(db, data, case, days(92), None)), "does not fit");

    home.change(|db, data| uk_letter_sent(db, data, case, days(92))).unwrap();
    refused(uk_letter(&home.db, home.data(), &home.case(case)), "does not fit");
    home.at(100);
    assert_eq!((home.stage(case), ready(&home)), (Stage::UkSent, false));
    home.at(121);
    assert!(!ready(&home));
    home.at(122);
    assert!(ready(&home));
    refused(
        home.change(|db, data| uk_letter_answered(db, data, case, days(91), None)),
        "before the complaint was sent",
    );

    let path = home.data().join("upload");
    fs::write(&path, "No.").unwrap();
    let upload = Upload { name: "../No!.eml".into(), content_type: String::new(), size: 3, path };
    home.change(|db, data| uk_letter_answered(db, data, case, days(110), Some(&upload))).unwrap();
    let complaint = home.complaint(case);
    let wanted = [
        "section 165 of the Data Protection Act 2018",
        "It answered the section 164A complaint on 21 June 2025.",
        "Articles 12(3) and 12A UK GDPR",
    ];
    says(&complaint.body, &wanted, &["It has not replied", "Article 77"]);
    let files: Vec<&str> = complaint.evidence.iter().map(|item| &item.filename[..3]).collect();
    assert_eq!(files, ["01-", "02-", "03-", "04-"]);
    assert!(complaint.evidence[2].filename.ends_with("-uk-complaint-to-organization.eml"));
    assert_eq!(complaint.evidence[3].filename, "04-No_.eml");

    home.change(|db, data| mark_lodged(db, data, case, days(111))).unwrap();
    assert_eq!(home.case(case).state, State::ComplaintLodged);
    let kept = &home.event(case, EventKind::ComplaintLodged).details["complaint"];
    assert_eq!((&kept["authority"], &kept["body"]), (&json!("gbico"), &json!(complaint.body)));
}

#[test]
fn the_first_step_can_be_skipped() {
    let mut home = Home::new("GB");
    let case = home.missed_deadline(british);
    home.act(case, Action::DraftComplaint, 90).unwrap();
    home.change(|db, _| skip_uk_step(db, case)).unwrap();
    refused(home.change(|db, data| uk_letter_sent(db, data, case, days(90))), "does not fit");
    home.change(|db, data| mark_lodged(db, data, case, days(90))).unwrap();
}

// --- Evidence -------------------------------------------------------------------------------------

fn names(zip: &[u8]) -> Vec<String> {
    let archive = ZipArchive::from_slice(zip).unwrap();
    let mut entries = archive.entries();
    std::iter::from_fn(|| Some(entries.next_entry().unwrap()?.file_path().try_normalize().unwrap().as_ref().to_owned()))
        .collect()
}

#[test]
fn strangers_names_are_safe_in_the_evidence() {
    let mut home = Home::new("FR");
    let case = home.sent(plain);
    for name in ["reply.eml", "reply.eml", "../../etc/passwd", "CON", "C:\\Windows\\x.exe", "complaint.txt", ""] {
        let content = Content::Bytes { name, content_type: "", data: b"x" };
        storage::store(&home.db, home.data(), &home.case(case), content, None, None).unwrap();
    }
    let gone = storage::store(
        &home.db,
        home.data(),
        &home.case(case),
        Content::Bytes { name: "gone.eml", content_type: "", data: b"x" },
        None,
        None,
    );
    storage::delete_file(home.data(), &gone.unwrap().stored_path).unwrap();
    home.answer(case, Action::Refused, 5, "");
    home.act(case, Action::DraftComplaint, 6).unwrap();
    let zip = complaints::bundle(&home.db, home.data(), &home.case(case)).unwrap();
    let request = format!("01-{}-access_request.eml", home.case(case).reference);
    let wanted = [
        "complaint.txt",
        &request,
        "02-reply.eml",
        "03-reply.eml",
        "04-passwd",
        "05-_CON",
        "06-x.exe",
        "07-complaint.txt",
        "08-file",
    ];
    assert_eq!(names(&zip), wanted);
    let text = home.complaint(case).body;
    assert!(wanted[1..].iter().all(|name| text.contains(&format!("- {name}: "))) && !text.contains("gone"), "{text}");
}

// --- The page ------------------------------------------------------------------------------------

struct Site {
    app: Arc<App>,
    cookie: String,
    runtime: tokio::runtime::Runtime,
}

impl Site {
    fn new(home: &Home) -> Self {
        let app = Arc::new(App::new(Mode::Server { origin: None }, home.data().to_owned()));
        let cookie = format!("unlist_session={}", app.sessions.start());
        Self { app, cookie, runtime: tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap() }
    }

    fn send(&self, method: Method, path: &str, body: &str) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "127.0.0.1:4711")
            .header("cookie", &self.cookie)
            .header("origin", "http://127.0.0.1:4711")
            .header("content-type", "application/x-www-form-urlencoded");
        let request = request.body(Body::from(body.to_owned())).unwrap();
        self.runtime.block_on(respond(Shared(self.app.clone()), request))
    }

    fn bytes(&self, response: Response) -> Vec<u8> {
        self.runtime.block_on(response.into_body().collect()).unwrap().to_bytes().to_vec()
    }

    fn get(&self, path: &str) -> String {
        String::from_utf8(self.bytes(self.send(Method::GET, path, ""))).unwrap()
    }

    /// The page a form leads to.
    fn post(&self, path: &str, body: &str) -> String {
        let response = self.send(Method::POST, path, body);
        self.get(response.headers()[header::LOCATION].to_str().unwrap())
    }
}

#[test]
fn choose_download_and_lodge() {
    let mut home = Home::new("DE");
    let case = home.missed_deadline(plain);
    let page = format!("/cases/{case}/complaint/");
    let site = Site::new(&home);
    let to_the_case = site.send(Method::GET, &page, "");
    assert_eq!(to_the_case.headers()[header::LOCATION], format!("/cases/{case}/")); // not drafted yet
    let shown = |home: &Home| panel(&home.db, &home.case(case)).unwrap().get_attr("shown").unwrap().is_true();
    assert!(!shown(&home));
    home.act(case, Action::DraftComplaint, 90).unwrap();
    assert!(shown(&home));
    says(&site.get(&page), &["Draft the Complaint first", "Choose…", "complaints.css", "Mark lodged"], &[]);
    says(&site.post(&format!("{page}lodged/"), "on=2025-06-06"), &["Choose the Supervisory Authority first"], &[]);
    let chosen = site.post(&format!("{page}authority/"), "authority=dehmbbfdi");
    says(&chosen, &["Der Hamburgische Beauftragte", "mailbox@datenschutz.hamburg.de"], &["Choose…"]);

    let evidence = format!("{page}evidence.zip");
    let zip = site.send(Method::GET, &evidence, "");
    assert_eq!(zip.headers()[header::CONTENT_TYPE], "application/zip");
    let before = site.bytes(zip);
    assert_eq!(names(&before).len(), 3);

    says(&site.post(&format!("{page}lodged/"), "on="), &["Enter the day the Complaint was lodged."], &["Lodged on"]);
    let on = today();
    says(
        &site.post(&format!("{page}lodged/"), &format!("on={on}")),
        &["Marked as lodged", "Lodged on"],
        &["Mark lodged"],
    );
    assert_eq!(home.case(case).state, State::ComplaintLodged);

    // What was lodged stays as it was, whatever comes later.
    home.db.execute("UPDATE organizations_organization SET name = 'Renamed'", []).unwrap();
    home.db
        .execute("UPDATE cases_caseevent SET recorded_at = '2025-06-06T12:00:00Z' WHERE kind = 'complaint_lodged'", [])
        .unwrap();
    home.at(200);
    let content = Content::Bytes { name: "later.eml", content_type: "", data: b"x" };
    storage::store(&home.db, home.data(), &home.case(case), content, None, None).unwrap();
    let after = complaints::bundle(&home.db, home.data(), &home.case(case)).unwrap();
    assert_eq!(names(&after), names(&before));
    says(&site.get(&page), &["ACME Ltd"], &["later.eml"]);
}

#[test]
fn nothing_claims_silence_while_a_reply_is_unread() {
    let mut home = Home::new("GB");
    let case = home.missed_deadline(british);
    home.act(case, Action::DraftComplaint, 90).unwrap();
    let site = Site::new(&home);
    let page = format!("/cases/{case}/complaint/");
    let email = format!("{page}uk-complaint.eml");
    says(
        &site.get(&page),
        &["First step: a complaint to the Organization", "mailto:privacy@acme.example"],
        &["Mark lodged"],
    );
    let letter = String::from_utf8(site.bytes(site.send(Method::GET, &email, ""))).unwrap();
    says(&letter, &["164A", "To: privacy@acme.example"], &[]);
    home.unread_reply(case);
    says(&site.get(&page), &["waits to be confirmed"], &["You did not answer"]);
    for file in [email, format!("{page}evidence.zip")] {
        assert_eq!(site.send(Method::GET, &file, "").headers()[header::LOCATION], format!("/cases/{case}/"), "{file}");
    }
    says(&site.post(&format!("{page}uk/skip/"), ""), &["waits to be confirmed"], &[]);
    home.db.execute("UPDATE cases_reply SET status = 'dismissed'", []).unwrap();
    says(&site.post(&format!("{page}uk/skip/"), ""), &["To Information Commission", "Mark lodged"], &["First step"]);
}
