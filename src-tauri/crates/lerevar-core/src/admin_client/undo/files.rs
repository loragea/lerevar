//! The files of mods that an apply deletes at the host, put aside on the co-admin's own
//! computer so that they can be sent back.
//!
//! They come from the servers the co-admin has joined, which are on this computer as a
//! player has them. Right after an apply most co-admins sync and try the game, and that
//! takes the old files away. So they are put aside before it, as hard links: that takes no
//! room for as long as the server's own folder has them too, and nobody writes into a synced
//! file (`sync_client/shared_files.rs`).

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::admin::validate_staged_package_name;
use crate::data::{InstanceConfig, LerevarConfig};
use crate::instance_data::{
    lerevar_dir, package_abs_path, resolve_package_data_dir, ManifestPackage,
};
use crate::sync_client::fetch_full_manifest;
use crate::sync_client::shared_files::{is_file_of_size, take_from_other_servers};

/// Beside the server's packages, so that both are on one disk.
fn folder_in(data_dir: &Path) -> PathBuf {
    lerevar_dir(data_dir).join("undo")
}

/// What this computer has of a server's mods.
pub struct OwnCopies {
    /// The server itself, as it was joined.
    joined: InstanceConfig,
    /// The folders of every joined server, this one's first. Servers of one group mostly
    /// have the same mods.
    folders: Vec<PathBuf>,
}

impl OwnCopies {
    pub fn of(joined: InstanceConfig, config: &LerevarConfig) -> Self {
        let mut folders = vec![resolve_package_data_dir(&joined)];
        folders.extend(crate::sync_client::other_joined_servers(config, &joined.id));
        Self { joined, folders }
    }
}

/// Packages as the host had them. The files go when this is dropped.
#[derive(Debug, Default)]
pub struct Kept {
    pub folder: PathBuf,
    pub packages: Vec<ManifestPackage>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        if !self.folder.as_os_str().is_empty() {
            delete(&self.folder);
        }
    }
}

fn delete(folder: &Path) {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            log::warn!("Failed to delete {}: {error}", folder.display());
        }
        _ => {}
    }
}

/// Puts aside those of the `packages` that this computer has just as the host has them now.
/// Whatever stands in the way only means that they are not there.
pub async fn keep(packages: &[String], copies: &OwnCopies) -> Kept {
    let joined = &copies.joined;
    let (Some(host), Some(port)) = (&joined.remote_host, joined.remote_sync_port) else {
        return Kept::default();
    };
    let mut manifest = match fetch_full_manifest(host, port, joined.sync_password.as_deref()).await
    {
        Ok(manifest) => manifest,
        Err(error) => {
            log::warn!("No old files are put aside: {error}");
            return Kept::default();
        }
    };
    let is_wanted = |package: &ManifestPackage| {
        let name = &package.relative_dir;
        packages.iter().any(|wanted| wanted.eq_ignore_ascii_case(name))
            // The host would not take it back.
            && validate_staged_package_name(name).is_ok_and(|taken| taken == *name)
    };
    manifest.packages.retain(is_wanted);
    if manifest.packages.is_empty() {
        return Kept::default();
    }

    let folder = folder_in(&copies.folders[0]).join(uuid::Uuid::new_v4().to_string());
    let folders = copies.folders.clone();
    let put_aside = tokio::task::spawn_blocking(move || {
        let mut kept = Kept {
            folder,
            packages: Vec::new(),
        };
        let taken =
            take_from_other_servers(&folders, &kept.folder, &manifest, &AtomicBool::new(false));
        if let Err(error) = taken {
            log::warn!("No old files are put aside: {error}");
            return kept;
        }
        manifest.packages.retain(|package| {
            let place = package_abs_path(&kept.folder, &package.relative_dir);
            let mut files = package.files.iter();
            files.all(|file| is_file_of_size(&place.join(&file.path), file.size))
        });
        kept.packages = manifest.packages;
        kept
    });
    put_aside.await.unwrap_or_default()
}

/// Deletes all that is put aside. What an app that was killed has left behind goes like this
/// at the next start.
pub fn delete_all(config: &LerevarConfig) {
    for data_dir in crate::sync_client::other_joined_servers(config, "") {
        delete(&folder_in(&data_dir));
    }
}
