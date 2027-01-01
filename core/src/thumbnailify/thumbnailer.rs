// SPDX-FileCopyrightText: © 2025 luigi311 <git@luigi311.com>
// SPDX-FileCopyrightText: © 2025 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Pixel-dimension to f32 arithmetic for computing thumbnail sizes; dimensions
// are bounded by image sizes, so the cast lints are allowed module-wide.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]

use std::io::BufWriter;
use std::{fs, io, path::Path, path::PathBuf, time::UNIX_EPOCH};

use tracing::info;

use crate::FlatpakPathBuf;

use super::{
    ThumbnailQuality,
    error::ThumbnailError,
    file,
    file::{
        get_failed_thumbnail_output, get_file_uri, get_thumbnail_hash_output,
        is_thumbnail_up_to_date,
    },
    hash::compute_hash,
    hash::compute_hash_for_path,
    sizes::ThumbnailSize,
};

use image::{DynamicImage, ImageBuffer, Rgba};

use fast_image_resize as fr;
use fr::images::Image;
use fr::{ResizeOptions, Resizer};

use png::Encoder as ExtendedPngEncoder;

use tempfile;

#[derive(Clone, Debug)]
pub struct Thumbnailer {
    thumbnails_path: PathBuf,
}

impl Thumbnailer {
    #[must_use]
    pub fn build(thumbnails_path: &Path) -> Thumbnailer {
        Thumbnailer {
            thumbnails_path: thumbnails_path.into(),
        }
    }

    #[must_use]
    pub fn is_failed(&self, host_path: &Path) -> bool {
        file::is_failed(&self.thumbnails_path, host_path)
    }

    #[must_use]
    pub fn get_thumbnail_hash_output(&self, hash: &str, size: ThumbnailSize) -> PathBuf {
        file::get_thumbnail_hash_output(&self.thumbnails_path, hash, size)
    }

    /// The thumbnail filename hash for a source file: MD5 of its file URI.
    #[must_use]
    pub fn thumbnail_hash(&self, host_path: &Path) -> String {
        compute_hash_for_path(host_path)
    }

    #[must_use]
    pub fn get_thumbnail_path(&self, host_path: &Path, size: ThumbnailSize) -> PathBuf {
        file::get_thumbnail_path(&self.thumbnails_path, host_path, size)
    }

    /**
     * Compute thumbnail path, or sensible fallback if preferred size does not exist.
     * If no thumbnails of any size exist, then return None.
     *
     * Fallback prefers the closest size at or above the request (downscaling a
     * larger thumbnail looks crisp; upscaling a smaller one is blurry), and
     * settles for smaller sizes only as a last resort. Callers that must not
     * accept reduced quality should gate on `has_thumbnail` first, which is
     * the exact-size predicate used to decide whether to generate.
     */
    // Allow is fn-wide: the fallback bindings below (xxlarge/xlarge, and
    // friends) mirror the freedesktop thumbnail spec's directory names
    // (x-large, xx-large) and the ThumbnailSize variants, so the
    // similarity is domain vocabulary rather than a typo risk.
    #[allow(clippy::similar_names)]
    #[must_use]
    pub fn nearest_thumbnail(&self, hash: &str, size: ThumbnailSize) -> Option<PathBuf> {
        let preferred = file::get_thumbnail_hash_output(&self.thumbnails_path, hash, size);

        if preferred.exists() {
            Some(preferred)
        } else {
            let xxlarge = file::get_thumbnail_hash_output(
                &self.thumbnails_path,
                hash,
                ThumbnailSize::XXLarge,
            );
            let xlarge =
                file::get_thumbnail_hash_output(&self.thumbnails_path, hash, ThumbnailSize::XLarge);
            let large =
                file::get_thumbnail_hash_output(&self.thumbnails_path, hash, ThumbnailSize::Large);
            let normal =
                file::get_thumbnail_hash_output(&self.thumbnails_path, hash, ThumbnailSize::Normal);
            let small =
                file::get_thumbnail_hash_output(&self.thumbnails_path, hash, ThumbnailSize::Small);

            let paths = match size {
                // TODO figure out if some fallback sizes should be excluded?
                // Do I want a request for a small thumbnail to return an XXLarge?
                ThumbnailSize::Small => [small, normal, large, xlarge, xxlarge],
                ThumbnailSize::Normal => [normal, large, xlarge, xxlarge, small],
                ThumbnailSize::Large => [large, xlarge, xxlarge, normal, small],
                ThumbnailSize::XLarge => [xlarge, xxlarge, large, normal, small],
                ThumbnailSize::XXLarge => [xxlarge, xlarge, large, normal, small],
            };

            paths.iter().find(|path| path.exists()).cloned()
        }
    }

