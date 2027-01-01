// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! What the Operator decides about what the mail showed: pursue or ignore an Organization, assign
//! or ignore a sender. Everything here expects the caller's `db::write` transaction.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use rusqlite::{Connection, Transaction, params};

use super::findings::{RANK, assign_to};
use crate::{
    cases::{CaseError, open_case},
    i18n::{self, tr_fmt},
    model::{Discovery, Organization, Record, UnassignedSender},
    organizations::{self, Error, overrides},
};

/// An Organization that mailed the Subject.
pub struct Found {
    pub discovery: Discovery,
    pub organization: Organization,
    /// The Subject has a Case there, or it was pursued from here.
    pub has_case: bool,
}

impl Found {
    /// New, with account evidence or better.
    pub fn is_likely(&self) -> bool {
        self.discovery.status == "new"
            && !self.has_case
            && ["order_markup", "transaction", "account"].contains(&self.discovery.evidence.as_str())
    }

    /// A Case can be opened: Unlist knows a contact, and the Operator need not confirm it first.
    pub fn is_ready(&self) -> bool {
        self.organization.contact_confirmed() && self.organization.has_contact()
    }
}

/// Everything found in a Subject's mail: the strongest evidence first, then the latest.
pub fn found(db: &Connection, subject: i64) -> rusqlite::Result<Vec<Found>> {
    let which = "WHERE id IN (SELECT organization_id FROM mail_discovery WHERE subject_id = ?1)";
    let mut organizations: HashMap<i64, Organization> =
        Organization::all(db, which, [subject])?.into_iter().map(|row| (row.id, row)).collect();
    let cases: HashSet<i64> = db
        .prepare_cached("SELECT organization_id FROM cases_case WHERE subject_id = ?1")?
        .query_map([subject], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let which = format!(
        "WHERE subject_id = ?1 ORDER BY {RANK}, last_seen DESC, \
         (SELECT name FROM organizations_organization WHERE id = organization_id)"
    );
    let found = Discovery::all(db, &which, [subject])?.into_iter().filter_map(|discovery| {
        let has_case = discovery.status == "pursued" || cases.contains(&discovery.organization_id);
        Some(Found { organization: organizations.remove(&discovery.organization_id)?, discovery, has_case })
    });
    Ok(found.collect())
}

/// Open a Case for a discovery with its first draft, and mark it as pursued. One whose Organization
/// moved is pursued at the Organization it moved to. Returns the name of the Organization found.
pub fn pursue(db: &Transaction, data: &Path, subject: i64, discovery: i64) -> Result<String, CaseError> {
    let which = "WHERE id = ?1 AND subject_id = ?2";
    let discovery = Discovery::first(db, which, [discovery, subject])?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let found = Organization::get(db, discovery.organization_id)?;
    let Some(organization) = organizations::get(db, &found.slug)? else {
        let gone = "{name} no longer exists, according to the Organization Lists.";
        return Err(CaseError::Say(tr_fmt(gone, &[("name", &found.name)])));
    };
    match open_case(db, data, subject, organization.id, false, i18n::today()) {
        Ok(_) => {}
        Err(error @ (CaseError::Broken(_) | CaseError::Files(_))) => return Err(error),
        Err(error) => return Err(CaseError::Say(format!("{}: {error}", found.name))),
    }
    db.execute(
        "UPDATE mail_discovery SET status = 'pursued', updated_at = ?2 WHERE id = ?1",
        params![discovery.id, organizations::now()],
    )?;
    Ok(found.name)
}

/// Ignore an Organization, also after later scans, or offer it again. One with a Case stays what it
/// is. False if nothing was changed.
pub fn ignore(db: &Connection, subject: i64, discovery: i64, ignored: bool) -> rusqlite::Result<bool> {
    let (from, to) = if ignored { ("new", "ignored") } else { ("ignored", "new") };
    let query = "UPDATE mail_discovery SET status = ?4, updated_at = ?5 WHERE id = ?1 AND subject_id = ?2 \
                 AND status = ?3";
    Ok(db.prepare_cached(query)?.execute(params![discovery, subject, from, to, organizations::now()])? > 0)
}

pub fn ignore_sender(db: &Connection, sender: &UnassignedSender, ignored: bool) -> rusqlite::Result<()> {
    let (from, to) = if ignored { ("open", "ignored") } else { ("ignored", "open") };
    let query = "UPDATE mail_unassignedsender SET status = ?3, updated_at = ?4 WHERE id = ?1 AND status = ?2";
    db.execute(query, params![sender.id, from, to, organizations::now()])?;
    Ok(())
}

impl UnassignedSender {
    pub fn label(&self) -> String {
        if self.display_name.is_empty() {
            return self.domain.clone();
        }
        format!("{} <{}>", self.display_name, self.domain)
    }
}

/// Assign a sender to an Organization, and move its counts there.
///
/// An unknown domain is stored as a local addition to the Organization's domains, so later scans
/// (for every Subject) know it on their own; other Subjects' open senders on that domain are moved
/// at once. A shared mail or platform domain can never belong to one Organization, so for it only
/// this sender (this display name, this Subject) is assigned.
pub fn assign_sender(db: &Connection, sender: i64, organization: &Organization) -> Result<(), Error> {
    if organization.obsolete {
        let obsolete = "{name} is obsolete; choose the Organization it moved to.";
        return Err(Error::Said(tr_fmt(obsolete, &[("name", &organization.name)])));
    }
    let sender = UnassignedSender::get(db, sender)?;
    if let Some(taken) = sender.organization_id.filter(|_| sender.status == "assigned") {
        let taken = Organization::get(db, taken)?;
        let values: [(&str, &dyn std::fmt::Display); 2] = [("sender", &sender.label()), ("name", &taken.name)];
        return Err(Error::Said(tr_fmt("{sender} is already assigned to {name}.", &values)));
    }
    if sender.ambiguous {
        return Ok(assign_to(db, &sender, organization.id)?);
    }
    overrides::add_domain(db, organization, &sender.domain)?;
    let others = "WHERE domain = ?1 AND NOT ambiguous AND (id = ?2 OR status = 'open')";
    for sender in UnassignedSender::all(db, others, params![sender.domain, sender.id])? {
        assign_to(db, &sender, organization.id)?;
    }
    Ok(())
}
