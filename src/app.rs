// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use relm4::{
    Component, ComponentController, Controller, WorkerController,
    actions::{RelmAction, RelmActionGroup},
    adw,
    component::{AsyncComponent, AsyncComponentController},
    gtk::{
        gio, glib,
        prelude::{ApplicationExt, ButtonExt, GtkWindowExt, OrientableExt, SettingsExt, WidgetExt},
    },
    main_application,
    prelude::AsyncController,
    shared_state::Reducer,
};

use crate::adaptive;
use crate::config::{APP_ID, PROFILE};
use crate::fl;

use fotema_core::FlatpakPathBuf;
use fotema_core::VisualId;
use fotema_core::database;
use fotema_core::path_encoding;
use fotema_core::people;
use fotema_core::thumbnailify::Thumbnailer;

use h3o::CellIndex;

use std::path::PathBuf;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use anyhow::Result;

use strum::{AsRefStr, FromRepr};

use tracing::{error, info, warn};

mod components;

use crate::host_path;

use self::components::{
    about::AboutDialog,
    albums::{
        album::{Album, AlbumInput, AlbumOutput},
        album_filter::AlbumFilter,
        album_sort::AlbumSort,
        folders_album::{FoldersAlbum, FoldersAlbumInput, FoldersAlbumOutput},
        people_album::{PeopleAlbum, PeopleAlbumInput, PeopleAlbumOutput},
        person_album::{PersonAlbum, PersonAlbumInput, PersonAlbumOutput},
        places_album::{PlacesAlbum, PlacesAlbumInput, PlacesAlbumOutput},
        thumbnail_grid,
    },
    library::{Library, LibraryInput, LibraryOutput},
    onboard::{Onboard, OnboardOutput},
    preferences::{PreferencesDialog, PreferencesInput, PreferencesOutput},
    viewer::view_nav::{ViewNav, ViewNavInput, ViewNavOutput},
};

mod background;

use self::background::bootstrap::{
    Bootstrap, BootstrapInput, BootstrapOutput, TaskName, ThumbnailType,
};

use self::background::lazy_thumbnail_task::{LazyThumbnailTask, LazyThumbnailTaskInput};

use self::components::progress_monitor::ProgressMonitor;
use self::components::progress_panel::ProgressPanel;

/// Name of a view that can be displayed
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, AsRefStr)]
pub enum ViewName {
    #[default]
    Nothing, // no view
    Library, // parent of all, month, and year views.
    All,
    Month,
    Year,
    Videos,
    Animated,
    Folders,
    Folder,
    People,
    Person,
    Places,
    Selfies,
}

// FIXME Strum 0.28 changes to EnumString have defeated me :-(
// Please figure out how to go back to using EnumString!
impl FromStr for ViewName {
    type Err = strum::ParseError;

    fn from_str(s: &str) -> ::core::result::Result<ViewName, Self::Err> {
        match s {
            "Nothing" => ::core::result::Result::Ok(ViewName::Nothing),
            "Library" => ::core::result::Result::Ok(ViewName::Library),
            "All" => ::core::result::Result::Ok(ViewName::All),
            "Month" => ::core::result::Result::Ok(ViewName::Month),
            "Year" => ::core::result::Result::Ok(ViewName::Year),
            "Videos" => ::core::result::Result::Ok(ViewName::Videos),
            "Animated" => ::core::result::Result::Ok(ViewName::Animated),
            "Folders" => ::core::result::Result::Ok(ViewName::Folders),
            "Folder" => ::core::result::Result::Ok(ViewName::Folder),
            "People" => ::core::result::Result::Ok(ViewName::People),
            "Person" => ::core::result::Result::Ok(ViewName::Person),
            "Places" => ::core::result::Result::Ok(ViewName::Places),
            "Selfies" => ::core::result::Result::Ok(ViewName::Selfies),
            _ => ::core::result::Result::Err(::strum::ParseError::VariantNotFound),
        }
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, AsRefStr, FromRepr)]
#[repr(u32)]
pub enum FaceDetectionMode {
    /// Disable face detection and person recognition.
    #[default]
    Off,

    // Enable
    On,
}

// FIXME Strum 0.28 changes to EnumString have defeated me :-(
// Please figure out how to go back to using EnumString!
impl FromStr for FaceDetectionMode {
    type Err = strum::ParseError;

    fn from_str(s: &str) -> ::core::result::Result<FaceDetectionMode, Self::Err> {
        match s {
            "Off" => ::core::result::Result::Ok(FaceDetectionMode::Off),
            "On" => ::core::result::Result::Ok(FaceDetectionMode::On),
            _ => ::core::result::Result::Err(::strum::ParseError::VariantNotFound),
        }
    }
}

/// Settings the user can change in the preferences dialog.
/// Should not include any non-preference dialog settings like window size or maximization state.
// Each bool is an independent user-facing preference toggle; grouping them
// into enums would obscure that they are separate on/off switches.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, Default)]
pub struct Settings {
    /// Is selfies view enabled?
    pub show_selfies: bool,

    /// Enable or disable face detection.
    pub face_detection_mode: FaceDetectionMode,

    /// Sorting for albums.
    /// NOTE: doesn't include folder's album.
    pub album_sort: AlbumSort,

    /// Enable processing of Android motion photos.
    pub process_motion_photos: bool,

    /// Has the user completed the onboarding processes to select
    /// the picture library root directory?
    pub is_onboarding_complete: bool,

    /// Base path of pictures directory inside Flatpak sandbox.
    /// Will be under `/run/users/<uid>/docs/<doc-id>/...`
    pub library_base_dir: FlatpakPathBuf,

    /// Should the database be cleaned
    /// <https://github.com/blissd/fotema/issues/301>
    pub should_db_clean: bool,

    /// Generate thumbnails for the entire library in the background?
    /// If disabled, thumbnails are only generated on demand for visible items.
    pub background_thumbnails_enabled: bool,
}

/// Active settings
type SettingsState = Arc<relm4::SharedState<Settings>>;