    /// Exact-size existence check: does a thumbnail of precisely `size` exist
    /// for the given hash? Unlike [`nearest_thumbnail`] this performs no
    /// fallback to larger or smaller sizes, so it is the right predicate for
    /// deciding whether to *generate* a thumbnail: a merely-displayable
    /// smaller file must not suppress generation of the size the view needs.
    #[must_use]
    pub fn has_thumbnail(&self, hash: &str, size: ThumbnailSize) -> bool {
        file::get_thumbnail_hash_output(&self.thumbnails_path, hash, size).exists()
    }

    pub fn generate_thumbnail(
        &self,
        path: &FlatpakPathBuf,
        size: ThumbnailSize,
        quality: ThumbnailQuality,
        src_image: DynamicImage,
    ) -> Result<(), ThumbnailError> {
        generate_thumbnail(&self.thumbnails_path, path, size, quality, src_image)?;
        Ok(())
    }

    pub fn write_failed_thumbnail(&self, path: &FlatpakPathBuf) -> Result<(), ThumbnailError> {
        file::write_failed_thumbnail(&self.thumbnails_path, path)
    }
}

/// Generate a thumbnail for a file that exists outside of the Flatpak sandbox.
/// NOTE: the `sandbox_path/host_path` could point to a picture or a video.
/// `thumbnails_base_dir` - thumbnail base directory
/// `host_path` - path _outside_ sandbox to file we are generating thumbnail for.
/// `sandbox_path` - path _inside_ sandbox to file we are generating thumbnail for.
/// `size` - standard XDG thumbnail size.
/// `quality` - thumbnail quality.
/// `src_image` - image data for thumbnail. Image data will have been loaded in a safe way using Glycin.
pub fn generate_thumbnail(
    thumbnails_base_dir: &Path,
    path: &FlatpakPathBuf,
    size: ThumbnailSize,
    quality: ThumbnailQuality,
    src_image: DynamicImage,
) -> Result<DynamicImage, ThumbnailError> {
    // info!("Generating thumbnail for hostpath: {:?}", host_path);

    // `canonicalize()` will fail if `host_path` does not exist... which means
    // that it will __never work__ inside the Flatpak sandbox.
    // let abs_path = host_path.canonicalize()?;

    //let _ = abs_path
    //    .to_str()
    //   .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "Invalid file path"))?;

    let file_uri = get_file_uri(&path.host_path)?;

    // Compute the MD5 hash from the file URI.
    let hash = compute_hash(&file_uri);

    // Check if the fail marker exists and is up to date
    let fail_path = get_failed_thumbnail_output(thumbnails_base_dir, &hash);
    if fail_path.exists() && is_thumbnail_up_to_date(&fail_path, &path.sandbox_path) {
        info!(
            "A fail marker exists and is up-to-date, returning fail marker at {:?}",
            fail_path
        );
        Err(io::Error::other("A fail marker exists and is up to date"))?;
    }

    // Determine the expected output thumbnail path.
    let thumb_path = get_thumbnail_hash_output(thumbnails_base_dir, &hash, size);

    // If the thumbnail already exists and is up to date, return it immediately.
    if thumb_path.exists() && is_thumbnail_up_to_date(&thumb_path, &path.host_path) {
        info!(
            "Cached thumbnail at {:?} is up-to-date, returning it",
            thumb_path
        );
        // FIXME load and return existing thumbnail image
        return Ok(src_image);
    }
    // Prepare a temporary file in the same directory as the final thumbnail.
    // Using `tempfile_in` ensures that the temp file is on the same filesystem
    // so that we can atomically persist (rename) it.
    let thumb_dir = thumb_path
        .parent()
        .ok_or_else(|| io::Error::other("Thumbnail path has no parent directory"))?;

    fs::create_dir_all(thumb_dir)?;

    let named_temp = tempfile::Builder::new()
        .prefix("thumb-")
        .suffix(".png.tmp")
        .tempfile_in(thumb_dir)?;

    let temp_path = named_temp.path().to_owned();

    let dimension = size.to_dimension() as f32;

    let src_image = DynamicImage::ImageRgba8(src_image.into());

    let src_width: f32 = src_image.width() as f32;
    let src_height: f32 = src_image.height() as f32;
    let src_longest_edge = f32::max(src_width, src_height);

    let scale: f32 = f32::min(1.0, dimension / src_longest_edge);

    let dst_width = (src_width * scale) as u32;
    let dst_height = (src_height * scale) as u32;

    let mut dst_image = Image::new(dst_width, dst_height, fr::PixelType::U8x4);

    let filter_type = match quality {
        ThumbnailQuality::Normal => fast_image_resize::FilterType::Hamming,
        ThumbnailQuality::High => fast_image_resize::FilterType::Lanczos3,
    };

    let mut resizer = Resizer::new();
    let resize_options =
        ResizeOptions::new().resize_alg(fast_image_resize::ResizeAlg::Convolution(filter_type));

    resizer.resize(&src_image, &mut dst_image, &resize_options)?;

    let file = std::fs::File::create(&temp_path)?;
    let file = BufWriter::new(file);

    let mut encoder = ExtendedPngEncoder::new(file, dst_width, dst_height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);

    // FIXME hard-coded app-id
    encoder.add_text_chunk("Software".to_string(), "app.fotema.Fotema".to_string())?;

    let uri = get_file_uri(&path.host_path)?;
    encoder.add_text_chunk("Thumb::URI".to_string(), uri)?;

    let metadata = std::fs::metadata(&path.sandbox_path)?;

    let size = metadata.len();
    encoder.add_text_chunk("Thumb::Size".to_string(), size.to_string())?;

    let modified_time = metadata.modified()?;
    let mtime_unix = modified_time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    encoder.add_text_chunk("Thumb::MTime".to_string(), mtime_unix.to_string())?;

    // TODO image width/height, video duration.
    // See https://specifications.freedesktop.org/thumbnail-spec/latest/creation.html

    // Write out the PNG header
    let mut writer = encoder.write_header()?;
    writer.write_image_data(dst_image.buffer())?;
    drop(writer); // flush

    named_temp.persist(&thumb_path)?;

    fast_image_to_dynamic(&dst_image)
}

