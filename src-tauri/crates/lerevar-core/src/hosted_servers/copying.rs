//! Copying a server's folders for a new one that is to stand alone.
//!
//! Everything is looked at before anything is written ([`Copy::add`]), so that what
//! cannot be copied, or does not fit, is known at once.
//!
//! **A link is copied as what it leads to.** Owners put mods on another disk like
//! that, and a new server with the same links would share them. The libraries of a
//! TES3MP are linked to each other, and those links stay links.
//!
//! **Where scripts write, nothing is looked up** ([`Rules::emptied`]). A script could have
//! put a link there, and what that leads to would be copied to where it can read it.

use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::path::{Component, Path, PathBuf};

use crate::instance_data::is_official_game_file;

/// Room that is left on the disk whatever is copied, since worlds grow.
pub(crate) const ROOM_TO_LEAVE: u64 = 2 << 30;

/// Files take up whole blocks on the disk.
const BLOCK: u64 = 4096;

/// Why something is not copied: for the co-admin, and with its path for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NotCopied {
    pub why: String,
    pub log: String,
    pub disk_is_full: bool,
}

impl NotCopied {
    fn at(path: &Path, why: &str, more: &str) -> Self {
        Self {
            why: format!("{why} The host's log says which."),
            log: format!("{why} It is {}.{more}", path.display()),
            disk_is_full: false,
        }
    }

    fn failed(what: &str, path: &Path, error: &std::io::Error) -> Self {
        Self {
            disk_is_full: matches!(
                error.kind(),
                std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
            ),
            ..Self::at(
                path,
                &format!("The host cannot {what} a file: {error}."),
                "",
            )
        }
    }
}

/// How a folder is copied.
pub(super) struct Rules<'a> {
    /// Links that lead from one place in the folder to another stay links.
    pub keeps_links_within: bool,
    /// The folders that scripts write to. Of these only the folder itself is copied, and
    /// nothing in it, also not where a link from elsewhere leads to that.
    pub emptied: &'a [PathBuf],
    /// These are left out.
    pub left_out: &'a [PathBuf],
    /// Leaves out the files of the game itself, wherever they are.
    pub without_official_files: bool,
    /// Where the host has its servers. A link to that has them all behind it.
    pub root_path: &'a Path,
}

/// What is to be copied, with where it goes in the new folder.
#[derive(Default)]
pub(super) struct Copy {
    folders: Vec<(PathBuf, Metadata)>,
    files: Vec<(PathBuf, PathBuf)>,
    /// What the link says, and where it goes.
    links: Vec<(PathBuf, PathBuf)>,
    /// How much room it takes.
    pub bytes: u64,
}

impl Copy {
    /// Adds the folder `from`, which is to be at `to` in the new one.
    pub fn add(&mut self, from: &Path, to: &Path, rules: &Rules) -> Result<(), NotCopied> {
        if leads_into(from, rules.emptied)? {
            leave_out(from);
            return Ok(());
        }
        let top = real(from)?;
        self.add_folder(from, to, &top, &mut Vec::new(), rules)
    }

    /// `inside` are the folders that this one is in, wherever links lead.
    fn add_folder(
        &mut self,
        from: &Path,
        to: &Path,
        top: &Path,
        inside: &mut Vec<PathBuf>,
        rules: &Rules,
    ) -> Result<(), NotCopied> {
        let here = real(from)?;
        if rules.left_out.contains(&here) {
            return Ok(());
        }
        if inside.contains(&here) || rules.root_path.starts_with(&here) {
            let why = "What is to be copied has a link to a folder that it is in itself.";
            return Err(NotCopied::at(from, why, ""));
        }
        let looked = |error| NotCopied::failed("read", from, &error);
        self.folders
            .push((to.to_path_buf(), fs::metadata(&here).map_err(looked)?));
        self.bytes += BLOCK;
        if rules.emptied.contains(&here) {
            return Ok(());
        }
        inside.push(here);
        for entry in fs::read_dir(from).map_err(looked)? {
            let name = entry.map_err(looked)?.file_name();
            let (from, to) = (from.join(&name), to.join(&name));
            self.add_entry(&from, &to, top, inside, rules)?;
        }
        inside.pop();
        Ok(())
    }

