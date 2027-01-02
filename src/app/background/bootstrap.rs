// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later
use relm4::{
    Component, ComponentSender, Worker, WorkerController, gtk::glib, shared_state::Reducer,
};

use crate::app::Settings;
use crate::config::APP_ID;
use fotema_core::FlatpakPathBuf;
use fotema_core::Scanner;
use fotema_core::database;
use fotema_core::people;
use fotema_core::people::migrate::Migrate;
use fotema_core::photo;
use fotema_core::thumbnailify::Thumbnailer;
use fotema_core::video;
use fotema_core::visual;

use std::result::Result::Ok;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use tracing::{error, info, warn};

use anyhow;

use super::{
    library_scan_task::{LibraryScanTask, LibraryScanTaskInput, LibraryScanTaskOutput},
    load_library_task::{LoadLibraryTask, LoadLibraryTaskInput, LoadLibraryTaskOutput},
    metadata_enrich_task::{MetadataEnrichTask, MetadataEnrichTaskInput, MetadataEnrichTaskOutput},
    migrate_task::{MigrateTask, MigrateTaskInput, MigrateTaskOutput},
    person_thumbnail_task::{
        PersonThumbnailTask, PersonThumbnailTaskInput, PersonThumbnailTaskOutput,
    },
    photo_clean_task::{PhotoCleanTask, PhotoCleanTaskInput, PhotoCleanTaskOutput},
    photo_detect_faces_task::{
        PhotoDetectFacesTask, PhotoDetectFacesTaskInput, PhotoDetectFacesTaskOutput,
    },
    photo_extract_motion_task::{
        PhotoExtractMotionTask, PhotoExtractMotionTaskInput, PhotoExtractMotionTaskOutput,
    },
    photo_recognize_faces_task::{
        PhotoRecognizeFacesTask, PhotoRecognizeFacesTaskInput, PhotoRecognizeFacesTaskOutput,
    },
    photo_thumbnail_task::{PhotoThumbnailTask, PhotoThumbnailTaskInput, PhotoThumbnailTaskOutput},
    tidy_task::{TidyTask, TidyTaskInput, TidyTaskOutput},
    video_clean_task::{VideoCleanTask, VideoCleanTaskInput, VideoCleanTaskOutput},
    video_thumbnail_task::{VideoThumbnailTask, VideoThumbnailTaskInput, VideoThumbnailTaskOutput},
    video_transcode_task::{VideoTranscodeTask, VideoTranscodeTaskInput, VideoTranscodeTaskOutput},
};

use crate::app::FaceDetectionMode;
use crate::app::SettingsState;
use crate::app::SharedState;

use crate::app::components::progress_monitor::ProgressMonitor;

// Re-export so callers can treat this as part of the bootstrap API.
pub use crate::app::components::progress_monitor::ThumbnailType;

/// Tracks the lifecycle of background tasks as they are queued, started, and
/// completed. Similar to `progress_monitor::MonitorTaskName`, which names tasks
/// for display; the `From` impl below maps every variant so drift between the
/// two enums is caught at compile time.
#[derive(Debug)]
pub enum TaskName {
    LoadLibrary,
    Scan,
    Enrich,
    MotionPhoto,
    Thumbnail(ThumbnailType),
    CleanPhoto,
    CleanVideo,
    DetectFaces,
    RecognizeFaces,
    Transcode,
    Tidy,
    Migrate,
}

impl From<TaskName> for crate::app::components::progress_monitor::MonitorTaskName {
    fn from(task_name: TaskName) -> Self {
        use crate::app::components::progress_monitor::MonitorTaskName;
        match task_name {
            TaskName::LoadLibrary => MonitorTaskName::LoadLibrary,
            TaskName::Scan => MonitorTaskName::Scan,
            TaskName::Enrich => MonitorTaskName::Enrich,
            TaskName::MotionPhoto => MonitorTaskName::MotionPhoto,
            TaskName::Thumbnail(t) => MonitorTaskName::Thumbnail(t),
            TaskName::CleanPhoto => MonitorTaskName::CleanPhoto,
            TaskName::CleanVideo => MonitorTaskName::CleanVideo,
            TaskName::DetectFaces => MonitorTaskName::DetectFaces,
            TaskName::RecognizeFaces => MonitorTaskName::RecognizeFaces,
            TaskName::Transcode => MonitorTaskName::Transcode,
            TaskName::Tidy => MonitorTaskName::Tidy,
            TaskName::Migrate => MonitorTaskName::Migrate,
        }
    }
}