/// Readiness of thumbnails for visuals, published by the lazy thumbnail task
/// and subscribed to by album views.
type ThumbnailSharedState = Arc<relm4::SharedState<background::thumbnail_state::ThumbnailState>>;

/// Currently visible view
/// This allows a view to know if it is visible or not and to lazily load
/// images into the photo grids. Without lazy loading Fotema will take too long to
/// update its views and GNOME will tell the user "Fotema is not responding" and offer
/// to kill the app :-(
type ActiveView = Arc<relm4::SharedState<ViewName>>;

// Visual items to be shared between various views.
// State is loaded by the `load_library` background task.
type SharedState = Arc<relm4::SharedState<Vec<Arc<fotema_core::Visual>>>>;

/// Handles to the state shared between components at startup. Bundled so the
/// init helpers take one argument instead of a list of clones.
struct StartupContext {
    state: SharedState,
    active_view: ActiveView,
    adaptive_layout: Arc<adaptive::LayoutState>,
    settings_state: SettingsState,
    thumbnail_state: ThumbnailSharedState,
}

pub(super) struct App {
    adaptive_layout: Arc<adaptive::LayoutState>,

    about_dialog: Controller<AboutDialog>,
    preferences_dialog: AsyncController<PreferencesDialog>,

    bootstrap: WorkerController<Bootstrap>,

    // View for first run
    onboard: AsyncController<Onboard>,
    onboard_view: adw::ToolbarView,

    library: Controller<Library>,

    view_nav: AsyncController<ViewNav>,

    show_selfies: bool,
    selfies_page: Controller<Album>,
    videos_page: Controller<Album>,
    motion_page: Controller<Album>,

    /// Album with photos overlayed onto a map
    people_page: Controller<PeopleAlbum>,

    // Album for individual person.
    person_album: Controller<PersonAlbum>,

    /// Album with photos overlayed onto a map
    places_page: Controller<PlacesAlbum>,

    // Grid of folders of photos
    folders_album: Controller<FoldersAlbum>,

    // Album component viewing the Folder view
    folder_view_album: Controller<Album>,

    // Main navigation. Parent of library stack.
    main_navigation: adw::OverlaySplitView,

    // Stack containing Library, Selfies, Folders, etc.
    main_stack: gtk::Stack,

    // Switch between library views and single image view.
    picture_navigation_view: adw::NavigationView,

    // Window header bar
    header_bar: adw::HeaderBar,

    // Activity indicator. Only shown when progress bar is hidden.
    spinner: adw::Spinner,

    bootstrap_progress: Controller<ProgressPanel>,

    // Message banner
    banner: adw::Banner,

    settings_state: SettingsState,

    /// Lazy thumbnail generation worker.
    lazy_thumbnail_task: WorkerController<LazyThumbnailTask>,
}

#[derive(Debug)]
pub(super) enum AppMsg {
    Activate(i32),

    Quit,

    /// Ignore event
    Ignore,

    // Toggle visibility of sidebar
    ToggleSidebar,

    // A sidebar item has been clicked
    SwitchView,

    // Show item.
    View(VisualId, AlbumFilter),

    // Shown item is dismissed.
    ViewHidden,

    ViewFolder(PathBuf),

    ViewGeographicArea(CellIndex),

    ViewPerson(people::Person),

    PersonDeleted,

    PersonRenamed,

    // A background task has started.
    TaskStarted(TaskName),

    // All background bootstrap tasks have completed
    BootstrapCompleted,

    TranscodeAll,

    ScanPicturesForFaces,

    ProcessMotionPhotos,

    // Stop all background tasks
    StopBackgroundTasks,

    // Stopping background tasks is in progress
    StoppingBackgroundTasks,

    // Adapt to layout change
    Adapt(adaptive::Layout),

    /// Settings updated
    SettingsChanged(Settings),

    /// Onboarding process is complete and user has selected the picture base directory
    OnboardDone(PathBuf),
}

relm4::new_action_group!(pub(super) WindowActionGroup, "win");
relm4::new_stateless_action!(PreferencesAction, WindowActionGroup, "preferences");
relm4::new_stateless_action!(AboutAction, WindowActionGroup, "about");

#[relm4::component(pub async)]
impl SimpleAsyncComponent for App {
    type Init = ();
    type Input = AppMsg;
    type Output = ();
    type Widgets = AppWidgets;

    menu! {
        primary_menu: {
            section! {
                &fl!("primary-menu-preferences") => PreferencesAction,
                &fl!("primary-menu-about") => AboutAction,
            }
        }
    }

    view! {
        #[root]
        main_window = adw::ApplicationWindow::new(&main_application()) {
            set_visible: true,

            // See https://linuxphoneapps.org/docs/resources/developer-information/#hardware-specs-to-consider
            // Minimum width has been reduced for https://github.com/blissd/fotema/issues/190
            set_width_request: 240,
            set_height_request: 294,

            connect_close_request[sender] => move |_| {
                sender.input(AppMsg::Quit);
                glib::Propagation::Stop
            },

            add_css_class?: if PROFILE == "Devel" {
                    Some("devel")
                } else {
                    None
                },

            add_breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                500.0,
                adw::LengthUnit::Sp,
            )) {
                add_setter: (&header_bar, "show-title", Some(&false.into())),
                add_setter: (&switcher_bar, "reveal", Some(&true.into())),
                //add_setter: (&main_navigation, "collapsed", &true.into()),
                //add_setter: (&main_navigation, "show-sidebar", &false.into()),
                add_setter: (&spinner, "visible", Some(&true.into())),

                connect_apply => AppMsg::Adapt(adaptive::Layout::Narrow),
                connect_unapply => AppMsg::Adapt(adaptive::Layout::Wide),
            },