    fn add_entry(
        &mut self,
        from: &Path,
        to: &Path,
        top: &Path,
        inside: &mut Vec<PathBuf>,
        rules: &Rules,
    ) -> Result<(), NotCopied> {
        let looked = |error| NotCopied::failed("read", from, &error);
        if fs::symlink_metadata(from).map_err(looked)?.is_symlink() {
            let leads_to = fs::read_link(from).map_err(looked)?;
            if leads_into(from, rules.emptied)? {
                // Where it leads the new server may have something of its own one day.
                if rules.keeps_links_within && stays_within(to, &leads_to) {
                    self.links.push((leads_to, to.to_path_buf()));
                } else {
                    leave_out(from);
                }
                return Ok(());
            }
            let target = from.canonicalize().map_err(|error| {
                let why = "What is to be copied has a link that leads nowhere.";
                let more = format!(" It leads to {}: {error}", leads_to.display());
                NotCopied::at(from, why, &more)
            })?;
            if rules.keeps_links_within && target.starts_with(top) && stays_within(to, &leads_to) {
                self.links.push((leads_to, to.to_path_buf()));
                return Ok(());
            }
        }
        // Behind the link, if it is one.
        let about = fs::metadata(from).map_err(looked)?;
        if about.is_dir() {
            return self.add_folder(from, to, top, inside, rules);
        }
        if !about.is_file() {
            let why = "What is to be copied has something in it that is neither file nor folder.";
            return Err(NotCopied::at(from, why, ""));
        }
        let name = from.file_name().unwrap_or_default().to_string_lossy();
        if rules.without_official_files && is_official_game_file(&name) {
            log::warn!(
                "Not copied, since it is a file of the game: {}",
                from.display()
            );
            return Ok(());
        }
        let named_alike = |left_out: &&PathBuf| left_out.file_name() == from.file_name();
        if let Some(left_out) = rules.left_out.iter().find(named_alike) {
            if *left_out == real(from)? {
                return Ok(());
            }
        }
        self.bytes += about.len().div_ceil(BLOCK) * BLOCK;
        self.files.push((from.to_path_buf(), to.to_path_buf()));
        Ok(())
    }

    /// Refuses what does not fit on the disk of `folder` with room to spare.
    pub fn refuse_without_room(&self, folder: &Path) -> Result<(), NotCopied> {
        let free = free_bytes(folder)
            .map_err(|error| NotCopied::failed("see how much room there is for", folder, &error))?;
        let needed = self.bytes.saturating_add(ROOM_TO_LEAVE);
        if free >= needed {
            return Ok(());
        }
        let why = format!(
            "The host's disk has no room for another server. It takes {}, {} are to stay free, and \
             {} are free now.",
            gib(self.bytes),
            gib(ROOM_TO_LEAVE),
            gib(free)
        );
        Err(NotCopied {
            log: why.clone(),
            why,
            disk_is_full: true,
        })
    }

    /// Copies everything into `folder`, until `ending` says that the host is.
    pub fn into(self, folder: &Path, ending: impl Fn() -> bool) -> Result<(), NotCopied> {
        for (to, about) in &self.folders {
            let to = folder.join(to);
            let made = fs::create_dir_all(&to).and_then(|()| make_writable(&to, about));
            made.map_err(|error| NotCopied::failed("write", &to, &error))?;
        }
        for (from, to) in &self.files {
            if ending() {
                break;
            }
            let to = folder.join(to);
            // Shares the blocks of the file where the file system can.
            fs::copy(from, &to).map_err(|error| NotCopied::failed("copy", from, &error))?;
            let written = fs::metadata(&to).and_then(|about| make_writable(&to, &about));
            written.map_err(|error| NotCopied::failed("write", &to, &error))?;
        }
        for (leads_to, to) in &self.links {
            let to = folder.join(to);
            link(leads_to, &to).map_err(|error| NotCopied::failed("write", &to, &error))?;
        }
        Ok(())
    }
}

fn real(path: &Path) -> Result<PathBuf, NotCopied> {
    path.canonicalize()
        .map_err(|error| NotCopied::failed("read", path, &error))
}

fn leave_out(link: &Path) {
    log::warn!(
        "Not copied, since it leads to where a game server's scripts write: {}",
        link.display()
    );
}

