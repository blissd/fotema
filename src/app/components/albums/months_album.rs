// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use gtk::prelude::OrientableExt;

use itertools::Itertools;
use relm4::binding::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::gdk_pixbuf;
use relm4::gtk::prelude::AdjustmentExt;
use relm4::gtk::prelude::FrameExt;
use relm4::gtk::prelude::ScrollableExt;
use relm4::gtk::prelude::WidgetExt;
use relm4::typed_view::grid::{RelmGridItem, TypedGridView};
use relm4::*;

use fotema_core;
use fotema_core::Year;
use fotema_core::YearMonth;
use fotema_core::thumbnailify::{ThumbnailSize, Thumbnailer};

use std::path;
use std::rc::Rc;
use std::sync::Arc;

use tracing::info;

use crate::adaptive;
use crate::app::ActiveView;
use crate::app::AlbumSort;
use crate::app::SharedState;
use crate::app::ViewName;
use crate::app::background::lazy_thumbnail_task::LazyThumbnailTaskInput;
use crate::app::background::thumbnail_state::ThumbnailState;
use crate::app::components::albums::thumbnail_grid;
use crate::fl;

use tracing::{Level, event};

const NARROW_EDGE_LENGTH: i32 = 170;
const WIDE_EDGE_LENGTH: i32 = 200;

#[derive(Debug)]
struct PhotoGridItem {
    visual: Arc<fotema_core::visual::Visual>,

    // Length of thumbnail edge to allow for resizing when layout changes.
    edge_length: I32Binding,
    thumbnailer: Rc<Thumbnailer>,

    /// Incremented when a thumbnail for this visual becomes ready, so bind()
    /// knows to re-read the thumbnail from disk.
    thumbnail_version: u64,
}

struct Widgets {
    picture: gtk::Picture,
    label: gtk::Label,

    // If the gtk::Picture has been bound to edge_length.
    is_bound: bool,
}
#[derive(Debug)]
pub enum MonthsAlbumInput {
    Activate,

    /// A month has been selected in the grid view
    MonthSelected(u32), // WARN this is an index into a Vec, not a month

    /// Scroll to first photo of year
    GoToYear(Year),

    // Reload photos from database
    Refresh,

    // Adapt to layout
    Adapt(adaptive::Layout),

    Sort(AlbumSort),

    // Request lazy generation of thumbnails for the visible viewport.
    QueueLazyThumbnails,

    // A thumbnail became ready or failed to generate.
    ThumbnailStateChanged(crate::app::background::thumbnail_state::ThumbnailState),
}

#[derive(Debug)]
pub enum MonthsAlbumOutput {
    MonthSelected(YearMonth),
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
    type Widgets = Widgets;

