//! What there is of a file whose download is not finished.
//!
//! It lies beside the place of the file, so that it can be renamed into it also where the
//! player keeps a mod folder on another disk. It stays when a sync ends early, and the
//! next one goes on at its end. Its name is made from the file's name and checksum: the
//! part of another version has another name, and is never gone on with.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use same_file::Handle;
use sha2::{Digest, Sha256};
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::instance_data::checksum::hex_encode;

const SUFFIX: &str = ".lerevar-part";
const READ_BYTES: usize = 1 << 20;

pub(super) fn part_path(dest: &Path, checksum: &str) -> PathBuf {
    let mut id = Sha256::new();
    id.update(dest.file_name().unwrap_or_default().as_encoded_bytes());
    id.update([0]);
    id.update(checksum);
    let id = hex_encode(id.finalize());
    dest.with_file_name(format!("{}{SUFFIX}", &id[..32]))
}

/// Whether a file that a host lists could be found where a part is looked for.
///
/// Such a file is never shared with another server. A part is written into, and a host
/// that lists one server's file under the name of a part could else have what it sends
/// written into that server's file. Windows ignores case and what may follow the name.
pub(super) fn may_be_taken_for_a_part(path: &str) -> bool {
    path.to_ascii_lowercase().contains(SUFFIX)
}

/// How much there is at `path` of a file of `size` bytes.
pub(super) fn kept_bytes(path: &Path, size: u64) -> u64 {
    std::fs::symlink_metadata(path)
        .ok()
        .filter(|about| about.is_file() && about.len() <= size)
        .map_or(0, |about| about.len())
}

/// Removes the parts in `folder` whose names are not in `keep`: of versions the host no
/// longer has, and of files that came another way.
pub(super) fn remove_other_parts(folder: &Path, keep: &HashSet<OsString>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        // Of what the entry is itself: a link is not followed.
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => remove_other_parts(&path, keep),
            Ok(kind) if kind.is_file() => {
                let name = entry.file_name();
                if name.to_string_lossy().ends_with(SUFFIX) && !keep.contains(&name) {
                    let _ = std::fs::remove_file(&path);
                }
            }
            _ => {}
        }
    }
}

pub(super) struct PartFile {
    path: PathBuf,
    file: File,
    hasher: Sha256,
    bytes: u64,
}

impl PartFile {
    /// Opens the part at `path` and reads what is in it, or starts one. What is longer
    /// than the whole file is none of it.
    pub(super) async fn open(
        path: PathBuf,
        size: u64,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let failed = |e| format!("Failed to open {}: {e}", path.display());
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .await
            .map_err(failed)?;
        let too_long = file.metadata().await.map_err(failed)?.len() > size;
        if too_long {
            file.set_len(0).await.map_err(failed)?;
        }

        let mut hasher = Sha256::new();
        let mut bytes = 0;
        let mut buffer = vec![0u8; READ_BYTES];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(super::download::CANCELLED.to_string());
            }
            let read = file.read(&mut buffer).await.map_err(failed)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            bytes += read as u64;
        }
        Ok(Self {
            path,
            file,
            hasher,
            bytes,
        })
    }

    pub(super) fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(super) async fn append(&mut self, piece: &[u8]) -> Result<(), String> {
        let written = self.file.write_all(piece).await;
        written.map_err(|e| self.not_written(e))?;
        self.hasher.update(piece);
        self.bytes += piece.len() as u64;
        Ok(())
    }

    /// Returns once nothing is being written any more.
    pub(super) async fn flush(&mut self) -> Result<(), String> {
        let flushed = self.file.flush().await;
        flushed.map_err(|e| self.not_written(e))
    }

    pub(super) async fn start_over(&mut self) -> Result<(), String> {
        self.flush().await?;
        let emptied = match self.file.set_len(0).await {
            Ok(()) => self.file.seek(SeekFrom::Start(0)).await.map(|_| ()),
            Err(error) => Err(error),
        };
        emptied.map_err(|e| self.not_written(e))?;
        self.hasher = Sha256::new();
        self.bytes = 0;
        Ok(())
    }

    fn not_written(&self, error: std::io::Error) -> String {
        format!("Failed to write {}: {error}", self.path.display())
    }

    /// As a manifest has it.
    pub(super) fn checksum(&self) -> String {
        format!("sha256:{}", hex_encode(self.hasher.clone().finalize()))
    }

    /// Makes the finished file the one at `dest`. If that fails, the next sync has only
    /// this left to do.
    ///
    /// What is there then has to be the file that was checked: a host can list another one
    /// under the name of this part, which may have come into its place meanwhile.
    pub(super) async fn put_in_place(self, dest: &Path) -> Result<(), String> {
        let failed = |e| format!("Failed to finalize {}: {e}", dest.display());
        let Self { path, file, .. } = self;
        let checked = Handle::from_file(file.into_std().await).map_err(failed)?;
        tokio::fs::rename(&path, dest).await.map_err(failed)?;
        match Handle::from_path(dest).map_err(failed)? == checked {
            true => Ok(()),
            false => Err(format!(
                "Another file came in the place of {} while it was downloaded",
                dest.display()
            )),
        }
    }

    pub(super) async fn discard(self) {
        let Self { path, file, .. } = self;
        drop(file);
        let _ = tokio::fs::remove_file(path).await;
    }
}