            gtk::Box {
                set_orientation: gtk::Orientation::Vertical,

            // Top-level navigation view containing:
            // 1. Navigation view containing stack of pages.
            // 2. Page for displaying a single photo.
            #[local_ref]
            picture_navigation_view -> adw::NavigationView {
                set_pop_on_escape: true,
                connect_popped[sender] => move |_,_| sender.input(AppMsg::ViewHidden),

                // Page for showing main navigation. Such as "Library", "Selfies", etc.
                adw::NavigationPage {

                    #[local_ref]
                    main_navigation -> adw::OverlaySplitView {

                        set_max_sidebar_width: 200.0,

                        #[wrap(Some)]
                        set_sidebar = &adw::NavigationPage {
                            adw::ToolbarView {
                                add_top_bar = &adw::HeaderBar {
                                    pack_end = &gtk::MenuButton {
                                        set_icon_name: "open-menu-symbolic",
                                        set_menu_model: Some(&primary_menu),
                                    }
                                },
                                #[wrap(Some)]
                                set_content = &gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    gtk::StackSidebar {
                                        set_stack: &main_stack,
                                        set_vexpand: true,
                                    },

                                    model.bootstrap_progress.widget(),
                                }
                            }
                        },

                        #[wrap(Some)]
                        set_content = &adw::NavigationPage {
                            adw::ToolbarView {
                                #[local_ref]
                                add_top_bar = &header_bar -> adw::HeaderBar {
                                    set_hexpand: true,
                                    pack_start = &gtk::Button {
                                        set_icon_name: "dock-left-symbolic",
                                        connect_clicked => AppMsg::ToggleSidebar,
                                    },

                                    #[local_ref]
                                    pack_end = &spinner -> adw::Spinner,
                                },

                                // NOTE I would like this to be an adw::ViewStack
                                // so that I could use a adw::ViewSwitcher in the sidebar
                                // that would show icons.
                                // However, adw::ViewSwitch can't display vertically.
                                #[wrap(Some)]
                                set_content = &gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,

                                    #[local_ref]
                                    banner -> adw::Banner {
                                        connect_button_clicked => AppMsg::StopBackgroundTasks,
                                    },

                                    #[local_ref]
                                    main_stack -> gtk::Stack {
                                        connect_visible_child_notify => AppMsg::SwitchView,

                                        add_child = &gtk::Box {
                                            set_orientation: gtk::Orientation::Vertical,
                                            container_add: model.library.widget(),

                                            #[name(switcher_bar)]
                                            adw::ViewSwitcherBar {
                                                set_stack: Some(model.library.widget()),
                                            },
                                        } -> {
                                            set_title: &fl!("library-page"),
                                            set_name: ViewName::Library.as_ref(),

                                            // NOTE gtk::StackSidebar doesn't show icon :-/
                                            set_icon_name: "image-alt-symbolic",
                                        },

                                        add_child = &gtk::Box {
                                            set_orientation: gtk::Orientation::Vertical,
                                            container_add: model.videos_page.widget(),
                                        } -> {
                                            set_title: &fl!("videos-album"),
                                            set_name: ViewName::Videos.as_ref(),
                                            // NOTE gtk::StackSidebar doesn't show icon :-/
                                            set_icon_name: "video-reel-symbolic",
                                        },

                                        add_child = &gtk::Box {
                                            set_orientation: gtk::Orientation::Vertical,
                                            container_add: model.motion_page.widget(),
                                        } -> {
                                            set_title: &fl!("animated-album"),
                                            set_name: ViewName::Animated.as_ref(),
                                            // NOTE gtk::StackSidebar doesn't show icon :-/
                                            set_icon_name: "sonar-symbolic",
                                        },

                                        add_child = &gtk::Box {
                                            set_orientation: gtk::Orientation::Vertical,
                                            container_add: model.people_page.widget(),
                                        } -> {
                                            set_title: &fl!("people-page"),
                                            set_name: ViewName::People.as_ref(),
                                        },

                                        add_child = &gtk::Box {
                                            set_orientation: gtk::Orientation::Vertical,
                                            container_add: model.places_page.widget(),
                                        } -> {
                                            set_title: &fl!("places-page"),
                                            set_name: ViewName::Places.as_ref(),
                                        },

                                        add_child = &gtk::Box {
                                            set_orientation: gtk::Orientation::Vertical,
                                            container_add: model.selfies_page.widget(),
                                        } -> {
                                            set_visible: model.show_selfies,
                                            set_title: &fl!("selfies-album"),
                                            set_name: ViewName::Selfies.as_ref(),
                                            // NOTE gtk::StackSidebar doesn't show icon :-/
                                            set_icon_name: "sentiment-very-satisfied-symbolic",
                                        },

                                        add_child = &adw::NavigationView {
                                            set_pop_on_escape: true,

                                            adw::NavigationPage {
                                                //set_tag: Some("folders"),
                                                //set_title: "Folder",
                                                model.folders_album.widget(),
                                            },
                                        } -> {
                                            set_title: &fl!("folders-album"),
                                            set_name: ViewName::Folders.as_ref(),
                                            // NOTE gtk::StackSidebar doesn't show icon :-/
                                            set_icon_name: "folder-symbolic",
                                        },
                                    },
                                },
                            },
                        },
                    },
                },

                adw::NavigationPage {
                    set_tag: Some("album"),
                    adw::ToolbarView {
                        add_top_bar = &adw::HeaderBar {
                            #[wrap(Some)]
                            set_title_widget = &gtk::Label {
                                set_label: &fl!("folder-album"),
                                add_css_class: "title",
                            }
                        },

                        #[wrap(Some)]
                        set_content = model.folder_view_album.widget(),
                    }
                },

                adw::NavigationPage {
                    set_tag: Some("person_album"),
                    model.person_album.widget(),
                },

