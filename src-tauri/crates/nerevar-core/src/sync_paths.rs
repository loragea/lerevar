//! Shared path normalization and safety checks for the paths a manifest names.

use std::ffi::OsStr;
use std::path::{Component, Path};

use crate::instance_data::{
    nerevar_dir, package_abs_path, should_skip_package_dir, NerevarManifest,
};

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
        if count_plain_names(folder) != Some(1) || should_skip_package_dir(folder) {
            return Err(refusal(&package.name, folder));
        }
        for file in &package.files {
            if count_plain_names(&file.path).is_none() {
                return Err(refusal(&package.name, &file.path));
            }
        }
    }
    Ok(())
}

/// Refuse a manifest with a package that is, on this disk, the data folder itself or
/// Nerevar's own folder in it.
///
/// [`refuse_escaping_paths`] judges names, and one folder can have several: Windows also
/// finds `.nerevar` as `NEREVA~1`, and the data folder as `. `. So the folders are
/// compared where they really are. A package folder the player has linked to another
/// disk passes, since that is their own choice of where it lives.
pub fn refuse_nerevars_own_folders(
    manifest: &NerevarManifest,
    data_dir: &Path,
) -> Result<(), String> {
    let own: Vec<_> = [data_dir.to_path_buf(), nerevar_dir(data_dir)]
        .iter()
        .filter_map(|folder| folder.canonicalize().ok())
        .collect();
    for package in &manifest.packages {
        let folder = package_abs_path(data_dir, &package.relative_dir);
        if folder.canonicalize().is_ok_and(|real| own.contains(&real)) {
            return Err(refusal(&package.name, &package.relative_dir));
        }
    }
    Ok(())
}

/// How many file or folder names `path` is made of, or `None` if any part of it is
/// something else: a root, a drive, `.` or `..`. The platform's own rules decide, so a
/// backslash is a separator on Windows and part of a name elsewhere.
fn count_plain_names(path: &str) -> Option<usize> {
    let mut names = 0;
    for component in Path::new(path).components() {
        match component {
            Component::Normal(name) if !is_only_dots_on_windows(name) => names += 1,
            _ => return None,
        }
    }
    (names > 0).then_some(names)
}

/// Windows drops dots and spaces from the end of a path, which leaves nothing of a name
/// made of them alone, and turns the path into that of the folder above.
fn is_only_dots_on_windows(name: &OsStr) -> bool {
    cfg!(windows) && name.to_string_lossy().trim_matches(['.', ' ']).is_empty()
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
