//! Shared path normalization and safety checks for the paths a manifest names.

use std::path::{Component, Path};

use crate::instance_data::{should_skip_package_dir, NerevarManifest};

/// Refuse a manifest with a path that is not strictly inside the instance's data folder.
///
/// The client writes every listed file and deletes every unlisted one from the folders
/// the host names, so a folder outside the instance would hand the host the player's
/// disk. The whole manifest is refused: an ordinary host never publishes such a path, and
/// a sync of the rest would leave a load order with holes in it.
///
/// A package is one folder directly under the data folder, as the host's own scan
/// publishes it, and none of the names that scan reserves.
pub fn refuse_escaping_paths(manifest: &NerevarManifest) -> Result<(), String> {
    for package in &manifest.packages {
        let folder = package.relative_dir.as_str();
        // Windows ignores dots and spaces at the end of a name: there, "tes3mp." is
        // the folder "tes3mp".
        let on_disk = folder.trim_end_matches(['.', ' ']);
        if folder.contains(['/', '\\'])
            || !is_plain_name(folder)
            || should_skip_package_dir(on_disk)
        {
            return Err(refusal(&package.name, folder));
        }
        for file in &package.files {
            if !file.path.split(['/', '\\']).all(is_plain_name) {
                return Err(refusal(&package.name, &file.path));
            }
        }
    }
    Ok(())
}

/// Whether `segment` names an entry of the folder it is joined to, rather than that
/// folder, its parent, a root or, on Windows, a drive.
fn is_plain_name(segment: &str) -> bool {
    let mut components = Path::new(segment).components();
    matches!(components.next(), Some(Component::Normal(_)))
        && components.next().is_none()
        && !segment.trim_matches(['.', ' ']).is_empty()
}

fn refusal(package: &str, path: &str) -> String {
    format!(
        "The host's package {package:?} names a path that is not allowed: {path:?}. \
         It could reach files outside this instance, so nothing was synced. \
         Tell whoever runs the host."
    )
}

/// Normalize a manifest-relative file path and reject traversal segments.
pub fn normalize_manifest_file_path(path: &str) -> Result<String, String> {
    let normalized = path.replace('\\', "/");
    let trimmed = normalized.trim_start_matches('/').trim_end_matches('/');

    if trimmed.is_empty() {
        return Err("File path is empty".to_string());
    }

    for component in trimmed.split('/') {
        if component.is_empty() {
            return Err(format!("Invalid file path (empty segment): {path}"));
        }
        if component == "." || component == ".." {
            return Err(format!("Invalid file path (path traversal): {path}"));
        }
    }

    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_double_dots_inside_filename() {
        assert_eq!(
            normalize_manifest_file_path("textures/foo..bar.dds").unwrap(),
            "textures/foo..bar.dds"
        );
    }

    #[test]
    fn rejects_parent_directory_segments() {
        assert!(normalize_manifest_file_path("../secret.txt").is_err());
        assert!(normalize_manifest_file_path("mods/../secret.txt").is_err());
    }

    #[test]
    fn normalizes_backslashes() {
        assert_eq!(
            normalize_manifest_file_path("textures\\a.dds").unwrap(),
            "textures/a.dds"
        );
    }
}
