// SPDX-FileCopyrightText: © 2026 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Thumbnail generation state, published by background tasks to a shared
//! state that all views subscribe to.
//!
//! When a thumbnail is generated (or found to already exist), or when
//! generation fails, the state is published here so that subscribed views
//! can update their widgets.

use fotema_core::VisualId;
use std::collections::HashSet;
#[derive(Debug, Clone, Default)]
pub struct ThumbnailState {
    /// Visuals whose thumbnails have been generated (or were found to already exist).
    pub ready: HashSet<VisualId>,

    /// Visuals whose thumbnail generation has failed.
    pub failed: HashSet<VisualId>,
}

impl ThumbnailState {
    /// Ids in this state (ready or failed) that `applied` has not seen before;
    /// each is marked as applied so a thumbnail triggers a repaint once rather
    /// than on every later state change (which would re-decode every ready
    /// thumbnail on the main thread).
    pub fn newly_applied<'a>(&'a self, applied: &mut HashSet<VisualId>) -> Vec<&'a VisualId> {
        let mut unseen = Vec::new();
        for id in self.ready.iter().chain(self.failed.iter()) {
            if applied.insert(id.clone()) {
                unseen.push(id);
            }
        }
        unseen
    }

    /// Whether nothing at all has been published yet.
    pub fn is_empty(&self) -> bool {
        self.ready.is_empty() && self.failed.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vid(n: u8) -> VisualId {
        VisualId::new(n.to_string())
    }

    #[test]
    fn is_empty_reflects_both_sets() {
        let mut st = ThumbnailState::default();
        assert!(st.is_empty());

        st.ready.insert(vid(1));
        assert!(!st.is_empty());

        let mut st = ThumbnailState::default();
        st.failed.insert(vid(1));
        assert!(!st.is_empty());
    }

    #[test]
    fn newly_applied_returns_unseen_ids_once() {
        let mut st = ThumbnailState::default();
        st.ready.insert(vid(1));
        st.ready.insert(vid(2));
        st.failed.insert(vid(3));
        // An id appearing in both sets is a contract violation; the dedupe
        // below must still yield it exactly once.
        st.ready.insert(vid(3));

        let mut applied = HashSet::new();
        let first: HashSet<_> = st.newly_applied(&mut applied).into_iter().collect();
        assert_eq!(first, HashSet::from([&vid(1), &vid(2), &vid(3)]));

        // Second sight of the same state yields nothing: each thumbnail
        // repaints once, not on every later state change.
        assert!(st.newly_applied(&mut applied).is_empty());
    }

    #[test]
    fn newly_applied_yields_only_genuinely_new_ids() {
        let mut applied = HashSet::new();
        applied.insert(vid(1));

        let mut st = ThumbnailState::default();
        st.ready.insert(vid(1));
        st.ready.insert(vid(2));
        let second: HashSet<_> = st.newly_applied(&mut applied).into_iter().collect();
        assert_eq!(second, HashSet::from([&vid(2)]));
    }
}
