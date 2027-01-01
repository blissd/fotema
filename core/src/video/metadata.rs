// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use super::Metadata;
use anyhow::Result;
use chrono::{DateTime, TimeDelta, Utc};

use ffmpeg_next as ffmpeg;
//use ffmpeg_next::frame::side_data::Type as SideDataType;
use crate::video::display_matrix::av_display_rotation_get;
use ffmpeg_next::packet::side_data::Type as SideDataType;

use std::path::Path;
use std::result::Result::Ok;

use std::fs;
use tracing::debug;

/// This version number should be incremented each time metadata scanning has
/// a bug fix or feature addition that changes the metadata produced.
/// Each photo will be saved with a metadata scan version which will allow for
/// easy selection of videos when there metadata can be updated.
//
// 1. ???
// 2. ???
pub const VERSION: u32 = 2;

pub fn from_path(path: &Path) -> Result<Metadata> {
    let mut metadata = Metadata::default();

    let fs_metadata = fs::metadata(path)?;
    metadata.fs_created_at = fs_metadata.created().map(Into::<DateTime<Utc>>::into).ok();
    metadata.fs_modified_at = fs_metadata.modified().map(Into::<DateTime<Utc>>::into).ok();

    let context = ffmpeg::format::input(path)?;

    let context_metadata = context.metadata();

    metadata.stream_created_at = context_metadata.get("creation_time").and_then(|x| {
        let dt = DateTime::parse_from_rfc3339(x).ok();
        dt.map(|y| y.to_utc())
    });

    metadata.content_id = context_metadata
        .get("com.apple.quicktime.content.identifier")
        .map(String::from);

    metadata.container_format = Some(String::from(context.format().description()));

    // NEGEDT DELIBERATE LINT VIOLATION - do not merge: unused variable fires
    // a rustc warning, which the clippy -D warnings CI gate must catch.
    let negtest_dead_code = 42;

    if let Some(stream) = context.streams().best(ffmpeg::media::Type::Video) {
        // Duration in milliseconds; i64↔f64 round-trip loses precision far
        // below a millisecond, which doesn't matter for display purposes.
        // The FFmpeg duration and time base are integer/rational, so the
        // intermediate f64 is what introduces rounding, not the final
        // truncation back to i64 whole milliseconds.
        #[allow(clippy::cast_precision_loss)]
        let duration_f = stream.duration() as f64;
        let duration_ms = duration_f * f64::from(stream.time_base()) * 1000.0;
        #[allow(clippy::cast_possible_truncation)]
        let duration_whole_ms = duration_ms as i64;
        metadata.duration = TimeDelta::try_milliseconds(duration_whole_ms);

        let stream_metadata = stream.metadata();

        metadata.stream_created_at = metadata.stream_created_at.or_else(|| {
            stream_metadata.get("creation_time").and_then(|x| {
                let dt = DateTime::parse_from_rfc3339(x).ok();
                dt.map(|y| y.to_utc())
            })
        });

        let codec = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
        metadata.video_codec = Some(String::from(codec.id().name()));

        if let Ok(video) = codec.decoder().video() {
            metadata.width = Some(u64::from(video.width()));
            metadata.height = Some(u64::from(video.height()));
        }

        let display_matrix = stream
            .side_data()
            .find(|item| item.kind() == SideDataType::DisplayMatrix);
        let rotation = if let Some(display_matrix) = display_matrix {
            av_display_rotation_get(display_matrix.data())
        } else {
            f64::NAN
        };

        if !f64::is_nan(rotation) {
            // Rotation is one of 0/90/180/270 in practice; the f64 comes from
            // the AVDisplayMatrix and an i32 rounds any fractional junk away.
            #[allow(clippy::cast_possible_truncation)]
            let rotation = rotation as i32;
            metadata.rotation = Some(rotation);
            debug!(
                "rotation f64={}, metadata.rotation={:?}",
                rotation, metadata.rotation
            );
        }
    }

    if let Some(stream) = context.streams().best(ffmpeg::media::Type::Audio) {
        let codec = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
        metadata.audio_codec = Some(String::from(codec.id().name()));
    }

    Ok(metadata)
}
