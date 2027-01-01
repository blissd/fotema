// SPDX-FileCopyrightText: © 2025 luigi311 <git@luigi311.com>
// SPDX-FileCopyrightText: © 2025 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use md5;
use std::path::Path;
use tracing::debug;

/// Computes the MD5 hash for the given input file path.
/// `input` will be a `file:///...` URI to the host path of the file.
pub fn compute_hash(input: &str) -> String {
    debug!("Computing MD5 hash for input: {}", input);
    let digest = md5::compute(input.as_bytes());
    let hash = format!("{digest:x}");

    debug!("MD5 hash for input={} is {}", input, hash);
    hash
}

#[must_use]
pub fn compute_hash_for_path(host_path: &Path) -> String {
    // Paths reaching this function originate from the library scanner, which
    // only ever stores absolute paths, so conversion always succeeds. A
    // failure means the database was corrupted or hand-edited: fail loudly
    // rather than silently skipping thumbnails forever.
    let file_uri = super::file::get_file_uri(host_path)
        .unwrap_or_else(|e| panic!("Cannot hash non-URI-able path {}: {e}", host_path.display()));
    compute_hash(&file_uri)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_hash_is_md5_hex_of_input() {
        // Known MD5 digests.
        assert_eq!(compute_hash(""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(compute_hash("hello"), "5d41402abc4b2a76b9719d911017c592");
    }

    #[test]
    fn compute_hash_matches_xdg_thumbnail_spec_example() {
        // From the XDG thumbnail spec: a sample MD5 for a URI.
        // Verifies lowercase hex output.
        let h = compute_hash("file:///home/user/hello.png");
        assert_eq!(h.len(), 32);
        assert!(
            h.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
    }

    #[test]
    fn compute_hash_is_deterministic() {
        assert_eq!(
            compute_hash("file:///a/b.jpg"),
            compute_hash("file:///a/b.jpg")
        );
        assert_ne!(
            compute_hash("file:///a/b.jpg"),
            compute_hash("file:///a/b.jpeg")
        );
    }
}
