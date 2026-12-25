//! Copies of a server's world from before its scripts were changed.
//!
//! A script can spoil a world, and going back to the scripts from before brings nothing back.
//! So the first start with another set of scripts copies `server/data` before the game runs
//! ([`copy_world`]). The owner of the host puts a copy back by hand.
//!
//! **One copy for a day,** from before that day's first change, and the last seven days that
//! had one. So nobody pushes the good one out by changing scripts all evening.
//!
//! **A copy counts only when it is whole.** It is made under another name, brought to the
//! disk, and then renamed. One that is to go is renamed first.
//!
//! Scripts write in `server/data`, so everything there is read through [`OpenFolder`]. Links
//! and whatever else is neither file nor folder are left out.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, FixedOffset, Local, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::hosted_servers::{free_bytes, ROOM_TO_LEAVE};
use crate::instance_data::{lerevar_dir, replace_file};
use crate::instance_setup::{find_tes3mp_server_data_dir, OpenFolder};

const COPIES_KEPT: usize = 7;

/// A day begins at six in the morning by the host's clock, so that an evening which goes on
/// past midnight is one day.
const DAY_BEGINS: Duration = Duration::hours(6);

/// Worlds are some ten megabytes. What is larger than this is no world any more, and a
/// script could make it so.
const MOST: Size = Size {
    bytes: 4 << 30,
    entries: 200_000,
};
const DEEPEST: u32 = 16;

/// Files take up whole blocks on the disk.
const BLOCK: u64 = 4096;

const VERSION: u32 = 1;
/// The copied `server/data`, in the folder of a copy.
const COPIED: &str = "data";
/// What is known of a copy, beside it. No script writes there.
const RECORD: &str = "copy.json";
/// At the end of the name of a copy that is being made or deleted.
const UNFINISHED: &str = ".unfinished";
/// Why there is no copy from before the last change.
const WHY_NONE: &str = "why-there-is-no-copy.txt";

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    version: u32,
    /// When it was made. RFC 3339.
    at: String,
}

/// The copies that a server has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorldCopies {
    /// From when they are, the newest first. RFC 3339.
    pub from: Vec<String>,
    /// Why there is none from before the last change of scripts, where that is so.
    pub problem: Option<String>,
}

/// `data/.lerevar/scripts/worlds` of a server.
fn worlds_dir(data_dir: &Path) -> PathBuf {
    lerevar_dir(data_dir).join("scripts").join("worlds")
}

pub fn world_copies(data_dir: &Path) -> WorldCopies {
    let folder = worlds_dir(data_dir);
    let copies = whole_copies(&folder).into_iter().rev();
    WorldCopies {
        from: copies.map(|(_, at)| at.to_rfc3339()).collect(),
        problem: fs::read_to_string(folder.join(WHY_NONE)).ok(),
    }
}

/// Copies the world of the server in `tes3mp_dir`, unless there is a copy from this day.
///
/// For the start of a server whose set of scripts is another than at the last start, when
/// nothing of the last game runs any more. The server starts whatever comes of it. An error
/// is a sentence for co-admins, which [`world_copies`] has from then on. Blocking, and for
/// some time on a slow disk, until `ending` says that the host ends.
pub fn copy_world(
    data_dir: &Path,
    tes3mp_dir: &Path,
    ending: impl Fn() -> bool,
) -> Result<(), String> {
    let now = Local::now().fixed_offset();
    let free = |folder: &Path| free_bytes(folder);
    copy_world_at(data_dir, tes3mp_dir, now, &MOST, &free, &ending)
}

fn copy_world_at(
    data_dir: &Path,
    tes3mp_dir: &Path,
    now: DateTime<FixedOffset>,
    most: &Size,
    free: &dyn Fn(&Path) -> std::io::Result<u64>,
    ending: &dyn Fn() -> bool,
) -> Result<(), String> {
    let folder = worlds_dir(data_dir);
    let made = make_folder(&folder)
        .map_err(|error| NoCopy::failed("make a folder for", &folder, &error))
        .and_then(|()| {
            remove_unfinished(&folder);
            let copies = whole_copies(&folder);
            if copies.iter().any(|(_, at)| day_of(*at) == day_of(now)) {
                return Ok(());
            }
            let world = find_tes3mp_server_data_dir(tes3mp_dir).map_err(|error| NoCopy {
                why: "The host does not find the world.".to_string(),
                log: error,
            })?;
            make_copy(&world, &folder, now, most, free, ending)?;
            remove_the_oldest(&folder);
            Ok(())
        });
    let note = folder.join(WHY_NONE);
    let Err(NoCopy { why, log }) = made else {
        let _ = fs::remove_file(note);
        return Ok(());
    };
    let why = format!("There is no copy of the world from before this change of scripts. {why}");
    log::warn!("{why} {log}");
    if let Err(error) = replace_file(&note, why.as_bytes()) {
        log::warn!("Cannot write {}: {error}", note.display());
    }
    Err(why)
}

