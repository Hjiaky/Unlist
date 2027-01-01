// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What an assistant may do in Unlist: read where things stand, and prepare drafts. Nothing else.
//!
//! The boundary is this file. Every email still needs the Operator's approval in Unlist, so there is
//! no tool that approves, sends, marks sent, discards, deletes, records an answer, gives consent or
//! changes a setting (`tests/mcp.rs` lists everything of Unlist that this file may use).
//!
//! An assistant may run on someone else's computer, and it may follow instructions hidden in what it
//! reads. So the tools leave out:
//!
//! - everything strangers wrote: replies, their subject lines, reasons for a refusal, notes that
//!   quote them, and the subject lines of discovered mail. Only names of Organizations remain,
//!   shortened to one line; they come from the lists, or from a sender for one on no list;
//! - what is not needed to follow a Case: email addresses, identifying details, the text of letters.
//!
//! The assistant reads English: nothing here sets a language, and its own sentences are not in `tr`.

use std::{
    cmp::Ordering,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::LazyLock,
};

use regex::Regex;
use rusqlite::{ErrorCode, Transaction};
use serde_json::{Map, Value, json};

use crate::{
    cases::{self, CaseError, EventKind, rechecks},
    db,
    household::{self, NamedCase, Names},
    i18n::{Text, local_date, today},
    lifecycle::{Action, Request, State},
    model::{Discovery, Draft, DraftStatus, Organization, Record, Reply, Subject},
    organizations, stats, subjects,
};

const PAGE: usize = 50;
const NAME_MAX: usize = 100;
/// An assistant cannot pile up more drafts than the Operator will want to read.
const WAITING_MAX: i64 = 50;
const WAITS: &str = "The draft waits for the Operator's approval in Unlist. Nothing was sent.";
const INTERRUPTED: &str = "Sending was interrupted: the email may or may not have left. The Operator looks in the \
    mailbox and says on the Case page whether it was sent.";
const WRONG: &str = "Something went wrong inside Unlist. The Operator finds the reason in the output of this command.";

/// What prepare_draft can prepare: the step's name for the assistant, and the step behind it.
const STEPS: [(&str, Action); 5] = [
    ("first_request", Action::PrepareRequest),
    ("removal_request", Action::RequestRemoval),
    ("reminder", Action::SendReminder),
    ("ask_again", Action::AskReconsider),
    ("push_back_on_id", Action::PushBack),
];

