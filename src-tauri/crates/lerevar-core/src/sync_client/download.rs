use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Client;
use tokio::task::JoinSet;

use crate::instance_data::{package_abs_path, LerevarManifest, ManifestFileEntry};
use crate::reporter::EventSink;
use crate::sync_paths::normalize_manifest_file_path;

use super::host_address::base_url;
use super::one_file::{download_one_file, PAUSES};
use super::part_file::{kept_bytes, may_be_taken_for_a_part, part_path, remove_other_parts};
use super::progress::emit_sync_progress;
use super::room::{refuse_without_room, Wanted};
use super::sync_state::{
    adopt_existing_files_into_state, clear_sync_state, count_verified_in_manifest, is_verified_in,
    SharedSyncState,
};
use super::types::SyncPhase;

const MAX_CONCURRENT_DOWNLOADS: usize = 16;
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(250);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// A connection that carries nothing for so long is broken, though nobody said so.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(60);
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(100);
pub(super) const CANCELLED: &str = "Sync cancelled";

fn sync_download_client() -> Result<Client, String> {
    Client::builder()
        .pool_max_idle_per_host(MAX_CONCURRENT_DOWNLOADS)
        .tcp_nodelay(true)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(SILENCE_TIMEOUT)
        .build()
        .map_err(|e| format!("Failed to create download client: {e}"))
}

pub enum DownloadOutcome {
    /// `bytes_done` is every manifest byte now on disk — files that were
    /// already verified and kept parts of files included — which is what the
    /// Downloading-phase events count against `manifest.total_download_bytes`.
    /// `bytes_transferred` is only what this run pulled over the network.
    Complete {
        bytes_done: u64,
        bytes_transferred: u64,
    },
    Cancelled {
        bytes_done: u64,
        bytes_total: u64,
    },
}

struct ProgressThrottler {
    last_emit: Mutex<Instant>,
}

impl ProgressThrottler {
    fn new() -> Self {
        Self {
            last_emit: Mutex::new(Instant::now() - PROGRESS_EMIT_INTERVAL),
        }
    }

    fn should_emit(&self) -> bool {
        let Ok(mut last_emit) = self.last_emit.lock() else {
            return true;
        };
        if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
            *last_emit = Instant::now();
            true
        } else {
            false
        }
    }
}

fn maybe_emit_progress(
    throttler: &ProgressThrottler,
    sink: &dyn EventSink,
    instance_id: &str,
    phase: SyncPhase,
    message: impl Into<String>,
    bytes_done: u64,
    bytes_total: u64,
    files_done: u64,
    files_total: u64,
    current_file: Option<String>,
    force: bool,
) {
    if force || throttler.should_emit() {
        emit_sync_progress(
            sink,
            instance_id,
            phase,
            message,
            bytes_done,
            bytes_total,
            files_done,
            files_total,
            current_file,
        );
    }
}

pub(super) struct DownloadJob {
    pub(super) package_id: String,
    /// The mod folder it goes to.
    folder: PathBuf,
    pub(super) file_entry: ManifestFileEntry,
    pub(super) dest: PathBuf,
    pub(super) url: String,
    /// How much of it an earlier run left.
    pub(super) kept: u64,
}

struct JobQueue {
    jobs: Vec<DownloadJob>,
    next: AtomicUsize,
}

impl JobQueue {
    fn new(jobs: Vec<DownloadJob>) -> Self {
        Self {
            jobs,
            next: AtomicUsize::new(0),
        }
    }

    fn pop(&self) -> Option<&DownloadJob> {
        let index = self.next.fetch_add(1, Ordering::Relaxed);
        self.jobs.get(index)
    }
}

fn manifest_file_count(manifest: &LerevarManifest) -> u64 {
    manifest
        .packages
        .iter()
        .map(|package| package.files.len() as u64)
        .sum()
}

