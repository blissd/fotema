// SPDX-FileCopyrightText: © 2022-2024 Sophie Herold
// SPDX-FileCopyrightText: © 2023 FineFindus
// SPDX-FileCopyrightText: © 2023 Lubosz Sarnecki
// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::Result;
/// GPS code derived from Loupe.
/// See <https://gitlab.gnome.org/GNOME/loupe/-/blob/main/src/metadata/gps.rs>
use h3o::{CellIndex, LatLng, Resolution};

use tracing::debug;

#[derive(Debug, Clone, Copy)]
pub struct GPSLocation {
    pub latitude: GPSCoord,
    pub longitude: GPSCoord,
}

#[derive(Debug, Clone, Copy)]
pub struct GPSCoord {
    sing: bool,
    deg: f64,
    min: Option<f64>,
    sec: Option<f64>,
}

impl GPSCoord {
    /// Convert to decimal degrees.
    /// Careful! Might produce an `is_nan()` value,
    /// which will break things like SQL not-null constraints.
    #[must_use]
    pub fn to_f64(&self) -> f64 {
        let sign = if self.sing { 1. } else { -1. };

        let min = self.min.unwrap_or_default();
        let sec = self.sec.unwrap_or_default();

        sign * (self.deg + min / 60. + sec / 60. / 60.)
    }

    #[must_use]
    pub fn to_f64_safe(&self) -> Option<f64> {
        let decimal = self.to_f64();
        if decimal == 0.0 || (decimal.is_normal() && !decimal.is_subnormal()) {
            Some(decimal)
        } else {
            None
        }
    }

    fn latitude_sign(reference: &[Vec<u8>]) -> Option<bool> {
        let reference = reference.first().and_then(|x| x.first())?;
        match reference.to_ascii_uppercase() {
            b'N' => Some(true),
            b'S' => Some(false),
            _ => None,
        }
    }

    fn longitude_sign(reference: &[Vec<u8>]) -> Option<bool> {
        let reference = reference.first().and_then(|x| x.first())?;
        match reference.to_ascii_uppercase() {
            b'E' => Some(true),
            b'W' => Some(false),
            _ => None,
        }
    }

    fn position_exif(position: &[exif::Rational]) -> Option<(f64, Option<f64>, Option<f64>)> {
        let (deg, mut min, mut sec) = (position.first()?, position.get(1), position.get(2));

        if let (Some(min_), Some(sec_)) = (min, sec)
            && min_.denom > 1
            && sec_.num == 0
        {
            sec = None;
        }

        if min.is_some_and(|min_| deg.denom > 1 && min_.num == 0) {
            min = None;
        }

        Some((
            deg.to_f64(),
            min.map(exif::Rational::to_f64),
            sec.map(exif::Rational::to_f64),
        ))
    }
}

impl GPSLocation {
    pub fn for_exif(
        latitude: &[exif::Rational],
        latitude_ref: &[Vec<u8>],
        longitude: &[exif::Rational],
        longitude_ref: &[Vec<u8>],
    ) -> Option<Self> {
        let (lat_deg, lat_min, lat_sec) = GPSCoord::position_exif(latitude)?;
        let lat_sign = GPSCoord::latitude_sign(latitude_ref)?;

        let (lon_deg, lon_min, lon_sec) = GPSCoord::position_exif(longitude)?;
        let lon_sign = GPSCoord::longitude_sign(longitude_ref)?;

        let latitude = GPSCoord {
            sing: lat_sign,
            deg: lat_deg,
            min: lat_min,
            sec: lat_sec,
        };

        let longitude = GPSCoord {
            sing: lon_sign,
            deg: lon_deg,
            min: lon_min,
            sec: lon_sec,
        };

        if latitude.to_f64_safe().is_none() {
            debug!(
                "Latitude {:?} cannot be converted to a useable f64, so skipping.",
                latitude
            );
            return None;
        }

        if longitude.to_f64_safe().is_none() {
            debug!(
                "Longitude {:?} cannot be converted to a useable f64, so skipping",
                longitude
            );
            return None;
        }

        Some(Self {
            latitude,
            longitude,
        })
    }

