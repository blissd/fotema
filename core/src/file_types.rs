// SPDX-FileCopyrightText: © 2025 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::Path;

const PICTURES_SUFFIXES: [&str; 11] = [
    "avif", "exr", "heic", "jpeg", "jpg", "jxl", "png", "qoi", "tiff", "webp", "gif",
];

// Broad set of video container extensions that FFmpeg (used by the enrich,
// thumbnail and transcode steps) can typically handle. Recognising a file here
// only adds it to the scan; if FFmpeg can't actually decode it, the existing
// broken-media handling marks it as broken rather than crashing.
const VIDEO_SUFFIXES: &[&str] = &[
    "mp4", "m4v", "mov", "qt", "avi", "divx", "mkv", "webm", "3gp", "3g2", "3gpp", "mts", "m2ts",
    "ts", "mpg", "mpeg", "mpe", "m2v", "mpv", "m2p", "wmv", "asf", "flv", "f4v", "vob", "ogv",
    "ogm", "mxf", "dv", "rm", "rmvb", "mod", "tod",
];

#[must_use]
pub fn is_supported_picture(path: &Path) -> bool {
    let Some(path_ext) = path.extension() else {
        return false;
    };

    for pic_ext in PICTURES_SUFFIXES {
        if path_ext.eq_ignore_ascii_case(pic_ext) {
            return true;
        }
    }

    false
}

#[must_use]
pub fn is_supported_video(path: &Path) -> bool {
    let Some(path_ext) = path.extension() else {
        return false;
    };

    for vid_ext in VIDEO_SUFFIXES.iter().copied() {
        if path_ext.eq_ignore_ascii_case(vid_ext) {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_matched_by_extension() {
        for ext in [
            "avif", "exr", "heic", "jpeg", "jpg", "jxl", "png", "qoi", "tiff", "webp", "gif",
        ] {
            assert!(
                is_supported_picture(&Path::new(&format!("photo.{ext}"))),
                "photo.{ext}"
            );
        }
    }

    #[test]
    fn picture_extension_is_case_insensitive() {
        assert!(is_supported_picture(Path::new("photo.JPG")));
        assert!(is_supported_picture(Path::new("photo.Heic")));
    }

    #[test]
    fn unsupported_picture_extensions_rejected() {
        assert!(!is_supported_picture(Path::new("photo.mp4")));
        assert!(!is_supported_picture(Path::new("photo.txt")));
        // GIF-like typo shouldn't sneak through the suffix list.
        assert!(!is_supported_picture(Path::new("photo.giff")));
    }

    #[test]
    fn picture_without_extension_rejected() {
        assert!(!is_supported_picture(Path::new("photo")));
        assert!(!is_supported_picture(Path::new("")));
    }

    #[test]
    fn videos_matched_by_extension() {
        for ext in [
            "mp4", "m4v", "mov", "avi", "mkv", "webm", "3gp", "mts", "mpg", "wmv",
        ] {
            assert!(
                is_supported_video(&Path::new(&format!("clip.{ext}"))),
                "clip.{ext}"
            );
        }
    }

    #[test]
    fn video_extension_is_case_insensitive() {
        assert!(is_supported_video(Path::new("clip.MOV")));
        assert!(is_supported_video(Path::new("clip.MKV")));
    }

    #[test]
    fn unsupported_video_extensions_rejected() {
        assert!(!is_supported_video(Path::new("clip.jpg")));
        assert!(!is_supported_video(Path::new("clip.doc")));
    }

    #[test]
    fn video_without_extension_rejected() {
        assert!(!is_supported_video(Path::new("clip")));
    }
}
