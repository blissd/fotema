// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use relm4::Reducible;

#[derive(Debug, Clone, Copy)]
pub enum ThumbnailType {
    Photo,
    Video,
    Face,
}

/// Name of a background task for display purposes (banner titles, progress bar).
/// `background::bootstrap::TaskName` tracks task lifecycle events; this enum is
/// derived from it via `From` so the two can't drift apart.
#[derive(Debug, Clone, Copy)]
pub enum MonitorTaskName {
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

    /// Initial state before any task has started.
    Idle,
}

#[derive(Debug)]
pub enum ProgressMonitorInput {
    Start(MonitorTaskName, usize),
    Advance,
    Complete,
}

/// Monitors the progress of a task and informs subscribers about changes.
pub struct ProgressMonitor {
    // Background task progress is for. None if idle.
    pub task_name: MonitorTaskName,

    /// Current progress
    pub current_count: usize,

    // Final progress
    end_count: usize,
}

impl ProgressMonitor {
    pub fn fraction(&self) -> f64 {
        if self.end_count == 0 {
            0.0
        } else {
            // usize to f64 widening is exact below 2^53, far past any library
            // size; the quotient only feeds a progress bar.
            #[allow(clippy::cast_precision_loss)]
            let fraction = self.current_count as f64 / self.end_count as f64;
            fraction
        }
    }

    pub fn is_complete(&self) -> bool {
        self.current_count == self.end_count
    }
}

impl Reducible for ProgressMonitor {
    type Input = ProgressMonitorInput;

    fn init() -> Self {
        Self {
            task_name: MonitorTaskName::Idle,
            current_count: 0,
            end_count: 0,
        }
    }

    fn reduce(&mut self, input: Self::Input) -> bool {
        match input {
            ProgressMonitorInput::Start(task_name, end_count) => {
                self.task_name = task_name;
                self.end_count = end_count;
                self.current_count = 0;
            }
            ProgressMonitorInput::Advance => {
                if self.current_count < self.end_count {
                    self.current_count += 1;
                }
            }
            ProgressMonitorInput::Complete => {
                self.current_count = self.end_count;
            }
        }
        true // subscribers only notified if 'true' is returned
    }
}
