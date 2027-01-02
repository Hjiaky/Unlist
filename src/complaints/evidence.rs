// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The files that go with a Complaint: what was sent, and the stored answers; and the archive that
//! holds them all.

use std::{
    fs::File,
    io::{self, ErrorKind, Read},
    path::{Path, PathBuf},
};

use flate2::{Compression, write::DeflateEncoder};
use rawzip::{CompressionMethod, ZipArchiveWriter, time::UtcDateTime};
use rusqlite::Connection;

use super::{
    Stage, build,
    facts::{Facts, REPLIES},
    lodged,
    uk::UkLetter,
};
use crate::{
    cases::{CaseError, EventKind},
    i18n::{Lang, local_date, now, tr, with_lang},
    lifecycle::DraftKind,
    model::{Attachment, Case, Channel, Draft, DraftStatus, Event},
    outgoing, storage,
};

pub enum Content {
    Bytes(Vec<u8>),
    File(PathBuf),
}

pub struct EvidenceItem {
    pub filename: String,
    pub description: String,
    pub content: Content,
}

fn kind_word(kind: DraftKind, de: bool) -> &'static str {
    let [german, english] = match kind {
        DraftKind::AccessRequest => ["Auskunftsersuchen", "Access request"],
        DraftKind::RemovalRequest => ["Löschersuchen", "Erasure request"],
        DraftKind::Reminder => ["Erinnerung", "Reminder"],
        DraftKind::DetailsReply => ["Antwort auf die Rückfrage", "Reply to the organisation's question"],
        DraftKind::IdPushback => {
            ["Antwort auf die Forderung nach einem Identitätsnachweis", "Reply to the demand for proof of identity"]
        }
        DraftKind::IdCopyReply => {
            ["Antwort mit einer Kopie meines Ausweisdokuments", "Reply with a copy of my identity document"]
        }
        DraftKind::Reconsider => ["Bitte um erneute Prüfung der Antwort", "Request to look at the answer again"],
    };
    if de { german } else { english }
}

/// In the language of the Complaint, whatever the reader's.
fn channel_word(channel: Channel, de: bool) -> String {
    with_lang(if de { Lang::De } else { Lang::En }, || {
        tr(match channel {
            Channel::Email => "Email",
            Channel::Webform => "Web form",
            Channel::Letter => "Letter",
        })
    })
}

fn draft_text(facts: &Facts, draft: &Draft, channel: &str) -> String {
    let Draft { sender, recipient, subject_line, body, .. } = draft;
    let (name, sent) = (&facts.file.subject.name, draft.sent_on.map_or(String::new(), |day| day.to_string()));
    format!(
        "Channel: {channel}\nFrom: {name} <{sender}>\nTo: {recipient}\nSent on: {sent}\nSubject: {subject_line}\n\n{body}"
    )
}

/// What is known of a stored file: what it was recorded with. The Operator can add any file to a Case.
fn stored_words(facts: &Facts, attachment: &Attachment, event: Option<&Event>) -> String {
    let day = facts.day(event.map_or_else(|| local_date(attachment.uploaded_at), |event| event.occurred_on));
    let reply =
        |event: &Event| REPLIES.iter().any(|kind| event.is(*kind)) || Stage::of(event) == Some(Stage::UkAnswered);
    let [german, english] = match event {
        Some(event) if reply(event) => [
            format!("Datei zur Antwort des Verantwortlichen, eingegangen am {day}"),
            format!("File belonging to the organisation's reply received on {day}"),
        ],
        Some(event) if event.is(EventKind::Bounce) => [
            format!("Datei zu einer Nachricht, die am {day} als unzustellbar zurückkam"),
            format!("File about a message that came back as undeliverable on {day}"),
        ],
        Some(_) if attachment.reply_id.is_some() => {
            [format!("Datei, eingegangen am {day}"), format!("File received on {day}")]
        }
        _ => {
            let day = facts.day(local_date(attachment.uploaded_at));
            [
                format!("Datei aus meinen Unterlagen, gespeichert am {day}"),
                format!("File from my records, stored on {day}"),
            ]
        }
    };
    if facts.de { german } else { english }
}

