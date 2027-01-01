// SPDX-FileCopyrightText: © 2026 David Bliss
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
use std::sync::atomic::AtomicU64;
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
use fotema_core::thumbnailify::{ThumbnailQuality, ThumbnailSize};
use fotema_core::video::VideoThumbnailer;

use crate::APP_ID;

/// Lower the calling thread's scheduling priority to the lowest normal
/// priority (nice 19) so lazy thumbnail generation yields to the UI and
/// other work.
fn lower_priority() {
    // SAFETY: setpriority is a plain syscall wrapper; PRIO_PROCESS with
    // who 0 targets the calling thread (its tid) on Linux.
    #[allow(unsafe_code)]
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 19);
    }
}
use crate::app::SharedState;

use super::thumbnail_state::ThumbnailState;

// Depth of the handoff queue to the runner threads. Intentionally a
// rendezvous slot: the scheduler's pending map owns all buffering and
// ordering, so the channel carries only the next job per runner.
const QUEUE_CAPACITY: usize = 1;

/// Soft cap on the scheduler's pending map. Entries beyond this are culled by
/// score (farthest and oldest first) when the map exceeds it.
const PENDING_HIGH_WATER: usize = 128;

/// Weight of the recency term in request scoring. A request one scroll-tick
/// newer than another wins if both are similarly distant.
const RECENCY_EPSILON: f64 = 1.0e-6;

/// Parallelism of thumbnail generation. Scaled to the machine, but clamped
/// low so scrolling stays smooth: workers run at nice 19, but decoding is
/// CPU- and memory-bandwidth heavy, and viewports are small enough that more
/// than four workers buys little.
fn parallelism() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4))
}

/// Monotonically increasing counter distinguishing one album view's
/// thumbnail work from a superseded view's. Bumped once per queue run; a
/// request is valid only while its epoch is the latest the scheduler/runner
/// has seen.
///
/// # Synchronization contract
///
/// The epoch's atomic orderings pair across sites and must be preserved:
/// the UI thread bumps with `AcqRel` ([`ThumbnailContext::bump_epoch`]), the
/// scheduler publishes a new epoch to runners with `Release`
/// (`current_epoch.store`), and runners read it with `Acquire` in `execute`.
/// The Load-bearing pairing is scheduler-Release → runner-Acquire: a runner
/// that observes the new epoch also observes the work published before it
/// (the emptied backlog, and any state written alongside). Weakening any
/// leg to `Relaxed` is not a compilation error and fails only as a rare
/// wasted generation on weakly-ordered devices, so nothing will catch it
/// except review. Rules of thumb: the UI thread stays the sole writer; any
/// state that must be visible together with a new epoch goes before the
/// Release store or behind a mutex; new read sites use Acquire. Statistics
/// counters (`in_flight`, `priority`) are deliberately `Relaxed`: they are
/// independent locations with no ordering-coupled data.
pub type ThumbnailEpoch = u64;

/// Order-of-arrival counter used as a recency tiebreaker in [`Ranking`].
pub type ThumbnailPriority = u64;

#[derive(Debug)]
pub enum LazyThumbnailTaskInput {
    // Configure library base directory.
    Configure(FlatpakPathBuf),

    // Request a thumbnail for a visual.
    // `epoch` scopes the request to a queue run; see `ThumbnailEpoch`. The
    // worker discards the superseded backlog wholesale when a newer epoch
    // arrives. `ranking` describes where the item sat in the viewport when
    // queued, for distance-based ordering within an epoch.
    Generate(VisualId, ThumbnailEpoch, Ranking),

    // A runner finished a generation attempt (success or failure).
    // Triggers a re-drain so fresh viewport positions are honored promptly.
    Completed,
}

/// Ranking inputs for a thumbnail request: where it sat in the viewport when
/// queued, plus the recency stamp used as a tiebreaker.
#[derive(Debug, Clone)]
pub struct Ranking {
    /// Monotonic sequence number: larger means more recently requested.
    pub priority: ThumbnailPriority,

    /// Viewport center item index when the request was made.
    pub center: f64,

    /// Index of the requested item in its grid.
    pub index: usize,

    /// Length of the grid the request came from, for normalizing distance.
    pub len: usize,
}

