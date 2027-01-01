// SPDX-FileCopyrightText: © 2026 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared helpers for updating photo grids when lazy thumbnails become ready.
//!
//! Grid items are recycled by GTK as the user scrolls, so the widgets of a
//! grid item will, over its lifetime, display several different visuals.
//! Thumbnail readiness is therefore exposed as a [`U64Binding`] version
//! counter on each item: `bind()` connects a repaint handler to the binding
//! of the visual currently assigned to the item, and remembers the previous
//! binding so its handler can be disconnected when the item is recycled.
//!
//! [`ThumbnailQueue`] bundles the album-level state for lazy thumbnail
//! generation (request sender, priority counter, scroll-trigger policy, and
//! the set of thumbnail state ids already applied), and [`ThumbnailBound`]
//! bundles the per-item version binding and repaint handler.

use crate::app::background::lazy_thumbnail_task::{
    LazyThumbnailTaskInput, Ranking, ThumbnailEpoch, ThumbnailPriority,
};
use crate::app::background::thumbnail_state::ThumbnailState;
use fotema_core::thumbnailify::{ThumbnailSize, Thumbnailer};
use fotema_core::visual::VisualId;
use relm4::binding::{Binding, I32Binding, U64Binding};
use relm4::gtk;
use relm4::gtk::glib;
use relm4::gtk::prelude::AdjustmentExt;
use relm4::gtk::prelude::ObjectExt;
use relm4::gtk::prelude::ScrollableExt;
use relm4::gtk::prelude::WidgetExt;
use relm4::typed_view::grid::{RelmGridItem, TypedGridView};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use tracing::trace;

const SETTLE_MILLIS: u64 = 250;

/// A grid item whose thumbnail can be lazily generated.
pub trait ThumbnailableGridItem {
    /// Identifier of the visual displayed by this grid item.
    fn visual_id(&self) -> &fotema_core::visual::VisualId;

    /// Version counter for the item's thumbnail. Incremented when a newly
    /// generated thumbnail should be painted.
    fn thumbnail_version(&self) -> &U64Binding;

    /// Path of the source file, for fail-marker checks.
    fn host_path(&self) -> &Path;

    /// Hash used to locate (or store) the item's thumbnail.
    fn thumbnail_hash(&self) -> String;
}

/// Per-item thumbnail state: the version binding bumped when a thumbnail
/// becomes ready or fails, and the repaint handler connected to the version
/// binding of the visual the recycled item last displayed (so the stale
/// handler can be disconnected on the next bind).
#[derive(Debug, Default)]
pub struct ThumbnailBound {
    version: U64Binding,
    reload: Option<(U64Binding, glib::SignalHandlerId)>,
}

impl ThumbnailBound {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn version(&self) -> &U64Binding {
        &self.version
    }

    /// Bind the picture to this item's thumbnail: connect a repaint handler to
    /// the thumbnail version binding (after disconnecting the previous item's
    /// handler) and paint the current thumbnail synchronously so the freshly
    /// bound item is correct immediately, not just on notify.
    pub fn bind(
        &mut self,
        picture: &gtk::Picture,
        edge_length: &I32Binding,
        thumbnailer: &Rc<Thumbnailer>,
        host_path: &Path,
        narrow_edge_length: i32,
    ) {
        bind_thumbnail_reload(
            &self.version,
            edge_length,
            &mut self.reload,
            picture,
            thumbnailer.clone(),
            host_path,
            narrow_edge_length,
        );
        paint_thumbnail(
            picture,
            thumbnailer,
            host_path,
            edge_length.value(),
            narrow_edge_length,
        );
    }
}

/// Bump `thumbnail_version` on every grid item whose thumbnail has become ready
/// or has definitively failed (fail marker written to the thumbnails cache)
/// since the last call. `applied` remembers ids already handled, so each
/// thumbnail triggers a repaint once rather than on every later state change
/// (which would re-decode every ready thumbnail on the main thread).
/// The version binding notifies the item's repaint handler (connected in
/// [`bind_thumbnail_reload`]), which re-reads the thumbnail from disk.
///
/// Returns the number of grid items updated.
fn apply_thumbnail_state<T, S>(
    grid: &mut TypedGridView<T, S>,
    st: &ThumbnailState,
    applied: &mut HashSet<VisualId>,
) -> usize
where
    T: RelmGridItem + ThumbnailableGridItem,
    S: relm4::typed_view::RelmSelectionExt,
{
    if st.is_empty() {
        return 0;
    }

    let mut updated = 0;
    for id in st.newly_applied(applied) {
        // find() searches the unfiltered store and returns a store index, so
        // use get() with it (get_visible would index the filtered model with
        // a store position). The item's binding is the same in either model.
        if let Some(index) = grid.find(|item| item.visual_id() == id)
            && let Some(item) = grid.get(index)
        {
            let binding = item.borrow().thumbnail_version().clone();
            binding.set(binding.get() + 1);
            updated += 1;
        }
    }
    updated
}

