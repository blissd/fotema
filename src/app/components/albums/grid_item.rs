// SPDX-FileCopyrightText: © 2027 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! One configurable grid item shared by the album views.
//!
//! Every thumbnail-backed album grid (album, months, years, folders) shows the
//! same thing: a thumbnail picture with an album-specific decoration, either
//! overlaid on the picture or captioned below it. Which decoration appears is
//! chosen with [`GridItemConfig`] at construction, and the decoration widgets
//! are all built once in `setup` and shown or hidden in `bind` (grid items are
//! recycled by GTK as the user scrolls).

use fotema_core::thumbnailify::Thumbnailer;
use fotema_core::visual::Visual;
use relm4::RelmObjectExt;
use relm4::RelmWidgetExt;
use relm4::binding::I32Binding;
use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::typed_view::grid::RelmGridItem;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use super::thumbnail_grid;

/// Edge lengths shared by all album grids, so every view reacts to layout
/// changes with the same sizes.
pub const NARROW_EDGE_LENGTH: i32 = 112;
pub const WIDE_EDGE_LENGTH: i32 = 200;

/// How a grid item decorates its thumbnail.
#[derive(Clone, Debug, PartialEq)]
pub enum GridItemConfig {
    /// Motion/video icon and duration overlays, bottom-end. Used by the
    /// general album view (All and Person albums).
    Status,

    /// Localized month/year label overlaid top-start. Used by the months view.
    Month,

    /// Year label overlaid top-start. Used by the years view.
    Year,

    /// Folder name caption below the thumbnail. Used by the folders view.
    Caption(String),
}

#[derive(Debug)]
pub struct ThumbnailGridItem {
    visual: Arc<Visual>,

    config: GridItemConfig,

    // Length of thumbnail edge to allow for resizing when layout changes.
    edge_length: I32Binding,

    thumbnailer: Rc<Thumbnailer>,

    /// Version binding and repaint handler for this item's thumbnail.
    thumb: thumbnail_grid::ThumbnailBound,
}

impl ThumbnailGridItem {
    pub fn new(
        visual: Arc<Visual>,
        config: GridItemConfig,
        edge_length: I32Binding,
        thumbnailer: Rc<Thumbnailer>,
    ) -> Self {
        Self {
            visual,
            config,
            edge_length,
            thumbnailer,
            thumb: thumbnail_grid::ThumbnailBound::new(),
        }
    }

    pub fn visual(&self) -> &Arc<Visual> {
        &self.visual
    }
}

pub struct Widgets {
    picture: gtk::Picture,

    // Bottom-end overlays: status icon (motion photo / video) and duration label.
    status_overlay: gtk::Frame,
    status_icon: gtk::Image,
    duration_overlay: gtk::Frame,
    duration_label: gtk::Label,

    // Top-start overlay label for month/year.
    label_overlay: gtk::Frame,
    label: gtk::Label,

    // Caption below the thumbnail.
    caption: gtk::Label,

    // If the gtk::Picture has been bound to edge_length.
    is_bound: bool,
}

impl thumbnail_grid::ThumbnailableGridItem for ThumbnailGridItem {
    fn visual_id(&self) -> &fotema_core::visual::VisualId {
        &self.visual.visual_id
    }

    fn thumbnail_version(&self) -> &relm4::binding::U64Binding {
        self.thumb.version()
    }

    fn host_path(&self) -> &Path {
        self.visual.host_path()
    }

    fn thumbnail_hash(&self) -> String {
        self.visual.thumbnail_hash()
    }
}

impl RelmGridItem for ThumbnailGridItem {
    type Root = gtk::Box;
    type Widgets = Widgets;

    fn setup(_item: &gtk::ListItem) -> (Self::Root, Self::Widgets) {
        relm4::view! {
            root = gtk::Box {
                set_orientation: gtk::Orientation::Vertical,

                gtk::Frame {
                    gtk::Overlay {
                        #[name(label_overlay)]
                        add_overlay = &gtk::Frame {
                            set_halign: gtk::Align::Start,
                            set_valign: gtk::Align::Start,
                            set_margin_start: 8,
                            set_margin_top: 8,

                            #[wrap(Some)]
                            #[name(label)]
                            set_child = &gtk::Label {},
                        },

                        #[name(status_overlay)]
                        add_overlay = &gtk::Frame {
                            set_halign: gtk::Align::End,
                            set_valign: gtk::Align::End,
                            set_margin_all: 8,
                            add_css_class: "photo-grid-photo-status-frame",

                            #[wrap(Some)]
                            #[name(status_icon)]
                            set_child = &gtk::Image {
                                set_width_request: 16,
                                set_height_request: 16,
                                add_css_class: "photo-grid-photo-status-label",
                            },
                        },

                        #[name(duration_overlay)]
                        add_overlay = &gtk::Frame {
                            set_halign: gtk::Align::End,
                            set_valign: gtk::Align::End,
                            set_margin_all: 8,
                            add_css_class: "photo-grid-photo-status-frame",

                            #[wrap(Some)]
                            #[name(duration_label)]
                            set_child = &gtk::Label {
                                add_css_class: "photo-grid-photo-status-label",
                            },
                        },

                        #[wrap(Some)]
                        #[name(picture)]
                        set_child = &gtk::Picture {
                            set_content_fit: gtk::ContentFit::Cover,
                            set_width_request: NARROW_EDGE_LENGTH,
                            set_height_request: NARROW_EDGE_LENGTH,
                        }
                    }
                },

                #[name(caption)]
                gtk::Label {
                    add_css_class: "caption-heading",
                    set_margin_top: 4,
                    set_margin_bottom: 12,
                },
            }
        }

        let widgets = Widgets {
            picture,
            status_overlay,
            status_icon,
            duration_overlay,
            duration_label,
            label_overlay,
            label,
            caption,
            is_bound: false,
        };

        (root, widgets)
    }

