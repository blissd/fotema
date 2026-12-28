// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use fotema_core::VisualId;
use fotema_core::YearMonth;
use fotema_core::thumbnailify::{ThumbnailSize, Thumbnailer};

use gtk::prelude::OrientableExt;
use relm4::binding::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::gdk_pixbuf;
use relm4::gtk::prelude::AdjustmentExt;
use relm4::gtk::prelude::*;
use relm4::typed_view::grid::{RelmGridItem, TypedGridView};
use relm4::*;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use super::album_filter::AlbumFilter;
use super::album_sort::AlbumSort;
use crate::app::ActiveView;
use crate::app::SharedState;
use crate::app::ViewName;
use crate::app::adaptive;
use crate::app::background::lazy_thumbnail_task::LazyThumbnailTaskInput;
use crate::app::background::thumbnail_state::ThumbnailState;
use crate::app::components::albums::thumbnail_grid;
use crate::app::components::progress_monitor::ProgressMonitor as _;

use tracing::{debug, info};

const NARROW_EDGE_LENGTH: i32 = 112;
const WIDE_EDGE_LENGTH: i32 = 200;

#[derive(Debug)]
pub enum AlbumInput {
    /// Album is visible
    Activate,

    // State has been updated
    Refresh,

    /// User has selected photo in grid view
    Selected(u32), // Index into a Vec

    // Scroll to first photo of year/month.
    GoToMonth(YearMonth),

    // I'd like to pass a closure of Fn(Picture)->bool for the filter... but Rust
    // is making that too hard.

    // Show no photos
    Filter(AlbumFilter),

    // Sort
    Sort(AlbumSort),

    // Adapt to layout
    Adapt(adaptive::Layout),

    // Scroll offset, in pixels.
    ScrollOffset(f64),

    // Thumbnail generation state has been updated (e.g. a thumbnail is ready).
    ThumbnailStateChanged(ThumbnailState),

    // Scroll to top of photo grid, regardless of sort order
    ScrollToTop,
}

#[derive(Debug)]
pub enum AlbumOutput {
    /// User has selected photo or video in grid view
    Selected(VisualId, AlbumFilter),

    // Scroll offset, in pixels.
    ScrollOffset(f64),
}

#[derive(Debug)]
struct PhotoGridItem {
    visual: Arc<fotema_core::visual::Visual>,

    // Length of thumbnail edge to allow for resizing when layout changes.
    edge_length: I32Binding,

    thumbnailer: Rc<Thumbnailer>,

    // Incremented when a new thumbnail has been generated for this visual,
    // so bind() knows to reload the image.
    thumbnail_version: u64,
}

struct PhotoGridItemWidgets {
    picture: gtk::Picture,
    status_overlay: gtk::Frame,
    motion_type_icon: gtk::Image,
    duration_overlay: gtk::Frame,
    duration_label: gtk::Label,

    // If the gtk::Picture has been bound to edge_length.
    is_bound: bool,
}

impl thumbnail_grid::ThumbnailableGridItem for PhotoGridItem {
    fn visual_id(&self) -> &fotema_core::visual::VisualId {
        &self.visual.visual_id
    }

    fn thumbnail_version(&self) -> u64 {
        self.thumbnail_version
    }

    fn set_thumbnail_version(&mut self, version: u64) {
        self.thumbnail_version = version;
    }
}

impl RelmGridItem for PhotoGridItem {
    type Root = gtk::Frame;
    type Widgets = PhotoGridItemWidgets;