/// Repaint a picture widget with the item's thumbnail, a broken placeholder
/// if a fail marker exists for the source file, or a neutral placeholder if
/// no thumbnail file exists.
fn paint_thumbnail(
    picture: &gtk::Picture,
    thumbnailer: &Thumbnailer,
    host_path: &Path,
    edge_length: i32,
    narrow_edge_length: i32,
) {
    if thumbnailer.is_failed(host_path) {
        // Generation was attempted and gave up (fail marker in the
        // thumbnails cache). Distinct from "not yet generated".
        paint_icon(picture, "item-missing-symbolic");
        return;
    }

    let thumbnail_size = if edge_length == narrow_edge_length {
        ThumbnailSize::Normal
    } else {
        ThumbnailSize::Large
    };

    let thumbnail_path =
        thumbnailer.nearest_thumbnail(&thumbnailer.thumbnail_hash(host_path), thumbnail_size);
    if let Some(path) = thumbnail_path {
        picture.set_filename(Some(path));
        picture.set_content_fit(gtk::ContentFit::Cover);
    } else {
        paint_icon(picture, "image-missing-symbolic");
    }
}

/// Paint a symbolic icon as the picture's contents.
///
/// The app's icons are looked up through the icon theme (after registering
/// their gresource directory) rather than rasterised directly, so GTK treats
/// them as symbolic and recolours them from the widget's CSS `color`. That
/// keeps the icon visible in both light and dark themes.
pub fn paint_icon(picture: &gtk::Picture, icon: &str) {
    thread_local! {
        // Resolved paintables are cached: icon theme lookups are expensive,
        // and a scroll repaints hundreds of grid items at once. Uses are all
        // on the main thread, so a thread-local cache suffices.
        static CACHE: RefCell<HashMap<(String, i32), gtk::IconPaintable>> =
            RefCell::new(HashMap::new());
    }
    let scale = picture.scale_factor();
    let key = (icon.to_string(), scale);
    let paintable = CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(paintable) = cache.get(&key) {
            return paintable.clone();
        }
        let theme = gtk::IconTheme::for_display(&picture.display());
        theme.add_resource_path("/app/fotema/Fotema/icons");
        let paintable = theme.lookup_icon(
            icon,
            &[],
            128,
            scale,
            gtk::TextDirection::None,
            gtk::IconLookupFlags::empty(),
        );
        cache.insert(key, paintable.clone());
        paintable
    });
    picture.set_paintable(Some(&paintable));
    picture.set_content_fit(gtk::ContentFit::Contain);
}

/// Connect a repaint handler to an item's thumbnail version binding, after
/// disconnecting the handler of the previously bound item (grid items are
/// recycled, so `previous` carries the stale binding between `bind()` calls).
fn bind_thumbnail_reload(
    version: &U64Binding,
    edge_length: &relm4::binding::I32Binding,
    previous: &mut Option<(U64Binding, gtk::glib::SignalHandlerId)>,
    picture: &gtk::Picture,
    thumbnailer: Rc<Thumbnailer>,
    host_path: &Path,
    narrow_edge_length: i32,
) {
    if let Some((old_binding, old_handler)) = previous.take() {
        old_binding.disconnect(old_handler);
    }
    let edge_length = edge_length.clone();
    let picture = picture.clone();
    let host_path = host_path.to_owned();
    let handler = version.connect_notify_local(Some("value"), move |_binding, _pspec| {
        paint_thumbnail(
            &picture,
            &thumbnailer,
            &host_path,
            edge_length.value(),
            narrow_edge_length,
        );
    });
    *previous = Some((version.clone(), handler));
}

/// Scroll-trigger policy shared by the album components: queue generation
/// when scrolling settles, or when the viewport has moved at least half a
/// screen since the last queue run.
pub struct ScrollTrigger {
    /// Invoked when the settle timer fires (scrolling stopped).
    on_settle: std::rc::Rc<dyn Fn()>,

