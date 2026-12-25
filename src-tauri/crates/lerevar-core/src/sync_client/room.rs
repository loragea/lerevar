//! Whether what is still to be downloaded fits on the disk.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::disk_space::{disk_of, free_bytes, Disk};

/// Files take up whole blocks on the disk. Each is counted with one more, for its name
/// and for the record of what was checked.
const BLOCK: u64 = 4096;

/// A file that is to be downloaded.
pub(super) struct Wanted {
    /// The mod folder it goes to, which exists. The player may keep it on another disk.
    pub folder: PathBuf,
    /// How much of it is still missing.
    pub missing: u64,
    /// The size of the file that it takes the place of.
    pub replaces: u64,
}

/// Refuses in one sentence if a disk has too little room. `at_once` is how many files
/// are downloaded at the same time.
pub(super) fn refuse_without_room(
    files: impl Iterator<Item = Wanted>,
    at_once: usize,
) -> Result<(), String> {
    let mut disks: HashMap<Disk, (PathBuf, Vec<Wanted>)> = HashMap::new();
    let mut known: HashMap<PathBuf, Option<Disk>> = HashMap::new();
    for file in files {
        let disk = known
            .entry(file.folder.clone())
            .or_insert_with(|| disk_of(&file.folder).ok());
        if let Some(disk) = disk {
            let on_disk = disks.entry(disk.clone());
            let (_, files) = on_disk.or_insert_with(|| (file.folder.clone(), Vec::new()));
            files.push(file);
        }
    }
    for (folder, files) in disks.into_values() {
        // A disk that does not say how full it is may well have the room.
        let Ok(free) = free_bytes(&folder) else {
            continue;
        };
        let needed = room_needed(&files, at_once);
        if needed > free {
            return Err(format!(
                "There is not enough room on the disk of {}: {} is needed and {} is free.",
                folder.display(),
                in_words(needed, f64::ceil),
                in_words(free, f64::floor)
            ));
        }
    }
    Ok(())
}

/// The most that `files` take up at any moment. One that takes the place of another needs
/// room beside it until it is whole, and only `at_once` are under way together. That the
/// old file may be another server's too, and then frees nothing, is not looked into.
fn room_needed(files: &[Wanted], at_once: usize) -> u64 {
    let blocks = |bytes: u64| bytes.div_ceil(BLOCK).saturating_mul(BLOCK);
    let mut for_good = 0u64;
    let mut for_a_while = Vec::with_capacity(files.len());
    for file in files {
        let missing = blocks(file.missing).saturating_add(BLOCK);
        let more = missing.saturating_sub(blocks(file.replaces));
        for_good = for_good.saturating_add(more);
        for_a_while.push(missing - more);
    }
    for_a_while.sort_unstable_by(|a, b| b.cmp(a));
    let beside = for_a_while.iter().take(at_once);
    beside.fold(for_good, |sum, bytes| sum.saturating_add(*bytes))
}

/// With one decimal, rounded so that what is too little never reads like enough.
fn in_words(bytes: u64, round: fn(f64) -> f64) -> String {
    let (unit, name) = match bytes {
        0..0x4000_0000 => (1u64 << 20, "MB"),
        _ => (1 << 30, "GB"),
    };
    let tenths = round(bytes as f64 / unit as f64 * 10.0);
    format!("{:.1} {name}", tenths / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(missing: u64, replaces: u64) -> Wanted {
        Wanted {
            folder: std::env::temp_dir(),
            missing,
            replaces,
        }
    }

    #[test]
    fn a_new_file_needs_its_size_and_one_that_replaces_another_only_for_a_while() {
        const MB: u64 = 1 << 20;
        let needed = |files: &[(u64, u64)]| {
            let files: Vec<_> = files.iter().map(|(new, old)| wanted(*new, *old)).collect();
            room_needed(&files, 2)
        };
        assert_eq!(needed(&[]), 0);
        assert_eq!(needed(&[(1, 0), (MB, 0)]), 2 * BLOCK + MB + BLOCK);
        // Two at a time stand beside the files they replace, and each is as large as it.
        let same = needed(&[(MB, MB), (MB, MB), (MB, MB), (MB, MB)]);
        assert_eq!(same, 2 * MB + 4 * BLOCK);
        assert_eq!(needed(&[(3 * MB, MB)]), 3 * MB + BLOCK);
        // A host can claim any size.
        assert_eq!(needed(&[(u64::MAX, 0), (u64::MAX, 0)]), u64::MAX);
    }

    #[test]
    fn too_little_room_is_refused_in_one_sentence() {
        assert_eq!(refuse_without_room([wanted(1, 0)].into_iter(), 16), Ok(()));
        let error = refuse_without_room([wanted(1 << 60, 0)].into_iter(), 16).unwrap_err();
        assert!(error.contains("1073741824.1 GB is needed"), "{error}");
        assert!(error.contains(" is free."), "{error}");
    }

    #[test]
    fn what_is_too_little_never_reads_like_enough() {
        let most = (5 << 30) + 1;
        assert_eq!(in_words(most, f64::ceil), "5.1 GB");
        assert_eq!(in_words(most, f64::floor), "5.0 GB");
        assert_eq!(in_words(300 << 20, f64::floor), "300.0 MB");
    }
}
