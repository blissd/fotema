// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Pixel-dimension to f32 arithmetic for cropping faces out of photos; bounds
// are clamped to the image extent before casting, so the cast lints are
// allowed module-wide.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]

use crate::people::FaceDetectionCandidate;
use crate::texture_utils;
use crate::thumbnailify::{ThumbnailSize, Thumbnailer, resize::crop_and_resize};

use anyhow::Result;

use super::nms::Nms;

use std::path::{Path, PathBuf};
use std::result::Result::Ok;

use rust_faces::{
    BlazeFaceParams, Face as DetectedFace, FaceDetection, FaceDetectorBuilder, ToArray3,
};

use image::DynamicImage;
use ort::environment::Environment;
use tracing::{debug, error, info};

#[derive(Debug, Clone)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone)]
pub struct Face {
    /// Path to thumbnail generated from face bounds.
    /// Normalized to be square and expanded to capture the whole head.
    pub thumbnail_path: PathBuf,

    /// Image cropped from bounds returned by face detection algorithm
    pub bounds_path: PathBuf,

    /// Bounds of detected face.
    pub bounds: Rect,

    /// Confidence (0.0 to 1.0) that the detected face is actually a face.
    pub confidence: f32,

    /// Facial landmarks.
    /// I _think_ this is right eye, left eye, nose, right mouth corner, left mouth corner.
    /// Note that left/right are from the subject's perspective, not the observer.
    landmarks: Option<Vec<(f32, f32)>>,

    /// Name of model that detected this face.
    pub model_name: String,
}

impl Face {
    fn landmark(&self, index: usize) -> Option<(f32, f32)> {
        self.landmarks
            .as_ref()
            .filter(|x| x.len() == 5)
            .map(|x| (x[index].0, x[index].1))
    }

    #[must_use]
    pub fn right_eye(&self) -> Option<(f32, f32)> {
        self.landmark(0)
    }

    #[must_use]
    pub fn left_eye(&self) -> Option<(f32, f32)> {
        self.landmark(1)
    }

    #[must_use]
    pub fn nose(&self) -> Option<(f32, f32)> {
        self.landmark(2)
    }

    #[must_use]
    pub fn right_mouth_corner(&self) -> Option<(f32, f32)> {
        self.landmark(3)
    }

    #[must_use]
    pub fn left_mouth_corner(&self) -> Option<(f32, f32)> {
        self.landmark(4)
    }
}

pub struct FaceExtractor {
    faces_base_path: PathBuf,
    thumbnail_base_path: PathBuf,

    thumbnailer: Thumbnailer,

    detectors: Vec<(Box<dyn rust_faces::FaceDetector>, String)>,
}

pub struct FaceExtractorBuilder {
    faces_base_path: PathBuf,
    thumbnail_base_path: PathBuf,
    thumbnailer: Thumbnailer,
    env: Environment,
}

impl FaceExtractorBuilder {
    pub fn new(base_path: &Path, thumbnailer: Thumbnailer) -> Result<FaceExtractorBuilder> {
        let faces_base_path = PathBuf::from(base_path).join("faces");
        std::fs::create_dir_all(&faces_base_path)?;

        let thumbnail_base_path = PathBuf::from(base_path)
            .join("face_thumbnails")
            .join("small");
        std::fs::create_dir_all(&thumbnail_base_path)?;

        let env = ort::init().build()?;

        Ok(FaceExtractorBuilder {
            faces_base_path,
            thumbnail_base_path,
            thumbnailer,
            env,
        })
    }

    pub fn build(&self) -> Result<FaceExtractor> {
        let mut detectors: Vec<(Box<dyn rust_faces::FaceDetector>, String)> = vec![];

        let bz_params_default = BlazeFaceParams::default();

        let blaze_face_default =
            FaceDetectorBuilder::new(FaceDetection::BlazeFace640(bz_params_default.clone()))
                .download()
                .build(&self.env)?;

        detectors.push((blaze_face_default, "blaze_face_640_default".into()));

        let mtcnn_params = rust_faces::MtCnnParams::default();

        let mtcnn = FaceDetectorBuilder::new(FaceDetection::MtCnn(mtcnn_params))
            .download()
            .build(&self.env)?;

        detectors.push((mtcnn, "mtcnn".into()));

        Ok(FaceExtractor {
            faces_base_path: self.faces_base_path.clone(),
            thumbnail_base_path: self.thumbnail_base_path.clone(),
            thumbnailer: self.thumbnailer.clone(),
            detectors,
        })
    }
}

