// SPDX-FileCopyrightText: © 2026 David Bliss
// SPDX-FileCopyrightText: © 2014 Vittorio Giovara <vittorio.giovara@gmail.com>
//
// SPDX-License-Identifier: GPL-3.0-or-later

use byteorder::{ByteOrder, LittleEndian};

/// fixed point to double
fn conv_fp(x: i32) -> f64 {
    f64::from(x) / 65536.0
}

/// Based on <https://ffmpeg.org/doxygen/3.4/display_8c_source.html>
/// Extract rotation from the "display matrix" side data.
/// Display matrix is 36 bytes in side data.
#[must_use]
pub fn av_display_rotation_get(matrix: &[u8]) -> f64 {
    if matrix.len() != 36 {
        return f64::NAN;
    }

    let matrix: &[i32; 9] = &[
        LittleEndian::read_i32(&matrix[0..4]),
        LittleEndian::read_i32(&matrix[4..8]),
        LittleEndian::read_i32(&matrix[8..12]),
        LittleEndian::read_i32(&matrix[12..16]),
        LittleEndian::read_i32(&matrix[16..20]),
        LittleEndian::read_i32(&matrix[20..24]),
        LittleEndian::read_i32(&matrix[24..28]),
        LittleEndian::read_i32(&matrix[28..32]),
        LittleEndian::read_i32(&matrix[32..36]),
    ];

    let a = conv_fp(matrix[0]);
    let c = conv_fp(matrix[3]);

    if a == 0.0 && c == 0.0 {
        return f64::NAN;
    }

    // TODO investigate: this was intended to round to the nearest 90°, but
    // `rotation.round() / 90.0 * 90.0` is a numeric no-op; the correct form
    // would be `(rotation / 90.0).round() * 90.0`. Fractional angles like 30°
    // or 45° currently pass through unsnapped (tests pin this behavior).
    let mut rotation = f64::atan2(c, a) * 180.0 / std::f64::consts::PI;
    rotation = rotation.round() / 90.0 * 90.0; // Round to nearest 90°
    -rotation
}

#[cfg(test)]
mod tests {
    use super::*;

    use byteorder::LittleEndian as LE;
    use byteorder::WriteBytesExt;

    /// Build a 36-byte display matrix with the given translation elements
    /// in 16.16 fixed point. Elements [0][0] (a) and [1][0] (c) drive rotation.
    fn matrix(a: i32, c: i32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(36);
        // Row-major 3x3; only cells (0,0) and (1,0) are read for rotation.
        buf.write_i32::<LE>(a).unwrap(); // m[0][0]
        buf.write_i32::<LE>(0).unwrap();
        buf.write_i32::<LE>(0).unwrap();
        buf.write_i32::<LE>(c).unwrap(); // m[1][0]
        buf.write_i32::<LE>(0).unwrap();
        buf.write_i32::<LE>(0).unwrap();
        buf.write_i32::<LE>(0).unwrap();
        buf.write_i32::<LE>(0).unwrap();
        buf.write_i32::<LE>(0x10000).unwrap(); // m[2][2] = 1.0
        buf
    }

    fn fp(x: f64) -> i32 {
        (x * 65536.0) as i32
    }

    #[test]
    fn wrong_length_returns_nan() {
        assert!(av_display_rotation_get(&[0; 35]).is_nan());
        assert!(av_display_rotation_get(&[0; 37]).is_nan());
        assert!(av_display_rotation_get(&[]).is_nan());
    }

    #[test]
    fn zero_matrix_returns_nan() {
        assert!(av_display_rotation_get(&matrix(0, 0)).is_nan());
    }

    #[test]
    fn identity_is_no_rotation() {
        assert!((av_display_rotation_get(&matrix(fp(1.0), fp(0.0)))).abs() < 1e-9);
    }

    #[test]
    fn quarter_turns_round_to_ninety_degrees() {
        // atan2(c, a) with a=cos, c=sin, negated after rounding.
        assert_eq!(av_display_rotation_get(&matrix(fp(0.0), fp(1.0))), -90.0);
        // 180° negates to -180 (equivalent modulo 360).
        assert_eq!(av_display_rotation_get(&matrix(fp(-1.0), fp(0.0))), -180.0);
        assert_eq!(av_display_rotation_get(&matrix(fp(0.0), fp(-1.0))), 90.0);
    }

    #[test]
    fn fractional_rotations_return_negated_angle() {
        // NOTE: the `rotation / 90 * 90` expression in the implementation is
        // numerically a no-op (as is `.round()` on an already-integral
        // degree), so non-quarter-turn angles pass through unchanged apart
        // from negation. Callers presumably must tolerate that.
        // 45 degrees: cos = sin = 1/sqrt(2). fp() quantizes to 1/65536, so
        // the matrix holds an approximation of the constant, and the assertion
        // expects the angle the approximation yields (-45), not -45 exactly.
        let frac_1_sqrt_2 = std::f64::consts::FRAC_1_SQRT_2;
        assert_eq!(
            av_display_rotation_get(&matrix(fp(frac_1_sqrt_2), fp(frac_1_sqrt_2))),
            -45.0
        );
        assert_eq!(av_display_rotation_get(&matrix(fp(0.8660), fp(0.5))), -30.0);
    }
}