    /// Source id of the pending settle timer, if any. Shared with the timer
    /// callback, which clears it after firing: glib removes a source
    /// automatically once it has run, and removing an already-fired source
    /// panics.
    settle_source: std::rc::Rc<std::cell::Cell<Option<glib::SourceId>>>,

    /// Viewport center at the last queue run, in scroll units.
    last_center: f64,

    /// Viewport height at the last queue run, in scroll units.
    last_page: f64,
}

impl ScrollTrigger {
    /// `on_settle` is called ~250ms after the last scroll tick; typically it
    /// sends the album's `QueueLazyThumbnails` input.
    pub fn new(on_settle: std::rc::Rc<dyn Fn()>) -> Self {
        ScrollTrigger {
            on_settle,
            settle_source: std::rc::Rc::new(std::cell::Cell::new(None)),
            last_center: f64::NAN,
            last_page: 0.0,
        }
    }

    /// Called on every scroll tick. Re-arms the settle timer and returns
    /// `true` when the viewport has moved far enough to queue immediately.
    pub fn on_scroll(&mut self, value: f64, page: f64) -> bool {
        let queue_now = self.should_queue(value, page);
        self.arm_settle();
        queue_now
    }

    /// Pure decision: has the viewport moved far enough since the last queue
    /// run to warrant queueing now, or must the caller wait for settling?
    fn should_queue(&self, value: f64, page: f64) -> bool {
        let center = value + page / 2.0;
        let moved = if self.last_center.is_nan() {
            f64::INFINITY // first ever scroll position always queues
        } else {
            (center - self.last_center).abs()
        };
        moved >= self.last_page.max(page) / 2.0
    }

    fn arm_settle(&mut self) {
        // Remove only a still-pending source; an already-fired one is gone
        // and removing it again would panic.
        if let Some(source) = self.settle_source.replace(None) {
            source.remove();
        }
        let on_settle = self.on_settle.clone();
        let settle_source = self.settle_source.clone();
        self.settle_source.set(Some(glib::timeout_add_local_once(
            std::time::Duration::from_millis(SETTLE_MILLIS),
            move || {
                settle_source.set(None); // fired; the id is no longer live
                on_settle();
            },
        )));
    }

    /// Record that a queue run happened at this scroll position.
    fn mark_run(&mut self, value: f64, page: f64) {
        self.last_center = value + page / 2.0;
        self.last_page = page;
    }
}

/// Everything an album view needs to display and lazily generate thumbnails.
/// Constructed once in the app and cloned into each album's `Init` tuple.
#[derive(Clone)]
pub struct ThumbnailContext {
    /// Generates and locates thumbnails on disk; also used synchronously when
    /// painting grid items and pins.
    pub thumbnailer: Rc<Thumbnailer>,

    /// Sender for requesting lazy thumbnail generation.
    lazy_sender: relm4::Sender<LazyThumbnailTaskInput>,

    /// Monotonic counter for assigning priority to lazy thumbnail requests.
    /// Larger = more recently requested. Only a recency stamp, so one
    /// app-wide counter is fine.
    counter: Arc<AtomicU64>,

    /// Shared, monotonically increasing generation counter over queue runs;
    /// see `LazyThumbnailTaskInput::Generate`. Bumped once per run; the worker
    /// discards pending and staged requests from older epochs, so switching
    /// views starts the new view's thumbnails at once.
    epoch: Arc<AtomicU64>,
}