    fn bind(&mut self, widgets: &mut Self::Widgets, _root: &mut Self::Root) {
        // Bindings to allow dynamic update of thumbnail width and height
        // when layout changes between wide and narrow

        // If we repeatedly bind, then Fotema will die with the following error:
        // (fotema:2): GLib-GObject-CRITICAL **: 13:26:14.297: Too many GWeakRef registered
        // GLib-GObject:ERROR:../gobject/gbinding.c:805:g_binding_constructed: assertion failed: (source != NULL)
        // Bail out! GLib-GObject:ERROR:../gobject/gbinding.c:805:g_binding_constructed: assertion failed: (source != NULL)

        if !widgets.is_bound {
            widgets
                .picture
                .add_write_only_binding(&self.edge_length, "width-request");
            widgets
                .picture
                .add_write_only_binding(&self.edge_length, "height-request");
            widgets.is_bound = true;
        }

        // NOTE thumbnail_version is a glib binding whose notify handler
        // repaints the picture when a lazy thumbnail finishes generating.
        self.thumb.bind(
            &widgets.picture,
            &self.edge_length,
            &self.thumbnailer,
            self.visual.host_path(),
            NARROW_EDGE_LENGTH,
        );

        // Decoration depends on the album the grid belongs to. Everything not
        // used by this config is hidden so recycled items never show a
        // previous item's decoration.
        widgets.label_overlay.set_visible(false);
        widgets.status_overlay.set_visible(false);
        widgets.status_icon.set_icon_name(None);
        widgets.duration_overlay.set_visible(false);
        widgets.duration_label.set_label("");
        widgets.caption.set_visible(false);

        match self.config {
            GridItemConfig::Status => {
                if self.visual.is_motion_photo() {
                    widgets.status_overlay.set_visible(true);
                    widgets.status_icon.set_icon_name(Some("cd-symbolic"));
                } else if self.visual.is_video_only() && self.visual.video_duration.is_some() {
                    widgets.duration_overlay.set_visible(true);

                    let hhmmss = self.visual.video_duration.map_or(String::from("—"), |x| {
                        fotema_core::time::format_hhmmss(&x)
                    });

                    widgets.duration_label.set_label(&hhmmss);
                } else if self.visual.is_video_only() {
                    widgets.status_overlay.set_visible(true);
                    widgets.status_icon.set_icon_name(Some("play-symbolic"));
                }
            }
            GridItemConfig::Month => {
                let ym = self.visual.year_month();
                widgets.label_overlay.set_visible(true);
                widgets.label.add_css_class("photo-grid-month-label");
                widgets
                    .label_overlay
                    .add_css_class("photo-grid-month-frame");
                widgets.label.set_label(&crate::fl!(
                    "month-thumbnail-label",
                    month = ym.month.number_from_month(),
                    year = ym.year.to_string()
                ));
            }
            GridItemConfig::Year => {
                widgets.label_overlay.set_visible(true);
                widgets.label.add_css_class("photo-grid-year-label");
                widgets.label_overlay.add_css_class("photo-grid-year-frame");
                widgets
                    .label
                    .set_text(format!("{}", self.visual.year()).as_str());
            }
            GridItemConfig::Caption(ref folder_name) => {
                widgets.caption.set_visible(true);
                widgets.caption.set_text(folder_name);
            }
        }
    }

    fn unbind(&mut self, widgets: &mut Self::Widgets, _root: &mut Self::Root) {
        widgets.picture.set_filename(None::<&Path>);
        widgets.status_icon.set_icon_name(None);
        widgets.status_overlay.set_visible(false);
        widgets.duration_overlay.set_visible(false);
        widgets.duration_label.set_label("");
        widgets.label.set_label("");
        widgets.caption.set_visible(false);
    }
}
