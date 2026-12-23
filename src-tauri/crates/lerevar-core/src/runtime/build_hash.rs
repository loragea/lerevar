//! Which build of TES3MP an install is.
//!
//! A TES3MP server admits only a client that was built from the same commit.
//! Both sides read that commit's hash from the second line of
//! `resources/version`, in the folder they run from, and compare it as text.
//! A release tag does not say as much: one tag can hold two builds, and a
//! build from a folder or an archive has no tag.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};

use crate::process_manager::spawn::{find_executable, CLIENT_EXE_NAMES, SERVER_EXE_NAMES};

use super::inspect::EXE_SEARCH_DEPTH;

/// The commit hash of a TES3MP build: 7 to 64 hexadecimal digits, in lower
/// case.
///
/// Two hashes are the same build only when they are equal in full. A shortened
/// hash does not match the long one it abbreviates, because TES3MP compares
/// the whole text and would turn that player away.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct BuildHash(String);

impl BuildHash {
    /// `None` for anything that does not look like a commit hash.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let is_hash =
            (7..=64).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_hexdigit());
        is_hash.then(|| Self(text.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for BuildHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Reads the hash a host sent. Whatever is not one counts as absent, whatever
/// its type, so that a bad value costs the player this check and not the sync.
pub(crate) fn deserialize_received<'de, D>(deserializer: D) -> Result<Option<BuildHash>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_str().and_then(BuildHash::parse))
}

/// The build of the TES3MP server that would run from `tes3mp_dir`.
pub fn server_build(tes3mp_dir: &Path) -> Option<BuildHash> {
    build_beside(find_executable(
        tes3mp_dir,
        SERVER_EXE_NAMES,
        EXE_SEARCH_DEPTH,
    )?)
}

/// The build of the TES3MP client that would run from `tes3mp_dir`.
pub fn client_build(tes3mp_dir: &Path) -> Option<BuildHash> {
    build_beside(find_executable(
        tes3mp_dir,
        CLIENT_EXE_NAMES,
        EXE_SEARCH_DEPTH,
    )?)
}

/// Only the version file beside the program counts: it is the one TES3MP
/// reads, and the folder may hold another install as well.
fn build_beside(exe: PathBuf) -> Option<BuildHash> {
    let version = std::fs::read_to_string(exe.parent()?.join("resources/version")).ok()?;
    BuildHash::parse(version.lines().nth(1)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "68954091c54d0596037c4fb54d2812313b7582a1";

    fn install(root: &Path, version: &str) {
        std::fs::create_dir_all(root.join("resources")).unwrap();
        std::fs::write(root.join("resources/version"), version).unwrap();
        for exe in [CLIENT_EXE_NAMES[0], SERVER_EXE_NAMES[0]] {
            std::fs::write(root.join(exe), "").unwrap();
        }
    }

    fn scratch(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("lerevar-build-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn only_a_commit_hash_is_accepted() {
        let longest = "a".repeat(64);
        for accepted in [HASH, "6895409", longest.as_str()] {
            assert!(BuildHash::parse(accepted).is_some(), "{accepted}");
        }
        let too_long = "a".repeat(65);
        for refused in [
            "",
            "689540",
            too_long.as_str(),
            "0.47.0",
            "68954091c5 4d05",
            "éabcdef",
        ] {
            assert_eq!(BuildHash::parse(refused), None, "{refused}");
        }
    }

    #[test]
    fn letter_case_and_a_carriage_return_make_no_difference() {
        assert_eq!(
            BuildHash::parse(&format!("{}\r", HASH.to_uppercase())),
            BuildHash::parse(HASH)
        );
    }

    #[test]
    fn a_shortened_hash_is_not_the_build_it_abbreviates() {
        assert_ne!(BuildHash::parse(&HASH[..10]), BuildHash::parse(HASH));
    }

    #[test]
    fn the_hash_is_the_second_line_of_the_version_file() {
        let dir = scratch("second-line");
        for ending in ["\n", "\r\n"] {
            install(
                &dir.join("TES3MP"),
                &[
                    "0.47.0",
                    HASH,
                    "000e8724cacaf0176f6220de111ca45098807e78",
                    "",
                ]
                .join(ending),
            );
            assert_eq!(server_build(&dir), BuildHash::parse(HASH));
            assert_eq!(client_build(&dir), BuildHash::parse(HASH));
        }

        install(&dir.join("TES3MP"), "0.47.0\n");
        assert_eq!(server_build(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The program that is started decides, not the first version file a
    /// search comes upon.
    #[test]
    fn another_install_in_the_folder_is_not_mistaken_for_it() {
        let dir = scratch("two-installs");
        install(&dir, "0.47.0\n");
        install(&dir.join("old"), &format!("0.47.0\n{HASH}\n"));
        assert_eq!(server_build(&dir), None);
        assert_eq!(client_build(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