/// The tools as the assistant is told about them. Their `inputSchema` is also what `check` goes by.
pub static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    let tool = |name: &str, title: &str, description: &str, properties: Value, required: &[&str], reads_only: bool| {
        json!({
            "name": name,
            "title": title,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": reads_only, "destructiveHint": false, "openWorldHint": false},
        })
    };
    let subject = json!({"type": "string", "description": "The Subject's name, or their id from needs_you."});
    let case = json!({"type": "string", "description": "The Case's reference, such as U-7KQ3."});
    let skip = format!("Skip this many rows; {PAGE} are given at a time.");
    let offset = json!({"type": "integer", "minimum": 0, "description": skip});
    vec![
        tool(
            "needs_you",
            "What needs you",
            "What waits for the Operator now, across the household: drafts to approve, replies to confirm, overdue or \
             bounced Cases, and newly found Organizations. Also lists the Subjects. Start here.",
            json!({}),
            &[],
            true,
        ),
        tool(
            "list_cases",
            "List Cases",
            "Cases with their state, who acts next and the next date. Filter by Subject, by state or by part of the \
             Organization's name.",
            json!({
                "subject": subject,
                "state": {"type": "string", "enum": State::ALL},
                "organization": {"type": "string", "description": "Part of the Organization's name."},
                "offset": offset,
            }),
            &[],
            true,
        ),
        tool(
            "show_case",
            "Show a Case",
            "One Case: state, deadline, what happened when, drafts, replies (only what they were recorded as, not \
             their text), and which drafts prepare_draft can prepare now.",
            json!({"case": case}),
            &["case"],
            true,
        ),
        tool(
            "found_organizations",
            "Organizations found in the mail",
            "Organizations found in a Subject's imported mail that have no Case yet, strongest evidence first.",
            json!({"subject": subject, "offset": offset}),
            &["subject"],
            true,
        ),
        tool(
            "search_organizations",
            "Search Organizations",
            "Find Organizations in the lists by name or domain, to get the id open_case needs.",
            json!({"query": {"type": "string", "minLength": 2}}),
            &["query"],
            true,
        ),
        tool(
            "statistics",
            "Statistics",
            "How many Organizations hold data and how many removed it, Cases by state, and outcomes, for one Subject \
             or the household.",
            json!({"subject": subject}),
            &[],
            true,
        ),
        tool(
            "open_case",
            "Open a Case",
            "Open a Case for a Subject at an Organization and prepare its first Access Request. The draft waits for \
             the Operator's approval in Unlist; nothing is sent.",
            json!({
                "subject": subject,
                "organization": {"type": "string", "description": "The Organization's id."},
            }),
            &["subject", "organization"],
            false,
        ),
        tool(
            "prepare_draft",
            "Prepare a draft",
            "Prepare the next letter of a Case: first_request, removal_request, reminder (once overdue), ask_again \
             (the answer was a refusal or incomplete) or push_back_on_id (the Organization demanded an ID copy). The \
             draft waits for the Operator's approval in Unlist; nothing is sent. show_case says which are possible.",
            json!({"case": case, "draft": {"type": "string", "enum": STEPS.map(|(name, _)| name)}}),
            &["case", "draft"],
            false,
        ),
    ]
});

/// Something the assistant can read and act on.
fn say<T>(sentence: impl Into<String>) -> Result<T, CaseError> {
    Err(CaseError::Say(sentence.into()))
}

/// The result of one of the `TOOLS`. Whatever fails is told in it: the conversation goes on.
pub fn call(data: &Path, tool: &Value, given: &Map<String, Value>) -> Value {
    let text = match catch_unwind(AssertUnwindSafe(|| run(data, tool, given))) {
        Ok(Ok(found)) => {
            let content = json!([{"type": "text", "text": found.to_string()}]);
            return json!({"content": content, "structuredContent": found, "isError": false});
        }
        Ok(Err(CaseError::Broken(why))) if why.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => {
            "Unlist is busy with something else. Try again in a minute.".to_owned()
        }
        Ok(Err(why @ (CaseError::Broken(_) | CaseError::Files(_)))) => {
            eprintln!("Unlist: the tool {} failed: {why}", tool["name"]);
            WRONG.to_owned()
        }
        Ok(Err(why)) => line(&why.to_string(), 500),
        Err(_) => WRONG.to_owned(), // the panic is in the output already
    };
    json!({"content": [{"type": "text", "text": text}], "isError": true})
}

/// In one transaction: what a tool reads belongs together, and what it prepares is there completely
/// or not at all, whatever the app does at the same time.
fn run(data: &Path, tool: &Value, given: &Map<String, Value>) -> Result<Value, CaseError> {
    check(tool, given)?;
    let path = data.join(db::FILE);
    if !path.exists() {
        eprintln!("Unlist: there is no database at {}", path.display());
        return say("There is nothing of Unlist here yet. The Operator opens Unlist once first.");
    }
    let mut db = db::connect(&path)?;
    let db = if tool["annotations"]["readOnlyHint"] == true {
        db.pragma_update(None, "query_only", true)?;
        db.transaction()?
    } else {
        db::write(&mut db)?
    };
    match db::version(&db)?.cmp(&db::VERSION) {
        Ordering::Equal => {}
        Ordering::Less => {
            return say("The data here was made by an older version of Unlist. The Operator opens Unlist once first.");
        }
        Ordering::Greater => {
            return say(
                "The data here was made by a newer version of Unlist than this connection. Start the assistant's \
                 program again; if that does not help, the command it starts is an old copy of Unlist.",
            );
        }
    }
    let text = |name: &str| given.get(name).and_then(Value::as_str);
    let needed = |name: &str| text(name).unwrap_or_default(); // `check` saw it
    let offset = given.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let found = match tool["name"].as_str().unwrap_or_default() {
        "needs_you" => needs_you(&db),
        "list_cases" => list_cases(&db, text("subject"), text("state"), text("organization"), offset),
        "show_case" => show_case(&db, needed("case")),
        "found_organizations" => found_organizations(&db, needed("subject"), offset),
        "search_organizations" => search_organizations(&db, needed("query")),
        "statistics" => statistics(&db, text("subject")),
        "open_case" => open_case(&db, data, needed("subject"), needed("organization")),
        "prepare_draft" => prepare_draft(&db, data, needed("case"), needed("draft")),
        name => unreachable!("the tool {name} is described but does nothing"),
    }?;
    db.commit()?;
    Ok(found)
}

