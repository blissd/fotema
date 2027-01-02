// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use relm4::RelmWidgetExt;
use relm4::gtk;
use relm4::gtk::prelude::WidgetExt;
use relm4::prelude::{ComponentParts, ComponentSender, SimpleComponent};
use relm4::shared_state::Reducer;

use std::sync::Arc;

use super::progress_monitor::{MonitorTaskName, ProgressMonitor, ThumbnailType};
use crate::fl;

#[derive(Debug)]
pub enum ProgressPanelInput {
    Update(MonitorTaskName, f64, usize, bool),
}

/// Shows progress of a background task
pub struct ProgressPanel {
    progress_bar: gtk::ProgressBar,
}

#[relm4::component(pub)]
impl SimpleComponent for ProgressPanel {
    type Init = Arc<Reducer<ProgressMonitor>>;
    type Input = ProgressPanelInput;
    type Output = ();

    view! {
        gtk::ProgressBar {
            set_margin_all: 12,
            set_visible: false,
            set_show_text: true,
            set_pulse_step: 0.05,
        }
    }

    fn init(
        progress_monitor: Self::Init,
        progress_bar: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        progress_monitor.subscribe(sender.input_sender(), |data| {
            ProgressPanelInput::Update(
                data.task_name,
                data.fraction(),
                data.current_count,
                data.is_complete(),
            )
        });

        let model = ProgressPanel {
            progress_bar: progress_bar.clone(),
        };

        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, _sender: ComponentSender<Self>) {
        match msg {
            ProgressPanelInput::Update(task_name, fraction, count, is_complete) => {
                if count == 0 {
                    self.progress_bar.set_visible(true);
                    match task_name {
                        MonitorTaskName::Enrich => {
                            self.progress_bar.set_text(Some(&fl!("progress-metadata")));
                        }
                        MonitorTaskName::Thumbnail(ThumbnailType::Photo) => {
                            self.progress_bar
                                .set_text(Some(&fl!("progress-thumbnails-photos")));
                        }
                        MonitorTaskName::Thumbnail(ThumbnailType::Video) => {
                            self.progress_bar
                                .set_text(Some(&fl!("progress-thumbnails-videos")));
                        }
                        MonitorTaskName::Thumbnail(ThumbnailType::Face) => {
                            self.progress_bar
                                .set_text(Some(&fl!("progress-thumbnails-faces")));
                        }
                        MonitorTaskName::Transcode => {
                            self.progress_bar
                                .set_text(Some(&fl!("progress-convert-videos")));
                        }
                        MonitorTaskName::MotionPhoto => {
                            self.progress_bar
                                .set_text(Some(&fl!("progress-motion-photo")));
                        }
                        MonitorTaskName::DetectFaces => {
                            self.progress_bar
                                .set_text(Some(&fl!("progress-detect-faces-photos")));
                        }
                        MonitorTaskName::RecognizeFaces => {
                            self.progress_bar
                                .set_text(Some(&fl!("progress-recognize-faces-photos")));
                        }
                        // These tasks only show the banner and spinner, not the progress bar.
                        MonitorTaskName::LoadLibrary
                        | MonitorTaskName::Scan
                        | MonitorTaskName::CleanPhoto
                        | MonitorTaskName::CleanVideo
                        | MonitorTaskName::Tidy
                        | MonitorTaskName::Migrate => {}
                        MonitorTaskName::Idle => {
                            self.progress_bar.set_text(Some(&fl!("progress-idle")));
                        }
                    }
                }

                if is_complete {
                    self.progress_bar.set_visible(false);
                    self.progress_bar.set_text(None);
                } else {
                    self.progress_bar.set_fraction(fraction);
                }
            }
        }
    }
}
