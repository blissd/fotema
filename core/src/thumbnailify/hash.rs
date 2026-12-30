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
    let hash = format!("{:x}", digest);

    debug!("MD5 hash for input={} is {}", input, hash);
    hash
}

pub fn compute_hash_for_path(host_path: &Path) -> String {
    // Paths reaching this function originate from the library scanner, which
    // only ever stores absolute paths, so conversion always succeeds. A
    // failure means the database was corrupted or hand-edited: fail loudly
    // rather than silently skipping thumbnails forever.
    let file_uri = super::file::get_file_uri(host_path)
        .unwrap_or_else(|e| panic!("Cannot hash non-URI-able path {host_path:?}: {e}"));
    compute_hash(&file_uri)
}
