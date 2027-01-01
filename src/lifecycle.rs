// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The rules of a Case: its states, and which step leads where. Pure: no database, no clock.
//!
//! Spec section 4, decided on https://github.com/Hjiaky/Unlist/issues/4. Dates live elsewhere:
//! `deadlines` works out when an answer is due, and the services turn "the deadline has passed"
//! into `Action::MarkOverdue` and "the re-check date has come" into `Action::RecheckDue`.
//!
//! - Ask, then delete: a Case starts with an Access Request. A Removal Request follows only once a
//!   Listing is known, or after a refused Access Request, unless the Case was set to ask for removal
//!   directly.
//! - Every email is a draft that waits for approval. Approving either sends it or hands it over to
//!   the Subject, who marks it sent. Only then does the clock start.
//! - Gentle first: overdue leads to a reminder, and only after a reminder to a Complaint draft. An ID
//!   demand is pushed back on once per request; only if the Organization insists may a Complaint be
//!   drafted. A refusal, or a Listing that returned although a Suppression Record was confirmed, may
//!   go straight to one.
//! - Late answers still move a Case on, also after a Complaint. An answer is taken while a follow-up
//!   waits for approval or to be sent, which is then discarded: a reminder that Unlist prepared on its
//!   own must not block a late answer.
//! - Mail is often imported long after it came. So an ID demand, a clarification, an extension or a
//!   bounce is also taken once the Case is overdue; `deadlines` decides what it does to the clock.
//! - After a bounced request the clock never started. When a follow-up bounces, the request itself did
//!   arrive: its clock is kept, and the follow-up is prepared again.
//! - A clarification ("please specify which data") pauses the clock like an ID demand, but only an
//!   Access Request's. It is answered without ID: the request covers all data.
//! - If the Subject sends ID anyway, they attach it from their own device. Unlist never stores it.
//! - After "nothing held" Brokers rest until a re-check and others close; after "removed" every
//!   Organization rests. "Removed" also answers an Access Request: some erase instead of sending a copy.
//! - Reopening a Case that a decision closed takes it back to where that decision was made, so an
//!   answer to a request that already went out can still be recorded.

use crate::{
    i18n::{Text, tr},
    text_enum,
};

const BROKER_RECHECK_DAYS: i64 = 90;
pub const OTHER_RECHECK_DAYS: i64 = 365;

text_enum!(
    /// Where a Case stands.
    State {
        Found = "found",
        AwaitingApproval = "awaiting_approval",
        HandedOver = "handed_over",
        Waiting = "waiting",
        Paused = "paused",
        Overdue = "overdue",
        Undeliverable = "undeliverable",
        ListingFound = "listing_found",
        Refused = "refused",
        ComplaintDraft = "complaint_draft",
        ComplaintLodged = "complaint_lodged",
        Resting = "resting",
        Closed = "closed",
    }
);

