// SPDX-FileCopyrightText: © 2025 luigi311 <git@luigi311.com>
// SPDX-FileCopyrightText: © 2025 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    fs,
    fs::File,
    io::{self, BufReader, BufWriter},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use tempfile::NamedTempFile;
use tracing::{debug, info}; // <-- Logging macros

use image::{DynamicImage, Rgba, RgbaImage};
use png::{Decoder, Encoder};
use url::Url;

use crate::FlatpakPathBuf;
use crate::thumbnailify::hash;
use crate::thumbnailify::{error::ThumbnailError, sizes::ThumbnailSize};

pub fn get_thumbnail_path(
    thumbnails_base_dir: &Path,
    host_path: &Path,
    size: ThumbnailSize,
) -> PathBuf {
    let file_uri = get_file_uri(host_path)
        .unwrap_or_else(|e| panic!("Cannot URI-encode path {host_path:?}: {e}"));
    let file_uri_hash = hash::compute_hash(&file_uri);
    get_thumbnail_hash_output(thumbnails_base_dir, &file_uri_hash, size)
}

/// Gets the thumbnail output path using hash and size.
/// Format: `{cache_dir}/thumbnails/{size}/{md5_hash}.png`
pub fn get_thumbnail_hash_output(
    thumbnails_base_dir: &Path,
    hash: &str,
    size: ThumbnailSize,
) -> PathBuf {
    let output_dir = thumbnails_base_dir.join(size.to_string());
    let output_file = format!("{}.png", hash);
    let path = output_dir.join(output_file);

    debug!(
        "Constructed thumbnail hash output path for hash={} size={:?}: {:?}",
        hash, size, path
    );
    path
}

/// Checks whether the thumbnail file at `thumb_path` is up to date with respect
/// to the source image at `source_path`. It verifies two metadata fields in the PNG:
///
/// - "Thumb::MTime": the source file's modification time (in seconds since UNIX_EPOCH)
/// - "Thumb::Size": the source file's size in bytes (only checked if present)
///
/// Returns true if "Thumb::MTime" is present and matches the source file's modification time,
/// and if "Thumb::Size" is present it must match the source file's size.
pub fn is_thumbnail_up_to_date(thumb_path: &Path, host_path: &Path) -> bool {
    debug!(
        "Checking if thumbnail at {:?} is up-to-date with source {:?}",
        thumb_path, host_path
    );

    let file = match File::open(thumb_path) {
        Ok(f) => f,
        Err(e) => {
            debug!("Failed to open thumbnail {:?}: {}", thumb_path, e);
            return false;
        }
    };

    let file = BufReader::new(file);
    let decoder = Decoder::new(file);
    let reader = match decoder.read_info() {
        Ok(r) => r,
        Err(e) => {
            debug!("Failed to read PNG info for {:?}: {}", thumb_path, e);
            return false;
        }
    };

    let texts = &reader.info().uncompressed_latin1_text;

    let thumb_mtime_str = match texts.iter().find(|c| c.keyword == "Thumb::MTime") {
        Some(c) => &c.text,
        None => {
            debug!("Thumbnail missing 'Thumb::MTime' metadata chunk.");
            return false;
        }
    };
    let thumb_mtime = thumb_mtime_str.parse::<u64>().unwrap_or(0);

    let source_metadata = match std::fs::metadata(host_path) {
        Ok(m) => m,
        Err(e) => {
            debug!("Failed to get metadata of source {:?}: {}", host_path, e);
            return false;
        }
    };

    let source_modified_time = match source_metadata.modified() {
        Ok(mt) => mt.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
        Err(e) => {
            debug!(
                "Failed to read modified time of source {:?}: {}",
                host_path, e
            );
            return false;
        }
    };

    if thumb_mtime != source_modified_time {
        debug!(
            "Thumb::MTime mismatch: thumbnail={} source={}",
            thumb_mtime, source_modified_time
        );
        return false;
    }

    if let Some(chunk) = texts.iter().find(|c| c.keyword == "Thumb::Size") {
        let thumb_size = chunk.text.parse::<u64>().unwrap_or(0);
        let source_file_size = source_metadata.len();
        if thumb_size != source_file_size {
            debug!(
                "Thumb::Size mismatch: thumbnail={} source={}",
                thumb_size, source_file_size
            );
            return false;
        }
    }

    debug!(
        "Thumbnail at {:?} is up-to-date with source {:?}",
        thumb_path, host_path
    );
    true
}

pub fn get_failed_thumbnail_output(thumbnails_base_dir: &Path, hash: &str) -> PathBuf {
    // FIXME don't hardcode app-id.
    let fail_dir = thumbnails_base_dir.join("fail").join("app.fotema.Fotema");
    let output_file = format!("{}.png", hash);
    let path = fail_dir.join(output_file);

    debug!(
        "Constructed fail thumbnail path for hash={}: {:?}",
        hash, path
    );
    path
}

