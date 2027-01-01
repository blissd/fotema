// SPDX-FileCopyrightText: © 2026 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

// This module converts between u32 pixel dimensions and f32 scale factors:
// exactly the arithmetic the casts describe, with dimensions bounded by
// image sizes. The cast lints are allowed module-wide.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]

//! Shared image resizing built on `fast_image_resize`, so that all resizing in
//! Fotema benefits from its SIMD-optimised resampling rather than image-rs.

use image::DynamicImage;

use fast_image_resize as fr;
use fr::images::Image;
use fr::{ResizeOptions, Resizer};

use crate::thumbnailify::ThumbnailError;

/// Filter used by [`resize_image`] for "normal" quality thumbnails.
pub const FILTER_NORMAL: fr::FilterType = fr::FilterType::Hamming;

/// Filter used by [`resize_image`] for "high" quality thumbnails.
pub const FILTER_HIGH: fr::FilterType = fr::FilterType::Lanczos3;

fn to_dynamic(img: &Image) -> Result<DynamicImage, ThumbnailError> {
    let width = img.width();
    let height = img.height();
    let pixels = img.buffer().to_vec();
    let buffer = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(width, height, pixels)
        .ok_or_else(|| std::io::Error::other("Failed to create ImageBuffer"))?;
    Ok(DynamicImage::ImageRgba8(buffer))
}

fn resize(
    src_image: &Image,
    dst_width: u32,
    dst_height: u32,
    options: ResizeOptions,
) -> Result<DynamicImage, ThumbnailError> {
    let mut resizer = Resizer::new();
    let mut dst_image = Image::new(dst_width, dst_height, fr::PixelType::U8x4);
    resizer.resize(src_image, &mut dst_image, &options)?;
    to_dynamic(&dst_image)
}

/// Resize an RGBA image so its longest edge fits within `dimension`,
/// without upscaling.
///
/// The result is RGBA8, matching Fotema's thumbnail pipeline.
pub fn resize_image(
    src: &DynamicImage,
    dimension: u32,
    filter: fr::FilterType,
) -> Result<DynamicImage, ThumbnailError> {
    let src_image = Image::from_vec_u8(
        src.width(),
        src.height(),
        src.to_rgba8().into_raw(),
        fr::PixelType::U8x4,
    )?;

    let src_width = src.width() as f32;
    let src_height = src.height() as f32;
    let src_longest_edge = f32::max(src_width, src_height);

    let scale = f32::min(1.0, dimension as f32 / src_longest_edge);

    let dst_width = (src_width * scale) as u32;
    let dst_height = (src_height * scale) as u32;

    let options = ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(filter));

    resize(&src_image, dst_width, dst_height, options)
}

/// Crop the region at `(x, y)` with edges of length `longest`, then scale it to
/// fit within a `dimension` x `dimension` square without upscaling. Cropping
/// and rescaling happen in a single `fast_image_resize` operation.
pub fn crop_and_resize(
    src: &DynamicImage,
    x: u32,
    y: u32,
    longest: u32,
    dimension: u32,
    filter: fr::FilterType,
) -> Result<DynamicImage, ThumbnailError> {
    let src_image = Image::from_vec_u8(
        src.width(),
        src.height(),
        src.to_rgba8().into_raw(),
        fr::PixelType::U8x4,
    )?;

    let dst_edge = f32::min(1.0, dimension as f32 / longest as f32);
    let dst_edge = (longest as f32 * dst_edge) as u32;

    let options = ResizeOptions::new()
        .resize_alg(fr::ResizeAlg::Convolution(filter))
        .crop(
            f64::from(x),
            f64::from(y),
            f64::from(longest),
            f64::from(longest),
        );

    resize(&src_image, dst_edge, dst_edge, options)
}