fn collect_download_jobs(
    data_dir: &Path,
    manifest: &LerevarManifest,
    host: &str,
    port: u16,
    force: bool,
    completed: &HashMap<String, String>,
) -> Result<Vec<DownloadJob>, String> {
    let base = base_url(host, port)?;
    let mut jobs = Vec::new();
    // The parts to go on with, and what the host may list under such a name.
    let mut keep = HashSet::new();
    // Each part has one worker, or one would write into what the other has checked. A host
    // can list a file twice, and Windows finds one folder under several names.
    let mut parts = HashSet::new();
    let mut real_folders: HashMap<PathBuf, PathBuf> = HashMap::new();

    for package in &manifest.packages {
        let package_dir = package_abs_path(data_dir, &package.relative_dir);
        std::fs::create_dir_all(&package_dir)
            .map_err(|e| format!("Failed to create {}: {e}", package_dir.display()))?;

        for file_entry in &package.files {
            if may_be_taken_for_a_part(&file_entry.path) {
                keep.extend(Path::new(&file_entry.path).file_name().map(Into::into));
            }
            if !force && is_verified_in(completed, &package.id, file_entry) {
                continue;
            }

            let dest = package_dir.join(&file_entry.path);
            let parent = dest.parent().unwrap_or(&package_dir);
            if !real_folders.contains_key(parent) {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                let real = parent.canonicalize().map_err(|e| e.to_string())?;
                real_folders.insert(parent.to_path_buf(), real);
            }

            let part = part_path(&dest, &file_entry.checksum);
            if !parts.insert((
                real_folders[parent].clone(),
                part.file_name().map(OsString::from),
            )) {
                continue;
            }
            if force {
                let _ = std::fs::remove_file(&part);
            }
            let kept = kept_bytes(&part, file_entry.size);
            keep.extend(part.file_name().map(Into::into));

            let normalized_path =
                normalize_manifest_file_path(&file_entry.path).map_err(|reason| {
                    format!(
                        "Invalid manifest path for {} / {}: {reason}",
                        package.id, file_entry.path
                    )
                })?;

            let url = format!(
                "{}/packages/{}/files/{}",
                base,
                urlencoding::encode(&package.id),
                encode_path_segments(&normalized_path)
            );

            jobs.push(DownloadJob {
                package_id: package.id.clone(),
                folder: package_dir.clone(),
                file_entry: file_entry.clone(),
                dest,
                url,
                kept,
            });
        }
    }

    for package in &manifest.packages {
        remove_other_parts(&package_abs_path(data_dir, &package.relative_dir), &keep);
    }
    Ok(jobs)
}

/// Waits for the network until the sync is cancelled. A host that has stopped
/// answering must not hold a cancel up.
pub(super) async fn unless_cancelled<T>(
    cancel: &AtomicBool,
    network: impl Future<Output = T>,
) -> Result<T, String> {
    tokio::pin!(network);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.to_string());
        }
        tokio::select! {
            result = &mut network => return Ok(result),
            () = tokio::time::sleep(CANCEL_POLL_INTERVAL) => {}
        }
    }
}

/// One run of [`download_manifest_files`], as its workers see it.
pub(super) struct Run {
    sink: Arc<dyn EventSink>,
    instance_id: String,
    pub(super) client: Client,
    pub(super) sync_password: Option<String>,
    queue: JobQueue,
    pub(super) state: Arc<SharedSyncState>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) pauses: &'static [Duration],
    /// Every byte on disk that is needed, parts of files included.
    bytes_done: AtomicU64,
    bytes_total: u64,
    bytes_transferred: AtomicU64,
    files_done: AtomicU64,
    files_total: u64,
    throttler: ProgressThrottler,
}

impl Run {
    fn report(&self, message: String, current_file: Option<String>, force: bool) {
        maybe_emit_progress(
            &self.throttler,
            &*self.sink,
            &self.instance_id,
            SyncPhase::Downloading,
            message,
            self.bytes_done.load(Ordering::Relaxed),
            self.bytes_total,
            self.files_done.load(Ordering::Relaxed),
            self.files_total,
            current_file,
            force,
        );
    }

    fn report_files(&self, job: &DownloadJob, force: bool) {
        let files_done = self.files_done.load(Ordering::Relaxed);
        self.report(
            format!("Downloaded {files_done}/{} files", self.files_total),
            Some(job.file_entry.path.clone()),
            force,
        );
    }

