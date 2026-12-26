//! Turning an uploaded archive into a staged package.
//!
//! `PUT /admin/packages/{name}` streams the request body to
//! `staging/<name>.part` and then hands it here. Everything below is blocking
//! filesystem and decompression work, so the route runs it on a blocking
//! thread.
//!
//! **The top-level-directory rule.** Mod archives are packed both ways: some
//! hold the package's files at the root (`meshes/`, `thing.esp`), others wrap
//! them in one folder (`Better Bodies/meshes/`, `Better Bodies/thing.esp`).
//! If, after extraction, the archive's root holds *exactly one entry and that
//! entry is a directory*, that directory becomes the package and the wrapper
//! is dropped; in every other case the archive root is the package as-is.
//! Only a single level is ever stripped, so a deliberately nested layout
//! (`Optional/` next to `Core/`) survives untouched.
//!
//! **What co-admins send is held to [`UploadLimits`],** since a token can be stolen and a
//! small archive can unpack to more than any disk has. What is unpacked is counted while
//! it is written.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::disk_room::{size_text, Allowance, NoRoom, RoomOnDisk, ROOM_TO_LEAVE};
use crate::instance_data::{
    find_official_game_files, official_game_file_message, scan_package_dir, ProgressEmitter,
};
use crate::reporter::NullEventSink;
use crate::runtime::acquire::{detect_archive_format, extract_tar_gz, extract_zip, ArchiveFormat};

use super::staging::{
    load_pending, now_rfc3339, staged_archive_path, staged_package_dir, tree_size_bytes,
    uploads_dir, StagedPackage,
};

/// More than ten times what the largest mods have.
pub(crate) const MOST_FILES: u64 = 200_000;

/// How much of a host's disk co-admins can fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadLimits {
    /// What one server holds at most in uploads that are not applied yet, together with
    /// those that are on their way.
    pub not_applied: u64,
    /// What stays free on the disk.
    pub stays_free: u64,
}

impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            not_applied: 20 << 30,
            stays_free: ROOM_TO_LEAVE,
        }
    }
}

impl UploadLimits {
    /// What the owner's config says (`uploadLimitGib`).
    pub fn with_not_applied_gib(gib: Option<u32>) -> Self {
        let default = Self::default();
        Self {
            not_applied: gib.map_or(default.not_applied, |gib| u64::from(gib) << 30),
            ..default
        }
    }

    pub(crate) fn room_on_disk(&self, folder: &Path) -> RoomOnDisk {
        RoomOnDisk::of(folder, self.stays_free)
    }

    /// Refuses an upload of which `bytes` are known, beside others that take up `others`
    /// ([`not_applied_bytes`]).
    pub(crate) fn refuse_over(&self, others: u64, bytes: u64) -> Result<(), NoRoom> {
        match others.saturating_add(bytes) > self.not_applied {
            true => Err(NoRoom {
                why: self.over(others),
                disk_is_full: false,
            }),
            false => Ok(()),
        }
    }

    fn over(&self, others: u64) -> String {
        format!(
            "This upload takes more room than co-admins have on this host. It keeps at most {} \
             of what is uploaded and not applied yet, unpacked, and {} of that are taken. Apply \
             or take back what is staged, or ask the host's owner for more.",
            size_text(self.not_applied),
            match others {
                0 => "0 MiB".to_string(),
                _ => size_text(others),
            }
        )
    }

    fn allowance_in(&self, folder: &Path, others: u64) -> Allowance {
        Allowance::new(
            self.room_on_disk(folder),
            self.not_applied.saturating_sub(others),
            MOST_FILES,
            self.over(others),
        )
    }
}

