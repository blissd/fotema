// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared helpers for updating photo grids when lazy thumbnails become ready.

use crate::app::background::thumbnail_state::ThumbnailState;
use relm4::typed_view::RelmSelectionExt;
use relm4::typed_view::grid::{RelmGridItem, TypedGridView};

/// A grid item whose thumbnail can be lazily generated.
pub trait ThumbnailableGridItem {
    /// Identifier of the visual displayed by this grid item.
    fn visual_id(&self) -> &fotema_core::visual::VisualId;

    /// Version counter bumped whenever the thumbnail must be re-read from disk.
    fn thumbnail_version(&self) -> u64;

    fn set_thumbnail_version(&mut self, version: u64);
}

/// Bump `thumbnail_version` on every grid item whose thumbnail is now ready,
/// then nudge the filter so visible items re-run `bind()` and re-read the
/// thumbnail from disk.
///
/// Returns `true` if any grid item changed.
pub fn apply_thumbnail_state<T, S>(grid: &mut TypedGridView<T, S>, st: &ThumbnailState) -> bool
where
    T: RelmGridItem + ThumbnailableGridItem,
    S: RelmSelectionExt,
{
    if st.ready.is_empty() {
        return false;
    }

    let mut changed = false;
    for id in &st.ready {
        if let Some(index) = grid.find(|item| item.visual_id() == id) {
            if let Some(item) = grid.get(index) {
                let next = item.borrow().thumbnail_version() + 1;
                item.borrow_mut().set_thumbnail_version(next);
                changed = true;
            }
        }
    }

    if changed {
        grid.notify_filter_changed(0);
    }
    changed
}