#[derive(Debug)]
pub enum BootstrapInput {
    /// Configure the pictures library root and host path
    Configure(FlatpakPathBuf),

    /// Settings updated
    SettingsUpdated(Settings),

    /// Start the initial background processes for setting up Fotema.
    Start,

    // Stop all background tasks
    Stop,

    /// No more tasks running
    Stopped,

    ScanPicturesForFaces,

    /// Queue task for transcoding videos
    TranscodeAll,

    /// Queue task for processing motion photos
    ProcessMotionPhotos,

    /// A background task has started.
    TaskStarted(TaskName),

    /// A background task has completed.
    /// usize is count of processed items.
    TaskCompleted(TaskName, Option<usize>),
}

#[derive(Debug)]
pub enum BootstrapOutput {
    // Show banner message and start spinner
    TaskStarted(TaskName),

    // Bootstrap process has completed.
    Completed,

    // Tasks are in the process of stopping
    Stopping,
}

type Task = dyn Fn() + Send + Sync;

/// Format a duration for the bootstrap timing report: one decimal place in
/// seconds (e.g. "1.4s", "0.0s").
fn fmt_duration(duration: Duration) -> String {
    format!("{:.1}s", duration.as_secs_f32())
}

/// All controllers for running background tasks.
/// TODO: figure out why have a I used Arc here. Can it go?
pub struct Controllers {
    started_at: Option<Instant>,

    /// When the currently-running task emitted `TaskStarted`, for per-stage timing.
    task_started_at: Option<Instant>,

    /// Completed tasks in order with their durations, for a summary report at the
    /// end of bootstrap.
    task_durations: Vec<(TaskName, Duration)>,

    settings_state: SettingsState,

    // Stop background tasks.
    stop: Arc<AtomicBool>,

    /// Whether a background task has updated some library state and the library should be reloaded.
    library_stale: Arc<AtomicBool>,

    load_library_task: Arc<WorkerController<LoadLibraryTask>>,
    library_scan_task: Arc<WorkerController<LibraryScanTask>>,

    metadata_enrich_task: Arc<WorkerController<MetadataEnrichTask>>,

    photo_clean_task: Arc<WorkerController<PhotoCleanTask>>,
    video_clean_task: Arc<WorkerController<VideoCleanTask>>,

    photo_thumbnail_task: Arc<WorkerController<PhotoThumbnailTask>>,
    video_thumbnail_task: Arc<WorkerController<VideoThumbnailTask>>,

    photo_extract_motion_task: Arc<WorkerController<PhotoExtractMotionTask>>,

    photo_detect_faces_task: Arc<WorkerController<PhotoDetectFacesTask>>,
    photo_recognize_faces_task: Arc<WorkerController<PhotoRecognizeFacesTask>>,

    video_transcode_task: Arc<WorkerController<VideoTranscodeTask>>,

    tidy_task: Arc<WorkerController<TidyTask>>,
    migrate_task: Arc<WorkerController<MigrateTask>>,
    person_thumbnail_task: Arc<WorkerController<PersonThumbnailTask>>,

    /// Pending ordered tasks to process
    /// Wow... figuring out a type signature that would compile was a nightmare.
    pending_tasks: Arc<Mutex<VecDeque<Box<Task>>>>,

    // Is a task currently running?
    is_running: bool,
}