/// Returns the output path for a failed thumbnail marker.
/// This uses the fails folder under the thumbnails cache.
pub fn is_failed(thumbnails_base_dir: &Path, host_path: &Path) -> bool {
    let file_uri = get_file_uri(host_path)
        .unwrap_or_else(|e| panic!("Cannot URI-encode path {host_path:?}: {e}"));
    let file_uri_hash = hash::compute_hash(&file_uri);
    let failed_path = get_failed_thumbnail_output(thumbnails_base_dir, &file_uri_hash);
    failed_path.exists()
}

/// Writes a failed thumbnail using an empty (1x1 transparent) DynamicImage.
pub fn write_failed_thumbnail(
    thumbnails_base_dir: &Path,
    path: &FlatpakPathBuf,
) -> Result<(), ThumbnailError> {
    let file_uri = get_file_uri(&path.host_path)?;
    let file_uri_hash = hash::compute_hash(&file_uri);
    let fail_path = get_failed_thumbnail_output(thumbnails_base_dir, &file_uri_hash);

    info!(
        "Writing failed thumbnail marker at {:?} for source {:?}",
        fail_path, path.host_path
    );

    fail_path
        .parent()
        .map(|p| fs::create_dir_all(p))
        .transpose()?;

    let failed_img: DynamicImage =
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 0])));

    let failed_img: RgbaImage = failed_img.to_rgba8();

    // Write to a temporary file in the destination directory first, then
    // atomically move it into place, so a crash mid-write can never leave a
    // truncated marker that readers would treat as authoritative.
    let temp = NamedTempFile::new_in(
        fail_path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "Fail path has no parent"))?,
    )?;
    let file = File::create(temp.path())?;
    let mut encoder = Encoder::new(BufWriter::new(file), 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);

    // FIXME metadata is copy-and-pasted from thumbnailer.rs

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

    // Write out the PNG header
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&failed_img.into_raw())?;
    drop(writer); // flush
    temp.persist(&fail_path)?;

    debug!("Successfully wrote failure marker file to {:?}", fail_path);
    return Ok(());
}

/// Attempts to convert the file path into a file URI.
/// `input` must be a host path.
pub fn get_file_uri(input: &Path) -> Result<String, ThumbnailError> {
    debug!("Attempting to get file URI for path: {:?}", input);
    // Attempt to canonicalize the input to get the full file path.#
    // `canonicalize()` will fail if `host_path` does not exist... which means
    // that it will __never work__ inside the Flatpak sandbox.

    //let canonical = std::fs::canonicalize(input).unwrap_or_else(|_| {
    //    debug!(
    //        "Failed to canonicalize path: {:?}, using the raw path as fallback",
    //        input
    //    );
    //    PathBuf::from(input)
    //});
    let canonical = PathBuf::from(input);

    let url = Url::from_file_path(&canonical).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Failed to convert file path to URL",
        )
    })?;

    debug!("File URI for path {:?} is {}", input, url);
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_file_uri_encodes_plain_path() {
        let uri = get_file_uri(Path::new("/home/user/photo.jpg")).unwrap();
        assert_eq!(uri, "file:///home/user/photo.jpg");
    }

    #[test]
    fn get_file_uri_percent_encodes_spaces() {
        let uri = get_file_uri(Path::new("/home/user/my photos/photo 1.jpg")).unwrap();
        assert_eq!(uri, "file:///home/user/my%20photos/photo%201.jpg");
    }

    #[test]
    fn get_file_uri_rejects_relative_path() {
        // Url::from_file_path requires an absolute path.
        assert!(get_file_uri(Path::new("relative/photo.jpg")).is_err());
    }

    #[test]
    fn thumbnail_hash_output_follows_xdg_layout() {
        let base = Path::new("/cache/thumbnails");
        let p = get_thumbnail_hash_output(base, "abc123", ThumbnailSize::Normal);
        assert_eq!(p, PathBuf::from("/cache/thumbnails/normal/abc123.png"));

        let p = get_thumbnail_hash_output(base, "def456", ThumbnailSize::XLarge);
        assert_eq!(p, PathBuf::from("/cache/thumbnails/x-large/def456.png"));
    }

    #[test]
    fn get_thumbnail_path_composes_uri_hash_and_layout() {
        let p = get_thumbnail_path(
            Path::new("/cache/thumbnails"),
            Path::new("/home/user/photo.jpg"),
            ThumbnailSize::Large,
        );
        // MD5 of "file:///home/user/photo.jpg".
        let expected_hash = hash::compute_hash("file:///home/user/photo.jpg");
        assert_eq!(
            p,
            PathBuf::from(format!("/cache/thumbnails/large/{expected_hash}.png"))
        );
    }
}
