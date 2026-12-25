//! How much room there is on a disk.

use std::path::Path;

#[cfg(unix)]
fn about_disk(folder: &Path) -> std::io::Result<libc::statvfs> {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes())?;
    // SAFETY: all zeroes is a valid `statvfs`, which is plain numbers.
    let mut about: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` ends in a NUL and `about` is of the type that is written to, and
    // both outlive the call.
    if unsafe { libc::statvfs(path.as_ptr(), &mut about) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(about)
}

/// How much this user may still write on the disk of `folder`, which must exist.
#[cfg(unix)]
pub fn free_bytes(folder: &Path) -> std::io::Result<u64> {
    let about = about_disk(folder)?;
    // Some network and user file systems do not say how large they are, and that is no
    // full disk.
    if about.f_blocks == 0 {
        return Err(std::io::ErrorKind::Unsupported.into());
    }
    #[allow(clippy::unnecessary_cast)] // Not 64 bits wide everywhere.
    Ok((about.f_bavail as u64).saturating_mul(about.f_frsize as u64))
}

/// How much this user may still write on the disk of `folder`, which must exist.
#[cfg(windows)]
pub fn free_bytes(folder: &Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `path` ends in a NUL and both outlive the call. The two that are null are
    // answers nobody asks for, which the function allows.
    let read = unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if read == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(free)
}

/// How many more files the disk of `folder` can hold, where there is a limit to that.
#[cfg(unix)]
pub(crate) fn free_files(folder: &Path) -> Option<u64> {
    let about = about_disk(folder).ok()?;
    #[allow(clippy::unnecessary_cast)] // Not 64 bits wide everywhere.
    (about.f_files > 0).then_some(about.f_favail as u64)
}

#[cfg(windows)]
pub(crate) fn free_files(_: &Path) -> Option<u64> {
    None
}

/// Which disk a folder is on. Folders with the same one share its room.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Disk(std::ffi::OsString);

/// The disk of `folder`, which must exist. A link is followed.
pub fn disk_of(folder: &Path) -> std::io::Result<Disk> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let device = std::fs::metadata(folder)?.dev();
        Ok(Disk(device.to_string().into()))
    }
    // The drive letter or the network share.
    #[cfg(not(unix))]
    {
        let real = folder.canonicalize()?;
        let disk = real.components().next();
        Ok(Disk(disk.map_or_else(Default::default, |disk| {
            disk.as_os_str().to_os_string()
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_exists_has_a_disk_and_room() {
        let folder = std::env::temp_dir();
        assert!(free_bytes(&folder).unwrap() > 0);
        assert_eq!(disk_of(&folder).unwrap(), disk_of(&folder).unwrap());
        assert!(free_bytes(&folder.join("lerevar-not-there")).is_err());
        assert!(disk_of(&folder.join("lerevar-not-there")).is_err());
    }

    /// `/proc` is such a one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_system_that_does_not_say_how_large_it_is_is_not_full() {
        assert!(free_bytes(Path::new("/proc")).is_err());
    }
}