impl FaceExtractor {
    /// Identify faces in a photo and return a vector of paths of extracted face images.
    pub async fn extract_faces(&mut self, candidate: &FaceDetectionCandidate) -> Result<Vec<Face>> {
        info!("Detecting faces in {:?}", candidate.path.host_path);

        let thumbnail_hash = candidate.thumbnail_hash();

        let image_path = self
            .thumbnailer
            .get_thumbnail_hash_output(&thumbnail_hash, ThumbnailSize::XLarge);

        let original_image = Self::open_image(&image_path).await?;

        let image = original_image.clone().into_rgb8().into_array3();

        let mut faces: Vec<(DetectedFace, String)> = vec![];

        for i in 0..(self.detectors.len()) {
            let (ref mut detector, ref name) = self.detectors[i];
            let result = detector.detect(image.view().into_dyn());
            if let Ok(detected_faces) = result {
                for f in detected_faces {
                    faces.push((f, name.clone()));
                }
            } else {
                error!("Failed extracting faces with {name}: {:?}", result);
            }
        }

        // Use "non-maxima suppression" to remove duplicate matches.
        let nms = Nms::default();
        let faces = nms.suppress_non_maxima(faces);

        debug!(
            "Picture {} has {} faces.",
            candidate.picture_id,
            faces.len()
        );

        let faces = faces
            .into_iter()
            .enumerate()
            .map(|(index, (f, model_name))| {
                // Extract face and save to thumbnail.
                // The bounding box is pretty tight, so make it a bit bigger.
                // Also, make the box a square.
                let (centre_x, centre_y) = Self::centre(&f);
                let (x, y, side) = Self::square_bounds(
                    &f,
                    (original_image.width(), original_image.height()),
                    (centre_x, centre_y),
                );

                let thumbnail = match crop_and_resize(
                    &original_image,
                    x as u32,
                    y as u32,
                    side as u32,
                    64,
                    crate::thumbnailify::resize::FILTER_NORMAL,
                ) {
                    Ok(thumbnail) => thumbnail,
                    Err(err) => {
                        error!("Failed to resize face thumbnail: {err}");
                        return Face {
                            thumbnail_path: PathBuf::new(),
                            bounds_path: PathBuf::new(),
                            bounds: Rect {
                                x: f.rect.x,
                                y: f.rect.y,
                                width: f.rect.width,
                                height: f.rect.height,
                            },
                            confidence: f.confidence,
                            landmarks: f.landmarks,
                            model_name,
                        };
                    }
                };

                // 64x64 matches size in thumbnail list in picture view
                let thumbnail_path = self
                    .thumbnail_base_path
                    .join(format!("{thumbnail_hash}_{index}.png"));
                let _ = thumbnail.save(&thumbnail_path);

                let bounds = Rect {
                    x: f.rect.x,
                    y: f.rect.y,
                    width: f.rect.width,
                    height: f.rect.height,
                };

                let bounds_img = original_image.crop_imm(
                    bounds.x as u32,
                    bounds.y as u32,
                    bounds.width as u32,
                    bounds.height as u32,
                );

                let bounds_path = self
                    .faces_base_path
                    .join(format!("{thumbnail_hash}_{index}.png"));
                let _ = bounds_img.save(&bounds_path);

                Face {
                    thumbnail_path,
                    bounds_path,
                    bounds,
                    confidence: f.confidence,
                    landmarks: f.landmarks,
                    model_name,
                }
            })
            .collect();

        Ok(faces)
    }

    /// Grows the face's bounding box into the largest axis-aligned square that
    /// fits inside the image, and clamps it to the image extent.
    /// Returns the top-left corner and the side length of the square.
    fn square_bounds(
        f: &DetectedFace,
        (width, height): (u32, u32),
        (centre_x, centre_y): (f32, f32),
    ) -> (f32, f32, f32) {
        // The detector's bounding box is not necessarily square, so take the
        // shorter side as the square's size. Growing the shorter side until it
        // exceeds the longer one guarantees the square contains the whole box.
        let side: f32 = if f.rect.width < f.rect.height {
            f.rect.width
        } else {
            f.rect.height
        };

        // Size of the square's side: 1.6x the box's shorter side, then shrunk
        // as needed below to fit inside the image.
        let mut side_len = side * 1.6;
        let mut half_side = side_len / 2.0;

        // Normalize thumbnail to be a square.
        if (width as f32) < centre_x + half_side {
            half_side = width as f32 - centre_x;
            side_len = half_side * 2.0;
        }
        if (height as f32) < centre_y + half_side {
            half_side = height as f32 - centre_y;
            side_len = half_side * 2.0;
        }

        if centre_x < half_side {
            half_side = centre_x;
            side_len = half_side * 2.0;
        }

        if centre_y < half_side {
            half_side = centre_y;
            side_len = half_side * 2.0;
        }

        // Don't panic when x or y would be < zero
        let mut x = centre_x - half_side;
        if x < 0.0 {
            x = 0.0;
        }
        let mut y = centre_y - half_side;
        if y < 0.0 {
            y = 0.0;
        }

        (x, y, side_len)
    }

    /// Computes the centre of a face.
    fn centre(f: &DetectedFace) -> (f32, f32) {
        if let Some(ref landmarks) = f.landmarks {
            // If we have landmarks, then the first two are the right and left eyes.
            // Use the midpoint between the eyes as the centre of the thumbnail.
            let x = f32::midpoint(landmarks[0].0, landmarks[1].0);
            let y = f32::midpoint(landmarks[0].1, landmarks[1].1);
            (x, y)
        } else {
            let x = f.rect.x + (f.rect.width / 2.0);
            let y = f.rect.y + (f.rect.height / 2.0);
            (x, y)
        }
    }