impl State {
    /// The label in English, as a Case's history stores it.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Found => "Found",
            Self::AwaitingApproval => "Draft awaiting approval",
            Self::HandedOver => "Approved, not sent yet",
            Self::Waiting => "Waiting",
            Self::Paused => "Paused",
            Self::Overdue => "Overdue",
            Self::Undeliverable => "Undeliverable",
            Self::ListingFound => "Listing found",
            Self::Refused => "Refused or partly done",
            Self::ComplaintDraft => "Complaint draft",
            Self::ComplaintLodged => "Complaint lodged",
            Self::Resting => "Resting",
            Self::Closed => "Closed",
        }
    }

    pub fn label(self) -> String {
        tr(self.label_en())
    }

    /// What the state means, in a sentence.
    pub fn text(self) -> String {
        tr(match self {
            Self::Found => "No request is running.",
            Self::AwaitingApproval => "A draft is ready and waits for approval.",
            Self::HandedOver => "Nothing has left yet. Send it by hand, then mark it sent.",
            Self::Waiting => "Sent. Waiting for the Organization's answer.",
            Self::Paused => "The Organization asked something back and waits for the answer.",
            Self::Overdue => "No answer by the deadline.",
            Self::Undeliverable => "The email bounced. The contact needs fixing.",
            Self::ListingFound => "A Listing was found. The Subject decides: remove or keep.",
            Self::Refused => "The Organization refused, or did only part. The Subject decides what next.",
            Self::ComplaintDraft => "A Complaint draft is ready. The Subject lodges it themselves.",
            Self::ComplaintLodged => "A Complaint was lodged with the Supervisory Authority.",
            Self::Resting => "Done for now. Resting until the re-check.",
            Self::Closed => "Closed.",
        })
    }

    /// Who acts next and what they do, with the names to use for the Operator and the Subject.
    pub fn next_actor(self, operator: &str, subject: &str) -> String {
        let (who, what) = match self {
            Self::Found => (operator, "prepare the request, or stop"),
            Self::AwaitingApproval => (operator, "approve or discard"),
            Self::HandedOver => (subject, "send it, then mark it sent"),
            Self::Paused => (subject, "answer, or push back"),
            Self::Overdue => (operator, "a reminder first, then a Complaint draft"),
            Self::Undeliverable => (operator, "fix the contact"),
            Self::ListingFound => (subject, "remove or keep, or ask for what is missing"),
            Self::Refused => (subject, "accept, ask again, or draft a Complaint"),
            Self::ComplaintDraft => (subject, "lodge the Complaint"),
            // Neither of them acts.
            Self::Waiting => return tr("The Organization"),
            Self::ComplaintLodged => return tr("The Supervisory Authority, outside Unlist"),
            Self::Resting => return tr("Nobody, until the re-check date"),
            Self::Closed => return tr("Nobody (it can be reopened)"),
        };
        format!("{who} ({})", tr(what))
    }

    /// Whether the Organization's clock matters: a request is out and not answered.
    pub fn has_clock(self) -> bool {
        matches!(self, Self::Waiting | Self::Paused | Self::Overdue)
    }
}

text_enum!(Request {
    Access = "access",
    Removal = "removal",
});

impl Request {
    /// The draft that makes this request.
    pub const fn draft(self) -> DraftKind {
        match self {
            Self::Access => DraftKind::AccessRequest,
            Self::Removal => DraftKind::RemovalRequest,
        }
    }
}

text_enum!(
    /// What a draft is. The words are also the names of the letter templates.
    DraftKind {
        AccessRequest = "access_request",
        RemovalRequest = "removal_request",
        Reminder = "reminder",
        DetailsReply = "details_reply",
        IdPushback = "id_pushback",
        IdCopyReply = "id_copy_reply",
        Reconsider = "reconsider",
    }
);

impl DraftKind {
    /// The name in English, as a Case's history stores it.
    pub const fn name_en(self) -> &'static str {
        match self {
            Self::AccessRequest => "Access Request",
            Self::RemovalRequest => "Removal Request",
            Self::Reminder => "Reminder",
            Self::DetailsReply => "Reply with the details asked for",
            Self::IdPushback => "Reply pushing back on the ID demand",
            Self::IdCopyReply => "Reply the Subject sends with their ID attached",
            Self::Reconsider => "Reply asking the Organization to reconsider or complete its answer",
        }
    }

    pub fn name(self) -> String {
        tr(self.name_en())
    }

    /// The request this draft makes; `None` for a follow-up.
    pub const fn request(self) -> Option<Request> {
        match self {
            Self::AccessRequest => Some(Request::Access),
            Self::RemovalRequest => Some(Request::Removal),
            _ => None,
        }
    }

    /// Whether it answers an ID, details or clarification demand: sending it lets the clock run again.
    pub const fn is_answer(self) -> bool {
        matches!(self, Self::DetailsReply | Self::IdPushback | Self::IdCopyReply)
    }
}

