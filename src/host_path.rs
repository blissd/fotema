// SPDX-FileCopyrightText: © 2024 David Bliss
//
// SPDX-License-Identifier: GPL-3.0-or-later

use ashpd::documents::{DocumentID, Documents};
use fotema_core::FlatpakPathBuf;
use regex::Regex;
use std::path::{Path, PathBuf};
use tracing::debug;

/// Derive host path from sandbox document path.
pub async fn host_path(sandbox_path: &Path) -> Option<FlatpakPathBuf> {
    // If sandbox_path isn't a document portal path then it is a host path.
    // Note: inside a GNOME Builder sandbox the document portal is remapped to
    // /run/flatpak/doc/... instead of /run/user/$UID/doc/.... The path is
    // ephemeral, but for development it is acceptable to persist it.
    let is_doc_path =
        sandbox_path.starts_with("/run/user/") || sandbox_path.starts_with("/run/flatpak/doc/");
    if !is_doc_path {
        return Some(FlatpakPathBuf::build(sandbox_path, sandbox_path));
    }

    // Parse Document ID from file chooser path.
    // Newer xdg-desktop-portal releases generate random base64-ish IDs that
    // aren't hex (e.g. PMDaOe_VLKR2CMYpcz0alw), so accept letters, digits,
    // underscores and hyphens.
    let doc_id: Option<DocumentID> = sandbox_path
        .to_str()
        .and_then(|s| {
            let re = Regex::new(r"^/run/(?:user/[0-9]+|flatpak)/doc/([0-9A-Za-z_-]+)/").unwrap();
            re.captures(s)
        })
        .and_then(|re_match| re_match.get(1))
        .map(|doc_id_match| doc_id_match.as_str().into());

    if let Some(doc_id) = doc_id {
        debug!("Document ID={:?}", doc_id);

        // Inside a GNOME Builder sandbox the document portal is remapped to
        // /run/flatpak/doc/..., which is only visible while that sandbox is
        // alive. Translate it to the standard /run/user/$UID/doc/... form so
        // the path remains valid inside the app's own sandbox.
        let sandbox_path = if let Some(s) = sandbox_path.to_str() {
            if let Some(rest) = s.strip_prefix("/run/flatpak/doc/") {
                match std::env::var_os("XDG_RUNTIME_DIR") {
                    Some(runtime_dir) => PathBuf::from(runtime_dir).join("doc").join(rest),
                    None => sandbox_path.to_path_buf(),
                }
            } else {
                sandbox_path.to_path_buf()
            }
        } else {
            sandbox_path.to_path_buf()
        };

        let proxy = Documents::new().await.unwrap();
        let host_paths = proxy.host_paths(&[doc_id.clone()]).await.unwrap();
        host_paths
            .get(&doc_id)
            .map(|file_path| FlatpakPathBuf::build(file_path.as_ref().to_path_buf(), sandbox_path))
    } else {
        // Unrecognized document path: don't return the untranslated path, which
        // may be a dead sandbox remapping like /run/flatpak/doc/.... Translate
        // it to the standard runtime dir form so the caller gets a path that
        // is at least valid inside the app's own sandbox.
        let translated = sandbox_path.to_str().and_then(|s| {
            s.strip_prefix("/run/flatpak/doc/").map(|rest| {
                PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default())
                    .join("doc")
                    .join(rest)
            })
        });
        match translated {
            Some(translated) => Some(FlatpakPathBuf::build(translated.clone(), translated)),
            None => None,
        }
    }
}
