use std::io::Write as _;
use std::path::Path;

/// Puts a file with `contents` at `path` in one step: it is written beside and
/// then renamed. A disk that is full, or a host that is stopped halfway,
/// leaves what was there, and nobody reads half a file.
pub(crate) fn replace_file(path: &Path, contents: &[u8]) -> Result<(), String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Two writers at once each have a file of their own.
    let beside = path.with_file_name(format!("{name}.{}.tmp", uuid::Uuid::new_v4()));
    let written = write_through(&beside, contents)
        .and_then(|()| {
            // An owner may have changed who can read it.
            if let Ok(now) = std::fs::metadata(path) {
                std::fs::set_permissions(&beside, now.permissions())?;
            }
            std::fs::rename(&beside, path)
        })
        .map_err(|error| error.to_string());
    if written.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    written
}

fn write_through(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::instance_data::{
        build_manifest, load_order_path, manifest_path, save_load_order, LoadOrder,
    };
    use crate::sync_client::download::persist_manifest;
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt as _;

    /// Whoever has the old file open still reads all of it, which holds only
    /// when the new one is another file.
    fn is_replaced(path: &Path, write: impl FnOnce()) {
        std::fs::write(path, "the old one").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let mut open = std::fs::File::open(path).unwrap();
        write();

        let mut read = String::new();
        open.read_to_string(&mut read).unwrap();
        assert_eq!(read, "the old one", "{}", path.display());
        assert_ne!(std::fs::read_to_string(path).unwrap(), "the old one");
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        let beside = std::fs::read_dir(path.parent().unwrap()).unwrap();
        let left = |name: String| name.ends_with(".tmp").then_some(name);
        let left = beside.filter_map(|file| left(file.unwrap().file_name().into_string().unwrap()));
        assert_eq!(left.collect::<Vec<_>>(), Vec::<String>::new());
    }

    #[test]
    fn the_load_order_and_the_manifest_are_replaced_and_not_overwritten() {
        let root = std::env::temp_dir().join(format!("lerevar-replace-{}", uuid::Uuid::new_v4()));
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
        let build = || build_manifest("a", "a", &root, &data_dir, &order, &mut None).unwrap();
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
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_write_that_fails_leaves_the_old_file_and_nothing_beside_it() {
        let dir = std::env::temp_dir().join(format!("lerevar-replace-{}", uuid::Uuid::new_v4()));
        // Nothing can be renamed over a folder with something in it.
        let path = dir.join("manifest.json");
        std::fs::create_dir_all(path.join("in the way")).unwrap();
        assert!(replace_file(&path, b"new").is_err());
        assert!(path.join("in the way").is_dir());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
