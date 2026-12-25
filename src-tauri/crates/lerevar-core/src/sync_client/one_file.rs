//! Downloads one file: goes on where it stopped, and tries again when the network breaks.
//!
//! What a host answers is not trusted. No more is written than the manifest says, a new
//! row of tries has to be earned with bytes, and a file is started over once at most.

use std::time::Duration;

use reqwest::header::{CONTENT_RANGE, ETAG, IF_RANGE, RANGE};
use reqwest::{Response, StatusCode};

use crate::instance_data::ManifestFileEntry;
use crate::sync_auth::SYNC_PASSWORD_HEADER;

use super::download::{unless_cancelled, DownloadJob, Run};
use super::part_file::{part_path, PartFile};
use super::sync_state::FileLook;

/// How long to wait before each further try. A router starts again in about a minute.
pub(super) const PAUSES: &[Duration] = &[
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(30),
];

/// How much more of a file than ever before has to arrive for the pauses to start from
/// the first. So a large file gets through many breaks, and a host that sends a byte and
/// hangs up does not keep the player for ever.
const PROGRESS_THAT_COUNTS: u64 = 1 << 20;

/// More than a host has to say about an error.
const MAX_SAID_BYTES: usize = 4 * 1024;

enum Failure {
    /// The network, or a host that is not ready. Another try may do better.
    Broken(String),
    /// Every try would end like this.
    Final(String),
}

/// What cannot be written or was cancelled is not tried again.
impl From<String> for Failure {
    fn from(why: String) -> Self {
        Self::Final(why)
    }
}

/// Returns only when nothing it started still touches the disk. A write left running
/// would land in the file the next run downloads to the same place, after that run has
/// checked it.
pub(super) async fn download_one_file(run: &Run, job: &DownloadJob) -> Result<(), String> {
    let entry = &job.file_entry;
    if let Some(parent) = job.dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| e.to_string())?;
    }
    let path = part_path(&job.dest, &entry.checksum);
    let mut part = PartFile::open(path, entry.size, &run.cancel).await?;
    run.count_kept(job.kept, part.bytes());

    let mut furthest = part.bytes();
    let mut tries = 0;
    let mut started_over = false;
    // Whether what is in the part came with one answer.
    let mut in_one_piece = false;
    loop {
        if part.bytes() < entry.size {
            in_one_piece = part.bytes() == 0;
            let received = receive(run, job, &mut part).await;
            // Also after an error: what has arrived is kept.
            part.flush().await?;
            match received {
                Ok(()) => {}
                Err(Failure::Final(why)) => return Err(why),
                Err(Failure::Broken(why)) => {
                    if part.bytes() >= furthest.saturating_add(PROGRESS_THAT_COUNTS) {
                        furthest = part.bytes();
                        tries = 0;
                    }
                    let Some(pause) = run.pauses.get(tries) else {
                        return Err(format!(
                            "Lost the connection to the host. What has arrived is kept: sync \
                             again to go on. ({why})"
                        ));
                    };
                    tries += 1;
                    log::warn!("Try {tries} of {} failed: {why}", entry.path);
                    run.report_pause(job, *pause, tries);
                    unless_cancelled(&run.cancel, tokio::time::sleep(*pause)).await?;
                    continue;
                }
            }
        }

        let checksum = part.checksum();
        if checksum == entry.checksum {
            break;
        }
        run.count_kept(part.bytes(), 0);
        // Pieces of two versions of a file, or a disk that lost the end of a write when
        // the power went.
        if !in_one_piece && !started_over {
            log::warn!("{} did not fit together and is started over", entry.path);
            part.start_over().await?;
            started_over = true;
            continue;
        }
        part.discard().await;
        return Err(format!(
            "Checksum mismatch for {} (expected {}, got {checksum}). The host's copy is not the \
             one in its list: the host has to save its mods again.",
            entry.path, entry.checksum
        ));
    }

    part.put_in_place(&job.dest).await?;
    if let Some(look) = FileLook::at(&job.dest) {
        run.state.mark_downloaded(&job.package_id, entry, look)?;
    }
    Ok(())
}

