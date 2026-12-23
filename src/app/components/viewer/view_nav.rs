// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use relm4::actions::{RelmAction, RelmActionGroup};
use relm4::adw::prelude::*;
use relm4::binding::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::gio;
use relm4::gtk::gio::prelude::AppInfoExt;
use relm4::gtk::glib;
use relm4::gtk::prelude::*;
use relm4::prelude::*;
use relm4::*;

use super::view_info::{ViewInfo, ViewInfoInput};
use super::view_one::{ViewOne, ViewOneInput, ViewOneOutput};
use crate::app::components::albums::album_filter::AlbumFilter;
use crate::app::components::albums::album_sort::AlbumSort;

use crate::adaptive;
use crate::app::SharedState;
use crate::app::components::progress_monitor::ProgressMonitor;
use crate::fl;

use fotema_core::Visual;
use fotema_core::VisualId;
use fotema_core::people;
use std::sync::Arc;

use tracing::{debug, error, info};

// FIXME does the faces menu definition and action handling belong here?
// Maybe it belongs in view_one.rs or in face_thumbnails.rs?
relm4::new_action_group!(ViewNavActionGroup, "viewnav");

// Restore all ignored faces.
relm4::new_stateless_action!(
    RestoreIgnoredFacesAction,
    ViewNavActionGroup,
    "restore_ignored_faces"
);

// Ignore all faces that aren't associated with a person.
relm4::new_stateless_action!(
    IgnoreUnknownFacesAction,
    ViewNavActionGroup,
    "ignore_unknown_faces"
);

// Open the current photo or video with another application.
relm4::new_stateless_action!(OpenWithAction, ViewNavActionGroup, "open_with");

#[derive(Debug)]
pub enum ViewNavInput {
    /// View an item after applying an album filter.
    View(VisualId, AlbumFilter),

    // Carousel has been swiped to a new page. u32 is page index (0..2).
    SwipeTo(u32),

    /// Show/hide info bar
    ToggleInfo,

    /// The photo/video page has been hidden so any playing media should stop.
    Hidden,

    /// Inform info bar of photo details.
    ShowPhotoInfo(VisualId, glycin::ImageDetails),

    /// Inform info bar of video details.
    ShowVideoInfo(VisualId),

    ShowTranscode(VisualId),
    ShowError(VisualId),

    /// Transcode all incompatible videos
    TranscodeAll,

    /// Go to the previous photo
    GoLeft,

    /// Go to the next photo
    GoRight,

    /// How much of the bottom of the view that the bottom sheet obscures.
    SheetHeight(i32),

    /// Adapt to layout
    Adapt(adaptive::Layout),

    /// Restore ignored faces for item.
    RestoreIgnoredFaces,

    /// Ignore all unknown faces for item
    IgnoreUnknownFaces,

    /// Open the current photo or video with another application.
    OpenWith,

    // Sort
    Sort(AlbumSort),
}

#[derive(Debug)]
pub enum ViewNavOutput {
    TranscodeAll,
}

pub struct ViewNav {
    state: SharedState,

    people_repo: people::Repository,

    /// Carousel for swiping through items
    carousel: adw::Carousel,

    /// Three pages of items (left, middle, right) to support "infinite swiping".
    carousel_pages: Vec<AsyncController<ViewOne>>,

    /// Page index of previous action.
    carousel_last_page_index: u32,

    /// Count of events to ignore.
    /// When user clicks to view a picture the carousel is moved with a scroll_to(index) call,
    /// which triggers various swipe events and sometimes causes the carousel to view the
    /// wrong picture.
    /// Note that this sucks and Fotema really needs a bespoke carousel like Loupe and Tuba.
    events_to_suppress_count: u32,

    // Info for photo
    view_info: Controller<ViewInfo>,

    /// Index into shared state for currently viewed item.
    album_index: Option<usize>,

    // Album currently displayed item is a member of
    album_filter: AlbumFilter,

    album_sort: AlbumSort,

    // Visual items filtered by album filter.
    // This is to support the next and previous buttons.
    album: Vec<Arc<Visual>>,

    //
    is_narrow: bool,

    /// Is infobar in sidebar or bottom sheet visible?
    show_infobar: BoolBinding,

