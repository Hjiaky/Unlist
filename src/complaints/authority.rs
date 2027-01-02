// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Which Supervisory Authority a Complaint goes to, and in which language.

use rusqlite::Connection;

use super::AUTHORITY;
use crate::{
    deadlines::Jurisdiction,
    i18n::{tr, tr_fmt},
    letters,
    model::{Organization, Record, Subject, SupervisoryAuthority},
};

const UK_AUTHORITY: &str = "gbico";
// Authorities that do not enforce the EU GDPR.
const NOT_EU_GDPR: [&str; 2] = [UK_AUTHORITY, "chedoeb"];
// German records that do not take a resident's complaint about an Organization in general: church data
// protection, broadcasting, and the Bavarian authority for public bodies.
const DE_NOT_GENERAL: [&str; 9] = [
    "dekathbayddsb",
    "dekathdsz",
    "dekathffdsz",
    "dekathnordddsb",
    "dekathostddsb",
    "deekdbfd",
    "derf",
    "derfdw",
    "debayldb",
];

pub struct AuthorityChoice {
    /// Nobody until the Operator chooses, where Unlist cannot tell.
    pub authority: Option<SupervisoryAuthority>,
    /// Those the Operator may choose from.
    pub candidates: Vec<SupervisoryAuthority>,
    /// Why this one, or why a choice is needed: for the reader.
    pub rule: String,
}

/// The name as it is today.
pub fn authority_name(authority: &SupervisoryAuthority) -> &str {
    // It replaced the Information Commissioner's Office on 30 September 2026; the list has the old name.
    if authority.slug == UK_AUTHORITY { "Information Commission" } else { &authority.name }
}

fn country(subject: &Subject) -> String {
    let code = subject.country.trim().to_uppercase();
    if code == "UK" { "GB".to_owned() } else { code }
}

/// German for Subjects living in Germany, Austria or Liechtenstein, English otherwise. A Complaint
/// under UK law is always in English: its template exists in no other language.
pub fn language(subject: &Subject) -> &'static str {
    if ["DE", "AT", "LI"].contains(&country(subject).as_str()) { "de" } else { "en" }
}

/// The authority the Operator chose for an earlier Complaint of this Subject, if still a candidate.
fn remembered(
    db: &Connection,
    subject: &Subject,
    candidates: &[SupervisoryAuthority],
) -> rusqlite::Result<Option<String>> {
    let mut query = db.prepare(&format!(
        "SELECT json_extract(e.details, '$.{AUTHORITY}') AS slug FROM cases_caseevent e \
         JOIN cases_case c ON c.id = e.case_id WHERE c.subject_id = ?1 AND e.kind = 'note' AND slug IS NOT NULL \
         ORDER BY e.occurred_on DESC, e.recorded_at DESC, e.id DESC"
    ))?;
    let chosen = query.query_map([subject.id], |row| row.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(chosen.into_iter().find(|slug| candidates.iter().any(|authority| authority.slug == *slug)))
}

/// The Supervisory Authority a Complaint under this law goes to.
///
/// - UK law: the Information Commission, wherever the Subject lives. Under the EU GDPR it is never the UK
///   or the Swiss authority.
/// - EU: the Subject's own, by their country of residence; for a Subject living outside the EU and the
///   EEA, that of the Organization's country.
/// - Germany has one for each Land and a federal one, and Unlist does not know the Subject's Land. In
///   this order: what the Operator `chosen` for this Case; the Organization's own authority from its
///   record, if it is a German one (the federal BfDI is picked only this way, because it is responsible
///   only for telecoms and postal companies and federal bodies); the one chosen for an earlier Complaint
///   of the same Subject; else the Operator chooses.
/// - No record for that country: the Operator chooses from all of them. Art. 77(1) GDPR also allows the
///   authority where the Subject works or where the infringement happened.
pub fn select_authority(
    db: &Connection,
    subject: &Subject,
    organization: &Organization,
    chosen: &str,
    law: Jurisdiction,
) -> rusqlite::Result<AuthorityChoice> {
    let mut all = SupervisoryAuthority::all(db, "ORDER BY name", [])?;
    if law == Jurisdiction::Uk {
        all.retain(|authority| authority.slug == UK_AUTHORITY);
        let rule = tr("The request was made under UK law, which the Information Commission enforces.");
        return Ok(AuthorityChoice { authority: all.first().cloned(), candidates: all, rule });
    }
    all.retain(|authority| !NOT_EU_GDPR.contains(&authority.slug.as_str()));
    let (mut country, mut own_country) = (country(subject), true);
    if country == "GB" || letters::outside_gdpr(subject) {
        (country, own_country) = (letters::country_for(organization).unwrap_or_default(), false);
    }
    let here = |authority: &SupervisoryAuthority| {
        let codes = authority.countries.as_array().into_iter().flatten().filter_map(|code| code.as_str());
        codes.into_iter().any(|code| code.eq_ignore_ascii_case(&country))
            && !(country == "DE" && DE_NOT_GENERAL.contains(&authority.slug.as_str()))
    };
    let in_country: Vec<_> = all.iter().filter(|authority| here(authority)).cloned().collect();
    let known = !in_country.is_empty();
    let candidates = if known { in_country } else { all };
    let find = |slug: &str| candidates.iter().find(|authority| authority.slug == slug).cloned();

    let (authority, rule) = if let Some(chosen) = find(chosen) {
        (Some(chosen), tr("Chosen by the Operator."))
    } else if !known {
        let text = "Unlist knows no Supervisory Authority for this country ({country}). Choose one: Art. 77(1) GDPR \
                    allows the authority where the Subject lives or works, or where the infringement took place.";
        let country = if country.is_empty() { tr("not set") } else { country };
        (None, tr_fmt(text, &[("country", &country)]))
    } else if let [only] = candidates.as_slice() {
        let text = if own_country {
            "The Supervisory Authority of the Subject's country of residence ({country})."
        } else {
            "The Supervisory Authority of the Organization's country ({country})."
        };
        (Some(only.clone()), tr_fmt(text, &[("country", &country)]))
    } else if let Some(own) = find(&organization.supervisory_authority.trim().to_lowercase()) {
        (Some(own), tr("The German authority responsible for this Organization, from its record."))
    } else if let Some(before) = remembered(db, subject, &candidates)? {
        (find(&before), tr("The authority chosen for an earlier Complaint."))
    } else if own_country {
        let text = "Germany has a data-protection authority for each Land. Choose the one of the Land of the Subject's \
                    home. The federal authority (BfDI) is only responsible for telecoms and postal companies and \
                    federal bodies.";
        (None, tr(text))
    } else {
        let text = "Germany has a data-protection authority for each Land. Choose the one of the Land of the \
                    Organization's seat. The federal authority (BfDI) is only responsible for telecoms and postal \
                    companies and federal bodies.";
        (None, tr(text))
    };
    Ok(AuthorityChoice { authority, candidates, rule })
}