/// What uploads take up that are staged or on their way, but for the one that arrives as
/// `except`.
pub(crate) fn not_applied_bytes(data_dir: &Path, except: Option<&Path>) -> Result<u64, String> {
    let staged = load_pending(data_dir)?.staged;
    let staged = staged.iter().map(|package| package.extracted_bytes);
    let on_their_way = std::fs::read_dir(uploads_dir(data_dir));
    let on_their_way = on_their_way.into_iter().flatten().flatten();
    let on_their_way = on_their_way
        .filter(|file| Some(&*file.path()) != except)
        .filter_map(|file| Some(file.metadata().ok()?.len()));
    Ok(staged.chain(on_their_way).fold(0, u64::saturating_add))
}

/// Why an upload was not staged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotStaged {
    NoRoom(NoRoom),
    /// There is something wrong with the archive.
    Refused(String),
}

impl From<String> for NotStaged {
    fn from(reason: String) -> Self {
        Self::Refused(reason)
    }
}

/// Extracts `staging/<name>.part` into `staging/<name>/` and describes what
/// landed.
///
/// An archive containing any official game file (`Morrowind.esm`,
/// `Morrowind.bsa`, … at any depth) is refused, and so is one with a link in it.
///
/// The archive is deleted whether this succeeds or fails. What was staged under
/// the name before is replaced only once the new package is accepted, so a
/// failure leaves `staging/` as it was.
///
/// `replaces_existing` is the caller's answer (it knows `data/`); it is
/// carried into the record rather than recomputed here.
pub fn stage_uploaded_archive(
    data_dir: &Path,
    name: &str,
    archive_bytes: u64,
    replaces_existing: bool,
    staged_by: &str,
    limits: &UploadLimits,
) -> Result<StagedPackage, NotStaged> {
    let archive = staged_archive_path(data_dir, name);
    let destination = staged_package_dir(data_dir, name);
    let scratch = extraction_scratch(data_dir, name);

    let outcome = extract(&archive, &scratch, data_dir, limits).and_then(|root| {
        refuse_official_game_files(&root)?;
        Ok(replace_staged(&root, &destination)?)
    });
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_dir_all(&scratch);
    outcome?;

    let scanned = scan_package_dir(name, &destination);
    Ok(StagedPackage {
        name: name.to_string(),
        kind: scanned.kind,
        plugins: scanned.plugins,
        replaces_existing,
        archive_bytes,
        extracted_bytes: tree_size_bytes(&destination),
        staged_at: now_rfc3339(),
        staged_by: staged_by.to_string(),
    })
}

/// Refuses a package that contains any of the official game files: the
/// host never distributes Bethesda's data, so such an upload is the caller's
/// mistake (a 400), and nothing of it is kept.
pub(crate) fn refuse_official_game_files(package_dir: &Path) -> Result<(), String> {
    let found = find_official_game_files(package_dir);
    let Some(first) = found.first() else {
        return Ok(());
    };
    let mut message = official_game_file_message(first);
    if found.len() > 1 {
        message.push_str(&format!(
            " (the package also contains: {})",
            found[1..].join(", ")
        ));
    }
    Err(message)
}

/// Where an upload is unpacked before the top-level rule decides what the
/// package actually is. Dot-leading and inside `staging/`, so it is neither a
/// package name nor visible to a data-dir scan.
fn extraction_scratch(data_dir: &Path, name: &str) -> PathBuf {
    staged_archive_path(data_dir, name).with_file_name(format!(".{name}.extract"))
}