impl ThumbnailContext {
    pub fn new(
        thumbnailer: Rc<Thumbnailer>,
        lazy_sender: relm4::Sender<LazyThumbnailTaskInput>,
    ) -> Self {
        ThumbnailContext {
            thumbnailer,
            lazy_sender,
            counter: Arc::new(AtomicU64::new(0)),
            epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Allocate a priority: a monotonic sequence number where larger means
    /// more recently requested.
    pub fn priority(&self) -> ThumbnailPriority {
        self.counter.fetch_add(1, AtomicOrdering::Relaxed)
    }

    /// Mint a new epoch for a queue run: a newer run supersedes the previous
    /// run's pending and staged requests. Acquire/release so a runner that
    /// observes the new epoch also observes the requests queued before it.
    /// Worst case under weaker ordering is a wasted generation, but the cost
    /// of the stronger barrier is nil here.
    pub fn bump_epoch(&self) -> ThumbnailEpoch {
        self.epoch.fetch_add(1, AtomicOrdering::AcqRel) + 1
    }

    /// Current epoch without bumping it.
    fn current_epoch(&self) -> ThumbnailEpoch {
        self.epoch.load(AtomicOrdering::Acquire)
    }

    pub fn send_generate(&self, visual_id: VisualId, ranking: Ranking) {
        let epoch = self.current_epoch();
        let _ = self
            .lazy_sender
            .send(LazyThumbnailTaskInput::Generate(visual_id, epoch, ranking));
    }

    /// Build the per-album queue state for a grid album.
    fn queue(&self, lookahead_screens: f64, on_settle: Rc<dyn Fn()>) -> ThumbnailQueue {
        ThumbnailQueue {
            scroll_trigger: ScrollTrigger::new(on_settle),
            applied: HashSet::new(),
            lookahead_screens,
            context: self.clone(),
        }
    }
}

/// Album-level state for lazy thumbnail generation: the scroll-trigger
/// policy and the set of thumbnail-state ids already applied to grid items.
/// Request plumbing (sender, priority, epoch) lives in `ThumbnailContext`.
pub struct ThumbnailQueue {
    context: ThumbnailContext,

    /// Decides when a scroll position warrants a queue run: on settle or
    /// after moving at least half a screen.
    scroll_trigger: ScrollTrigger,

    /// Thumbnail-state ids already applied to grid items, so each ready or
    /// failed thumbnail triggers a repaint once. Optimization to stop the UI
    /// from freezing: without it, every state-change notification repainted
    /// (re-decoded) every already-ready thumbnail on the main thread.
    applied: HashSet<VisualId>,

    /// Extra viewport screens to look ahead when queueing, since some albums
    /// have taller or more variable tiles.
    lookahead_screens: f64,
}

impl ThumbnailQueue {
    /// `on_settle` is called ~250ms after the last scroll tick; typically it
    /// sends the album's `QueueLazyThumbnails` input.
    pub fn from_context(
        context: &ThumbnailContext,
        lookahead_screens: f64,
        on_settle: Rc<dyn Fn()>,
    ) -> Self {
        context.queue(lookahead_screens, on_settle)
    }

    /// Request thumbnails for items in the visible viewport without one.
    pub fn queue_visible<T, S>(&mut self, grid: &TypedGridView<T, S>)
    where
        T: RelmGridItem + ThumbnailableGridItem,
        S: relm4::typed_view::RelmSelectionExt,
    {
        if grid.is_empty() {
            return;
        }
        let Some(vadj) = grid.view.vadjustment() else {
            return;
        };
        let viewport_start = vadj.value();
        let viewport_height = vadj.page_size();
        if viewport_height <= 0.0 {
            // Viewport not allocated yet.
            return;
        }
        // One epoch per queue run: a newer run (view switch, scroll settle)
        // supersedes the previous run's pending and staged requests. Only
        // after the early returns, so an aborted run with nothing to queue
        // does not abandon in-flight work from the previous run.
        self.context.bump_epoch();
        // Use the filtered view's geometry: the unfiltered model holds items
        // hidden by the album's filter (e.g. pictures while the Video view is
        // active), and the scroll adjustment measures only visible items.
        let Some(model) = grid.view.model() else {
            return;
        };
        let len = relm4::gtk::prelude::ListModelExt::n_items(&model) as usize;
        if len == 0 {
            return;
        }

        self.scroll_trigger
            .mark_run(viewport_start, viewport_height);

        // Average scroll extent consumed by one item (accounts for multiple
        // tiles per row and GTK's spacing). No clamping: the average is what
        // keeps the window aligned with what's actually on screen.
        let upper = vadj.upper();
        let (first_index, last_index, center) = visible_window(
            viewport_start,
            viewport_height,
            upper,
            len,
            self.lookahead_screens,
        );

        // Index window is derived from the scroll adjustment, which measures
        // only visible (filtered) items, so look items up in the filtered
        // model: the unfiltered model holds items hidden by the album's filter
        // (e.g. pictures while the Video view is active).
        for index in first_index..last_index {
            // Model position; usize index into a bounded window over the grid
            // contents, comfortably inside u32.
            #[allow(clippy::cast_possible_truncation)]
            let Some(item) = grid.get_visible(index as u32) else {
                continue;
            };
            let borrowed = item.borrow();
            if self.context.thumbnailer.is_failed(borrowed.host_path()) {
                // Fail marker exists; generation gave up on this file.
                continue;
            }
            // Grid display needs Large (photos and videos both write Large).
            // Check exactly that size so a merely-displayable smaller file
            // doesn't suppress generation.
            let has_thumbnail = self
                .context
                .thumbnailer
                .has_thumbnail(&borrowed.thumbnail_hash(), ThumbnailSize::Large);
            if has_thumbnail {
                continue;
            }
            let visual_id = borrowed.visual_id().clone();
            drop(borrowed);
            let priority = self.context.priority();
            self.context.send_generate(
                visual_id,
                Ranking {
                    priority,
                    center,
                    index,
                    len,
                },
            );
        }
    }

    /// Called on every scroll tick: queue immediately when the viewport has
    /// moved far enough, otherwise queue when scrolling settles. Returns `true`
    /// when the caller should queue now.
    pub fn on_scroll(&mut self, value: f64, page: f64) -> bool {
        self.scroll_trigger.on_scroll(value, page)
    }

    /// Bump the version binding of every grid item whose thumbnail has become
    /// ready or failed since the last call.
    pub fn apply_state<T, S>(&mut self, grid: &mut TypedGridView<T, S>, st: &ThumbnailState)
    where
        T: RelmGridItem + ThumbnailableGridItem,
        S: relm4::typed_view::RelmSelectionExt,
    {
        apply_thumbnail_state(grid, st, &mut self.applied);
    }

    /// Forget which thumbnail states have been applied, after the grid's model
    /// has been rebuilt. Freshly bound grid items for already-applied visuals
    /// would otherwise never repaint, holding a stale placeholder.
    pub fn reset_applied(&mut self) {
        self.applied.clear();
    }
}

/// Estimate the index window covering the viewport (plus lookahead below) and
/// the viewport center as a fractional item index, from the scrolled window's
/// adjustment extents. The proportional estimate overshoots at the bottom of
/// the grid (the adjustment's upper bound includes trailing space past the
/// last tile), so the window is anchored to always cover at least one screen.
// Scroll-offset arithmetic mixes f64 (GTK adjustment values) with usize item
// indexes and u32 model positions. Values are derived from viewport extents
// and grid lengths, always non-negative and bounded by real widget sizes, so
// the casts stay below.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn visible_window(
    start: f64,
    height: f64,
    upper: f64,
    len: usize,
    lookahead_screens: f64,
) -> (usize, usize, f64) {
    // Average scroll extent consumed by one item (accounts for multiple tiles
    // per row and GTK's spacing). No clamping: the average is what keeps the
    // window aligned with what's actually on screen.
    let step = (upper / len as f64).max(1.0);
    let first_index = (start / step).floor() as usize;
    // Scan ahead below the viewport so scrolling doesn't outrun generation.
    let last_index = (((start + height * (1.0 + lookahead_screens)) / step).ceil() as usize)
        .clamp(first_index + 1, len);
    // Anchor so at least one screen of items is always covered.
    let screen_items = (height / step).ceil() as usize;
    let first_index = first_index.min(len.saturating_sub(screen_items));
    let last_index = last_index.clamp(first_index + 1, len);
    // The viewport's top edge usually truncates a row: include one extra
    // screen-worth of items above the window so the partially visible row is
    // always covered despite sub-row drift in the per-item step estimate.
    // Cheap: has_thumbnail skips anything already generated.
    let first_index = first_index.saturating_sub(screen_items);
    let last_index = last_index.clamp(first_index + 1, len);
    trace!(
        "visible_window: start={} height={} upper={} step={} indexes=({}, {}) len={}",
        start, height, upper, step, first_index, last_index, len
    );
    // Viewport center as a fractional item index, for distance-based
    // prioritization in the background task.
    let center = (start + height / 2.0) / step;
    (first_index, last_index, center)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 100 items, 1 scroll unit each: a 10-unit viewport covers 10 items.
    const LEN: usize = 100;

    fn window(start: f64, height: f64, lookahead: f64) -> (usize, usize, f64) {
        visible_window(start, height, LEN as f64, LEN, lookahead)
    }

    #[test]
    fn covers_full_screen_at_top() {
        let (first, last, _) = window(0.0, 10.0, 0.0);
        assert_eq!((first, last), (0, 10));
    }

    #[test]
    fn lookahead_widens_window() {
        let (first, last_plain, _) = window(0.0, 10.0, 0.0);
        let (_, last_lookahead, _) = window(0.0, 10.0, 1.5);
        assert_eq!(first, first);
        assert!(last_lookahead > last_plain);
        assert_eq!(last_lookahead, 25); // 10 + 1.5 screens
    }

    #[test]
    fn bottom_does_not_collapse_onto_last_items() {
        // Near the bottom, the proportional estimate overshoots because the
        // adjustment's upper bound includes trailing space; the anchor must
        // keep a full screen covered.
        let (first, last, _) = window(95.0, 5.0, 0.0);
        assert_eq!(first, LEN - 10); // anchored to one screen, then one
        // screen above for the truncated row
        assert_eq!(last, LEN);
    }

    #[test]
    fn bottom_covers_truncated_row_above() {
        // Parked at the very bottom, the viewport shows the last row plus the
        // truncated row above it; both must be inside the window.
        let (first, last, _) = window(LEN as f64 - 5.0, 5.0, 0.0);
        assert_eq!(last, LEN);
        assert!(
            first <= LEN - 10,
            "first={first} must cover the penultimate row"
        );
    }

    #[test]
    fn window_respects_len() {
        let (first, last, _) = visible_window(0.0, 10.0, 3.0, 3, 1.5);
        assert_eq!(first, 0);
        assert_eq!(last, 3);
    }

    #[test]
    fn center_is_fractional_midpoint() {
        let (_, _, center) = window(0.0, 10.0, 0.0);
        assert!((center - 5.0).abs() < 1e-12);
        let (_, _, center) = window(10.0, 10.0, 0.0);
        assert!((center - 15.0).abs() < 1e-12);
    }

    fn trigger() -> ScrollTrigger {
        ScrollTrigger::new(Rc::new(|| {}))
    }

    #[test]
    fn first_scroll_position_always_queues() {
        // last_center starts at NaN: the very first observed position must
        // queue, whatever its page size.
        let mut t = trigger();
        assert!(t.should_queue(0.0, 10.0));
        assert!(t.should_queue(50.0, 10.0));
    }

    #[test]
    fn half_screen_movement_queues() {
        let mut t = trigger();
        t.mark_run(0.0, 10.0); // reference: center 5, page 10
        // Exactly half a screen: boundary is inclusive.
        assert!(t.should_queue(5.0, 10.0));
        assert!(t.should_queue(-5.0, 10.0));
        // Just under half a screen: settles instead of queueing.
        assert!(!t.should_queue(4.9, 10.0));
    }

    #[test]
    fn growing_page_shrinks_required_movement() {
        let mut t = trigger();
        t.mark_run(0.0, 10.0); // center 5
        // max(last_page, page)/2 = 9 with the larger page. Displacement from
        // center 5 to 14 (top 5 with page 18) is 9: exactly the threshold, so
        // queues; to 13.9 (top 4.9): 8.9, below it, so waits for settling.
        assert!(t.should_queue(5.0, 18.0)); // center 14
        assert!(!t.should_queue(4.9, 18.0)); // center 13.9
    }

    #[test]
    fn mark_run_sets_reference_frame() {
        let mut t = trigger();
        t.mark_run(20.0, 10.0); // center 25
        assert!(!t.should_queue(20.0, 10.0));
        assert!(!t.should_queue(24.9, 10.0));
        assert!(t.should_queue(30.0, 10.0));
    }

    #[test]
    fn priority_counters_increase() {
        let ctx = ThumbnailContext::new(
            Rc::new(Thumbnailer::build(Path::new("/tmp/fotema-test-thumbs"))),
            relm4::channel().0,
        );
        assert_eq!(ctx.priority(), 0);
        assert_eq!(ctx.priority(), 1);
        assert_eq!(ctx.priority(), 2);
    }

    #[test]
    fn epoch_starts_at_one() {
        let ctx = ThumbnailContext::new(
            Rc::new(Thumbnailer::build(Path::new("/tmp/fotema-test-thumbs"))),
            relm4::channel().0,
        );
        assert_eq!(ctx.bump_epoch(), 1);
        assert_eq!(ctx.bump_epoch(), 2);
    }

    #[test]
    fn send_generate_stamps_current_epoch() {
        let (tx, rx) = relm4::channel();
        let ctx = ThumbnailContext::new(
            Rc::new(Thumbnailer::build(Path::new("/tmp/fotema-test-thumbs"))),
            tx,
        );
        ctx.bump_epoch(); // epoch 1
        ctx.send_generate(
            VisualId::new("v1".to_string()),
            Ranking {
                priority: 0,
                center: 0.0,
                index: 0,
                len: 1,
            },
        );
        match rx.recv_sync().unwrap() {
            LazyThumbnailTaskInput::Generate(_, epoch, _) => assert_eq!(epoch, 1),
            other => panic!("unexpected message: {other:?}"),
        }
    }
}
