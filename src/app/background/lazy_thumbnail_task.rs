// SPDX-FileCopyrightText: © 2024-2026 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Generates thumbnails for visuals on demand, driven by which grid items
//! are currently visible.
//!
//! Albums compute their visible viewport and send `Generate` requests for
//! visuals whose thumbnail doesn't exist yet. The worker keeps a bounded,
//! newest-first priority queue so that a fast scroll through a large library
//! leaves only the most recently requested items queued, and never floods
//! the queue with hundreds of stale requests.
//!
//! Completion is published through `ThumbnailState`, a shared state that all
//! album views subscribe to.

use futures::executor::block_on;
use relm4::Worker;
use relm4::gtk::glib;
use relm4::prelude::*;
use std::collections::HashMap;
use std::panic;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering as AtomicOrdering;
use std::thread;
use tracing::{debug, error, info, trace};

use fotema_core::FlatpakPathBuf;
use fotema_core::Visual;
use fotema_core::VisualId;
use fotema_core::database;
use fotema_core::photo::PhotoThumbnailer;
use fotema_core::thumbnailify::state;
use fotema_core::video::VideoThumbnailer;

use crate::APP_ID;
use crate::app::SharedState;

use super::thumbnail_state::ThumbnailState;

/// Maximum number of pending requests in the queue.
///
/// Anything beyond this is discarded, on the assumption that a fast scroll
/// will have moved well past those items by the time they could be processed.
const QUEUE_CAPACITY: usize = 64;

/// Parallelism of thumbnail generation. Kept deliberately low so
/// scrolling stays smooth even on phones.
const PARALLELISM: usize = 2;

#[derive(Debug)]
pub enum LazyThumbnailTaskInput {
    // Configure library base directory.
    Configure(FlatpakPathBuf),

    // Request a thumbnail for a visual.
    // `priority` is a monotonically increasing sequence number where larger
    // means more recently requested.
    Generate(VisualId, u64),
}

/// One queued thumbnail request.
#[derive(Debug, Clone)]
struct Request {
    visual: Arc<Visual>,
    priority: u64,
}

pub struct LazyThumbnailTask {
    library_base_dir: Option<FlatpakPathBuf>,

    con: Arc<Mutex<database::Connection>>,

    shared_state: SharedState,

    /// Shared state of thumbnail readiness published to all views.
    thumbnail_state: Arc<relm4::SharedState<ThumbnailState>>,

    photo_thumbnailer: PhotoThumbnailer,
    video_thumbnailer: VideoThumbnailer,

    /// Pending thumbnail generation requests, in arrival order.
    /// Deduplicated by visual id, with the highest (latest) priority retained.
    pending: HashMap<VisualId, Request>,

    /// Submit requests to this queue to be processed by runner threads.
    work_tx: Option<crossbeam_channel::Sender<Request>>,
}

impl Worker for LazyThumbnailTask {
    type Init = (
        Arc<Mutex<database::Connection>>,
        PhotoThumbnailer,
        VideoThumbnailer,
        SharedState,
        Arc<relm4::SharedState<ThumbnailState>>,
    );
    type Input = LazyThumbnailTaskInput;
    type Output = ();

    fn init(
        (con, photo_thumbnailer, video_thumbnailer, shared_state, thumbnail_state): Self::Init,
        _sender: ComponentSender<Self>,
    ) -> Self {
        LazyThumbnailTask {
            library_base_dir: None,
            con,
            shared_state,
            thumbnail_state,
            photo_thumbnailer,
            video_thumbnailer,
            pending: HashMap::new(),
            work_tx: None,
        }
    }

