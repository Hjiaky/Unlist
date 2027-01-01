-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Version 1 of the database. Later versions are added in db.rs, never by editing this file.

CREATE TABLE "breaches_breach" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "name" varchar(200) NOT NULL UNIQUE,
  "title" varchar(300) NOT NULL,
  "domain" varchar(253) NOT NULL,
  "breach_date" date NULL,
  "added_date" datetime NULL,
  "data_classes" text NOT NULL CHECK ((JSON_VALID("data_classes") OR "data_classes" IS NULL)),
  "is_verified" bool NOT NULL,
  "is_spam_list" bool NOT NULL,
  "is_malware" bool NOT NULL,
  "is_fabricated" bool NOT NULL,
  "is_sensitive" bool NOT NULL,
  "attribution" varchar(500) NOT NULL,
  "description" text NOT NULL
);
CREATE TABLE "breaches_breachassignment" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "breach_name" varchar(200) NOT NULL UNIQUE,
  "created_at" datetime NOT NULL,
  "organization_id" bigint NOT NULL REFERENCES "organizations_organization" ("id") DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE "breaches_breachcatalogue" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "source" varchar(500) NOT NULL,
  "fetched_at" datetime NOT NULL,
  "count" integer unsigned NOT NULL CHECK ("count" >= 0),
  "bundled" bool NOT NULL
);
CREATE TABLE "cases_attachment" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "original_name" varchar(255) NOT NULL,
  "stored_path" varchar(500) NOT NULL,
  "sha256" varchar(64) NOT NULL,
  "size" bigint unsigned NOT NULL CHECK ("size" >= 0),
  "content_type" varchar(200) NOT NULL,
  "uploaded_at" datetime NOT NULL,
  "case_id" bigint NOT NULL REFERENCES "cases_case" ("id") DEFERRABLE INITIALLY DEFERRED,
  "event_id" bigint NULL REFERENCES "cases_caseevent" ("id") DEFERRABLE INITIALLY DEFERRED,
  "reply_id" bigint NULL REFERENCES "cases_reply" ("id") DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE "cases_case" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "reference" varchar(12) NOT NULL UNIQUE,
  "state" varchar(20) NOT NULL,
  "request" varchar(10) NOT NULL,
  "result" varchar(200) NOT NULL,
  "direct_removal" bool NOT NULL,
  "recheck_override" varchar(10) NOT NULL,
  "recheck_on" date NULL,
  "due_date" date NULL,
  "overdue_from" date NULL,
  "created_at" datetime NOT NULL,
  "updated_at" datetime NOT NULL,
  "organization_id" bigint NOT NULL REFERENCES "organizations_organization" ("id") DEFERRABLE INITIALLY DEFERRED,
  "subject_id" bigint NOT NULL REFERENCES "subjects_subject" ("id") DEFERRABLE INITIALLY DEFERRED,
  CONSTRAINT "one_case_per_subject_and_organization" UNIQUE ("subject_id", "organization_id")
);
CREATE TABLE "cases_caseevent" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "kind" varchar(30) NOT NULL,
  "occurred_on" date NOT NULL,
  "recorded_at" datetime NOT NULL,
  "details" text NOT NULL CHECK ((JSON_VALID("details") OR "details" IS NULL)),
  "exception_text" text NOT NULL,
  "suppression_confirmed" bool NULL,
  "case_id" bigint NOT NULL REFERENCES "cases_case" ("id") DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE "cases_draft" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "kind" varchar(30) NOT NULL,
  "lang" varchar(10) NOT NULL,
  "channel" varchar(10) NOT NULL,
  "recipient" text NOT NULL,
  "sender" varchar(254) NOT NULL,
  "subject_line" varchar(500) NOT NULL,
  "body" text NOT NULL,
  "status" varchar(20) NOT NULL,
  "return_state" varchar(20) NOT NULL,
  "created_at" datetime NOT NULL,
  "approved_at" datetime NULL,
  "sent_on" date NULL,
  "message_id" varchar(300) NOT NULL,
  "case_id" bigint NOT NULL REFERENCES "cases_case" ("id") DEFERRABLE INITIALLY DEFERRED,
  "jurisdiction" varchar(2) NOT NULL
);
CREATE TABLE "cases_reply" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "kind" varchar(20) NOT NULL,
  "source" varchar(10) NOT NULL,
  "message_id" varchar(500) NOT NULL,
  "dedup_key" varchar(64) NOT NULL,
  "from_address" varchar(320) NOT NULL,
  "from_name" varchar(200) NOT NULL,
  "sender_domain" varchar(253) NOT NULL,
  "authenticated" bool NOT NULL,
  "received_at" datetime NOT NULL,
  "subject_line" varchar(500) NOT NULL,
  "body" text NOT NULL,
  "matched_by" varchar(20) NOT NULL,
  "raw_path" varchar(500) NOT NULL,
  "raw_sha256" varchar(64) NOT NULL,
  "suggested_outcome" varchar(30) NOT NULL,
  "suggestion_source" varchar(10) NOT NULL,
  "suggestion_note" varchar(500) NOT NULL,
  "suggested_exception" text NOT NULL,
  "suggested_suppression" bool NULL,
  "suggested_with_reasons" bool NULL,
  "status" varchar(20) NOT NULL,
  "created_at" datetime NOT NULL,
  "decided_at" datetime NULL,
  "case_id" bigint NULL REFERENCES "cases_case" ("id") DEFERRABLE INITIALLY DEFERRED,
  "event_id" bigint NULL REFERENCES "cases_caseevent" ("id") DEFERRABLE INITIALLY DEFERRED,
  "raw_attachment_id" bigint NULL REFERENCES "cases_attachment" ("id") DEFERRABLE INITIALLY DEFERRED,
  "subject_id" bigint NOT NULL REFERENCES "subjects_subject" ("id") DEFERRABLE INITIALLY DEFERRED,
  CONSTRAINT "one_reply_per_message" UNIQUE ("subject_id", "dedup_key")
);
CREATE TABLE "core_loginfailure" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "address" char(39) NOT NULL,
  "at" datetime NOT NULL
);
CREATE TABLE "llm_llmsettings" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "enabled" bool NOT NULL,
  "base_url" varchar(500) NOT NULL,
  "model" varchar(200) NOT NULL,
  "api_key_encrypted" text NOT NULL,
  "is_remote" bool NULL,
  "remote_notice_accepted_at" datetime NULL,
  "updated_at" datetime NOT NULL
);
CREATE TABLE "mail_discovery" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "first_seen" datetime NULL,
  "last_seen" datetime NULL,
  "email_count" integer unsigned NOT NULL CHECK ("email_count" >= 0),
  "evidence" varchar(20) NOT NULL,
  "strongest_subject" varchar(300) NOT NULL,
  "status" varchar(10) NOT NULL,
  "updated_at" datetime NOT NULL,
  "organization_id" bigint NOT NULL REFERENCES "organizations_organization" ("id") DEFERRABLE INITIALLY DEFERRED,
  "subject_id" bigint NOT NULL REFERENCES "subjects_subject" ("id") DEFERRABLE INITIALLY DEFERRED,
  CONSTRAINT "discovery_unique_per_subject" UNIQUE ("subject_id", "organization_id")
);
CREATE TABLE "mail_importrun" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "source" varchar(10) NOT NULL,
  "filename" varchar(255) NOT NULL,
  "started_at" datetime NOT NULL,
  "finished_at" datetime NULL,
  "total" integer unsigned NOT NULL CHECK ("total" >= 0),
  "authenticated" integer unsigned NOT NULL CHECK ("authenticated" >= 0),
  "personal_skipped" integer unsigned NOT NULL CHECK ("personal_skipped" >= 0),
  "unauthenticated_skipped" integer unsigned NOT NULL CHECK ("unauthenticated_skipped" >= 0),
  "spam_skipped" integer unsigned NOT NULL CHECK ("spam_skipped" >= 0),
  "duplicates" integer unsigned NOT NULL CHECK ("duplicates" >= 0),
  "errors" integer unsigned NOT NULL CHECK ("errors" >= 0),
  "failure" text NOT NULL,
  "mailbox_id" bigint NULL REFERENCES "subjects_mailbox" ("id") DEFERRABLE INITIALLY DEFERRED,
  "subject_id" bigint NOT NULL REFERENCES "subjects_subject" ("id") DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE "mail_mailboxconnection" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "imap_host" varchar(253) NOT NULL,
  "imap_port" integer unsigned NOT NULL CHECK ("imap_port" >= 0),
  "smtp_host" varchar(253) NOT NULL,
  "smtp_port" integer unsigned NOT NULL CHECK ("smtp_port" >= 0),
  "smtp_security" varchar(10) NOT NULL,
  "username" varchar(320) NOT NULL,
  "password_encrypted" text NOT NULL,
  "scheduled_rescans" bool NOT NULL,
  "folder" varchar(500) NOT NULL,
  "uidvalidity" bigint unsigned NULL CHECK ("uidvalidity" >= 0),
  "last_uid" bigint unsigned NOT NULL CHECK ("last_uid" >= 0),
  "last_scan_at" datetime NULL,
  "last_attempt_at" datetime NULL,
  "last_error" text NOT NULL,
  "created_at" datetime NOT NULL,
  "mailbox_id" bigint NOT NULL UNIQUE REFERENCES "subjects_mailbox" ("id") DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE "mail_seenmessage" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "digest" varchar(32) NOT NULL,
  "subject_id" bigint NOT NULL REFERENCES "subjects_subject" ("id") DEFERRABLE INITIALLY DEFERRED,
  CONSTRAINT "seen_message_unique_per_subject" UNIQUE ("subject_id", "digest")
);
CREATE TABLE "mail_unassignedsender" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "domain" varchar(253) NOT NULL,
  "display_name" varchar(200) NOT NULL,
  "ambiguous" bool NOT NULL,
  "email_count" integer unsigned NOT NULL CHECK ("email_count" >= 0),
  "first_seen" datetime NULL,
  "last_seen" datetime NULL,
  "evidence" varchar(20) NOT NULL,
  "strongest_subject" varchar(300) NOT NULL,
  "status" varchar(10) NOT NULL,
  "updated_at" datetime NOT NULL,
  "organization_id" bigint NULL REFERENCES "organizations_organization" ("id") DEFERRABLE INITIALLY DEFERRED,
  "subject_id" bigint NOT NULL REFERENCES "subjects_subject" ("id") DEFERRABLE INITIALLY DEFERRED,
  CONSTRAINT "unassigned_sender_unique_per_subject" UNIQUE ("subject_id", "domain", "display_name")
);
CREATE TABLE "organizations_domain" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "domain" varchar(253) NOT NULL,
  "organization_id" bigint NOT NULL REFERENCES "organizations_organization" ("id") DEFERRABLE INITIALLY DEFERRED,
  "source_id" bigint NULL REFERENCES "organizations_organizationlist" ("id") DEFERRABLE INITIALLY DEFERRED,
  CONSTRAINT "unique_domain_per_list" UNIQUE ("domain", "source_id")
);
CREATE TABLE "organizations_listrecord" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "slug" varchar(200) NOT NULL,
  "data" text NOT NULL CHECK ((JSON_VALID("data") OR "data" IS NULL)),
  "obsolete" bool NOT NULL,
  "organization_list_id" bigint NOT NULL REFERENCES "organizations_organizationlist" ("id") DEFERRABLE INITIALLY DEFERRED,
  CONSTRAINT "unique_record_per_list" UNIQUE ("organization_list_id", "slug")
);
CREATE TABLE "organizations_localoverride" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "organization_slug" varchar(200) NOT NULL,
  "field" varchar(50) NOT NULL,
  "value" text NULL CHECK ((JSON_VALID("value") OR "value" IS NULL)),
  "note" varchar(500) NOT NULL,
  "created_at" datetime NOT NULL,
  CONSTRAINT "unique_override" UNIQUE ("organization_slug", "field")
);
CREATE TABLE "organizations_organization" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "slug" varchar(200) NOT NULL UNIQUE,
  "name" varchar(300) NOT NULL,
  "runs" text NOT NULL CHECK ((JSON_VALID("runs") OR "runs" IS NULL)),
  "domains" text NOT NULL CHECK ((JSON_VALID("domains") OR "domains" IS NULL)),
  "email" varchar(300) NOT NULL,
  "address" text NOT NULL,
  "webform" varchar(1000) NOT NULL,
  "phone" varchar(100) NOT NULL,
  "web" varchar(1000) NOT NULL,
  "preferred_channel" varchar(20) NOT NULL,
  "required_elements" text NOT NULL CHECK ((JSON_VALID("required_elements") OR "required_elements" IS NULL)),
  "needs_id_document" bool NOT NULL,
  "request_language" varchar(10) NOT NULL,
  "comments" text NOT NULL CHECK ((JSON_VALID("comments") OR "comments" IS NULL)),
  "notes" text NOT NULL CHECK ((JSON_VALID("notes") OR "notes" IS NULL)),
  "relevant_countries" text NOT NULL CHECK ((JSON_VALID("relevant_countries") OR "relevant_countries" IS NULL)),
  "supervisory_authority" varchar(100) NOT NULL,
  "categories" text NOT NULL CHECK ((JSON_VALID("categories") OR "categories" IS NULL)),
  "broker" bool NOT NULL,
  "recheck_default" integer unsigned NULL CHECK ("recheck_default" >= 0),
  "last_checked" date NULL,
  "quality" varchar(20) NOT NULL,
  "sources" text NOT NULL CHECK ((JSON_VALID("sources") OR "sources" IS NULL)),
  "field_sources" text NOT NULL CHECK ((JSON_VALID("field_sources") OR "field_sources" IS NULL)),
  "conflicts" text NOT NULL CHECK ((JSON_VALID("conflicts") OR "conflicts" IS NULL)),
  "aliases" text NOT NULL CHECK ((JSON_VALID("aliases") OR "aliases" IS NULL)),
  "obsolete" bool NOT NULL,
  "redirect_to" varchar(200) NOT NULL,
  "listed" bool NOT NULL,
  "updated_at" datetime NOT NULL
);
CREATE TABLE "organizations_organizationlist" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "name" varchar(200) NOT NULL,
  "url" varchar(500) NOT NULL,
  "position" integer unsigned NOT NULL CHECK ("position" >= 0),
  "licence" varchar(100) NOT NULL,
  "homepage" varchar(500) NOT NULL,
  "version" varchar(100) NOT NULL,
  "date" date NULL,
  "last_updated" datetime NULL,
  "enabled" bool NOT NULL,
  "bundled" bool NOT NULL,
  "bundled_file" varchar(100) NOT NULL,
  "notes" text NOT NULL CHECK ((JSON_VALID("notes") OR "notes" IS NULL)),
  "last_error" text NOT NULL
);
CREATE TABLE "organizations_pendingcontactchange" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "old" text NOT NULL CHECK ((JSON_VALID("old") OR "old" IS NULL)),
  "new" text NOT NULL CHECK ((JSON_VALID("new") OR "new" IS NULL)),
  "new_sources" text NOT NULL CHECK ((JSON_VALID("new_sources") OR "new_sources" IS NULL)),
  "created_at" datetime NOT NULL,
  "organization_id" bigint NOT NULL UNIQUE REFERENCES "organizations_organization" ("id") DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE "organizations_supervisoryauthority" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "slug" varchar(100) NOT NULL UNIQUE,
  "name" varchar(300) NOT NULL,
  "countries" text NOT NULL CHECK ((JSON_VALID("countries") OR "countries" IS NULL)),
  "address" text NOT NULL,
  "email" varchar(300) NOT NULL,
  "phone" varchar(100) NOT NULL,
  "webform" varchar(1000) NOT NULL,
  "web" varchar(1000) NOT NULL,
  "complaint_language" varchar(10) NOT NULL,
  "preferred_channel" varchar(20) NOT NULL,
  "sources" text NOT NULL CHECK ((JSON_VALID("sources") OR "sources" IS NULL)),
  "comments" text NOT NULL CHECK ((JSON_VALID("comments") OR "comments" IS NULL))
);
CREATE TABLE "stats_monthlysnapshot" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "month" date NOT NULL,
  "holding" integer unsigned NOT NULL CHECK ("holding" >= 0),
  "removed" integer unsigned NOT NULL CHECK ("removed" >= 0),
  "counts" text NOT NULL CHECK ((JSON_VALID("counts") OR "counts" IS NULL)),
  "updated_at" datetime NOT NULL,
  "subject_id" bigint NULL REFERENCES "subjects_subject" ("id") DEFERRABLE INITIALLY DEFERRED,
  CONSTRAINT "snapshot_unique_per_subject_and_month" UNIQUE ("month", "subject_id")
);
CREATE TABLE "subjects_consent" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "given_by" varchar(10) NOT NULL,
  "given_at" datetime NOT NULL,
  "scope" text NOT NULL,
  "withdrawn_at" datetime NULL,
  "subject_id" bigint NOT NULL REFERENCES "subjects_subject" ("id") DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE "subjects_identifyingdetail" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "kind" varchar(20) NOT NULL,
  "value" varchar(500) NOT NULL,
  "organization_label" varchar(200) NOT NULL,
  "subject_id" bigint NOT NULL REFERENCES "subjects_subject" ("id") DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE "subjects_mailbox" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "email" varchar(254) NOT NULL,
  "mode" varchar(10) NOT NULL,
  "subject_id" bigint NOT NULL REFERENCES "subjects_subject" ("id") DEFERRABLE INITIALLY DEFERRED,
  CONSTRAINT "mailbox_unique_email_per_subject" UNIQUE ("subject_id", "email")
);
CREATE TABLE "subjects_subject" (
  "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  "name" varchar(200) NOT NULL,
  "country" varchar(2) NOT NULL,
  "year_of_birth" smallint unsigned NULL CHECK ("year_of_birth" >= 0),
  "parental_responsibility" varchar(200) NOT NULL,
  "created_at" datetime NOT NULL
);
CREATE INDEX "breaches_breachassignment_organization_id_fb6e0321" ON "breaches_breachassignment" ("organization_id");
CREATE INDEX "cases_attachment_case_id_1cf64b9f" ON "cases_attachment" ("case_id");
CREATE INDEX "cases_attachment_event_id_6c5e52cb" ON "cases_attachment" ("event_id");
CREATE INDEX "cases_attachment_reply_id_7974d137" ON "cases_attachment" ("reply_id");
CREATE INDEX "cases_case_organization_id_cb1292e0" ON "cases_case" ("organization_id");
CREATE INDEX "cases_case_subject_id_072eedb7" ON "cases_case" ("subject_id");
CREATE INDEX "cases_caseevent_case_id_6c6031ac" ON "cases_caseevent" ("case_id");
CREATE INDEX "cases_draft_case_id_2bc2a7d9" ON "cases_draft" ("case_id");
CREATE INDEX "cases_reply_case_id_a09e63c2" ON "cases_reply" ("case_id");
CREATE INDEX "cases_reply_event_id_dc727968" ON "cases_reply" ("event_id");
CREATE INDEX "cases_reply_raw_attachment_id_0ba885d9" ON "cases_reply" ("raw_attachment_id");
CREATE INDEX "cases_reply_subject_id_ed484a2f" ON "cases_reply" ("subject_id");
CREATE INDEX "core_loginf_address_ee0068_idx" ON "core_loginfailure" ("address", "at");
CREATE INDEX "core_loginfailure_at_dc0c2a91" ON "core_loginfailure" ("at");
CREATE INDEX "mail_discovery_organization_id_2b3e0bcf" ON "mail_discovery" ("organization_id");
CREATE INDEX "mail_discovery_subject_id_1d412a3b" ON "mail_discovery" ("subject_id");
CREATE INDEX "mail_importrun_mailbox_id_1f7b5b31" ON "mail_importrun" ("mailbox_id");
CREATE INDEX "mail_importrun_subject_id_130d237e" ON "mail_importrun" ("subject_id");
CREATE INDEX "mail_seenmessage_subject_id_2bcafd79" ON "mail_seenmessage" ("subject_id");
CREATE INDEX "mail_unassignedsender_organization_id_c6e36a55" ON "mail_unassignedsender" ("organization_id");
CREATE INDEX "mail_unassignedsender_subject_id_db11c6ad" ON "mail_unassignedsender" ("subject_id");
CREATE INDEX "organizations_domain_domain_a3c2b93f" ON "organizations_domain" ("domain");
CREATE INDEX "organizations_domain_organization_id_56977171" ON "organizations_domain" ("organization_id");
CREATE INDEX "organizations_domain_source_id_43e1153c" ON "organizations_domain" ("source_id");
CREATE INDEX "organizations_listrecord_organization_list_id_0430b426" ON "organizations_listrecord" ("organization_list_id");
CREATE INDEX "organizations_localoverride_organization_slug_029509e8" ON "organizations_localoverride" ("organization_slug");
CREATE UNIQUE INDEX "snapshot_unique_household_per_month" ON "stats_monthlysnapshot" ("month") WHERE "subject_id" IS NULL;
CREATE INDEX "stats_monthlysnapshot_subject_id_0cef50da" ON "stats_monthlysnapshot" ("subject_id");
CREATE INDEX "subjects_consent_subject_id_e605a3ec" ON "subjects_consent" ("subject_id");
CREATE INDEX "subjects_identifyingdetail_subject_id_d41b2800" ON "subjects_identifyingdetail" ("subject_id");
CREATE INDEX "subjects_mailbox_subject_id_06e8e29e" ON "subjects_mailbox" ("subject_id");
CREATE UNIQUE INDEX "unique_local_domain" ON "organizations_domain" ("domain", "organization_id") WHERE "source_id" IS NULL;
CREATE TABLE "operator" (
  "id" integer PRIMARY KEY CHECK ("id" = 1),
  "username" text NOT NULL,
  "password_hash" text NOT NULL
);
