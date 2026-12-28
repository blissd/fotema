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