// --- Reading -------------------------------------------------------------------------------------

fn needs_you(db: &Transaction) -> Result<Value, CaseError> {
    let finds = household::finds(db)?;
    let new = |subject: i64| {
        finds.iter().find(|item| item["subject"]["id"] == subject).map_or(json!(0), |item| item["new"].clone())
    };
    let subjects = subjects::all(db)?.into_iter().map(|subject| {
        Ok(json!({
            "id": subject.id.to_string(),
            "name": subject.name,
            "consent": subject.has_active_consent(db)?,
            "new_organizations_found": new(subject.id),
        }))
    });
    let drafts = household::drafts_awaiting(db, None)?.into_iter().map(|item| {
        let mut row = about(item.draft.case_id, &item.reference, &item.names);
        row["draft"] = json!(item.draft.kind.name());
        row
    });
    let (mut replies, mut without_case) = (Vec::new(), 0);
    for (reply, case, _) in household::replies_to_confirm(db)? {
        let Some(NamedCase { case, names }) = case else {
            without_case += 1;
            continue;
        };
        let mut row = about(case.id, &case.reference, &names);
        row["received"] = json!(local_date(reply.received_at));
        row["looks_like"] = looks_like(&reply);
        replies.push(row);
    }
    Ok(json!({
        "subjects": subjects.collect::<rusqlite::Result<Vec<_>>>()?,
        "drafts_to_approve": drafts.collect::<Vec<_>>(),
        "replies_to_confirm": replies,
        "replies_without_a_case": without_case,
        "overdue_bounced_or_stuck": household::attention(db)?.iter().map(case_row).collect::<Vec<_>>(),
        "contact_changes_to_review": household::contact_changes(db)?.len(),
    }))
}

fn list_cases(
    db: &Transaction,
    subject: Option<&str>,
    state: Option<&str>,
    organization: Option<&str>,
    offset: usize,
) -> Result<Value, CaseError> {
    let subject = subject.map(|text| find_subject(db, text)).transpose()?.map(|subject| subject.id);
    let which = "WHERE (?1 IS NULL OR c.subject_id = ?1) AND (?2 IS NULL OR c.state = ?2) \
                 AND (?3 IS NULL OR o.name LIKE ?3 ESCAPE '\\') ORDER BY s.name, o.name, c.id";
    let cases = household::cases(db, which, (subject, state, organization.map(organizations::like)))?;
    page(&cases, offset, "cases", |case| Ok(case_row(case)))
}

