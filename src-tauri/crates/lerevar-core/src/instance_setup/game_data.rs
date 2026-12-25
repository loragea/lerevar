//! The folders that the scripts of a game server write to, and how Lerevar reads and
//! writes there without lending them its rights.
//!
//! Scripts are programs, by whoever wrote them, and a host keeps files that they are not
//! to have: the co-admins' tokens, another server's password. A link would have Lerevar
//! read or overwrite such a file for them. So everything in there is opened from the
//! folder on and one step at a time ([`OpenFolder`]). A look at the path beforehand is
//! not enough, since a script can put something else there right after it.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{Error, Read as _, Result, Write as _};
use std::path::Path;

use chrono::{DateTime, Utc};

/// A folder that is held open, so that it stays the same one whatever is put in its
/// place. Nothing that is opened in it is behind a link.
pub(crate) struct OpenFolder(system::Folder);

/// What there is in a folder. A link is neither followed nor a folder nor a file.
pub(crate) struct Entry {
    pub name: std::ffi::OsString,
    pub is_dir: bool,
    pub is_file: bool,
    pub bytes: u64,
    pub modified: Option<DateTime<Utc>>,
}

impl OpenFolder {
    /// Opens the folder at `path`. That one may be a link, and so may those above it:
    /// owners put a world on another disk like that. So nothing in `path` can be of a
    /// script's making.
    pub fn open(path: &Path) -> Result<Self> {
        system::Folder::open(path).map(Self)
    }

    /// The folder `name` in this one.
    pub fn folder(&self, name: &OsStr) -> Result<Self> {
        self.0.folder(name).map(Self)
    }

    /// The same, made if there is nothing of that name.
    pub fn make_folder(&self, name: &OsStr) -> Result<Self> {
        self.0.make_folder(name)?;
        self.folder(name)
    }

    /// What there is in it, each with the time when it was last written.
    pub fn entries(&self) -> Result<impl Iterator<Item = Entry> + '_> {
        Ok(self.0.entries()?.flatten())
    }

    /// The same, for those who have to know when there is something that cannot be looked
    /// at.
    pub fn every_entry(&self) -> Result<impl Iterator<Item = Result<Entry>> + '_> {
        self.0.entries()
    }

    /// The file `name`, to read from. Refuses what is no file.
    pub fn open_file(&self, name: &OsStr) -> Result<File> {
        let file = self.0.open_to_read(name)?;
        match file.metadata()?.is_file() {
            true => Ok(file),
            false => Err(Error::other("it is no file")),
        }
    }

    /// What the file `name` holds, or `None` if there is nothing of that name. Refuses
    /// one that holds more than `limit` bytes, and what is no file at all.
    pub fn read(&self, name: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let file = match self.open_file(name.as_ref()) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut contents = Vec::new();
        // It can grow while it is read.
        file.take(limit + 1).read_to_end(&mut contents)?;
        if contents.len() as u64 > limit {
            return Err(Error::other(format!("it is larger than {limit} bytes")));
        }
        Ok(Some(contents))
    }

    /// Puts a file with `contents` in the place of whatever is called `name`, unless that
    /// is a folder. It is written beside and then renamed, so nobody reads half of it,
    /// and of a link the link goes.
    pub fn replace(&self, name: &str, contents: &[u8]) -> Result<()> {
        // Two writers at once each have a file of their own.
        let beside = format!("{name}.{}.tmp", uuid::Uuid::new_v4());
        let mut file = self.0.create(&beside)?;
        let written = file.write_all(contents).and_then(|()| file.sync_all());
        drop(file);
        let replaced = written.and_then(|()| self.0.rename(&beside, name));
        if replaced.is_err() {
            let _ = self.0.remove_file(&beside);
        }
        replaced
    }

    /// Removes the file `name`, and of a link the link.
    pub fn remove_file(&self, name: &str) -> Result<()> {
        self.0.remove_file(name)
    }

    /// Whether some program has the file `name` open to write to it. Only Linux tells, and
    /// not on every file system.
    pub fn is_being_written(&self, name: &str) -> bool {
        #[cfg(target_os = "linux")]
        return self.0.open_to_read(name.as_ref()).is_ok_and(|file| {
            use std::os::fd::AsRawFd as _;
            /// libc has it for few systems only.
            const F_SETSIG: libc::c_int = 10;
            let fd = file.as_raw_fd();
            // The system grants this lease on a file only while nobody has it open for
            // writing, and it goes with `file`. Whoever opens the file for writing until
            // then has the system send this process a signal: one that does nothing, in
            // the place of SIGIO, which would end it.
            // SAFETY: the descriptor is open, and the calls take no memory of ours.
            let leased = unsafe {
                if libc::fcntl(fd, F_SETSIG, libc::SIGURG) != 0 {
                    return false;
                }
                libc::fcntl(fd, libc::F_SETLEASE, libc::F_RDLCK)
            };
            leased != 0 && Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
        });
        #[cfg(not(target_os = "linux"))]
        {
            let _ = name;
            false
        }
    }
}

