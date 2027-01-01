// SPDX-FileCopyrightText: © 2025 luigi311 <git@luigi311.com>
// SPDX-FileCopyrightText: © 2025 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

/// Predefined thumbnail sizes conforming to the XDG thumbnail standard.
#[derive(Debug, Clone, Copy)]
pub enum ThumbnailSize {
    Small,
    Normal,
    Large,
    XLarge,
    XXLarge,
}

impl ThumbnailSize {
    /// Converts the thumbnail size into a maximum dimension (in pixels).
    ///
    /// For example:
    /// - Small: 64 pixels
    /// - Normal: 128 pixels
    /// - Large: 256 pixels
    #[must_use]
    pub fn to_dimension(&self) -> u32 {
        match self {
            ThumbnailSize::Small => 64,
            ThumbnailSize::Normal => 128,
            ThumbnailSize::Large => 256,
            ThumbnailSize::XLarge => 512,
            ThumbnailSize::XXLarge => 1024,
        }
    }
}

impl std::fmt::Display for ThumbnailSize {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            ThumbnailSize::Small => write!(f, "small"),
            ThumbnailSize::Normal => write!(f, "normal"),
            ThumbnailSize::Large => write!(f, "large"),
            ThumbnailSize::XLarge => write!(f, "x-large"),
            ThumbnailSize::XXLarge => write!(f, "xx-large"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_match_xdg_thumbnail_standard() {
        assert_eq!(ThumbnailSize::Small.to_dimension(), 64);
        assert_eq!(ThumbnailSize::Normal.to_dimension(), 128);
        assert_eq!(ThumbnailSize::Large.to_dimension(), 256);
        assert_eq!(ThumbnailSize::XLarge.to_dimension(), 512);
        assert_eq!(ThumbnailSize::XXLarge.to_dimension(), 1024);
    }

    #[test]
    fn display_matches_xdg_directory_names() {
        // The Display output is used as the thumbnail cache subdirectory name,
        // so it must match the XDG standard spellings.
        assert_eq!(ThumbnailSize::Small.to_string(), "small");
        assert_eq!(ThumbnailSize::Normal.to_string(), "normal");
        assert_eq!(ThumbnailSize::Large.to_string(), "large");
        assert_eq!(ThumbnailSize::XLarge.to_string(), "x-large");
        assert_eq!(ThumbnailSize::XXLarge.to_string(), "xx-large");
    }
}