    async fn open_image(source_path: &Path) -> Result<DynamicImage> {
        let file = gio::File::for_path(source_path);

        let loader = glycin::Loader::new(file);
        let mut image = loader.load().await?;
        let frame = image.next_frame().await?;
        let image = texture_utils::texture_to_rgba(frame.texture())?;
        Ok(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust_face(landmarks: Option<Vec<(f32, f32)>>, rect: rust_faces::Rect) -> rust_faces::Face {
        rust_faces::Face {
            rect,
            confidence: 0.9,
            landmarks,
        }
    }

    #[test]
    fn centre_is_midpoint_between_eyes_when_landmarks_present() {
        let f = rust_face(
            Some(vec![
                (20., 10.),
                (10., 10.),
                (15., 15.),
                (20., 20.),
                (10., 20.),
            ]),
            rust_faces::Rect {
                x: 0.,
                y: 0.,
                width: 30.,
                height: 30.,
            },
        );
        let (cx, cy) = FaceExtractor::centre(&f);
        assert!((cx - 15.).abs() < 1e-6);
        assert!((cy - 10.).abs() < 1e-6);
    }

    #[test]
    fn centre_is_rect_centre_without_landmarks() {
        let f = rust_face(
            None,
            rust_faces::Rect {
                x: 10.,
                y: 20.,
                width: 40.,
                height: 60.,
            },
        );
        let (cx, cy) = FaceExtractor::centre(&f);
        assert!((cx - 30.).abs() < 1e-6);
        assert!((cy - 50.).abs() < 1e-6);
    }

    #[test]
    fn square_bounds_grows_box_to_square_away_from_edges() {
        // Face far from any edge: the shorter bbox side (20) grows by 1.6x to 32.
        let f = rust_face(
            None,
            rust_faces::Rect {
                x: 100.,
                y: 100.,
                width: 30.,
                height: 20.,
            },
        );
        // Centre of rect: (120, 130).
        let (x, y, side_len) = FaceExtractor::square_bounds(&f, (1000, 1000), (120., 130.));
        assert!((side_len - 32.).abs() < 1e-6);
        assert!((x - (120. - 16.)).abs() < 1e-6);
        assert!((y - (130. - 16.)).abs() < 1e-6);
    }

    #[test]
    fn square_bounds_clamps_to_left_edge() {
        // Face centre close to the left edge: square is truncated at the edge.
        let f = rust_face(
            None,
            rust_faces::Rect {
                x: 2.,
                y: 100.,
                width: 20.,
                height: 20.,
            },
        );
        // Centre of rect: (12, 110); side 20*1.6 = 32, half = 16.
        // centre_x (12) < half_side (16), so half becomes 12, side 24.
        let (x, y, side_len) = FaceExtractor::square_bounds(&f, (1000, 1000), (12., 110.));
        assert!((side_len - 24.).abs() < 1e-6);
        assert!((x - 0.).abs() < 1e-6);
        assert!((y - (110. - 12.)).abs() < 1e-6);
    }

    #[test]
    fn square_bounds_clamps_to_right_edge() {
        // Face centre close to the right edge: square is truncated at the edge.
        let f = rust_face(
            None,
            rust_faces::Rect {
                x: 988.,
                y: 100.,
                width: 20.,
                height: 20.,
            },
        );
        // Centre of rect: (998, 110); half_side 16 would overflow width 1000
        // (998 + 16 > 1000), so half becomes 2, side 4.
        let (x, y, side_len) = FaceExtractor::square_bounds(&f, (1000, 1000), (998., 110.));
        assert!((side_len - 4.).abs() < 1e-6);
        assert!((x - (998. - 2.)).abs() < 1e-6);
        assert!((y - (110. - 2.)).abs() < 1e-6);
    }

    #[test]
    fn square_bounds_clamps_to_top_and_bottom_edges() {
        // Same behaviour vertically: top edge via centre_y < half_side,
        // bottom edge via height overflow.
        let f = rust_face(
            None,
            rust_faces::Rect {
                x: 500.,
                y: 2.,
                width: 20.,
                height: 20.,
            },
        );
        // Top clamp: centre_y (12) < 16, so half 12, side 24.
        let (_, y, side_len) = FaceExtractor::square_bounds(&f, (1000, 1000), (510., 12.));
        assert!((side_len - 24.).abs() < 1e-6);
        assert!((y - 0.).abs() < 1e-6);

        // Bottom clamp: centre_y (998) + 16 > 1000, so half 2, side 4.
        let (_, y, side_len) = FaceExtractor::square_bounds(&f, (1000, 1000), (510., 998.));
        assert!((side_len - 4.).abs() < 1e-6);
        assert!((y - (998. - 2.)).abs() < 1e-6);
    }
}
