//! How much room a disk has, and keeping what comes from others from filling it.
//!
//! On a full disk the world of a game server cannot be saved, so part of it stays free
//! whatever is uploaded or copied. [`RoomOnDisk`] looks after that while something is
//! written, and [`Allowance`] is what an archive may unpack to: an archive says how large
//! it is, and need not tell the truth.

use std::cell::RefCell;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Room that is left on the disk whatever is written, since worlds grow.
pub(crate) const ROOM_TO_LEAVE: u64 = 2 << 30;

/// A disk can also run out of names for files, however small they are.
const FILES_TO_LEAVE: u64 = 10_000;

/// Files and folders take up whole blocks on the disk.
pub(crate) const BLOCK: u64 = 4096;

/// So much is written between two looks at the disk.
pub(crate) const LOOK_EVERY: u64 = 16 << 20;

/// Why something is not written, in a sentence for whoever sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoRoom {
    pub why: String,
    /// It is the disk, and not a limit that its owner has set.
    pub disk_is_full: bool,
}

/// The disk that something is being written to.
#[derive(Debug)]
pub(crate) struct RoomOnDisk {
    folder: PathBuf,
    stays_free: u64,
    /// `None` where the system does not say.
    free_at_start: Option<u64>,
    written: u64,
}

impl RoomOnDisk {
    pub fn of(folder: &Path, stays_free: u64) -> Self {
        Self {
            folder: folder.to_path_buf(),
            stays_free,
            free_at_start: free_bytes(folder).ok(),
            written: 0,
        }
    }

    /// Notes what has been written since. Some file systems take seconds to count it.
    pub fn wrote(&mut self, bytes: u64) {
        self.written = self.written.saturating_add(bytes);
    }

    /// Refuses if so many bytes more would take what is to stay free.
    pub fn refuse_without(&self, more: u64) -> Result<(), NoRoom> {
        let (Some(at_start), Ok(now)) = (self.free_at_start, free_bytes(&self.folder)) else {
            return Ok(());
        };
        let free = now.min(at_start.saturating_sub(self.written));
        if free < more.saturating_add(self.stays_free) {
            return Err(NoRoom {
                why: format!(
                    "The host's disk has no room for this upload. It takes at least {} more, {} \
                     are to stay free, and {} are free now.",
                    size_text(more),
                    size_text(self.stays_free),
                    size_text(free)
                ),
                disk_is_full: true,
            });
        }
        if free_files(&self.folder).is_some_and(|files| files < FILES_TO_LEAVE) {
            return Err(NoRoom {
                why: "The host's disk has no room for this upload. It has space left, but can \
                      hold hardly any more files."
                    .to_string(),
                disk_is_full: true,
            });
        }
        Ok(())
    }
}

/// What unpacking an archive may take, for those that unpack one. They say what they are
/// about to write, and stop at an error.
pub(crate) struct Allowance(Option<RefCell<Limited>>);

struct Limited {
    room: RoomOnDisk,
    bytes_left: u64,
    files_left: u64,
    /// What is said when more is wanted than is left.
    over: String,
    since_look: u64,
    refused: Option<NoRoom>,
}

impl Allowance {
    /// For an archive that the owner of this computer has chosen.
    pub fn unlimited() -> Self {
        Self(None)
    }

    /// `over` is a sentence for whoever sent more than `bytes`.
    pub fn new(room: RoomOnDisk, bytes: u64, files: u64, over: String) -> Self {
        Self(Some(RefCell::new(Limited {
            room,
            bytes_left: bytes,
            files_left: files,
            over,
            since_look: 0,
            refused: None,
        })))
    }

    /// One more file or folder.
    pub fn take_entry(&self) -> io::Result<()> {
        self.limited(|limited| {
            let Some(left) = limited.files_left.checked_sub(1) else {
                return Err(NoRoom {
                    why: "The archive holds more files than this host takes in one.".to_string(),
                    disk_is_full: false,
                });
            };
            limited.files_left = left;
            limited.take(BLOCK)?;
            limited.room.refuse_without(0)
        })
    }

    /// So many bytes more in the file that is written.
    pub fn take(&self, bytes: u64) -> io::Result<()> {
        self.limited(|limited| limited.take(bytes))
    }

    /// So many bytes more of the archive have been read. For what was taken as a whole and
    /// is still being written.
    pub fn read_on(&self, bytes: u64) -> io::Result<()> {
        self.limited(|limited| limited.look_after(bytes, 0))
    }

    /// Refuses what will want so many bytes more, before the first of them is written.
    pub fn refuse_more_than_left(&self, bytes: u64) -> io::Result<()> {
        self.limited(|limited| {
            limited.refuse_over(bytes)?;
            limited.room.refuse_without(bytes)
        })
    }

    /// Why this has refused something, if it has.
    pub fn refused(&self) -> Option<NoRoom> {
        self.0.as_ref()?.borrow().refused.clone()
    }

    fn limited(&self, ask: impl FnOnce(&mut Limited) -> Result<(), NoRoom>) -> io::Result<()> {
        let Some(limited) = &self.0 else {
            return Ok(());
        };
        let mut limited = limited.borrow_mut();
        ask(&mut limited).map_err(|refused| {
            let error = io::Error::other(refused.why.clone());
            limited.refused = Some(refused);
            error
        })
    }
}

