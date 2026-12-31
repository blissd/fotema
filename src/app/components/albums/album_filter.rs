// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;

use fotema_core::PictureId;
use fotema_core::Visual;
use fotema_core::VisualId;
use h3o::CellIndex;

// An album is a view applied over the whole collection of messages.
// An AlbumFilter defines the filter to apply to produce an album.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlbumFilter {
    // Show no photos
    None,

    // Show a single photo
    One(VisualId),

    // Show all photos
    All,

    // Show only selfies
    Selfies,

    // Show only videos
    Videos,

    // Show only motion photos (live photos)
    Motion,

    // Show photos only for folder
    Folder(PathBuf),

    // Show photos in a geographic area
    GeographicArea(CellIndex),

    /// Show photos who's `picture_id` is in a set. Used for person filtering.
    /// FIXME should probably be a Set of some kind... but that mucks up `PartialEq` and Eq.
    Any(Vec<PictureId>),
}

impl AlbumFilter {
    pub fn filter(self, v: &Visual) -> bool {
        match self {
            AlbumFilter::None => false,
            AlbumFilter::One(visual_id) => v.visual_id == visual_id,
            AlbumFilter::All => true,
            AlbumFilter::Folder(path) => v.parent_path == path,
            AlbumFilter::Motion => v.is_motion_photo(),
            AlbumFilter::Selfies => v.is_selfie(),
            AlbumFilter::Videos => v.is_video_only() && !v.is_motion_photo(),
            AlbumFilter::GeographicArea(cell_index) => {
                if let Some(location) = v.location {
                    let cell = location.to_cell(cell_index.resolution());
                    cell == cell_index
                } else {
                    false
                }
            }
            AlbumFilter::Any(picture_ids) => {
                v.picture_id.is_some_and(|id| picture_ids.contains(&id))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use fotema_core::thumbnailify;
    use std::path::PathBuf;

    fn visual(is_selfie: bool, is_live_photo: bool, is_video: bool) -> Visual {
        Visual {
            visual_id: VisualId::new("1".to_string()),
            parent_path: PathBuf::from("/photos"),
            video_id: if is_video {
                Some(fotema_core::VideoId::new(1))
            } else {
                None
            },
            video_path: None,
            video_transcoded_path: None,
            video_duration: None,
            video_orientation: None,
            picture_id: if !is_video {
                Some(fotema_core::PictureId::new(1))
            } else {
                None
            },
            picture_path: None,
            picture_orientation: None,
            motion_photo_video_path: None,
            ordering_ts: chrono::Utc::now(),
            is_selfie: Some(is_selfie),
            is_live_photo,
            is_transcode_required: None,
            location: None,
        }
    }

    #[test]
    fn none_rejects_everything() {
        assert!(!AlbumFilter::None.filter(&visual(false, false, false)));
    }

    #[test]
    fn all_accepts_everything() {
        assert!(AlbumFilter::All.filter(&visual(false, false, false)));
        assert!(AlbumFilter::All.filter(&visual(true, true, true)));
    }

    #[test]
    fn one_matches_only_that_visual() {
        let v = visual(false, false, false);
        assert!(AlbumFilter::One(v.visual_id.clone()).filter(&v));

        let other = visual(false, false, false);
        assert!(!AlbumFilter::One(VisualId::new("999".to_string())).filter(&other));
    }

    #[test]
    fn selfies_match_only_selfies() {
        assert!(AlbumFilter::Selfies.filter(&visual(true, false, false)));
        assert!(!AlbumFilter::Selfies.filter(&visual(false, false, false)));
    }

    #[test]
    fn videos_match_videos() {
        assert!(AlbumFilter::Videos.filter(&visual(false, false, true)));
    }

    #[test]
    fn videos_exclude_motion_photos() {
        // Motion photos are excluded even though they contain video.
        assert!(!AlbumFilter::Videos.filter(&visual(false, true, true)));
    }

    #[test]
    fn motion_matches_only_live_photos() {
        assert!(AlbumFilter::Motion.filter(&visual(false, true, true)));
        assert!(!AlbumFilter::Motion.filter(&visual(false, false, true)));
        assert!(!AlbumFilter::Motion.filter(&visual(false, false, false)));
    }

    #[test]
    fn folder_matches_parent_path() {
        let mut v = visual(false, false, false);
        assert!(AlbumFilter::Folder(PathBuf::from("/photos")).filter(&v));
        assert!(!AlbumFilter::Folder(PathBuf::from("/other")).filter(&v));

        v.parent_path = PathBuf::from("/photos/2024");
        assert!(
            !AlbumFilter::Folder(PathBuf::from("/photos")).filter(&v),
            "no prefix matching"
        );
    }

    #[test]
    fn any_matches_picture_ids_in_set() {
        let v = visual(false, false, false);
        let pid = v.picture_id.unwrap();
        assert!(AlbumFilter::Any(vec![pid]).filter(&v));
        assert!(AlbumFilter::Any(vec![fotema_core::PictureId::new(7), pid]).filter(&v));
        assert!(!AlbumFilter::Any(vec![fotema_core::PictureId::new(2)]).filter(&v));

        // A video-only visual has no picture id and never matches.
        let vid = visual(false, false, true);
        assert!(!AlbumFilter::Any(vec![fotema_core::PictureId::new(1)]).filter(&vid));
    }
}