text_enum!(
    /// One step of a Case. The words come from forms, and name the answers in its history.
    Action {
        PrepareRequest = "prepare_request",
        RequestRemoval = "request_removal",
        KeepListing = "keep_listing",
        Approve = "approve",
        MarkSent = "mark_sent",
        Discard = "discard",
        // The Organization answers
        NothingHeld = "nothing_held",
        ListingFound = "listing_found",
        Removed = "removed",
        Refused = "refused",
        IdOrDetailsAsked = "id_or_details_asked",
        ClarificationAsked = "clarification_asked",
        ExtensionAnnounced = "extension_announced",
        Bounce = "bounce",
        // Follow-ups
        SendDetails = "send_details",
        PushBack = "push_back",
        SendId = "send_id",
        FixContact = "fix_contact",
        MarkOverdue = "mark_overdue",
        SendReminder = "send_reminder",
        DraftComplaint = "draft_complaint",
        ComplaintLodged = "complaint_lodged",
        AcceptRefusal = "accept_refusal",
        AskReconsider = "ask_reconsider",
        Stop = "stop",
        Reopen = "reopen",
        RecheckDue = "recheck_due",
    }
);

impl Action {
    /// What can be recorded about the last email: an answer, or that it bounced.
    pub const OUTCOMES: [Self; 8] = [
        Self::NothingHeld,
        Self::ListingFound,
        Self::Removed,
        Self::Refused,
        Self::IdOrDetailsAsked,
        Self::ClarificationAsked,
        Self::ExtensionAnnounced,
        Self::Bounce,
    ];

    /// The label in English; for an outcome, what the Organization did.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::NothingHeld => "\"We hold nothing\"",
            Self::ListingFound => "Sent the data it holds (a Listing exists)",
            Self::Removed => "Confirmed removal",
            Self::Refused => "Refused, or did only part",
            Self::IdOrDetailsAsked => "Asked for ID or more details",
            Self::ClarificationAsked => "Asked which data the Access Request is about (clarification)",
            Self::ExtensionAnnounced => "Announced an extension",
            Self::Bounce => "The email bounced",
            Self::PrepareRequest => "Prepare the request",
            Self::RequestRemoval => "Ask for removal",
            Self::KeepListing => "Keep the Listing",
            Self::SendDetails => "Send the details asked for",
            Self::PushBack => "Push back on the ID demand",
            Self::SendId => "The Subject sends ID anyway",
            Self::FixContact => "Contact fixed: prepare the email again",
            Self::SendReminder => "Prepare a reminder",
            Self::DraftComplaint => "Draft a Complaint",
            Self::ComplaintLodged => "Mark the Complaint as lodged",
            Self::AcceptRefusal => "Accept the refusal",
            Self::AskReconsider => "Ask the Organization to reconsider or complete its answer",
            Self::Stop => "Stop pursuing this Organization",
            Self::Reopen => "Reopen the Case",
            // Not shown: Unlist takes these steps, or the page has its own words for them.
            Self::Approve | Self::MarkSent | Self::Discard | Self::MarkOverdue | Self::RecheckDue => self.as_str(),
        }
    }

    pub fn label(self) -> String {
        tr(self.label_en())
    }
}

/// What the Organization asked back. The clock waits for the answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Question {
    IdOrDetails,
    Clarification,
}

/// A draft that waits for approval, or for the Subject to send it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pending {
    pub kind: DraftKind,
    /// The state the Case goes back to when the draft is discarded.
    pub back: State,
}