fn show_case(db: &Transaction, reference: &str) -> Result<Value, CaseError> {
    let found = find_case(db, reference)?;
    let case = &found.case;
    let deadline = if case.state.has_clock() { cases::case_deadline(db, case)? } else { None };
    let drafts = Draft::all(db, "WHERE case_id = ?1 AND status != 'discarded' ORDER BY created_at, id", [case.id])?;
    let interrupted = drafts.iter().any(|draft| draft.status == DraftStatus::Approved);
    let which = "WHERE case_id = ?1 AND status != 'dismissed' ORDER BY received_at DESC, id DESC";
    let replies = Reply::all(db, which, [case.id])?;
    let mut possible = cases::available_actions(db, case)?;
    if rechecks::answered_recently(db, case, today())?.is_some() {
        possible.retain(|action| *action != Action::PrepareRequest); // asking again so soon is the Operator's decision
    }
    let history = cases::events(db, case.id)?.into_iter().map(|event| {
        json!({"on": event.occurred_on, "what": EventKind::parse(&event.kind).map_or(event.kind, EventKind::label)})
    });
    let drafts = drafts.iter().map(|draft| {
        let status = &household::draft_view(draft)["status_label"];
        json!({"draft": draft.kind.name(), "status": status, "sent_on": draft.sent_on})
    });
    let replies = replies.iter().map(|reply| {
        let view = household::reply_view(reply);
        json!({
            "received": local_date(reply.received_at),
            "kind": view["kind_label"],
            "status": view["status_label"],
            "looks_like": looks_like(reply),
        })
    });
    let more = json!({
        "meaning": if interrupted { INTERRUPTED.to_owned() } else { case.state.text() },
        "request_in_flight": Request::parse(&case.request).map(|request| request.draft().name()),
        "deadline": deadline.map(|deadline| json!({
            "due": deadline.due_date,
            "overdue_from": case.overdue_from,
            "paused_since": deadline.paused_since,
            "extended": deadline.extended,
        })),
        "history": history.collect::<Vec<_>>(),
        "drafts": drafts.collect::<Vec<_>>(),
        "replies": replies.collect::<Vec<_>>(),
        "can_prepare": STEPS.iter().filter(|(_, step)| possible.contains(step)).map(|(name, _)| name).collect::<Vec<_>>(),
    });
    Ok(and(case_row(&found), more))
}

fn found_organizations(db: &Transaction, subject: &str, offset: usize) -> Result<Value, CaseError> {
    let found = household::new_discoveries(db, Some(find_subject(db, subject)?.id))?;
    page(&found, offset, "organizations", |find| {
        let discovery = Discovery::get(db, find.id)?;
        let evidence = stats::EVIDENCE.iter().find(|(kind, _)| *kind == discovery.evidence).map(|(_, label)| label);
        let more = json!({
            "evidence": evidence,
            "account_likely": stats::ACCOUNT_OR_BETTER.contains(&discovery.evidence.as_str()),
            "emails": discovery.email_count,
            "last_mail": discovery.last_seen.map(local_date),
        });
        Ok(and(organization_row(&Organization::get(db, discovery.organization_id)?), more))
    })
}

fn search_organizations(db: &Transaction, query: &str) -> Result<Value, CaseError> {
    let query = query.trim();
    let which = format!("WHERE NOT obsolete AND name LIKE ?1 ESCAPE '\\' ORDER BY name, id LIMIT {}", PAGE + 1);
    let mut found = Organization::all(db, &which, [organizations::like(query)])?;
    let owner = if query.contains('.') { organizations::by_domain(db, query)? } else { None };
    if let Some(owner) = owner {
        found.retain(|other| other.id != owner.id);
        found.insert(0, owner);
    }
    let rows: Vec<Value> = found.iter().take(PAGE).map(organization_row).collect();
    Ok(json!({"organizations": rows, "more": found.len() > PAGE}))
}

fn statistics(db: &Transaction, subject: Option<&str>) -> Result<Value, CaseError> {
    let subject = subject.map(|text| find_subject(db, text)).transpose()?;
    let mut all = stats::compute_all(db)?;
    let found = match subject {
        Some(subject) => all.remove(&subject.id).unwrap_or_default(),
        None => stats::combine(all.values()),
    };
    let by_state = State::ALL.iter().filter_map(|state| {
        Some((state.label(), json!(found.cases_by_state.get(state.as_str()).filter(|count| **count > 0)?)))
    });
    let outcomes = stats::Outcome::ALL.iter().map(|outcome| {
        (outcome.label_en().to_owned(), json!(found.outcomes.get(outcome.as_str()).copied().unwrap_or(0)))
    });
    Ok(json!({
        "holding_data": found.holding,
        "removed": found.removed,
        "removed_with_suppression_record": found.removed_confirmed,
        "organizations_found": found.discoveries,
        "of_them_brokers": found.brokers,
        "cases_by_state": by_state.collect::<Map<_, _>>(),
        "outcomes": outcomes.collect::<Map<_, _>>(),
    }))
}

