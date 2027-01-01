// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The sentences of a Complaint, in German or English. They are written here and not in the letter
//! templates, because which of them are true depends on the Case's history.

use std::collections::HashSet;

use jiff::{ToSpan, civil::Date};

use super::{Ground, Stage, facts::Facts};
use crate::{
    cases::{EventKind, sent_kind},
    deadlines::REMINDER_DAYS,
    letters,
    lifecycle::{DraftKind, Request},
    model::{Channel, Event},
};

/// On one line, whatever was pasted.
pub(super) fn one_line(text: &str) -> String {
    text.split(letters::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

fn reminder_ends(sent: Date) -> Date {
    sent.saturating_add(REMINDER_DAYS.days())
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
    let (law, way) = (facts.law, way(facts, event, facts.de));
    let [de, en] = match kind {
        DraftKind::AccessRequest => {
            [format!("Auskunftsersuchen (Art. 15 {law}) gesendet"), format!("Access request (Article 15 {law}) sent")]
        }
        DraftKind::RemovalRequest => {
            [format!("Löschersuchen (Art. 17 {law}) gesendet"), format!("Erasure request (Article 17 {law}) sent")]
        }
        DraftKind::Reminder => {
            let until = facts.day(reminder_ends(event.occurred_on));
            return if facts.de {
                format!("Erinnerung gesendet ({way}), mit einer Frist von {REMINDER_DAYS} Tagen bis {until}.")
            } else {
                format!("Reminder sent {way}, giving the organisation {REMINDER_DAYS} days, until {until}.")
            };
        }
        DraftKind::DetailsReply => {
            ["Die Rückfrage beantwortet", "Answered the organisation's question,"].map(str::to_owned)
        }
        DraftKind::IdPushback => [
            "Auf die Forderung nach einem Identitätsnachweis geantwortet und andere Wege der Bestätigung angeboten",
            "Replied to the demand for proof of identity, offering other ways to confirm my identity,",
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
            "Der Verantwortliche übersandte die über mich gespeicherten Daten.",
            "The organisation sent the personal data it holds about me.",
        ],
        EventKind::Removed if suppression => [
            "Der Verantwortliche bestätigte die Löschung meiner Daten. Er bestätigte, einen minimalen Sperrvermerk zu \
             führen, damit er mich nicht erneut aufnimmt.",
            "The organisation confirmed the erasure of my personal data. It confirmed that it keeps a minimal \
             suppression record so that it does not list me again.",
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
                "Der Verantwortliche lehnte ab oder erfüllte nur teilweise, ohne einen Rechtsgrund zu nennen.",
                "The organisation refused, or complied only in part, without naming a legal reason.",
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
            "Der Verantwortliche kündigte ohne Angabe von Gründen eine Fristverlängerung an.",
            "The organisation announced an extension of the deadline without giving reasons.",
        ],
        EventKind::Bounce => {
            ["Die E-Mail kam als unzustellbar zurück.", "The email bounced; the organisation did not receive it."]
        }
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

/// The end of the period for the answer. How it was worked out stays on the Case page: it is Unlist's
/// own reasoning.
fn deadline_line(facts: &Facts) -> Option<(Date, String)> {
    let (deadline, law) = (facts.file.deadline.as_ref()?, facts.law);
    if let Some(since) = deadline.paused_since {
        let text = if facts.de {
            "Seit diesem Tag ist die Frist angehalten, weil der Verantwortliche einen Identitätsnachweis oder weitere \
             Angaben verlangt."
        } else {
            "The period for the answer has been paused since this day, because the organisation asks for proof of \
             identity or further details."
        };
        return Some((since, text.to_owned()));
    }
    let text = match (facts.de, deadline.extended) {
        (true, true) => {
            format!("Ende der Frist für die Antwort (Art. 12 Abs. 3 {law}), nach einer Verlängerung um zwei Monate.")
        }
        (true, false) => format!("Ende der Frist für die Antwort (Art. 12 Abs. 3 {law})."),
        (false, true) => {
            format!("End of the period for the answer (Article 12(3) {law}), after an extension of two months.")
        }
        (false, false) => format!("End of the period for the answer (Article 12(3) {law})."),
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

/// What the Organization answered and what came of asking again, in the order it became known.
pub(super) fn answers(facts: &Facts, reader: Reader) -> String {
    let (de, org) = (facts.de, facts.organization());
    let (who, whose, have) = match reader {
        Reader::Authority => ("it", "its", "It has"),
        Reader::Organization => ("you", "your", "You have"),
    };
    let asked_again = |event: &Event| sent_kind(event) == Some(DraftKind::Reconsider);
    let mut story: Vec<&Event> = facts.all(EventKind::Refused);
    story.extend(facts.all(EventKind::ListingFound));
    story.extend(facts.sent(&[DraftKind::Reconsider]));
    story.sort_by_key(|event| event.id);
    let (mut text, mut refused) = (String::new(), false);
    for (at, event) in story.iter().enumerate() {
        let day = facts.day(event.occurred_on);
        if event.is(EventKind::Refused) {
            let exception = one_line(&event.exception_text);
            let exception = exception.trim_end_matches('.'); // the sentence ends here
            if de {
                let again = if refused { "erneut " } else { "" };
                text += &format!(" Am {day} hat {org} es {again}abgelehnt oder nur teilweise erfüllt");
                text += &match exception {
                    "" => ", ohne einen Rechtsgrund zu nennen.".to_owned(),
                    _ => format!(" und sich dabei auf Folgendes berufen: „{exception}“."),
                };
            } else {
                let again = if refused { "again " } else { "" };
                let what = if reader == Reader::Organization { "refused my request" } else { "refused" };
                text += &format!(" On {day} {who} {again}{what}, or complied only in part,");
                text += &match exception {
                    "" => " without naming a legal reason.".to_owned(),
                    _ => format!(" relying on: “{exception}”."),
                };
            }
            refused = true;
        } else if event.is(EventKind::ListingFound) {
            // The Subject asked for the rest.
            let incomplete = story.iter().skip(at + 1).any(|later| asked_again(later));
            text += &match (de, incomplete) {
                (true, true) => format!(" Am {day} hat {org} geantwortet, aus meiner Sicht aber unvollständig."),
                (true, false) => format!(" Am {day} hat {org} geantwortet."),
                (false, true) => format!(" On {day} {who} answered, but in my view not completely."),
                (false, false) => format!(" On {day} {who} answered."),
            };
        } else if de {
            text += &format!(" Am {day} habe ich darum gebeten, die Antwort noch einmal zu prüfen.");
        } else {
            text += &format!(" On {day} I asked {who} to look at {whose} answer again.");
        }
    }
    let silent = story.last().is_some_and(|last| {
        let missed = facts.latest(EventKind::Overdue).is_some_and(|missed| missed.occurred_on > last.occurred_on);
        asked_again(last) && missed && !facts.replied_since(last)
    });
    if silent && de {
        text += " Darauf kam keine weitere Antwort in der Sache.";
    } else if silent {
        text += &format!(" {have} not answered that.");
    }
    text
}

/// A refusal, or an answer that stayed incomplete, and what came of asking again.
fn refusal(facts: &Facts) -> String {
    let (org, request, sent) = (facts.organization(), request_words(facts), facts.day_of(facts.request));
    let answers = answers(facts, Reader::Authority);
    let last = [EventKind::Refused, EventKind::ListingFound].into_iter().filter_map(|kind| facts.latest(kind));
    let refused = last.max_by_key(|event| event.id).is_some_and(|event| event.is(EventKind::Refused));
    if facts.de {
        let what = if refused { "die Ablehnung rechtmäßig" } else { "die Antwort vollständig" };
        format!("Am {sent} habe ich bei {org} ein {request} gestellt.{answers} Ich bitte Sie zu prüfen, ob {what} ist.")
    } else {
        let what = if refused { "the refusal is lawful" } else { "the answer is complete" };
        format!("I made an {request} to {org} on {sent}.{answers} I ask you to examine whether {what}.")
    }
}

/// An ID demand in sentences: when it was first made, what the Subject gave before the pushback, the day
/// of the pushback, what the Subject gave after it, and when the demand was repeated.
pub(super) struct IdDemand {
    pub first: String,
    pub given_before: String,
    pub pushback: String,
    pub given_after: String,
    pub again: String,
}

impl IdDemand {
    pub fn of(facts: &Facts) -> Self {
        let demands = facts.all(EventKind::IdOrDetailsAsked);
        let pushbacks = facts.sent(&[DraftKind::IdPushback]);
        let (last, pushback) = (demands.last().copied(), pushbacks.last().copied());
        let end = last.map_or(0, |event| event.id);
        let middle = pushback.map_or(0, |event| event.id);
        Self {
            first: facts.day_of(demands.first().copied()),
            given_before: given(facts, 0, middle.min(end)),
            pushback: facts.day_of(pushback),
            given_after: given(facts, middle, end),
            again: facts.day_of(last),
        }
    }
}

/// What the Subject did give the Organization, recorded between two events.
fn given(facts: &Facts, after: i64, before: i64) -> String {
    let mut given = facts.sent(&[DraftKind::DetailsReply, DraftKind::IdCopyReply]);
    given.retain(|event| after < event.id && event.id < before);
    given.sort_by_key(|event| event.id);
    let sentence = |event: &&Event| {
        let day = facts.day(event.occurred_on);
        match (sent_kind(event) == Some(DraftKind::DetailsReply), facts.de) {
            (true, true) => format!(" Am {day} habe ich die verlangten Angaben geschickt."),
            (true, false) => format!(" On {day} I sent the details asked for."),
            (false, true) => format!(" Am {day} habe ich einen Identitätsnachweis geschickt."),
            (false, false) => format!(" On {day} I sent proof of my identity."),
        }
    };
    given.iter().map(sentence).collect()
}

fn id_demand(facts: &Facts) -> String {
    let (law, org, request, sent) =
        (facts.law, facts.organization(), request_words(facts), facts.day_of(facts.request));
    let IdDemand { first, given_before, pushback, given_after, again } = IdDemand::of(facts);
    if facts.de {
        format!(
            "Am {sent} habe ich bei {org} ein {request} gestellt. Am {first} verlangte {org} einen Identitätsnachweis \
             oder weitere Angaben.{given_before} Am {pushback} habe ich erklärt, warum ich keine Ausweiskopie \
             schicken möchte, und andere Wege angeboten, meine Identität zu bestätigen.{given_after} Am {again} hat \
             {org} die Forderung wiederholt. Nach Art. 12 Abs. 6 {law} darf der Verantwortliche zusätzliche \
             Informationen nur bei begründeten Zweifeln an der Identität verlangen, und nur soweit sie zur \
             Bestätigung nötig sind. Die Forderung geht darüber hinaus und verhindert die Beantwortung meiner Anfrage."
        )
    } else {
        format!(
            "I made an {request} to {org} on {sent}. On {first} it asked for proof of identity or further \
             details.{given_before} On {pushback} I explained why I would rather not send a copy of an identity \
             document, and offered other ways to confirm my identity.{given_after} On {again} it repeated the demand. \
             Under Article 12(6) {law} it may ask for additional information only where it has reasonable doubts \
             about my identity, and only as far as needed to confirm it. I believe the demand goes beyond that and \
             keeps my request from being answered."
        )
    }
}

fn relisted(facts: &Facts) -> String {
    let (law, org, sent) = (facts.law, facts.organization(), facts.day_of(facts.request));
    let (removed, found) = (facts.day_of(facts.suppression()), facts.day_of(facts.latest(EventKind::ListingFound)));
    if facts.de {
        format!(
            "Am {removed} bestätigte {org}, meine personenbezogenen Daten gelöscht zu haben und einen minimalen \
             Sperrvermerk zu führen, damit meine Daten nicht erneut erhoben und veröffentlicht werden. Auf mein neues \
             Auskunftsersuchen vom {sent} zeigte {org} am {found}, dass es meine Daten wieder verarbeitet. Ich gehe \
             davon aus, dass meine Daten trotz der bestätigten Löschung (Art. 17 {law}) erneut verarbeitet werden."
        )
    } else {
        format!(
            "On {removed} {org} confirmed that it had erased my personal data and that it keeps a minimal suppression \
             record so that it does not collect and list my data again. In answer to my new access request of {sent}, \
             it showed on {found} that it holds my data again. I believe it processes my data again despite the \
             erasure it confirmed (Article 17 {law})."
        )
    }
}

/// Overdue after a reminder.
fn missed_deadline(facts: &Facts) -> String {
    let (law, org, request, sent) =
        (facts.law, facts.organization(), request_words(facts), facts.day_of(facts.request));
    let due = due_words(facts);
    let reminder = facts.sent(&[DraftKind::Reminder]).last().copied().map(|event| {
        let (day, until) = (facts.day(event.occurred_on), facts.day(reminder_ends(event.occurred_on)));
        (day, until, facts.replied_since(event))
    });
    let access = facts.request_kind() == Request::Access;
    if facts.de {
        let rule = format!("Art. 12 Abs. 3 {law}");
        let right = if access { "Auskunft (Art. 15" } else { "Löschung (Art. 17" };
        let reminder = match reminder {
            Some((day, until, true)) => {
                format!(" Auch meine Erinnerung vom {day}, mit Frist bis {until}, hat daran nichts geändert.")
            }
            Some((day, until, false)) => {
                format!(" Auf meine Erinnerung vom {day}, mit Frist bis {until}, kam ebenfalls keine Antwort.")
            }
            None => String::new(),
        };
        format!(
            "Am {sent} habe ich bei {org} ein {request} gestellt. Die Antwort war innerhalb eines Monats fällig \
             ({rule}){due} Eine Antwort in der Sache habe ich nicht erhalten.{reminder} Das verletzt mein Recht auf \
             {right} {law}) und {rule}."
        )
    } else {
        let uk = law == "UK GDPR";
        let rule = if uk { "Articles 12(3) and 12A UK GDPR".to_owned() } else { format!("Article 12(3) {law}") };
        let right = if access { "my right of access (Article 15" } else { "my right to erasure (Article 17" };
        let wrote = facts.replies().next().is_some();
        let silence = if wrote { "It wrote to me, but it has not" } else { "It has not" };
        let reminder = match reminder {
            Some((day, until, true)) => format!(" My reminder of {day}, giving it until {until}, did not change that."),
            Some((day, until, false)) => {
                format!(" I sent a reminder on {day}, giving it until {until}, and it has not answered that either.")
            }
            None => String::new(),
        };
        format!(
            "I made an {request} to {org} on {sent}. It had to answer within one month ({rule}){due} {silence} \
             answered my request.{reminder} This infringes {right} {law}) and {rule}."
        )
    }
}

/// The end of the sentence "it had to answer within one month": the date, and why it is later.
fn due_words(facts: &Facts) -> String {
    let Some((deadline, due)) = facts.file.deadline.as_ref().and_then(|d| Some((d, facts.day(d.due_date?)))) else {
        return ".".to_owned();
    };
    let mut asked: HashSet<Date> = HashSet::new();
    asked.extend(facts.all(EventKind::IdOrDetailsAsked).iter().map(|event| event.occurred_on));
    asked.extend(facts.all(EventKind::ClarificationAsked).iter().map(|event| event.occurred_on));
    let replied = facts.current.iter().filter(|event| sent_kind(event).is_some_and(DraftKind::is_answer));
    asked.extend(replied.map(|event| event.occurred_on));
    // Only questions that did move the date: under EU rules one asked after the deadline does not.
    let moved = deadline.steps.iter().skip(1).any(|step| step.moves_deadline && asked.contains(&step.on));
    match (facts.de, deadline.extended, moved) {
        (true, false, false) => format!(", also bis {due}."),
        (true, true, true) => {
            format!(". Mit der angekündigten Verlängerung und nach den Rückfragen endete die Frist am {due}.")
        }
        (true, true, false) => {
            format!(". Mit der angekündigten Verlängerung um zwei Monate endete die Frist am {due}.")
        }
        (true, false, true) => format!(". Nach den Rückfragen endete die Frist am {due}."),
        (false, false, false) => format!(", by {due}."),
        (false, true, true) => {
            format!(". With the extension it announced and its questions to me, the period ended on {due}.")
        }
        (false, true, false) => {
            format!(". With the extension of two months it announced, the period ended on {due}.")
        }
        (false, false, true) => format!(". With its questions to me, the period ended on {due}."),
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
    for event in facts.current {
        let [german, english] = match sent_kind(event) {
            Some(DraftKind::Reminder) => ["eine Erinnerung", "a reminder"],
            Some(DraftKind::IdPushback) => [
                "meine Antwort auf die Forderung nach einem Identitätsnachweis",
                "my reply to its demand for proof of identity",
            ],
            Some(DraftKind::DetailsReply) => ["meine Antwort auf die Rückfragen", "my reply to its questions"],
            Some(DraftKind::IdCopyReply) => ["mein Identitätsnachweis", "my proof of identity"],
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
    let (replied, attached) = (facts.replies().next().is_some(), !facts.file.files.is_empty());
    if de {
        let replies = match (replied, attached) {
            (false, _) => "Es kam keine Antwort.",
            (true, false) => "Die Antworten sind oben aufgeführt.",
            (true, true) => "Die Antworten sind oben aufgeführt und beigefügt.",
        };
        return format!("Ich habe mich vor dieser Beschwerde an {org} gewandt: {listed}. {replies}");
    }
    let answered = facts.uk_answered.map_or(String::new(), |event| {
        format!(" It answered the section 164A complaint on {}.", facts.day(event.occurred_on))
    });
    let replies = match (replied, attached) {
        (false, _) if facts.uk_answered.is_some() => "",
        (false, _) => " It has not replied.",
        (true, false) => " Its replies are listed above.",
        (true, true) => " Its replies are listed above and attached.",
    };
    format!("I contacted {org} before this complaint: {listed}.{answered}{replies}")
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
        (word("Land", "Country"), letters::countries(organization).join(", ")),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .map(|(label, value)| format!("{label}: {value}"))
    .collect()
}
