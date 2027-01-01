// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The rules of a Case: its states, and which step leads where. Pure: no database, no clock.

use crate::text_enum;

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

text_enum!(Request {
    Access = "access",
    Removal = "removal",
});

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
