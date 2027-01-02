// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::app::SharedState;
use anyhow::Result;
use fotema_core::Visual;
use fotema_core::visual::Repository;
use relm4::Worker;
use relm4::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::{debug, error, info};

#[derive(Debug)]
pub enum LoadLibraryTaskInput {
    Refresh,
}

#[derive(Debug)]
pub enum LoadLibraryTaskOutput {
    Started,
    Done,
}

pub struct LoadLibraryTask {
    repo: Repository,
    state: SharedState,
    library_stale: Arc<AtomicBool>,
}

impl Worker for LoadLibraryTask {
    type Init = (Repository, SharedState, Arc<AtomicBool>);
    type Input = LoadLibraryTaskInput;
    type Output = LoadLibraryTaskOutput;

    fn init((repo, state, library_stale): Self::Init, _sender: ComponentSender<Self>) -> Self {
        Self {
            repo,
            state,
            library_stale,
        }
    }

    fn update(&mut self, msg: LoadLibraryTaskInput, sender: ComponentSender<Self>) {
        match msg {
            LoadLibraryTaskInput::Refresh => {
                let _ = sender.output(LoadLibraryTaskOutput::Started);

                if self.stale_or_empty() {
                    debug!("Library stale or empty so refreshing.");
                    let result = self.load();

                    if let Err(e) = result {
                        error!("Failed load library with: {}", e);
                    }
                }

                let _ = sender.output(LoadLibraryTaskOutput::Done);
            }
        }
    }
}

impl LoadLibraryTask {
    /// Whether the library should be re-read from the repository, i.e. it has been
    /// marked stale by another task, or hasn't been read yet at all.
    fn stale_or_empty(&self) -> bool {
        self.library_stale.load(Ordering::Relaxed) || self.state.read().is_empty()
    }

    fn load(&self) -> Result<()> {
        let mut all = self
            .repo
            .all()?
            .into_iter()
            .map(Arc::new)
            .collect::<Vec<Arc<Visual>>>();

        info!("Loaded {} visual items", all.len());

        let mut index = self.state.write();
        index.clear();
        index.append(&mut all);
        Ok(())
    }
}