    fn update(&mut self, msg: Self::Input, _sender: ComponentSender<Self>) {
        match msg {
            LazyThumbnailTaskInput::Configure(library_base_dir)
                if self
                    .library_base_dir
                    .as_ref()
                    .is_none_or(|x| *x != library_base_dir) =>
            {
                info!("Configuring lazy thumbnail task: {:?}", library_base_dir);

                let data_dir = glib::user_data_dir().join(APP_ID);
                let _ = std::fs::create_dir_all(&data_dir);

                let cache_dir = glib::user_cache_dir().join(APP_ID);
                let _ = std::fs::create_dir_all(&cache_dir);

                // The library base directory may not exist yet (e.g. first run,
                // or the Pictures portal isn't mounted). Bail out quietly;
                // a later Configure with a valid directory will set things up.
                let photo_repo = match fotema_core::photo::Repository::open(
                    &library_base_dir,
                    &cache_dir,
                    &data_dir,
                    self.con.clone(),
                ) {
                    Ok(repo) => repo,
                    Err(err) => {
                        error!(
                            "Failed to open photo repository for lazy thumbnails: {:?}",
                            err
                        );
                        return;
                    }
                };

                let video_repo = match fotema_core::video::Repository::open(
                    &library_base_dir,
                    &cache_dir,
                    &data_dir,
                    self.con.clone(),
                ) {
                    Ok(repo) => repo,
                    Err(err) => {
                        error!(
                            "Failed to open video repository for lazy thumbnails: {:?}",
                            err
                        );
                        return;
                    }
                };

                let runner = Arc::new(Runner {
                    thumbnail_state: self.thumbnail_state.clone(),
                    in_flight: Arc::new(AtomicUsize::new(0)),
                    photo_thumbnailer: self.photo_thumbnailer.clone(),
                    photo_repo,
                    video_thumbnailer: self.video_thumbnailer.clone(),
                    video_repo,
                });

                // Bounded queue of pending work shared with the runner threads.
                // Only latch the new configuration once everything opened
                // successfully, so a later Configure can retry.
                self.library_base_dir = Some(library_base_dir);
                self.pending.clear();

                let (work_tx, work_rx) = crossbeam_channel::bounded::<Request>(QUEUE_CAPACITY);

                for _ in 0..PARALLELISM {
                    let runner = runner.clone();
                    let rx = work_rx.clone();
                    let queue_tx = work_tx.clone();
                    thread::Builder::new()
                        .name("lazy_thumbnail".to_owned())
                        .spawn(move || {
                            runner.run(rx, queue_tx);
                        })
                        .expect("Failed to spawn lazy thumbnail runner");
                }
                drop(work_rx);
                self.work_tx = Some(work_tx);
            }
            LazyThumbnailTaskInput::Configure(_) => {
                // Same library base directory as before, so nothing to do.
            }
            LazyThumbnailTaskInput::Generate(visual_id, priority) => {
                let visual = {
                    let data = self.shared_state.read();
                    data.iter().find(|v| v.visual_id == visual_id).cloned()
                };

                if let Some(visual) = visual {
                    self.pending
                        .insert(visual_id.clone(), Request { visual, priority });
                    trace!(
                        "Queued thumbnail request for {:?} (priority {}). Pending: {}",
                        visual_id,
                        priority,
                        self.pending.len()
                    );
                } else {
                    debug!(
                        "Ignoring thumbnail request for unknown visual: {:?}",
                        visual_id
                    );
                }

                self.drain();
            }
        };
    }
}

impl LazyThumbnailTask {
    /// Submit pending requests to runner threads, newest (highest priority) first.
    fn drain(&mut self) {
        let Some(ref work_tx) = self.work_tx else {
            return;
        };

        // Take all pending requests, highest priority (most recent) first.
        let mut requests: Vec<Request> = self.pending.drain().map(|(_, r)| r).collect();
        requests.sort_by(|a, b| b.priority.cmp(&a.priority));

        if requests.is_empty() {
            trace!("Lazy thumbnail queue is empty");
        } else {
            info!(
                "Submitting {} queued thumbnail requests ({} still awaiting generation)",
                requests.len(),
                requests.len()
            );
        }

        // Keep only the most recent requests if the queue has grown very large.
        requests.truncate(QUEUE_CAPACITY);

        for request in requests {
            // The channel is bounded, so if all runner threads are busy and the
            // buffer is full, discard the request. A later Generate will
            // re-request it if the item is still visible.
            match work_tx.try_send(request) {
                Ok(()) => {}
                Err(crossbeam_channel::TrySendError::Full(_)) => {
                    debug!("Dropping lazy thumbnail request because queue is full");
                }
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    error!("Lazy thumbnail work queue disconnected");
                    return;
                }
            }
        }
    }
}

/// RAII guard decrementing the in-flight counter when a generation attempt
/// ends, on any exit path.
struct InFlightGuard<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, AtomicOrdering::Relaxed);
    }
}

/// Executes thumbnail generation on background threads.
struct Runner {
    thumbnail_state: Arc<relm4::SharedState<ThumbnailState>>,

    /// Count of thumbnails currently being generated across all runner
    /// threads, for progress reporting.
    in_flight: Arc<AtomicUsize>,
    photo_thumbnailer: fotema_core::photo::PhotoThumbnailer,
    photo_repo: fotema_core::photo::Repository,
    video_thumbnailer: fotema_core::video::VideoThumbnailer,
    video_repo: fotema_core::video::Repository,
}