                // Page for showing a single photo.
                adw::NavigationPage {
                    set_tag: Some("picture"),
                    model.view_nav.widget(),
                },
            },

            // Hmmm... can the views be refactored so we don't have a separate toolbar view
            // for the onboarding page?
            #[local_ref]
            onboard_view -> adw::ToolbarView {
                set_visible: false,

                add_top_bar = &adw::HeaderBar {
                    /*pack_end = &gtk::MenuButton {
                        set_icon_name: "open-menu-symbolic",
                        set_menu_model: Some(&primary_menu),
                    }*/
                },

                #[wrap(Some)]
                set_content = model.onboard.widget(),
            }
            }
        }
    }

    // Linear wiring of components, widgets, and subscriptions; not easily
    // divided into cohesive helpers, so it stays as one sequence.
    #[allow(clippy::too_many_lines)]
    async fn init(
        _init: Self::Init,
        root: Self::Root,
        sender: AsyncComponentSender<Self>,
    ) -> AsyncComponentParts<Self> {
        let data_dir = glib::user_data_dir().join(APP_ID);
        let _ = std::fs::create_dir_all(&data_dir);

        let cache_dir = glib::user_cache_dir().join(APP_ID);
        let _ = std::fs::create_dir_all(&cache_dir);

        // WARN duplicate thumbnail path calculation in bootstrap.rs
        let thumbnail_dir = glib::user_cache_dir()
            .join(APP_ID) // Remove to use standard XDG thumbnail path
            .join("thumbnails");

        let thumbnailer = Rc::new(Thumbnailer::build(&thumbnail_dir));

        let db_path = data_dir.join("pictures.sqlite");

        let con = database::setup(&db_path).expect("Must be able to open database");
        let con = Arc::new(Mutex::new(con));

        let people_repo = people::Repository::open(&cache_dir, &data_dir, con.clone()).unwrap();

        let state = SharedState::new(relm4::SharedState::new());
        let active_view = ActiveView::new(relm4::SharedState::new());
        let adaptive_layout = Arc::new(adaptive::LayoutState::new());

        let settings_state = SettingsState::new(relm4::SharedState::new());
        match App::load_settings().await {
            std::result::Result::Ok(settings) => {
                info!("Loaded settings: {:?}", settings);
                *settings_state.write() = settings;
            }
            Err(e) => error!("Failed loading settings: {}", e),
        }

        let thumbnail_state: ThumbnailSharedState = Arc::new(relm4::SharedState::new());

        let startup_ctx = StartupContext {
            state: state.clone(),
            active_view: active_view.clone(),
            adaptive_layout: adaptive_layout.clone(),
            settings_state: settings_state.clone(),
            thumbnail_state: thumbnail_state.clone(),
        };

        let photo_thumbnailer =
            fotema_core::photo::PhotoThumbnailer::build((*thumbnailer).clone()).unwrap();
        let video_thumbnailer =
            fotema_core::video::VideoThumbnailer::build((*thumbnailer).clone()).unwrap();

        let lazy_thumbnail_task = LazyThumbnailTask::builder()
            .detach_worker((
                con.clone(),
                photo_thumbnailer,
                video_thumbnailer,
                state.clone(),
                thumbnail_state.clone(),
            ))
            .detach();

        let lazy_thumbnail_sender = lazy_thumbnail_task.sender().clone();

        // Everything an album view needs to display and lazily generate
        // thumbnails; cloned into each album's init tuple.
        let thumb_ctx =
            thumbnail_grid::ThumbnailContext::new(thumbnailer.clone(), lazy_thumbnail_sender);

        settings_state.subscribe(sender.input_sender(), |settings| {
            AppMsg::SettingsChanged(settings.clone())
        });

        let bootstrap_progress_monitor: Reducer<ProgressMonitor> = Reducer::new();
        let bootstrap_progress_monitor = Arc::new(bootstrap_progress_monitor);

        let bootstrap_progress = self::components::progress_panel::ProgressPanel::builder()
            .launch(bootstrap_progress_monitor.clone())
            .detach();

        let bootstrap = Bootstrap::builder()
            .detach_worker((
                con.clone(),
                state.clone(),
                settings_state.clone(),
                bootstrap_progress_monitor.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                BootstrapOutput::TaskStarted(msg) => AppMsg::TaskStarted(msg),
                BootstrapOutput::Completed => AppMsg::BootstrapCompleted,
                BootstrapOutput::Stopping => AppMsg::StoppingBackgroundTasks,
            });

        let onboard =
            Onboard::builder()
                .launch(())
                .forward(sender.input_sender(), |msg| match msg {
                    OnboardOutput::Done(pic_base_dir) => AppMsg::OnboardDone(pic_base_dir),
                });

        let onboard_view = adw::ToolbarView::new();

        let library = Library::builder()
            .launch((
                state.clone(),
                active_view.clone(),
                adaptive_layout.clone(),
                thumb_ctx.clone(),
                thumbnail_state.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                LibraryOutput::View(id) => AppMsg::View(id, AlbumFilter::All),
            });

        settings_state.subscribe(library.sender(), |settings| {
            LibraryInput::Sort(settings.album_sort)
        });

        let view_nav = ViewNav::builder()
            .launch((
                state.clone(),
                bootstrap_progress_monitor,
                adaptive_layout.clone(),
                people_repo.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                ViewNavOutput::TranscodeAll => AppMsg::TranscodeAll,
            });

        settings_state.subscribe(view_nav.sender(), |settings| {
            ViewNavInput::Sort(settings.album_sort)
        });

        let selfies_page = init_album_page(
            &startup_ctx,
            thumb_ctx.clone(),
            sender.input_sender(),
            ViewName::Selfies,
            AlbumFilter::Selfies,
        );
        let show_selfies = AppWidgets::show_selfies();

        let motion_page = init_album_page(
            &startup_ctx,
            thumb_ctx.clone(),
            sender.input_sender(),
            ViewName::Animated,
            AlbumFilter::Motion,
        );
        let videos_page = init_album_page(
            &startup_ctx,
            thumb_ctx.clone(),
            sender.input_sender(),
            ViewName::Videos,
            AlbumFilter::Videos,
        );
        let people_page = init_people_page(&startup_ctx, &people_repo, sender.input_sender());
        let person_album = init_person_album(
            &startup_ctx,
            &people_repo,
            &thumb_ctx,
            sender.input_sender(),
        );
        let places_page = init_places_page(&startup_ctx, &thumb_ctx, sender.input_sender());
        let folders_album = init_folders_album(&startup_ctx, &thumb_ctx, sender.input_sender());

        // The Album component viewing the Folder view name, distinct from
        // the FoldersAlbum component (folders_album) above.
        let folder_view_album = init_album_page(
            &startup_ctx,
            thumb_ctx.clone(),
            sender.input_sender(),
            ViewName::Folder,
            AlbumFilter::None,
        );
        let about_dialog = AboutDialog::builder().launch(root.clone()).detach();

        let preferences_dialog = PreferencesDialog::builder()
            .launch((settings_state.clone(), root.clone()))
            .forward(sender.input_sender(), |msg| match msg {
                PreferencesOutput::EnableFaceDetection => AppMsg::ScanPicturesForFaces,
                PreferencesOutput::ProcessMotionPhotos => AppMsg::ProcessMotionPhotos,
            });

        let (picture_navigation_view, main_navigation, main_stack, header_bar, spinner, banner) =
            create_main_widgets();

        let model = Self {
            adaptive_layout,
            bootstrap,

            about_dialog,
            preferences_dialog,

            onboard,
            onboard_view: onboard_view.clone(),

            library,

            view_nav,
            motion_page,
            videos_page,
            people_page,
            person_album,
            places_page,
            selfies_page,
            show_selfies,
            folders_album,
            folder_view_album,

            main_navigation: main_navigation.clone(),
            main_stack: main_stack.clone(),

            picture_navigation_view: picture_navigation_view.clone(),
            header_bar: header_bar.clone(),
            spinner: spinner.clone(),

            bootstrap_progress,

            banner: banner.clone(),

            settings_state: settings_state.clone(),

            lazy_thumbnail_task,
        };

        let widgets = view_output!();

        register_window_actions(&model, &widgets);

        widgets.load_window_size();

        // Get startup window size and propagate so all components have correct narrow/wide layout.
        sender.input(AppMsg::Activate(widgets.main_window.default_width()));

        {
            let settings = settings_state.read();
            apply_onboarding_gate(
                &model,
                &sender,
                settings.is_onboarding_complete && settings.library_base_dir.exists(),
                settings.library_base_dir.sandbox_path.clone(),
            );
        }

        AsyncComponentParts { model, widgets }
    }

    async fn update(&mut self, message: Self::Input, sender: AsyncComponentSender<Self>) {
        match message {
            AppMsg::Activate(width) => {
                if width >= 500 {
                    sender.input(AppMsg::Adapt(adaptive::Layout::Wide));
                } else {
                    sender.input(AppMsg::Adapt(adaptive::Layout::Narrow));
                }
            }
            AppMsg::Quit => main_application().quit(),
            AppMsg::Ignore => {
                // info!("Intentionally ignoring a message");
            }
            AppMsg::SettingsChanged(settings) => {
                if let Err(e) = App::save_settings(&settings) {
                    error!("Failed to save settings: {}", e);
                }
            }
            AppMsg::ToggleSidebar => {
                let show = self.main_navigation.shows_sidebar();
                self.main_navigation.set_show_sidebar(!show);

                // FIXME refactor model to not store a bunch of widgets and instead
                // have some enums to represent current app states.
                let task_running = self.banner.is_revealed();
                self.spinner.set_visible(show && task_running);
            }
            AppMsg::SwitchView => {
                let child = self.main_stack.visible_child();
                let child_name = self
                    .main_stack
                    .visible_child_name()
                    .and_then(|x| ViewName::from_str(x.as_str()).ok())
                    .unwrap_or(ViewName::Nothing);

                self.update_header_title(child.as_ref(), child_name);

                // figure out which view to activate
                self.activate_view(child_name);
            }
            AppMsg::View(visual_id, filter) => {
                // Send message to show image
                self.view_nav.emit(ViewNavInput::View(visual_id, filter));

                // Display navigation page for viewing an individual photo.
                self.picture_navigation_view.push_by_tag("picture");
            }
            AppMsg::ViewHidden => {
                self.view_nav.emit(ViewNavInput::Hidden);
            }
            AppMsg::ViewFolder(path) => {
                self.show_folder_album(AlbumFilter::Folder(path));
            }
            AppMsg::ViewGeographicArea(cell_index) => {
                self.show_folder_album(AlbumFilter::GeographicArea(cell_index));
            }
            AppMsg::ViewPerson(person) => {
                self.show_person_album(person);
            }
            AppMsg::PersonDeleted => {
                self.picture_navigation_view.pop();
                self.people_page.emit(PeopleAlbumInput::Refresh);
            }
            AppMsg::PersonRenamed => {
                self.people_page.emit(PeopleAlbumInput::Refresh);
            }
            AppMsg::TaskStarted(task_name) => {
                self.start_banner(&task_name);
            }
            AppMsg::BootstrapCompleted => {
                info!("Bootstrap completed.");
                self.spinner.set_visible(false);
                self.banner.set_revealed(false);
            }
            AppMsg::TranscodeAll => {
                info!("Transcode all");
                self.bootstrap.emit(BootstrapInput::TranscodeAll);
            }
            AppMsg::ScanPicturesForFaces => {
                info!("Scan pictures for faces");
                self.bootstrap.emit(BootstrapInput::ScanPicturesForFaces);
            }
            AppMsg::ProcessMotionPhotos => {
                info!("Process motion photos");
                self.bootstrap.emit(BootstrapInput::ProcessMotionPhotos);
            }
            AppMsg::StopBackgroundTasks => {
                self.stop_background_tasks();
            }
            AppMsg::StoppingBackgroundTasks => {
                info!("Background tasks are stopping.");
                self.banner.set_button_label(None);
                self.banner.set_title(&fl!("banner-stopping"));
            }
            AppMsg::Adapt(layout) => {
                self.adapt_layout(layout);
            }
            AppMsg::OnboardDone(library_base_dir) => {
                self.complete_onboarding(library_base_dir).await;
            }
        }
    }

    fn shutdown(&mut self, widgets: &mut Self::Widgets, _output: relm4::Sender<Self::Output>) {
        widgets.save_window_size().unwrap();
    }
}

