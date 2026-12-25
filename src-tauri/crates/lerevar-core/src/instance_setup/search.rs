//! Finding a part of a TES3MP install, which can lie some levels below the instance's
//! `tes3mp/`.
//!
//! **Nothing is looked for in the `data` of a server.** The scripts of the game server
//! write there, and a file of theirs could else be taken for TES3MP's own: for its cfg,
//! or for the program that Lerevar starts.

use std::path::{Path, PathBuf};

/// The first `<folder>/<relative>` that is of the wanted `kind`, in `dir` or a folder
/// below it, down to `max_depth` levels. One that is nearer to `dir` on the same way
/// comes first.
pub(super) fn find(
    dir: &Path,
    relative: &str,
    max_depth: u32,
    kind: fn(&Path) -> bool,
) -> Option<PathBuf> {
    if max_depth == 0 {
        return None;
    }
    let here = dir.join(relative);
    if kind(&here) {
        return Some(here);
    }
    folders_to_search(dir)
        .iter()
        .find_map(|folder| find(folder, relative, max_depth - 1, kind))
}

/// The folders in `dir`, without the `data` of a server. That is the one with the
/// server's `scripts` beside it: an install may well be in a folder of that name.
pub(crate) fn folders_to_search(dir: &Path) -> Vec<PathBuf> {
    let is_home = std::fs::symlink_metadata(dir.join("scripts")).is_ok();
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|entry| !(is_home && entry.file_name().eq_ignore_ascii_case("data")))
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::instance_setup::required_data_files::runtime_loads_builtin_omwscripts;
    use crate::instance_setup::{
        find_client_defaults_cfg, find_server_defaults_cfg, find_tes3mp_server_data_dir,
        openmw_runtime_version,
    };
    use crate::process_manager::spawn::{find_executable, SERVER_EXE_NAMES};
    use std::path::{Path, PathBuf};

    /// Which parts of an install are found below `dir`.
    fn found(dir: &Path) -> [bool; 6] {
        [
            find_executable(dir, SERVER_EXE_NAMES, 5).is_some(),
            find_server_defaults_cfg(dir).is_ok(),
            find_client_defaults_cfg(dir).is_ok(),
            openmw_runtime_version(dir).is_some(),
            // Without a version it is this file that says.
            openmw_runtime_version(dir).is_none() && runtime_loads_builtin_omwscripts(dir),
            find_tes3mp_server_data_dir(dir).is_ok(),
        ]
    }

    fn install(dir: PathBuf) {
        std::fs::create_dir_all(dir.join("resources")).unwrap();
        std::fs::create_dir_all(dir.join("server/data")).unwrap();
        for file in [
            SERVER_EXE_NAMES[0],
            "tes3mp-server-default.cfg",
            "tes3mp-client-default.cfg",
            "builtin.omwscripts",
        ] {
            std::fs::write(dir.join(file), "").unwrap();
        }
    }

    #[test]
    fn nothing_that_a_script_can_write_is_taken_for_a_part_of_tes3mp() {
        let name = format!("lerevar-search-{}", uuid::Uuid::new_v4());
        let dir = std::env::temp_dir().join(name);
        let version = |at: &str| std::fs::write(dir.join(at).join("resources/version"), "0.47.0\n");
        // `home` can have another name than `server`.
        std::fs::create_dir_all(dir.join("world/scripts")).unwrap();
        install(dir.join("world/data"));
        let without_a_version = found(&dir);
        version("world/data").unwrap();
        let with_one = found(&dir);
        // A folder that is only called like that.
        install(dir.join("data"));
        version("data").unwrap();
        let elsewhere = found(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(without_a_version, [false; 6]);
        assert_eq!(with_one, [false; 6]);
        assert_eq!(elsewhere, [true, true, true, true, false, true]);
    }
}
