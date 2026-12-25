use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::instance_data::{
    manifest_path, package_abs_path, replace_file, LerevarManifest, ManifestFileEntry,
};
use crate::sync_client::part_file::{kept_bytes, part_path};
use crate::sync_client::types::InstanceSyncStatus;

const SYNC_STATE_FILE: &str = "sync-state.json";
/// The whole list is written each time, and it can be tens of thousands of files long.
/// A file that finished since the last time is only hashed again.
const SAVE_INTERVAL: Duration = Duration::from_secs(5);

fn sync_state_path(data_dir: &Path) -> PathBuf {
    manifest_path(data_dir)
        .parent()
        .map(|dir| dir.join(SYNC_STATE_FILE))
        .unwrap_or_else(|| data_dir.join(SYNC_STATE_FILE))
}

fn file_key(package_id: &str, relative_path: &str) -> String {
    format!("{package_id}\x1f{relative_path}")
}

// `pub`, not `pub(crate)`: `sync_client` is now a genuinely public core module (the app
// crate depends on it across a crate boundary), so `load_sync_state`/`sync_is_complete`
// being `pub fn` requires their `SyncStateFile` parameter/return type to be at least as
// visible — `pub(crate)` here would trip `private_interfaces` for real (it didn't before
// the mid-layer split because the app crate's `sync_client` module itself was private,
// capping everything inside at crate-internal reachability regardless of this annotation).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStateFile {
    pub manifest_generated_at: String,
    pub completed: HashMap<String, String>,
    /// What each of those files looked like when it was hashed. One without a record,
    /// which is how an older version left them all, is hashed once more.
    #[serde(default)]
    looks: HashMap<String, FileLook>,
    /// Those that were downloaded since the last sync that came to its end. A file is not
    /// written through to the disk when it is in place, which takes minutes with tens of
    /// thousands of them. If the power goes, one can have its size and its time and zeros
    /// in it. So the next sync hashes these, unless this one ended with the app alive.
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    unsettled: HashSet<String>,
}

/// The size of a file and when it was last written to: what tells a file that somebody
/// changed from one that is as it was, without reading it. Whoever changes a file, keeps
/// its size and sets its time back is not noticed before a forced sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileLook {
    size: u64,
    /// Nanoseconds since 1970, or 0 where the disk keeps no such time.
    modified: u64,
}

impl FileLook {
    /// `None` if there is no file.
    pub fn at(path: &Path) -> Option<Self> {
        let about = std::fs::metadata(path)
            .ok()
            .filter(|about| about.is_file())?;
        let modified = about.modified().ok();
        let since = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Some(Self {
            size: about.len(),
            modified: since.map_or(0, |since| since.as_nanos() as u64),
        })
    }
}

impl SyncStateFile {
    fn new(manifest: &LerevarManifest) -> Self {
        Self {
            manifest_generated_at: manifest.generated_at.clone(),
            completed: HashMap::new(),
            looks: HashMap::new(),
            unsettled: HashSet::new(),
        }
    }

    /// Notes that the file with this look has the checksum of `entry`.
    pub(crate) fn note(&mut self, package_id: &str, entry: &ManifestFileEntry, look: FileLook) {
        let key = file_key(package_id, &entry.path);
        self.unsettled.remove(&key);
        self.completed.insert(key.clone(), entry.checksum.clone());
        self.looks.insert(key, look);
    }

    /// What a new sync may count on.
    fn without_unsettled(mut self) -> Self {
        for key in std::mem::take(&mut self.unsettled) {
            self.completed.remove(&key);
            self.looks.remove(&key);
        }
        self
    }

    /// What still holds for `manifest`: the files it lists with the checksum they had,
    /// that look on the disk as they did then.
    fn still_true(&self, data_dir: &Path, manifest: &LerevarManifest) -> Self {
        let files: Vec<_> = manifest
            .packages
            .iter()
            .flat_map(|package| package.files.iter().map(move |entry| (package, entry)))
            .collect();
        let same: Vec<_> = files
            .into_par_iter()
            .filter(|(package, entry)| self.is_verified(&package.id, entry))
            .filter_map(|(package, entry)| {
                let look = *self.looks.get(&file_key(&package.id, &entry.path))?;
                let folder = package_abs_path(data_dir, &package.relative_dir);
                (FileLook::at(&folder.join(&entry.path)) == Some(look))
                    .then_some((package, entry, look))
            })
            .collect();
        let mut state = Self::new(manifest);
        for (package, entry, look) in same {
            state.note(&package.id, entry, look);
        }
        let unsettled = self.unsettled.iter();
        state.unsettled = unsettled
            .filter(|key| state.completed.contains_key(*key))
            .cloned()
            .collect();
        state
    }

