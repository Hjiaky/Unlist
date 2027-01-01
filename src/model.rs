// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The rows of the database, one struct per table, with the columns as they are.

use jiff::{Timestamp, civil::Date};
use rusqlite::{Connection as Db, OptionalExtension, Params, Row};
use serde_json::Value;

use crate::{
    lifecycle::{DraftKind, State},
    text_enum,
};

text_enum!(DraftStatus {
    AwaitingApproval = "awaiting_approval",
    /// Approved, and being sent by Unlist; or that was interrupted.
    Approved = "approved",
    /// Approved; the Subject sends it.
    HandedOver = "handed_over",
    Sent = "sent",
    Discarded = "discarded",
});

text_enum!(Channel {
    Email = "email",
    Letter = "letter",
    Webform = "webform",
});

impl DraftStatus {
    /// Still to be decided, or to leave. A Case has at most one such draft.
    pub fn is_pending(self) -> bool {
        matches!(self, Self::AwaitingApproval | Self::Approved | Self::HandedOver)
    }
}

/// A row that can be read from its table.
pub trait Record: Sized {
    const TABLE: &'static str;
    fn read(row: &Row) -> rusqlite::Result<Self>;

    /// Every row that fits, such as `"WHERE case_id = ?1 ORDER BY id"`.
    fn all(db: &Db, which: &str, values: impl Params) -> rusqlite::Result<Vec<Self>> {
        db.prepare_cached(&format!("SELECT * FROM {} {which}", Self::TABLE))?.query_map(values, Self::read)?.collect()
    }

    fn first(db: &Db, which: &str, values: impl Params) -> rusqlite::Result<Option<Self>> {
        let query = format!("SELECT * FROM {} {which} LIMIT 1", Self::TABLE);
        db.prepare_cached(&query)?.query_row(values, Self::read).optional()
    }

    /// The row with this number; `QueryReturnedNoRows` if it is gone.
    fn get(db: &Db, id: i64) -> rusqlite::Result<Self> {
        Self::first(db, "WHERE id = ?1", [id])?.ok_or(rusqlite::Error::QueryReturnedNoRows)
    }
}

