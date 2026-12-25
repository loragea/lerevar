//! When a removed server may be deleted for good, and how that is done.
//!
//! **What is deleted** is what lies in `<rootPath>/.making/`, and nothing else. A
//! server's folder is moved there first, if it is one: of a link only the link goes.
//! Links in it are deleted and never followed, and a folder that a disk is mounted
//! in is left alone.
//!
//! **When** depends on the clock, which may be wrong. A Raspberry Pi has none of its
//! own and starts in the past, and a virtual machine can wake up in another year. So
//! what the clock says is held against the time this process has run, and what a
//! server's entry says against when its files were last written.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::{DateTime, Duration, Utc};

use crate::instance_setup::OpenFolder;

/// How long a removed server is kept, in days.
pub const KEPT_DAYS: i64 = 30;

/// A server that was made less than this many days ago holds no world to speak of.
const FRESH_DAYS: i64 = 1;

/// The time, as far as it can be known.
pub(super) struct Clock {
    at_start: DateTime<Utc>,
    started: Instant,
}

/// The clock may have been set since this process started. The time is between these
/// two, if it was right either then or now.
#[derive(Debug, Clone, Copy)]
pub(super) struct Now {
    pub earliest: DateTime<Utc>,
    pub latest: DateTime<Utc>,
}

impl Clock {
    pub fn start() -> Self {
        Self {
            at_start: Utc::now(),
            started: Instant::now(),
        }
    }

    pub fn now(&self) -> Now {
        Self::between(self.at_start, self.started.elapsed(), Utc::now())
    }

    fn between(at_start: DateTime<Utc>, ran: std::time::Duration, clock: DateTime<Utc>) -> Now {
        let ran = Duration::from_std(ran).unwrap_or_default();
        let counted = at_start.checked_add_signed(ran).unwrap_or(at_start);
        Now {
            earliest: clock.min(counted),
            latest: clock.max(counted),
        }
    }
}

/// What is known of a removed server's times.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Times {
    pub created: Option<DateTime<Utc>>,
    pub removed: Option<DateTime<Utc>>,
    /// When its files were last written.
    pub used: Option<DateTime<Utc>>,
}

/// From when on a server that has been removed may be deleted for good, and whether
/// that is so now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MayGo {
    pub from: DateTime<Utc>,
    pub now: bool,
}

/// `None` for a server that has not been removed.
pub(super) fn may_go(times: Times, now: Now) -> Option<MayGo> {
    let removed = times.removed?;
    // It was in use until then at least, whatever its entry says. A time that is
    // still to come counts as now.
    let out_of_use = [times.created, times.used].into_iter().flatten();
    let out_of_use = out_of_use.fold(removed, DateTime::max).min(now.earliest);

    let fresh = times.created.is_some_and(|created| {
        let last = [Some(removed), times.used, Some(now.latest)];
        let mut last = last.into_iter().flatten();
        // Before it was made there was no clock to trust. And a world that is older
        // than its entry is one that an owner has put on the list.
        created <= now.earliest
            && removed >= created
            && last.all(|time| (time - created).num_days().abs() < FRESH_DAYS)
    });
    if fresh {
        return Some(MayGo {
            from: removed,
            now: true,
        });
    }
    let kept = Duration::days(KEPT_DAYS);
    Some(MayGo {
        from: out_of_use.checked_add_signed(kept).unwrap_or(out_of_use),
        now: (now.earliest - out_of_use).num_days() >= KEPT_DAYS,
    })
}

/// The most files that are looked at for the time when a server was last used.
const MOST_FILES: usize = 1_000_000;

/// When one of `files` was last written, or anything in the folders among them and
/// one level further down.
pub(super) fn last_written(files: &[PathBuf]) -> Option<DateTime<Utc>> {
    last_written_of(files, MOST_FILES)
}

