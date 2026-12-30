// SPDX-FileCopyrightText: © 2026 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Tracks which visuals have a pending (in-progress) thumbnail generation
//! so that concurrent requests from multiple album views don't queue
//! duplicate work.
//!
//! A visual's thumbnail generation moves through states:
//!
//! - absent       : nothing known about it. Callers should check whether the
//!                  thumbnail file already exists on disk and, if not,
//!                  transition to `Pending` via [`reserve`] before handing
//!                  the work to a background task.
//! - `Pending`    : some task is, or will shortly be, generating the
//!                  thumbnail. Requests arriving now need do nothing except
//!                  wait for `ThumbnailReady`.
//! - `Failed`     : generation was attempted and failed. Callers may retry
//!                  after a cool-down period; `reserve` permits a retry only
//!                  once the cool-down has elapsed, and failure is cleared.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::VisualId;

/// How long to wait before allowing another attempt after a failure.
const RETRY_COOL_DOWN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    Pending,
    Failed(Instant),
}

impl Entry {
    /// Whether a failed generation can be retried, i.e. has the cool-down expired?
    fn is_retry_allowed(&self) -> bool {
        match self {
            Entry::Pending => false,
            Entry::Failed(attempted_at) => attempted_at.elapsed() >= RETRY_COOL_DOWN,
        }
    }
}

static PENDING: OnceLock<parking_lot::Mutex<HashMap<VisualId, Entry>>> = OnceLock::new();

fn registry() -> &'static parking_lot::Mutex<HashMap<VisualId, Entry>> {
    PENDING.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

/// Attempt to reserve the right to generate a thumbnail for a visual.
///
/// Returns `true` if the caller should go ahead and generate the thumbnail,
/// i.e. there is no known pending or recent failure state for the visual.
/// Once the thumbnail has been written to disk the pending entry will be
/// cleared when the next viewer observes the file, so it doesn't matter that
/// we never explicitly remove the entry on success.
///
/// Note: reserved entries are not cleaned up on success and will remain
/// until the process ends or the thumbnail file is observed to exist.
pub fn reserve(visual_id: &VisualId) -> bool {
    let mut reg = registry().lock();
    match reg.get(visual_id) {
        Some(entry) if !entry.is_retry_allowed() => false,
        _ => {
            reg.insert(visual_id.clone(), Entry::Pending);
            true
        }
    }
}

/// Mark generation as failed so a retry is permitted after a cool-down.
pub fn mark_failed(visual_id: &VisualId) {
    let mut reg = registry().lock();
    reg.insert(visual_id.clone(), Entry::Failed(Instant::now()));
}

/// Clear any state for a visual, e.g. because the visual has been removed from the library.
pub fn clear(visual_id: &VisualId) {
    let mut reg = registry().lock();
    reg.remove(visual_id);
}
