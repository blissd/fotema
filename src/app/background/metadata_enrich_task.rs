// SPDX-FileCopyrightText: © 2027 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::Result;
use fotema_core::PictureId;
use fotema_core::VideoId;
use fotema_core::photo;
use fotema_core::photo::model::Metadata as PhotoMetadata;
use fotema_core::video;
use fotema_core::video::model::Metadata as VideoMetadata;
use rayon::iter::ParallelIterator;
use rayon::prelude::*;
use relm4::Worker;
use relm4::prelude::*;
use relm4::shared_state::Reducer;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tracing::{debug, error, info};

use crate::app::components::progress_monitor::{
    MonitorTaskName, ProgressMonitor, ProgressMonitorInput,
};

#[derive(Debug)]
pub enum MetadataEnrichTaskInput {
    Start,
}

#[derive(Debug)]
pub enum MetadataEnrichTaskOutput {
    // Metadata enrichment started.
    Started,

    // Metadata enrichment completed
    Completed(usize),
}

/// Metadata extracted for one item during the shared enrichment pass.
enum Extracted {
    Photo(PictureId, PhotoMetadata),
    Video(VideoId, VideoMetadata),
}

pub struct MetadataEnrichTask {
    // Stop flag
    stop: Arc<AtomicBool>,

    // Danger! Don't hold the repo mutex for too long as it blocks viewing images.
    photo_repo: photo::Repository,
    video_repo: video::Repository,

    progress_monitor: Arc<Reducer<ProgressMonitor>>,
}

impl MetadataEnrichTask {
    // Parameters are taken by value because they are moved into spawned
    // background closures and therefore must be owned here.
    #[allow(clippy::needless_pass_by_value)]
    fn enrich(
        stop: Arc<AtomicBool>,
        mut photo_repo: photo::Repository,
        mut video_repo: video::Repository,
        progress_monitor: Arc<Reducer<ProgressMonitor>>,
        sender: &ComponentSender<MetadataEnrichTask>,
    ) -> Result<()> {
        let start = std::time::Instant::now();

        let photos = photo_repo.find_need_metadata_update()?;
        let videos = video_repo.find_need_metadata_update()?;

        let count = photos.len() + videos.len();
        debug!("Found {} items as candidates for enriching", count);

        // Short-circuit before sending progress messages to stop
        // banner from appearing and disappearing.
        if count == 0 {
            let _ = sender.output(MetadataEnrichTaskOutput::Completed(count));
            return Ok(());
        }

        let _ = sender.output(MetadataEnrichTaskOutput::Started);

        progress_monitor.emit(ProgressMonitorInput::Start(MonitorTaskName::Enrich, count));

        let extracted: Vec<Extracted> = photos
            .par_iter()
            .map(|pic| {
                let result = photo::metadata::from_path(pic.sandbox_path())
                    .map(|m| Extracted::Photo(pic.picture_id, m));
                progress_monitor.emit(ProgressMonitorInput::Advance);
                result
            })
            .chain(videos.par_iter().map(|vid| {
                let result = video::metadata::from_path(vid.sandbox_path())
                    .map(|m| Extracted::Video(vid.video_id, m));
                progress_monitor.emit(ProgressMonitorInput::Advance);
                result
            }))
            .take_any_while(|_| !stop.load(Ordering::Relaxed))
            .flatten()
            .collect();

        let photo_metadatas: Vec<_> = extracted
            .iter()
            .filter_map(|e| match e {
                Extracted::Photo(id, m) => Some((*id, m.clone())),
                Extracted::Video(_, _) => None,
            })
            .collect();

        let video_metadatas: Vec<_> = extracted
            .into_iter()
            .filter_map(|e| match e {
                Extracted::Photo(_, _) => None,
                Extracted::Video(id, m) => Some((id, m)),
            })
            .collect();

        photo_repo.add_metadatas(photo_metadatas)?;
        video_repo.add_metadata(video_metadatas)?;

        progress_monitor.emit(ProgressMonitorInput::Complete);

        info!(
            "Extracted {} metadatas in {} seconds.",
            count,
            start.elapsed().as_secs()
        );

        if let Err(e) = sender.output(MetadataEnrichTaskOutput::Completed(count)) {
            error!(
                "Failed sending MetadataEnrichTaskOutput::Completed: {:?}",
                e
            );
        }

        Ok(())
    }
}

impl Worker for MetadataEnrichTask {
    type Init = (
        Arc<AtomicBool>,
        photo::Repository,
        video::Repository,
        Arc<Reducer<ProgressMonitor>>,
    );
    type Input = MetadataEnrichTaskInput;
    type Output = MetadataEnrichTaskOutput;

    fn init(
        (stop, photo_repo, video_repo, progress_monitor): Self::Init,
        _sender: ComponentSender<Self>,
    ) -> Self {
        MetadataEnrichTask {
            stop,
            photo_repo,
            video_repo,
            progress_monitor,
        }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            MetadataEnrichTaskInput::Start => {
                debug!("Enriching metadata...");
                let photo_repo = self.photo_repo.clone();
                let video_repo = self.video_repo.clone();
                let stop = self.stop.clone();
                let progress_monitor = self.progress_monitor.clone();

                // Avoid runtime panic from calling block_on
                rayon::spawn(move || {
                    if let Err(e) = MetadataEnrichTask::enrich(
                        stop,
                        photo_repo,
                        video_repo,
                        progress_monitor,
                        &sender,
                    ) {
                        error!("Failed to enrich metadata: {}", e);
                    }
                });
            }
        }
    }
}