/// Whether the way from `link` to what it leads to goes through something in one of
/// `folders`. Nothing in there is looked at to know that.
fn leads_into(link: &Path, folders: &[PathBuf]) -> Result<bool, NotCopied> {
    /// As many links as Linux follows.
    const MOST_LINKS: u32 = 40;
    fn put_before(ahead: &mut Vec<OsString>, path: &Path) {
        let parts = path.components().rev();
        ahead.extend(parts.map(|part| part.as_os_str().to_os_string()));
    }

    let (Some(parent), Some(name)) = (link.parent(), link.file_name()) else {
        return Ok(false);
    };
    let mut here = real(parent)?;
    // The next part is the last.
    let mut ahead = vec![name.to_os_string()];
    let mut links = 0;
    while let Some(part) = ahead.pop() {
        if part == ".." {
            here.pop();
            continue;
        }
        if folders.iter().any(|folder| here.starts_with(folder)) {
            return Ok(true);
        }
        here.push(part);
        if let Ok(leads_to) = fs::read_link(&here) {
            links += 1;
            if links > MOST_LINKS {
                break;
            }
            here.pop();
            put_before(&mut ahead, &leads_to);
        }
    }
    Ok(false)
}

/// Whether a link at `at`, in a folder that `at` begins in, leads to a place in that
/// folder wherever the folder is.
pub(super) fn stays_within(at: &Path, leads_to: &Path) -> bool {
    let mut depth = at.components().count().saturating_sub(1);
    for part in leads_to.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            // The first folder is the server's `tes3mp/`, and beside that is `data/`.
            Component::ParentDir if depth > 1 => depth -= 1,
            _ => return false,
        }
    }
    true
}

/// Gives the copy the rights of `original`, and its user those to change it: mods are
/// often unpacked read-only, and the host writes into a TES3MP.
fn make_writable(copy: &Path, original: &Metadata) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let own = if original.is_dir() { 0o700 } else { 0o600 };
        let mode = original.permissions().mode() & 0o777;
        fs::set_permissions(copy, fs::Permissions::from_mode(mode | own))?;
    }
    #[cfg(not(unix))]
    let _ = (copy, original);
    Ok(())
}

#[cfg(unix)]
fn link(leads_to: &Path, at: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(leads_to, at)
}

