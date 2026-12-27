// SPDX-FileCopyrightText: © 2026 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared state of which visuals have had thumbnails generated or have
//! failed to generate.
//!
//! A background task generates thumbnails and publishes the result here.
//! All views subscribed to this state will be notified when a thumbnail
//! becomes available and can update their widgets.

use fotema_core::VisualId;
use std::collections::HashSet;

#[derive(Debug, Clone, Default)]
pub struct ThumbnailState {
    /// Visuals whose thumbnails have been generated (or were found to already exist).
    pub ready: HashSet<VisualId>,

    /// Visuals whose thumbnail generation has failed.
    pub failed: HashSet<VisualId>,
}
