// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::Result;
use fotema_core::photo::metadata;
use rayon::prelude::*;
use relm4::Worker;
use relm4::prelude::*;
use relm4::shared_state::Reducer;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tracing::{error, info};

use crate::app::components::progress_monitor::{ProgressMonitor, ProgressMonitorInput, TaskName};

#[derive(Debug)]
pub enum PhotoEnrichTaskInput {
    Start,
}

#[derive(Debug)]
pub enum PhotoEnrichTaskOutput {
    // Metadata enrichment started.
    Started,

    // Metadata enrichment completed
    Completed(usize),
}

pub struct PhotoEnrichTask {
    // Stop flag
    stop: Arc<AtomicBool>,

    // Danger! Don't hold the repo mutex for too long as it blocks viewing images.
    repo: fotema_core::photo::Repository,

    progress_monitor: Arc<Reducer<ProgressMonitor>>,
}

impl PhotoEnrichTask {
    // Parameters are taken by value because they are moved into spawned
    // background closures and therefore must be owned here.
    #[allow(clippy::needless_pass_by_value)]
    fn enrich(
        stop: Arc<AtomicBool>,
        mut repo: fotema_core::photo::Repository,
        progress_monitor: Arc<Reducer<ProgressMonitor>>,
        sender: &ComponentSender<PhotoEnrichTask>,
    ) -> Result<()> {
        let start = std::time::Instant::now();

        let unprocessed = repo.find_need_metadata_update()?;

        let count = unprocessed.len();
        info!("Found {} photos as candidates for enriching", count);

        // Short-circuit before sending progress messages to stop
        // banner from appearing and disappearing.
        if count == 0 {
            let _ = sender.output(PhotoEnrichTaskOutput::Completed(count));
            return Ok(());
        }

        let _ = sender.output(PhotoEnrichTaskOutput::Started);

        progress_monitor.emit(ProgressMonitorInput::Start(TaskName::EnrichPhoto, count));

        let metadatas = unprocessed
            .par_iter()
            .take_any_while(|_| !stop.load(Ordering::Relaxed))
            .flat_map(|pic| {
                let result = metadata::from_path(pic.sandbox_path());
                progress_monitor.emit(ProgressMonitorInput::Advance);
                result.map(|m| (pic.picture_id, m))
            })
            .collect();

        repo.add_metadatas(metadatas)?;

        progress_monitor.emit(ProgressMonitorInput::Complete);

        info!(
            "Extracted {} photo metadatas in {} seconds.",
            count,
            start.elapsed().as_secs()
        );

        if let Err(e) = sender.output(PhotoEnrichTaskOutput::Completed(count)) {
            error!("Failed sending PhotoEnrichTaskOutput::Completed: {:?}", e);
        }

        Ok(())
    }
}

impl Worker for PhotoEnrichTask {
    type Init = (
        Arc<AtomicBool>,
        fotema_core::photo::Repository,
        Arc<Reducer<ProgressMonitor>>,
    );
    type Input = PhotoEnrichTaskInput;
    type Output = PhotoEnrichTaskOutput;

    fn init((stop, repo, progress_monitor): Self::Init, _sender: ComponentSender<Self>) -> Self {
        PhotoEnrichTask {
            stop,
            repo,
            progress_monitor,
        }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            PhotoEnrichTaskInput::Start => {
                info!("Enriching photos...");
                let repo = self.repo.clone();
                let stop = self.stop.clone();
                let progress_monitor = self.progress_monitor.clone();

                // Avoid runtime panic from calling block_on
                rayon::spawn(move || {
                    if let Err(e) = PhotoEnrichTask::enrich(stop, repo, progress_monitor, &sender) {
                        error!("Failed to update previews: {}", e);
                    }
                });
            }
        }
    }
}