/// Everything the rules look at.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CaseState {
    pub state: State,
    pub request: Option<Request>,
    pub draft: Option<Pending>,
    /// Reminders that arrived since the current request was sent.
    pub reminders: u32,
    pub broker: bool,
    pub direct_removal: bool,
    /// Days until the re-check after "nothing held"; `None` closes the Case instead.
    pub recheck_after_nothing: Option<i64>,
    /// Days until the re-check after "removed" or an accepted partial removal; `None` closes.
    pub recheck_after_removed: Option<i64>,
    /// How the Case ended, in English (shown with `tr`); empty while it runs.
    pub result: String,
    /// A Suppression Record was confirmed earlier in this Case, so a Listing found now has returned.
    pub suppression_record: bool,
    /// For a paused Case; `None` if unknown.
    pub asked: Option<Question>,
    /// An ID pushback was sent for the current request.
    pub pushed_back: bool,
    /// What was sent last: after a bounce, this is what did not arrive.
    pub last_sent: Option<DraftKind>,
    /// For a Case closed by a decision (stopped, kept, accepted): where to go back to when reopened.
    pub stopped_in: Option<State>,
    /// The request that was in flight when the Case was closed.
    pub stopped_request: Option<Request>,
}

/// What some steps need to know besides the Case.
#[derive(Clone, Copy, Default, Debug)]
pub struct Given<'a> {
    /// Approve: Unlist sends the draft now, so it is not handed over to the Subject.
    pub live: bool,
    /// MarkSent: Unlist sent the draft, not the Subject.
    pub sent: bool,
    /// Removed: the Broker confirmed a Suppression Record.
    pub suppression_confirmed: bool,
    /// Stop: why the Case was stopped, kept as its result.
    pub reason: &'a str,
}

/// A step that is allowed: the Case after it, what to write into its history, and what else to do.
#[derive(Clone, PartialEq, Debug)]
pub struct Transition {
    pub case: CaseState,
    pub messages: Vec<Text>,
    pub new_draft: Option<DraftKind>,
    /// The pending draft to drop.
    pub discarded_draft: Option<DraftKind>,
    pub recheck_in_days: Option<i64>,
}

/// Days until the re-check after (nothing held, removed); `None` means close instead.
///
/// Spec section 8: Brokers 90 days after either; others 365 days after "removed" and none after
/// "nothing held". The Organization's own default replaces both; a Case's (days, or `close` for
/// never, or empty) beats it.
pub fn recheck_intervals(
    broker: bool,
    organization_default: Option<i64>,
    case_override: &str,
) -> (Option<i64>, Option<i64>) {
    if case_override == "close" {
        return (None, None);
    }
    let chosen = case_override.parse().ok().or(organization_default.filter(|days| *days != 0));
    match chosen {
        Some(days) => (Some(days), Some(days)),
        None if broker => (Some(BROKER_RECHECK_DAYS), Some(BROKER_RECHECK_DAYS)),
        None => (None, Some(OTHER_RECHECK_DAYS)),
    }
}

/// The steps among `actions` that are allowed now, in the given order.
pub fn allowed(case: &CaseState, actions: &[Action]) -> Vec<Action> {
    actions.iter().copied().filter(|action| transition(case, *action, Given::default()).is_ok()).collect()
}

