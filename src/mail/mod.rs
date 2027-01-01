// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Mail in: what a Subject's mail says about who holds their data (spec section 5).
//!
//! - `findings`: what the messages of one import or scan say, and how it is recorded.
//! - `runs`: one import or scan at a time for each Subject, each on a thread of its own; mbox files.
//! - `live`: scans of a connected mailbox, and the replies they fetch.
//! - `connections`: connecting, testing and disconnecting a mailbox.
//! - `discovery`: what the Operator decides about the Organizations and senders found.

pub mod connections;
pub mod discovery;
pub mod findings;
pub mod live;
pub mod runs;

#[cfg(test)]
mod tests;