    pub(super) fn report_pause(&self, job: &DownloadJob, pause: Duration, tries: usize) {
        self.report(
            format!(
                "Lost the connection to the host. Trying again in {} s ({tries} of {})",
                pause.as_secs(),
                self.pauses.len()
            ),
            Some(job.file_entry.path.clone()),
            true,
        );
    }

    /// Of a file `before` bytes were counted, and `now` are there.
    pub(super) fn count_kept(&self, before: u64, now: u64) {
        self.bytes_done.fetch_add(now, Ordering::Relaxed);
        self.bytes_done.fetch_sub(before, Ordering::Relaxed);
    }

    pub(super) fn count_received(&self, job: &DownloadJob, bytes: u64) {
        self.bytes_done.fetch_add(bytes, Ordering::Relaxed);
        self.bytes_transferred.fetch_add(bytes, Ordering::Relaxed);
        self.report_files(job, false);
    }

    async fn work(&self) -> Result<(), String> {
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.to_string());
            }
            let Some(job) = self.queue.pop() else {
                return Ok(());
            };
            download_one_file(self, job).await?;
            let files_done = self.files_done.fetch_add(1, Ordering::Relaxed) + 1;
            let first = self.files_total - self.queue.jobs.len() as u64 + 1;
            self.report_files(job, files_done == first || files_done == self.files_total);
        }
    }
}