/// A server with more than `most` files counts as written now, and is kept: nobody
/// knows what else there is.
fn last_written_of(files: &[PathBuf], most: usize) -> Option<DateTime<Utc>> {
    fn newest(folder: &OpenFolder, levels: u32, left: &mut usize) -> Option<DateTime<Utc>> {
        let mut last = None;
        for entry in folder.entries().ok()? {
            let Some(fewer) = left.checked_sub(1) else {
                return Some(Utc::now());
            };
            *left = fewer;
            last = last.max(entry.modified);
            if levels > 1 && entry.is_dir {
                // Scripts write here, and could have put a link there by now.
                if let Ok(folder) = folder.folder(&entry.name) {
                    last = last.max(newest(&folder, levels - 1, left));
                }
            }
        }
        last
    }
    let mut left = most;
    let mut last = None;
    for path in files {
        // The folder itself may be a link.
        let Ok(about) = std::fs::metadata(path) else {
            continue;
        };
        last = last.max(about.modified().ok().map(DateTime::from));
        if let Ok(folder) = OpenFolder::open(path) {
            last = last.max(newest(&folder, 2, &mut left));
        }
    }
    last
}

/// `<rootPath>/.making/`: servers that are not whole, because they are being made or
/// deleted. Whatever is there when the daemon starts was left by one that was
/// stopped, and is deleted.
#[derive(Clone)]
pub(crate) struct MakingFolder(PathBuf);

impl MakingFolder {
    pub fn in_folder(root_path: &Path) -> Self {
        Self(root_path.join(".making"))
    }

    /// Whether there is one, which must be a folder. A link would have the daemon
    /// delete what is somewhere else.
    pub fn exists(&self) -> Result<bool, String> {
        let shown = self.0.display();
        match std::fs::symlink_metadata(&self.0) {
            Ok(about) if about.is_dir() => Ok(true),
            Ok(_) => Err(format!(
                "{shown} has to be a folder of this host's own, and is not one."
            )),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!("Cannot look at {shown}: {error}")),
        }
    }

    /// What is in it now.
    pub fn left_behind(&self) -> Result<Vec<PathBuf>, String> {
        if !self.exists()? {
            return Ok(Vec::new());
        }
        let failed = |error: std::io::Error| format!("Cannot read {}: {error}", self.0.display());
        let entries = std::fs::read_dir(&self.0).map_err(failed)?;
        let paths = entries.map(|entry| entry.map(|entry| entry.path()));
        paths.collect::<Result<_, _>>().map_err(failed)
    }

    /// A path in it that nothing has, for the server `name`.
    pub fn place_for(&self, name: &str) -> Result<PathBuf, String> {
        if !self.exists()? {
            std::fs::create_dir(&self.0)
                .map_err(|error| format!("Cannot make {}: {error}", self.0.display()))?;
        }
        Ok(self.0.join(format!("{name}-{}", uuid::Uuid::new_v4())))
    }
}

/// Deletes `path`, which must be in `.making/`. Of a link the link goes.
pub(crate) fn delete(making: &MakingFolder, path: &Path) -> Result<(), String> {
    let failed = |error: String| format!("Cannot delete {}: {error}", path.display());
    let in_there = path.parent() == Some(&making.0) && path.file_name().is_some();
    if !in_there || !making.exists()? {
        return Err(failed("it is not in the folder for that".to_string()));
    }
    let about = match std::fs::symlink_metadata(path) {
        Ok(about) => about,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(failed(error.to_string())),
    };
    if !about.is_dir() {
        return std::fs::remove_file(path).map_err(|error| failed(error.to_string()));
    }
    refuse_mounts(path).map_err(failed)?;
    // Neither follows links.
    if std::fs::remove_dir_all(path).is_ok() {
        return Ok(());
    }
    let _ = open_up(path);
    std::fs::remove_dir_all(path).map_err(|error| failed(error.to_string()))
}