    /// Is right arrow button sensitive?
    /// FIXME sensitivity could be controlled by the relm4 'watch' macro if this can move
    /// back to being declared by the relm4 'view' macro.
    right_button_sensitive: BoolBinding,

    /// Is left arrow button sensitive
    left_button_sensitive: BoolBinding,

    /// How much to shift the viewed item up when the bottom sheet is visible.
    bottom_margin: I32Binding,
}

#[relm4::component(pub async)]
impl SimpleAsyncComponent for ViewNav {
    type Init = (
        SharedState,
        Arc<Reducer<ProgressMonitor>>,
        Arc<adaptive::LayoutState>,
        people::Repository,
    );
    type Input = ViewNavInput;
    type Output = ViewNavOutput;

    menu! {
        viewnav_menu: {
            section! {
                &fl!("viewer-open-with") => OpenWithAction,
                &fl!("viewer-faces-menu", "restore-ignored") => RestoreIgnoredFacesAction,
                &fl!("viewer-faces-menu", "ignore-unknown") => IgnoreUnknownFacesAction,
            }
        }
    }

    view! {
        adw::ToolbarView {
            add_top_bar = &adw::HeaderBar {
                pack_end = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,

                    gtk::MenuButton {
                        set_icon_name: "sentiment-very-satisfied-symbolic",
                        set_menu_model: Some(&viewnav_menu),
                    },

                    gtk::Button {
                        set_icon_name: "info-outline-symbolic",
                        set_tooltip_text: Some(&fl!("viewer-info-tooltip")),
                        connect_clicked => ViewNavInput::ToggleInfo,
                    },
                }
            },

            #[wrap(Some)]
            set_content = &adw::MultiLayoutView {
                add_layout = adw::Layout::new(&sidebar) {
                    // name of layout
                    set_name: Some("sidebar"),
                },

                //#[local]
                add_layout = adw::Layout::new(&bottom_sheet) {
                    // name of layout
                    set_name: Some("bottomsheet"),
                },

                set_child: ("primary", &overlay),
                set_child: ("secondary",model.view_info.widget()),

                #[watch]
                set_layout_name: if model.is_narrow {
                    "bottomsheet"
                } else {
                    "sidebar"
                },
            },
        }
    }

    async fn init(
        (state, transcode_progress_monitor, layout_state, people_repo): Self::Init,
        root: Self::Root,
        sender: AsyncComponentSender<Self>,
    ) -> AsyncComponentParts<Self> {
        // Can't fully configure a MultiViewLayout using the relm4 view macro, so have to do some
        // of it here.
        let overlay = gtk::Overlay::builder().build();

        // Slide up the viewed item when the bottom sheet is visible.
        let bottom_margin = I32Binding::new(0);
        overlay.add_write_only_binding(&bottom_margin, "margin-bottom");

        let left_button_sensitive = BoolBinding::new(false);
        {
            let button_box = gtk::Box::builder()
                .halign(gtk::Align::Start)
                .valign(gtk::Align::Center)
                .orientation(gtk::Orientation::Horizontal)
                .margin_start(18)
                .margin_end(18)
                .margin_top(18)
                .margin_bottom(18)
                .spacing(12)
                .build();

            let button = gtk::Button::builder()
                .icon_name("left-symbolic")
                .css_classes(["osd", "circular"])
                .tooltip_text(&fl!("viewer-previous", "tooltip"))
                .build();

            button.add_write_only_binding(&left_button_sensitive, "sensitive");

            let sender = sender.clone();
            button.connect_clicked(move |_| sender.input(ViewNavInput::GoLeft));

            button_box.append(&button);

            overlay.add_overlay(&button_box);
        }

        let right_button_sensitive = BoolBinding::new(false);
        {
            let button_box = gtk::Box::builder()
                .halign(gtk::Align::End)
                .valign(gtk::Align::Center)
                .orientation(gtk::Orientation::Horizontal)
                .margin_start(18)
                .margin_end(18)
                .margin_top(18)
                .margin_bottom(18)
                .spacing(12)
                .build();

            let button = gtk::Button::builder()
                .icon_name("right-symbolic")
                .css_classes(["osd", "circular"])
                .tooltip_text(&fl!("viewer-next", "tooltip"))
                .build();

            button.add_write_only_binding(&right_button_sensitive, "sensitive");

            let sender = sender.clone();
            button.connect_clicked(move |_| sender.input(ViewNavInput::GoRight));

            button_box.append(&button);

            overlay.add_overlay(&button_box);
        }

        let sidebar = adw::OverlaySplitView::builder()
            .content(&adw::LayoutSlot::new("primary"))
            .sidebar(&adw::LayoutSlot::new("secondary"))
            .sidebar_position(gtk::PackType::End)
            .collapsed(false)
            .build();

        let bottom_sheet = adw::BottomSheet::builder()
            .content(&adw::LayoutSlot::new("primary"))
            .sheet(&adw::LayoutSlot::new("secondary"))
            .modal(false)
            .can_close(true)
            .show_drag_handle(true)
            .build();

        {
            let sender = sender.clone();
            bottom_sheet.connect_sheet_height_notify(move |sheet| {
                sender.input(ViewNavInput::SheetHeight(sheet.sheet_height()));
            });
        }

        let show_infobar = BoolBinding::new(false);
        sidebar.add_write_only_binding(&show_infobar, "show-sidebar");

        // Use two-way binding for bottom sheet.
        // Bottom sheet can be closed by user without using the toggle button so we need the
        // bool binding to be updated when that happens.
        bottom_sheet.add_binding(&show_infobar, "open");

        let carousel = adw::Carousel::builder().build();

        overlay.set_child(Some(&carousel));

        {
            let sender = sender.clone();
            carousel.connect_page_changed(move |_, idx| sender.input(ViewNavInput::SwipeTo(idx)));
        }

        let mut carousel_pages = Vec::with_capacity(3);

        carousel_pages.push(
            ViewOne::builder()
                .launch(transcode_progress_monitor.clone())
                .forward(sender.input_sender(), |msg| match msg {
                    ViewOneOutput::TranscodeAll => ViewNavInput::TranscodeAll,
                    ViewOneOutput::PhotoShown(id, info) => ViewNavInput::ShowPhotoInfo(id, info),
                    ViewOneOutput::VideoShown(id) => ViewNavInput::ShowVideoInfo(id),
                    ViewOneOutput::ErrorShown(id) => ViewNavInput::ShowError(id),
                    ViewOneOutput::TranscodeShown(id) => ViewNavInput::ShowTranscode(id),
                }),
        );

        carousel_pages.push(
            ViewOne::builder()
                .launch(transcode_progress_monitor.clone())
                .forward(sender.input_sender(), |msg| match msg {
                    ViewOneOutput::TranscodeAll => ViewNavInput::TranscodeAll,
                    ViewOneOutput::PhotoShown(id, info) => ViewNavInput::ShowPhotoInfo(id, info),
                    ViewOneOutput::VideoShown(id) => ViewNavInput::ShowVideoInfo(id),
                    ViewOneOutput::ErrorShown(id) => ViewNavInput::ShowError(id),
                    ViewOneOutput::TranscodeShown(id) => ViewNavInput::ShowTranscode(id),
                }),
        );

        carousel_pages.push(
            ViewOne::builder()
                .launch(transcode_progress_monitor.clone())
                .forward(sender.input_sender(), |msg| match msg {
                    ViewOneOutput::TranscodeAll => ViewNavInput::TranscodeAll,
                    ViewOneOutput::PhotoShown(id, info) => ViewNavInput::ShowPhotoInfo(id, info),
                    ViewOneOutput::VideoShown(id) => ViewNavInput::ShowVideoInfo(id),
                    ViewOneOutput::ErrorShown(id) => ViewNavInput::ShowError(id),
                    ViewOneOutput::TranscodeShown(id) => ViewNavInput::ShowTranscode(id),
                }),
        );

        let view_info = ViewInfo::builder()
            .launch((state.clone(), people_repo.clone()))
            .detach();

        layout_state.subscribe(sender.input_sender(), |layout| ViewNavInput::Adapt(*layout));

        let model = ViewNav {
            state,
            people_repo,
            carousel: carousel.clone(),
            carousel_pages,
            carousel_last_page_index: 0,
            view_info,
            album_index: None,
            album_filter: AlbumFilter::None,
            album_sort: AlbumSort::default(),
            album: Vec::new(),
            is_narrow: false,
            show_infobar,
            left_button_sensitive,
            right_button_sensitive,
            bottom_margin,
            events_to_suppress_count: 0,
        };

        let restore_action = {
            let sender = sender.clone();
            RelmAction::<RestoreIgnoredFacesAction>::new_stateless(move |_| {
                sender.input(ViewNavInput::RestoreIgnoredFaces);
            })
        };

        let ignore_unknown_faces_action = {
            let sender = sender.clone();
            RelmAction::<IgnoreUnknownFacesAction>::new_stateless(move |_| {
                sender.input(ViewNavInput::IgnoreUnknownFaces);
            })
        };

        let open_with_action = {
            let sender = sender.clone();
            RelmAction::<OpenWithAction>::new_stateless(move |_| {
                sender.input(ViewNavInput::OpenWith);
            })
        };

        let mut actions = RelmActionGroup::<ViewNavActionGroup>::new();
        actions.add_action(restore_action);
        actions.add_action(ignore_unknown_faces_action);
        actions.add_action(open_with_action);
        actions.register_for_widget(&root);

        let keys = gtk::EventControllerKey::new();
        {
            let sender = sender.clone();
            keys.connect_key_pressed(move |_, key, _, _| match key {
                gdk::Key::Left => {
                    sender.input(ViewNavInput::GoLeft);
                    glib::Propagation::Stop
                }
                gdk::Key::Right => {
                    sender.input(ViewNavInput::GoRight);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            });
        }
        root.add_controller(keys);

        let widgets = view_output!();
        AsyncComponentParts { model, widgets }
    }

    async fn update(&mut self, msg: Self::Input, sender: AsyncComponentSender<Self>) {
        match msg {
            ViewNavInput::Hidden => {
                self.album_index = None;
                self.carousel_pages
                    .iter()
                    .for_each(|page| page.emit(ViewOneInput::Hidden));
            }
            ViewNavInput::View(visual_id, album_filter) => {
                info!("Showing item for {}", visual_id);
                while self.carousel.n_pages() > 0 {
                    self.carousel.remove(&self.carousel.nth_page(0));
                }

                // To support next/previous navigation we must have a view of the visual
                // items filtered with the same album filter as the album the user is currently
                // looking at.
                if self.album_filter != album_filter {
                    self.album_filter = album_filter.clone();
                    let items = self.state.read();
                    self.album = items
                        .iter()
                        .filter(|v| album_filter.clone().filter(v))
                        .cloned()
                        .collect();

                    self.album_sort.sort(&mut self.album);
                }

                self.album_index = self.album.iter().position(|x| x.visual_id == visual_id);

                let Some(index) = self.album_index else {
                    error!("Cannot find index for visual item {}", visual_id);
                    return;
                };

                let carousel_position_before = self.carousel.position() as i32;

                // Carousel will be either one, two, or three pages depending
                // on how many items are in the album being viewed.
                if self.album.len() == 1 {
                    self.carousel.append(self.carousel_pages[0].widget());
                    self.carousel_pages[0].emit(ViewOneInput::Load(self.album[0].clone()));
                    self.carousel_last_page_index = 0;
                } else if self.album.len() == 2 {
                    self.carousel.append(self.carousel_pages[0].widget());
                    self.carousel_pages[0].emit(ViewOneInput::Load(self.album[0].clone()));
                    self.carousel_last_page_index = 0;

                    self.carousel.append(self.carousel_pages[1].widget());
                    self.carousel_pages[1].emit(ViewOneInput::Load(self.album[1].clone()));

                    self.carousel
                        .scroll_to(&self.carousel.nth_page(index as u32), false);
                } else if self.album.len() >= 3 {
                    self.carousel.append(self.carousel_pages[0].widget());
                    self.carousel.append(self.carousel_pages[1].widget());
                    self.carousel.append(self.carousel_pages[2].widget());

                    if index == 0 {
                        // Starting on _first_ item of album.
                        self.carousel_pages[0].emit(ViewOneInput::Load(self.album[0].clone()));
                        self.carousel_pages[1].emit(ViewOneInput::Load(self.album[1].clone()));
                        self.carousel_pages[2].emit(ViewOneInput::Load(self.album[2].clone()));
                        self.carousel.scroll_to(&self.carousel.nth_page(0), false);
                        self.carousel_last_page_index = 0;
                    } else if index == self.album.len() - 1 {
                        // Starting on _last_ item of album.
                        self.carousel_pages[0]
                            .emit(ViewOneInput::Load(self.album[index - 2].clone()));
                        self.carousel_pages[1]
                            .emit(ViewOneInput::Load(self.album[index - 1].clone()));
                        self.carousel_pages[2].emit(ViewOneInput::Load(self.album[index].clone()));
                        self.carousel.scroll_to(&self.carousel.nth_page(2), false);
                        self.carousel_last_page_index = 2;
                    } else {
                        // Starting somewhere between first and last item.
                        self.carousel_pages[0]
                            .emit(ViewOneInput::Load(self.album[index - 1].clone()));
                        self.carousel_pages[1].emit(ViewOneInput::Load(self.album[index].clone()));
                        self.carousel_pages[2]
                            .emit(ViewOneInput::Load(self.album[index + 1].clone()));
                        self.carousel.scroll_to(&self.carousel.nth_page(1), false);
                        self.carousel_last_page_index = 1;
                    }

                    debug!("Page index after = {}", self.carousel_last_page_index);

                    self.events_to_suppress_count = (carousel_position_before
                        - self.carousel_last_page_index as i32)
                        .abs() as u32;
                    debug!(
                        "Events to suppress count = {}",
                        self.events_to_suppress_count
                    );

                    self.carousel_pages[self.carousel_last_page_index as usize]
                        .emit(ViewOneInput::View);
                }
            }
            ViewNavInput::SwipeTo(page_index) => {
                debug!("Swiped to {}", page_index);

                if self.events_to_suppress_count > 0 {
                    self.events_to_suppress_count -= 1;
                    debug!(
                        "Suppressed an event. {} events remaining to suppress.",
                        self.events_to_suppress_count
                    );
                    return;
                }

                let Some(mut index) = self.album_index else {
                    error!("Page swiped, but no current index");
                    return;
                };

                debug!(
                    "len={}, pre index={}, pos={}",
                    self.album.len(),
                    index,
                    self.carousel.position()
                );

                // View the page swiped to, and hide the others.
                // This will play/stop videos as appropriate.
                for i in 0..self.carousel_pages.len() {
                    if i == page_index as usize {
                        debug!("Viewing page at index {}", i);
                        self.carousel_pages[i].emit(ViewOneInput::View);
                    } else {
                        debug!("Hiding page at index {}", i);
                        self.carousel_pages[i].emit(ViewOneInput::Hidden);
                    }
                }

                if self.album.len() <= 3 {
                    // number of items in album == number of carousel page
                    self.album_index = Some(page_index as usize);
                    self.carousel_last_page_index = page_index;
                    return;
                }

                // page_index == 0 == user has swiped to go left
                // page_index == 2 == user has swiped to go right

                // For three-page carousels (when album has more than 3 items)
                // Fotema must implement "infinite swiping". Fotema will keep
                // three items loaded to make the swiping work, the left, middle (current), and
                // right images. Awkwardly, Fotema must always return to the middle page after
                // swiping so that the next swipe to the left or right shows a "peek" at the
                // next page. However, scrolling to the middle also triggers a scrolling event
                // that must be handled to prevent unexpected scrolls in the UI.
                //
                // WARNING This is super fragile and a pain to debug! Do not touch!

                let page = self.carousel.nth_page(page_index);

                if page == self.carousel.nth_page(1) {
                    debug!("Swipe middle");
                    // If swiping from first or last element of album,
                    // then there is no rotation of carousel pages.
                    // Only index into album needs updating.
                    if index == 0 {
                        // swiped from first to second item in album.
                        index = 1;
                    } else if index == self.album.len() - 1 {
                        index -= 1;
                    }
                } else if page == self.carousel.nth_page(0) && index > 0 {
                    debug!("Swiped left");
                    //if self.carousel_last_page_index != page_index {
                    if index > 1 {
                        debug!("Rotating right");
                        self.carousel_pages.rotate_right(1);
                        self.carousel.reorder(self.carousel_pages[0].widget(), 0);
                    }

                    // Moved to left.
                    index -= 1;

                    // Pre-load item that will be visible on _next_ left swipe
                    if index > 0 {
                        self.carousel_pages[0]
                            .emit(ViewOneInput::Load(self.album[index - 1].clone()));
                    }
                } else if page == self.carousel.nth_page(2) && index < self.album.len() - 1 {
                    debug!("Swiped right");
                    // If swiping to last item, then no rotation necessary.
                    if index < self.album.len() - 2 {
                        debug!("Rotating left");
                        self.carousel_pages.rotate_left(1);
                        self.carousel.reorder(self.carousel_pages[2].widget(), 2);
                    }

                    // Move to right.
                    index += 1;

                    // Pre-load item that will be visible on _next_ right swipe
                    if index < self.album.len() - 1 {
                        self.carousel_pages[2]
                            .emit(ViewOneInput::Load(self.album[index + 1].clone()));
                    }
                }

                if self.carousel_last_page_index != page_index
                    && self.carousel.position() != 1.0
                    && index > 1
                    && index < self.album.len() - 1
                {
                    debug!("Repositioning to middle");
                    self.carousel
                        .scroll_to(self.carousel_pages[1].widget(), false);
                }

                assert!(self.carousel_pages[0].widget() == &self.carousel.nth_page(0));
                assert!(self.carousel_pages[1].widget() == &self.carousel.nth_page(1));
                assert!(self.carousel_pages[2].widget() == &self.carousel.nth_page(2));

                debug!(
                    "len={}, post index={}, pos={}",
                    self.album.len(),
                    index,
                    self.carousel.position()
                );

                self.album_index = Some(index);
                self.carousel_last_page_index = page_index;
            }
            ViewNavInput::ToggleInfo => {
                let show_infobar = !self.show_infobar.value();
                self.show_infobar.set_value(show_infobar);
            }
            ViewNavInput::ShowPhotoInfo(visual_id, image_info) => {
                self.view_info
                    .emit(ViewInfoInput::Photo(visual_id, image_info));
            }
            ViewNavInput::ShowVideoInfo(visual_id) => {
                self.view_info.emit(ViewInfoInput::Video(visual_id));
            }
            ViewNavInput::ShowTranscode(visual_id) => {
                self.view_info.emit(ViewInfoInput::Video(visual_id));
            }
            ViewNavInput::ShowError(visual_id) => {
                self.view_info.emit(ViewInfoInput::FileOnly(visual_id));
            }
            ViewNavInput::TranscodeAll => {
                info!("Transcode all");
                // FIXME refactor to remove message forwarding.
                // ViewOne should send straight to transcoder.
                let _ = sender.output(ViewNavOutput::TranscodeAll);
            }
            ViewNavInput::GoLeft => {
                if self.album_index.is_some_and(|index| index > 0) {
                    self.carousel.scroll_to(&self.carousel.nth_page(0), false);
                }
            }
            ViewNavInput::GoRight => {
                let album_len = self.album.len();
                if self.album_index.is_some_and(|index| index < album_len - 1) {
                    let position = self.carousel.position() as u32 + 1;
                    if position < self.carousel.n_pages() {
                        // WARN when scrolling right the animation should be disabled to hide
                        // the glitchy flashes related to my rather janky infinite scrolling :-(
                        self.carousel
                            .scroll_to(&self.carousel.nth_page(position), false);
                    }
                }
            }
            ViewNavInput::Adapt(adaptive::Layout::Narrow) => {
                self.is_narrow = true;
            }
            ViewNavInput::Adapt(adaptive::Layout::Wide) => {
                self.is_narrow = false;
                // The bottomsheet will shift up the content, so un-shift content
                // when bottomsheet is hidden.
                self.bottom_margin.set_value(0);
            }
            ViewNavInput::RestoreIgnoredFaces => {
                let Some(index) = self.album_index else {
                    return;
                };

                if index == 0 {
                    return;
                }

                let visual = &self.album[index];

                info!("Restoring unknown faces for {}", visual.visual_id);

                if let Some(picture_id) = visual.picture_id {
                    if let Err(e) = self.people_repo.restore_ignored_faces(picture_id) {
                        error!("Failed restoring ignored faces: {}", e);
                    }
                }

                self.view_info.emit(ViewInfoInput::RefreshFaces);
            }
            ViewNavInput::IgnoreUnknownFaces => {
                let Some(index) = self.album_index else {
                    return;
                };

                if index == 0 {
                    return;
                }

                info!("Ignoring unknown faces");

                let visual = &self.album[index];
                if let Some(picture_id) = visual.picture_id {
                    if let Err(e) = self.people_repo.ignore_unknown_faces(picture_id) {
                        error!("Failed ignoring unknown faces: {}", e);
                    }
                }

                self.view_info.emit(ViewInfoInput::RefreshFaces);
            }
            ViewNavInput::OpenWith => {
                let Some(index) = self.album_index else {
                    return;
                };
                let Some(visual) = self.album.get(index) else {
                    return;
                };
                let path = visual.sandbox_path().clone();
                let (content_type, _) = gio::content_type_guess(Some(&path), None::<&[u8]>);
                let mut apps: Vec<gio::AppInfo> = gio::AppInfo::all_for_type(content_type.as_str())
                    .into_iter()
                    .filter(|app| app.should_show() && app.supports_files())
                    .collect();
                apps.sort_by_key(|app| app.name().to_string().to_lowercase());

                if apps.is_empty() {
                    let dialog = adw::AlertDialog::builder()
                        .heading(fl!("viewer-open-with"))
                        .body(fl!("viewer-open-with-dialog", "no-apps"))
                        .close_response("close")
                        .default_response("close")
                        .build();
                    dialog.add_response("close", &fl!("viewer-open-with-dialog", "close-button"));
                    if let Some(root) = gtk::Widget::root(self.carousel.widget_ref()) {
                        dialog.present(Some(&root));
                    } else {
                        error!("Couldn't get root widget!");
                    }
                    return;
                }

                let file_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default();
                let apps_list = gtk::ListBox::builder()
                    .css_classes(["boxed-list"])
                    .activate_on_single_click(true)
                    .build();
                let scrolled_window = gtk::ScrolledWindow::builder().build();
                scrolled_window.set_min_content_height(300);
                scrolled_window.set_vexpand(true);
                scrolled_window.set_child(Some(&apps_list));

                let dialog = adw::AlertDialog::builder()
                    .heading(fl!("viewer-open-with"))
                    .body(fl!("viewer-open-with-dialog", "body", name = file_name))
                    .extra_child(&scrolled_window)
                    .close_response("cancel")
                    .default_response("cancel")
                    .build();
                dialog.add_response("cancel", &fl!("viewer-open-with-dialog", "cancel-button"));
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");

                let file = gio::File::for_path(&path);
                for app in apps {
                    let row = adw::ActionRow::builder()
                        .title(app.name().as_str())
                        .activatable(true)
                        .build();
                    let dialog = dialog.clone();
                    let file = file.clone();
                    row.connect_activate(move |_| {
                        if let Err(e) = app.launch(&[file.clone()], None::<&gio::AppLaunchContext>)
                        {
                            error!("Failed to open file with {}: {}", app.name(), e);
                        }
                        dialog.close();
                    });
                    apps_list.append(&row);
                }

                if let Some(root) = gtk::Widget::root(self.carousel.widget_ref()) {
                    dialog.present(Some(&root));
                } else {
                    error!("Couldn't get root widget!");
                }
            }
            ViewNavInput::Sort(album_sort) => {
                self.album_sort = album_sort;
                self.album_filter = AlbumFilter::None;
                self.album.clear();
            }
            ViewNavInput::SheetHeight(height) => {
                let shift = (height as f32 * 0.60) as i32;
                self.bottom_margin.set_value(shift);
            }
        }

        // Couldn't use 'watch' macro with adw::MultiViewLayout.
        self.left_button_sensitive
            .set_value(self.is_left_button_sensitive());
        self.right_button_sensitive
            .set_value(self.is_right_button_sensitive());
    }
}

impl ViewNav {
    fn is_left_button_sensitive(&self) -> bool {
        self.album_index.is_some_and(|index| index > 0)
    }

    fn is_right_button_sensitive(&self) -> bool {
        !self.album.is_empty()
            && self
                .album_index
                .is_some_and(|index| index != self.album.len() - 1)
    }
}