macro_rules! records {
    ($($(#[$about:meta])* $name:ident in $table:literal { $($field:ident: $kind:ty,)+ })+) => {
        $(
            $(#[$about])*
            #[derive(Clone, Debug, PartialEq, serde::Serialize)]
            pub struct $name { $(pub $field: $kind,)+ }

            impl Record for $name {
                const TABLE: &'static str = $table;
                fn read(row: &Row) -> rusqlite::Result<Self> {
                    Ok(Self { $($field: row.get(stringify!($field))?,)+ })
                }
            }
        )+
    };
}

records! {
    /// One breach of the free Have I Been Pwned catalogue. Says nothing about a Subject.
    Breach in "breaches_breach" {
        id: i64,
        name: String,
        title: String,
        domain: String,
        breach_date: Option<Date>,
        added_date: Option<Timestamp>,
        data_classes: Value,
        is_verified: bool,
        is_spam_list: bool,
        is_malware: bool,
        is_fabricated: bool,
        is_sensitive: bool,
        attribution: String,
        description: String,
    }
    /// A stored file of a Case, below the data folder.
    Attachment in "cases_attachment" {
        id: i64,
        original_name: String,
        stored_path: String,
        sha256: String,
        size: i64,
        content_type: String,
        uploaded_at: Timestamp,
        case_id: i64,
        event_id: Option<i64>,
        reply_id: Option<i64>,
    }
    /// Everything between one Subject and one Organization.
    Case in "cases_case" {
        id: i64,
        reference: String,
        state: State,
        request: String,
        result: String,
        direct_removal: bool,
        recheck_override: String,
        recheck_on: Option<Date>,
        due_date: Option<Date>,
        overdue_from: Option<Date>,
        created_at: Timestamp,
        updated_at: Timestamp,
        organization_id: i64,
        subject_id: i64,
    }
    /// One dated thing that happened in a Case.
    Event in "cases_caseevent" {
        id: i64,
        kind: String,
        occurred_on: Date,
        recorded_at: Timestamp,
        details: Value,
        exception_text: String,
        suppression_confirmed: Option<bool>,
        case_id: i64,
    }
    /// A letter: prepared, approved, sent or discarded.
    Draft in "cases_draft" {
        id: i64,
        kind: DraftKind,
        lang: String,
        channel: Channel,
        recipient: String,
        sender: String,
        subject_line: String,
        body: String,
        status: DraftStatus,
        return_state: State,
        created_at: Timestamp,
        approved_at: Option<Timestamp>,
        sent_on: Option<Date>,
        message_id: String,
        case_id: i64,
        jurisdiction: String,
    }
    /// An answer that came in, or a bounce.
    Reply in "cases_reply" {
        id: i64,
        kind: String,
        source: String,
        message_id: String,
        dedup_key: String,
        from_address: String,
        from_name: String,
        sender_domain: String,
        authenticated: bool,
        received_at: Timestamp,
        subject_line: String,
        body: String,
        matched_by: String,
        raw_path: String,
        raw_sha256: String,
        suggested_outcome: String,
        suggestion_source: String,
        suggestion_note: String,
        suggested_exception: String,
        suggested_suppression: Option<bool>,
        suggested_with_reasons: Option<bool>,
        status: String,
        created_at: Timestamp,
        decided_at: Option<Timestamp>,
        case_id: Option<i64>,
        event_id: Option<i64>,
        raw_attachment_id: Option<i64>,
        subject_id: i64,
    }
    /// The optional language model. One row, off by default.
    LlmSettings in "llm_llmsettings" {
        id: i64,
        enabled: bool,
        base_url: String,
        model: String,
        api_key_encrypted: String,
        is_remote: Option<bool>,
        remote_notice_accepted_at: Option<Timestamp>,
        updated_at: Timestamp,
    }
    /// An Organization that mailed a Subject.
    Discovery in "mail_discovery" {
        id: i64,
        first_seen: Option<Timestamp>,
        last_seen: Option<Timestamp>,
        email_count: i64,
        evidence: String,
        strongest_subject: String,
        status: String,
        updated_at: Timestamp,
        organization_id: i64,
        subject_id: i64,
    }
    /// One import or scan of a mailbox.
    ImportRun in "mail_importrun" {
        id: i64,
        source: String,
        filename: String,
        started_at: Timestamp,
        finished_at: Option<Timestamp>,
        total: i64,
        authenticated: i64,
        personal_skipped: i64,
        unauthenticated_skipped: i64,
        spam_skipped: i64,
        duplicates: i64,
        errors: i64,
        failure: String,
        mailbox_id: Option<i64>,
        subject_id: i64,
    }
    /// How Unlist reaches a mailbox over IMAP and SMTP.
    Connection in "mail_mailboxconnection" {
        id: i64,
        imap_host: String,
        imap_port: i64,
        smtp_host: String,
        smtp_port: i64,
        smtp_security: String,
        username: String,
        password_encrypted: String,
        scheduled_rescans: bool,
        folder: String,
        uidvalidity: Option<i64>,
        last_uid: i64,
        last_scan_at: Option<Timestamp>,
        last_attempt_at: Option<Timestamp>,
        last_error: String,
        created_at: Timestamp,
        mailbox_id: i64,
    }
    /// A sender no Organization List knows, or one on a shared domain.
    UnassignedSender in "mail_unassignedsender" {
        id: i64,
        domain: String,
        display_name: String,
        ambiguous: bool,
        email_count: i64,
        first_seen: Option<Timestamp>,
        last_seen: Option<Timestamp>,
        evidence: String,
        strongest_subject: String,
        status: String,
        updated_at: Timestamp,
        organization_id: Option<i64>,
        subject_id: i64,
    }
    /// An Organization, merged from all lists and the local overrides.
    Organization in "organizations_organization" {
        id: i64,
        slug: String,
        name: String,
        runs: Value,
        domains: Value,
        email: String,
        address: String,
        webform: String,
        phone: String,
        web: String,
        preferred_channel: String,
        required_elements: Value,
        needs_id_document: bool,
        request_language: String,
        comments: Value,
        notes: Value,
        relevant_countries: Value,
        supervisory_authority: String,
        categories: Value,
        broker: bool,
        recognises_by: Value,
        recheck_default: Option<i64>,
        last_checked: Option<Date>,
        quality: String,
        sources: Value,
        field_sources: Value,
        conflicts: Value,
        aliases: Value,
        obsolete: bool,
        redirect_to: String,
        listed: bool,
        updated_at: Timestamp,
    }
    /// A list of Organizations; a lower position comes first.
    OrganizationList in "organizations_organizationlist" {
        id: i64,
        name: String,
        url: String,
        position: i64,
        licence: String,
        homepage: String,
        version: String,
        date: Option<Date>,
        last_updated: Option<Timestamp>,
        enabled: bool,
        bundled: bool,
        bundled_file: String,
        notes: Value,
        last_error: String,
    }
    /// The Operator's own value for one field of an Organization.
    LocalOverride in "organizations_localoverride" {
        id: i64,
        organization_slug: String,
        field: String,
        value: Option<Value>,
        note: String,
        created_at: Timestamp,
    }
    /// A changed contact from a list, held until the Operator accepts it.
    PendingContactChange in "organizations_pendingcontactchange" {
        id: i64,
        old: Value,
        new: Value,
        new_sources: Value,
        created_at: Timestamp,
        organization_id: i64,
    }
    /// Where a Complaint goes.
    SupervisoryAuthority in "organizations_supervisoryauthority" {
        id: i64,
        slug: String,
        name: String,
        countries: Value,
        address: String,
        email: String,
        phone: String,
        webform: String,
        web: String,
        complaint_language: String,
        preferred_channel: String,
        sources: Value,
        comments: Value,
    }
    /// What a Subject agreed to, and when.
    Consent in "subjects_consent" {
        id: i64,
        given_by: String,
        given_at: Timestamp,
        scope: String,
        withdrawn_at: Option<Timestamp>,
        subject_id: i64,
    }
    /// Something that helps an Organization find the Subject, such as a customer number.
    Detail in "subjects_identifyingdetail" {
        id: i64,
        kind: String,
        value: String,
        organization_label: String,
        subject_id: i64,
    }
    /// One of a Subject's own addresses.
    Mailbox in "subjects_mailbox" {
        id: i64,
        email: String,
        mode: String,
        subject_id: i64,
    }
    /// A person whose data is to be removed.
    Subject in "subjects_subject" {
        id: i64,
        name: String,
        country: String,
        year_of_birth: Option<i64>,
        parental_responsibility: String,
        created_at: Timestamp,
    }
}