impl Controllers {
    // Signature mirrors relm4 component update conventions: the message is
    // consumed by the dispatcher.
    #[allow(clippy::needless_pass_by_value)]
    fn update(&mut self, msg: BootstrapInput, sender: ComponentSender<Bootstrap>) {
        // This match block coordinates the background tasks launched immediately after
        // the app starts up.
        match msg {
            BootstrapInput::Start => {
                info!("Start");
                self.started_at = Some(Instant::now());

                if let Ok(mut tasks) = self.pending_tasks.lock() {
                    if let Some(task) = tasks.pop_front() {
                        self.is_running = true;
                        task();
                    } else {
                        self.is_running = false;
                        let _ = sender.output(BootstrapOutput::Completed);
                    }
                }
            }
            BootstrapInput::ScanPicturesForFaces => {
                info!("Queueing task to scan all pictures for faces");
                self.add_task_photo_detect_faces();
                self.add_task_photo_recognize_faces();
                self.run_if_idle();
            }
            BootstrapInput::TranscodeAll => {
                info!("Queueing task to transcode all incompatible videos");
                self.add_task_video_transcode();
                self.run_if_idle();
            }
            BootstrapInput::ProcessMotionPhotos => {
                info!("Queueing task to process motion photos");
                self.add_task_photo_extract_motion();
                self.run_if_idle();
            }
            BootstrapInput::TaskStarted(task_name) => {
                info!("Task started: {:?}", task_name);
                self.task_started_at = Some(Instant::now());
                let _ = sender.output(BootstrapOutput::TaskStarted(task_name));
            }
            BootstrapInput::TaskCompleted(task_name, updated) => {
                info!(
                    "Task completed: {:?}. Items updated? {:?}",
                    task_name, updated
                );
                // Record duration. A TaskCompleted without a matching TaskStarted
                // has nothing to report, so ignore it.
                if let Some(started_at) = self.task_started_at.take() {
                    self.task_durations.push((task_name, started_at.elapsed()));
                }
                self.library_stale
                    .fetch_or(updated.is_some_and(|x| x > 0), Ordering::Relaxed);

                if let Ok(mut tasks) = self.pending_tasks.lock() {
                    if let Some(task) = tasks.pop_front() {
                        self.is_running = true;
                        task();
                    } else {
                        self.is_running = false;
                        self.library_stale.store(false, Ordering::Relaxed);
                        self.log_timing_report();
                        let _ = sender.output(BootstrapOutput::Completed);
                    }
                }

                if !self.is_running {
                    // Note: AtomicBool::swap returns previous value.
                    if self.stop.swap(false, Ordering::Relaxed) {
                        sender.input(BootstrapInput::Stopped);
                    }
                }
            }
            BootstrapInput::Stop => {
                info!("Stopping all background tasks");
                if self.is_running {
                    let _ = sender.output(BootstrapOutput::Stopping);
                    if let Ok(mut tasks) = self.pending_tasks.lock() {
                        tasks.clear();
                    }
                    self.stop.store(true, Ordering::Relaxed);
                } else {
                    sender.input(BootstrapInput::Stopped);
                }
            }
            other => {
                warn!("Ignoring {:?}! Please check this isn't a bug!", other);
            }
        }
    }

    /// Log one summary of bootstrap timing: each completed task in order with its
    /// duration, then total elapsed since bootstrap started.
    fn log_timing_report(&self) {
        for (task_name, duration) in &self.task_durations {
            info!("Stage {:?} took {}", task_name, fmt_duration(*duration));
        }
        if let Some(started_at) = self.started_at {
            info!(
                "Bootstrap took {} overall",
                fmt_duration(started_at.elapsed())
            );
        }
    }

    fn add_task_library_scan(&mut self) {
        let sender = self.library_scan_task.sender().clone();
        self.enqueue(Box::new(move || sender.emit(LibraryScanTaskInput::Start)));
    }

    fn add_task_metadata_enrich(&mut self) {
        let sender = self.metadata_enrich_task.sender().clone();
        self.enqueue(Box::new(move || {
            sender.emit(MetadataEnrichTaskInput::Start);
        }));
    }

    fn add_task_photo_thumbnail(&mut self) {
        // Thumbnails can be generated lazily, on demand, when the setting
        // enables it, so only generate them eagerly in the background if the
        // user has asked for that.
        let enable = self.settings_state.read().background_thumbnails_enabled;
        if !enable {
            return;
        }
        let sender = self.photo_thumbnail_task.sender().clone();
        self.enqueue(Box::new(move || {
            sender.emit(PhotoThumbnailTaskInput::Start);
        }));
    }

    fn add_task_video_thumbnail(&mut self) {
        let enable = self.settings_state.read().background_thumbnails_enabled;
        if !enable {
            return;
        }
        let sender = self.video_thumbnail_task.sender().clone();
        self.enqueue(Box::new(move || {
            sender.emit(VideoThumbnailTaskInput::Start);
        }));
    }

    fn add_task_photo_clean(&mut self) {
        let enable = self.settings_state.read().should_db_clean;
        if enable {
            let sender = self.photo_clean_task.sender().clone();
            self.enqueue(Box::new(move || sender.emit(PhotoCleanTaskInput::Start)));
        }
    }

    fn add_task_video_clean(&mut self) {
        let enable = self.settings_state.read().should_db_clean;
        if enable {
            let sender = self.video_clean_task.sender().clone();
            self.enqueue(Box::new(move || sender.emit(VideoCleanTaskInput::Start)));
        }
    }