impl Runner {
    pub fn run(
        &self,
        rx: crossbeam_channel::Receiver<Request>,
        queue_tx: crossbeam_channel::Sender<Request>,
    ) {
        info!("Lazy thumbnail runner started");
        while let Ok(request) = rx.recv() {
            self.execute(request, &queue_tx);
        }
        info!("Lazy thumbnail runner stopped");
    }

    fn execute(&self, request: Request, queue_tx: &crossbeam_channel::Sender<Request>) {
        let visual = request.visual;

        if !state::reserve(&visual.visual_id) {
            trace!(
                "Skipping {:?}: reserved elsewhere (queued, in flight, or failed)",
                visual.visual_id
            );
            return;
        }

        let in_flight = self.in_flight.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        info!(
            "Generating thumbnail for {:?} (in flight: {}, queued: {})",
            visual.visual_id,
            in_flight,
            queue_tx.len()
        );

        let outcome_guard = InFlightGuard {
            counter: &self.in_flight,
        };
        let _ = &outcome_guard; // keep alive until end of scope

        let outcome = if visual.picture_path.is_some() && visual.picture_id.is_some() {
            self.generate_photo_thumbnail(&visual)
        } else if visual.video_path.is_some() && visual.video_id.is_some() {
            self.generate_video_thumbnail(&visual)
        } else {
            error!(
                "Ignoring visual {:?} because no picture or video path. {:?}",
                visual.visual_id, visual
            );
            state::mark_failed(&visual.visual_id);
            Err(())
        };

        // Release the in-flight slot before logging the outcome so the
        // reported count reflects reality after this job finished.
        drop(outcome_guard);

        match outcome {
            Ok(()) => {
                info!(
                    "Thumbnail ready for {:?} (in flight: {}, queued: {})",
                    visual.visual_id,
                    self.in_flight.load(AtomicOrdering::Relaxed),
                    queue_tx.len()
                );
                self.thumbnail_state
                    .write()
                    .ready
                    .insert(visual.visual_id.clone());
            }
            Err(_) => {
                info!(
                    "Thumbnail failed for {:?} (in flight: {}, queued: {})",
                    visual.visual_id,
                    self.in_flight.load(AtomicOrdering::Relaxed),
                    queue_tx.len()
                );
                self.thumbnail_state
                    .write()
                    .failed
                    .insert(visual.visual_id.clone());
            }
        }
    }

    fn generate_photo_thumbnail(&self, visual: &Arc<Visual>) -> Result<(), ()> {
        let Some(ref path) = visual.picture_path else {
            return Err(());
        };
        let Some(ref picture_id) = visual.picture_id else {
            return Err(());
        };

        // Careful! panic::catch_unwind returns Ok(Err) if the evaluated expression returns
        // an error but doesn't panic.
        let result = panic::catch_unwind(|| {
            block_on(async { self.photo_thumbnailer.thumbnail(path).await })
        });

        match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => {
                error!(
                    "Failed to generate photo thumbnail: {:?}: Photo path: {:?}",
                    e.root_cause(),
                    path
                );
                let mut repo = self.photo_repo.clone();
                let _ = repo.mark_broken(picture_id);
                state::mark_failed(&visual.visual_id);
                Err(())
            }
            Err(_) => {
                error!(
                    "Panicked generating photo thumbnail: Photo path: {:?}",
                    path
                );
                let mut repo = self.photo_repo.clone();
                let _ = repo.mark_broken(picture_id);
                state::mark_failed(&visual.visual_id);
                Err(())
            }
        }
    }

    fn generate_video_thumbnail(&self, visual: &Arc<Visual>) -> Result<(), ()> {
        let Some(ref path) = visual.video_path else {
            return Err(());
        };
        let Some(ref video_id) = visual.video_id else {
            return Err(());
        };

        let result = panic::catch_unwind(|| self.video_thumbnailer.thumbnail(path));

        match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => {
                error!(
                    "Failed to generate video thumbnail: {:?}: Video path: {:?}",
                    e.root_cause(),
                    path
                );
                let mut repo = self.video_repo.clone();
                let _ = repo.mark_broken(video_id);
                state::mark_failed(&visual.visual_id);
                Err(())
            }
            Err(_) => {
                error!(
                    "Panicked generating video thumbnail: Video path: {:?}",
                    path
                );
                let mut repo = self.video_repo.clone();
                let _ = repo.mark_broken(video_id);
                state::mark_failed(&visual.visual_id);
                Err(())
            }
        }
    }
}
