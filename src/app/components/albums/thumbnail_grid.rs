// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared helpers for updating photo grids when lazy thumbnails become ready.
//!
//! Grid items are recycled by GTK as the user scrolls, so the widgets of a
//! grid item will, over its lifetime, display several different visuals.
//! Thumbnail readiness is therefore exposed as a [`U64Binding`] version
//! counter on each item: `bind()` connects a repaint handler to the binding
//! of the visual currently assigned to the item, and remembers the previous
//! binding so its handler can be disconnected when the item is recycled.

use crate::app::background::thumbnail_state::ThumbnailState;
use fotema_core::thumbnailify::{ThumbnailSize, Thumbnailer};
use relm4::binding::{Binding, U64Binding};
use relm4::gtk;
use relm4::gtk::gdk_pixbuf;
use relm4::gtk::glib;
use relm4::gtk::prelude::ObjectExt;
use relm4::typed_view::grid::{RelmGridItem, TypedGridView};
use std::marker::PhantomData;
use std::rc::Rc;

/// A grid item whose thumbnail can be lazily generated.
pub trait ThumbnailableGridItem {
    /// Identifier of the visual displayed by this grid item.
    fn visual_id(&self) -> &fotema_core::visual::VisualId;

    /// Version counter for the item's thumbnail. Incremented when a newly
    /// generated thumbnail should be painted.
    fn thumbnail_version(&self) -> &U64Binding;
}

/// Bump `thumbnail_version` on every grid item whose thumbnail is now ready.
/// The version binding notifies the item's repaint handler (connected in
/// [`bind_thumbnail_reload`]), which re-reads the thumbnail from disk.
///
/// Returns the number of grid items updated.
pub fn apply_thumbnail_state<T, S>(grid: &mut TypedGridView<T, S>, st: &ThumbnailState) -> usize
where
    T: RelmGridItem + ThumbnailableGridItem,
    S: relm4::typed_view::RelmSelectionExt,
{
    if st.ready.is_empty() {
        return 0;
    }

    let mut updated = 0;
    for id in &st.ready {
        if let Some(index) = grid.find(|item| item.visual_id() == id) {
            if let Some(item) = grid.get(index) {
                let binding = item.borrow().thumbnail_version().clone();
                binding.set(binding.get() + 1);
                updated += 1;
            }
        }
    }
    updated
}

/// Repaint a picture widget with the item's thumbnail, or a placeholder if
/// no thumbnail file exists.
pub fn paint_thumbnail(
    picture: &gtk::Picture,
    thumbnailer: &Thumbnailer,
    hash: &str,
    edge_length: i32,
    narrow_edge_length: i32,
) {
    let thumbnail_size = if edge_length == narrow_edge_length {
        ThumbnailSize::Normal
    } else {
        ThumbnailSize::Large
    };

    let thumbnail_path = thumbnailer.nearest_thumbnail(hash, thumbnail_size);
    if let Some(path) = thumbnail_path {
        picture.set_filename(Some(path));
        picture.set_content_fit(gtk::ContentFit::Cover);
    } else {
        let pb = gdk_pixbuf::Pixbuf::from_resource_at_scale(
            "/app/fotema/Fotema/icons/scalable/actions/image-missing-symbolic.svg",
            200,
            200,
            true,
        )
        .unwrap();
        let img = relm4::gtk::gdk::Texture::for_pixbuf(&pb);
        picture.set_paintable(Some(&img));
        picture.set_content_fit(gtk::ContentFit::Contain);
    }
}

/// Connect a repaint handler to an item's thumbnail version binding, after
/// disconnecting the handler of the previously bound item (grid items are
/// recycled, so `previous` carries the stale binding between `bind()` calls).
#[allow(clippy::too_many_arguments)]
pub fn bind_thumbnail_reload(
    version: &U64Binding,
    edge_length: &relm4::binding::I32Binding,
    previous: &mut Option<(U64Binding, gtk::glib::SignalHandlerId)>,
    picture: &gtk::Picture,
    thumbnailer: Rc<Thumbnailer>,
    hash: String,
    narrow_edge_length: i32,
) {
    if let Some((old_binding, old_handler)) = previous.take() {
        old_binding.disconnect(old_handler);
    }
    let edge_length = edge_length.clone();
    let picture = picture.clone();
    let handler = version.connect_notify_local(Some("value"), move |_binding, _pspec| {
        paint_thumbnail(
            &picture,
            &thumbnailer,
            &hash,
            edge_length.value(),
            narrow_edge_length,
        );
    });
    *previous = Some((version.clone(), handler));
}

/// Convenience so callers don't need to name PhantomData when a helper is
/// generic over the selection type but doesn't use it.
pub type PhantomSelection<S> = PhantomData<S>;
