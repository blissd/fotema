// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use gtk::prelude::OrientableExt;

use itertools::Itertools;
use relm4::binding::*;
use relm4::gtk;
use relm4::gtk::prelude::AdjustmentExt;
use relm4::gtk::prelude::FrameExt;
use relm4::gtk::prelude::ScrollableExt;
use relm4::gtk::prelude::WidgetExt;
use relm4::typed_view::grid::{RelmGridItem, TypedGridView};
use relm4::*;

use fotema_core;
use fotema_core::Year;
use fotema_core::YearMonth;
use fotema_core::thumbnailify::Thumbnailer;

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

    /// Incremented when a thumbnail for this visual becomes ready, so the
    /// item repaints.
    thumbnail_version: relm4::binding::U64Binding,
}

struct Widgets {
    picture: gtk::Picture,
    label: gtk::Label,

    // If the gtk::Picture has been bound to edge_length.
    is_bound: bool,

    // Thumbnail version binding and repaint handler of the visual that this
    // recycled grid item last displayed.
    thumbnail_reload: Option<(relm4::binding::U64Binding, gtk::glib::SignalHandlerId)>,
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

    // Scrolled. Re-evaluate which thumbnails to lazily generate.
    ScrollOffset(f64),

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

    fn thumbnail_version(&self) -> &relm4::binding::U64Binding {
        &self.thumbnail_version
    }

    fn host_path(&self) -> &std::path::Path {
        self.visual.host_path()
    }

    fn thumbnail_hash(&self) -> String {
        self.visual.thumbnail_hash()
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
            thumbnail_reload: None,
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

        thumbnail_grid::bind_thumbnail_reload(
            &self.thumbnail_version,
            &self.edge_length,
            &mut widgets.thumbnail_reload,
            &widgets.picture,
            self.thumbnailer.clone(),
            self.visual.host_path(),
            self.visual.thumbnail_hash(),
            NARROW_EDGE_LENGTH,
        );

        // Paint the current thumbnail (or placeholder) synchronously so the
        // freshly bound item is correct immediately, not just on notify.
        thumbnail_grid::paint_thumbnail(
            &widgets.picture,
            &self.thumbnailer,
            self.visual.host_path(),
            &self.visual.thumbnail_hash(),
            self.edge_length.value(),
            NARROW_EDGE_LENGTH,
        );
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

    /// Decides when a scroll position warrants a queue run: on settle or
    /// after moving at least half a screen.
    scroll_trigger: thumbnail_grid::ScrollTrigger,

    /// Thumbnail-state ids already applied to grid items, so each ready or
    /// failed thumbnail triggers a repaint once. Optimization to stop the UI
    /// from freezing: without it, every state-change notification repainted
    /// (re-decoded) every already-ready thumbnail on the main thread.
    applied_thumbnails: std::collections::HashSet<fotema_core::visual::VisualId>,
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

            #[wrap(Some)]
            set_vadjustment = &gtk::Adjustment {
                connect_value_changed[sender] => move |v| {
                    sender.input(MonthsAlbumInput::ScrollOffset(v.value()))
                },

                // Fires when the adjustment's bounds change (e.g. when the
                // viewport is first allocated), so the first screen of
                // thumbnails is queued without waiting for a scroll.
                connect_changed[sender] => move |_| {
                    sender.input(MonthsAlbumInput::QueueLazyThumbnails)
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
            scroll_trigger: thumbnail_grid::ScrollTrigger::new(std::rc::Rc::new({
                let sender = sender.clone();
                move || sender.input(MonthsAlbumInput::QueueLazyThumbnails)
            })),
            applied_thumbnails: std::collections::HashSet::new(),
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
            MonthsAlbumInput::QueueLazyThumbnails => {
                self.queue_lazy_thumbnails();
            }
            MonthsAlbumInput::ScrollOffset(offset) => {
                // Queue only when scrolling settles or the viewport has moved
                // well away from the last queued position.
                if let Some(vadj) = self.photo_grid.view.vadjustment() {
                    if self
                        .scroll_trigger
                        .on_scroll(vadj.value(), vadj.page_size())
                    {
                        self.queue_lazy_thumbnails();
                    }
                }
                let _ = offset;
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
                    thumbnail_version: relm4::binding::U64Binding::new(0u64),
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
        thumbnail_grid::apply_thumbnail_state(
            &mut self.photo_grid,
            st,
            &mut self.applied_thumbnails,
        );
    }

    /// Request lazy thumbnail generation for visuals in the visible viewport.
    fn queue_lazy_thumbnails(&mut self) {
        thumbnail_grid::queue_visible_thumbnails(
            &self.photo_grid,
            &self.thumbnailer,
            &self.lazy_sender,
            &self.lazy_counter,
            1.5,
            &mut self.scroll_trigger,
        );
    }
}