/// Lets this user delete what is in the folders below `folder`: nothing can be
/// taken out of one that is read-only, and mods are often unpacked like that.
///
/// A folder is held before its rights are changed, and what is in it is reached through
/// that. So a link that is put in its place meanwhile has no other folder opened up.
#[cfg(target_os = "linux")]
fn open_up(folder: &Path) -> std::io::Result<()> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    let mut options = std::fs::OpenOptions::new();
    // One that this user may not read can be held like this too.
    let flags = libc::O_PATH | libc::O_NOFOLLOW | libc::O_DIRECTORY;
    let held = options.read(true).custom_flags(flags).open(folder)?;
    let folder = PathBuf::from(format!("/proc/self/fd/{}", held.as_raw_fd()));
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
    for entry in std::fs::read_dir(&folder)? {
        let entry = entry?;
        // Of a link this is the link's own kind.
        if entry.file_type()?.is_dir() {
            open_up(&entry.path())?;
        }
    }
    Ok(())
}

/// Only a host on Linux deletes servers.
#[cfg(not(target_os = "linux"))]
fn open_up(_: &Path) -> std::io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

/// Refuses a folder that another disk is mounted in, whose files are not the
/// server's to take along.
pub(super) fn refuse_mounts(folder: &Path) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let folder = folder.canonicalize().map_err(|error| error.to_string())?;
    let mounts = std::fs::read_to_string("/proc/self/mountinfo")
        .map_err(|error| format!("cannot read what is mounted: {error}"))?;
    match mounted_in(&mounts, &folder) {
        None => Ok(()),
        Some(mount) => Err(format!(
            "something is mounted at {}, which is not deleted with it",
            mount.display()
        )),
    }
}

