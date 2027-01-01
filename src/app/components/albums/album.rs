// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use fotema_core::VisualId;
use fotema_core::YearMonth;

use gtk::prelude::OrientableExt;
use relm4::binding::I32Binding;
use relm4::gtk;
use relm4::gtk::prelude::AdjustmentExt;
use relm4::gtk::prelude::*;
use relm4::prelude::{ComponentParts, ComponentSender, SimpleComponent};
use relm4::typed_view::grid::TypedGridView;

use super::album_filter::AlbumFilter;
use super::album_sort::AlbumSort;
use super::grid_item::NARROW_EDGE_LENGTH;
use super::grid_item::{GridItemConfig, ThumbnailGridItem, WIDE_EDGE_LENGTH};
use crate::app::ActiveView;
use crate::app::SharedState;
use crate::app::ViewName;
use crate::app::adaptive;
use crate::app::background::thumbnail_state::ThumbnailState;
use crate::app::components::albums::thumbnail_grid;

use tracing::{debug, info};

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

    // Request lazy generation of thumbnails for the visible viewport.
    QueueLazyThumbnails,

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

pub struct Album {
    state: SharedState,
    active_view: ActiveView,
    view_name: ViewName,
    photo_grid: TypedGridView<ThumbnailGridItem, gtk::SingleSelection>,
    filter: AlbumFilter,
    sort: AlbumSort,
    edge_length: I32Binding,
    thumb_ctx: thumbnail_grid::ThumbnailContext,

    /// Decides when a scroll position warrants a queue run: on settle or
    /// after moving at least half a screen. Also tracks the priority counter
    /// and the thumbnail-state ids already applied.
    thumbnails: thumbnail_grid::ThumbnailQueue,
}

#[relm4::component(pub)]
impl SimpleComponent for Album {
    type Init = (
        SharedState,
        ActiveView,
        ViewName,
        AlbumFilter,
        thumbnail_grid::ThumbnailContext,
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
                    sender.input(AlbumInput::Selected(idx));
                },
            },

            #[wrap(Some)]
            set_vadjustment = &gtk::Adjustment {
                // Emit scroll events so PersonAlbum can determine when to hide avatar.
                // FIXME maybe just emit one event at a boundary, instead of emitting an
                // event for every scroll?
                connect_value_changed[sender] => move |v| sender.input(AlbumInput::ScrollOffset(v.value())),

                // Fires when the adjustment's bounds change (e.g. when the
                // viewport is first allocated), so the first screen of
                // thumbnails is queued without waiting for a scroll.
                connect_changed[sender] => move |_| sender.input(AlbumInput::QueueLazyThumbnails),
            },

        }
    }

    fn init(
        (state, active_view, view_name, filter, thumb_ctx): Self::Init,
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
            thumb_ctx: thumb_ctx.clone(),
            thumbnails: thumbnail_grid::ThumbnailQueue::from_context(
                &thumb_ctx,
                1.5,
                std::rc::Rc::new({
                    let sender = sender.clone();
                    move || sender.input(AlbumInput::QueueLazyThumbnails)
                }),
            ),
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
                self.thumbnails.queue_visible(&self.photo_grid);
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
                    let item = item.borrow();
                    let visual_id = item.visual().visual_id.clone();
                    debug!("index {} has visual_id {}", index, visual_id);
                    let _ = sender.output(AlbumOutput::Selected(visual_id, self.filter.clone()));
                }
            }
            AlbumInput::GoToMonth(ym) => {
                info!("Showing for month: {}", ym);
                let index_opt = self.photo_grid.find(|p| p.visual().year_month() == ym);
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
                self.thumbnails.apply_state(&mut self.photo_grid, &st);
            }
            AlbumInput::ScrollOffset(offset) => {
                // Queue only when scrolling settles or the viewport has moved
                // well away from the last queued position.
                if let Some(vadj) = self.photo_grid.view.vadjustment()
                    && self.thumbnails.on_scroll(vadj.value(), vadj.page_size())
                {
                    self.thumbnails.queue_visible(&self.photo_grid);
                }
                let _ = sender.output(AlbumOutput::ScrollOffset(offset));
            }
            AlbumInput::QueueLazyThumbnails => {
                self.thumbnails.queue_visible(&self.photo_grid);
            }
        }
    }
}

impl Album {
    fn refresh(&mut self) {
        let mut all = {
            let data = self.state.read();
            data.iter()
                .map(|visual| {
                    ThumbnailGridItem::new(
                        visual.clone(),
                        GridItemConfig::Status,
                        self.edge_length.clone(),
                        self.thumb_ctx.thumbnailer.clone(),
                    )
                })
                .collect::<Vec<ThumbnailGridItem>>()
        };

        // State is always in ascending time order
        self.sort.sort(&mut all);

        self.photo_grid.clear();
        // Grid items are recreated below, so forget which thumbnail states the
        // previous set already had applied: fresh items need fresh repaints.
        self.thumbnails.reset_applied();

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
            .add_filter(move |item| filter.clone().filter(item.visual()));
    }
}
