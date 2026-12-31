// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use ashpd::documents::{DocumentID, Documents};
use fotema_core::FlatpakPathBuf;
use regex::Regex;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use tracing::debug;

/// Prefix of document portal paths as seen inside a GNOME Builder sandbox,
/// where the portal is remapped away from the standard runtime dir location.
const BUILDER_DOC_PREFIX: &str = "/run/flatpak/doc/";

/// Parse the document ID from a document portal path. Newer
/// xdg-desktop-portal releases generate random base64-ish IDs that aren't hex
/// (e.g. `PMDaOe_VLKR2CMYpcz0alw`), so accept letters, digits, underscores and
/// hyphens.
fn doc_id(sandbox_path: &Path) -> Option<DocumentID> {
    sandbox_path.to_str().and_then(|s| {
        let re = Regex::new(r"^/run/(?:user/[0-9]+|flatpak)/doc/([0-9A-Za-z_-]+)/").unwrap();
        re.captures(s)
            .and_then(|re_match| re_match.get(1))
            .map(|doc_id_match| doc_id_match.as_str().into())
    })
}

/// Translate a Builder-sandbox document path (`/run/flatpak/doc/...`) to the
/// standard runtime dir form (`$XDG_RUNTIME_DIR/doc/...`), which remains valid
/// inside the app's own sandbox. Non-Builder paths are left alone.
fn translate_builder_path(sandbox_path: &Path, runtime_dir: Option<OsString>) -> PathBuf {
    sandbox_path
        .to_str()
        .and_then(|s| s.strip_prefix(BUILDER_DOC_PREFIX))
        .map_or_else(
            || sandbox_path.to_path_buf(),
            |rest| {
                PathBuf::from(runtime_dir.unwrap_or_default())
                    .join("doc")
                    .join(rest)
            },
        )
}

/// Derive host path from sandbox document path.
pub async fn host_path(sandbox_path: &Path) -> Option<FlatpakPathBuf> {
    // If sandbox_path isn't a document portal path then it is a host path.
    // Note: inside a GNOME Builder sandbox the document portal is remapped to
    // /run/flatpak/doc/... instead of /run/user/$UID/doc/.... The path is
    // ephemeral, but for development it is acceptable to persist it.
    let is_doc_path =
        sandbox_path.starts_with("/run/user/") || sandbox_path.starts_with(BUILDER_DOC_PREFIX);
    if !is_doc_path {
        return Some(FlatpakPathBuf::build(sandbox_path, sandbox_path));
    }

    if let Some(doc_id) = doc_id(sandbox_path) {
        debug!("Document ID={:?}", doc_id);

        // Inside a GNOME Builder sandbox the document portal is remapped to
        // /run/flatpak/doc/..., which is only visible while that sandbox is
        // alive. Translate it to the standard /run/user/$UID/doc/... form so
        // the path remains valid inside the app's own sandbox.
        let sandbox_path =
            translate_builder_path(sandbox_path, std::env::var_os("XDG_RUNTIME_DIR"));

        let proxy = Documents::new().await.unwrap();
        let host_paths = proxy
            .host_paths(std::slice::from_ref(&doc_id))
            .await
            .unwrap();
        host_paths
            .get(&doc_id)
            .map(|file_path| FlatpakPathBuf::build(file_path.as_ref().to_path_buf(), sandbox_path))
    } else {
        // Unrecognized document path: don't return the untranslated path, which
        // may be a dead sandbox remapping like /run/flatpak/doc/.... Translate
        // it to the standard runtime dir form so the caller gets a path that
        // is at least valid inside the app's own sandbox.
        let translated = translate_builder_path(sandbox_path, std::env::var_os("XDG_RUNTIME_DIR"));
        Some(FlatpakPathBuf::build(translated.clone(), translated))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNTIME_DIR: &str = "/run/user/1000";

    #[test]
    fn parses_hex_document_ids() {
        let id = doc_id(Path::new("/run/user/1000/doc/abcdef01/Pictures"));
        assert!(id.is_some());
        let id = doc_id(Path::new("/run/flatpak/doc/ABCDEF01/Pictures"));
        assert!(id.is_some());
    }

    #[test]
    fn parses_base64ish_document_ids() {
        // Regression: newer portals mint non-hex IDs.
        let id = doc_id(Path::new(
            "/run/flatpak/doc/PMDaOe_VLKR2CMYpcz0alw/Pictures2",
        ));
        assert!(id.is_some());
        let id = doc_id(Path::new("/run/user/1000/doc/abc_XYZ-123/Photos"));
        assert!(id.is_some());
    }

    #[test]
    fn rejects_non_document_paths() {
        assert!(doc_id(Path::new("/home/david/Pictures")).is_none());
        assert!(doc_id(Path::new("/run/user/1000/doc/")).is_none());
        assert!(doc_id(Path::new("/run/media/david/usb/Pictures")).is_none());
    }

    #[test]
    fn translates_builder_paths() {
        let translated = translate_builder_path(
            Path::new("/run/flatpak/doc/PMDaOe_VLKR2CMYpcz0alw/Pictures2"),
            Some(OsString::from(RUNTIME_DIR)),
        );
        assert_eq!(
            translated,
            PathBuf::from("/run/user/1000/doc/PMDaOe_VLKR2CMYpcz0alw/Pictures2")
        );
    }

    #[test]
    fn leaves_standard_paths_alone() {
        let path = Path::new("/run/user/1000/doc/abcdef01/Pictures");
        assert_eq!(
            translate_builder_path(path, Some(OsString::from(RUNTIME_DIR))),
            path
        );
    }

    #[test]
    fn translation_without_runtime_dir_is_relative_but_safe() {
        // Degenerate but non-panicking: empty runtime dir yields a relative
        // "doc/..." path, which is invalid and will fail is_dir checks
        // downstream rather than silently pointing somewhere wrong.
        let translated =
            translate_builder_path(Path::new("/run/flatpak/doc/abcdef01/Pictures"), None);
        assert_eq!(translated, PathBuf::from("doc/abcdef01/Pictures"));
    }
}