    fn setup(_item: &gtk::ListItem) -> (Self::Root, Self::Widgets) {
        relm4::view! {
           root = gtk::Frame {
                gtk::Overlay {
                    add_overlay =  &gtk::Frame {
                        set_halign: gtk::Align::Start,
                        set_valign: gtk::Align::Start,
                        set_margin_start: 8,
                        set_margin_top: 8,
                        add_css_class: "photo-grid-month-frame",

                        #[wrap(Some)]
                        #[name(label)]
                        set_child = &gtk::Label {
                            add_css_class: "photo-grid-month-label",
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

        let widgets = Widgets {
            picture,
            label,
            is_bound: false,
        };

        (root, widgets)
    }

    fn bind(&mut self, widgets: &mut Self::Widgets, _root: &mut Self::Root) {
        let ym = self.visual.year_month();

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

        widgets.label.set_label(
            &fl!(
                "month-thumbnail-label",
                month = ym.month.number_from_month(),
                year = ym.year.to_string()
            ), // Should we convert to string?
        );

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
    }

    fn unbind(&mut self, widgets: &mut Self::Widgets, _root: &mut Self::Root) {
        widgets.picture.set_filename(None::<&path::Path>);
    }
}

pub struct MonthsAlbum {
    state: SharedState,
    active_view: ActiveView,
    photo_grid: TypedGridView<PhotoGridItem, gtk::SingleSelection>,
    edge_length: I32Binding,
    sort: AlbumSort,
    thumbnailer: Rc<Thumbnailer>,

    /// Sender for requesting lazy thumbnail generation.
    lazy_sender: relm4::Sender<LazyThumbnailTaskInput>,

    /// Monotonic counter for assigning priority to lazy thumbnail requests.
    lazy_counter: Arc<std::sync::atomic::AtomicU64>,
}

#[relm4::component(pub)]
impl SimpleComponent for MonthsAlbum {
    type Init = (
        SharedState,
        ActiveView,
        Rc<Thumbnailer>,
        relm4::Sender<LazyThumbnailTaskInput>,
    );
    type Input = MonthsAlbumInput;
    type Output = MonthsAlbumOutput;

    view! {
        gtk::ScrolledWindow {
            set_vexpand: true,

            #[local_ref]
            photo_grid_view -> gtk::GridView {
                set_orientation: gtk::Orientation::Vertical,
                set_single_click_activate: true,

                connect_activate[sender] => move |_, idx| {
                    sender.input(MonthsAlbumInput::MonthSelected(idx))
                },
            },
        }
    }

    fn init(
        (state, active_view, thumbnailer, lazy_sender): Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let photo_grid = TypedGridView::new();

        let model = MonthsAlbum {
            state,
            active_view,
            photo_grid,
            edge_length: I32Binding::new(NARROW_EDGE_LENGTH),
            sort: AlbumSort::default(),
            thumbnailer,
            lazy_sender,
            lazy_counter: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        };

        let photo_grid_view = &model.photo_grid.view;

        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            MonthsAlbumInput::Activate => {
                *self.active_view.write() = ViewName::Month;
                if self.photo_grid.is_empty() {
                    self.refresh();
                }
                sender.input(MonthsAlbumInput::QueueLazyThumbnails);
            }
            MonthsAlbumInput::Refresh => {
                if *self.active_view.read() == ViewName::Month {
                    info!("Month view is active so refreshing");
                    self.refresh();
                } else {
                    info!("Month is inactive so clearing");
                    self.photo_grid.clear();
                }
            }
            MonthsAlbumInput::MonthSelected(index) => {
                if let Some(item) = self.photo_grid.get(index) {
                    let ym = item.borrow().visual.year_month();
                    event!(Level::DEBUG, "index {} has year_month {}", index, ym);
                    let _ = sender.output(MonthsAlbumOutput::MonthSelected(ym));
                }
            }
            MonthsAlbumInput::GoToYear(year) => {
                event!(Level::INFO, "Showing for year: {}", year);
                let index_opt = self.photo_grid.find(|p| p.visual.year_month().year == year);
                event!(Level::DEBUG, "Found: {:?}", index_opt);
                if let Some(index) = index_opt {
                    let flags = gtk::ListScrollFlags::SELECT;
                    event!(Level::DEBUG, "Scrolling to {}", index);
                    self.photo_grid.view.scroll_to(index, flags, None);
                }
            }
            MonthsAlbumInput::Adapt(adaptive::Layout::Narrow) => {
                self.edge_length.set_value(NARROW_EDGE_LENGTH);
            }
            MonthsAlbumInput::Adapt(adaptive::Layout::Wide) => {
                self.edge_length.set_value(WIDE_EDGE_LENGTH);
            }
            MonthsAlbumInput::ThumbnailStateChanged(st) => {
                self.apply_thumbnail_state(&st);
            }
            MonthsAlbumInput::Sort(sort) => {
                if self.sort != sort {
                    info!("Sort order is now {:?}", sort);
                    self.sort = sort;
                    sender.input(MonthsAlbumInput::Refresh);
                }
            }
            MonthsAlbumInput::ThumbnailStateChanged(st) => {
                self.apply_thumbnail_state(&st);
            }
            MonthsAlbumInput::QueueLazyThumbnails => {
                self.queue_lazy_thumbnails();
            }
        }
    }
}

impl MonthsAlbum {
    fn refresh(&mut self) {
        let mut all_pictures = {
            let data = self.state.read();
            data.iter()
                .dedup_by(|x, y| x.year_month() == y.year_month())
                .map(|visual| PhotoGridItem {
                    visual: visual.clone(),
                    edge_length: self.edge_length.clone(),
                    thumbnailer: self.thumbnailer.clone(),
                    thumbnail_version: 0,
                })
                .collect::<Vec<PhotoGridItem>>()
        };

        // State is always in ascending time order
        self.sort.sort(&mut all_pictures);

        self.photo_grid.clear();
        self.photo_grid.extend_from_iter(all_pictures);

        self.sort.scroll_to_end(&mut self.photo_grid);
    }

    /// Update grid items whose thumbnails have become ready or have failed to generate.
    fn apply_thumbnail_state(&mut self, st: &ThumbnailState) {
        thumbnail_grid::apply_thumbnail_state(&mut self.photo_grid, st);
    }

    /// Request lazy thumbnail generation for visuals in the visible viewport.
    fn queue_lazy_thumbnails(&mut self) {
        if self.photo_grid.is_empty() {
            return;
        }

        let Some(vadj) = self.photo_grid.view.vadjustment() else {
            return;
        };
        let viewport_start = vadj.value();
        let viewport_height = vadj.page_size();
        if viewport_height <= 0.0 {
            return;
        }

        let edge_length = self.edge_length.value() as f64;
        if edge_length <= 0.0 {
            return;
        }

        let rows_per_screen = (viewport_height / edge_length).ceil();
        let first_row = (viewport_start / edge_length).floor() - 1.0;
        let first_row = first_row.max(0.0);
        let last_row = first_row + rows_per_screen + 2.0;

        let grid_width = self.photo_grid.view.width() as f64;
        let per_row = (grid_width / edge_length).floor().max(1.0);

        let first_index = (first_row * per_row) as usize;
        let last_index =
            (((last_row + 1.0) * per_row) as usize).min(self.photo_grid.len() as usize);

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
                continue;
            }
            let visual_id = borrowed.visual.visual_id.clone();
            drop(borrowed);
            let priority = self
                .lazy_counter
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let _ = self
                .lazy_sender
                .send(LazyThumbnailTaskInput::Generate(visual_id, priority));
        }
    }
}
