// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use gtk::prelude::OrientableExt;

use itertools::Itertools;

use relm4::binding::I32Binding;
use relm4::gtk;
use relm4::gtk::prelude::AdjustmentExt;
use relm4::gtk::prelude::ScrollableExt;
use relm4::gtk::prelude::WidgetExt;
use relm4::prelude::{ComponentParts, ComponentSender, SimpleComponent};
use relm4::typed_view::grid::TypedGridView;

use std::path;
use std::sync::Arc;

use crate::adaptive;
use crate::app::ActiveView;
use crate::app::SharedState;
use crate::app::ViewName;
use crate::app::background::thumbnail_state::ThumbnailState;
use crate::app::components::albums::grid_item::{GridItemConfig, ThumbnailGridItem};
use crate::app::components::albums::grid_item::{NARROW_EDGE_LENGTH, WIDE_EDGE_LENGTH};
use crate::app::components::albums::thumbnail_grid;

use tracing::{Level, event, info};

#[derive(Debug)]
pub enum FoldersAlbumInput {
    Activate,

    // Reload photos from database
    Refresh,

    FolderSelected(u32), // Index into photo grid vector

    // Adapt to layout
    Adapt(adaptive::Layout),

    /// No-op. After refreshing the thumbnail grid, the screen would be blank and thumbnails
    /// would not appear until clicking to another view and back. I don't know why this happens,
    /// and have only observed this behaviour on the folders album view. As a work around, send
    /// a no-op message to trigger a view redraw.
    Noop,

    // Scrolled. Re-evaluate which thumbnails to lazily generate.
    ScrollOffset(f64),

    // Request lazy generation of thumbnails for the visible viewport.
    QueueLazyThumbnails,

    // A thumbnail became ready or failed to generate.
    ThumbnailStateChanged(ThumbnailState),
}

#[derive(Debug)]
pub enum FoldersAlbumOutput {
    FolderSelected(path::PathBuf),
}

pub struct FoldersAlbum {
    state: SharedState,
    active_view: ActiveView,
    photo_grid: TypedGridView<ThumbnailGridItem, gtk::SingleSelection>,
    edge_length: I32Binding,
    thumb_ctx: thumbnail_grid::ThumbnailContext,

    /// Decides when a scroll position warrants a queue run: on settle or
    /// after moving at least half a screen. Also tracks the priority counter
    /// and the thumbnail-state ids already applied.
    thumbnails: thumbnail_grid::ThumbnailQueue,
}

#[relm4::component(pub)]
impl SimpleComponent for FoldersAlbum {
    type Init = (SharedState, ActiveView, thumbnail_grid::ThumbnailContext);
    type Input = FoldersAlbumInput;
    type Output = FoldersAlbumOutput;

    view! {
        gtk::ScrolledWindow {
            set_vexpand: true,

            #[local_ref]
            pictures_box -> gtk::GridView {
                set_orientation: gtk::Orientation::Vertical,
                set_single_click_activate: true,

                connect_activate[sender] => move |_, idx| {
                    sender.input(FoldersAlbumInput::FolderSelected(idx));
                }
            },

            #[wrap(Some)]
            set_vadjustment = &gtk::Adjustment {
                connect_value_changed[sender] => move |v| {
                    sender.input(FoldersAlbumInput::ScrollOffset(v.value()));
                },

                // Fires when the adjustment's bounds change (e.g. when the
                // viewport is first allocated), so the first screen of
                // thumbnails is queued without waiting for a scroll.
                connect_changed[sender] => move |_| {
                    sender.input(FoldersAlbumInput::QueueLazyThumbnails);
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

        let model = FoldersAlbum {
            state,
            active_view,
            photo_grid,
            edge_length: I32Binding::new(NARROW_EDGE_LENGTH),
            thumb_ctx: thumb_ctx.clone(),
            thumbnails: thumbnail_grid::ThumbnailQueue::from_context(
                &thumb_ctx,
                2.5,
                std::rc::Rc::new({
                    let sender = sender.clone();
                    move || sender.input(FoldersAlbumInput::QueueLazyThumbnails)
                }),
            ),
        };

        let pictures_box = &model.photo_grid.view;

        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            FoldersAlbumInput::Noop => {
                info!("No-op received... so doing nothing. As expected :-/");
            }
            FoldersAlbumInput::Activate => {
                *self.active_view.write() = ViewName::Folders;
                if self.photo_grid.is_empty() {
                    self.refresh();
                }
                self.thumbnails.queue_visible(&self.photo_grid);
            }
            FoldersAlbumInput::Refresh => {
                if *self.active_view.read() == ViewName::Folders {
                    info!("Folders view is active so refreshing");
                    self.refresh();

                    // Work-around to make grid appear.
                    sender.input(FoldersAlbumInput::Noop);
                } else {
                    info!("Folders view is inactive so clearing");
                    self.photo_grid.clear();
                }
            }
            FoldersAlbumInput::FolderSelected(index) => {
                event!(Level::DEBUG, "Folder selected index: {}", index);
                if let Some(item) = self.photo_grid.get_visible(index) {
                    let item = item.borrow();
                    let _ = sender.output(FoldersAlbumOutput::FolderSelected(
                        item.visual().parent_path.clone(),
                    ));
                }
            }
            FoldersAlbumInput::Adapt(adaptive::Layout::Narrow) => {
                self.edge_length.set_value(NARROW_EDGE_LENGTH);
            }
            FoldersAlbumInput::Adapt(adaptive::Layout::Wide) => {
                self.edge_length.set_value(WIDE_EDGE_LENGTH);
            }
            FoldersAlbumInput::QueueLazyThumbnails => {
                self.thumbnails.queue_visible(&self.photo_grid);
            }
            FoldersAlbumInput::ScrollOffset(offset) => {
                // Queue only when scrolling settles or the viewport has moved
                // well away from the last queued position.
                if let Some(vadj) = self.photo_grid.view.vadjustment()
                    && self.thumbnails.on_scroll(vadj.value(), vadj.page_size())
                {
                    self.thumbnails.queue_visible(&self.photo_grid);
                }
                let _ = offset;
            }
            FoldersAlbumInput::ThumbnailStateChanged(st) => {
                self.thumbnails.apply_state(&mut self.photo_grid, &st);
            }
        }
    }
}

impl FoldersAlbum {
    fn refresh(&mut self) {
        let all = {
            let data = self.state.read();
            data.clone()
                .into_iter()
                .sorted_by_key(|visual| visual.parent_path.clone())
                .chunk_by(|visual| visual.parent_path.clone())
        };

        let mut folders: Vec<(String, Arc<fotema_core::visual::Visual>)> = Vec::new();

        for (_key, mut group) in &all {
            let first = group.nth(0).expect("Groups can't be empty");
            let folder_name = first.folder_name().unwrap_or("-".to_string());
            folders.push((folder_name, first.clone()));
        }

        folders.sort_by(|a, b| a.0.cmp(&b.0));

        let pictures = folders
            .into_iter()
            .map(|(folder_name, visual)| {
                ThumbnailGridItem::new(
                    visual,
                    GridItemConfig::Caption(folder_name),
                    self.edge_length.clone(),
                    self.thumb_ctx.thumbnailer.clone(),
                )
            })
            .collect::<Vec<ThumbnailGridItem>>();

        self.photo_grid.clear();
        // Grid items are recreated below, so forget which thumbnail states the
        // previous set already had applied: fresh items need fresh repaints.
        self.thumbnails.reset_applied();
        self.photo_grid.extend_from_iter(pictures);

        // NOTE folder view is not sorted by a timestamp, so don't scroll to end.
    }
}
