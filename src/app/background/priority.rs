// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Thread scheduling priorities for background work.
//!
//! Nice values follow the usual convention where a lower (more negative)
//! number means a higher scheduling priority. Background work is demoted so
//! it yields to the UI and to interactive work.

/// Priority of rayon global pool workers, which carry background scanning,
/// enrichment, and face detection work. The lowest normal priority.
pub const RAYON_NICE: i32 = 19;

/// Priority of lazy thumbnail runner threads: raised well above rayon so
/// visible thumbnails are produced ahead of background analysis.
pub const LAZY_THUMBNAIL_NICE: i32 = 10;

/// Lower the calling thread's scheduling priority to the given nice value so
/// background work yields to the UI and to other work.
pub fn set_thread_nice(nice: i32) {
    // SAFETY: setpriority is a plain syscall wrapper; PRIO_PROCESS with
    // who 0 targets the calling thread (its tid) on Linux.
    #[allow(unsafe_code)]
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, nice);
    }
}

/// Maximum parallelism of the small pools used for face detection and
/// person recognition: kept low so ML analysis cannot monopolise every
/// core, leaving headroom for thumbnails, the UI, and other tasks.
fn ml_pool_parallelism() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4))
}

/// Build a small background pool whose workers run at [`RAYON_NICE`] for
/// their lifetime. Used for ML analysis (face detection, person
/// recognition) so it cannot crowd out the global rayon pool's work.
pub fn nice_background_pool() -> rayon::ThreadPool {
    rayon::ThreadPoolBuilder::new()
        .num_threads(ml_pool_parallelism())
        .spawn_handler(|thread| {
            // The handler must spawn a thread that runs the worker loop;
            // calling thread.run() here would run a rayon worker on the
            // main thread and never return.
            std::thread::spawn(move || {
                set_thread_nice(RAYON_NICE);
                thread.run();
            });
            Ok(())
        })
        .build()
        .expect("Failed to build background thread pool")
}

/// Configure the global rayon thread pool so all its workers run at
/// [`RAYON_NICE`] for their lifetime. Must be called before any rayon
/// work is dispatched, because rayon spawns its workers lazily on first
/// use.
///
/// Panics if the global pool has already been initialised.
pub fn configure_rayon_pool() {
    rayon::ThreadPoolBuilder::new()
        .spawn_handler(|thread| {
            // The handler must spawn a thread that runs the worker loop;
            // calling thread.run() here would run a rayon worker on the
            // main thread and never return.
            std::thread::spawn({
                move || {
                    set_thread_nice(RAYON_NICE);
                    thread.run();
                }
            });
            Ok(())
        })
        .build_global()
        .expect("Failed to configure rayon global thread pool");
}

/// Current nice value of the calling thread.
#[cfg(test)]
fn current_nice() -> i32 {
    // SAFETY: getpriority is a plain syscall wrapper; PRIO_PROCESS with
    // who 0 targets the calling thread (its tid) on Linux. It never fails
    // for these arguments.
    #[allow(unsafe_code)]
    unsafe {
        libc::getpriority(libc::PRIO_PROCESS, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thumbnail generation must outrank the global rayon pool's work, or
    /// background analysis would delay visible thumbnails again.
    #[test]
    fn thumbnails_outrank_rayon_workers() {
        assert!(LAZY_THUMBNAIL_NICE < RAYON_NICE);
    }

    /// set_thread_nice must be observable via getpriority on the calling
    /// thread, and demotion to RAYON_NICE must succeed even after the thread
    /// has been raised (same-user threads may lower their nice number).
    #[test]
    fn set_thread_nice_changes_calling_thread() {
        set_thread_nice(LAZY_THUMBNAIL_NICE);
        assert_eq!(current_nice(), LAZY_THUMBNAIL_NICE);

        set_thread_nice(RAYON_NICE);
        assert_eq!(current_nice(), RAYON_NICE);
    }

    /// The dedicated ML pool must accept and complete work.
    #[test]
    fn nice_background_pool_runs_work() {
        let pool = nice_background_pool();
        let result = pool.install(|| 21 + 21);
        assert_eq!(result, 42);
    }
}