/// Take one step. If it is not allowed, the error says why, for the reader.
pub fn transition(case: &CaseState, action: Action, given: Given) -> Result<Transition, String> {
    let mut next = Transition {
        case: case.clone(),
        messages: Vec::new(),
        new_draft: None,
        discarded_draft: None,
        recheck_in_days: None,
    };
    match action {
        // Requests, and the Subject's choice after an answer
        Action::PrepareRequest => {
            need(case.state == State::Found, tr("A request is only prepared for a Case where nothing is in flight."))?;
            if case.direct_removal {
                next.prepare(DraftKind::RemovalRequest);
                next.say("Unlist prepared a Removal Request directly, as chosen for this Case. It waits for approval.");
            } else {
                next.prepare(DraftKind::AccessRequest);
                next.say("Unlist prepared an Access Request. It waits for approval.");
            }
        }
        Action::RequestRemoval => {
            let access_refused = case.state == State::Refused && case.request == Some(Request::Access);
            need(
                case.state == State::ListingFound || access_refused,
                tr(
                    "Ask, then delete: a Removal Request is only sent after the Organization answered an Access Request.",
                ),
            )?;
            next.prepare(DraftKind::RemovalRequest);
            next.say(if case.broker {
                "The Subject chose removal. Unlist prepared a Removal Request that also asks the Broker to keep a \
                 minimal Suppression Record, so the Subject is not listed again."
            } else {
                "The Subject chose removal. Unlist prepared a Removal Request."
            });
        }
        Action::AskReconsider => {
            need(
                matches!(case.state, State::Refused | State::ListingFound),
                tr("There is no refusal or incomplete answer to reply to."),
            )?;
            next.prepare(DraftKind::Reconsider);
            next.say(if case.request == Some(Request::Access) {
                "Unlist prepared a reply asking the Organization to complete its answer."
            } else {
                "Unlist prepared a reply asking the Organization to reconsider."
            });
        }
        Action::KeepListing => {
            need(case.state == State::ListingFound, tr("There is no Listing to decide about right now."))?;
            next.close("Kept by choice (the Subject still wants this Organization to hold the data)", case.state);
            next.say("The Subject chose to keep the Listing. Case closed, no re-check.");
        }
        Action::AcceptRefusal => {
            need(case.state == State::Refused, tr("There is no refusal to accept."))?;
            if case.request == Some(Request::Removal) {
                next.say("The Subject accepted the outcome.");
                next.rest("Partly removed or refused (accepted)", case.recheck_after_removed);
            } else {
                next.close("Access refused (accepted)", case.state);
                next.say("The Subject accepted the refusal. Case closed.");
            }
        }

        // A draft on its way
        Action::Approve => {
            need(case.state == State::AwaitingApproval, tr("Nothing is waiting for approval."))?;
            next.case.state = State::HandedOver;
            next.say(if given.live {
                "Approved. Unlist sends it from the Subject's mailbox."
            } else {
                "Approved. Unlist handed the email to the Subject to send from their own mail app."
            });
        }
        Action::MarkSent => {
            let Some(draft) = case.draft.filter(|_| case.state == State::HandedOver) else {
                return Err(tr("No email is waiting to be sent by hand."));
            };
            next.say(if given.sent { "Unlist sent it." } else { "The Subject sent it and marked it as sent." });
            next.deliver(draft.kind);
        }
        Action::Discard => {
            let waits = matches!(case.state, State::AwaitingApproval | State::HandedOver);
            let Some(draft) = case.draft.filter(|_| waits) else {
                return Err(tr("There is no draft to discard."));
            };
            next.say_draft("Draft discarded ({draft}).", draft.kind);
            next.discarded_draft = Some(draft.kind);
            next.case.state = draft.back;
            next.case.draft = None;
        }

        // The Organization answers
        Action::NothingHeld => {
            next.answered(LATE_OK, tr(NOT_OPEN))?;
            next.say("The Organization answered: it holds nothing about the Subject.");
            next.rest("Nothing held", case.recheck_after_nothing);
        }
        Action::ListingFound => {
            next.answered(LATE_OK, tr(NOT_OPEN))?;
            need(
                case.request == Some(Request::Access),
                tr("A copy of the data answers an Access Request, and none is open."),
            )?;
            next.case.state = State::ListingFound;
            next.say("The Organization sent the data it holds. A Listing exists. The Subject decides what to do.");
        }
        Action::Removed => {
            next.answered(LATE_OK, tr(NOT_OPEN))?;
            next.removed(given.suppression_confirmed);
        }
        Action::Refused => {
            next.answered(LATE_OK, tr(NOT_OPEN))?;
            next.case.state = State::Refused;
            next.say("The Organization refused, or did only part.");
        }
        Action::IdOrDetailsAsked => {
            next.answered(ASK_OK, tr("The Organization can only ask for ID or details while a request is open."))?;
            next.case.state = State::Paused;
            next.case.asked = Some(Question::IdOrDetails);
            next.say(if case.pushed_back {
                "The Organization asked again after the pushback. The clock is paused. The Subject chooses: send ID, \
                 or draft a Complaint."
            } else {
                "The Organization asked for ID or more details. The clock is paused until the Subject answers."
            });
        }
        Action::ClarificationAsked => {
            next.answered(ASK_OK, tr("The Organization can only ask for clarification while a request is open."))?;
            need(
                case.request == Some(Request::Access),
                tr(
                    "A clarification of which data is meant only applies to an Access Request. Record a question about \
                    a Removal Request as asking for ID or details.",
                ),
            )?;
            next.case.state = State::Paused;
            next.case.asked = Some(Question::Clarification);
            next.say(
                "The Organization asked which data the Access Request is about. The clock is paused until the Subject \
                 answers.",
            );
        }
        Action::ExtensionAnnounced => {
            let open_in = next.answered(ASK_OK, tr("An extension notice only matters while a request is open."))?;
            // A question stays open, whatever else is announced.
            next.case.state = if open_in == State::Paused { State::Paused } else { State::Waiting };
            next.say("The Organization announced an extension. Whether it counts is worked out in the deadline.");
        }
        Action::Bounce => {
            next.answered(BOUNCE_OK, tr("Only a sent email can bounce."))?;
            next.case.state = State::Undeliverable;
            // A reconsider reply starts a new round of its own, like a request.
            match case.last_sent.filter(|kind| kind.request().is_none() && *kind != DraftKind::Reconsider) {
                Some(kind) => next.say_draft(
                    "The email bounced ({draft}). The request itself had arrived, so its deadline stays.",
                    kind,
                ),
                None => {
                    next.say("The email bounced. The clock never started: the Organization did not receive it.");
                }
            }
        }

        // The answer to a question, and a bounced email
        Action::SendDetails => {
            need(case.state == State::Paused, tr("The Organization has not asked for anything."))?;
            next.prepare(DraftKind::DetailsReply);
            next.say(if case.asked == Some(Question::Clarification) {
                "Unlist prepared a reply saying that the request covers all data."
            } else {
                "Unlist prepared a reply with the details asked for."
            });
        }
        Action::PushBack => {
            need(
                case.state == State::Paused && case.asked != Some(Question::Clarification),
                tr("There is no ID demand to push back on."),
            )?;
            need(
                !case.pushed_back,
                tr("Unlist already pushed back once. The Subject chooses: send ID, or draft a Complaint."),
            )?;
            next.prepare(DraftKind::IdPushback);
            next.say("Unlist prepared a reply saying the ID demand goes too far.");
        }
        Action::SendId => {
            need(
                case.state == State::Paused && case.asked != Some(Question::Clarification),
                tr("There is no ID demand to answer."),
            )?;
            next.prepare(DraftKind::IdCopyReply);
            next.say(
                "The Subject decided to send ID. Unlist prepared a reply saying it is attached. The Subject attaches \
                 the document from their own device when sending; Unlist never stores it.",
            );
        }
        Action::FixContact => {
            let bounced = case.last_sent.or(case.request.map(Request::draft));
            let Some(kind) = bounced.filter(|_| case.state == State::Undeliverable) else {
                return Err(tr("No email has bounced."));
            };
            next.prepare(kind);
            next.say_draft("Contact corrected. Unlist prepared the {draft} again.", kind);
        }

        // No answer, or a bad one
        Action::MarkOverdue => {
            need(case.state == State::Waiting, tr("Only a Case waiting for an answer can become overdue."))?;
            next.case.state = State::Overdue;
            next.say("No answer by the deadline plus grace. The Case is overdue.");
        }
        Action::SendReminder => {
            need(
                case.state == State::Overdue,
                tr("A reminder is only for an Organization that has missed its deadline."),
            )?;
            next.prepare(DraftKind::Reminder);
            next.say("Unlist prepared a polite reminder. It waits for approval.");
        }
        Action::DraftComplaint => {
            next.say(complaint_about(case)?);
            next.case.state = State::ComplaintDraft;
        }
        Action::ComplaintLodged => {
            need(case.state == State::ComplaintDraft, tr("There is no Complaint draft."))?;
            next.case.state = State::ComplaintLodged;
            next.say("The Subject lodged the Complaint and marked it as lodged.");
        }

        // Stop, go on, and look again
        Action::Stop => {
            need(case.state != State::Closed, tr("The Case is already closed."))?;
            next.discarded_draft = case.draft.map(|draft| draft.kind);
            let back = case.draft.map_or(case.state, |draft| draft.back);
            let (result, why) =
                if given.reason.is_empty() { ("Stopped by choice", "by choice") } else { (given.reason, given.reason) };
            next.close(result, if back == State::Resting { State::Found } else { back });
            next.messages.push(
                Text::new("The Operator stopped pursuing this Organization ({reason}).").with("reason", Text::new(why)),
            );
        }
        Action::Reopen => {
            need(case.state == State::Closed, tr("Only a closed Case can be reopened."))?;
            let back = next.case.stopped_in.take().unwrap_or(State::Found);
            next.case.state = back;
            next.case.request = next.case.stopped_request.take();
            next.case.result.clear();
            if back == State::Found {
                next.say("Case reopened. Nothing in flight.");
            } else {
                next.messages.push(
                    Text::new("Case reopened where it was stopped: {state}.").with("state", Text::new(back.label_en())),
                );
            }
        }
        Action::RecheckDue => {
            need(case.state == State::Resting, tr("Only a resting Case has a re-check."))?;
            next.prepare(DraftKind::AccessRequest);
            next.say(
                "Re-check due. Unlist prepared a fresh Access Request. It waits for approval like any other email.",
            );
        }
    }
    Ok(next)
}

