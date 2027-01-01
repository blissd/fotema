// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::Result;

use glycin;

use tracing::error;

use crate::FlatpakPathBuf;
use crate::texture_utils;
use crate::thumbnailify;
use crate::thumbnailify::{ThumbnailQuality, ThumbnailSize};

/// Thumbnail operations for photos.
#[derive(Debug, Clone)]
pub struct PhotoThumbnailer {
    thumbnailer: thumbnailify::Thumbnailer,
}

impl PhotoThumbnailer {
    pub fn build(thumbnailer: thumbnailify::Thumbnailer) -> Result<PhotoThumbnailer> {
        Ok(PhotoThumbnailer { thumbnailer })
    }

    /// Computes a preview square for an image that has been inserted
    /// into the Repository. Preview image will be written to file system and path returned.
    pub async fn thumbnail(&self, path: &FlatpakPathBuf) -> Result<()> {
        self.thumbnail2(path, ThumbnailSize::XLarge, ThumbnailQuality::High)
            .await
    }

    /// Computes a preview square for an image that has been inserted
    /// into the Repository. Preview image will be written to file system and path returned.
    pub async fn thumbnail2(
        &self,
        path: &FlatpakPathBuf,
        size: ThumbnailSize,
        quality: ThumbnailQuality,
    ) -> Result<()> {
        self.thumbnails(path, &[(size, quality)]).await
    }

    /// Computes thumbnails of multiple sizes from a single decode of the
    /// source image. Useful when both the grid-sized thumbnail and the
    /// larger image used for face detection are wanted.
    pub async fn thumbnails(
        &self,
        path: &FlatpakPathBuf,
        specs: &[(ThumbnailSize, ThumbnailQuality)],
    ) -> Result<()> {
        if self.thumbnailer.is_failed(&path.host_path) {
            anyhow::bail!(
                "Failed thumbnail marker exists for {}",
                path.host_path.display()
            );
        }

        match self.thumbnail_internal(path, specs).await {
            std::result::Result::Ok(()) => Ok(()),
            Err(err) => {
                let _ = self.thumbnailer.write_failed_thumbnail(path);
                Err(err)
            }
        }
    }

    async fn thumbnail_internal(
        &self,
        path: &FlatpakPathBuf,
        specs: &[(ThumbnailSize, ThumbnailQuality)],
    ) -> Result<()> {
        let file = gio::File::for_path(&path.sandbox_path);
        let loader = glycin::Loader::new(file);
        let mut image = loader.load().await.inspect_err(|_err| {
            error!("Glycin failed to load file at {:?}", path.sandbox_path);
        })?;

        let frame = image.next_frame().await.inspect_err(|_err| {
            error!(
                "Glycin failed to fetch next frame from {:?}",
                path.sandbox_path
            );
        })?;

        let src_image = texture_utils::texture_to_rgba(frame.texture())?;

        for (size, quality) in specs {
            self.thumbnailer
                .generate_thumbnail(path, *size, *quality, src_image.clone())?;
        }

        Ok(())
    }
}