/// Unpacks `archive` into `scratch`, and returns the package in it.
fn extract(
    archive: &Path,
    scratch: &Path,
    data_dir: &Path,
    limits: &UploadLimits,
) -> Result<PathBuf, NotStaged> {
    if !archive.is_file() {
        return Err(format!("No uploaded archive at {}", archive.display()).into());
    }

    let format = detect_archive_format(archive).map_err(|_| {
        "Unsupported upload: expected a .zip or .tar.gz archive (detected by extension, then \
         by magic bytes)"
            .to_string()
    })?;

    let _ = std::fs::remove_dir_all(scratch);
    std::fs::create_dir_all(scratch)
        .map_err(|error| format!("Failed to create {}: {error}", scratch.display()))?;

    // The archive itself goes once it is unpacked.
    let others = not_applied_bytes(data_dir, None)?;
    let allowance = limits.allowance_in(scratch, others);
    let unpacked = match format {
        // `extract_zip` reports progress to a sink; a staged upload has no UI
        // listening, so it goes to the null sink rather than growing a second
        // extractor that differs in its permission handling.
        ArchiveFormat::Zip => extract_zip(
            archive,
            scratch,
            &mut ProgressEmitter::new(
                Arc::new(NullEventSink),
                "admin-staging".to_string(),
                "admin-upload".to_string(),
            ),
            &allowance,
        ),
        ArchiveFormat::TarGz => extract_tar_gz(archive, scratch, &allowance),
    };
    unpacked.map_err(|error| match allowance.refused() {
        Some(refused) => NotStaged::NoRoom(refused),
        None => error.into(),
    })?;

    refuse_links(scratch)?;
    // One file can be there under many names, and players get each of them.
    let unpacked = tree_size_bytes(scratch);
    limits
        .refuse_over(others, unpacked)
        .map_err(NotStaged::NoRoom)?;
    Ok(package_root(scratch)?)
}

/// Refuses an archive with a link in it. Players would be served whatever it leads
/// to on the host, and that is not the co-admin's to give away: a link to
/// `admins.json` is as easily packed as one to a texture.
fn refuse_links(root: &Path) -> Result<(), String> {
    let mut open = vec![root.to_path_buf()];
    while let Some(folder) = open.pop() {
        let failed = |error: std::io::Error| format!("Failed to read the archive: {error}");
        for entry in std::fs::read_dir(&folder).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let kind = entry.file_type().map_err(failed)?;
            if kind.is_symlink() {
                let path = entry.path();
                let inside = path.strip_prefix(root).unwrap_or(&path);
                return Err(format!(
                    "The archive holds a link, {}. Pack the file itself in its place.",
                    inside.display()
                ));
            }
            if kind.is_dir() {
                open.push(entry.path());
            }
        }
    }
    Ok(())
}

/// Puts the tree at `root` in the place of what is staged as `destination`,
/// also where that is spelled in another case. The old tree is moved aside
/// first and put back if the new one cannot take its place.
fn replace_staged(root: &Path, destination: &Path) -> Result<(), String> {
    let failed = |error: std::io::Error| {
        format!(
            "Failed to move the extracted package into {}: {error}",
            destination.display()
        )
    };
    let staging = destination.parent().unwrap_or(destination);
    let name = destination.file_name().unwrap_or_default();
    let mut aside = Vec::new();
    for entry in std::fs::read_dir(staging).map_err(failed)?.flatten() {
        if entry.file_name().eq_ignore_ascii_case(name) {
            let place = staging.join(format!(".{}.replaced", uuid::Uuid::new_v4()));
            std::fs::rename(entry.path(), &place).map_err(failed)?;
            aside.push((entry.path(), place));
        }
    }
    let moved = std::fs::rename(root, destination).map_err(failed);
    for (from, place) in aside {
        if moved.is_ok() {
            let _ = std::fs::remove_dir_all(place);
        } else {
            let _ = std::fs::rename(place, from);
        }
    }
    moved
}