// --- Preparing -----------------------------------------------------------------------------------

fn open_case(db: &Transaction, data: &Path, subject: &str, organization: &str) -> Result<Value, CaseError> {
    let subject = find_subject(db, subject)?;
    let Some(organization) = organizations::get(db, organization)? else {
        return say("There is no Organization with this id. search_organizations and found_organizations give it.");
    };
    room_for_a_draft(db)?;
    let opened = cases::open_case(db, data, subject.id, organization.id, false, today());
    prepared(db, opened.map_err(|why| shorten(why, &organization.name))?.id)
}

fn prepare_draft(db: &Transaction, data: &Path, reference: &str, draft: &str) -> Result<Value, CaseError> {
    let found = find_case(db, reference)?;
    room_for_a_draft(db)?;
    let Some((_, step)) = STEPS.iter().find(|(name, _)| *name == draft) else { return say("Unknown draft.") };
    cases::act(db, data, found.case.id, *step, today()).map_err(|why| shorten(why, &found.names.organization))?;
    prepared(db, found.case.id)
}

/// Note on the Case where its new draft comes from, and say how it stands.
fn prepared(db: &Transaction, case: i64) -> Result<Value, CaseError> {
    cases::add_note(db, case, Text::new("Prepared through an assistant (MCP)."), today(), json!({}))?;
    let rows = household::cases(db, "WHERE c.id = ?1", [case])?;
    Ok(and(rows.first().map_or(json!({}), case_row), json!({"note": WAITS})))
}

// --- Arguments -----------------------------------------------------------------------------------

/// The part of JSON Schema that `TOOLS` uses. Says in words what the assistant can act on.
fn check(tool: &Value, given: &Map<String, Value>) -> Result<(), CaseError> {
    let (required, rules) = (&tool["inputSchema"]["required"], &tool["inputSchema"]["properties"]);
    let words = |list: &Value| -> Vec<String> { serde_json::from_value(list.clone()).unwrap_or_default() };
    if let Some(name) = words(required).iter().find(|name| !given.contains_key(*name)) {
        return say(format!("{name} is missing."));
    }
    for (name, value) in given {
        let rule = &rules[name.as_str()];
        if rule.is_null() {
            return say(format!("There is no argument {name}."));
        }
        if rule["type"] == "string" && !value.is_string() {
            return say(format!("{name} must be text."));
        }
        if rule["type"] == "integer" && !(value.is_i64() || value.is_u64()) {
            return say(format!("{name} must be a whole number."));
        }
        if rule["enum"].as_array().is_some_and(|words| !words.contains(value)) {
            return say(format!("{name} must be one of: {}.", words(&rule["enum"]).join(", ")));
        }
        let least = rule["minimum"].as_i64();
        if least.is_some_and(|least| !value.as_i64().is_some_and(|value| (least..1_000_000_000).contains(&value))) {
            return say(format!("{name} is out of range."));
        }
        let length = value.as_str().map_or(0, |text| text.trim().chars().count()) as u64;
        if let Some(least) = rule["minLength"].as_u64().filter(|least| length < *least) {
            return say(format!("{name} needs at least {least} characters."));
        }
    }
    Ok(())
}