#[cfg(unix)]
mod system {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io::Result;
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;

    use chrono::DateTime;
    use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};

    use super::Entry;

    pub struct Folder(OwnedFd);

    const FOLDER: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC);

    impl Folder {
        pub fn open(path: &Path) -> Result<Self> {
            Ok(Self(fs::open(path, FOLDER, Mode::empty())?))
        }

        pub fn folder(&self, name: &OsStr) -> Result<Self> {
            let flags = FOLDER | OFlags::NOFOLLOW;
            Ok(Self(fs::openat(&self.0, name, flags, Mode::empty())?))
        }

        pub fn make_folder(&self, name: &OsStr) -> Result<()> {
            match fs::mkdirat(&self.0, name, Mode::from_raw_mode(0o777)) {
                Err(error) if error != rustix::io::Errno::EXIST => Err(error.into()),
                _ => Ok(()),
            }
        }

        pub fn entries(&self) -> Result<impl Iterator<Item = Result<Entry>> + '_> {
            let entries = Dir::read_from(&self.0)?.filter(|entry| {
                let name = entry.as_ref().map(|entry| entry.file_name().to_bytes());
                !matches!(name, Ok(b"." | b".."))
            });
            Ok(entries.map(|entry| {
                let entry = entry?;
                let name = entry.file_name();
                let about = fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
                let kind = FileType::from_raw_mode(about.st_mode);
                // Not of the same width everywhere.
                #[allow(clippy::unnecessary_cast)]
                let modified = (about.st_mtime as i64, about.st_mtime_nsec as u32);
                Ok(Entry {
                    name: OsStr::from_bytes(name.to_bytes()).to_os_string(),
                    is_dir: kind == FileType::Directory,
                    is_file: kind == FileType::RegularFile,
                    bytes: u64::try_from(about.st_size).unwrap_or(0),
                    modified: DateTime::from_timestamp(modified.0, modified.1),
                })
            }))
        }

        pub fn open_to_read(&self, name: &OsStr) -> Result<File> {
            // Without waiting, or a pipe would hold this up until somebody writes to it.
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            Ok(fs::openat(&self.0, name, flags, Mode::empty())?.into())
        }

        pub fn create(&self, name: &str) -> Result<File> {
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
            Ok(fs::openat(&self.0, name, flags, Mode::from_raw_mode(0o666))?.into())
        }

        pub fn rename(&self, from: &str, to: &str) -> Result<()> {
            Ok(fs::renameat(&self.0, from, &self.0, to)?)
        }

        pub fn remove_file(&self, name: &str) -> Result<()> {
            Ok(fs::unlinkat(&self.0, name, AtFlags::empty())?)
        }
    }
}

/// By its path. Here a game server runs with the rights of the app that started it, and
/// so a script needs no link to get at a file. Links are not followed all the same, but
/// for one that is made in the moment between the look and the use.
#[cfg(not(unix))]
mod system {
    use std::ffi::OsStr;
    use std::fs::{self, File, OpenOptions};
    use std::io::{Error, Result};
    use std::path::{Path, PathBuf};

    use super::Entry;

    pub struct Folder(PathBuf);

    impl Folder {
        pub fn open(path: &Path) -> Result<Self> {
            match fs::metadata(path)?.is_dir() {
                true => Ok(Self(path.to_path_buf())),
                false => Err(Error::other("it is no folder")),
            }
        }

        pub fn folder(&self, name: &OsStr) -> Result<Self> {
            let path = self.0.join(name);
            match fs::symlink_metadata(&path)?.is_dir() {
                true => Ok(Self(path)),
                false => Err(Error::other("it is no folder, or a link to one")),
            }
        }

        pub fn make_folder(&self, name: &OsStr) -> Result<()> {
            match fs::create_dir(self.0.join(name)) {
                Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => Err(error),
                _ => Ok(()),
            }
        }

        pub fn entries(&self) -> Result<impl Iterator<Item = Result<Entry>> + '_> {
            Ok(fs::read_dir(&self.0)?.map(|entry| {
                let entry = entry?;
                // Of a link this is the link's own.
                let about = entry.metadata()?;
                Ok(Entry {
                    name: entry.file_name(),
                    is_dir: about.is_dir(),
                    is_file: about.is_file(),
                    bytes: about.len(),
                    modified: about.modified().ok().map(Into::into),
                })
            }))
        }

        pub fn open_to_read(&self, name: &OsStr) -> Result<File> {
            let path = self.0.join(name);
            match fs::symlink_metadata(&path)?.is_file() {
                true => File::open(path),
                false => Err(Error::other("it is no file, or a link to one")),
            }
        }

        pub fn create(&self, name: &str) -> Result<File> {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            options.open(self.0.join(name))
        }