fn fast_image_to_dynamic(img: &Image) -> Result<DynamicImage, ThumbnailError> {
    let width = img.width();
    let height = img.height();
    let pixels = img.buffer();

    // Create ImageBuffer<u8, &[u8]> by wrapping the slice
    // Then convert to owned buffer
    let buffer = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(width, height, pixels.to_vec())
        .ok_or(io::Error::other("Failed to create ImageBuffer"))?;

    Ok(DynamicImage::ImageRgba8(buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::thumbnailify::sizes::ThumbnailSize;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources/test")
            .join(name)
    }

    /// Generates a thumbnail for a fixture into a fresh temp dir and returns
    /// (generated thumbnail dynamic image, thumbnails base dir, `FlatpakPathBuf`).
    fn generate_normal(name: &str) -> (DynamicImage, PathBuf, FlatpakPathBuf) {
        let base = tempfile::tempdir().unwrap();
        let host_path = fixture(name);
        let sandbox_path = host_path.clone();
        let path = FlatpakPathBuf {
            host_path: host_path.clone(),
            sandbox_path,
        };

        let src = image::open(&host_path).unwrap();
        let thumb = generate_thumbnail(
            base.path(),
            &path,
            ThumbnailSize::Normal,
            ThumbnailQuality::Normal,
            src.clone(),
        )
        .unwrap();

        (thumb, base.keep(), path)
    }

    #[test]
    fn generate_thumbnail_writes_xdg_path_with_metadata() {
        let (_img, base, path) = generate_normal("Dog.jpg");

        let expected = file::get_thumbnail_path(&base, &path.host_path, ThumbnailSize::Normal);
        assert!(expected.exists(), "thumbnail missing at {expected:?}");

        // Dimensions must not exceed the requested size on the longest edge.
        let decoded = image::open(&expected).unwrap();
        assert!(decoded.width().max(decoded.height()) <= ThumbnailSize::Normal.to_dimension());

        // XDG standard text chunks must be embedded.
        let png_file = fs::File::open(&expected).unwrap();
        let png_reader = png::Decoder::new(std::io::BufReader::new(png_file));
        let reader = png_reader.read_info().unwrap();
        let chunks: Vec<_> = reader.info().uncompressed_latin1_text.clone();
        assert!(
            chunks.iter().any(|c| c.keyword == "Thumb::URI"),
            "missing Thumb::URI"
        );
        assert!(
            chunks.iter().any(|c| c.keyword == "Thumb::Size"),
            "missing Thumb::Size"
        );
        assert!(
            chunks.iter().any(|c| c.keyword == "Thumb::MTime"),
            "missing Thumb::MTime"
        );
    }

    #[test]
    fn cached_thumbnail_is_not_regenerated_while_up_to_date() {
        let (_img, base, path) = generate_normal("Dog.jpg");

        // A second generation finds the existing, up-to-date thumbnail and
        // short-circuits. It must succeed and not corrupt the cached file.
        let src = image::open(&path.host_path).unwrap();
        let before = fs::metadata(file::get_thumbnail_path(
            &base,
            &path.host_path,
            ThumbnailSize::Normal,
        ))
        .unwrap()
        .modified()
        .unwrap();
        let _ = generate_thumbnail(
            &base,
            &path,
            ThumbnailSize::Normal,
            ThumbnailQuality::Normal,
            src,
        )
        .unwrap();
        let after = fs::metadata(file::get_thumbnail_path(
            &base,
            &path.host_path,
            ThumbnailSize::Normal,
        ))
        .unwrap()
        .modified()
        .unwrap();

        assert_eq!(before, after, "cached thumbnail should not be rewritten");
    }

    #[test]
    fn nearest_thumbnail_falls_back_to_larger_sizes() {
        let (_img, base, path) = generate_normal("Dog.jpg");
        let hash = path.thumbnail_hash();

        let tb = Thumbnailer::build(&base);

        // Only Normal was generated; requesting Small falls back to it.
        assert_eq!(
            tb.nearest_thumbnail(&hash, ThumbnailSize::Small),
            Some(get_thumbnail_hash_output(
                &base,
                &hash,
                ThumbnailSize::Normal
            ))
        );

        // Exactly-generated size resolves directly.
        assert_eq!(
            tb.nearest_thumbnail(&hash, ThumbnailSize::Normal),
            Some(get_thumbnail_hash_output(
                &base,
                &hash,
                ThumbnailSize::Normal
            ))
        );

        // Requesting a size when a different size exists still falls back.
        assert_eq!(
            tb.nearest_thumbnail(&hash, ThumbnailSize::XXLarge),
            Some(get_thumbnail_hash_output(
                &base,
                &hash,
                ThumbnailSize::Normal
            ))
        );

        // Only when no thumbnail of any size exists does it return None.
        let empty_base = tempfile::tempdir().unwrap().keep();
        let tb_empty = Thumbnailer::build(&empty_base);
        assert_eq!(
            tb_empty.nearest_thumbnail(&hash, ThumbnailSize::XXLarge),
            None
        );
    }

    #[test]
    fn has_thumbnail_is_exact_not_fuzzy() {
        let (_img, base, path) = generate_normal("Dog.jpg");
        let hash = path.thumbnail_hash();
        let tb = Thumbnailer::build(&base);

        assert!(tb.has_thumbnail(&hash, ThumbnailSize::Normal));
        // Exists only via fallback, so exact check must be false.
        assert!(!tb.has_thumbnail(&hash, ThumbnailSize::Small));
        assert!(!tb.has_thumbnail(&hash, ThumbnailSize::XXLarge));
    }

    #[test]
    fn failed_thumbnail_marker_round_trip() {
        let base = tempfile::tempdir().unwrap();
        let host_path = fixture("Dog.jpg");
        let path = FlatpakPathBuf {
            host_path: host_path.clone(),
            sandbox_path: host_path.clone(),
        };
        let tb = Thumbnailer::build(base.path());

        assert!(!tb.is_failed(&path.host_path));
        tb.write_failed_thumbnail(&path).unwrap();
        assert!(tb.is_failed(&path.host_path));
    }
}
