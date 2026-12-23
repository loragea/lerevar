//! Files a server needs that the player already has from another one.
//!
//! Servers of the same group mostly run the same mods, and mods are large. A
//! file with the same checksum is therefore taken from the folder of another
//! server the player has joined, as a hard link: it is downloaded once and
//! takes up room once, while every server keeps a whole folder of its own. The
//! file system removes it with the last server that has it, so there is no
//! shared store to look after.
//!
//! Lerevar never writes into a file it has synced. It puts a new one in its
//! place (`download`), which leaves the other server's link as it was.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use crate::data::LerevarConfig;
use crate::instance_data::{
    load_manifest, manifest_path, package_abs_path, resolve_package_data_dir, LerevarManifest,
    ManifestFileEntry,
};
use crate::sync_paths::refuse_escaping_paths;

/// The data folders of every other server the player has joined. A server they
/// host is not among them: its files are the owner's, who may change them where
/// they are, and with them every link.
pub fn other_joined_servers(config: &LerevarConfig, instance_id: &str) -> Vec<PathBuf> {
    config
        .synced_instances
        .iter()
        .flatten()
        .filter(|instance| instance.id != instance_id)
        .map(resolve_package_data_dir)
        .collect()
}

/// Puts files from `other_servers` where `manifest` wants them in `data_dir`,
/// and returns how many.
///
/// Nothing is certain about them yet: a file may have been changed since it was
/// synced. The caller checks each against the manifest, as it does whatever it
/// finds in the folder, and downloads those that do not match.
pub fn take_from_other_servers(
    other_servers: &[PathBuf],
    data_dir: &Path,
    manifest: &LerevarManifest,
    cancel: &AtomicBool,
) -> usize {
    let missing: Vec<(PathBuf, &ManifestFileEntry)> = files_of(data_dir, manifest)
        .filter(|(path, entry)| !is_file_of_size(path, entry.size))
        .collect();
    if missing.is_empty() {
        return 0;
    }

    let wanted: HashSet<&str> = missing
        .iter()
        .map(|(_, entry)| entry.checksum.as_str())
        .collect();
    let mut found: HashMap<String, PathBuf> = HashMap::new();
    for other in other_servers {
        let Some(theirs) = synced_manifest(other) else {
            continue;
        };
        for (path, entry) in files_of(other, &theirs) {
            if wanted.contains(entry.checksum.as_str())
                && !found.contains_key(&entry.checksum)
                && is_file_of_size(&path, entry.size)
            {
                found.insert(entry.checksum.clone(), path);
            }
        }
    }

    missing
        .par_iter()
        .filter(|(wanted, entry)| {
            !cancel.load(Ordering::Relaxed)
                && found
                    .get(&entry.checksum)
                    .is_some_and(|have| link(have, wanted).is_ok())
        })
        .count()
}

fn files_of<'a>(
    data_dir: &'a Path,
    manifest: &'a LerevarManifest,
) -> impl Iterator<Item = (PathBuf, &'a ManifestFileEntry)> {
    manifest.packages.iter().flat_map(move |package| {
        let folder = package_abs_path(data_dir, &package.relative_dir);
        let files = package.files.iter();
        files.map(move |entry| (folder.join(&entry.path), entry))
    })
}

fn synced_manifest(data_dir: &Path) -> Option<LerevarManifest> {
    if !manifest_path(data_dir).is_file() {
        return None;
    }
    let read = load_manifest(data_dir);
    // Checked when it was fetched, but a file on disk may be older than that rule.
    read.and_then(|manifest| refuse_escaping_paths(&manifest).map(|()| manifest))
        .inspect_err(|error| log::warn!("Not sharing files of {}: {error}", data_dir.display()))
        .ok()
}

/// A file itself, not a link to one somewhere else.
fn is_file_of_size(path: &Path, size: u64) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|found| found.is_file() && found.len() == size)
}

/// Links `wanted` to the file at `have`. Another drive, or a file system
/// without hard links, gets a copy, which still saves the download.
fn link(have: &Path, wanted: &Path) -> std::io::Result<()> {
    if let Some(folder) = wanted.parent() {
        std::fs::create_dir_all(folder)?;
    }
    // An older version may be there. It goes first, since a copy would write
    // into it, and with it into every link to it.
    match std::fs::remove_file(wanted) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    std::fs::hard_link(have, wanted).or_else(|_| std::fs::copy(have, wanted).map(|_| ()))
}
