use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path};

use super::one_spelling::ignoring_case;
use super::scan::should_skip_package_dir;
use super::types::LerevarManifest;

/// Remove package directories and files on disk that are not listed in the manifest.
///
/// A disk that ignores upper and lower case keeps the spelling a name had first, which
/// need not be the manifest's. What the manifest lists is kept under either.
pub fn prune_local_against_manifest(
    data_dir: &Path,
    manifest: &LerevarManifest,
) -> Result<(), String> {
    if !data_dir.is_dir() {
        return Ok(());
    }

    let mut packages = Listed::default();
    for package in &manifest.packages {
        let folder = packages.name(Path::new(&package.relative_dir));
        for file in &package.files {
            folder.name(Path::new(&file.path)).is_file = true;
        }
    }

    let is_package = |name: &OsStr| {
        data_dir.join(name).is_dir() && !should_skip_package_dir(&name.to_string_lossy())
    };
    let on_disk = names_in(data_dir)?.into_iter();
    let on_disk = on_disk.filter(|name| is_package(name)).collect();
    for (name, found) in look_up(on_disk, &[&packages], |name| exists(data_dir, name)) {
        let path = data_dir.join(name);
        match found {
            Found::Listed(folders) => prune_folder(&path, &folders)?,
            Found::Unclear => {}
            Found::Leftover => std::fs::remove_dir_all(&path).map_err(|e| {
                format!("Failed to remove orphaned package {}: {e}", path.display())
            })?,
        }
    }
    Ok(())
}

/// What the manifest lists in one folder.
#[derive(Debug, Default, PartialEq)]
struct Listed {
    is_file: bool,
    below: HashMap<OsString, Listed>,
}

impl Listed {
    /// The entry for `path` below this one, by the platform's own rules, as when the
    /// file is written.
    fn name(&mut self, path: &Path) -> &mut Listed {
        path.components().fold(self, |folder, part| match part {
            Component::Normal(name) => folder.below.entry(name.into()).or_default(),
            _ => folder,
        })
    }
}

/// What an entry of a folder is to the manifest.
#[derive(Debug, PartialEq)]
enum Found<'a> {
    /// Listed, more than once where the disk makes one of several spellings.
    Listed(Vec<&'a Listed>),
    Leftover,
    /// It may be a listed one under a name that says nothing.
    Unclear,
}

/// Finds each name `on_disk` in `listed`, the manifest's entries for that folder.
///
/// `exists` says whether the folder has something under a name. When it does and the name
/// is none of those `on_disk`, the disk took it for one that is spelled otherwise. So the
/// disk itself decides whether case counts.
fn look_up<'a>(
    on_disk: Vec<OsString>,
    listed: &[&'a Listed],
    exists: impl Fn(&OsStr) -> bool,
) -> Vec<(OsString, Found<'a>)> {
    let mut exact: HashMap<&OsStr, Vec<&'a Listed>> = HashMap::new();
    for (name, entry) in listed.iter().flat_map(|folder| &folder.below) {
        exact.entry(name).or_default().push(entry);
    }

    let names: HashSet<&OsStr> = on_disk.iter().map(OsString::as_os_str).collect();
    let folded = |name: &&OsStr| ignoring_case(&name.to_string_lossy());
    let on_disk_ignoring_case: HashSet<String> = names.iter().map(folded).collect();
    let mut otherwise: HashMap<String, Vec<&'a Listed>> = HashMap::new();
    let mut unclear = false;
    for (name, entries) in &exact {
        if names.contains(name) || !exists(name) {
            continue;
        }
        let name = folded(name);
        unclear |= !on_disk_ignoring_case.contains(&name);
        otherwise.entry(name).or_default().extend(entries);
    }

    let find = |name: &OsStr| {
        let mut found = exact.get(name).cloned().unwrap_or_default();
        found.extend(otherwise.get(&folded(&name)).into_iter().flatten());
        match found.is_empty() {
            false => Found::Listed(found),
            true if unclear => Found::Unclear,
            true => Found::Leftover,
        }
    };
    let found: Vec<_> = on_disk.iter().map(|name| find(name)).collect();
    on_disk.into_iter().zip(found).collect()
}

fn exists(folder: &Path, name: &OsStr) -> bool {
    folder.join(name).symlink_metadata().is_ok()
}

fn names_in(folder: &Path) -> Result<Vec<OsString>, String> {
    std::fs::read_dir(folder)
        .and_then(|entries| entries.map(|entry| Ok(entry?.file_name())).collect())
        .map_err(|e| format!("Failed to read {}: {e}", folder.display()))
}