    fn matches_manifest(&self, manifest: &LerevarManifest) -> bool {
        self.manifest_generated_at == manifest.generated_at
    }

    fn is_verified(&self, package_id: &str, entry: &ManifestFileEntry) -> bool {
        is_verified_in(&self.completed, package_id, entry)
    }
}

pub fn is_verified_in(
    completed: &HashMap<String, String>,
    package_id: &str,
    entry: &ManifestFileEntry,
) -> bool {
    completed
        .get(&file_key(package_id, &entry.path))
        .is_some_and(|checksum| checksum == &entry.checksum)
}

pub fn count_verified_in_manifest(
    manifest: &LerevarManifest,
    completed: &HashMap<String, String>,
) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    for package in &manifest.packages {
        for file in &package.files {
            if is_verified_in(completed, &package.id, file) {
                bytes = bytes.saturating_add(file.size);
                files += 1;
            }
        }
    }
    (bytes, files)
}

/// Which files of `manifest` are on the disk and need not be hashed again. A file that was
/// changed or removed since it was hashed is not among them (see [`FileLook`]), and one
/// that a new manifest lists as before is. Nor is one that a sync downloaded which was cut
/// off with the app.
pub fn load_sync_state(
    data_dir: &Path,
    manifest: &LerevarManifest,
) -> Result<SyncStateFile, String> {
    let state = read_sync_state(data_dir, manifest)?;
    Ok(state.without_unsettled().still_true(data_dir, manifest))
}

fn read_sync_state(data_dir: &Path, manifest: &LerevarManifest) -> Result<SyncStateFile, String> {
    let path = sync_state_path(data_dir);
    if !path.is_file() {
        return Ok(SyncStateFile::new(manifest));
    }

    let contents =
        std::fs::read_to_string(&path).map_err(|e| format!("Failed to read sync state: {e}"))?;
    // It only saves work, so one that cannot be read must not end every sync.
    Ok(serde_json::from_str(&contents).unwrap_or_else(|error| {
        log::warn!("Every file is checked again: invalid sync-state.json: {error}");
        SyncStateFile::new(manifest)
    }))
}

pub(crate) fn save_sync_state_file(data_dir: &Path, state: &SyncStateFile) -> Result<(), String> {
    let path = sync_state_path(data_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string(state).map_err(|e| e.to_string())?;
    replace_file(&path, json.as_bytes()).map_err(|e| format!("Failed to write sync state: {e}"))
}

pub fn clear_sync_state(data_dir: &Path) -> Result<(), String> {
    let path = sync_state_path(data_dir);
    if path.is_file() {
        std::fs::remove_file(&path).map_err(|e| format!("Failed to clear sync state: {e}"))?;
    }
    Ok(())
}

pub fn sync_is_complete(state: &SyncStateFile, manifest: &LerevarManifest) -> bool {
    if !state.matches_manifest(manifest) {
        return false;
    }

    for package in &manifest.packages {
        for file in &package.files {
            if !state.is_verified(&package.id, file) {
                return false;
            }
        }
    }

    true
}

pub struct SharedSyncState {
    data_dir: PathBuf,
    inner: Mutex<SyncStateFile>,
    dirty: Mutex<bool>,
    last_save: Mutex<Instant>,
}

impl SharedSyncState {
    pub fn load(data_dir: &Path, manifest: &LerevarManifest) -> Result<Arc<Self>, String> {
        let state = load_sync_state(data_dir, manifest)?;
        Ok(Arc::new(Self {
            data_dir: data_dir.to_path_buf(),
            inner: Mutex::new(state),
            dirty: Mutex::new(false),
            last_save: Mutex::new(Instant::now()),
        }))
    }

    pub fn is_verified(&self, package_id: &str, entry: &ManifestFileEntry) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        guard.is_verified(package_id, entry)
    }

    pub fn completed_snapshot(&self) -> HashMap<String, String> {
        self.inner
            .lock()
            .map(|guard| guard.completed.clone())
            .unwrap_or_default()
    }

    /// For a file that was just downloaded. It counts for the next sync once this one is
    /// at its end ([`Self::settle`]).
    pub fn mark_downloaded(
        &self,
        package_id: &str,
        entry: &ManifestFileEntry,
        look: FileLook,
    ) -> Result<(), String> {
        self.note(|state| {
            state.note(package_id, entry, look);
            state.unsettled.insert(file_key(package_id, &entry.path));
        })?;
        let mut last_save = self
            .last_save
            .lock()
            .map_err(|_| "Sync state lock poisoned".to_string())?;
        if last_save.elapsed() < SAVE_INTERVAL {
            return Ok(());
        }
        *last_save = Instant::now();
        drop(last_save);
        self.flush()
    }

    pub fn mark_verified_batch(
        &self,
        items: &[(String, ManifestFileEntry, FileLook)],
    ) -> Result<(), String> {
        if items.is_empty() {
            return Ok(());
        }
        self.note(|state| {
            for (package_id, entry, look) in items {
                state.note(package_id, entry, *look);
            }
        })?;
        self.flush()
    }

    fn note(&self, change: impl FnOnce(&mut SyncStateFile)) -> Result<(), String> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| "Sync state lock poisoned".to_string())?;
        change(&mut guard);
        drop(guard);
        if let Ok(mut dirty) = self.dirty.lock() {
            *dirty = true;
        }
        Ok(())
    }

    /// The sync has come to its end, whether it finished, failed or was cancelled.
    pub fn settle(&self) -> Result<(), String> {
        self.note(|state| state.unsettled.clear())?;
        self.flush()
    }

    pub fn flush(&self) -> Result<(), String> {
        let should_save = self.dirty.lock().map(|mut dirty| {
            if *dirty {
                *dirty = false;
                true
            } else {
                false
            }
        });

        if should_save.ok() == Some(true) {
            let guard = self
                .inner
                .lock()
                .map_err(|_| "Sync state lock poisoned".to_string())?;
            save_sync_state_file(&self.data_dir, &guard)?;
        }

        Ok(())
    }
}