impl App {
    pub async fn load_settings() -> Result<Settings> {
        info!("Loading settings");

        let gio_settings = gio::Settings::new(APP_ID);

        let pic_base_dir: PathBuf =
            path_encoding::from_base64(&gio_settings.string("pictures-base-dir-b64").into())?;

        let library_base_dir = host_path::host_path(&pic_base_dir)
            .await
            .unwrap_or(FlatpakPathBuf::build(&pic_base_dir, &pic_base_dir));

        Ok(Settings {
            show_selfies: gio_settings.boolean("show-selfies"),
            process_motion_photos: gio_settings.boolean("process-motion-photos"),
            face_detection_mode: FaceDetectionMode::from_str(
                &gio_settings.string("face-detection-mode"),
            )
            .unwrap_or(FaceDetectionMode::Off),
            album_sort: AlbumSort::from_str(&gio_settings.string("album-sort"))
                .unwrap_or(AlbumSort::Ascending),
            is_onboarding_complete: gio_settings.boolean("onboarding-complete"),
            library_base_dir,
            should_db_clean: gio_settings.boolean("should-db-clean"),
            background_thumbnails_enabled: gio_settings.boolean("background-thumbnails-enabled"),
        })
    }

    pub fn save_settings(settings: &Settings) -> Result<()> {
        info!("Saving settings");
        let gio_settings = gio::Settings::new(APP_ID);
        gio_settings.set_boolean("show-selfies", settings.show_selfies)?;
        gio_settings.set_boolean("process-motion-photos", settings.process_motion_photos)?;
        gio_settings.set_string("face-detection-mode", settings.face_detection_mode.as_ref())?;
        gio_settings.set_string("album-sort", settings.album_sort.as_ref())?;
        gio_settings.set_boolean("onboarding-complete", settings.is_onboarding_complete)?;
        gio_settings.set_string(
            "pictures-base-dir-b64",
            &path_encoding::to_base64(&settings.library_base_dir.sandbox_path),
        )?;
        gio_settings.set_boolean("should-db-clean", settings.should_db_clean)?;
        gio_settings.set_boolean(
            "background-thumbnails-enabled",
            settings.background_thumbnails_enabled,
        )?;
        Ok(())
    }

