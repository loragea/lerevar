//! Sending mod archives to a host: what can be sent, how far it is, and
//! calling it off.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use super::archive::package_name_from_archive;
use super::client::AdminClient;
use super::problem::{AdminProblem, AdminProblemKind};
use crate::admin::{validate_staged_package_name, AdminStatus, StagedPackage};
use crate::lerevar_server::MAX_PACKAGE_UPLOAD_BYTES;
use crate::reporter::{emit_event, EventSink};
use crate::runtime::acquire::detect_archive_format;

/// Event that says how far an upload is ([`AdminUploadProgress`]).
pub const ADMIN_UPLOAD_EVENT: &str = "co-admin-upload";

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

/// An archive somebody chose to upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ChosenArchive {
    pub path: String,
    pub file_name: String,
    pub size_bytes: u64,
    /// The name its package would get, or an empty one if the file's own name
    /// will not do.
    pub package_name: String,
    /// Why the host would not take it.
    pub problem: Option<String>,
}

impl ChosenArchive {
    pub fn inspect(path: &Path) -> Self {
        let size = std::fs::metadata(path).map(|file| file.len());
        Self {
            path: path.to_string_lossy().into_owned(),
            file_name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size_bytes: *size.as_ref().unwrap_or(&0),
            package_name: package_name_from_archive(path).unwrap_or_default(),
            problem: archive_problem(path).err(),
        }
    }
}

/// Found out here, since the host only says so after the last byte.
fn archive_problem(path: &Path) -> Result<(), String> {
    let size = std::fs::metadata(path)
        .map_err(|error| format!("It cannot be read: {error}."))?
        .len();
    detect_archive_format(path).map_err(|_| {
        "Only .zip and .tar.gz archives can be uploaded. Unpack this one, and pack its files as \
         a .zip."
            .to_string()
    })?;
    if size > MAX_PACKAGE_UPLOAD_BYTES {
        return Err("It is larger than 4 GiB, which is the most a host takes.".to_string());
    }
    Ok(())
}

/// How far an upload is. Once everything is sent, the host unpacks it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminUploadProgress {
    pub upload_id: String,
    pub sent_bytes: u64,
    pub total_bytes: u64,
}

/// The uploads under way, by the id their caller gave them.
#[derive(Default)]
pub struct AdminUploads {
    under_way: Mutex<HashMap<String, CancellationToken>>,
}

impl AdminUploads {
    fn under_way(&self) -> std::sync::MutexGuard<'_, HashMap<String, CancellationToken>> {
        self.under_way
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Breaks an upload off. The host keeps nothing of it.
    pub fn cancel(&self, upload_id: &str) {
        if let Some(upload) = self.under_way().get(upload_id) {
            upload.cancel();
        }
    }

    /// Sends `archive` to be staged as `package_name`, and returns what the
    /// host made of it.
    pub async fn upload(
        &self,
        client: &AdminClient,
        sink: Arc<dyn EventSink>,
        upload_id: &str,
        archive: &Path,
        package_name: &str,
    ) -> Result<StagedPackage, AdminProblem> {
        let cancelled = CancellationToken::new();
        self.under_way()
            .insert(upload_id.to_string(), cancelled.clone());
        let result = tokio::select! {
            result = send(client, sink, upload_id, archive, package_name) => result,
            () = cancelled.cancelled() => Err(AdminProblem::new(
                AdminProblemKind::Cancelled,
                "The upload was cancelled.",
            )),
        };
        self.under_way().remove(upload_id);
        result
    }
}

async fn send(
    client: &AdminClient,
    sink: Arc<dyn EventSink>,
    upload_id: &str,
    archive: &Path,
    package_name: &str,
) -> Result<StagedPackage, AdminProblem> {
    let name = validate_staged_package_name(package_name).map_err(AdminProblem::local)?;
    let archive: PathBuf = archive.to_path_buf();
    archive_problem(&archive)
        .map_err(|reason| AdminProblem::local(format!("{}: {reason}", archive.display())))?;
    let total_bytes = std::fs::metadata(&archive).map_or(0, |file| file.len());

    // A token that is not accepted is found out before gigabytes are sent.
    let _: AdminStatus = client.get("/admin/status").await?.into_success()?.parse()?;

    let progress = Progress {
        sink,
        upload_id: upload_id.to_string(),
        total_bytes,
        sent_bytes: AtomicU64::new(0),
        told_at: Mutex::new(None),
    };
    progress.add(0);
    client
        .put_file(&format!("/admin/packages/{name}"), &archive, move |size| {
            progress.add(size)
        })
        .await?
        .into_success()?
        .parse()
}

struct Progress {
    sink: Arc<dyn EventSink>,
    upload_id: String,
    total_bytes: u64,
    sent_bytes: AtomicU64,
    told_at: Mutex<Option<Instant>>,
}

impl Progress {
    fn add(&self, size: u64) {
        let sent_bytes = self.sent_bytes.fetch_add(size, Ordering::Relaxed) + size;
        let Ok(mut told_at) = self.told_at.lock() else {
            return;
        };
        let recently = told_at.is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL);
        if recently && sent_bytes < self.total_bytes {
            return;
        }
        *told_at = Some(Instant::now());
        emit_event(
            &*self.sink,
            ADMIN_UPLOAD_EVENT,
            &AdminUploadProgress {
                upload_id: self.upload_id.clone(),
                sent_bytes,
                total_bytes: self.total_bytes,
            },
        );
    }
}