        pub fn rename(&self, from: &str, to: &str) -> Result<()> {
            fs::rename(self.0.join(from), self.0.join(to))
        }

        pub fn remove_file(&self, name: &str) -> Result<()> {
            fs::remove_file(self.0.join(name))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `data`, which scripts write to, and beside it `secret`, which they are not to have.
    fn scratch() -> Scratch {
        let name = format!("lerevar-game-data-{}", uuid::Uuid::new_v4());
        let scratch = Scratch(std::env::temp_dir().join(name));
        std::fs::create_dir_all(scratch.0.join("data")).unwrap();
        std::fs::create_dir_all(scratch.0.join("secret")).unwrap();
        std::fs::write(scratch.0.join("secret/tokens"), "secret").unwrap();
        scratch
    }

    #[test]
    fn a_file_is_replaced_and_not_overwritten() {
        let scratch = scratch();
        let (data, secret) = (scratch.0.join("data"), scratch.0.join("secret/tokens"));
        std::fs::hard_link(&secret, data.join("list")).unwrap();
        let folder = OpenFolder::open(&data).unwrap();
        folder.replace("list", b"new").unwrap();
        folder.replace("other", b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "secret");
        for name in ["list", "other"] {
            assert_eq!(std::fs::read_to_string(data.join(name)).unwrap(), "new");
        }
        std::fs::create_dir_all(data.join("folder/in the way")).unwrap();
        assert!(folder.replace("folder", b"new").is_err());
        assert_eq!(std::fs::read_dir(&data).unwrap().count(), 3);
    }

    /// A script that writes a log at the wrong moment must not end the daemon.
    #[cfg(target_os = "linux")]
    #[test]
    fn whoever_opens_a_file_that_is_looked_at_does_no_harm() {
        let scratch = scratch();
        let data = scratch.0.join("data");
        std::fs::write(data.join("log"), "").unwrap();
        let folder = OpenFolder::open(&data).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    let mut options = std::fs::OpenOptions::new();
                    drop(options.append(true).open(data.join("log")).unwrap());
                }
            });
            let (mut free, mut written) = (0, 0);
            // Until it was met both open and closed, many times, or never will be.
            let begun = std::time::Instant::now();
            while free.min(written) < 200 && begun.elapsed().as_secs() < 30 {
                match folder.is_being_written("log") {
                    true => written += 1,
                    false => free += 1,
                }
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(free > 0 && written > 0, "{free} {written}");
        });
    }

    #[test]
    fn what_is_read_is_a_file_of_limited_size() {
        let scratch = scratch();
        let folder = OpenFolder::open(&scratch.0.join("secret")).unwrap();
        assert_eq!(folder.read("tokens", 6).unwrap().unwrap(), b"secret");
        assert!(folder.read("tokens", 5).is_err());
        assert_eq!(folder.read("nothing", 5).unwrap(), None);
        let above = OpenFolder::open(&scratch.0).unwrap();
        assert!(above.read("secret", 5).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_leads_nowhere() {
        use std::os::unix::fs::symlink;

        let scratch = scratch();
        let (data, secret) = (scratch.0.join("data"), scratch.0.join("secret"));
        symlink(&secret, data.join("folder")).unwrap();
        symlink(secret.join("tokens"), data.join("file")).unwrap();
        symlink(secret.join("made"), data.join("made")).unwrap();
        // One that the owner has made to the whole of it is followed.
        symlink(&data, scratch.0.join("link")).unwrap();
        let folder = OpenFolder::open(&scratch.0.join("link")).unwrap();
        for name in ["folder", "made"] {
            assert!(folder.folder(name.as_ref()).is_err(), "{name}");
            assert!(folder.make_folder(name.as_ref()).is_err(), "{name}");
        }
        assert!(folder.read("file", 100).is_err());
        assert!(folder.entries().unwrap().all(|entry| !entry.is_dir));
        assert_eq!(folder.entries().unwrap().count(), 3);

        folder.replace("file", b"new").unwrap();
        folder.replace("made", b"new").unwrap();
        assert!(!data.join("file").is_symlink() && !data.join("made").is_symlink());
        assert_eq!(
            std::fs::read_to_string(secret.join("tokens")).unwrap(),
            "secret"
        );
        assert_eq!(std::fs::read_dir(&secret).unwrap().count(), 1);
    }

    /// Nobody writes to this pipe, and whoever opened it as a file would wait for that.
    #[cfg(unix)]
    #[test]
    fn a_pipe_is_no_file_and_holds_nobody_up() {
        let scratch = scratch();
        let data = scratch.0.join("data");
        let made = std::process::Command::new("mkfifo")
            .arg(data.join("pipe"))
            .status();
        assert!(made.unwrap().success());
        let folder = OpenFolder::open(&data).unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(folder.read("pipe", 5).is_err()));
        // For one that would wait for ever.
        let refused = told.recv_timeout(std::time::Duration::from_secs(60));
        assert_eq!(refused, Ok(true));
    }
}