    /// Shows the folder album filtered to `filter` and navigates to it.
    fn show_folder_album(&self, filter: AlbumFilter) {
        self.folder_view_album.emit(AlbumInput::Activate);
        self.folder_view_album.emit(AlbumInput::Filter(filter));
        self.picture_navigation_view.push_by_tag("album");
    }

    /// Reveals the background-task banner with a stop button and the title
    /// for the task that just started.
    fn start_banner(&self, task_name: &TaskName) {
        self.spinner
            .set_visible(!self.main_navigation.shows_sidebar());
        self.banner.set_revealed(true);
        self.banner
            .set_button_label(Some(&fl!("banner-button-stop", "label")));

        self.set_banner_title(task_name);
    }

    /// Sets the banner's stop button and title, then tells the bootstrap
    /// component to stop all background tasks.
    fn stop_background_tasks(&self) {
        info!("Stop all background tasks");
        self.banner.set_button_label(None);
        self.banner.set_title(&fl!("banner-stopping"));
        self.bootstrap.emit(BootstrapInput::Stop);
    }

    /// Adapts the layout between narrow (collapsed navigation, no sidebar)
    /// and wide (expanded navigation, sidebar restored).
    fn adapt_layout(&self, layout: adaptive::Layout) {
        match layout {
            adaptive::Layout::Narrow => {
                self.main_navigation.set_collapsed(true);
                self.main_navigation.set_show_sidebar(false);
            }
            adaptive::Layout::Wide => {
                let show = self.main_navigation.shows_sidebar();
                self.main_navigation.set_collapsed(false);
                self.main_navigation.set_show_sidebar(show);
            }
        }

        // Notify of a change of layout.
        *self.adaptive_layout.write() = layout;
    }

    /// Marks onboarding complete with the chosen library directory, configures
    /// the background tasks, and switches to the main view.
    async fn complete_onboarding(&self, library_base_dir: std::path::PathBuf) {
        let mut settings = self.settings_state.read().clone();
        settings.is_onboarding_complete = true;
        settings.library_base_dir = host_path::host_path(&library_base_dir)
            .await
            .unwrap_or(FlatpakPathBuf::build(&library_base_dir, &library_base_dir));
        *self.settings_state.write() = settings.clone();

        self.bootstrap
            .emit(BootstrapInput::Configure(settings.library_base_dir.clone()));
        self.lazy_thumbnail_task
            .sender()
            .emit(LazyThumbnailTaskInput::Configure(
                settings.library_base_dir.clone(),
            ));
        self.picture_navigation_view.set_visible(true);
        self.onboard_view.set_visible(false);
    }

    /// Shows a person's album and navigates to it.
    fn show_person_album(&self, person: people::model::Person) {
        info!("Viewing person: {}", person.person_id);
        self.person_album.emit(PersonAlbumInput::Activate);
        self.person_album.emit(PersonAlbumInput::View(person));
        self.picture_navigation_view.push_by_tag("person_album");
    }

    /// Sets the header bar's title widget: a wide view switcher on the
    /// library page, otherwise a label with the stack page's title.
    fn update_header_title(&self, child: Option<&gtk::Widget>, child_name: ViewName) {
        if child_name == ViewName::Library {
            let vs = adw::ViewSwitcher::builder()
                .stack(self.library.widget())
                .policy(adw::ViewSwitcherPolicy::Wide)
                .build();
            self.header_bar.set_title_widget(Some(&vs));
        } else if let Some(child) = child {
            let page = self.main_stack.page(child);
            let title = page.title().map(|x| x.to_string());
            let title = title.map(|text| {
                gtk::Label::builder()
                    .label(text)
                    .css_classes(["title"])
                    .build()
            });
            self.header_bar.set_title_widget(title.as_ref());
        }
    }

