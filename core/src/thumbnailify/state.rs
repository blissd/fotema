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
//!                  wait for `ThumbnailReady`. Cleared by [`mark_done`] when
//!                  the attempt succeeds, and by [`mark_failed`] when it
//!                  does not.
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
/// The caller must report the attempt's outcome via [`mark_done`] or
/// [`mark_failed`]; a reservation left `Pending` forever would both leak
/// memory and block regeneration if the thumbnail is later evicted from
/// the cache.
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

/// Record that generation succeeded, clearing the pending entry.
pub fn mark_done(visual_id: &VisualId) {
    let mut reg = registry().lock();
    // Only clear our own pending entry: a newer attempt (a retry after
    // failure, or a re-request) may already be pending, and erasing it
    // would invite a duplicate generation.
    if reg.get(visual_id) == Some(&Entry::Pending) {
        reg.remove(visual_id);
    }
}

/// Mark generation as failed so a retry is permitted after a cool-down.
pub fn mark_failed(visual_id: &VisualId) {
    let mut reg = registry().lock();
    reg.insert(visual_id.clone(), Entry::Failed(Instant::now()));
}

/// Remove all state for a visual.
///
/// Production code never needs this today: entries are cleared by
/// [`mark_done`] on success, and failed/pending entries for deleted visuals
/// are harmless tombstones keyed by ids SQLite never reuses. Kept only as a
/// test aid for isolating the process-global registry between tests; promote
/// it back to production use if a caller arises (e.g. explicit
/// "forget this visual" support).
#[cfg(test)]
pub(crate) fn clear(visual_id: &VisualId) {
    let mut reg = registry().lock();
    reg.remove(visual_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vid(n: u8) -> VisualId {
        VisualId::new(n.to_string())
    }

    #[test]
    fn reserve_marks_pending_and_blocks_duplicates() {
        let id = vid(1);
        assert!(reserve(&id), "first reservation succeeds");
        assert!(!reserve(&id), "second reservation while pending is refused");
        // Test isolation: other tests must not observe this entry.
        clear(&id);
    }

    #[test]
    fn mark_done_clears_pending_entry() {
        let id = vid(2);
        assert!(reserve(&id));
        assert!(!reserve(&id));
        mark_done(&id);
        assert!(reserve(&id), "after success a fresh attempt may be made");
        clear(&id);
    }

    #[test]
    fn mark_done_preserves_failure_cooldown() {
        // A stale completion can arrive after the entry has moved on: the
        // API has no attempt token, so mark_done cannot tell its own
        // completion from a newer attempt's. What it must guarantee is
        // that it never makes state worse. Here: it does not erase a
        // failure's cool-down (a stale success must not re-enable
        // immediate retries).
        let id = vid(3);
        assert!(reserve(&id));
        mark_failed(&id);
        mark_done(&id);
        assert!(
            !reserve(&id),
            "stale completion must not clear a failure cool-down"
        );
        clear(&id);
    }

    #[test]
    fn mark_done_is_noop_when_nothing_is_pending() {
        // And it is a harmless no-op when no entry exists.
        let id = vid(3);
        mark_done(&id);
        assert!(
            reserve(&id),
            "mark_done on absent entry leaves it reservable"
        );
        clear(&id);
    }

    #[test]
    fn mark_failed_permits_retry_after_cool_down_only() {
        let id = vid(4);
        assert!(reserve(&id));
        mark_failed(&id);
        assert!(!reserve(&id), "retry refused during cool-down");
        // Cannot wait 5s in a test; simulate expiry by rewriting the entry.
        let mut reg = registry().lock();
        reg.insert(id.clone(), Entry::Failed(Instant::now() - RETRY_COOL_DOWN));
        drop(reg);
        assert!(reserve(&id), "retry permitted once cool-down has elapsed");
        clear(&id);
    }

    #[test]
    fn clear_removes_entries() {
        let id = vid(5);
        assert!(reserve(&id));
        clear(&id);
        assert!(reserve(&id), "cleared entry may be reserved again");
        clear(&id);
    }
}