/// Applies the top-level-directory rule documented at the top of this module
/// and returns the directory that is the package.
fn package_root(scratch: &Path) -> Result<PathBuf, String> {
    let entries: Vec<_> = std::fs::read_dir(scratch)
        .map_err(|error| format!("Failed to read the extracted archive: {error}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read the extracted archive: {error}"))?;

    if entries.is_empty() {
        return Err("The uploaded archive is empty".to_string());
    }

    if entries.len() == 1 {
        let only = entries[0].path();
        if only.is_dir() {
            return Ok(only);
        }
    }

    Ok(scratch.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::staging::staging_dir;
    use crate::instance_data::PackageKind;
    use std::io::Write;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(label: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!(
            "lerevar-upload-{label}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    /// Writes a zip whose entry names are exactly `files`, at the archive
    /// root — the caller supplies any wrapper directory in the names.
    fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
        use zip::write::SimpleFileOptions;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = std::fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        for (name, bytes) in files {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }

    fn write_tar_gz(path: &Path, files: &[(&str, &[u8])]) {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = std::fs::File::create(path).unwrap();
        let encoder = GzEncoder::new(file, Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (name, bytes) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, name, *bytes).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
    }

    fn stage(data_dir: &Path, name: &str) -> Result<StagedPackage, String> {
        stage_within(data_dir, name, &UploadLimits::default()).map_err(|error| match error {
            NotStaged::Refused(reason) => reason,
            NotStaged::NoRoom(refused) => panic!("{}", refused.why),
        })
    }

    fn stage_within(
        data_dir: &Path,
        name: &str,
        limits: &UploadLimits,
    ) -> Result<StagedPackage, NotStaged> {
        stage_uploaded_archive(data_dir, name, 1234, false, "ada", limits)
    }

    #[test]
    fn a_single_wrapper_directory_is_stripped() {
        let scratch = scratch("wrapper");
        write_zip(
            &staged_archive_path(&scratch.0, "Better Bodies"),
            &[
                ("Better Bodies/thing.esp", b"TES3"),
                ("Better Bodies/meshes/a.nif", b"nif"),
            ],
        );

        let staged = stage(&scratch.0, "Better Bodies").unwrap();
        let dir = staged_package_dir(&scratch.0, "Better Bodies");
        assert!(dir.join("thing.esp").is_file(), "wrapper should be gone");
        assert!(dir.join("meshes/a.nif").is_file());
        assert_eq!(staged.kind, PackageKind::Mod);
        assert_eq!(staged.plugins, vec!["thing.esp".to_string()]);
        assert_eq!(staged.archive_bytes, 1234);
        assert_eq!(staged.extracted_bytes, 7);
        // The archive is gone once it has been unpacked.
        assert!(!staged_archive_path(&scratch.0, "Better Bodies").exists());
    }

    #[test]
    fn a_root_level_archive_is_taken_as_is() {
        let scratch = scratch("root");
        write_zip(
            &staged_archive_path(&scratch.0, "Rock Replacer"),
            &[("textures/rock.dds", b"dds"), ("readme.txt", b"hi")],
        );

        let staged = stage(&scratch.0, "Rock Replacer").unwrap();
        let dir = staged_package_dir(&scratch.0, "Rock Replacer");
        assert!(dir.join("textures/rock.dds").is_file());
        assert!(dir.join("readme.txt").is_file());
        assert_eq!(staged.kind, PackageKind::Replacer);
        assert!(staged.plugins.is_empty());
    }

    /// Only one level comes off: two top-level directories are the package's
    /// own layout, not a wrapper.
    #[test]
    fn two_top_level_directories_are_kept() {
        let scratch = scratch("two-dirs");
        write_zip(
            &staged_archive_path(&scratch.0, "Big Mod"),
            &[("Core/core.esp", b"TES3"), ("Optional/extra.esp", b"TES3")],
        );

        stage(&scratch.0, "Big Mod").unwrap();
        let dir = staged_package_dir(&scratch.0, "Big Mod");
        assert!(dir.join("Core/core.esp").is_file());
        assert!(dir.join("Optional/extra.esp").is_file());
    }

    /// A wrapper plus a loose sibling file is not a wrapper.
    #[test]
    fn a_directory_next_to_a_root_file_is_kept() {
        let scratch = scratch("dir-and-file");
        write_zip(
            &staged_archive_path(&scratch.0, "Mixed"),
            &[("Data Files/x.esp", b"TES3"), ("readme.txt", b"hi")],
        );

        stage(&scratch.0, "Mixed").unwrap();
        let dir = staged_package_dir(&scratch.0, "Mixed");
        assert!(dir.join("Data Files/x.esp").is_file());
        assert!(dir.join("readme.txt").is_file());
    }

    #[test]
    fn tar_gz_uploads_extract_the_same_way() {
        let scratch = scratch("targz");
        write_tar_gz(
            &staged_archive_path(&scratch.0, "Tar Mod"),
            &[("Tar Mod/tar.esp", b"TES3")],
        );

        let staged = stage(&scratch.0, "Tar Mod").unwrap();
        assert!(staged_package_dir(&scratch.0, "Tar Mod")
            .join("tar.esp")
            .is_file());
        assert_eq!(staged.plugins, vec!["tar.esp".to_string()]);
    }

    /// Also where the link is the wrapper, which would be followed and dropped.
    #[cfg(unix)]
    #[test]
    fn an_archive_with_a_link_is_refused() {
        let scratch = scratch("links");
        std::fs::create_dir_all(scratch.0.join("secret")).unwrap();
        std::fs::write(scratch.0.join("secret/admins.json"), b"{}").unwrap();
        for (link, to) in [
            ("Mod/textures/a.dds", scratch.0.join("secret/admins.json")),
            ("Mod", scratch.0.join("secret")),
        ] {
            let archive = staged_archive_path(&scratch.0, "Mod");
            std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
            let file = std::fs::File::create(&archive).unwrap();
            let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut builder = tar::Builder::new(encoder);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            builder.append_link(&mut header, link, &to).unwrap();
            builder.into_inner().unwrap().finish().unwrap();

            let refused = stage(&scratch.0, "Mod").unwrap_err();
            assert!(refused.contains(link), "{refused}");
            assert!(!staged_package_dir(&scratch.0, "Mod").exists());
            assert!(scratch.0.join("secret/admins.json").is_file());
        }
    }

    #[test]
    fn a_second_upload_of_the_same_name_replaces_the_staged_tree() {
        let scratch = scratch("replace");
        write_zip(
            &staged_archive_path(&scratch.0, "Mod"),
            &[("first.esp", b"TES3")],
        );
        stage(&scratch.0, "Mod").unwrap();

        write_zip(
            &staged_archive_path(&scratch.0, "Mod"),
            &[("second.esp", b"TES3")],
        );
        let staged = stage(&scratch.0, "Mod").unwrap();
        let dir = staged_package_dir(&scratch.0, "Mod");
        assert!(!dir.join("first.esp").exists(), "the old tree must be gone");
        assert!(dir.join("second.esp").is_file());
        assert_eq!(staged.plugins, vec!["second.esp".to_string()]);
    }

    #[test]
    fn a_second_upload_that_is_refused_leaves_the_first_as_it_was() {
        let scratch = scratch("refused-second");
        let archive = staged_archive_path(&scratch.0, "Mod");
        write_zip(&archive, &[("first.esp", b"TES3")]);
        stage(&scratch.0, "Mod").unwrap();
        let staged = staged_package_dir(&scratch.0, "Mod");

        // Not an archive, one that breaks off, and one with the game's files.
        std::fs::write(&archive, b"this is not an archive at all").unwrap();
        stage(&scratch.0, "Mod").unwrap_err();
        assert!(staged.join("first.esp").is_file());
        write_zip(&archive, &[("second.esp", b"TES3")]);
        let whole = std::fs::read(&archive).unwrap();
        std::fs::write(&archive, &whole[..whole.len() / 2]).unwrap();
        stage(&scratch.0, "Mod").unwrap_err();
        assert!(staged.join("first.esp").is_file());
        write_zip(&archive, &[("Morrowind.esm", b"TES3")]);
        stage(&scratch.0, "Mod").unwrap_err();
        assert!(staged.join("first.esp").is_file());
        assert!(!staged.join("Morrowind.esm").exists());

        // Accepted, it takes the place of the first, however it is spelled.
        let other = staged_archive_path(&scratch.0, "MOD");
        write_zip(&other, &[("second.esp", b"TES3")]);
        stage(&scratch.0, "MOD").unwrap();
        let left: Vec<_> = std::fs::read_dir(staging_dir(&scratch.0))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["MOD"]);
    }

    #[test]
    fn a_body_that_is_not_an_archive_leaves_nothing_behind() {
        let scratch = scratch("garbage");
        let archive = staged_archive_path(&scratch.0, "Junk");
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        std::fs::write(&archive, b"this is not an archive at all").unwrap();

        let error = stage(&scratch.0, "Junk").unwrap_err();
        assert!(error.contains(".zip"), "{error}");
        assert!(!archive.exists(), "the .part file must be cleaned up");
        assert!(!staged_package_dir(&scratch.0, "Junk").exists());
        // Nothing but the staging directory itself survives.
        let leftovers: Vec<_> = std::fs::read_dir(staging_dir(&scratch.0))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert!(leftovers.is_empty(), "unexpected leftovers: {leftovers:?}");
    }

    /// An archive that unpacks to nothing is refused rather than staged as an
    /// empty package that apply would then install.
    #[test]
    fn an_archive_with_no_entries_is_refused() {
        let scratch = scratch("empty");
        write_tar_gz(&staged_archive_path(&scratch.0, "Nothing"), &[]);
        let error = stage(&scratch.0, "Nothing").unwrap_err();
        assert!(error.contains("empty"), "{error}");
        assert!(!staged_package_dir(&scratch.0, "Nothing").exists());
    }

    /// An upload is stored as `<name>.part`, so its format is always decided
    /// by the magic bytes and never by a file extension. A zip with no
    /// entries starts with the end-of-central-directory signature rather than
    /// a local file header, so it does not look like a zip and is refused as
    /// one — the same answer, by a different route, as the test above.
    #[test]
    fn an_entryless_zip_does_not_look_like_an_archive() {
        let scratch = scratch("empty-zip");
        write_zip(&staged_archive_path(&scratch.0, "Nothing"), &[]);
        let error = stage(&scratch.0, "Nothing").unwrap_err();
        assert!(error.contains(".zip"), "{error}");
        assert!(!staged_package_dir(&scratch.0, "Nothing").exists());
    }

    fn within(mib: u64) -> UploadLimits {
        UploadLimits {
            not_applied: mib << 20,
            stays_free: 0,
        }
    }

    /// A small archive of this many MiB of nothing.
    fn write_bomb(path: &Path, tar: bool, mib: usize) {
        let nothing = vec![0; mib << 20];
        let files: [(&str, &[u8]); 2] = [("Bomb/a.esp", b"TES3"), ("Bomb/b.bsa", &nothing)];
        match tar {
            true => write_tar_gz(path, &files),
            false => write_zip(path, &files),
        }
    }

    fn refused(outcome: Result<StagedPackage, NotStaged>) -> NoRoom {
        match outcome {
            Err(NotStaged::NoRoom(refused)) => refused,
            other => panic!("{other:?}"),
        }
    }

    fn is_empty(folder: &Path) -> bool {
        std::fs::read_dir(folder).unwrap().next().is_none()
    }

    #[test]
    fn an_archive_that_unpacks_to_too_much_is_refused_and_leaves_nothing() {
        for tar in [false, true] {
            let scratch = scratch("bomb");
            let archive = staged_archive_path(&scratch.0, "Bomb");
            write_bomb(&archive, tar, 30);
            assert!(std::fs::metadata(&archive).unwrap().len() < 1 << 20);
            let why = refused(stage_within(&scratch.0, "Bomb", &within(20))).why;
            assert!(why.contains("at most 20 MiB"), "{why}");
            assert!(is_empty(&staging_dir(&scratch.0)));

            write_bomb(&archive, tar, 30);
            stage_within(&scratch.0, "Bomb", &within(40)).unwrap();
        }
    }

    /// A zip says how large its files are, and nothing makes it tell the truth.
    #[test]
    fn a_zip_that_says_it_is_small_is_stopped_all_the_same() {
        let scratch = scratch("lying-zip");
        let archive = staged_archive_path(&scratch.0, "Bomb");
        write_bomb(&archive, false, 30);
        let mut bytes = std::fs::read(&archive).unwrap();
        let (says, lie) = ((30u32 << 20).to_le_bytes(), 1000u32.to_le_bytes());
        let mut changed = 0;
        for at in 0..bytes.len() - 4 {
            if bytes[at..at + 4] == says {
                bytes[at..at + 4].copy_from_slice(&lie);
                changed += 1;
            }
        }
        assert!(changed > 0);
        std::fs::write(&archive, bytes).unwrap();
        stage_within(&scratch.0, "Bomb", &within(20)).unwrap_err();
        assert!(is_empty(&staging_dir(&scratch.0)));
    }

    #[test]
    fn what_is_staged_already_counts() {
        let scratch = scratch("staged-counts");
        let mut pending = crate::admin::PendingChanges::default();
        for name in ["First", "Second"] {
            write_bomb(&staged_archive_path(&scratch.0, name), true, 12);
            let staged = stage_within(&scratch.0, name, &within(20));
            if name == "First" {
                pending.upsert_staged(staged.unwrap());
                crate::admin::save_pending(&scratch.0, &pending).unwrap();
            } else {
                let why = refused(staged).why;
                assert!(why.contains("and 13 MiB of that are taken"), "{why}");
            }
        }
        assert!(!staged_package_dir(&scratch.0, "Second").exists());
    }

    #[test]
    fn unpacking_leaves_room_on_the_disk() {
        for tar in [false, true] {
            let scratch = scratch("full-disk");
            write_bomb(&staged_archive_path(&scratch.0, "Mod"), tar, 1);
            let limits = UploadLimits {
                stays_free: u64::MAX / 2,
                ..UploadLimits::default()
            };
            let refused = refused(stage_within(&scratch.0, "Mod", &limits));
            assert!(refused.disk_is_full);
            assert!(is_empty(&staging_dir(&scratch.0)));
        }
    }

    /// Each name is a file that players download, and that an apply reads.
    #[test]
    fn a_file_under_many_names_counts_for_each() {
        let scratch = scratch("hard-links");
        let archive = staged_archive_path(&scratch.0, "Mod");
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        let file = std::fs::File::create(&archive).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(5 << 20);
        header.set_mode(0o644);
        let contents = vec![0; 5 << 20];
        builder
            .append_data(&mut header, "Mod/0.bsa", &contents[..])
            .unwrap();
        for index in 1..5 {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Link);
            header.set_size(0);
            let name = format!("Mod/{index}.bsa");
            builder.append_link(&mut header, name, "Mod/0.bsa").unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
        refused(stage_within(&scratch.0, "Mod", &within(20)));
        assert!(is_empty(&staging_dir(&scratch.0)));
    }

    #[test]
    fn an_archive_containing_official_game_data_is_refused() {
        let scratch = scratch("official");
        write_zip(
            &staged_archive_path(&scratch.0, "Bundled"),
            &[
                ("Bundled/patch.esp", b"TES3"),
                ("Bundled/Data Files/Morrowind.bsa", b"bethesda bytes"),
            ],
        );

        let error = stage(&scratch.0, "Bundled").unwrap_err();
        assert_eq!(
            error,
            "Morrowind.bsa is official game data and cannot be distributed; players bring their own copy"
        );
        assert!(!staged_package_dir(&scratch.0, "Bundled").exists());
        assert!(!staged_archive_path(&scratch.0, "Bundled").exists());
    }

    #[test]
    fn every_official_file_in_a_refused_archive_is_named() {
        let scratch = scratch("official-many");
        write_tar_gz(
            &staged_archive_path(&scratch.0, "Bundled"),
            &[
                ("bloodmoon.ESM", b"x"),
                ("sub/Tribunal.bsa", b"x"),
                ("ok.esp", b"x"),
            ],
        );
        let error = stage(&scratch.0, "Bundled").unwrap_err();
        assert!(
            error.starts_with("bloodmoon.ESM is official game data"),
            "{error}"
        );
        assert!(error.contains("sub/Tribunal.bsa"), "{error}");
    }
}