    /// Emits the activation message appropriate for the visible view.
    fn activate_view(&self, child_name: ViewName) {
        match child_name {
            ViewName::Library | ViewName::All | ViewName::Month | ViewName::Year => {
                // Note that we'll only won't get All, Month, and Year activations
                // here, they are handled in the Library view. However, we must handle
                // the enums for completeness.
                self.library.emit(LibraryInput::Activate);
            }
            ViewName::Videos => self.videos_page.emit(AlbumInput::Activate),
            ViewName::Selfies => self.selfies_page.emit(AlbumInput::Activate),
            ViewName::Animated => self.motion_page.emit(AlbumInput::Activate),
            ViewName::Folders => self.folders_album.emit(FoldersAlbumInput::Activate),
            ViewName::Folder => self.folder_view_album.emit(AlbumInput::Activate),
            ViewName::People => self.people_page.emit(PeopleAlbumInput::Activate),
            ViewName::Person => self.person_album.emit(PersonAlbumInput::Activate),
            ViewName::Places => self.places_page.emit(PlacesAlbumInput::Activate),
            ViewName::Nothing => warn!("Nothing activated... which should not happen"),
        }
    }

    /// Shows the background-task banner with a title describing the task that
    /// just started. Load, tidy, and migrate run silently.
    fn set_banner_title(&self, task_name: &TaskName) {
        match task_name {
            TaskName::LoadLibrary | TaskName::Tidy | TaskName::Migrate => {
                // Show nothing
            }
            TaskName::Scan => {
                self.banner.set_title(&fl!("banner-scan-library"));
            }
            TaskName::EnrichPhoto => {
                self.banner.set_title(&fl!("banner-metadata-photos"));
            }
            TaskName::EnrichVideo => {
                self.banner.set_title(&fl!("banner-metadata-videos"));
            }
            TaskName::MotionPhoto => {
                self.banner.set_title(&fl!("banner-extract-motion-photos"));
            }
            TaskName::Thumbnail(ThumbnailType::Photo) => {
                self.banner.set_title(&fl!("banner-thumbnails-photos"));
            }
            TaskName::Thumbnail(ThumbnailType::Video) => {
                self.banner.set_title(&fl!("banner-thumbnails-videos"));
            }
            TaskName::Thumbnail(ThumbnailType::Face) => {
                self.banner.set_title(&fl!("banner-face-thumbnails"));
            }
            TaskName::DetectFaces => {
                self.banner.set_title(&fl!("banner-detect-faces-photos"));
            }
            TaskName::RecognizeFaces => {
                self.banner.set_title(&fl!("banner-recognize-faces-photos"));
            }
            TaskName::CleanPhoto => {
                self.banner.set_title(&fl!("banner-clean-photos"));
            }
            TaskName::CleanVideo => {
                self.banner.set_title(&fl!("banner-clean-videos"));
            }
            TaskName::Transcode => {
                self.banner.set_title(&fl!("banner-convert-videos"));
            }
        }
    }
}

impl AppWidgets {
    fn show_selfies() -> bool {
        let settings = gio::Settings::new(APP_ID);
        settings.boolean("show-selfies")
    }

    fn save_window_size(&self) -> Result<(), glib::BoolError> {
        let settings = gio::Settings::new(APP_ID);
        let (width, height) = self.main_window.default_size();

        settings.set_int("window-width", width)?;
        settings.set_int("window-height", height)?;

        settings.set_boolean("is-maximized", self.main_window.is_maximized())?;

        std::result::Result::Ok(())
    }

    fn load_window_size(&self) {
        let settings = gio::Settings::new(APP_ID);

        let width = settings.int("window-width");
        let height = settings.int("window-height");
        let is_maximized = settings.boolean("is-maximized");

        self.main_window.set_default_size(width, height);

        if is_maximized {
            self.main_window.maximize();
        }
    }
}

/// Launches an Album component for a view name and filter, and wires its
/// state, layout, sort, and thumbnail subscriptions.
fn init_album_page(
    startup_ctx: &StartupContext,
    thumb_ctx: thumbnail_grid::ThumbnailContext,
    app_input: &relm4::Sender<AppMsg>,
    view_name: ViewName,
    filter: AlbumFilter,
) -> Controller<Album> {
    let page = Album::builder()
        .launch((
            startup_ctx.state.clone(),
            startup_ctx.active_view.clone(),
            view_name,
            filter,
            thumb_ctx,
        ))
        .forward(app_input, |msg| match msg {
            AlbumOutput::Selected(id, filter) => AppMsg::View(id, filter),
            AlbumOutput::ScrollOffset(_) => AppMsg::Ignore,
        });

    startup_ctx
        .state
        .subscribe(page.sender(), |_| AlbumInput::Refresh);
    startup_ctx
        .adaptive_layout
        .subscribe(page.sender(), |layout| AlbumInput::Adapt(*layout));
    startup_ctx
        .settings_state
        .subscribe(page.sender(), |settings| {
            AlbumInput::Sort(settings.album_sort)
        });
    startup_ctx.thumbnail_state.subscribe(page.sender(), |st| {
        AlbumInput::ThumbnailStateChanged(st.clone())
    });

    page
}

/// Launches the people album component and wires its layout subscription.
fn init_people_page(
    startup_ctx: &StartupContext,
    people_repo: &people::Repository,
    app_input: &relm4::Sender<AppMsg>,
) -> Controller<PeopleAlbum> {
    let page = PeopleAlbum::builder()
        .launch((
            people_repo.clone(),
            startup_ctx.active_view.clone(),
            startup_ctx.settings_state.clone(),
        ))
        .forward(app_input, |msg| match msg {
            PeopleAlbumOutput::Selected(person) => AppMsg::ViewPerson(person),
            PeopleAlbumOutput::EnableFaceDetection => AppMsg::ScanPicturesForFaces,
        });

    startup_ctx
        .adaptive_layout
        .subscribe(page.sender(), |layout| PeopleAlbumInput::Adapt(*layout));

    page
}