    pub fn to_cell_index(&self, resolution: Resolution) -> Result<CellIndex> {
        let ll = LatLng::new(self.latitude.to_f64(), self.longitude.to_f64())?;
        Ok(ll.to_cell(resolution))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use exif::Rational;

    /// 51 deg 30' 26" N, 0 deg 7' 39" W is central London.
    /// EXIF rationals are (numerator, denominator).
    const LONDON_LAT: [Rational; 3] = [
        Rational { num: 51, denom: 1 },
        Rational { num: 30, denom: 1 },
        Rational { num: 26, denom: 1 },
    ];
    const LONDON_LON: [Rational; 3] = [
        Rational { num: 0, denom: 1 },
        Rational { num: 7, denom: 1 },
        Rational { num: 39, denom: 1 },
    ];

    fn coord(sing: bool, deg: f64, min: Option<f64>, sec: Option<f64>) -> GPSCoord {
        GPSCoord {
            sing,
            deg,
            min,
            sec,
        }
    }

    #[test]
    fn to_f64_converts_dms() {
        // 51 deg 30' 26" = 51.507222...
        let c = coord(true, 51.0, Some(30.0), Some(26.0));
        assert!((c.to_f64() - 51.50722222222222).abs() < 1e-9);

        // Missing minutes and seconds default to zero.
        let c = coord(true, 12.5, None, None);
        assert_eq!(c.to_f64(), 12.5);
    }

    #[test]
    fn to_f64_applies_sign() {
        assert_eq!(coord(true, 10.0, None, None).to_f64(), 10.0);
        assert_eq!(coord(false, 10.0, None, None).to_f64(), -10.0);
    }

    #[test]
    fn to_f64_safe_accepts_normal_values() {
        assert_eq!(coord(true, 51.5, None, None).to_f64_safe(), Some(51.5));
        assert_eq!(coord(false, 0.07, None, None).to_f64_safe(), Some(-0.07));
    }

    #[test]
    fn to_f64_safe_accepts_zero() {
        // Note: zero is deliberately accepted by the `decimal == 0.0` branch,
        // despite looking like a "no GPS data" sentinel.
        assert_eq!(coord(true, 0.0, None, None).to_f64_safe(), Some(0.0));
    }

    #[test]
    fn to_f64_safe_rejects_nan() {
        // NaN arises when deg/min/sec aren't finite (e.g. 0/0 rationals upstream).
        let c = coord(true, f64::NAN, None, None);
        assert_eq!(c.to_f64_safe(), None);
    }

    #[test]
    fn latitude_signs() {
        let b = |c: u8| vec![vec![c]];
        assert_eq!(GPSCoord::latitude_sign(&b(b'N')), Some(true));
        assert_eq!(GPSCoord::latitude_sign(&b(b'n')), Some(true));
        assert_eq!(GPSCoord::latitude_sign(&b(b'S')), Some(false));
        assert_eq!(GPSCoord::latitude_sign(&b(b'x')), None);
        assert_eq!(GPSCoord::latitude_sign(&[]), None);
    }

    #[test]
    fn longitude_signs() {
        let b = |c: u8| vec![vec![c]];
        assert_eq!(GPSCoord::longitude_sign(&b(b'E')), Some(true));
        assert_eq!(GPSCoord::longitude_sign(&b(b'e')), Some(true));
        assert_eq!(GPSCoord::longitude_sign(&b(b'W')), Some(false));
        assert_eq!(GPSCoord::longitude_sign(&b(b'x')), None);
    }

    #[test]
    fn position_exif_parses_rationals() {
        let (deg, min, sec) = GPSCoord::position_exif(&LONDON_LAT).unwrap();
        assert!((deg - 51.0).abs() < 1e-9);
        assert!((min.unwrap() - 30.0).abs() < 1e-9);
        assert!((sec.unwrap() - 26.0).abs() < 1e-9);
    }

    #[test]
    fn position_exif_drops_zero_seconds_when_minutes_have_real_denominator() {
        // A zero component with a "real" denominator is stored but carries no
        // precision. Seconds are dropped when minutes have denom > 1.
        let pos = [
            Rational { num: 10, denom: 1 },
            Rational { num: 0, denom: 2 }, // zero minutes, but deg.denom == 1
            Rational { num: 0, denom: 2 },
        ];
        let (deg, min, sec) = GPSCoord::position_exif(&pos).unwrap();
        assert!((deg - 10.0).abs() < 1e-9);
        assert_eq!(min, Some(0.0), "minutes kept because deg.denom == 1");
        assert_eq!(sec, None, "seconds dropped");
    }

    #[test]
    fn position_exif_drops_zero_minutes_when_degrees_have_real_denominator() {
        // With a degree denominator > 1, zero minutes are dropped too.
        let pos = [
            Rational { num: 5, denom: 2 },
            Rational { num: 0, denom: 2 },
            Rational { num: 0, denom: 2 },
        ];
        let (_deg, min, sec) = GPSCoord::position_exif(&pos).unwrap();
        assert_eq!(min, None);
        assert_eq!(sec, None);
    }

    #[test]
    fn position_exif_requires_a_degree_component() {
        assert!(GPSCoord::position_exif(&[]).is_none());
    }

    #[test]
    fn for_exif_builds_location_from_london() {
        let loc =
            GPSLocation::for_exif(&LONDON_LAT, &[vec![b'N']], &LONDON_LON, &[vec![b'W']]).unwrap();

        // 51 + 30/60 + 26/3600
        assert!((loc.latitude.to_f64() - 51.50722222222222).abs() < 1e-9);
        // -(0 + 7/60 + 39/3600)
        assert!((loc.longitude.to_f64() - (-0.1275)).abs() < 1e-9);
    }

    #[test]
    fn for_exif_rejects_bad_references() {
        assert!(
            GPSLocation::for_exif(&LONDON_LAT, &[vec![b'x']], &LONDON_LON, &[vec![b'W']]).is_none()
        );
        assert!(
            GPSLocation::for_exif(&LONDON_LAT, &[vec![b'N']], &LONDON_LON, &[vec![b'x']]).is_none()
        );
        assert!(GPSLocation::for_exif(&LONDON_LAT, &[], &LONDON_LON, &[vec![b'W']]).is_none());
    }

    #[test]
    fn for_exif_accepts_zero_longitude() {
        // Zero is accepted by to_f64_safe, so an exactly-zero longitude
        // (prime meridian) still yields a location.
        let zero = [
            Rational { num: 0, denom: 1 },
            Rational { num: 0, denom: 1 },
            Rational { num: 0, denom: 1 },
        ];
        let loc = GPSLocation::for_exif(&LONDON_LAT, &[vec![b'N']], &zero, &[vec![b'W']]).unwrap();
        assert!((loc.longitude.to_f64() - 0.0).abs() < 1e-9);
    }

    #[test]
    fn to_cell_index_maps_london() {
        let loc =
            GPSLocation::for_exif(&LONDON_LAT, &[vec![b'N']], &LONDON_LON, &[vec![b'W']]).unwrap();

        let cell = loc.to_cell_index(Resolution::Nine).unwrap();
        assert_eq!(cell.resolution(), Resolution::Nine);
        // Same input gives the same cell; sanity-check against a known London cell.
        // 0 + 7/60 + 39/3600 = 0.1275
        let expected = LatLng::new(51.50722222222222, -0.1275)
            .unwrap()
            .to_cell(Resolution::Nine);
        assert_eq!(cell, expected);
    }
}