    fn setup(_item: &gtk::ListItem) -> (Self::Root, Self::Widgets) {
        relm4::view! {
            root = gtk::Frame {
                gtk::Overlay {
                    #[name(status_overlay)]
                    add_overlay =  &gtk::Frame {
                        set_halign: gtk::Align::End,
                        set_valign: gtk::Align::End,
                        set_margin_all: 8,
                        add_css_class: "photo-grid-photo-status-frame",

                        #[wrap(Some)]
                        #[name(motion_type_icon)]
                        set_child = &gtk::Image {
                            set_width_request: 16,
                            set_height_request: 16,
                            add_css_class: "photo-grid-photo-status-label",
                        },
                    },

                    #[name(duration_overlay)]
                    add_overlay =  &gtk::Frame {
                        set_halign: gtk::Align::End,
                        set_valign: gtk::Align::End,
                        set_margin_all: 8,
                        add_css_class: "photo-grid-photo-status-frame",

                        #[wrap(Some)]
                        #[name(duration_label)]
                        set_child = &gtk::Label{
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
            }
        }

        let widgets = PhotoGridItemWidgets {
            picture,
            status_overlay,
            motion_type_icon,
            duration_overlay,
            duration_label,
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

        // NOTE thumbnail_version is bumped when a thumbnail is generated,
        // which nudges the filter and causes GTK to re-run bind, picking up
        // the newly generated thumbnail. The version value itself is unused,
        // but referencing it here avoids a dead-code warning and documents
        // that bind must always re-read from disk.
        let _ = self.thumbnail_version;

        let thumbnail_size = if self.edge_length.value() == NARROW_EDGE_LENGTH {
            ThumbnailSize::Normal
        } else {
            ThumbnailSize::Large
        };

        let thumbnail_path = self
            .thumbnailer
            .nearest_thumbnail(&self.visual.thumbnail_hash(), thumbnail_size);

        if thumbnail_path.is_some() {
            widgets.picture.set_filename(thumbnail_path);

            widgets.picture.set_content_fit(gtk::ContentFit::Cover);
        } else {
            let pb = gdk_pixbuf::Pixbuf::from_resource_at_scale(
                "/app/fotema/Fotema/icons/scalable/actions/image-missing-symbolic.svg",
                200,
                200,
                true,
            )
            .unwrap();
            let img = gdk::Texture::for_pixbuf(&pb);
            widgets.picture.set_paintable(Some(&img));
            widgets.picture.set_content_fit(gtk::ContentFit::Contain);
        }

        if self.visual.is_motion_photo() {
            widgets.status_overlay.set_visible(true);
            widgets.duration_overlay.set_visible(false);
            widgets.duration_label.set_label("");
            widgets.motion_type_icon.set_icon_name(Some("cd-symbolic"));
        } else if self.visual.is_video_only() && self.visual.video_duration.is_some() {
            widgets.status_overlay.set_visible(false);
            widgets.duration_overlay.set_visible(true);

            let hhmmss = self
                .visual
                .video_duration
                .map(|ref x| fotema_core::time::format_hhmmss(x))
                .unwrap_or(String::from("—"));

            widgets.duration_label.set_label(&hhmmss);
        } else if self.visual.is_video_only() {
            widgets.status_overlay.set_visible(true);
            widgets.duration_overlay.set_visible(false);
            widgets
                .motion_type_icon
                .set_icon_name(Some("play-symbolic"));
        } else {
            // is_photo_only()
            widgets.status_overlay.set_visible(false);
            widgets.motion_type_icon.set_icon_name(None);
            widgets.duration_overlay.set_visible(false);
            widgets.duration_label.set_label("");
        }
    }

    fn unbind(&mut self, widgets: &mut Self::Widgets, _root: &mut Self::Root) {
        widgets.picture.set_filename(None::<&Path>);
        widgets.motion_type_icon.set_icon_name(None);
        widgets.status_overlay.set_visible(false);
        widgets.duration_overlay.set_visible(false);
        widgets.duration_label.set_label("");
    }
}

pub struct Album {
    state: SharedState,
    active_view: ActiveView,
    view_name: ViewName,
    photo_grid: TypedGridView<PhotoGridItem, gtk::SingleSelection>,
    filter: AlbumFilter,
    sort: AlbumSort,
    edge_length: I32Binding,
    thumbnailer: Rc<Thumbnailer>,

    /// Sender for requesting lazy thumbnail generation.
    lazy_sender: relm4::Sender<LazyThumbnailTaskInput>,

    /// Monotonic counter for assigning priority to lazy thumbnail requests.
    /// Larger = more recently requested.
    lazy_counter: Arc<AtomicU64>,
}

#[relm4::component(pub)]
impl SimpleComponent for Album {
    type Init = (
        SharedState,
        ActiveView,
        ViewName,
        AlbumFilter,
        Rc<Thumbnailer>,
        relm4::Sender<LazyThumbnailTaskInput>,
    );
    type Input = AlbumInput;
    type Output = AlbumOutput;

    view! {
        gtk::ScrolledWindow {
            set_vexpand: true,

            #[local_ref]
            grid_view -> gtk::GridView {
                set_orientation: gtk::Orientation::Vertical,
                set_single_click_activate: true,

                connect_activate[sender] => move |_, idx| {
                    sender.input(AlbumInput::Selected(idx))
                },
            },

            #[wrap(Some)]
            set_vadjustment = &gtk::Adjustment {
                // Emit scroll events so PersonAlbum can determine when to hide avatar.
                // FIXME maybe just emit one event at a boundary, instead of emitting an
                // event for every scroll?
                connect_value_changed[sender] => move |v| sender.input(AlbumInput::ScrollOffset(v.value())),
            },

        }
    }

    fn init(
        (state, active_view, view_name, filter, thumbnailer, lazy_sender): Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let photo_grid = TypedGridView::new();
        let grid_view = &photo_grid.view.clone();

        let mut model = Album {
            state,
            active_view,
            view_name,
            photo_grid,
            filter,
            sort: AlbumSort::default(),
            edge_length: I32Binding::new(NARROW_EDGE_LENGTH),
            thumbnailer,
            lazy_sender,
            lazy_counter: Arc::new(AtomicU64::new(0)),
        };

        model.update_filter();

        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            AlbumInput::Activate => {
                *self.active_view.write() = self.view_name;
                if self.photo_grid.is_empty() {
                    self.refresh();
                }
                self.queue_lazy_thumbnails();
            }
            AlbumInput::Refresh => {
                if *self.active_view.read() == self.view_name {
                    info!("{:?} view is active so refreshing", self.view_name);
                    self.refresh();
                } else {
                    info!("{:?} view is inactive so clearing", self.view_name);
                    self.photo_grid.clear();
                }
            }
            AlbumInput::Filter(filter) => {
                self.filter = filter;
                self.update_filter();
                //self.scroll();
            }
            AlbumInput::Sort(sort) => {
                if self.sort != sort {
                    info!("Sort order is now {:?}", sort);
                    self.sort = sort;
                    sender.input(AlbumInput::Refresh);
                }
            }
            AlbumInput::Selected(index) => {
                // Albums are filters so must use get_visible(...) over get(...), otherwise
                // wrong photo is displayed.
                if let Some(item) = self.photo_grid.get_visible(index) {
                    let visual_id = item.borrow().visual.visual_id.clone();
                    debug!("index {} has visual_id {}", index, visual_id);
                    let _ = sender.output(AlbumOutput::Selected(visual_id, self.filter.clone()));
                }
            }
            AlbumInput::GoToMonth(ym) => {
                info!("Showing for month: {}", ym);
                let index_opt = self.photo_grid.find(|p| p.visual.year_month() == ym);
                if let Some(index) = index_opt {
                    let flags = gtk::ListScrollFlags::SELECT;
                    debug!("Scrolling to {}", index);
                    self.photo_grid.view.scroll_to(index, flags, None);
                }
            }
            AlbumInput::ScrollToTop => {
                // Hmm... not sure I like this...
                if !self.photo_grid.is_empty() {
                    self.photo_grid
                        .view
                        .scroll_to(0, gtk::ListScrollFlags::SELECT, None);
                }
            }
            AlbumInput::Adapt(adaptive::Layout::Narrow) => {
                self.edge_length.set_value(NARROW_EDGE_LENGTH);
            }
            AlbumInput::Adapt(adaptive::Layout::Wide) => {
                self.edge_length.set_value(WIDE_EDGE_LENGTH);
            }
            AlbumInput::ThumbnailStateChanged(st) => {
                // A thumbnail has become ready (or failed). Update any grid
                // item that is currently bound and whose thumbnail has changed.
                self.apply_thumbnail_state(&st);
            }
            AlbumInput::ScrollOffset(offset) => {
                // Scrolling changes which items are visible, so the set of
                // lazily generated thumbnails may need updating.
                self.queue_lazy_thumbnails();
                let _ = sender.output(AlbumOutput::ScrollOffset(offset));
            }
        }
    }
}

impl Album {
    fn refresh(&mut self) {
        let mut all = {
            let data = self.state.read();
            data.iter()
                .map(|visual| PhotoGridItem {
                    visual: visual.clone(),
                    edge_length: self.edge_length.clone(),
                    thumbnailer: self.thumbnailer.clone(),
                    thumbnail_version: 0,
                })
                .collect::<Vec<PhotoGridItem>>()
        };

        // State is always in ascending time order
        self.sort.sort(&mut all);

        self.photo_grid.clear();

        //self.photo_grid.add_filter(move |item| (self.photo_grid_filter)(&item.picture));
        self.photo_grid.extend_from_iter(all);

        info!("{} items added to album", self.photo_grid.len());

        // NOTE person album will in effect overide scrolling to the end
        // by sending a ScrollToTop command.
        self.sort.scroll_to_end(&mut self.photo_grid);
    }

    fn update_filter(&mut self) {
        self.photo_grid.clear_filters();
        let filter = self.filter.clone();
        self.photo_grid
            .add_filter(move |item| filter.clone().filter(&item.visual));
    }

    /// Request lazy thumbnail generation for visuals in the visible viewport
    /// that don't have a thumbnail yet.
    ///
    /// The grid's scroll position and viewport height give the row range that
    /// is visible, and the number of tiles per row gives the item range.
    /// Items in that range without a thumbnail get a `Generate` request with a
    /// priority from a monotonic counter, so most recently requested items are
    /// generated first.
    fn queue_lazy_thumbnails(&mut self) {
        debug!("queue_lazy_thumbnails: entering");
        if self.photo_grid.is_empty() {
            debug!("queue_lazy_thumbnails: grid empty");
            return;
        }

        let Some(vadj) = self.photo_grid.view.vadjustment() else {
            debug!("queue_lazy_thumbnails: no vadjustment");
            return;
        };
        let viewport_start = vadj.value();
        let viewport_height = vadj.page_size();
        if viewport_height <= 0.0 {
            debug!(
                "queue_lazy_thumbnails: viewport not allocated (page_size={})",
                viewport_height
            );
            return;
        }

        let edge_length = self.edge_length.value() as f64;
        if edge_length <= 0.0 {
            return;
        }

        // Estimate the visible index window proportionally from the
        // adjustment's own geometry, rather than assuming uniform edge_length
        // rows: GTK's grid includes row/column spacing, so tile arithmetic
        // diverges badly from the real scroll extents.
        let len = self.photo_grid.len() as usize;
        if len == 0 {
            return;
        }
        let upper = vadj.upper();
        // Average scroll extent consumed by one item (accounts for multiple
        // tiles per row and GTK's spacing). No clamping: the average is what
        // keeps the window aligned with what's actually on screen.
        let step = (upper / len as f64).max(1.0);
        let first_index = (viewport_start / step).floor() as usize;
        let last_index = ((viewport_start + viewport_height) / step).ceil() as usize + 1;
        let first_index = first_index.min(len.saturating_sub(1));
        let last_index = last_index.clamp(first_index + 1, len);
        debug!(
            "queue_lazy_thumbnails: start={} height={} upper={} step={} indexes=({}, {}) len={}",
            viewport_start, viewport_height, upper, step, first_index, last_index, len
        );

        for index in first_index..last_index {
            let Some(item) = self.photo_grid.get(index as u32) else {
                continue;
            };
            let borrowed = item.borrow();
            let has_thumbnail = self
                .thumbnailer
                .nearest_thumbnail(&borrowed.visual.thumbnail_hash(), ThumbnailSize::Normal)
                .is_some();
            if has_thumbnail {
                debug!(
                    "queue_lazy_thumbnails: index {} ({:?}) already has thumbnail",
                    index, borrowed.visual.visual_id
                );
                continue;
            }
            let visual_id = borrowed.visual.visual_id.clone();
            drop(borrowed);
            let priority = self.lazy_counter.fetch_add(1, AtomicOrdering::Relaxed);
            let _ = self
                .lazy_sender
                .send(LazyThumbnailTaskInput::Generate(visual_id, priority));
        }
    }

    /// Update grid items whose thumbnails have become ready or have failed to generate.
    fn apply_thumbnail_state(&mut self, st: &ThumbnailState) {
        thumbnail_grid::apply_thumbnail_state(&mut self.photo_grid, st);
    }
}