pub fn hash_file_checksum(path: &Path) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 65536];

    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    Ok(format!("sha256:{}", hex_encode(hasher.finalize())))
}

fn hex_encode(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct AdoptCandidate {
    package_id: String,
    entry: ManifestFileEntry,
    path: PathBuf,
}

/// Progress: `(bytes_verified, bytes_total, files_verified, files_total, current_file)`.
pub type AdoptProgressFn = Box<dyn Fn(u64, u64, u64, u64, Option<&str>) + Send + Sync>;

/// Files on disk from an older sync that are not yet in sync-state. Once `cancel` is set no
/// further file is read. Those that were checked by then count.
pub fn adopt_existing_files_into_state(
    data_dir: &Path,
    manifest: &LerevarManifest,
    state: &SharedSyncState,
    package_abs: fn(&Path, &str) -> PathBuf,
    cancel: &AtomicBool,
    progress: Option<AdoptProgressFn>,
) -> Result<u64, String> {
    let completed = state.completed_snapshot();
    let (bytes_already_verified, files_already_verified) =
        count_verified_in_manifest(manifest, &completed);
    let bytes_total = manifest.total_download_bytes.max(1);
    let files_total = manifest
        .packages
        .iter()
        .map(|package| package.files.len() as u64)
        .sum();

    if let Some(ref emit) = progress {
        emit(
            bytes_already_verified,
            bytes_total,
            files_already_verified,
            files_total,
            None,
        );
    }

    let mut candidates = Vec::new();
    for package in &manifest.packages {
        let package_dir = package_abs(data_dir, &package.relative_dir);
        for entry in &package.files {
            if is_verified_in(&completed, &package.id, entry) {
                continue;
            }

            let dest = package_dir.join(&entry.path);
            let Ok(metadata) = std::fs::metadata(&dest) else {
                continue;
            };
            if !metadata.is_file() || metadata.len() != entry.size {
                continue;
            }

            candidates.push(AdoptCandidate {
                package_id: package.id.clone(),
                entry: entry.clone(),
                path: dest,
            });
        }
    }

    if candidates.is_empty() {
        return Ok(bytes_already_verified);
    }

    let bytes_newly_verified = Arc::new(AtomicU64::new(0));
    let files_newly_verified = Arc::new(AtomicU64::new(0));
    let candidates_total = candidates.len() as u64;
    let progress_counter = Arc::new(AtomicU64::new(0));

    let adopted_items: Vec<(String, ManifestFileEntry, FileLook)> = candidates
        .par_iter()
        .filter(|_| !cancel.load(Ordering::Relaxed))
        .map(|candidate| {
            // Before it is read: whoever changes it meanwhile is noticed next time.
            let look = FileLook::at(&candidate.path);
            let checksum = hash_file_checksum(&candidate.path)?;
            let processed = progress_counter.fetch_add(1, Ordering::Relaxed) + 1;

            let adopted = if checksum == candidate.entry.checksum {
                bytes_newly_verified.fetch_add(candidate.entry.size, Ordering::Relaxed);
                files_newly_verified.fetch_add(1, Ordering::Relaxed);
                look.map(|look| (candidate.package_id.clone(), candidate.entry.clone(), look))
            } else {
                None
            };

            if let Some(ref emit) = progress {
                if processed == candidates_total || processed % 32 == 0 {
                    let bytes_verified =
                        bytes_already_verified + bytes_newly_verified.load(Ordering::Relaxed);
                    let files_verified =
                        files_already_verified + files_newly_verified.load(Ordering::Relaxed);
                    emit(
                        bytes_verified,
                        bytes_total,
                        files_verified,
                        files_total,
                        Some(candidate.entry.path.as_str()),
                    );
                }
            }

            Ok::<Option<(String, ManifestFileEntry, FileLook)>, String>(adopted)
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect();

    state.mark_verified_batch(&adopted_items)?;

    let bytes_verified = bytes_already_verified + bytes_newly_verified.load(Ordering::Relaxed);
    let files_verified = files_already_verified + files_newly_verified.load(Ordering::Relaxed);
    if let Some(ref emit) = progress {
        emit(
            bytes_verified,
            bytes_total,
            files_verified,
            files_total,
            None,
        );
    }

    Ok(bytes_verified)
}

pub fn instance_sync_status_absent() -> InstanceSyncStatus {
    InstanceSyncStatus {
        has_manifest: false,
        can_resume: false,
        is_complete: false,
        bytes_verified: 0,
        bytes_total: 0,
        files_verified: 0,
        files_total: 0,
        percent_complete: 0,
    }
}

pub fn instance_sync_status(
    data_dir: &Path,
    manifest: &LerevarManifest,
) -> Result<InstanceSyncStatus, String> {
    // Also what the next sync hashes first: it is there, and seldom has to come again.
    let state = read_sync_state(data_dir, manifest)?.still_true(data_dir, manifest);
    let mut files_verified = 0u32;
    let mut bytes_verified = 0u64;
    let mut files_total = 0u32;
    let mut bytes_total = 0u64;

    for package in &manifest.packages {
        for file in &package.files {
            files_total += 1;
            bytes_total = bytes_total.saturating_add(file.size);
            if state.is_verified(&package.id, file) {
                files_verified += 1;
                bytes_verified = bytes_verified.saturating_add(file.size);
            } else {
                let folder = package_abs_path(data_dir, &package.relative_dir);
                let part = part_path(&folder.join(&file.path), &file.checksum);
                bytes_verified = bytes_verified.saturating_add(kept_bytes(&part, file.size));
            }
        }
    }

    let is_complete = state.unsettled.is_empty() && sync_is_complete(&state, manifest);
    let percent_complete = if bytes_total > 0 {
        ((bytes_verified.min(bytes_total) * 100) / bytes_total).min(100) as u8
    } else {
        0
    };
    let can_resume = !is_complete && bytes_verified > 0;

    Ok(InstanceSyncStatus {
        has_manifest: true,
        can_resume,
        is_complete,
        bytes_verified,
        bytes_total,
        files_verified,
        files_total,
        percent_complete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_key_is_stable() {
        assert_eq!(file_key("pkg", "textures/a.dds"), "pkg\x1ftextures/a.dds");
    }

    #[test]
    fn a_cancelled_sync_reads_no_further_file() {
        let dir = std::env::temp_dir().join(format!("lerevar-adopt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("Mod")).unwrap();
        std::fs::write(dir.join("Mod/a.esp"), "a").unwrap();
        let checksum = hash_file_checksum(&dir.join("Mod/a.esp")).unwrap();
        let manifest: LerevarManifest = serde_json::from_value(serde_json::json!({
            "version": 1, "instanceId": "x", "instanceName": "x", "generatedAt": "now",
            "packages": [{
                "id": "x", "name": "x", "kind": "mod", "relativeDir": "Mod", "priority": 1,
                "treeChecksum": "x", "totalSizeBytes": 1, "fileCount": 1,
                "files": [{"path": "a.esp", "size": 1, "checksum": checksum}],
            }],
            "resolved": {"encoding": "win1252", "dataPaths": [], "content": []},
            "totalDownloadBytes": 1,
        }))
        .unwrap();
        let state = SharedSyncState::load(&dir, &manifest).unwrap();
        let adopt = |cancelled| {
            let cancel = AtomicBool::new(cancelled);
            let package = crate::instance_data::package_abs_path;
            adopt_existing_files_into_state(&dir, &manifest, &state, package, &cancel, None)
        };
        let (cancelled, not) = (adopt(true), adopt(false));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((cancelled, not), (Ok(0), Ok(1)));
    }
}