/// Launches the individual person's album component and wires its state,
/// layout, sort, and thumbnail subscriptions.
fn init_person_album(
    startup_ctx: &StartupContext,
    people_repo: &people::Repository,
    thumb_ctx: &thumbnail_grid::ThumbnailContext,
    app_input: &relm4::Sender<AppMsg>,
) -> Controller<PersonAlbum> {
    let album = PersonAlbum::builder()
        .launch((
            startup_ctx.state.clone(),
            people_repo.clone(),
            startup_ctx.active_view.clone(),
            thumb_ctx.clone(),
        ))
        .forward(app_input, |msg| match msg {
            PersonAlbumOutput::Selected(id, filter) => AppMsg::View(id, filter),
            PersonAlbumOutput::Deleted => AppMsg::PersonDeleted,
            PersonAlbumOutput::Renamed => AppMsg::PersonRenamed,
        });

    startup_ctx
        .state
        .subscribe(album.sender(), |_| PersonAlbumInput::Refresh);
    startup_ctx
        .adaptive_layout
        .subscribe(album.sender(), |layout| PersonAlbumInput::Adapt(*layout));
    startup_ctx
        .settings_state
        .subscribe(album.sender(), |settings| {
            PersonAlbumInput::Sort(settings.album_sort)
        });
    startup_ctx.thumbnail_state.subscribe(album.sender(), |st| {
        PersonAlbumInput::ThumbnailStateChanged(st.clone())
    });

    album
}

/// Launches the places album component and wires its state, layout, and
/// thumbnail subscriptions.
fn init_places_page(
    startup_ctx: &StartupContext,
    thumb_ctx: &thumbnail_grid::ThumbnailContext,
    app_input: &relm4::Sender<AppMsg>,
) -> Controller<PlacesAlbum> {
    let page = PlacesAlbum::builder()
        .launch((
            startup_ctx.state.clone(),
            startup_ctx.active_view.clone(),
            thumb_ctx.clone(),
        ))
        .forward(app_input, |msg| match msg {
            PlacesAlbumOutput::View(visual_id) => {
                AppMsg::View(visual_id.clone(), AlbumFilter::One(visual_id))
            }
            PlacesAlbumOutput::GeographicArea(cell_index) => AppMsg::ViewGeographicArea(cell_index),
        });

    startup_ctx
        .state
        .subscribe(page.sender(), |_| PlacesAlbumInput::Refresh);
    startup_ctx.thumbnail_state.subscribe(page.sender(), |st| {
        PlacesAlbumInput::ThumbnailStateChanged(st.clone())
    });
    startup_ctx
        .adaptive_layout
        .subscribe(page.sender(), |layout| PlacesAlbumInput::Adapt(*layout));

    page
}

/// Launches the folders album component and wires its state, layout, and
/// thumbnail subscriptions.
fn init_folders_album(
    startup_ctx: &StartupContext,
    thumb_ctx: &thumbnail_grid::ThumbnailContext,
    app_input: &relm4::Sender<AppMsg>,
) -> Controller<FoldersAlbum> {
    let album = FoldersAlbum::builder()
        .launch((
            startup_ctx.state.clone(),
            startup_ctx.active_view.clone(),
            thumb_ctx.clone(),
        ))
        .forward(app_input, |msg| match msg {
            FoldersAlbumOutput::FolderSelected(path) => AppMsg::ViewFolder(path),
        });

    startup_ctx
        .state
        .subscribe(album.sender(), |_| FoldersAlbumInput::Refresh);
    startup_ctx.thumbnail_state.subscribe(album.sender(), |st| {
        FoldersAlbumInput::ThumbnailStateChanged(st.clone())
    });
    startup_ctx
        .adaptive_layout
        .subscribe(album.sender(), |layout| FoldersAlbumInput::Adapt(*layout));

    album
}

/// Creates the main window chrome widgets: the picture navigation view, the
/// overlay navigation, the main stack, header bar, spinner, and banner.
#[allow(clippy::type_complexity)]
fn create_main_widgets() -> (
    adw::NavigationView,
    adw::OverlaySplitView,
    gtk::Stack,
    adw::HeaderBar,
    adw::Spinner,
    adw::Banner,
) {
    let picture_navigation_view = adw::NavigationView::builder().build();

    let main_navigation = adw::OverlaySplitView::builder().build();

    let main_stack = gtk::Stack::new();

    let header_bar = adw::HeaderBar::new();

    let spinner = adw::Spinner::builder().visible(false).build();

    let banner = adw::Banner::builder()
        .button_label(fl!("banner-button-stop", "label"))
        .tooltip_text(fl!("banner-button-stop", "tooltip"))
        .build();

    (
        picture_navigation_view,
        main_navigation,
        main_stack,
        header_bar,
        spinner,
        banner,
    )
}

/// Registers the window-level actions (About and Preferences dialogs).
fn register_window_actions(model: &App, widgets: &AppWidgets) {
    let mut actions = RelmActionGroup::<WindowActionGroup>::new();

    let about_action = {
        let sender = model.about_dialog.sender().clone();
        RelmAction::<AboutAction>::new_stateless(move |_| {
            sender.send(()).unwrap();
        })
    };

    let preferences_action = {
        let sender = model.preferences_dialog.sender().clone();
        RelmAction::<PreferencesAction>::new_stateless(move |_| {
            sender.send(PreferencesInput::Present).unwrap();
        })
    };

    actions.add_action(about_action);
    actions.add_action(preferences_action);

    actions.register_for_widget(&widgets.main_window);
}

/// Shows either the main picture view or the onboarding view, depending on
/// whether onboarding is complete and the library directory exists. Fires
/// the completion message when skipping onboarding.
fn apply_onboarding_gate(
    model: &App,
    sender: &AsyncComponentSender<App>,
    is_onboarding_complete: bool,
    library_base_dir: std::path::PathBuf,
) {
    if is_onboarding_complete {
        model.picture_navigation_view.set_visible(true);
        model.onboard_view.set_visible(false);
        sender.input(AppMsg::OnboardDone(library_base_dir));
    } else {
        model.picture_navigation_view.set_visible(false);
        model.onboard_view.set_visible(true);
    }
}