pub async fn download_manifest_files(
    sink: Arc<dyn EventSink>,
    instance_id: &str,
    host: &str,
    port: u16,
    sync_password: Option<&str>,
    data_dir: &Path,
    manifest: &LerevarManifest,
    force: bool,
    cancel: Arc<AtomicBool>,
) -> Result<DownloadOutcome, String> {
    download_with_pauses(
        sink,
        instance_id,
        host,
        port,
        sync_password,
        data_dir,
        manifest,
        force,
        cancel,
        PAUSES,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_with_pauses(
    sink: Arc<dyn EventSink>,
    instance_id: &str,
    host: &str,
    port: u16,
    sync_password: Option<&str>,
    data_dir: &Path,
    manifest: &LerevarManifest,
    force: bool,
    cancel: Arc<AtomicBool>,
    pauses: &'static [Duration],
) -> Result<DownloadOutcome, String> {
    if force {
        clear_sync_state(data_dir)?;
    }

    let state = SharedSyncState::load(data_dir, manifest)?;
    let manifest_files_total = manifest_file_count(manifest);
    let bytes_total = manifest.total_download_bytes.max(1);

    if !force {
        let completed_before = state.completed_snapshot();
        let (verified_bytes, verified_files) =
            count_verified_in_manifest(manifest, &completed_before);
        let progress_throttler = Arc::new(ProgressThrottler::new());
        emit_sync_progress(
            &*sink,
            instance_id,
            SyncPhase::VerifyingExisting,
            format!(
                "Verifying files already on disk ({} concurrent)",
                rayon::current_num_threads()
            ),
            verified_bytes,
            bytes_total,
            verified_files,
            manifest_files_total,
            None,
        );

        let data_dir_owned = data_dir.to_path_buf();
        let manifest_owned = manifest.clone();
        let state_for_adopt = state.clone();
        let sink_for_adopt = sink.clone();
        let instance_for_adopt = instance_id.to_string();
        let throttler_for_adopt = progress_throttler.clone();
        let cancel_for_adopt = cancel.clone();
        tokio::task::spawn_blocking(move || {
            adopt_existing_files_into_state(
                &data_dir_owned,
                &manifest_owned,
                &state_for_adopt,
                package_abs_path,
                &cancel_for_adopt,
                Some(Box::new(
                    move |bytes_done, bytes_total, files_done, files_total, current| {
                        maybe_emit_progress(
                            &throttler_for_adopt,
                            &*sink_for_adopt,
                            &instance_for_adopt,
                            SyncPhase::VerifyingExisting,
                            format!("Verified {files_done}/{files_total} files on disk"),
                            bytes_done,
                            bytes_total,
                            files_done,
                            files_total,
                            current.map(str::to_string),
                            false,
                        );
                    },
                )),
            )
        })
        .await
        .map_err(|e| format!("Verify task failed: {e}"))??;
        if cancel.load(Ordering::Relaxed) {
            let (bytes_done, _) = count_verified_in_manifest(manifest, &state.completed_snapshot());
            return Ok(DownloadOutcome::Cancelled {
                bytes_done,
                bytes_total,
            });
        }
    }

    let completed = state.completed_snapshot();
    let jobs = collect_download_jobs(data_dir, manifest, host, port, force, &completed)?;
    // `count_verified_in_manifest` returns (bytes, files) — keep both from the one call so
    // the two counters can never be swapped again.
    let (skipped_bytes, files_already_verified) = count_verified_in_manifest(manifest, &completed);
    let kept_bytes = jobs.iter().map(|job| job.kept).sum::<u64>();
    let bytes_done = skipped_bytes + kept_bytes;
    emit_sync_progress(
        &*sink,
        instance_id,
        SyncPhase::Downloading,
        if jobs.is_empty() {
            "All files already verified".to_string()
        } else if bytes_done > 0 {
            format!(
                "Resuming download — {} files remaining ({} concurrent)",
                jobs.len(),
                MAX_CONCURRENT_DOWNLOADS
            )
        } else {
            format!(
                "Downloading {} files ({} concurrent)",
                jobs.len(),
                MAX_CONCURRENT_DOWNLOADS
            )
        },
        bytes_done,
        bytes_total,
        files_already_verified,
        manifest_files_total,
        None,
    );

    if jobs.is_empty() {
        state.flush()?;
        return Ok(DownloadOutcome::Complete {
            bytes_done,
            bytes_transferred: 0,
        });
    }

    let wanted = jobs.iter().map(|job| Wanted {
        folder: job.folder.clone(),
        missing: job.file_entry.size.saturating_sub(job.kept),
        replaces: std::fs::symlink_metadata(&job.dest).map_or(0, |about| {
            if about.is_file() {
                about.len()
            } else {
                0
            }
        }),
    });
    refuse_without_room(wanted, MAX_CONCURRENT_DOWNLOADS)?;

    let client = sync_download_client()?;
    let worker_count = MAX_CONCURRENT_DOWNLOADS.min(jobs.len());
    let run = Arc::new(Run {
        sink,
        instance_id: instance_id.to_string(),
        client,
        sync_password: sync_password.map(str::to_string),
        queue: JobQueue::new(jobs),
        state,
        cancel,
        pauses,
        bytes_done: AtomicU64::new(bytes_done),
        bytes_total,
        bytes_transferred: AtomicU64::new(0),
        files_done: AtomicU64::new(files_already_verified),
        files_total: manifest_files_total,
        throttler: ProgressThrottler::new(),
    });
    let mut workers = JoinSet::new();
    for _ in 0..worker_count {
        let run = run.clone();
        workers.spawn(async move { run.work().await });
    }

    // Every worker is waited for, also after a cancel or an error, so that
    // nothing of this run is still at work when the next one starts.
    let mut first_error: Option<String> = None;
    while let Some(result) = workers.join_next().await {
        let result = result.unwrap_or_else(|err| Err(format!("Download worker failed: {err}")));
        if let Err(err) = result {
            if !run.cancel.swap(true, Ordering::Relaxed) {
                first_error = Some(err);
            }
        }
    }

    let _ = run.state.settle();

    if let Some(err) = first_error {
        return Err(err);
    }

    let bytes_done = run.bytes_done.load(Ordering::Relaxed);
    if run.cancel.load(Ordering::Relaxed) {
        return Ok(DownloadOutcome::Cancelled {
            bytes_done,
            bytes_total,
        });
    }

    run.report("Download complete".to_string(), None, true);
    Ok(DownloadOutcome::Complete {
        bytes_done,
        bytes_transferred: run.bytes_transferred.load(Ordering::Relaxed),
    })
}

fn encode_path_segments(path: &str) -> String {
    path.replace('\\', "/")
        .split('/')
        .map(urlencoding::encode)
        .map(|s| s.into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

pub fn persist_manifest(data_dir: &Path, manifest: &LerevarManifest) -> Result<PathBuf, String> {
    let path = crate::instance_data::manifest_path(data_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?;
    crate::instance_data::replace_file(&path, json.as_bytes())
        .map_err(|e| format!("Failed to write manifest: {e}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests;