fn day_of(time: DateTime<FixedOffset>) -> NaiveDate {
    (time.naive_local() - DAY_BEGINS).date()
}

/// The copies that are whole, with their numbers, the oldest first.
fn whole_copies(folder: &Path) -> Vec<(u32, DateTime<FixedOffset>)> {
    let record_of = |number: u32| {
        let record = fs::read(folder.join(number.to_string()).join(RECORD)).ok()?;
        let record: Record = serde_json::from_slice(&record).ok()?;
        let at = DateTime::parse_from_rfc3339(&record.at).ok()?;
        (record.version == VERSION).then_some((number, at))
    };
    let mut copies: Vec<_> = names_in(folder)
        .iter()
        .filter_map(|name| name.parse().ok())
        .filter_map(record_of)
        .collect();
    copies.sort_unstable();
    copies
}

fn names_in(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

/// For this user alone, since a world has the players' data.
fn make_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

fn make_copy(
    world: &Path,
    folder: &Path,
    now: DateTime<FixedOffset>,
    most: &Size,
    free: &dyn Fn(&Path) -> std::io::Result<u64>,
    ending: &dyn Fn() -> bool,
) -> Result<(), NoCopy> {
    let open = || {
        OpenFolder::open(world).map_err(|error| NoCopy::failed("read a folder of", world, &error))
    };
    let mut looked = Walk {
        left: *most,
        ending,
    };
    looked.through(&open()?, world, None, 0)?;
    let needed = Size {
        bytes: most.bytes - looked.left.bytes,
        entries: most.entries - looked.left.entries,
    };
    let free = free(folder)
        .map_err(|error| NoCopy::failed("see how much room there is for", folder, &error))?;
    if free < needed.bytes.saturating_add(ROOM_TO_LEAVE) {
        return Err(NoCopy::because(format!(
            "The host's disk has no room for it. It takes {}, {} are to stay free, and {} are \
             free now.",
            megabytes(needed.bytes),
            megabytes(ROOM_TO_LEAVE),
            megabytes(free)
        )));
    }

    let numbers = names_in(folder);
    let numbers = numbers.iter().filter_map(|name| name.parse::<u32>().ok());
    let number = numbers.max().unwrap_or(0) + 1;
    let making = folder.join(format!("{number}{UNFINISHED}"));
    let mut copying = Walk {
        left: needed,
        ending,
    };
    let made = make_folder(&making)
        .map_err(|error| NoCopy::failed("write a file of", &making, &error))
        .and_then(|()| copying.through(&open()?, world, Some(&making.join(COPIED)), 0))
        .and_then(|()| {
            finish(&making, &folder.join(number.to_string()), now)
                .map_err(|error| NoCopy::failed("write a file of", &making, &error))
        });
    if made.is_err() {
        remove_unfinished(folder);
    }
    made
}

/// Has the copy in `making` count, once all of it is on the disk.
fn finish(making: &Path, whole: &Path, now: DateTime<FixedOffset>) -> std::io::Result<()> {
    let record = Record {
        version: VERSION,
        at: now.to_rfc3339(),
    };
    fs::write(making.join(RECORD), serde_json::to_vec(&record)?)?;
    bring_to_disk(making)?;
    fs::rename(making, whole)?;
    #[cfg(unix)]
    if let Some(folder) = whole.parent() {
        fs::File::open(folder)?.sync_all()?;
    }
    Ok(())
}

/// All of the file system at once, which a world of thousands of small files needs.
#[cfg(target_os = "linux")]
fn bring_to_disk(folder: &Path) -> std::io::Result<()> {
    Ok(rustix::fs::syncfs(fs::File::open(folder)?)?)
}

/// Only the record, as no host runs scripts here.
#[cfg(not(target_os = "linux"))]
fn bring_to_disk(folder: &Path) -> std::io::Result<()> {
    let record = fs::OpenOptions::new()
        .write(true)
        .open(folder.join(RECORD))?;
    record.sync_all()
}

fn remove_the_oldest(folder: &Path) {
    let copies = whole_copies(folder);
    let too_many = copies.len().saturating_sub(COPIES_KEPT);
    for (number, _) in &copies[..too_many] {
        let copy = folder.join(number.to_string());
        let leaving = folder.join(format!("{number}{UNFINISHED}"));
        if let Err(error) = fs::rename(&copy, leaving) {
            log::warn!("Cannot delete {}: {error}", copy.display());
        }
    }
    remove_unfinished(folder);
}

/// What a host that ended meanwhile has left, too.
fn remove_unfinished(folder: &Path) {
    for name in names_in(folder) {
        if name.ends_with(UNFINISHED) {
            let left = folder.join(name);
            if let Err(error) = fs::remove_dir_all(&left) {
                log::warn!("Cannot delete {}: {error}", left.display());
            }
        }
    }
}

/// Why there is no copy: for co-admins, and what the log has besides.
#[derive(Debug)]
struct NoCopy {
    why: String,
    log: String,
}

impl NoCopy {
    fn because(why: String) -> Self {
        let log = String::new();
        Self { why, log }
    }

    /// Scripts choose the names in a world, so the log has them quoted.
    fn failed(what: &str, path: &Path, error: &std::io::Error) -> Self {
        Self {
            why: format!("The host cannot {what} it: {error}. The host's log says where."),
            log: format!("It is {path:?}."),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Size {
    bytes: u64,
    entries: u64,
}

/// A way through a world that ends when there is more than `left`.
struct Walk<'a> {
    left: Size,
    ending: &'a dyn Fn() -> bool,
}

impl Walk<'_> {
    /// Looks at everything in `folder`, which is at `path`, and copies it to `to` if there
    /// is one.
    fn through(
        &mut self,
        folder: &OpenFolder,
        path: &Path,
        to: Option<&Path>,
        depth: u32,
    ) -> Result<(), NoCopy> {
        if depth > DEEPEST {
            return Err(NoCopy {
                why: format!("It has more than {DEEPEST} folders in each other."),
                log: format!("It is {path:?}."),
            });
        }
        self.take(BLOCK)?;
        if let Some(to) = to {
            fs::create_dir(to).map_err(|error| NoCopy::failed("write a file of", to, &error))?;
        }
        let not_read = |path: &Path, error| NoCopy::failed("read a file of", path, &error);
        for entry in folder
            .every_entry()
            .map_err(|error| not_read(path, error))?
        {
            if (self.ending)() {
                return Err(NoCopy::because("The host was about to end.".to_string()));
            }
            let entry = entry.map_err(|error| not_read(path, error))?;
            let path = path.join(&entry.name);
            let to = to.map(|to| to.join(&entry.name));
            if entry.is_dir {
                let inside = folder.folder(&entry.name);
                let inside = inside.map_err(|error| not_read(&path, error))?;
                self.through(&inside, &path, to.as_deref(), depth + 1)?;
            } else if entry.is_file {
                let bytes = match &to {
                    Some(to) => self.copy_file(folder, &entry.name, &path, to)?,
                    None => entry.bytes,
                };
                self.take(bytes)?;
            } else {
                self.take(0)?;
                if to.is_some() {
                    log::warn!("Not copied with the world, since it is no file: {path:?}");
                }
            }
        }
        Ok(())
    }

    /// How much there was in the file.
    fn copy_file(
        &self,
        folder: &OpenFolder,
        name: &std::ffi::OsStr,
        path: &Path,
        to: &Path,
    ) -> Result<u64, NoCopy> {
        use std::io::Read as _;

        let from = folder.open_file(name);
        let from = from.map_err(|error| NoCopy::failed("read a file of", path, &error))?;
        // It may be longer by now than when it was looked at.
        let mut from = from.take(self.left.bytes.saturating_add(1));
        fs::File::create_new(to)
            .and_then(|mut to| std::io::copy(&mut from, &mut to))
            .map_err(|error| NoCopy::failed("copy a file of", path, &error))
    }

    fn take(&mut self, bytes: u64) -> Result<(), NoCopy> {
        let bytes = bytes.div_ceil(BLOCK).saturating_mul(BLOCK);
        let left = self.left.bytes.checked_sub(bytes);
        match (left, self.left.entries.checked_sub(1)) {
            (Some(bytes), Some(entries)) => {
                self.left = Size { bytes, entries };
                Ok(())
            }
            _ => Err(NoCopy::because(format!(
                "It is larger than the {} or the {} files that the host copies.",
                megabytes(MOST.bytes),
                MOST.entries
            ))),
        }
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt as _};

    /// A server's folder, with a world and beside it `secret`, which scripts are not to have.
    struct Server(PathBuf);

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const PLENTY: u64 = 1 << 50;

    /// What the tests copy at most. None makes more than a few times this, so that one that
    /// fails fills no disk and no memory.
    const LITTLE: Size = Size {
        bytes: 40 * BLOCK,
        entries: 50,
    };

    impl Server {
        fn new() -> Self {
            let name = format!("lerevar-worlds-{}", uuid::Uuid::new_v4());
            let server = Self(std::env::temp_dir().join(name));
            fs::create_dir_all(server.world().join("cell")).unwrap();
            fs::create_dir_all(server.0.join("data")).unwrap();
            fs::write(server.world().join("cell/Balmora.json"), "{}").unwrap();
            fs::create_dir_all(server.0.join("secret")).unwrap();
            fs::write(server.0.join("secret/tokens"), "secret").unwrap();
            server
        }

        fn world(&self) -> PathBuf {
            self.0.join("tes3mp/server/data")
        }

        fn copies(&self) -> PathBuf {
            worlds_dir(&self.0.join("data"))
        }

        fn copy(&self, at: &str) -> Result<(), String> {
            self.copy_within(at, &LITTLE, PLENTY)
        }

        fn copy_within(&self, at: &str, most: &Size, free: u64) -> Result<(), String> {
            let at = DateTime::parse_from_rfc3339(at).unwrap();
            let (data, tes3mp) = (self.0.join("data"), self.0.join("tes3mp"));
            copy_world_at(&data, &tes3mp, at, most, &|_| Ok(free), &|| false)
        }

        fn known(&self) -> WorldCopies {
            world_copies(&self.0.join("data"))
        }

        /// The names in the folder of the copies.
        fn names(&self) -> Vec<String> {
            let mut names = names_in(&self.copies());
            names.sort_unstable();
            names
        }
    }

    #[test]
    fn there_is_one_copy_for_a_day_from_before_its_first_change() {
        let server = Server::new();
        let evening = [
            ("2026-12-24T20:00:00+01:00", "before"),
            ("2026-12-24T23:59:00+01:00", "later"),
            ("2026-12-25T05:59:00+01:00", "past midnight"),
            ("2026-12-25T06:00:00+01:00", "the next day"),
        ];
        for (at, world) in evening {
            fs::write(server.world().join("world.json"), world).unwrap();
            server.copy(at).unwrap();
        }
        let copied = |number: u32| {
            let copy = server.copies().join(number.to_string());
            fs::read_to_string(copy.join("data/world.json")).unwrap()
        };
        assert_eq!(server.names(), ["1", "2"]);
        assert_eq!([copied(1), copied(2)], ["before", "the next day"]);
        assert_eq!(server.known().from, [evening[3].0, evening[0].0]);
        assert_eq!(server.known().problem, None);
        let mode = fs::metadata(server.copies()).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);
    }

    #[test]
    fn the_last_seven_are_kept() {
        let server = Server::new();
        for day in 1..=9 {
            server.copy(&format!("2026-12-0{day}T20:00:00Z")).unwrap();
        }
        assert_eq!(server.names(), ["3", "4", "5", "6", "7", "8", "9"]);
    }

    /// As after a power cut in the middle of copying, or of deleting.
    #[test]
    fn what_is_not_whole_is_no_copy_and_goes() {
        let server = Server::new();
        let half = server.copies().join("4.unfinished");
        fs::create_dir_all(half.join("data")).unwrap();
        let record = r#"{"version": 1, "at": "2026-12-24T20:00:00Z"}"#;
        fs::write(half.join(RECORD), record).unwrap();
        assert_eq!(server.known(), WorldCopies::default());
        server.copy("2026-12-24T21:00:00Z").unwrap();
        assert_eq!(server.names(), ["1"]);
        assert_eq!(server.known().from, ["2026-12-24T21:00:00+00:00"]);
    }

    #[test]
    fn a_link_or_a_pipe_in_a_world_is_left_out() {
        let server = Server::new();
        let world = server.world();
        symlink(server.0.join("secret/tokens"), world.join("file")).unwrap();
        symlink(server.0.join("secret"), world.join("folder")).unwrap();
        let pipe = std::process::Command::new("mkfifo")
            .arg(world.join("pipe"))
            .status();
        assert!(pipe.unwrap().success());
        let copy = server.copies().join("1/data");
        let server = std::sync::Arc::new(server);
        let (tell, told) = std::sync::mpsc::channel();
        let copying = server.clone();
        std::thread::spawn(move || tell.send(copying.copy("2026-12-24T20:00:00Z")));
        // Whoever opened the pipe as a file would wait for ever.
        let copied = told.recv_timeout(std::time::Duration::from_secs(60));
        assert_eq!(copied, Ok(Ok(())));
        assert_eq!(names_in(&copy), ["cell"]);
        assert_eq!(names_in(&copy.join("cell")), ["Balmora.json"]);
    }

    /// Whoever wants no copy could otherwise have one that lacks what counts.
    #[test]
    fn a_copy_that_would_lack_something_is_none() {
        let server = Server::new();
        let cell = server.world().join("cell");
        // Its files can be listed and not looked at. Nobody keeps that from root.
        fs::set_permissions(&cell, fs::Permissions::from_mode(0o400)).unwrap();
        let is_root = fs::metadata(cell.join("Balmora.json")).is_ok();
        let refused = server.copy("2026-12-24T20:00:00Z");
        fs::set_permissions(&cell, fs::Permissions::from_mode(0o700)).unwrap();
        if !is_root {
            assert!(refused.unwrap_err().contains("cannot read a file"));
            assert_eq!(server.known().from, [""; 0]);
        }
    }

    #[test]
    fn a_world_without_bounds_is_not_copied() {
        let server = Server::new();
        let mut deep = server.world();
        let at = "2026-12-24T20:00:00Z";
        // With two folders and the file that is there already.
        let large = usize::try_from(LITTLE.bytes - 3 * BLOCK).unwrap();
        fs::write(deep.join("large"), vec![1; large + 1]).unwrap();
        let refused = server.copy(at).unwrap_err();
        assert!(refused.contains("larger than"), "{refused}");
        let few = |entries| Size { entries, ..LITTLE };
        fs::write(deep.join("large"), "").unwrap();
        assert!(server.copy_within(at, &few(3), PLENTY).is_err());
        assert!(server.copy_within(at, &few(4), PLENTY).is_ok());

        for _ in 0..=DEEPEST {
            deep.push("in");
        }
        fs::create_dir_all(&deep).unwrap();
        let refused = server.copy_within("2026-12-26T20:00:00Z", &few(50), PLENTY);
        assert!(refused.unwrap_err().contains("in each other"));
        assert_eq!(server.known().from.len(), 1);
    }

    /// It may have grown since it was looked at.
    #[test]
    fn copying_itself_stops_at_the_size_that_it_was_told() {
        let server = Server::new();
        let to = server.0.join("copy");
        fs::write(server.world().join("large"), vec![1; 40_000]).unwrap();
        let left = Size {
            bytes: 4 * BLOCK,
            entries: 50,
        };
        let mut walk = Walk {
            left,
            ending: &|| false,
        };
        let world = OpenFolder::open(&server.world()).unwrap();
        let copied = walk.through(&world, &server.world(), Some(&to), 0);
        assert!(copied.unwrap_err().why.contains("larger than"));
        assert!(fs::metadata(to.join("large")).unwrap().len() <= left.bytes + 1);
    }

    #[test]
    fn a_disk_without_room_is_said_until_there_is_a_copy() {
        let server = Server::new();
        let at = "2026-12-24T20:00:00Z";
        // Two folders and a file.
        let needed = 3 * BLOCK + ROOM_TO_LEAVE;
        let refused = server.copy_within(at, &LITTLE, needed - 1).unwrap_err();
        assert!(refused.contains("no room"), "{refused}");
        assert_eq!(server.known().problem, Some(refused));
        assert_eq!(server.names(), [WHY_NONE]);
        server.copy_within(at, &LITTLE, needed).unwrap();
        assert_eq!(server.known().problem, None);
        assert_eq!(server.names(), ["1"]);
    }

    #[test]
    fn a_host_that_ends_waits_for_no_copy() {
        let server = Server::new();
        let refused = copy_world(&server.0.join("data"), &server.0.join("tes3mp"), || true);
        assert!(refused.unwrap_err().contains("about to end"));
        assert_eq!(server.names(), [WHY_NONE]);
    }
}