impl Ranking {
    /// Lower is better: closeness to the (latest known) viewport center,
    /// with a small recency preference for newer requests. Recency is
    /// normalized against `priority_ceiling` (the newest sequence number
    /// seen), so the term stays a tiebreaker rather than dominating.
    fn evaluate(&self, center: f64, priority_ceiling: ThumbnailPriority) -> f64 {
        // usize and ThumbnailPriority (u64) widen to f64 exactly below 2^53;
        // grid lengths and sequence numbers are nowhere near that.
        #[allow(clippy::cast_precision_loss)]
        let span = self.len.max(1) as f64;
        // Newer requests get a small discount; normalized against the ceiling
        // so the term stays a tiebreaker rather than dominating.
        let recency_discount = if priority_ceiling == 0 {
            0.0
        } else {
            #[allow(clippy::cast_precision_loss)]
            let discount = self.priority as f64 / priority_ceiling as f64;
            discount
        };
        #[allow(clippy::cast_precision_loss)]
        let offset = self.index as f64;
        (offset - center).abs() / span - RECENCY_EPSILON * recency_discount
    }
}

/// One queued thumbnail request.
#[derive(Debug, Clone)]
struct Request {
    visual: Arc<Visual>,

    /// Epoch the request was queued in; see `Generate`. The runner drops
    /// requests whose epoch is no longer current, so work already sitting
    /// in the work channel from a superseded view is skipped.
    epoch: ThumbnailEpoch,

    ranking: Ranking,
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

    /// Highest epoch seen so far; see `Generate`.
    latest_epoch: ThumbnailEpoch,

    /// Mirror of `latest_epoch` shared with the runner threads, so they can
    /// skip work already staged from a superseded view.
    current_epoch: Arc<AtomicU64>,

    /// Submit requests to this queue to be processed by runner threads.
    work_tx: Option<crossbeam_channel::Sender<Request>>,