/// The first mount at or below `folder` in a `mountinfo`, whose fifth field is where
/// it is mounted.
fn mounted_in(mounts: &str, folder: &Path) -> Option<PathBuf> {
    let points = mounts
        .lines()
        .filter_map(|line| line.split(' ').nth(4))
        .map(|escaped| {
            let spaces = escaped.replace("\\040", " ").replace("\\011", "\t");
            PathBuf::from(spaces.replace("\\012", "\n").replace("\\134", "\\"))
        });
    points.into_iter().find(|point| point.starts_with(folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        format!("{text}:00Z").parse().unwrap()
    }

    fn now(text: &str) -> Now {
        Now {
            earliest: at(text),
            latest: at(text),
        }
    }

    fn removed(created: &str, removed: &str, used: &str) -> Times {
        let time = |text: &str| (!text.is_empty()).then(|| at(text));
        Times {
            created: time(created),
            removed: time(removed),
            used: time(used),
        }
    }

    #[test]
    fn a_world_is_kept_for_thirty_whole_days() {
        let times = removed("2026-01-01T00:00", "2026-03-01T12:00", "2026-02-20T00:00");
        let early = may_go(times, now("2026-03-31T11:59")).unwrap();
        assert!(!early.now);
        assert_eq!(early.from, at("2026-03-31T12:00"));
        assert!(may_go(times, now("2026-03-31T12:00")).unwrap().now);
        // An owner who wrote the entry gave no other time.
        let bare = removed("", "2026-03-01T12:00", "");
        assert!(!may_go(bare, now("2026-03-31T11:59")).unwrap().now);
        assert!(may_go(bare, now("2026-03-31T12:00")).unwrap().now);
        assert_eq!(may_go(removed("", "", ""), now("2026-03-31T12:00")), None);
    }

    #[test]
    fn a_server_of_the_same_day_may_go_at_once() {
        let times = removed("2026-03-01T12:00", "2026-03-01T13:00", "2026-03-01T12:30");
        assert!(may_go(times, now("2026-03-02T11:59")).unwrap().now);
        assert!(!may_go(times, now("2026-03-02T12:00")).unwrap().now);
        // Its entry is new and its world is not, or was played on after that.
        for used in ["2025-11-20T21:00", "2026-03-02T12:00", "2026-04-01T00:00"] {
            let times = Times {
                used: Some(at(used)),
                ..times
            };
            assert!(!may_go(times, now("2026-03-01T14:00")).unwrap().now);
        }
        // It cannot have been removed before it was made.
        let odd = removed("2026-03-01T12:00", "2026-01-01T00:00", "");
        assert!(!may_go(odd, now("2026-03-01T13:00")).unwrap().now);
    }

    #[test]
    fn a_removal_still_to_come_counts_as_one_of_now() {
        let times = removed("2026-01-01T00:00", "2027-01-01T00:00", "");
        let kept = may_go(times, now("2026-03-01T00:00")).unwrap();
        assert!(!kept.now);
        assert_eq!(kept.from, at("2026-03-31T00:00"));
        // And one that was made in the future is not a fresh one.
        let times = removed("2027-01-01T00:00", "2027-01-01T00:00", "");
        assert!(!may_go(times, now("2026-03-01T00:00")).unwrap().now);
    }

    /// The clock of a machine without a battery, which starts in 1970.
    #[test]
    fn a_removal_noted_by_a_clock_that_was_behind_counts_from_the_last_use() {
        let times = removed("2026-01-01T00:00", "1970-01-01T00:01", "2026-03-01T00:00");
        assert!(!may_go(times, now("2026-03-02T00:00")).unwrap().now);
        assert!(!may_go(times, now("2026-03-30T23:00")).unwrap().now);
        assert!(may_go(times, now("2026-03-31T00:00")).unwrap().now);
    }

    #[test]
    fn a_clock_that_jumps_makes_nothing_deletable() {
        let hour = std::time::Duration::from_secs(3600);
        let old = removed("2026-01-01T00:00", "2026-03-01T00:00", "");
        let ahead = Clock::between(at("2026-03-01T00:00"), hour, at("2027-03-01T00:00"));
        assert!(!may_go(old, ahead).unwrap().now);
        // Back to the day the server was made.
        let back = Clock::between(at("2026-03-01T01:00"), hour, at("2026-01-01T01:00"));
        assert!(!may_go(old, back).unwrap().now);
        let fresh_by_the_clock = removed("2026-01-01T00:00", "2026-01-01T00:30", "");
        assert!(!may_go(fresh_by_the_clock, back).unwrap().now);
        // While it goes as it should, it is the clock that counts.
        let right = Clock::between(
            at("2026-03-01T00:00"),
            24 * 31 * hour,
            at("2026-04-01T00:00"),
        );
        assert!(may_go(old, right).unwrap().now);
    }

    /// Its scripts can fill a server's folder with files.
    #[test]
    fn a_server_with_too_many_files_counts_as_used_now() {
        let name = format!("lerevar-last-written-{}", uuid::Uuid::new_v4());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(folder.join("cell")).unwrap();
        let old: std::time::SystemTime = at("2026-03-01T00:00").into();
        for file in ["a", "cell/b"] {
            let file = std::fs::File::create(folder.join(file)).unwrap();
            file.set_modified(old).unwrap();
        }
        let newest: DateTime<Utc> = at("2026-03-02T00:00");
        let file = std::fs::File::create(folder.join("cell/c")).unwrap();
        file.set_modified(newest.into()).unwrap();
        #[cfg(unix)]
        for path in [folder.join("cell"), folder.clone()] {
            std::fs::File::open(path)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        let before = Utc::now();
        let looked =
            [4, 3].map(|most| last_written_of(std::slice::from_ref(&folder), most).unwrap());
        std::fs::remove_dir_all(&folder).unwrap();
        #[cfg(unix)]
        assert_eq!(looked[0], newest);
        assert!(looked[0] < before && looked[1] >= before);
    }

    #[test]
    fn a_mount_in_a_folder_is_found() {
        let mounts = "22 1 0:21 / /proc rw - proc proc rw\n\
                      30 1 8:1 / /srv/my\\040host/friday/data rw - ext4 /dev/sdb1 rw\n";
        let found = |folder: &str| mounted_in(mounts, Path::new(folder));
        assert!(found("/srv/my host/friday").is_some());
        assert!(found("/srv/my host/friday/data").is_some());
        assert_eq!(found("/srv/my host/fri"), None);
        assert_eq!(found("/srv/my host/sunday"), None);
    }

    #[cfg(unix)]
    mod on_disk {
        use super::super::*;
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        struct Folder(PathBuf);

        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        fn folder() -> Folder {
            let name = format!("lerevar-deletion-{}", uuid::Uuid::new_v4());
            let folder = Folder(std::env::temp_dir().join(name));
            std::fs::create_dir_all(folder.0.join("precious")).unwrap();
            std::fs::write(folder.0.join("precious/world"), "years of play").unwrap();
            folder
        }

        fn is_whole(folder: &Folder) -> bool {
            folder.0.join("precious/world").is_file()
        }

        #[test]
        fn nothing_a_link_leads_to_is_deleted() {
            let folder = folder();
            let making = MakingFolder::in_folder(&folder.0);
            let place = making.place_for("friday").unwrap();
            std::fs::create_dir_all(place.join("data/mods")).unwrap();
            symlink(folder.0.join("precious"), place.join("data/mods/link")).unwrap();
            symlink(folder.0.join("precious/world"), place.join("file")).unwrap();
            delete(&making, &place).unwrap();
            assert!(!place.exists());

            let link = making.place_for("friday").unwrap();
            symlink(folder.0.join("precious"), &link).unwrap();
            delete(&making, &link).unwrap();
            assert!(std::fs::symlink_metadata(&link).is_err());
            assert!(is_whole(&folder));
        }

        #[test]
        fn nothing_outside_its_folder_is_deleted() {
            let folder = folder();
            let making = MakingFolder::in_folder(&folder.0);
            making.place_for("friday").unwrap();
            let precious = folder.0.join("precious");
            for path in [
                precious.clone(),
                folder.0.join(".making/../precious"),
                folder.0.join(".making/.."),
                folder.0.join(".making"),
            ] {
                assert!(delete(&making, &path).is_err(), "{}", path.display());
            }
            assert!(is_whole(&folder));

            // Nor through a folder that is not one.
            std::fs::remove_dir(folder.0.join(".making")).unwrap();
            symlink(&precious, folder.0.join(".making")).unwrap();
            assert!(making.left_behind().is_err());
            assert!(making.place_for("friday").is_err());
            assert!(delete(&making, &folder.0.join(".making/world")).is_err());
            assert!(is_whole(&folder));
        }

        #[test]
        fn a_read_only_mod_does_not_keep_a_server_from_being_deleted() {
            let folder = folder();
            let making = MakingFolder::in_folder(&folder.0);
            let place = making.place_for("friday").unwrap();
            let closed = place.join("data/mod");
            std::fs::create_dir_all(&closed).unwrap();
            std::fs::write(closed.join("a.esp"), "").unwrap();
            symlink(folder.0.join("precious"), place.join("link")).unwrap();
            let mode = |mode| std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(&closed, mode(0o500)).unwrap();
            std::fs::set_permissions(folder.0.join("precious"), mode(0o500)).unwrap();
            delete(&making, &place).unwrap();
            assert!(!place.exists());
            // The rights of what a link leads to are left alone too.
            let kept = std::fs::metadata(folder.0.join("precious")).unwrap();
            assert_eq!(kept.permissions().mode() & 0o777, 0o500);
            // Nor if the link was a folder when it was looked at.
            let link = folder.0.join("link");
            symlink(folder.0.join("precious"), &link).unwrap();
            assert!(open_up(&link).is_err());
            let kept = std::fs::metadata(folder.0.join("precious")).unwrap();
            assert_eq!(kept.permissions().mode() & 0o777, 0o500);
            std::fs::set_permissions(folder.0.join("precious"), mode(0o700)).unwrap();
        }
    }
}