/// The files that go with the Complaint, in the order they are listed: everything that was sent, the UK
/// letter, and every stored file of the Case.
pub(super) fn evidence(facts: &Facts) -> Vec<EvidenceItem> {
    let (de, file) = (facts.de, facts.file);
    let reference = &file.case.reference;
    let mut items: Vec<EvidenceItem> = Vec::new();
    // The number in front makes every name different, and none a reserved one.
    let mut add = |name: String, description: String, content: Content| {
        items.push(EvidenceItem { filename: format!("{:02}-{name}", items.len() + 1), description, content });
    };
    let mut sent: Vec<&Draft> = file.drafts.iter().filter(|draft| draft.status == DraftStatus::Sent).collect();
    sent.sort_by_key(|draft| (draft.sent_on, draft.id));
    for draft in sent {
        let (words, kind) = (kind_word(draft.kind, de), draft.kind);
        let when = draft.sent_on.map_or(String::new(), |day| facts.day(day));
        if draft.channel == Channel::Email && file.sent_by_unlist(draft) {
            let description = if de {
                format!(
                    "{words} vom {when}, wie gesendet, mit E-Mail-Kopfzeilen (Absender, Empfänger, Datum, Message-ID)"
                )
            } else {
                format!("{words} of {when}, as sent, with its email headers (sender, recipient, date, Message-ID)")
            };
            let email = outgoing::email(draft, &file.subject.name, false);
            add(format!("{reference}-{kind}.eml"), description, Content::Bytes(email));
        } else {
            let channel = channel_word(draft.channel, de);
            let description = if de {
                format!("{words} vom {when}, nur der Text ({channel})")
            } else {
                format!("{words} of {when}, text only ({})", channel.to_lowercase())
            };
            let text = draft_text(facts, draft, &channel);
            add(format!("{reference}-{kind}.txt"), description, Content::Bytes(text.into_bytes()));
        }
    }
    if let Some(event) = facts.uk_sent {
        let (when, mut letter) = (facts.day(event.occurred_on), UkLetter::recorded(event).draft(event.recorded_at));
        letter.sent_on = Some(event.occurred_on);
        let channel = channel_word(letter.channel, false);
        let description = format!(
            "Complaint to the organisation under section 164A of the Data Protection Act 2018 of {when}, text only ({})",
            channel.to_lowercase()
        );
        let text = draft_text(facts, &letter, &channel);
        add(format!("{reference}-uk-complaint-to-organization.txt"), description, Content::Bytes(text.into_bytes()));
    }
    for (attachment, path) in &file.files {
        let event = attachment.event_id.and_then(|id| file.event(id));
        add(
            storage::safe_name(&attachment.original_name),
            stored_words(facts, attachment, event),
            Content::File(path.clone()),
        );
    }
    items
}

/// The evidence bundle, a `.zip` because every computer opens one: the Complaint as `complaint.txt`, and
/// the files it lists. Once it is lodged, both as they were lodged.
pub fn bundle(db: &Connection, data: &Path, case: &Case) -> Result<Vec<u8>, CaseError> {
    let complaint = build(db, data, case)?;
    let kept = lodged(db, case)?.map(|mut event| event.details["complaint"].take());
    let word = |name: &str| kept.as_ref().and_then(|kept| kept[name].as_str());
    let subject_line = word("subject_line").unwrap_or(&complaint.subject_line);
    let text = format!("Subject: {subject_line}\n\n{}", word("body").unwrap_or(&complaint.body));
    pack(&text, &complaint.evidence).map_err(|error| CaseError::Files(io::Error::other(error)))
}

fn pack(text: &str, evidence: &[EvidenceItem]) -> Result<Vec<u8>, rawzip::Error> {
    // shortcut: built in memory; write it to a private file once Cases hold hundreds of megabytes
    let mut zip = Vec::new();
    let mut archive = ZipArchiveWriter::new(&mut zip);
    let made = UtcDateTime::from_unix(now().as_second());
    let mut add = |name: &str, mut from: &mut dyn Read| -> Result<(), rawzip::Error> {
        let file = archive.new_file(name).last_modified(made).compression_method(CompressionMethod::DEFLATE);
        let (mut entry, config) = file.start()?;
        let mut to = config.wrap(DeflateEncoder::new(&mut entry, Compression::default()));
        io::copy(&mut from, &mut to)?;
        let (encoder, size) = to.finish()?;
        encoder.finish()?;
        entry.finish(size)?;
        Ok(())
    };
    add("complaint.txt", &mut text.as_bytes())?;
    for item in evidence {
        match &item.content {
            Content::Bytes(bytes) => add(&item.filename, &mut bytes.as_slice())?,
            Content::File(path) => match File::open(path) {
                Ok(mut file) => add(&item.filename, &mut file)?,
                Err(error) if error.kind() == ErrorKind::NotFound => {} // deleted a moment ago
                Err(error) => return Err(error.into()),
            },
        }
    }
    archive.finish()?;
    Ok(zip)
}