    sender: ComponentSender<Self>,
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
        sender: ComponentSender<Self>,
    ) -> Self {
        LazyThumbnailTask {
            library_base_dir: None,
            con,
            shared_state,
            thumbnail_state,
            photo_thumbnailer,
            video_thumbnailer,
            pending: HashMap::new(),
            latest_epoch: 0,
            current_epoch: Arc::new(AtomicU64::new(0)),
            work_tx: None,
            sender,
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

                if let Some((photo_repo, video_repo)) = self.configure_libraries(&library_base_dir)
                {
                    self.spawn_runners(photo_repo, video_repo);
                }
            }
            LazyThumbnailTaskInput::Configure(_) => {
                // Same library base directory as before, so nothing to do.
            }
            LazyThumbnailTaskInput::Completed => {
                // A generation attempt finished: refill the workers so freshly
                // requested items (which may have reordered pending) win.
                self.drain();
            }
            LazyThumbnailTaskInput::Generate(visual_id, epoch, ranking) => {
                if epoch < self.latest_epoch {
                    // Stale arrival from a superseded queue run (e.g. the user
                    // has switched views since it was sent).
                    return;
                }
                if epoch > self.latest_epoch {
                    // A newer queue run supersedes everything pending: drop
                    // the old backlog wholesale rather than ranking requests
                    // from different views against each other. Runners see the
                    // same bump and skip staged requests from the old epoch.
                    // Release so runners that acquire the new epoch afterwards
                    // also see the emptied backlog this store orders after.
                    self.latest_epoch = epoch;
                    self.current_epoch.store(epoch, AtomicOrdering::Release);
                    self.pending.clear();
                }

                let visual = {
                    let data = self.shared_state.read();
                    data.iter().find(|v| v.visual_id == visual_id).cloned()
                };

                if let Some(visual) = visual {
                    let priority = ranking.priority;
                    self.pending.insert(
                        visual_id.clone(),
                        Request {
                            visual,
                            epoch,
                            ranking,
                        },
                    );
                    trace!(
                        "Received thumbnail request for {:?} (priority {}). Pending: {}",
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
        }
    }
}

impl LazyThumbnailTask {
    /// Opens the photo and video repositories for the new library base
    /// directory. On success latches the new configuration, clears the pending
    /// backlog, and returns the repositories for spawning runner threads. On
    /// failure returns None: the previous configuration is left untouched so a
    /// later Configure message can retry the whole setup from a clean slate
    /// instead of a half-initialised runner pool.
    fn configure_libraries(
        &mut self,
        library_base_dir: &FlatpakPathBuf,
    ) -> Option<(
        fotema_core::photo::Repository,
        fotema_core::video::Repository,
    )> {
        let data_dir = glib::user_data_dir().join(APP_ID);
        let _ = std::fs::create_dir_all(&data_dir);

        let cache_dir = glib::user_cache_dir().join(APP_ID);
        let _ = std::fs::create_dir_all(&cache_dir);

        // The library base directory may not exist yet (e.g. first run,
        // or the Pictures portal isn't mounted). Bail out quietly;
        // a later Configure with a valid directory will set things up.
        let photo_repo = match fotema_core::photo::Repository::open(
            library_base_dir,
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
                return None;
            }
        };

        let video_repo = match fotema_core::video::Repository::open(
            library_base_dir,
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
                return None;
            }
        };

        // Open the photo and video repositories BEFORE latching the new
        // configuration or creating the bounded work queue shared with the
        // runner threads.
        self.library_base_dir = Some(library_base_dir.clone());
        self.pending.clear();

        Some((photo_repo, video_repo))
    }

    /// Creates the bounded work queue, spawns the completion relay and the
    /// runner threads, and stores the queue sender.
    fn spawn_runners(
        &mut self,
        photo_repo: fotema_core::photo::Repository,
        video_repo: fotema_core::video::Repository,
    ) {
        let (work_tx, work_rx) = crossbeam_channel::bounded::<Request>(QUEUE_CAPACITY);
        let (completion_tx, completion_rx) = crossbeam_channel::bounded::<()>(64);

        let runner = Arc::new(Runner {
            thumbnail_state: self.thumbnail_state.clone(),
            in_flight: Arc::new(AtomicUsize::new(0)),
            photo_thumbnailer: self.photo_thumbnailer.clone(),
            photo_repo,
            video_thumbnailer: self.video_thumbnailer.clone(),
            video_repo,
            completion_tx: completion_tx.clone(),
            epoch: self.current_epoch.clone(),
        });

        // Translate completion notifications into component inputs so
        // the scheduler re-drains after every finished generation.
        let sender = self.sender.clone();
        thread::Builder::new()
            .name("lazy_thumbnail_completion".to_owned())
            .spawn(move || {
                while let Ok(()) = completion_rx.recv() {
                    sender.input(LazyThumbnailTaskInput::Completed);
                }
            })
            .expect("Failed to spawn lazy thumbnail completion relay");

        for _ in 0..parallelism() {
            let runner = runner.clone();
            let rx = work_rx.clone();
            thread::Builder::new()
                .name("lazy_thumbnail".to_owned())
                .spawn(move || {
                    lower_priority();
                    runner.run(rx);
                })
                .expect("Failed to spawn lazy thumbnail runner");
        }
        // Dropping the scheduler's receiver here closes the receiving
        // side once the runner threads finish their current jobs: on
        // a later Configure the runner pool exits cleanly instead of
        // sitting blocked forever on a channel nobody sends to.
        drop(work_rx);
        self.work_tx = Some(work_tx);
    }

    /// The freshest viewport center: taken from the newest request (highest
    /// sequence number), since sequence ordering is global while center
    /// values are grid positions that jump when switching albums.
    fn latest_center(&self) -> f64 {
        self.pending
            .values()
            .max_by_key(|r| r.ranking.priority)
            .map_or(0.0, |r| r.ranking.center)
    }

    /// Cull pending requests when the map exceeds the high water mark:
    /// the farthest-from-viewport and oldest requests go first.
    fn cull(&mut self) {
        if self.pending.len() <= PENDING_HIGH_WATER {
            return;
        }
        let center = self.latest_center();
        let ceiling = self
            .pending
            .values()
            .map(|r| r.ranking.priority)
            .max()
            .unwrap_or(0);

        let mut scored: Vec<(f64, VisualId)> = self
            .pending
            .iter()
            .map(|(id, r)| (r.ranking.evaluate(center, ceiling), id.clone()))
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0)); // worst first

        let excess = self.pending.len() - PENDING_HIGH_WATER;
        for (_, id) in scored.into_iter().take(excess) {
            self.pending.remove(&id);
        }
        trace!("Culled {} stale pending requests", excess);
    }

    /// Submit pending requests to runner threads, closest to the viewport
    /// center first (ties broken by recency). Unsubmitted requests stay
    /// pending, so newer scroll positions can re-rank them.
    fn drain(&mut self) {
        // Hand a small batch to the bounded channel per pass. Drain runs
        // again after every completion, so the channel stays shallow: the
        // FIFO tracks the freshest ranking instead of hoarding stale work.
        const BATCH: usize = 16;

        let Some(ref work_tx) = self.work_tx else {
            return;
        };
        let work_tx = work_tx.clone();

        if self.pending.is_empty() {
            trace!("Lazy thumbnail queue is empty");
            return;
        }

        self.cull();

        // Latest viewport center among pending requests: the requests
        // themselves are the freshest knowledge of where the user is looking.
        let center = self.latest_center();
        let ceiling = self
            .pending
            .values()
            .map(|r| r.ranking.priority)
            .max()
            .unwrap_or(0);

        let mut requests: Vec<Request> = self.pending.values().cloned().collect();
        requests.sort_by(|a, b| {
            a.ranking
                .evaluate(center, ceiling)
                .total_cmp(&b.ranking.evaluate(center, ceiling))
                .then(b.ranking.priority.cmp(&a.ranking.priority)) // newer first on ties
        });

        // FIFO tracks the freshest ranking instead of hoarding stale work.
        let mut sent = 0usize;
        for request in requests.into_iter().take(BATCH) {
            let id = request.visual.visual_id.clone();
            match work_tx.try_send(request) {
                Ok(()) => {
                    sent += 1;
                    self.pending.remove(&id);
                }
                Err(crossbeam_channel::TrySendError::Full(_)) => {
                    break; // channel full; keep pending and retry on next event
                }
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    error!("Lazy thumbnail work queue disconnected");
                    return;
                }
            }
        }

        if sent > 0 {
            info!(
                "Scheduler handed {} thumbnail request(s) to workers (pending: {})",
                sent,
                self.pending.len()
            );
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

/// True when a staged request was queued in an older epoch than the current
/// one, i.e. from a view the user has left. Equal and newer epochs proceed.
fn is_stale(request: &Request, current_epoch: ThumbnailEpoch) -> bool {
    request.epoch < current_epoch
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

    /// Signalled after each generation attempt so the scheduler refills the
    /// work queue (and can honor newer priorities).
    completion_tx: crossbeam_channel::Sender<()>,

    /// Current epoch, shared with the scheduler; see `Generate`. Requests from
    /// older epochs are skipped, so a view switch abandons staged work.
    epoch: Arc<AtomicU64>,
}

impl Runner {
    // Takes ownership of the channel endpoint, which the runner drains until
    // the scheduler drops its sender.
    #[allow(clippy::needless_pass_by_value)]
    pub fn run(&self, rx: crossbeam_channel::Receiver<Request>) {
        info!("Lazy thumbnail runner started");
        while let Ok(request) = rx.recv() {
            self.execute(request);
        }
        info!("Lazy thumbnail runner stopped");
    }

    fn execute(&self, request: Request) {
        // Acquire pairs with the scheduler's Release store, so observing a
        // new epoch also observes the work published before it.
        if is_stale(&request, self.epoch.load(AtomicOrdering::Acquire)) {
            trace!(
                "Skipping {:?}: superseded by a newer view (epoch {} < {})",
                request.visual.visual_id,
                request.epoch,
                self.epoch.load(AtomicOrdering::Relaxed)
            );
            // Still signal completion so the scheduler hands out newer work.
            self.signal_completion();
            return;
        }
        let visual = request.visual;

        if !state::reserve(&visual.visual_id) {
            trace!(
                "Skipping {:?}: reserved elsewhere (queued, in flight, or failed)",
                visual.visual_id
            );
            // Nothing ran, but the scheduler still needs to hear back so it
            // hands out the next request; otherwise the remaining pending
            // work would never be submitted again.
            self.signal_completion();
            return;
        }

        let in_flight = self.in_flight.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        info!(
            "Generating thumbnail for {:?} (in flight: {})",
            visual.visual_id, in_flight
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

        if let Ok(()) = outcome {
            info!(
                "Thumbnail ready for {:?} (in flight: {})",
                visual.visual_id,
                self.in_flight.load(AtomicOrdering::Relaxed)
            );
            state::mark_done(&visual.visual_id);
            self.thumbnail_state
                .write()
                .ready
                .insert(visual.visual_id.clone());
        } else {
            info!(
                "Thumbnail failed for {:?} (in flight: {})",
                visual.visual_id,
                self.in_flight.load(AtomicOrdering::Relaxed)
            );
            self.thumbnail_state
                .write()
                .failed
                .insert(visual.visual_id.clone());
        }

        // Let the scheduler refill the work queue with the freshest view of
        // the user's scroll position.
        self.signal_completion();
    }

    /// Notify the scheduler that a generation attempt ended (success, failure,
    /// or skip), so it can hand out the next request. Blocks until the relay
    /// thread takes the token: dropping it on a full channel would lose the
    /// drain trigger and stall pending work until the next scroll.
    fn signal_completion(&self) {
        // The completion channel is drained by a dedicated relay thread, so
        // send blocks only if that relay is backed up, not indefinitely.
        let _ = self.completion_tx.send(());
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
            block_on(async {
                self.photo_thumbnailer
                    .thumbnail2(path, ThumbnailSize::Large, ThumbnailQuality::Normal)
                    .await
            })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn ranking(index: usize, priority: ThumbnailPriority) -> Ranking {
        Ranking {
            priority,
            center: 10.0,
            index,
            len: 100,
        }
    }

    #[test]
    fn distance_dominates_recency() {
        // Near but old beats far but new: the recency term is a small epsilon.
        let near_old = ranking(11, 0);
        let far_new = ranking(60, 999_999);
        assert!(near_old.evaluate(10.0, 999_999) < far_new.evaluate(10.0, 999_999));
    }

    #[test]
    fn recency_tiebreaks_equal_distance() {
        let older = ranking(15, 1);
        let newer = ranking(5, 2); // same |index - center| = 5
        assert!(newer.evaluate(10.0, 2) < older.evaluate(10.0, 2));
    }

    #[test]
    fn score_normalizes_by_len() {
        // Doubling len doubles the tolerable distance for the same score.
        let short = Ranking {
            priority: 1,
            center: 10.0,
            index: 20,
            len: 100,
        };
        let long = Ranking {
            priority: 1,
            center: 10.0,
            index: 30,
            len: 200,
        };
        assert!((short.evaluate(10.0, 1) - long.evaluate(10.0, 1)).abs() < 1e-12);
    }

    #[test]
    fn zero_len_and_zero_ceiling_do_not_panic() {
        let r = Ranking {
            priority: 0,
            center: 0.0,
            index: 3,
            len: 0,
        };
        let score = r.evaluate(0.0, 0);
        assert!(score.is_finite());
    }

    #[test]
    fn score_is_v_shaped_and_symmetric_around_center() {
        // Score falls toward the center and rises away from it, symmetrically.
        let at = |index: usize| ranking(index, 1).evaluate(10.0, 10);
        assert!(at(10) < at(5) && at(10) < at(15));
        assert!((at(5) - at(15)).abs() < 1e-12);
    }

    #[test]
    fn score_grows_farther_from_center() {
        let at = |index: usize| ranking(index, 1).evaluate(10.0, 10);
        assert!(at(20) < at(30));
    }

    #[test]
    fn stale_epochs_are_detected() {
        let request = Request {
            visual: visual_stub(),
            epoch: 3,
            ranking: ranking(0, 0),
        };
        assert!(is_stale(&request, 4));
        assert!(!is_stale(&request, 3));
        assert!(!is_stale(&request, 2));
    }

    fn visual_stub() -> Arc<Visual> {
        Arc::new(Visual {
            visual_id: VisualId::new("test-visual".to_string()),
            parent_path: PathBuf::new(),
            video_id: None,
            video_path: None,
            video_transcoded_path: None,
            video_duration: None,
            video_orientation: None,
            picture_id: None,
            picture_path: None,
            picture_orientation: None,
            motion_photo_video_path: None,
            ordering_ts: chrono::Utc::now(),
            is_selfie: None,
            is_live_photo: false,
            is_transcode_required: None,
            location: None,
        })
    }
}