fn need(allowed: bool, why_not: String) -> Result<(), String> {
    if allowed { Ok(()) } else { Err(why_not) }
}

/// States in which an answer from the Organization is still expected or still welcome.
const LATE_OK: &[State] = &[
    State::Waiting,
    State::Paused,
    State::Overdue,
    State::Undeliverable,
    State::ListingFound,
    State::Refused,
    State::ComplaintDraft,
    State::ComplaintLodged,
];
/// States in which an email can bounce.
const BOUNCE_OK: &[State] = &[State::Waiting, State::Overdue];
/// States in which the Organization can ask something back, also once more, or announce an extension.
const ASK_OK: &[State] = &[State::Waiting, State::Overdue, State::Paused];
const NOT_OPEN: &str = "The Organization has not been asked anything that is still open.";

/// What a Complaint may be about now; or why it is too early for one.
fn complaint_about(case: &CaseState) -> Result<&'static str, String> {
    match case.state {
        State::Refused => Ok("Unlist drafts a Complaint about the refusal. The Subject lodges it; Unlist does not."),
        State::Paused if case.pushed_back && case.asked == Some(Question::IdOrDetails) => {
            Ok("The Organization insists on ID after the pushback. Unlist drafts a Complaint. The Subject lodges it; \
             Unlist does not.")
        }
        State::Paused => Err(tr(
            "Gentle first: push back on the ID demand before drafting a Complaint. A Complaint about an ID demand is \
             only drafted when the Organization insists after the pushback.",
        )),
        State::Overdue if case.reminders > 0 => {
            Ok("Unlist drafts a Complaint about the missed deadline. The Subject lodges it; Unlist does not.")
        }
        State::Overdue => Err(tr("Gentle first: send a reminder before drafting a Complaint.")),
        State::ListingFound if case.suppression_record => Ok(
            "The Broker lists the Subject again although it confirmed a Suppression Record. Unlist drafts a Complaint \
             about it. The Subject lodges it; Unlist does not.",
        ),
        _ => Err(tr(
            "A Complaint is only drafted after a missed deadline plus a reminder, after a refusal, after an ID demand \
             repeated despite a pushback, or when a Broker lists the Subject again despite a Suppression Record.",
        )),
    }
}