fn prune_folder(folder: &Path, listed: &[&Listed]) -> Result<(), String> {
    for (name, found) in look_up(names_in(folder)?, listed, |name| exists(folder, name)) {
        let path = folder.join(name);
        let entries = match found {
            Found::Listed(entries) => entries,
            Found::Leftover => Vec::new(),
            Found::Unclear => continue,
        };

        if path.is_dir() {
            prune_folder(&path, &entries)?;
            // Goes only if nothing is left in it.
            let _ = std::fs::remove_dir(&path);
        } else if path.is_file() && !entries.iter().any(|entry| entry.is_file) {
            std::fs::remove_file(&path)
                .map_err(|e| format!("Failed to remove stale file {}: {e}", path.display()))?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_data::paths::ensure_instance_data_layout;
    use crate::instance_data::types::{
        LerevarManifest, ManifestFileEntry, ManifestPackage, PackageKind, ResolvedOpenMwConfig,
        MANIFEST_VERSION,
    };
    use crate::instance_settings::InstanceSettings;

    /// The files below `Mod`.
    fn manifest(paths: &[&str]) -> LerevarManifest {
        LerevarManifest {
            version: MANIFEST_VERSION,
            instance_id: "test".into(),
            instance_name: "Test".into(),
            generated_at: "now".into(),
            base_game_data: None,
            packages: vec![ManifestPackage {
                id: "pkg-1".into(),
                name: "Mod".into(),
                kind: PackageKind::Replacer,
                relative_dir: "Mod".into(),
                priority: 10,
                tree_checksum: "abc".into(),
                total_size_bytes: 4,
                file_count: paths.len() as u32,
                files: paths
                    .iter()
                    .map(|path| ManifestFileEntry {
                        path: (*path).into(),
                        size: 4,
                        checksum: "deadbeef".into(),
                    })
                    .collect(),
                plugins: vec![],
            }],
            resolved: ResolvedOpenMwConfig {
                encoding: "win1252".into(),
                data_paths: vec![],
                content: vec![],
                archives: vec![],
            },
            total_download_bytes: 4,
            tes3mp_server_port: 25565,
            tes3mp_server_password: String::new(),
            required_data_files: vec![],
            instance_settings: InstanceSettings::default(),
        }
    }

    struct Folder(std::path::PathBuf);

    impl Folder {
        fn new() -> Self {
            let name = format!("lerevar-prune-{}", uuid::Uuid::new_v4());
            let folder = Self(std::env::temp_dir().join(name));
            ensure_instance_data_layout(&folder.0).unwrap();
            folder
        }

        fn write(&self, path: &str) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "text").unwrap();
        }

        fn has(&self, path: &str) -> bool {
            self.0.join(path).exists()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn prune_removes_orphan_packages_and_stale_files() {
        let folder = Folder::new();
        let kept = ["Mod/keep.txt", "Mod/deep/keep.txt", ".lerevar/own.json"];
        let gone = ["Mod/stale.txt", "Mod/deep/stale.txt", "Mod/old/stale.txt"];
        for path in kept.iter().chain(&gone).chain(&["Old Mod/gone.txt"]) {
            folder.write(path);
        }

        prune_local_against_manifest(&folder.0, &manifest(&["keep.txt", "deep/keep.txt"])).unwrap();

        assert!(kept.iter().all(|path| folder.has(path)));
        assert!(!gone.iter().any(|path| folder.has(path)));
        assert!(!folder.has("Mod/old"));
        assert!(!folder.has("Old Mod"));
    }

    /// The disk under this test decides which half of it counts: Windows still has the
    /// old spelling of all of them, and Linux has old and new side by side.
    #[test]
    fn what_was_written_under_another_spelling_is_kept() {
        let folder = Folder::new();
        for old in ["mod/Meshes/A.nif", "mod/Meshes/stale.nif", "mod/B.ESP"] {
            folder.write(old);
        }
        let new = ["meshes/a.nif", "MESHES/c.nif", "b.esp"];
        for path in new {
            folder.write(&format!("Mod/{path}"));
        }

        prune_local_against_manifest(&folder.0, &manifest(&new)).unwrap();

        for path in new {
            assert!(folder.has(&format!("Mod/{path}")), "{path}");
        }
        assert!(!folder.has("Mod/meshes/stale.nif"));
        let names = names_in(&folder.0).unwrap();
        let mods = names.iter().filter(|name| *name != ".lerevar");
        assert_eq!(mods.count(), 1, "{names:?}");
    }

    /// As on a disk that ignores case, whatever this one does.
    #[test]
    fn the_disk_says_whether_two_spellings_are_one() {
        let mut listed = Listed::default();
        listed.name(Path::new("meshes/a.nif")).is_file = true;
        listed.name(Path::new("Meshes/b.nif")).is_file = true;
        let on_disk = || vec![OsString::from("MESHES"), OsString::from("other")];
        let both = |found: &Found| matches!(found, Found::Listed(folders) if folders.len() == 2);

        let found = look_up(on_disk(), &[&listed], |_| true);
        assert!(both(&found[0].1), "{found:?}");
        assert_eq!(found[1].1, Found::Leftover);

        let found = look_up(on_disk(), &[&listed], |_| false);
        assert_eq!(found[0].1, Found::Leftover);
    }

    /// Some disks also write an accent otherwise, or have a short name for a long one.
    #[test]
    fn nothing_is_a_leftover_while_a_listed_name_is_unaccounted_for() {
        let mut listed = Listed::default();
        listed.name(Path::new("Caf\u{e9}.esp")).is_file = true;
        let on_disk = vec![OsString::from("Cafe\u{301}.esp")];
        let found = look_up(on_disk, &[&listed], |_| true);
        assert_eq!(found[0].1, Found::Unclear);
    }
}