/// Asks for what is missing of the file and puts it into `part`.
async fn receive(run: &Run, job: &DownloadJob, part: &mut PartFile) -> Result<(), Failure> {
    let entry = &job.file_entry;
    let etag = format!("\"{}\"", entry.checksum);
    let have = part.bytes();

    let mut request = run
        .client
        .get(&job.url)
        .header("User-Agent", crate::USER_AGENT);
    if let Some(password) = run.sync_password.as_ref().filter(|value| !value.is_empty()) {
        request = request.header(SYNC_PASSWORD_HEADER, password);
    }
    if have > 0 {
        request = request
            .header(RANGE, format!("bytes={have}-"))
            .header(IF_RANGE, &etag);
    }
    let mut response = unless_cancelled(&run.cancel, request.send())
        .await?
        .map_err(|e| {
            let why = format!("Failed to download {}: {e}", entry.path);
            match e.is_builder() || e.is_redirect() {
                true => Failure::Final(why),
                false => Failure::Broken(why),
            }
        })?;

    let header = |name| response.headers().get(name).and_then(|v| v.to_str().ok());
    match response.status() {
        StatusCode::PARTIAL_CONTENT if have > 0 => {
            let rest = format!("bytes {have}-{}/{}", entry.size - 1, entry.size);
            if header(CONTENT_RANGE) != Some(rest.as_str()) {
                return start_over(run, part, entry).await;
            }
        }
        StatusCode::RANGE_NOT_SATISFIABLE if have > 0 => {
            return start_over(run, part, entry).await;
        }
        StatusCode::OK => {
            let other = header(ETAG).is_some_and(|it| it.starts_with("\"sha256:") && it != etag)
                || response.content_length().is_some_and(|it| it != entry.size);
            if other {
                return Err(Failure::Final(format!(
                    "The host has another version of {} than its list says. Sync again. If that does \
                     not help, the host has to save its mods again.",
                    entry.path
                )));
            }
            // A host that knows no ranges sends the file from the start.
            if have > 0 {
                run.count_kept(have, 0);
                part.start_over().await?;
            }
        }
        status => return Err(refused(run, response, status, entry).await),
    }

    while let Some(piece) = unless_cancelled(&run.cancel, response.chunk())
        .await?
        .map_err(|e| Failure::Broken(format!("Failed to read {}: {e}", entry.path)))?
    {
        if part.bytes() + piece.len() as u64 > entry.size {
            run.count_kept(part.bytes(), 0);
            part.start_over().await?;
            return Err(Failure::Final(format!(
                "The host sends more of {} than the {} bytes in its list",
                entry.path, entry.size
            )));
        }
        part.append(&piece).await?;
        run.count_received(job, piece.len() as u64);
    }
    if part.bytes() < entry.size {
        return Err(Failure::Broken(format!(
            "Incomplete download for {} (expected {} bytes, got {})",
            entry.path,
            entry.size,
            part.bytes()
        )));
    }
    Ok(())
}

/// The host does not send what is missing, so the next try asks for the whole file.
async fn start_over(
    run: &Run,
    part: &mut PartFile,
    entry: &ManifestFileEntry,
) -> Result<(), Failure> {
    run.count_kept(part.bytes(), 0);
    part.start_over().await?;
    Err(Failure::Broken(format!(
        "The host did not send the rest of {}",
        entry.path
    )))
}

async fn refused(
    run: &Run,
    mut response: Response,
    status: StatusCode,
    entry: &ManifestFileEntry,
) -> Failure {
    if status == StatusCode::UNAUTHORIZED {
        return Failure::Final("Sync password required or incorrect".to_string());
    }
    let mut said = Vec::new();
    while said.len() < MAX_SAID_BYTES {
        match unless_cancelled(&run.cancel, response.chunk()).await {
            Ok(Ok(Some(piece))) => said.extend_from_slice(&piece),
            Ok(_) => break,
            Err(cancelled) => return Failure::Final(cancelled),
        }
    }
    said.truncate(MAX_SAID_BYTES);
    let detail = match String::from_utf8_lossy(&said).trim() {
        "" => String::new(),
        said => format!(" — {said}"),
    };
    let why = format!("Failed to download {} (HTTP {status}){detail}", entry.path);
    let may_pass = status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
        );
    match may_pass {
        true => Failure::Broken(why),
        false => Failure::Final(why),
    }
}
