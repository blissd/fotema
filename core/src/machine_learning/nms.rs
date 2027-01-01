// SPDX-FileCopyrightText: © 2024 David Bliss
// SPDX-FileCopyrightText: © 2023 Rusty Builder Indies
//
// SPDX-License-Identifier: MIT

use std::collections::HashMap;

use rust_faces::Face;

/// Non-maximum suppression.
#[derive(Copy, Clone, Debug)]
pub struct Nms {
    pub iou_threshold: f32,
}

impl Default for Nms {
    fn default() -> Self {
        Self { iou_threshold: 0.3 }
    }
}

impl Nms {
    /// Suppress non-maxima faces.
    ///
    /// # Arguments
    ///
    /// * `faces` - Faces to suppress.
    ///
    /// # Returns
    ///
    /// * `Vec<Face>` - Suppressed faces.
    ///
    /// This method is lifted from the rust-faces project and modified to add turn
    /// the face into a tuple that carries a model name.
    #[must_use]
    pub fn suppress_non_maxima(&self, mut faces: Vec<(Face, String)>) -> Vec<(Face, String)> {
        faces.sort_by(|a, b| a.0.confidence.partial_cmp(&b.0.confidence).unwrap());

        let mut faces_map = HashMap::new();
        faces.iter().rev().enumerate().for_each(|(i, face)| {
            faces_map.insert(i, face);
        });

        let mut nms_faces = Vec::with_capacity(faces.len());
        let mut count = 0;
        while !faces_map.is_empty() {
            if let Some((_, face)) = faces_map.remove_entry(&count) {
                nms_faces.push(face.clone());
                faces_map.retain(|_, face2| face.0.rect.iou(&face2.0.rect) < self.iou_threshold);
            }
            count += 1;
        }

        nms_faces
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use rust_faces::{Face, Rect};

    fn face(x: f32, y: f32, w: f32, h: f32, confidence: f32) -> (Face, String) {
        (
            Face {
                rect: Rect {
                    x,
                    y,
                    width: w,
                    height: h,
                },
                confidence,
                landmarks: None,
            },
            "model".to_string(),
        )
    }

    #[test]
    fn disjoint_faces_are_all_kept() {
        let nms = Nms::default();
        let faces = vec![face(0., 0., 10., 10., 0.9), face(100., 100., 10., 10., 0.5)];
        let kept = nms.suppress_non_maxima(faces);
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn overlapping_lower_confidence_face_is_suppressed() {
        // Two heavily-overlapping detections of the same face: only the
        // highest-confidence one survives.
        let nms = Nms::default();
        let faces = vec![
            face(0., 0., 100., 100., 0.9),
            face(10., 10., 100., 100., 0.5),
        ];
        let kept = nms.suppress_non_maxima(faces);
        assert_eq!(kept.len(), 1);
        assert!((kept[0].0.confidence - 0.9).abs() < 1e-6);
    }

    #[test]
    fn slightly_overlapping_faces_are_both_kept() {
        // Barely touching boxes have IoU far below the 0.3 default threshold.
        let nms = Nms::default();
        let faces = vec![face(0., 0., 10., 10., 0.9), face(9., 0., 10., 10., 0.5)];
        let kept = nms.suppress_non_maxima(faces);
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn identical_faces_keep_only_the_best() {
        let nms = Nms::default();
        let faces = vec![
            face(5., 5., 20., 20., 0.4),
            face(5., 5., 20., 20., 0.99),
            face(5., 5., 20., 20., 0.7),
        ];
        let kept = nms.suppress_non_maxima(faces);
        assert_eq!(kept.len(), 1);
        assert!((kept[0].0.confidence - 0.99).abs() < 1e-6);
    }

    #[test]
    fn model_name_is_preserved() {
        let nms = Nms::default();
        let faces = vec![
            (
                Face {
                    rect: Rect {
                        x: 0.,
                        y: 0.,
                        width: 10.,
                        height: 10.,
                    },
                    confidence: 0.9,
                    landmarks: None,
                },
                "retinaface".to_string(),
            ),
            (
                Face {
                    rect: Rect {
                        x: 0.,
                        y: 0.,
                        width: 10.,
                        height: 10.,
                    },
                    confidence: 0.5,
                    landmarks: None,
                },
                "yolov8".to_string(),
            ),
        ];
        let kept = nms.suppress_non_maxima(faces);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].1, "retinaface");
    }
}