impl Limited {
    fn refuse_over(&self, bytes: u64) -> Result<(), NoRoom> {
        match bytes > self.bytes_left {
            true => Err(NoRoom {
                why: self.over.clone(),
                disk_is_full: false,
            }),
            false => Ok(()),
        }
    }

    fn take(&mut self, bytes: u64) -> Result<(), NoRoom> {
        self.refuse_over(bytes)?;
        self.look_after(bytes, bytes)?;
        self.bytes_left -= bytes;
        self.room.wrote(bytes);
        Ok(())
    }

    /// Looks whether there is room for `more` if it is time for that after `bytes`.
    fn look_after(&mut self, bytes: u64, more: u64) -> Result<(), NoRoom> {
        self.since_look = self.since_look.saturating_add(bytes);
        if self.since_look < LOOK_EVERY {
            return Ok(());
        }
        self.since_look = 0;
        self.room.refuse_without(more)
    }
}

/// Writes no more than an [`Allowance`] has.
pub(crate) struct Counted<'a, W>(pub W, pub &'a Allowance);

impl<W: Write> Write for Counted<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.1.take(bytes.len() as u64)?;
        self.0.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

pub(crate) fn is_full(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    )
}

/// A size as people read it.
pub(crate) fn size_text(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    match bytes {
        GIB.. => format!("{:.1} GiB", bytes as f64 / GIB as f64),
        _ => format!("{} MiB", bytes.div_ceil(MIB)),
    }
}

#[cfg(unix)]
fn about_disk(folder: &Path) -> io::Result<libc::statvfs> {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes())?;
    // SAFETY: all zeroes is a valid `statvfs`, which is plain numbers.
    let mut about: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` ends in a NUL and `about` is of the type that is written to, and
    // both outlive the call.
    if unsafe { libc::statvfs(path.as_ptr(), &mut about) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(about)
}

/// How much this user may still write on the disk of `folder`.
#[cfg(unix)]
pub(crate) fn free_bytes(folder: &Path) -> io::Result<u64> {
    let about = about_disk(folder)?;
    // Some network and user file systems do not say how large they are, and that is no
    // full disk.
    if about.f_blocks == 0 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    #[allow(clippy::unnecessary_cast)] // Not 64 bits wide everywhere.
    Ok((about.f_bavail as u64).saturating_mul(about.f_frsize as u64))
}

#[cfg(windows)]
pub(crate) fn free_bytes(folder: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    let (all, whole_disk) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: `path` ends in a zero, and it and `free` outlive the call.
    match unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, all, whole_disk) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(free),
    }
}

/// How many more files the disk of `folder` can hold, where there is a limit to that.
#[cfg(unix)]
fn free_files(folder: &Path) -> Option<u64> {
    let about = about_disk(folder).ok()?;
    #[allow(clippy::unnecessary_cast)] // Not 64 bits wide everywhere.
    (about.f_files > 0).then_some(about.f_favail as u64)
}

#[cfg(windows)]
fn free_files(_: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A disk with so much room beyond what is to stay free.
    fn room(spare: u64) -> RoomOnDisk {
        let folder = std::env::temp_dir();
        let mut room = RoomOnDisk::of(&folder, 0);
        room.stays_free = room.free_at_start.unwrap() - spare;
        room
    }

    #[test]
    fn room_is_left_on_the_disk() {
        let mut room = room(100 << 20);
        let refused = room.refuse_without(1 << 40).unwrap_err();
        assert!(refused.disk_is_full);
        assert!(refused.why.contains("1024.0 GiB more"), "{}", refused.why);
        assert!(refused.why.contains("free now"), "{}", refused.why);
        // Also when the file system has not counted yet what was written.
        room.wrote(101 << 20);
        assert!(room.refuse_without(0).is_err());
    }

    #[test]
    fn an_allowance_ends_at_its_bytes_and_at_its_files() {
        let allowance = |files| {
            let room = RoomOnDisk::of(&std::env::temp_dir(), 0);
            Allowance::new(room, BLOCK + 10, files, "Too much.".to_string())
        };
        let bytes = allowance(9);
        bytes.take_entry().unwrap();
        bytes.take(10).unwrap();
        assert!(bytes.refused().is_none());
        assert!(bytes.take(1).is_err());
        assert_eq!(bytes.refused().unwrap().why, "Too much.");

        assert!(allowance(0).take_entry().is_err());
        assert!(allowance(9).refuse_more_than_left(BLOCK + 11).is_err());
        assert!(Allowance::unlimited().take(u64::MAX).is_ok());
    }

    #[test]
    fn a_look_at_the_disk_is_taken_while_a_file_grows() {
        let allowance = Allowance::new(room(100 << 20), u64::MAX, 9, String::new());
        let mut taken = 0;
        while allowance.take(1 << 20).is_ok() && taken < 1000 {
            taken += 1;
        }
        assert!(taken <= 100 + (LOOK_EVERY >> 20), "{taken} MiB");
        assert!(allowance.refused().unwrap().disk_is_full);
    }

    /// `/proc` is such a one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_system_that_does_not_say_how_large_it_is_is_not_full() {
        let room = RoomOnDisk::of(Path::new("/proc"), ROOM_TO_LEAVE);
        assert_eq!(room.refuse_without(1), Ok(()));
    }

    #[test]
    fn a_size_is_never_said_to_be_nothing() {
        let texts = [1, 3 << 20, 3 << 29].map(size_text);
        assert_eq!(texts, ["1 MiB", "3 MiB", "1.5 GiB"]);
    }
}