/// What the steps do. `self.case` starts as the Case before the step.
impl Transition {
    fn say(&mut self, sentence: &str) {
        self.messages.push(Text::new(sentence));
    }

    fn say_draft(&mut self, sentence: &str, kind: DraftKind) {
        self.messages.push(Text::new(sentence).with("draft", Text::new(kind.name_en())));
    }

    fn prepare(&mut self, kind: DraftKind) {
        self.case.draft = Some(Pending { kind, back: self.case.state });
        self.case.state = State::AwaitingApproval;
        self.new_draft = Some(kind);
    }

    /// An answer came. It is judged against the state the Case is in, or while a draft is pending
    /// against the state that was prepared in, which is returned; the draft is then dropped.
    fn answered(&mut self, open_in: &[State], why_not: String) -> Result<State, String> {
        let waits = matches!(self.case.state, State::AwaitingApproval | State::HandedOver);
        let pending = self.case.draft.filter(|_| waits);
        let state = pending.map_or(self.case.state, |draft| draft.back);
        need(open_in.contains(&state), why_not)?;
        if let Some(draft) = pending {
            self.discarded_draft = Some(draft.kind);
            self.case.draft = None;
            self.say_draft("The pending draft ({draft}) was discarded because the Organization answered.", draft.kind);
        }
        Ok(state)
    }