    fn add_task_photo_extract_motion(&mut self) {
        let sender = self.photo_extract_motion_task.sender().clone();
        let enable = self.settings_state.read().process_motion_photos;
        if enable {
            self.enqueue(Box::new(move || {
                sender.emit(PhotoExtractMotionTaskInput::Start);
            }));
        }
    }

    fn add_task_photo_detect_faces(&mut self) {
        let sender = self.photo_detect_faces_task.sender().clone();
        let mode = self.settings_state.read().face_detection_mode;
        match mode {
            FaceDetectionMode::Off => {}
            FaceDetectionMode::On => {
                self.enqueue(Box::new(move || {
                    sender.emit(PhotoDetectFacesTaskInput::DetectForAllPictures);
                }));
            }
        }
    }

    fn add_task_photo_recognize_faces(&mut self) {
        let sender = self.photo_recognize_faces_task.sender().clone();
        let mode = self.settings_state.read().face_detection_mode;
        match mode {
            FaceDetectionMode::Off => {}
            FaceDetectionMode::On => {
                self.enqueue(Box::new(move || {
                    sender.emit(PhotoRecognizeFacesTaskInput::Start);
                }));
            }
        }
    }

    fn add_task_person_thumbnails(&mut self) {
        let sender = self.person_thumbnail_task.sender().clone();
        let mode = self.settings_state.read().face_detection_mode;
        match mode {
            FaceDetectionMode::Off => {}
            FaceDetectionMode::On => {
                self.enqueue(Box::new(move || {
                    sender.emit(PersonThumbnailTaskInput::Start);
                }));
            }
        }
    }

    fn add_task_video_transcode(&mut self) {
        let sender = self.video_transcode_task.sender().clone();
        self.enqueue(Box::new(move || {
            sender.emit(VideoTranscodeTaskInput::Start);
        }));
    }

    fn add_task_load_library(&mut self) {
        let sender = self.load_library_task.sender().clone();
        self.enqueue(Box::new(move || {
            sender.emit(LoadLibraryTaskInput::Refresh);
        }));
    }

    fn add_task_tidy(&mut self) {
        let sender = self.tidy_task.sender().clone();
        self.enqueue(Box::new(move || sender.emit(TidyTaskInput::Start)));
    }

    fn add_task_migrate(&mut self) {
        let sender = self.migrate_task.sender().clone();
        self.enqueue(Box::new(move || sender.emit(MigrateTaskInput::Start)));
    }

    fn enqueue(&mut self, task: Box<dyn Fn() + Send + Sync>) {
        if let Ok(mut vec) = self.pending_tasks.lock() {
            vec.push_back(task);
        }
    }

    /// Run next task if no tasks running
    fn run_if_idle(&mut self) {
        if self.is_running {
            return;
        }
        if let Ok(mut tasks) = self.pending_tasks.lock()
            && let Some(task) = tasks.pop_front()
        {
            info!("Running task right now");
            self.is_running = true;
            task();
        }
    }
}

// Resources opened once and shared by all boot-time background tasks.
struct TaskDeps {
    stop: Arc<AtomicBool>,

    shared_state: SharedState,

    progress_monitor: Arc<Reducer<ProgressMonitor>>,

    data_dir: std::path::PathBuf,

    cache_dir: std::path::PathBuf,

    thumbnail_dir: std::path::PathBuf,

    thumbnailer: Thumbnailer,

    photo_repo: photo::Repository,

    video_repo: video::Repository,

    visual_repo: visual::Repository,

    people_repo: people::Repository,
}

impl Bootstrap {
    /// Opens the databases and tools that the boot-time background tasks share.
    fn open_task_deps(&self, library_base_dir: &FlatpakPathBuf) -> anyhow::Result<TaskDeps> {
        let data_dir = glib::user_data_dir().join(APP_ID);
        let _ = std::fs::create_dir_all(&data_dir);

        let cache_dir = glib::user_cache_dir().join(APP_ID);
        let _ = std::fs::create_dir_all(&cache_dir);

        // WARN duplicate thumbnail path calculation in app.rs
        let thumbnail_dir = glib::user_cache_dir()
            .join(APP_ID) // Remove to use standard XDG thumbnail path
            .join("thumbnails");

        info!("Thumbnail directory is {:?}", thumbnail_dir);

        let thumbnailer = Thumbnailer::build(&thumbnail_dir);

        let photo_repo =
            photo::Repository::open(library_base_dir, &cache_dir, &data_dir, self.con.clone())?;

        let video_repo =
            video::Repository::open(library_base_dir, &cache_dir, &data_dir, self.con.clone())?;

        let visual_repo = visual::Repository::open(library_base_dir, &cache_dir, self.con.clone())?;

        let people_repo = people::Repository::open(&cache_dir, &data_dir, self.con.clone())?;

        Ok(TaskDeps {
            stop: Arc::new(AtomicBool::new(false)),
            shared_state: self.shared_state.clone(),
            progress_monitor: self.progress_monitor.clone(),
            data_dir,
            cache_dir,
            thumbnail_dir,
            thumbnailer,
            photo_repo,
            video_repo,
            visual_repo,
            people_repo,
        })
    }
}

