//! Names that differ only in upper and lower case.
//!
//! On Linux `Meshes/a.nif` and `meshes/a.nif` are two files. Windows and the game know
//! only one of them, and which one the game takes is chance. So a package has one: the
//! host lists the first, and the client drops the others from an older host's list.

use std::collections::HashSet;

use super::types::LerevarManifest;

/// `name` as Windows compares it, letter by letter: `ß` is not `SS`.
pub(super) fn ignoring_case(name: &str) -> String {
    let upper = |letter: char| {
        let mut upper = letter.to_uppercase();
        match (upper.next(), upper.next()) {
            (Some(one), None) => one,
            _ => letter,
        }
    };
    name.chars().map(upper).collect()
}

/// Splits `files` into the first of each path and those that only spell one of them
/// otherwise.
pub(super) fn first_spellings<T>(files: Vec<T>, path: impl Fn(&T) -> &str) -> (Vec<T>, Vec<T>) {
    let mut seen = HashSet::with_capacity(files.len());
    files
        .into_iter()
        .partition(|file| seen.insert(ignoring_case(path(file))))
}

/// Removes from each package of a manifest the files that only spell another one's path
/// otherwise, keeping sizes and counts consistent.
pub fn strip_other_spellings(manifest: &mut LerevarManifest) {
    for package in &mut manifest.packages {
        let files = std::mem::take(&mut package.files);
        let (kept, dropped) = first_spellings(files, |file| &file.path);
        package.files = kept;
        if dropped.is_empty() {
            continue;
        }
        package.file_count = package.files.len() as u32;
        for file in dropped {
            log::warn!(
                "Package \"{}\" lists {} twice, in other upper and lower case. One is skipped",
                package.name,
                file.path
            );
            package.total_size_bytes = package.total_size_bytes.saturating_sub(file.size);
            manifest.total_download_bytes = manifest.total_download_bytes.saturating_sub(file.size);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_data::checksum::hash_package_directory;

    #[test]
    fn letters_are_compared_one_by_one() {
        assert_eq!(
            ignoring_case("Caf\u{e9}.ESP"),
            ignoring_case("CAF\u{c9}.esp")
        );
        assert_ne!(ignoring_case("stra\u{df}e"), ignoring_case("strasse"));
    }

    /// Whatever the disk under it: one that ignores case never has both.
    #[test]
    fn a_host_lists_a_path_in_one_spelling() {
        let dir = std::env::temp_dir().join(format!("lerevar-spelling-{}", uuid::Uuid::new_v4()));
        for folder in ["Meshes", "meshes"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        for file in ["Meshes/a.nif", "meshes/A.nif", "meshes/b.nif"] {
            std::fs::write(dir.join(file), file).unwrap();
        }
        let package = hash_package_directory(&dir, None);
        std::fs::remove_dir_all(&dir).unwrap();

        let package = package.unwrap();
        let paths = package.files.iter().map(|file| ignoring_case(&file.path));
        assert_eq!(paths.collect::<Vec<_>>(), ["MESHES/A.NIF", "MESHES/B.NIF"]);
        assert_eq!(package.total_size_bytes, 24);
    }

    /// From a host that lists whatever it has.
    #[test]
    fn a_player_takes_the_first_spelling_of_a_path() {
        let file = |path: &str| serde_json::json!({"path": path, "size": 10, "checksum": path});
        let mut manifest: LerevarManifest = serde_json::from_value(serde_json::json!({
            "version": 1, "instanceId": "x", "instanceName": "x", "generatedAt": "now",
            "packages": [{
                "id": "x", "name": "x", "kind": "mod", "relativeDir": "x", "priority": 1,
                "treeChecksum": "x", "totalSizeBytes": 30, "fileCount": 3,
                "files": [file("Meshes/a.nif"), file("meshes/A.nif"), file("meshes/b.nif")],
            }],
            "resolved": {"encoding": "win1252", "dataPaths": [], "content": []},
            "totalDownloadBytes": 30,
        }))
        .unwrap();
        strip_other_spellings(&mut manifest);

        let package = &manifest.packages[0];
        let paths: Vec<_> = package.files.iter().map(|file| &file.path).collect();
        assert_eq!(paths, ["Meshes/a.nif", "meshes/b.nif"]);
        assert_eq!((package.file_count, package.total_size_bytes), (2, 20));
        assert_eq!(manifest.total_download_bytes, 20);
    }
}