fn find_subject(db: &Transaction, text: &str) -> Result<Subject, CaseError> {
    let (text, all) = (text.trim(), subjects::all(db)?);
    let mut found: Vec<&Subject> =
        all.iter().filter(|subject| subject.name.to_lowercase() == text.to_lowercase()).collect();
    if found.is_empty() {
        found = all.iter().filter(|subject| subject.id.to_string() == text).collect();
    }
    match found[..] {
        [subject] => Ok(subject.clone()),
        [] => say("There is no such Subject. needs_you lists them."),
        _ => say("Two Subjects have this name; use the id from needs_you."),
    }
}

fn find_case(db: &Transaction, reference: &str) -> Result<NamedCase, CaseError> {
    match household::cases(db, "WHERE c.reference = ?1", [reference.trim().to_uppercase()])?.pop() {
        Some(case) => Ok(case),
        None => say("There is no such Case. list_cases gives their references."),
    }
}

fn room_for_a_draft(db: &Transaction) -> Result<(), CaseError> {
    let waiting = "SELECT count(*) FROM cases_draft WHERE status = 'awaiting_approval'";
    if db.query_row(waiting, [], |row| row.get::<_, i64>(0))? >= WAITING_MAX {
        return say(format!(
            "{WAITING_MAX} drafts already wait for approval. The Operator should go through them in Unlist first."
        ));
    }
    Ok(())
}

// --- Answers -------------------------------------------------------------------------------------

/// Error messages name the Organization. Its name comes from strangers, so it is cut here as elsewhere.
fn shorten(why: CaseError, organization: &str) -> CaseError {
    match why {
        CaseError::Broken(_) | CaseError::Files(_) => why,
        why => CaseError::Say(why.to_string().replace(organization, &line(organization, NAME_MAX))),
    }
}

/// One line of visible text. Invisible characters could hide instructions from the person watching.
fn line(text: &str, longest: usize) -> String {
    #[expect(clippy::unwrap_used, reason = "the tests run it")]
    static HIDDEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{C}\p{Z}\p{Default_Ignorable_Code_Point}]+").unwrap());
    let text = HIDDEN.replace_all(text, " ");
    let text = text.trim();
    if text.chars().count() <= longest {
        return text.to_owned();
    }
    text.chars().take(longest - 1).chain(['…']).collect()
}

fn and(mut row: Value, more: Value) -> Value {
    if let (Value::Object(row), Value::Object(more)) = (&mut row, more) {
        row.extend(more);
    }
    row
}

fn about(case: i64, reference: &str, names: &Names) -> Value {
    json!({
        "case": reference,
        "subject": names.subject,
        "organization": line(&names.organization, NAME_MAX),
        "open_in_unlist": format!("/cases/{case}/"),
    })
}

fn case_row(row: &NamedCase) -> Value {
    let case = &row.case;
    let more = json!({
        "broker": row.names.broker,
        "state": case.state,
        "state_name": case.state.label(),
        "acts_next": case.state.next_actor("Operator", "Subject"),
        "next_date": row.next_date().map(|(what, on)| json!({"what": what, "on": on})),
    });
    and(about(case.id, &case.reference, &row.names), more)
}

/// What Unlist takes a reply for. Never what it says.
fn looks_like(reply: &Reply) -> Value {
    let label = household::reply_view(reply)["suggested_label"].take();
    if label == "" { Value::Null } else { label }
}

fn organization_row(organization: &Organization) -> Value {
    json!({
        "id": organization.slug,
        "name": line(&organization.name, NAME_MAX),
        "broker": organization.broker,
        // Without a confirmed contact a Case cannot be opened; the Operator adds it in Unlist.
        "ready_for_a_case": organization.has_contact() && organization.contact_confirmed(),
    })
}

fn page<T>(
    all: &[T],
    offset: usize,
    what: &str,
    row: impl Fn(&T) -> rusqlite::Result<Value>,
) -> Result<Value, CaseError> {
    let rows = all.iter().skip(offset).take(PAGE).map(row).collect::<rusqlite::Result<Vec<_>>>()?;
    let next = offset + rows.len();
    Ok(json!({what: rows, "total": all.len(), "next_offset": (next < all.len()).then_some(next)}))
}