pub struct Bootstrap {
    settings_state: SettingsState,

    shared_state: SharedState,

    con: Arc<Mutex<database::Connection>>,

    progress_monitor: Arc<Reducer<ProgressMonitor>>,

    /// Background task runners. Only present after library path is set.
    controllers: Option<Controllers>,

    /// Current pictures base directory used by background tasks.
    library_base_dir: Option<FlatpakPathBuf>,
}

impl Bootstrap {
    /// Builds the workers for boot-time background tasks and wires their
    /// outputs back to the Bootstrap component.
    fn build_controllers(
        &mut self,
        library_base_dir: &FlatpakPathBuf,
        sender: &ComponentSender<Self>,
    ) -> anyhow::Result<Controllers> {
        let deps = self.open_task_deps(library_base_dir)?;

        let photo_thumbnailer = photo::PhotoThumbnailer::build(deps.thumbnailer.clone())?;

        let video_thumbnailer = video::VideoThumbnailer::build(deps.thumbnailer.clone())?;

        let library_stale = Arc::new(AtomicBool::new(true));

        let load_library_task = Self::build_load_library_task(&deps, library_stale.clone(), sender);

        let scanner = Scanner::build(&library_base_dir.sandbox_path)?;

        let library_scan_task = Self::build_library_scan_task(&deps, scanner, sender);

        let metadata_enrich_task = Self::build_metadata_enrich_task(&deps, sender);

        let motion_photo_extractor = photo::MotionPhotoExtractor::build(&deps.cache_dir)?;

        let photo_extract_motion_task =
            Self::build_photo_extract_motion_task(&deps, motion_photo_extractor, sender);

        let photo_thumbnail_task =
            Self::build_photo_thumbnail_task(&deps, photo_thumbnailer, sender);

        let video_thumbnail_task =
            Self::build_video_thumbnail_task(&deps, video_thumbnailer, sender);

        let video_transcode_task = Self::build_video_transcode_task(&deps, sender);

        let photo_clean_task = Self::build_photo_clean_task(&deps, sender);

        let video_clean_task = Self::build_video_clean_task(&deps, sender);

        let photo_detect_faces_task = Self::build_photo_detect_faces_task(&deps, sender);

        let photo_recognize_faces_task = Self::build_photo_recognize_faces_task(&deps, sender);

        let tidy_task = Self::build_tidy_task(&deps, sender);

        let migrate_task = Self::build_migrate_task(&deps, library_base_dir, sender);

        let person_thumbnail_task = Self::build_person_thumbnail_task(&deps, sender);

        let mut controllers = Controllers {
            stop: deps.stop.clone(),
            started_at: None,
            task_started_at: None,
            task_durations: Vec::new(),
            settings_state: self.settings_state.clone(),
            load_library_task: Arc::new(load_library_task),
            library_scan_task: Arc::new(library_scan_task),
            metadata_enrich_task: Arc::new(metadata_enrich_task),
            photo_extract_motion_task: Arc::new(photo_extract_motion_task),
            photo_clean_task: Arc::new(photo_clean_task),
            video_clean_task: Arc::new(video_clean_task),
            photo_thumbnail_task: Arc::new(photo_thumbnail_task),
            video_thumbnail_task: Arc::new(video_thumbnail_task),
            photo_detect_faces_task: Arc::new(photo_detect_faces_task),
            photo_recognize_faces_task: Arc::new(photo_recognize_faces_task),
            video_transcode_task: Arc::new(video_transcode_task),
            tidy_task: Arc::new(tidy_task),
            migrate_task: Arc::new(migrate_task),
            person_thumbnail_task: Arc::new(person_thumbnail_task),
            pending_tasks: Arc::new(Mutex::new(VecDeque::new())),
            is_running: false,
            library_stale,
        };

        // Tasks will execute in the order added.

        // Initial library load to reduce time from starting app and seeing a photo grid
        controllers.add_task_load_library();

        controllers.add_task_migrate();

        controllers.add_task_library_scan();
        controllers.add_task_metadata_enrich();

        // If loaded library is currently empty, then refresh now that the photo and video scans
        // are complete. Note: should do this after enriching because otherwise Fotema won't
        // have processed the orientation metadata and will display pictures incorrectly.
        controllers.add_task_load_library();

        controllers.add_task_photo_thumbnail();
        controllers.add_task_video_thumbnail();
        controllers.add_task_photo_clean();
        controllers.add_task_video_clean();
        controllers.add_task_photo_extract_motion();
        controllers.add_task_photo_detect_faces();
        controllers.add_task_photo_recognize_faces();

        controllers.add_task_tidy();

        controllers.add_task_load_library();

        controllers.add_task_person_thumbnails();

        Ok(controllers)
    }

