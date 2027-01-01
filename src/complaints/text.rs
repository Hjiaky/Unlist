// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The sentences of a Complaint, in German or English. They are written here and not in the letter
//! templates, because which of them are true depends on the Case's history.

use std::collections::HashSet;

use jiff::civil::Date;

use super::{
    Ground, Stage,
    facts::{Facts, answered, law_name},
};
use crate::{
    cases::{EventKind, sent_kind},
    deadlines::Jurisdiction,
    letters,
    lifecycle::{DraftKind, Request},
    model::{Channel, Event},
};

/// On one line, whatever was pasted.
pub(super) fn one_line(text: &str) -> String {
    text.split(letters::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

fn request_words(facts: &Facts) -> String {
    let law = facts.law;
    match (facts.request_kind(), facts.de) {
        (Request::Access, true) => format!("Auskunftsersuchen (Art. 15 {law})"),
        (Request::Access, false) => format!("access request (Article 15 {law})"),
        (Request::Removal, true) => format!("Löschersuchen (Art. 17 {law})"),
        (Request::Removal, false) => format!("erasure request (Article 17 {law})"),
    }
}

// --- What happened -------------------------------------------------------------------------------

/// By which way a letter went, from whom and to whom.
fn way(facts: &Facts, event: &Event, de: bool) -> String {
    let word = |name: &str| event.details[name].as_str().unwrap_or_default();
    let recipient = word("recipient");
    let sender = match word("sender") {
        "" => facts.file.draft(event).map_or("", |draft| &draft.sender),
        sender => sender,
    };
    match (Channel::parse(word("channel")), de) {
        (Some(Channel::Webform), true) => format!("über das Webformular {recipient}"),
        (Some(Channel::Webform), false) => format!("through the web form {recipient}"),
        (Some(Channel::Letter), true) => "per Post".to_owned(),
        (Some(Channel::Letter), false) => "by post".to_owned(),
        (_, true) => format!("von {sender} an {recipient}"),
        (_, false) => format!("from {sender} to {recipient}"),
    }
}

fn sent_line(facts: &Facts, event: &Event, kind: DraftKind) -> String {
    // An earlier request of the Case may have invoked another law.
    let law = event.details["jurisdiction"].as_str().and_then(Jurisdiction::parse);
    let (law, way) = (law.map_or(facts.law, |law| law_name(law, facts.de)), way(facts, event, facts.de));
    let [de, en] = match kind {
        DraftKind::AccessRequest => {
            [format!("Auskunftsersuchen (Art. 15 {law}) gesendet"), format!("Access request (Article 15 {law}) sent")]
        }
        DraftKind::RemovalRequest => {
            [format!("Löschersuchen (Art. 17 {law}) gesendet"), format!("Erasure request (Article 17 {law}) sent")]
        }
        DraftKind::Reminder => ["Erinnerung gesendet", "Reminder sent"].map(str::to_owned),
        DraftKind::DetailsReply => {
            ["Die Rückfrage beantwortet", "Answered the organisation's question,"].map(str::to_owned)
        }
        DraftKind::IdPushback => [
            "Auf die Forderung nach einem Identitätsnachweis geantwortet",
            "Replied to the demand for proof of identity,",
        ]
        .map(str::to_owned),
        DraftKind::IdCopyReply => {
            ["Eine Kopie meines Ausweisdokuments gesendet", "Sent a copy of my identity document,"].map(str::to_owned)
        }
        DraftKind::Reconsider => {
            ["Um erneute Prüfung der Antwort gebeten", "Asked the organisation to look at its answer again,"]
                .map(str::to_owned)
        }
    };
    if facts.de { format!("{de} ({way}).") } else { format!("{en} {way}.") }
}

fn event_line(facts: &Facts, event: &Event) -> Option<String> {
    if let Some(kind) = sent_kind(event) {
        return Some(sent_line(facts, event, kind));
    }
    let suppression = event.suppression_confirmed == Some(true);
    let [de, en] = match EventKind::parse(&event.kind)? {
        EventKind::NothingHeld => [
            "Der Verantwortliche antwortete, er verarbeite keine Daten über mich.",
            "The organisation answered that it holds no personal data about me.",
        ],
        EventKind::ListingFound => [
            "Der Verantwortliche übersandte Daten, die er über mich gespeichert hat.",
            "The organisation sent personal data it holds about me.",
        ],
        EventKind::Removed if suppression => [
            "Der Verantwortliche bestätigte die Löschung meiner Daten. Er bestätigte auch, dass er einen Sperrvermerk \
             führt; ein solcher Vermerk soll verhindern, dass meine Daten erneut erfasst werden.",
            "The organisation confirmed the erasure of my personal data. It also confirmed that it keeps a \
             suppression record, which is a note meant to keep my data from being collected again.",
        ],
        EventKind::Removed => [
            "Der Verantwortliche bestätigte die Löschung meiner Daten.",
            "The organisation confirmed the erasure of my personal data.",
        ],
        EventKind::Refused => {
            let exception = one_line(&event.exception_text);
            if !exception.is_empty() {
                return Some(if facts.de {
                    format!(
                        "Der Verantwortliche lehnte ab oder erfüllte nur teilweise und berief sich auf: „{exception}“."
                    )
                } else {
                    format!("The organisation refused, or complied only in part, relying on: “{exception}”.")
                });
            }
            [
                "Der Verantwortliche lehnte ab oder erfüllte nur teilweise.",
                "The organisation refused, or complied only in part.",
            ]
        }
        EventKind::IdOrDetailsAsked => [
            "Der Verantwortliche verlangte einen Identitätsnachweis oder weitere Angaben.",
            "The organisation asked for proof of identity or further details.",
        ],
        EventKind::ClarificationAsked => [
            "Der Verantwortliche fragte, auf welche Daten sich meine Anfrage bezieht.",
            "The organisation asked which data my request is about.",
        ],
        EventKind::ExtensionAnnounced if event.details["with_reasons"] == true => [
            "Der Verantwortliche kündigte unter Angabe von Gründen eine Fristverlängerung an.",
            "The organisation announced an extension of the deadline with reasons.",
        ],
        EventKind::ExtensionAnnounced => [
            "Der Verantwortliche kündigte eine Fristverlängerung an.",
            "The organisation announced an extension of the deadline.",
        ],
        // The Operator may have recorded it days later, and it may be about an earlier message.
        EventKind::PortalHandedOver => [
            "Bis zu diesem Tag hatte mich der Verantwortliche auf sein eigenes Portal oder Webformular verwiesen.",
            "By this day the organisation had referred me to its own portal or web form.",
        ],
        EventKind::Bounce => [
            "Eine Nachricht an den Verantwortlichen kam als unzustellbar zurück.",
            "A message to the organisation came back as undeliverable.",
        ],
        _ => return uk_line(facts, event),
    };
    Some((if facts.de { de } else { en }).to_owned())
}

/// The complaint to the Organization that comes first under UK law, and its answer. In English also in a
/// German Complaint: an earlier round of the Case was under UK law.
fn uk_line(facts: &Facts, event: &Event) -> Option<String> {
    match Stage::of(event)? {
        Stage::UkSent => {
            let way = way(facts, event, false);
            Some(format!(
                "Complaint to the organisation under section 164A of the Data Protection Act 2018 sent {way}."
            ))
        }
        Stage::UkAnswered => Some(
            "The organisation answered the complaint under section 164A of the Data Protection Act 2018.".to_owned(),
        ),
        _ => None,
    }
}

/// The Organization may have announced a shorter extension: these are the months Unlist counts.
const MORE_MONTHS: &str = "the two further months that the law allows for an extension";
const MORE_MONTHS_DE: &str = "den gesetzlich zulässigen zwei weiteren Monaten für eine Verlängerung";

/// The end of the period for the answer. How it was worked out stays on the Case page: it is Unlist's
/// own reasoning.
fn deadline_line(facts: &Facts) -> Option<(Date, String)> {
    let ((deadline, _), law) = (facts.due()?, facts.law);
    let text = if facts.de {
        let more = if deadline.extended { format!(", mit {MORE_MONTHS_DE}") } else { String::new() };
        format!("Ende der Frist für die Antwort (Art. 12 Abs. 3 {law}){more}.")
    } else {
        let more = if deadline.extended { format!(", with {MORE_MONTHS}") } else { String::new() };
        format!("End of the period for the answer (Article 12(3) {law}){more}.")
    };
    Some((deadline.due_date?, text))
}

/// Dated lines, oldest first: the Case's events and the end of the period for the answer.
pub(super) fn timeline(facts: &Facts) -> Vec<String> {
    let uk_steps = facts.file.since_drafted().iter().filter(|event| Stage::of(event).is_some());
    let events = facts.file.history().iter().chain(uk_steps);
    let mut lines: Vec<(Date, String)> =
        events.filter_map(|event| Some((event.occurred_on, event_line(facts, event)?))).collect();
    // The deadline matters for a missed deadline and for an ID demand; after a refusal or a returned
    // Listing the Organization did answer, so its deadline would only add noise.
    if matches!(facts.ground, Some(Ground::MissedDeadline | Ground::IdDemand)) {
        lines.extend(deadline_line(facts));
    }
    lines.sort_by_key(|(day, _)| *day); // stable: the deadline comes after what happened that day
    lines.into_iter().map(|(day, text)| format!("{}: {text}", facts.day(day))).collect()
}

// --- The infringement ----------------------------------------------------------------------------

/// Whom a text is addressed to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reader {
    Authority,
    /// The Organization itself, in the UK letter, which is in English.
    Organization,
}

/// What the Organization answered and the Subject wrote back, by the day: of questions about the
/// identity only where the Complaint is about them.
pub(super) fn story(facts: &Facts, reader: Reader) -> String {
    let (org, to_it) = (facts.organization(), reader == Reader::Organization);
    let (who, whose, my_request) = if to_it { ("you", "your", " my request") } else { ("it", "its", "") };
    let asked_again = |event: &Event| sent_kind(event) == Some(DraftKind::Reconsider);
    let (mut text, mut refused, mut asked) = (String::new(), false, false);
    for event in &facts.current {
        let day = facts.day(event.occurred_on);
        let [german, english] = match (EventKind::parse(&event.kind), sent_kind(event)) {
            (Some(EventKind::Refused), _) => {
                let [erneut, again] = if refused { ["erneut ", "again "] } else { [""; 2] };
                refused = true;
                let exception = one_line(&event.exception_text);
                let [auf, on] = match exception.trim_end_matches('.') {
                    "" => Default::default(),
                    exception => [
                        format!(" und sich dabei auf Folgendes berufen: „{exception}“"),
                        format!(", relying on: “{exception}”"),
                    ],
                };
                [
                    format!(
                        "Am {day} erhielt ich eine Antwort: {org} hat mein Ersuchen {erneut}abgelehnt oder nur \
                         teilweise erfüllt{auf}."
                    ),
                    format!(
                        "On {day} I received {whose} answer: {who} {again}refused{my_request}, or complied only in \
                         part{on}."
                    ),
                ]
            }
            (Some(EventKind::ListingFound), _) => {
                // The Subject asked for the rest, and not about a later refusal.
                let next =
                    facts.current.iter().filter(|later| later.id > event.id && (answered(later) || asked_again(later)));
                let incomplete = next.min_by_key(|later| later.id).is_some_and(|next| asked_again(next));
                let [aber, but] = match incomplete {
                    true => [", die aus meiner Sicht unvollständig war", ", which in my view was not complete"],
                    false => [""; 2],
                };
                [
                    format!("Am {day} erhielt ich eine Antwort{aber}."),
                    format!("On {day} I received {whose} answer{but}."),
                ]
            }
            (_, Some(DraftKind::Reconsider)) => [
                format!("Am {day} habe ich darum gebeten, die Antwort noch einmal zu prüfen."),
                format!("On {day} I asked {who} to look at {whose} answer again."),
            ],
            _ if facts.ground != Some(Ground::IdDemand) => continue,
            (Some(EventKind::IdOrDetailsAsked), _) => {
                let [erneut, again] = if asked { ["erneut ", "again "] } else { [""; 2] };
                asked = true;
                [
                    format!("Am {day} wurde ich {erneut}nach einem Identitätsnachweis oder weiteren Angaben gefragt."),
                    format!("On {day} I was asked {again}for proof of identity or further details."),
                ]
            }
            (Some(EventKind::ClarificationAsked), _) => [
                format!("Am {day} wurde ich gefragt, auf welche Daten sich meine Anfrage bezieht."),
                format!("On {day} I was asked which data my request is about."),
            ],
            (_, Some(DraftKind::DetailsReply)) => [
                format!("Am {day} habe ich die Rückfrage beantwortet."),
                format!("On {day} I answered {whose} question."),
            ],
            (_, Some(DraftKind::IdPushback)) => [
                format!("Am {day} habe ich geantwortet, dass ich keine Ausweiskopie schicken möchte."),
                format!("On {day} I replied that I would rather not send a copy of an identity document."),
            ],
            (_, Some(DraftKind::IdCopyReply)) => [
                format!("Am {day} habe ich eine Kopie meines Ausweisdokuments geschickt."),
                format!("On {day} I sent a copy of my identity document."),
            ],
            _ => continue,
        };
        text += " ";
        text += if facts.de { &german } else { &english };
    }
    if facts.silent() {
        text += match facts.de {
            true => " Eine weitere Antwort in der Sache habe ich nicht erhalten.",
            false => " I have not received a further answer to the request itself.",
        };
    }
    text
}

/// A refusal, or an answer that stayed incomplete, and what came of asking again.
fn refusal(facts: &Facts) -> String {
    let (org, request, sent) = (facts.organization(), request_words(facts), facts.day_of(facts.request));
    let story = story(facts, Reader::Authority);
    let refused = facts.latest(answered).is_some_and(|event| event.is(EventKind::Refused));
    if facts.de {
        let what = if refused { "rechtmäßig" } else { "vollständig" };
        format!(
            "Am {sent} habe ich bei {org} ein {request} gestellt.{story} Ich bitte Sie zu prüfen, ob die Antwort \
             {what} ist."
        )
    } else {
        let what = if refused { "lawful" } else { "complete" };
        format!("I made an {request} to {org} on {sent}.{story} I ask you to examine whether the answer is {what}.")
    }
}

fn id_demand(facts: &Facts) -> String {
    let (law, org, request, sent) =
        (facts.law, facts.organization(), request_words(facts), facts.day_of(facts.request));
    let story = story(facts, Reader::Authority);
    if facts.de {
        format!(
            "Am {sent} habe ich bei {org} ein {request} gestellt.{story} Nach Art. 12 Abs. 6 {law} darf der \
             Verantwortliche zusätzliche Informationen nur bei begründeten Zweifeln an der Identität verlangen, und \
             nur soweit sie zur Bestätigung nötig sind. Aus meiner Sicht geht die Forderung darüber hinaus und \
             verhindert die Beantwortung meiner Anfrage."
        )
    } else {
        format!(
            "I made an {request} to {org} on {sent}.{story} Under Article 12(6) {law} it may ask for additional \
             information only where it has reasonable doubts about my identity, and only as far as needed to confirm \
             it. I believe the demand goes beyond that and keeps my request from being answered."
        )
    }
}

fn relisted(facts: &Facts) -> String {
    let (law, org, sent) = (facts.law, facts.organization(), facts.day_of(facts.request));
    let found = facts.latest(|event| event.is(EventKind::ListingFound));
    let (removed, found) = (facts.day_of(facts.suppression()), facts.day_of(found));
    if facts.de {
        format!(
            "Am {removed} erhielt ich die Bestätigung, dass {org} meine personenbezogenen Daten gelöscht hat und einen \
             Sperrvermerk führt. Ein solcher Vermerk soll verhindern, dass meine Daten erneut erhoben und \
             veröffentlicht werden. Auf mein neues Auskunftsersuchen vom {sent} erhielt ich am {found} eine Antwort. \
             Daraus geht hervor, dass {org} Daten über mich verarbeitet. Ich gehe davon aus, dass meine Daten trotz der bestätigten \
             Löschung (Art. 17 {law}) erneut verarbeitet werden."
        )
    } else {
        format!(
            "On {removed} I received confirmation from {org} that it had erased my personal data and that it keeps a \
             suppression record, which is a note meant to keep my data from being collected and listed again. I made \
             a new access request on {sent}, and the answer I received on {found} shows that it holds personal data \
             about me. I believe it processes my data again despite the erasure it confirmed (Article 17 {law})."
        )
    }
}

/// Overdue after a reminder.
fn missed_deadline(facts: &Facts) -> String {
    let (law, org, request, sent) =
        (facts.law, facts.organization(), request_words(facts), facts.day_of(facts.request));
    let due = due_words(facts);
    let access = facts.request_kind() == Request::Access;
    if facts.de {
        let rule = format!("Art. 12 Abs. 3 {law}");
        let right = if access { "Auskunft (Art. 15" } else { "Löschung (Art. 17" };
        let reminder = facts.reminder().map_or(String::new(), |event| {
            format!(" Auch meine Erinnerung vom {} hat daran nichts geändert.", facts.day(event.occurred_on))
        });
        format!(
            "Am {sent} habe ich bei {org} ein {request} gestellt. Die Antwort war innerhalb eines Monats fällig \
             ({rule}){due} Eine Antwort in der Sache habe ich nicht erhalten.{reminder} Aus meiner Sicht verletzt das \
             mein Recht auf {right} {law}) und {rule}."
        )
    } else {
        let uk = law == "UK GDPR";
        let rule = if uk { "Articles 12(3) and 12A UK GDPR".to_owned() } else { format!("Article 12(3) {law}") };
        let right = if access { "my right of access (Article 15" } else { "my right to erasure (Article 17" };
        format!(
            "I made an {request} to {org} on {sent}. It had to answer within one month ({rule}){due} I have not \
             received an answer to the request itself.{} I believe this infringes {right} {law}) and {rule}.",
            reminder_words(facts)
        )
    }
}

pub(super) fn reminder_words(facts: &Facts) -> String {
    facts
        .reminder()
        .map_or(String::new(), |event| format!(" My reminder of {} did not change that.", facts.day(event.occurred_on)))
}

/// The end of the sentence "it had to answer within one month": the date, and why it is later.
fn due_words(facts: &Facts) -> String {
    let Some((deadline, due)) = facts.due() else { return ".".to_owned() };
    let question = |event: &Event| event.is(EventKind::IdOrDetailsAsked) || event.is(EventKind::ClarificationAsked);
    let about_it = |event: &&&Event| question(event) || sent_kind(event).is_some_and(DraftKind::is_answer);
    let asked: HashSet<Date> = facts.current.iter().filter(about_it).map(|event| event.occurred_on).collect();
    // Only questions that did move the date: under EU rules one asked after the deadline does not.
    let moved = deadline.steps.iter().skip(1).any(|step| step.moves_deadline && asked.contains(&step.on));
    let [german, english] = match (deadline.extended, moved) {
        (false, false) if facts.de => return format!(", also bis {due}."),
        (false, false) => return format!(", by {due}."),
        (true, true) => [
            format!("{MORE_MONTHS_DE} und der Zeit für Rückfragen"),
            format!("{MORE_MONTHS}, and the time for its questions"),
        ],
        (true, false) => [MORE_MONTHS_DE, MORE_MONTHS].map(str::to_owned),
        (false, true) => ["der Zeit für Rückfragen", "the time for its questions"].map(str::to_owned),
    };
    if facts.de {
        format!(". Mit {german} endete die Frist am {due}.")
    } else {
        format!(". Counting {english}, the period ended on {due}.")
    }
}

/// What went wrong, in plain words, addressed to the Supervisory Authority.
pub(super) fn infringement(facts: &Facts) -> String {
    match facts.ground {
        Some(Ground::Refusal) => refusal(facts),
        Some(Ground::IdDemand) => id_demand(facts),
        Some(Ground::Relisted) => relisted(facts),
        Some(Ground::MissedDeadline) | None => missed_deadline(facts),
    }
}

// --- The rest ------------------------------------------------------------------------------------

pub(super) fn remedy(facts: &Facts) -> String {
    let (org, law) = (facts.organization(), facts.law);
    let relisted = facts.ground == Some(Ground::Relisted);
    let access = facts.request_kind() == Request::Access;
    if facts.de {
        let want = if relisted {
            "meine Daten erneut zu löschen und nicht wieder zu erheben oder zu veröffentlichen".to_owned()
        } else if access {
            format!("mein Auskunftsersuchen vollständig zu beantworten (Art. 15 {law})")
        } else {
            format!("meine personenbezogenen Daten wie verlangt zu löschen und mir dies zu bestätigen (Art. 17 {law})")
        };
        format!(
            "Bitte prüfen Sie meine Beschwerde. Wenn Sie sie für begründet halten, bitte ich Sie, {org} anzuweisen, \
             {want}. Bitte informieren Sie mich über den Stand und das Ergebnis."
        )
    } else {
        let want = if relisted {
            "erase my personal data again and to stop collecting and listing it".to_owned()
        } else if access {
            format!("answer my access request in full (Article 15 {law})")
        } else {
            format!("erase my personal data as I requested and to confirm the erasure to me (Article 17 {law})")
        };
        format!(
            "Please examine my complaint and, where you find it justified, ask {org} to {want}. Please keep me \
             informed of the progress and the outcome."
        )
    }
}

pub(super) fn prior_contact(facts: &Facts) -> String {
    let (de, org) = (facts.de, facts.organization());
    let Some(request) = facts.request else { return String::new() };
    let (my, of) = if de { ("mein", "vom") } else { ("my", "of") };
    let mut parts = vec![format!("{my} {} {of} {}", request_words(facts), facts.day(request.occurred_on))];
    for event in &facts.current {
        let [german, english] = match sent_kind(event) {
            Some(DraftKind::Reminder) => ["eine Erinnerung", "a reminder"],
            Some(DraftKind::IdPushback) => [
                "meine Antwort auf die Forderung nach einem Identitätsnachweis",
                "my reply to its demand for proof of identity",
            ],
            Some(DraftKind::DetailsReply) => ["meine Antwort auf die Rückfrage", "my reply to its question"],
            Some(DraftKind::IdCopyReply) => ["die Kopie meines Ausweisdokuments", "the copy of my identity document"],
            Some(DraftKind::Reconsider) => ["meine Bitte um erneute Prüfung", "my request to look at its answer again"],
            _ => continue,
        };
        let what = if de { german } else { english };
        parts.push(format!("{what} {of} {}", facts.day(event.occurred_on)));
    }
    if let Some(sent) = facts.uk_sent {
        let day = facts.day(sent.occurred_on);
        parts.push(format!(
            "a complaint to the organisation under section 164A of the Data Protection Act 2018 of {day}"
        ));
    }
    let last = parts.pop().unwrap_or_default();
    let listed = match parts.join(", ") {
        before if before.is_empty() => last,
        before => format!("{before} {} {last}", if de { "und" } else { "and" }),
    };
    if de {
        return format!("Ich habe mich vor dieser Beschwerde an {org} gewandt: {listed}.");
    }
    let answered = facts.uk_answered.map_or(String::new(), |event| {
        format!(" I received its answer to the section 164A complaint on {}.", facts.day(event.occurred_on))
    });
    format!("I contacted {org} before this complaint: {listed}.{answered}")
}

pub(super) fn organization_contacts(facts: &Facts) -> Vec<String> {
    let (de, organization) = (facts.de, &facts.file.organization);
    let word = |de_word: &'static str, en_word| if de { de_word } else { en_word };
    let list = |value: &serde_json::Value| {
        let items = value.as_array().into_iter().flatten().filter_map(|item| item.as_str());
        items.collect::<Vec<_>>().join(", ")
    };
    [
        (word("Datenschutzkontakt (E-Mail)", "Privacy contact (email)"), one_line(&organization.email)),
        (word("Webformular", "Web form"), one_line(&organization.webform)),
        (word("Anschrift", "Postal address"), one_line(&organization.address.replace('\n', ", "))),
        (word("Telefon", "Telephone"), one_line(&organization.phone)),
        ("Website", one_line(&organization.web)),
        (word("Marken und Dienste", "Brands and services"), list(&organization.runs)),
        ("Domains", list(&organization.domains)),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .map(|(label, value)| format!("{label}: {value}"))
    .collect()
}