/// Only a host on Linux makes servers.
#[cfg(not(unix))]
fn link(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// How much this user may still write on the disk of `folder`.
#[cfg(unix)]
pub(crate) fn free_bytes(folder: &Path) -> std::io::Result<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes())?;
    // SAFETY: all zeroes is a valid `statvfs`, which is plain numbers.
    let mut about: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` ends in a NUL and `about` is of the type that is written to, and
    // both outlive the call.
    if unsafe { libc::statvfs(path.as_ptr(), &mut about) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    #[allow(clippy::unnecessary_cast)] // Not 64 bits wide everywhere.
    Ok((about.f_bavail as u64).saturating_mul(about.f_frsize as u64))
}

#[cfg(not(unix))]
pub(crate) fn free_bytes(_: &Path) -> std::io::Result<u64> {
    Err(std::io::ErrorKind::Unsupported.into())
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt as _};

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl Folder {
        /// With `servers/friday` in it, which is to be copied, and `elsewhere`.
        fn new() -> Self {
            let name = format!("lerevar-copying-{}", uuid::Uuid::new_v4());
            let folder = Self(std::env::temp_dir().join(name));
            folder.write("servers/friday/lib/libz.so.1.2", "library");
            folder.write("elsewhere/mod/a.esp", "plugin");
            folder
        }

        fn write(&self, path: &str, contents: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }

        fn link(&self, at: &str, to: impl AsRef<Path>) {
            symlink(to, self.0.join("servers/friday").join(at)).unwrap();
        }

        /// The new folder, `new/friday`, copied like a TES3MP or like mods.
        fn copied(&self, mods: bool) -> Result<PathBuf, NotCopied> {
            self.copied_without(mods, &[], &[])
        }

        fn copied_without(
            &self,
            mods: bool,
            emptied: &[PathBuf],
            left_out: &[PathBuf],
        ) -> Result<PathBuf, NotCopied> {
            let copy = self.looked_over(mods, emptied, left_out)?;
            copy.into(&self.0.join("new"), || false)?;
            Ok(self.0.join("new/friday"))
        }

        /// What would be copied. Tests of what is refused end here, whether it is or not.
        fn looked_over(
            &self,
            mods: bool,
            emptied: &[PathBuf],
            left_out: &[PathBuf],
        ) -> Result<Copy, NotCopied> {
            let root_path = self.0.join("servers").canonicalize().unwrap();
            let rules = Rules {
                keeps_links_within: !mods,
                emptied,
                left_out,
                without_official_files: mods,
                root_path: &root_path,
            };
            let mut copy = Copy::default();
            copy.add(&root_path.join("friday"), Path::new("friday"), &rules)?;
            Ok(copy)
        }
    }

    fn is_link(path: PathBuf) -> bool {
        fs::symlink_metadata(path).unwrap().is_symlink()
    }

    #[test]
    fn a_copy_stands_alone() {
        let folder = Folder::new();
        folder.link("lib/libz.so", "libz.so.1.2");
        folder.link("lib64", "./lib/../lib");
        folder.link("mods", folder.0.join("elsewhere"));
        folder.link("one.esp", "../../elsewhere/mod/a.esp");
        // Inside, and all the same not a link that a copy could have.
        folder.link("absolute", folder.0.join("servers/friday/lib"));
        folder.link("around", "../../servers/friday/lib");
        // This looks as if it stayed inside, but `mods` leads out.
        folder.link("behind.esp", "mods/../elsewhere/mod/a.esp");
        folder.link("lib/out-and-in", "../../friday/lib/libz.so.1.2");
        let new = folder.copied(false).unwrap();

        fs::remove_dir_all(folder.0.join("servers")).unwrap();
        fs::remove_dir_all(folder.0.join("elsewhere")).unwrap();
        let read = |path: &str| fs::read_to_string(new.join(path)).unwrap();
        for library in ["lib/libz.so", "lib64/libz.so", "absolute/libz.so.1.2"] {
            assert_eq!(read(library), "library", "{library}");
        }
        assert_eq!(read("around/libz.so.1.2"), "library");
        assert_eq!(read("lib/out-and-in"), "library");
        for plugin in ["mods/mod/a.esp", "one.esp", "behind.esp"] {
            assert_eq!(read(plugin), "plugin", "{plugin}");
        }
        assert!(is_link(new.join("lib/libz.so")) && is_link(new.join("lib64")));
        assert!(!is_link(new.join("mods")));
    }

    #[test]
    fn a_link_that_leads_nowhere_or_round_in_circles_is_refused() {
        for (leads_to, why) in [
            ("nowhere", "leads nowhere"),
            ("lib/link", "leads nowhere"),
            ("../friday", "in itself"),
            ("../../servers", "in itself"),
            ("../..", "in itself"),
        ] {
            let folder = Folder::new();
            folder.link("lib/link", format!("../{leads_to}"));
            let refused = folder.looked_over(true, &[], &[]).err().unwrap();
            assert!(refused.why.contains(why), "{leads_to}: {refused:?}");
            // Where that is concerns the owner alone.
            let path = folder.0.join("servers/friday/lib/link");
            assert!(refused.log.contains(&path.display().to_string()));
            assert!(!refused.why.contains("friday"), "{refused:?}");
        }
    }

    /// The first server can be anywhere, and need not be in the folder of the others.
    #[test]
    fn a_link_to_the_folder_of_all_servers_is_refused() {
        let folder = Folder::new();
        folder.link("lib/link", folder.0.join("elsewhere"));
        let servers = folder.0.join("elsewhere/mod").canonicalize().unwrap();
        let rules = Rules {
            keeps_links_within: false,
            emptied: &[],
            left_out: &[],
            without_official_files: true,
            root_path: &servers,
        };
        let first = folder.0.join("servers/friday");
        let refused = Copy::default().add(&first, Path::new("friday"), &rules);
        assert!(refused.unwrap_err().why.contains("in itself"));
    }

    #[test]
    fn a_host_that_ends_copies_no_more() {
        let folder = Folder::new();
        let copy = folder.looked_over(false, &[], &[]).unwrap();
        copy.into(&folder.0.join("new"), || true).unwrap();
        assert!(folder.0.join("new/friday/lib").is_dir());
        assert!(!folder.0.join("new/friday/lib/libz.so.1.2").exists());
    }

    #[test]
    fn what_is_not_to_come_along_does_not_through_a_link_either() {
        let folder = Folder::new();
        folder.write("elsewhere/world/player.json", "a character");
        folder.write("elsewhere/game/Morrowind.esm", "the game");
        folder.write("elsewhere/game/loose.nif", "the game");
        folder.write("servers/friday/pack/MORROWIND.bsa", "the game");
        folder.write("servers/friday/pack/own.bsa", "a mod's");
        folder.write("servers/friday/database.db", "a world");
        folder.link("cell", folder.0.join("elsewhere/world"));
        folder.link("base", folder.0.join("elsewhere/game"));
        let real = |path: &str| folder.0.join(path).canonicalize().unwrap();
        let world = [real("elsewhere/world")];
        let left_out = [real("elsewhere/game"), real("servers/friday/database.db")];
        let new = folder.copied_without(true, &world, &left_out).unwrap();
        assert_eq!(fs::read_dir(new.join("cell")).unwrap().count(), 0);
        assert!(!new.join("base").exists() && !new.join("database.db").exists());
        assert!(!new.join("pack/MORROWIND.bsa").exists());
        assert!(new.join("pack/own.bsa").is_file());
    }

    /// The owner's links lead into the folder, and those in it are a script's.
    #[test]
    fn nothing_is_looked_up_where_scripts_write() {
        let folder = Folder::new();
        folder.write("elsewhere/tokens", "secret");
        folder.write("servers/friday/server/data/own.json", "a script's");
        let elsewhere = folder.0.join("elsewhere");
        folder.link("server/data/tokens", elsewhere.join("tokens"));
        folder.link("server/data/folder", &elsewhere);
        let data = folder.0.join("servers/friday/server/data");
        folder.link("whole", "server/data");
        folder.link("relative", "whole/tokens");
        folder.link("in-a-folder", "server/data/folder/tokens");
        folder.link("back", "server/data/folder/../elsewhere/tokens");
        folder.link("absolute", data.join("tokens"));
        folder.link("own", data.join("own.json"));
        let emptied = [data.canonicalize().unwrap()];

        let new = folder.copied_without(false, &emptied, &[]).unwrap();
        for path in ["server/data", "whole"] {
            assert_eq!(fs::read_dir(new.join(path)).unwrap().count(), 0, "{path}");
        }
        for link in ["relative", "in-a-folder", "back"] {
            assert!(
                is_link(new.join(link)) && !new.join(link).exists(),
                "{link}"
            );
        }
        for link in ["absolute", "own"] {
            assert!(fs::symlink_metadata(new.join(link)).is_err(), "{link}");
        }

        fs::remove_dir_all(folder.0.join("new")).unwrap();
        let mods = folder.copied_without(true, &emptied, &[]).unwrap();
        for link in ["relative", "in-a-folder", "back", "absolute", "own"] {
            assert!(fs::symlink_metadata(mods.join(link)).is_err(), "{link}");
        }
        // Mods are added one by one, and one can be such a link itself.
        let rules = Rules {
            keeps_links_within: false,
            emptied: &emptied,
            left_out: &[],
            without_official_files: true,
            root_path: &folder.0.join("servers").canonicalize().unwrap(),
        };
        let mut copy = Copy::default();
        folder.link("mod", data.join("folder/mod"));
        let its = folder.0.join("servers/friday/mod");
        copy.add(&its, Path::new("mod"), &rules).unwrap();
        assert!(copy.folders.is_empty() && copy.files.is_empty());
    }

    #[test]
    fn a_copy_can_be_written_to_and_run() {
        let folder = Folder::new();
        folder.write("servers/friday/closed/server.cfg", "");
        folder.write("servers/friday/closed/server", "");
        let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let set = |path: &str, mode| {
            let path = folder.0.join("servers/friday").join(path);
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        set("closed/server.cfg", 0o440);
        set("closed/server", 0o555);
        set("closed", 0o500);
        let new = folder.copied(false);
        // Or the folder could not be removed.
        set("closed", 0o700);
        let new = new.unwrap();
        assert_eq!(mode(new.join("closed")), 0o700);
        assert_eq!(mode(new.join("closed/server.cfg")), 0o640);
        assert_eq!(mode(new.join("closed/server")), 0o755);
    }

    /// Opening one would wait for somebody who writes to it.
    #[test]
    fn what_is_no_file_is_refused() {
        let folder = Folder::new();
        let path = folder.0.join("servers/friday/pipe");
        let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: `path` ends in a NUL and outlives the call.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let refused = folder.looked_over(false, &[], &[]).err().unwrap();
        assert!(refused.why.contains("neither file nor folder"));
    }

    #[test]
    fn room_is_left_on_the_disk() {
        let folder = Folder::new();
        let mut copy = Copy::default();
        assert_eq!(copy.refuse_without_room(&folder.0), Ok(()));
        copy.bytes = u64::MAX / 2;
        let refused = copy.refuse_without_room(&folder.0).unwrap_err();
        assert!(refused.disk_is_full);
    }
}
