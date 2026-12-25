use std::fs::{File, Metadata, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

/// Puts a file with `contents` at `path` in one step: it is written beside and
/// then renamed. A disk that is full, or a host that is stopped halfway,
/// leaves what was there, and nobody reads half a file.
///
/// Otherwise it is as if the file were written over: a link stays one and the
/// file it leads to is replaced, a file that may not be written to is refused,
/// and who owns it and who can read it stay the same. Nobody else can read what is
/// written beside it, which may be a password.
///
/// A process that is killed meanwhile leaves the file beside ([`left_beside`]).
pub(crate) fn replace_file(path: &Path, contents: &[u8]) -> Result<(), String> {
    replace(path, contents, false).map_err(|error| error.to_string())
}

/// [`replace_file`] for a file that only its owner may read, whoever could before. On
/// Windows, which has no file modes, it gets the access rules of its folder.
pub(crate) fn replace_private_file(path: &Path, contents: &[u8]) -> Result<(), String> {
    replace(path, contents, true).map_err(|error| error.to_string())
}

fn replace(path: &Path, contents: &[u8], private: bool) -> std::io::Result<()> {
    let path = behind_links(path)?;
    let before = match OpenOptions::new().write(true).open(&path) {
        Ok(file) => Some(file.metadata()?),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Two writers at once each have a file of their own.
    let beside = path.with_file_name(format!("{name}.{}.tmp", uuid::Uuid::new_v4()));
    let written = create(&beside, private || before.is_some())
        .and_then(|file| write_through(file, contents))
        .and_then(|()| before.map_or(Ok(()), |before| make_alike(&beside, &before, private)))
        .and_then(|()| std::fs::rename(&beside, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    written
}

/// What [`replace_file`] was writing for `path` when its process was killed. A write
/// that is under way looks the same.
pub(crate) fn left_beside(path: &Path) -> Vec<PathBuf> {
    let Ok(path) = behind_links(path) else {
        return Vec::new();
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let is_left = |file: &std::ffi::OsStr| {
        let id = file
            .to_str()
            .and_then(|file| file.strip_prefix(&*name)?.strip_prefix('.'))
            .and_then(|rest| rest.strip_suffix(".tmp"));
        id.is_some_and(|id| uuid::Uuid::try_parse(id).is_ok())
    };
    let beside = path.parent().map(std::fs::read_dir);
    let files = beside.into_iter().flatten().flatten().flatten();
    let left = files.filter(|file| is_left(&file.file_name()));
    left.map(|file| file.path()).collect()
}

/// Where `path` leads if it is a link. There need not be a file yet.
fn behind_links(path: &Path) -> std::io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    // As many as Linux follows.
    for _ in 0..40 {
        let Ok(to) = std::fs::read_link(&path) else {
            return Ok(path);
        };
        path = path.parent().unwrap_or(Path::new("")).join(to);
    }
    Err(std::io::Error::other(format!(
        "{} is a link that leads nowhere",
        path.display()
    )))
}

/// Gives the file at `path` the permissions of the one it replaces, and its
/// owner and group as far as this user may. A `private` one keeps its own permissions.
fn make_alike(path: &Path, before: &Metadata, private: bool) -> std::io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::{chown, MetadataExt as _};

    #[cfg(unix)]
    let _ = chown(path, None, Some(before.gid()));
    if !private {
        std::fs::set_permissions(path, before.permissions())?;
    }
    // Last, since only its owner may change the permissions.
    #[cfg(unix)]
    let _ = chown(path, Some(before.uid()), None);
    Ok(())
}

/// Makes the file at `path`: for its owner alone when it is to be made like another
/// one, and else as any new file.
fn create(path: &Path, for_its_owner: bool) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if for_its_owner {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    #[cfg(not(unix))]
    let _ = for_its_owner;
    options.open(path)
}

fn write_through(mut file: File, contents: &[u8]) -> std::io::Result<()> {
    file.write_all(contents)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_data::{
        build_manifest, load_order_path, manifest_path, save_load_order, LoadOrder,
    };
    use crate::sync_client::download::persist_manifest;

    /// A folder for one test.
    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Folder {
        fn new() -> Self {
            let name = format!("lerevar-replace-{}", uuid::Uuid::new_v4());
            let folder = Self(std::env::temp_dir().join(name));
            std::fs::create_dir_all(&folder.0).unwrap();
            folder
        }

        fn names(&self) -> Vec<String> {
            let files = std::fs::read_dir(&self.0).unwrap();
            let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<_> = names.collect();
            names.sort();
            names
        }
    }

    /// The old file can still be reached by another name of its own, which holds
    /// only when the new one is another file.
    fn is_replaced(path: &Path, write: impl FnOnce()) {
        let old = path.with_file_name("old");
        std::fs::write(path, "the old one").unwrap();
        std::fs::hard_link(path, &old).unwrap();
        write();
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "the old one");
        assert_ne!(std::fs::read_to_string(path).unwrap(), "the old one");
        std::fs::remove_file(old).unwrap();
        let mut beside = std::fs::read_dir(path.parent().unwrap()).unwrap();
        assert!(!beside.any(|file| file.unwrap().path().extension() == Some("tmp".as_ref())));
    }

    #[test]
    fn the_load_order_and_the_manifest_are_replaced_and_not_overwritten() {
        let folder = Folder::new();
        let root = &folder.0;
        let data_dir = root.join("data");
        std::fs::create_dir_all(root.join("tes3mp/server/data")).unwrap();
        std::fs::create_dir_all(root.join("tes3mp/server/scripts")).unwrap();
        std::fs::write(
            root.join("tes3mp/server/scripts/config.lua"),
            "config = {}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("tes3mp/tes3mp-server-default.cfg"),
            "[General]\nport = 25565\n",
        )
        .unwrap();
        let order = LoadOrder::default();
        save_load_order(&data_dir, &order).unwrap();
        let build = || build_manifest("a", "a", root, &data_dir, &order, &mut None).unwrap();
        let manifest = build();

        is_replaced(&load_order_path(&data_dir), || {
            save_load_order(&data_dir, &order).unwrap();
        });
        is_replaced(&manifest_path(&data_dir), || {
            build();
        });
        is_replaced(&manifest_path(&data_dir), || {
            persist_manifest(&data_dir, &manifest).unwrap();
        });
    }

    #[test]
    fn a_write_that_fails_leaves_the_old_file_and_nothing_beside_it() {
        let folder = Folder::new();
        let path = folder.0.join("manifest.json");
        std::fs::create_dir_all(path.join("in the way")).unwrap();
        assert!(replace_file(&path, b"new").is_err());
        assert!(path.join("in the way").is_dir());
        assert_eq!(folder.names(), ["manifest.json"]);
    }

    /// Whoever made it so wants it to stay as it is. A rename asks only the
    /// folder.
    #[test]
    fn a_file_that_may_not_be_written_to_is_not_replaced() {
        let folder = Folder::new();
        let path = folder.0.join("load-order.json");
        std::fs::write(&path, "kept").unwrap();
        let before = std::fs::metadata(&path).unwrap().permissions();
        let mut read_only = before.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&path, read_only).unwrap();

        let refused = replace_file(&path, b"new");
        let kept = std::fs::read_to_string(&path).unwrap();
        // Windows removes no file that is read-only.
        std::fs::set_permissions(&path, before).unwrap();
        assert!(refused.is_err());
        assert_eq!(kept, "kept");
        assert_eq!(folder.names(), ["load-order.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_one_and_what_it_leads_to_is_replaced() {
        use std::os::unix::fs::symlink;

        let folder = Folder::new();
        let elsewhere = Folder::new();
        std::fs::write(elsewhere.0.join("real.json"), "old").unwrap();
        symlink(elsewhere.0.join("real.json"), elsewhere.0.join("second")).unwrap();
        symlink(elsewhere.0.join("second"), folder.0.join("to-a-link")).unwrap();
        symlink("not-there-yet", folder.0.join("to-nothing")).unwrap();
        for link in ["to-a-link", "to-nothing"] {
            let link = folder.0.join(link);
            replace_file(&link, b"new").unwrap();
            assert!(link.is_symlink(), "{}", link.display());
            assert_eq!(std::fs::read_to_string(link).unwrap(), "new");
        }
        assert_eq!(elsewhere.names(), ["real.json", "second"]);
        assert_eq!(folder.names(), ["not-there-yet", "to-a-link", "to-nothing"]);

        symlink("round", folder.0.join("round")).unwrap();
        assert!(replace_file(&folder.0.join("round"), b"new").is_err());
        assert!(folder.0.join("round").is_symlink());
    }

    /// Whatever else the file is to be, and before anything is written into it.
    #[cfg(unix)]
    #[test]
    fn what_is_written_beside_a_file_is_for_nobody_else_to_read() {
        use std::os::unix::fs::PermissionsExt as _;

        let folder = Folder::new();
        let mode = |name: &str| {
            let about = std::fs::metadata(folder.0.join(name)).unwrap();
            about.permissions().mode() & 0o777
        };
        create(&folder.0.join("beside"), true).unwrap();
        assert_eq!(mode("beside"), 0o600);

        // One that was not there is as any new file.
        std::fs::write(folder.0.join("any"), "").unwrap();
        replace_file(&folder.0.join("first"), b"new").unwrap();
        assert_eq!(mode("first"), mode("any"));
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_is_for_its_owner_alone_whatever_it_was() {
        use std::os::unix::fs::PermissionsExt as _;

        let folder = Folder::new();
        let path = folder.0.join("config.json");
        let mode = || std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        replace_private_file(&path, b"new").unwrap();
        assert_eq!(mode(), 0o600);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();
        replace_private_file(&path, b"newer").unwrap();
        assert_eq!(mode(), 0o600);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "newer");
    }

    /// The group is another one only where this user is in more than one.
    #[cfg(unix)]
    #[test]
    fn who_can_read_and_write_the_file_stays_the_same() {
        use std::os::unix::fs::{chown, MetadataExt as _, PermissionsExt as _};

        let folder = Folder::new();
        let path = folder.0.join("manifest.json");
        std::fs::write(&path, "old").unwrap();
        let mut groups = [0; 256];
        let count = unsafe { libc::getgroups(256, groups.as_mut_ptr()) };
        let groups = &groups[..usize::try_from(count).unwrap_or(0)];
        let own = std::fs::metadata(&path).unwrap().gid();
        if let Some(group) = groups.iter().find(|group| **group != own) {
            let _ = chown(&path, None, Some(*group));
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let who = |path: &Path| {
            let file = std::fs::metadata(path).unwrap();
            (file.uid(), file.gid(), file.mode() & 0o777)
        };
        let before = who(&path);
        replace_file(&path, b"new").unwrap();
        assert_eq!(who(&path), before);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    }
}