    fn removed(&mut self, suppression_confirmed: bool) {
        if self.case.request == Some(Request::Access) {
            self.say("The Organization erased the data instead of sending a copy.");
        }
        let result = if !self.case.broker {
            self.say("The Organization confirmed the removal.");
            "Removed"
        } else if suppression_confirmed {
            self.say(
                "The Broker confirmed the removal and that it keeps a minimal Suppression Record, so it will not list \
                 the Subject again.",
            );
            "Removed, Suppression Record confirmed"
        } else {
            self.say(
                "The Broker confirmed the removal but said nothing about a Suppression Record. It may list the Subject \
                 again; the re-check will show it.",
            );
            "Removed, no Suppression Record confirmed"
        };
        self.rest(result, self.case.recheck_after_removed);
    }

    /// Done: rest until the re-check, or close without one.
    fn rest(&mut self, result: &str, days: Option<i64>) {
        self.case.result = result.to_owned();
        self.case.request = None;
        self.case.draft = None;
        self.recheck_in_days = days;
        self.case.state = if days.is_some() { State::Resting } else { State::Closed };
        self.messages.push(match days {
            None => Text::new("Case closed. No re-check is planned."),
            Some(1) => Text::new("Done for now. Re-check in 1 day."),
            Some(days) => Text::new("Done for now. Re-check in {days} days.").with("days", days),
        });
    }

    /// Closed by a decision, not by an answer: reopening goes `back`.
    fn close(&mut self, result: &str, back: State) {
        self.case.state = State::Closed;
        self.case.result = result.to_owned();
        self.case.stopped_in = Some(back);
        self.case.stopped_request = self.case.request.take();
        self.case.draft = None;
    }

    fn deliver(&mut self, kind: DraftKind) {
        self.case.draft = None;
        self.case.state = State::Waiting;
        self.case.last_sent = Some(kind);
        if let Some(request) = kind.request() {
            self.case.request = Some(request);
            self.case.reminders = 0;
            self.case.result.clear();
            self.case.pushed_back = false;
            self.case.asked = None;
        } else if kind == DraftKind::Reminder {
            self.case.reminders += 1;
        } else if kind.is_answer() {
            self.case.asked = None;
            self.case.pushed_back |= kind == DraftKind::IdPushback;
            self.say("The clock runs again.");
        }
        self.say_draft("{draft} sent.", kind);
    }
}
