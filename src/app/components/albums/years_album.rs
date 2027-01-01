// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use fotema_core::Year;

use gtk::prelude::OrientableExt;
use itertools::Itertools;

use relm4::binding::I32Binding;
use relm4::gtk;
use relm4::gtk::prelude::AdjustmentExt;
use relm4::gtk::prelude::ScrollableExt;
use relm4::gtk::prelude::WidgetExt;
use relm4::prelude::{ComponentParts, ComponentSender, SimpleComponent};
use relm4::typed_view::grid::TypedGridView;

use tracing::info;

use crate::adaptive;
use crate::app::ActiveView;
use crate::app::AlbumSort;
use crate::app::SharedState;
use crate::app::ViewName;
use crate::app::components::albums::grid_item::{GridItemConfig, ThumbnailGridItem};
use crate::app::components::albums::grid_item::{NARROW_EDGE_LENGTH, WIDE_EDGE_LENGTH};
use crate::app::components::albums::thumbnail_grid;

#[derive(Debug)]
pub enum YearsAlbumInput {
    Activate,

    /// User has selected year in grid view
    YearSelected(u32), // WARN this is an index into an Vec, not a year.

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
pub enum YearsAlbumOutput {
    YearSelected(Year),
}

pub struct YearsAlbum {
    state: SharedState,
    active_view: ActiveView,
    photo_grid: TypedGridView<ThumbnailGridItem, gtk::SingleSelection>,
    edge_length: I32Binding,
    sort: AlbumSort,
    thumb_ctx: thumbnail_grid::ThumbnailContext,

    /// Decides when a scroll position warrants a queue run: on settle or
    /// after moving at least half a screen. Also tracks the priority counter
    /// and the thumbnail-state ids already applied.
    thumbnails: thumbnail_grid::ThumbnailQueue,
}

#[relm4::component(pub)]
impl SimpleComponent for YearsAlbum {
    type Init = (SharedState, ActiveView, thumbnail_grid::ThumbnailContext);
    type Input = YearsAlbumInput;
    type Output = YearsAlbumOutput;

    view! {
        gtk::ScrolledWindow {
            //set_propagate_natural_height: true,
            //set_has_frame: true,
            set_vexpand: true,

            #[local_ref]
            photo_grid_view -> gtk::GridView {
                set_orientation: gtk::Orientation::Vertical,
                set_single_click_activate: true,
                //set_max_columns: 3,

                connect_activate[sender] => move |_, idx| {
                    sender.input(YearsAlbumInput::YearSelected(idx));
                },
            },

            #[wrap(Some)]
            set_vadjustment = &gtk::Adjustment {
                connect_value_changed[sender] => move |v| {
                    sender.input(YearsAlbumInput::ScrollOffset(v.value()));
                },

                // Fires when the adjustment's bounds change (e.g. when the
                // viewport is first allocated), so the first screen of
                // thumbnails is queued without waiting for a scroll.
                connect_changed[sender] => move |_| {
                    sender.input(YearsAlbumInput::QueueLazyThumbnails);
                },
            },
        }
    }

    fn init(
        (state, active_view, thumb_ctx): Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let photo_grid = TypedGridView::new();

        let model = YearsAlbum {
            state,
            active_view,
            photo_grid,
            edge_length: I32Binding::new(NARROW_EDGE_LENGTH),
            sort: AlbumSort::default(),
            thumb_ctx: thumb_ctx.clone(),
            thumbnails: thumbnail_grid::ThumbnailQueue::from_context(
                &thumb_ctx,
                1.5,
                std::rc::Rc::new({
                    let sender = sender.clone();
                    move || sender.input(YearsAlbumInput::QueueLazyThumbnails)
                }),
            ),
        };

        let photo_grid_view = &model.photo_grid.view;

        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            YearsAlbumInput::Activate => {
                *self.active_view.write() = ViewName::Year;
                if self.photo_grid.is_empty() {
                    self.refresh();
                }
                self.thumbnails.queue_visible(&self.photo_grid);
            }
            YearsAlbumInput::Refresh => {
                if *self.active_view.read() == ViewName::Year {
                    info!("Year view is active so refreshing");
                    self.refresh();
                } else {
                    info!("Year is inactive so clearing");
                    self.photo_grid.clear();
                }
            }
            YearsAlbumInput::YearSelected(index) => {
                if let Some(item) = self.photo_grid.get(index) {
                    let date = item.borrow().visual().year_month();
                    let _ = sender.output(YearsAlbumOutput::YearSelected(date.year));
                }
            }
            YearsAlbumInput::Adapt(adaptive::Layout::Narrow) => {
                self.edge_length.set_value(NARROW_EDGE_LENGTH);
            }
            YearsAlbumInput::Adapt(adaptive::Layout::Wide) => {
                self.edge_length.set_value(WIDE_EDGE_LENGTH);
            }
            YearsAlbumInput::Sort(sort) => {
                if self.sort != sort {
                    info!("Sort order is now {:?}", sort);
                    self.sort = sort;
                    sender.input(YearsAlbumInput::Refresh);
                }
            }
            YearsAlbumInput::QueueLazyThumbnails => {
                self.thumbnails.queue_visible(&self.photo_grid);
            }
            YearsAlbumInput::ScrollOffset(offset) => {
                // Queue only when scrolling settles or the viewport has moved
                // well away from the last queued position.
                if let Some(vadj) = self.photo_grid.view.vadjustment()
                    && self.thumbnails.on_scroll(vadj.value(), vadj.page_size())
                {
                    self.thumbnails.queue_visible(&self.photo_grid);
                }
                let _ = offset;
            }
            YearsAlbumInput::ThumbnailStateChanged(st) => {
                self.thumbnails.apply_state(&mut self.photo_grid, &st);
            }
        }
    }
}

impl YearsAlbum {
    fn refresh(&mut self) {
        let mut all_pictures = {
            let data = self.state.read();
            data.iter()
                .dedup_by(|x, y| x.year() == y.year())
                .map(|visual| {
                    ThumbnailGridItem::new(
                        visual.clone(),
                        GridItemConfig::Year,
                        self.edge_length.clone(),
                        self.thumb_ctx.thumbnailer.clone(),
                    )
                })
                .collect::<Vec<ThumbnailGridItem>>()
        };

        // State is always in ascending time order
        self.sort.sort(&mut all_pictures);

        self.photo_grid.clear();
        // Grid items are recreated below, so forget which thumbnail states the
        // previous set already had applied: fresh items need fresh repaints.
        self.thumbnails.reset_applied();
        self.photo_grid.extend_from_iter(all_pictures);

        self.sort.scroll_to_end(&mut self.photo_grid);
    }
}
