//! The log files that TES3MP servers leave in an instance's profile.
//!
//! A server begins a new one at every start, named after the time:
//! `tes3mp-server-2026-07-04-17_54_32.log`. Nothing else ever removes them, and one that
//! cannot stay up is started again every half a minute.
//!
//! The scripts of the server can write there too, so what is found is taken for a log by
//! no more than its name, and is never looked for behind a link.

use std::iter;
use std::path::Path;

use crate::instance_setup::OpenFolder;

/// So many logs there are, with that of the server which is about to start.
const KEPT: usize = 10;

/// Removes the oldest logs in the folder `below` of `profile`, so that there is room for
/// the next one. One that a game still writes stays.
pub(super) fn remove_old_server_logs(profile: &Path, below: &Path) {
    if let Err(error) = remove_all_but(KEPT - 1, profile, below) {
        // A server that has never run has no such folder.
        if error.kind() != std::io::ErrorKind::NotFound {
            log::warn!(
                "Did not look for old TES3MP logs in {}: {error}",
                profile.join(below).display()
            );
        }
    }
}

fn remove_all_but(kept: usize, profile: &Path, below: &Path) -> std::io::Result<()> {
    let profile = OpenFolder::open(profile)?;
    let folder = below
        .iter()
        .try_fold(profile, |folder, part| folder.folder(part))?;
    let mut logs: Vec<_> = folder
        .entries()?
        .filter(|entry| entry.is_file)
        .filter_map(|entry| Some((entry.modified, entry.name.into_string().ok()?)))
        .filter(|(_, name)| is_server_log(name))
        .collect();
    logs.sort();
    let old = logs.len().saturating_sub(kept);
    for (_, name) in &logs[..old] {
        if folder.is_being_written(name) {
            continue;
        }
        if let Err(error) = folder.remove_file(name) {
            log::warn!("Did not remove the old TES3MP log {name}: {error}");
        }
    }
    Ok(())
}

fn is_server_log(name: &str) -> bool {
    let time = name
        .strip_prefix("tes3mp-server-")
        .and_then(|rest| rest.strip_suffix(".log"));
    let form = "0000-00-00-00_00_00";
    time.is_some_and(|time| {
        time.len() == form.len()
            && iter::zip(time.bytes(), form.bytes()).all(|(found, wanted)| match wanted {
                b'0' => found.is_ascii_digit(),
                _ => found == wanted,
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// `profile` with a folder `logs` in it.
    fn scratch() -> Scratch {
        let name = format!("lerevar-server-logs-{}", uuid::Uuid::new_v4());
        let scratch = Scratch(std::env::temp_dir().join(name));
        fs::create_dir_all(scratch.0.join("profile/logs")).unwrap();
        scratch
    }

    impl Scratch {
        fn logs(&self) -> PathBuf {
            self.0.join("profile/logs")
        }

        /// A file that was last written so many minutes ago.
        fn write(&self, name: &str, minutes_ago: u64) -> File {
            let file = File::create(self.logs().join(name)).unwrap();
            let time = SystemTime::now() - Duration::from_secs(minutes_ago * 60);
            file.set_modified(time).unwrap();
            file
        }

        fn left(&self) -> Vec<String> {
            let entries = fs::read_dir(self.logs()).unwrap();
            let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<_> = names.collect();
            names.sort();
            names
        }

        fn remove_all_but(&self, kept: usize) -> std::io::Result<()> {
            remove_all_but(kept, &self.0.join("profile"), Path::new("logs"))
        }
    }

    fn log(second: u64) -> String {
        format!("tes3mp-server-2026-07-04-17_54_{second:02}.log")
    }

    #[test]
    fn the_newest_logs_of_the_server_are_kept() {
        let scratch = scratch();
        for second in 0..5 {
            scratch.write(&log(second), 60 - second);
        }
        let others = [
            "tes3mp-client-2026-07-04-17_54_00.log",
            "tes3mp-server-notes.log",
            "tes3mp-server.cfg",
        ];
        for other in others {
            scratch.write(other, 100);
        }
        scratch.remove_all_but(2).unwrap();
        let mut expected = vec![log(3), log(4)];
        expected.extend(others.map(str::to_string));
        expected.sort();
        assert_eq!(scratch.left(), expected);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_start_leaves_room_for_the_next_log() {
        let scratch = scratch();
        let folder = scratch.0.join("profile/config/openmw");
        fs::create_dir_all(&folder).unwrap();
        for second in 0..30 {
            fs::write(folder.join(log(second)), "").unwrap();
        }
        let mut command = std::process::Command::new("tes3mp-server");
        super::super::profile::direct_server(&mut command, &scratch.0).unwrap();
        assert_eq!(fs::read_dir(&folder).unwrap().count(), KEPT - 1);
    }

    /// Such as that of a server whose daemon was killed.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_log_that_is_still_written_is_kept() {
        let scratch = scratch();
        let written = scratch.write(&log(0), 90);
        for second in 1..4 {
            scratch.write(&log(second), 60 - second);
        }
        scratch.remove_all_but(1).unwrap();
        assert_eq!(scratch.left(), [log(0), log(3)]);
        drop(written);
        scratch.remove_all_but(1).unwrap();
        assert_eq!(scratch.left(), [log(3)]);
    }

    #[cfg(unix)]
    #[test]
    fn nothing_behind_a_link_is_removed() {
        use std::os::unix::fs::symlink;

        let scratch = scratch();
        let elsewhere = scratch.0.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let theirs = elsewhere.join(log(0));
        fs::write(&theirs, "theirs").unwrap();
        // Links among the logs, one of them to a file outside under two names.
        symlink(&theirs, scratch.logs().join(log(1))).unwrap();
        fs::hard_link(&theirs, scratch.logs().join(log(2))).unwrap();
        fs::create_dir(scratch.logs().join(log(3))).unwrap();
        scratch.remove_all_but(0).unwrap();
        assert_eq!(scratch.left(), [log(1), log(3)]);
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "theirs");

        // And one in the place of the folder itself.
        fs::remove_dir_all(scratch.logs()).unwrap();
        symlink(&elsewhere, scratch.logs()).unwrap();
        assert!(scratch.remove_all_but(0).is_err());
        assert!(theirs.is_file());
    }
}