    fn build_load_library_task(
        deps: &TaskDeps,
        library_stale: Arc<AtomicBool>,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<LoadLibraryTask> {
        LoadLibraryTask::builder()
            .detach_worker((
                deps.visual_repo.clone(),
                deps.shared_state.clone(),
                library_stale,
            ))
            .forward(sender.input_sender(), |msg| match msg {
                LoadLibraryTaskOutput::Started => {
                    BootstrapInput::TaskStarted(TaskName::LoadLibrary)
                }
                LoadLibraryTaskOutput::Done => {
                    BootstrapInput::TaskCompleted(TaskName::LoadLibrary, None)
                }
            })
    }

    fn build_library_scan_task(
        deps: &TaskDeps,
        scanner: Scanner,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<LibraryScanTask> {
        LibraryScanTask::builder()
            .detach_worker((scanner, deps.photo_repo.clone(), deps.video_repo.clone()))
            .forward(sender.input_sender(), |msg| match msg {
                LibraryScanTaskOutput::Started => BootstrapInput::TaskStarted(TaskName::Scan),
                LibraryScanTaskOutput::Completed => {
                    BootstrapInput::TaskCompleted(TaskName::Scan, None)
                }
            })
    }

    fn build_metadata_enrich_task(
        deps: &TaskDeps,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<MetadataEnrichTask> {
        MetadataEnrichTask::builder()
            .detach_worker((
                deps.stop.clone(),
                deps.photo_repo.clone(),
                deps.video_repo.clone(),
                deps.progress_monitor.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                MetadataEnrichTaskOutput::Started => BootstrapInput::TaskStarted(TaskName::Enrich),
                MetadataEnrichTaskOutput::Completed(count) => {
                    BootstrapInput::TaskCompleted(TaskName::Enrich, Some(count))
                }
            })
    }

    fn build_photo_extract_motion_task(
        deps: &TaskDeps,
        motion_photo_extractor: photo::MotionPhotoExtractor,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<PhotoExtractMotionTask> {
        PhotoExtractMotionTask::builder()
            .detach_worker((
                deps.stop.clone(),
                motion_photo_extractor,
                deps.photo_repo.clone(),
                deps.progress_monitor.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                PhotoExtractMotionTaskOutput::Started => {
                    BootstrapInput::TaskStarted(TaskName::MotionPhoto)
                }
                PhotoExtractMotionTaskOutput::Completed(count) => {
                    BootstrapInput::TaskCompleted(TaskName::MotionPhoto, Some(count))
                }
            })
    }

    fn build_photo_thumbnail_task(
        deps: &TaskDeps,
        photo_thumbnailer: photo::PhotoThumbnailer,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<PhotoThumbnailTask> {
        PhotoThumbnailTask::builder()
            .detach_worker((
                deps.stop.clone(),
                deps.thumbnail_dir.clone(),
                photo_thumbnailer,
                deps.photo_repo.clone(),
                deps.progress_monitor.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                PhotoThumbnailTaskOutput::Started => {
                    BootstrapInput::TaskStarted(TaskName::Thumbnail(ThumbnailType::Photo))
                }
                PhotoThumbnailTaskOutput::Completed(count) => BootstrapInput::TaskCompleted(
                    TaskName::Thumbnail(ThumbnailType::Photo),
                    Some(count),
                ),
            })
    }

    fn build_video_thumbnail_task(
        deps: &TaskDeps,
        video_thumbnailer: video::VideoThumbnailer,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<VideoThumbnailTask> {
        VideoThumbnailTask::builder()
            .detach_worker((
                deps.stop.clone(),
                deps.thumbnail_dir.clone(),
                video_thumbnailer,
                deps.video_repo.clone(),
                deps.progress_monitor.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                VideoThumbnailTaskOutput::Started => {
                    BootstrapInput::TaskStarted(TaskName::Thumbnail(ThumbnailType::Video))
                }
                VideoThumbnailTaskOutput::Completed(count) => BootstrapInput::TaskCompleted(
                    TaskName::Thumbnail(ThumbnailType::Video),
                    Some(count),
                ),
            })
    }

    fn build_video_transcode_task(
        deps: &TaskDeps,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<VideoTranscodeTask> {
        let transcoder = video::Transcoder::new(&deps.cache_dir);

        VideoTranscodeTask::builder()
            .detach_worker((
                deps.stop.clone(),
                deps.shared_state.clone(),
                deps.video_repo.clone(),
                transcoder,
                deps.progress_monitor.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                VideoTranscodeTaskOutput::Started => {
                    BootstrapInput::TaskStarted(TaskName::Transcode)
                }
                VideoTranscodeTaskOutput::Completed => {
                    BootstrapInput::TaskCompleted(TaskName::Transcode, None)
                }
            })
    }

    fn build_photo_clean_task(
        deps: &TaskDeps,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<PhotoCleanTask> {
        PhotoCleanTask::builder()
            .detach_worker((deps.stop.clone(), deps.photo_repo.clone()))
            .forward(sender.input_sender(), |msg| match msg {
                PhotoCleanTaskOutput::Started => BootstrapInput::TaskStarted(TaskName::CleanPhoto),
                PhotoCleanTaskOutput::Completed(count) => {
                    BootstrapInput::TaskCompleted(TaskName::CleanPhoto, Some(count))
                }
            })
    }

    fn build_video_clean_task(
        deps: &TaskDeps,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<VideoCleanTask> {
        VideoCleanTask::builder()
            .detach_worker((deps.stop.clone(), deps.video_repo.clone()))
            .forward(sender.input_sender(), |msg| match msg {
                VideoCleanTaskOutput::Started => BootstrapInput::TaskStarted(TaskName::CleanVideo),
                VideoCleanTaskOutput::Completed(count) => {
                    BootstrapInput::TaskCompleted(TaskName::CleanVideo, Some(count))
                }
            })
    }

    fn build_photo_detect_faces_task(
        deps: &TaskDeps,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<PhotoDetectFacesTask> {
        PhotoDetectFacesTask::builder()
            .detach_worker((
                deps.stop.clone(),
                deps.data_dir.clone(),
                deps.thumbnailer.clone(),
                deps.photo_repo.clone(),
                deps.people_repo.clone(),
                deps.progress_monitor.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                PhotoDetectFacesTaskOutput::Started => {
                    BootstrapInput::TaskStarted(TaskName::DetectFaces)
                }
                PhotoDetectFacesTaskOutput::Completed => {
                    BootstrapInput::TaskCompleted(TaskName::DetectFaces, None)
                }
            })
    }

    fn build_photo_recognize_faces_task(
        deps: &TaskDeps,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<PhotoRecognizeFacesTask> {
        PhotoRecognizeFacesTask::builder()
            .detach_worker((
                deps.stop.clone(),
                deps.cache_dir.clone(),
                deps.people_repo.clone(),
                deps.progress_monitor.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                PhotoRecognizeFacesTaskOutput::Started => {
                    BootstrapInput::TaskStarted(TaskName::RecognizeFaces)
                }
                PhotoRecognizeFacesTaskOutput::Completed => {
                    BootstrapInput::TaskCompleted(TaskName::RecognizeFaces, None)
                }
            })
    }

    fn build_tidy_task(
        deps: &TaskDeps,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<TidyTask> {
        TidyTask::builder()
            .detach_worker(deps.stop.clone())
            .forward(sender.input_sender(), |msg| match msg {
                TidyTaskOutput::Started => BootstrapInput::TaskStarted(TaskName::Tidy),
                TidyTaskOutput::Completed => BootstrapInput::TaskCompleted(TaskName::Tidy, None),
            })
    }

    fn build_migrate_task(
        deps: &TaskDeps,
        library_base_dir: &FlatpakPathBuf,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<MigrateTask> {
        let migrate = Migrate::build(
            deps.people_repo.clone(),
            &deps.data_dir,
            library_base_dir.clone(),
        );

        MigrateTask::builder()
            .detach_worker((deps.stop.clone(), migrate))
            .forward(sender.input_sender(), |msg| match msg {
                MigrateTaskOutput::Started => BootstrapInput::TaskStarted(TaskName::Migrate),
                MigrateTaskOutput::Completed => {
                    BootstrapInput::TaskCompleted(TaskName::Migrate, None)
                }
            })
    }

    fn build_person_thumbnail_task(
        deps: &TaskDeps,
        sender: &ComponentSender<Self>,
    ) -> WorkerController<PersonThumbnailTask> {
        let person_thumbnailer =
            people::PersonThumbnailer::build(deps.thumbnailer.clone(), &deps.cache_dir);

        PersonThumbnailTask::builder()
            .detach_worker((
                deps.stop.clone(),
                person_thumbnailer,
                deps.photo_repo.clone(),
                deps.progress_monitor.clone(),
            ))
            .forward(sender.input_sender(), |msg| match msg {
                PersonThumbnailTaskOutput::Started => {
                    BootstrapInput::TaskStarted(TaskName::Thumbnail(ThumbnailType::Face))
                }
                PersonThumbnailTaskOutput::Completed(count) => BootstrapInput::TaskCompleted(
                    TaskName::Thumbnail(ThumbnailType::Face),
                    Some(count),
                ),
            })
    }
}

impl Worker for Bootstrap {
    type Init = (
        Arc<Mutex<database::Connection>>,
        SharedState,
        SettingsState,
        Arc<Reducer<ProgressMonitor>>,
    );
    type Input = BootstrapInput;
    type Output = BootstrapOutput;

    fn init(
        (con, shared_state, settings_state, progress_monitor): Self::Init,
        sender: ComponentSender<Self>,
    ) -> Self {
        settings_state.subscribe(sender.input_sender(), |settings| {
            BootstrapInput::SettingsUpdated(settings.clone())
        });

        Self {
            shared_state,
            settings_state,
            progress_monitor,
            con,
            controllers: None,
            library_base_dir: None,
        }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        // This match block coordinates the background tasks launched immediately after
        // the app starts up.
        match msg {
            BootstrapInput::Configure(library_base_dir) => {
                info!(
                    "Configuring with pictures base directory: {:?}",
                    library_base_dir
                );

                match self.build_controllers(&library_base_dir, &sender) {
                    Ok(controllers) => {
                        self.library_base_dir = Some(library_base_dir);
                        self.controllers = Some(controllers);
                        sender.input(BootstrapInput::Start);
                    }
                    Err(e) => {
                        error!("Failed to build background ask controllers: {:?}", e);
                    }
                }
            }
            BootstrapInput::SettingsUpdated(settings) => {
                info!("Settings updated.");
                // Only stop, reconfigure, and restart tasks if pictures dir changes.
                if self
                    .library_base_dir
                    .as_ref()
                    .is_some_and(|dir| *dir != settings.library_base_dir)
                {
                    // If running, then shutdown running and queued tasks, and then reconfigure.
                    // Otherwise simply reconfigure with new path.
                    if self
                        .controllers
                        .as_ref()
                        .is_some_and(|controllers| controllers.is_running)
                    {
                        self.library_base_dir = None;
                        sender.input(BootstrapInput::Stop);
                    } else {
                        self.controllers = None;
                        sender.input(BootstrapInput::Configure(settings.library_base_dir.clone()));
                    }
                }
            }
            BootstrapInput::Stopped if self.library_base_dir.is_none() => {
                // If stopped and no pictures base dir, then background tasks were
                // shutdown in response to the user changing the pictures base directory.
                // Now that tasks are shutdown, it is safe to reconfigure with
                // the new directory.
                let settings = self.settings_state.read();
                sender.input(BootstrapInput::Configure(settings.library_base_dir.clone()));
            }
            BootstrapInput::TaskCompleted(TaskName::LoadLibrary, _)
                if self.controllers.is_some() =>
            {
                info!(
                    "Forwarding {:?} to controllers and marking library as fresh.",
                    msg
                );
                if let Some(ref mut controllers) = self.controllers {
                    controllers.library_stale.store(false, Ordering::Relaxed);
                    controllers.update(msg, sender);
                }
            }
            msg if self.controllers.is_some() => {
                info!("Forwarding {:?} to controllers.", msg);
                if let Some(ref mut controllers) = self.controllers {
                    controllers.update(msg, sender);
                }
            }
            _ => {
                info!("Ignore {:?} because bootstrap is unconfigured.", msg);
            }
        }
    }
}
