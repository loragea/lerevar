//! Where a TES3MP that Lerevar starts keeps its settings, key bindings, logs and caches.
//!
//! Each instance has its own copy of TES3MP, and `<instance>/profile/` is what that copy
//! writes. No other instance shares a file with it, and no OpenMW or TES3MP that is
//! installed outside Lerevar. The layout is the same for every version, `config/openmw` and
//! `data/openmw`, which is what OpenMW itself makes under `XDG_CONFIG_HOME` and
//! `XDG_DATA_HOME`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use crate::instance_setup::{instance_tes3mp_dir, openmw_runtime_version};
use crate::openmw_ini_importer::{copy_file, resolve_openmw_global_paths, OpenMwPaths};
use crate::runtime::TargetPlatform;

const PROFILE_DIR_NAME: &str = "profile";

/// What a player chose in the game besides `settings.cfg`, in files whose layout changes
/// with the OpenMW version.
const VERSIONED_CHOICES: &[&str] = &["input_v3.xml", "gamecontrollerdb.txt", "shaders.yaml"];

/// How the client is told which folder is its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// With options, which OpenMW has since 0.48. They come before the environment because
    /// the start script of a Linux build may set that itself.
    Options,
    /// With the environment, which every OpenMW follows on Linux.
    Environment,
    /// Not at all: elsewhere the folder of OpenMW 0.47 is fixed. The player's own files make
    /// room for the instance's there while the game runs.
    Shared,
}

fn reach(openmw_version: Option<(u32, u32)>, platform: TargetPlatform) -> Reach {
    match (openmw_version, platform) {
        (Some(version), _) if version >= (0, 48) => Reach::Options,
        (_, TargetPlatform::Linux) => Reach::Environment,
        _ => Reach::Shared,
    }
}

/// `<instance>/profile`, in full: the game runs in another folder than Lerevar.
fn profile_dir(instance_root: &Path) -> Result<PathBuf, String> {
    std::path::absolute(instance_root.join(PROFILE_DIR_NAME))
        .map_err(|e| format!("Failed to resolve {}: {e}", instance_root.display()))
}

fn config_dir(profile: &Path) -> PathBuf {
    profile.join("config").join("openmw")
}

fn data_dir(profile: &Path) -> PathBuf {
    profile.join("data").join("openmw")
}

fn create_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Failed to create {}: {e}", dir.display()))
}

pub(super) struct ClientProfile {
    reach: Reach,
    dir: PathBuf,
}

impl ClientProfile {
    pub(super) fn of(instance_root: &Path) -> Result<Self, String> {
        let version = openmw_runtime_version(&instance_tes3mp_dir(instance_root));
        Ok(Self {
            reach: reach(version, TargetPlatform::current()),
            dir: profile_dir(instance_root)?,
        })
    }

    /// The folder the game will read, ready for a launch.
    pub(super) fn prepare(&self, instance_root: &Path) -> Result<OpenMwPaths, String> {
        self.prepare_beside(instance_root, resolve_openmw_global_paths()?)
    }

    fn prepare_beside(
        &self,
        instance_root: &Path,
        players_own: OpenMwPaths,
    ) -> Result<OpenMwPaths, String> {
        if self.reach == Reach::Shared {
            create_dir(&players_own.dir)?;
            return Ok(players_own);
        }
        let own = OpenMwPaths::in_dir(config_dir(&self.dir));
        create_dir(&own.dir)?;
        create_dir(&data_dir(&self.dir))?;
        start_with_the_players_choices(instance_root, &own, &players_own);
        Ok(own)
    }

    /// Has `command`, which starts the client in `exe_dir`, use the folder.
    pub(super) fn direct(&self, command: &mut Command, instance_root: &Path, exe_dir: &Path) {
        match self.reach {
            Reach::Shared => {}
            Reach::Environment => {
                command
                    .env("XDG_CONFIG_HOME", self.dir.join("config"))
                    .env("XDG_DATA_HOME", self.dir.join("data"));
            }
            Reach::Options => {
                let dir = match cfg!(windows) {
                    true => relative_profile(instance_root, exe_dir),
                    false => None,
                }
                .unwrap_or_else(|| self.dir.clone());
                command.args(folder_options(&dir));
            }
        }
    }
}

/// `replace=config` leaves out the folder that the build would otherwise go on to read, the
/// player's own. The data folder within that one has an option for itself.
fn folder_options(profile: &Path) -> [String; 4] {
    let option = |name: &str, path: PathBuf| format!("--{name}={}", path.display());
    [
        "--replace=config".to_string(),
        option("config", config_dir(profile)),
        option("user-data", data_dir(profile)),
        option("data-local", data_dir(profile).join("data")),
    ]
}

/// The profile as seen from `exe_dir`. On Windows, OpenMW misreads an option with a letter
/// outside the system's code page, and a player's name is part of the full path.
fn relative_profile(instance_root: &Path, exe_dir: &Path) -> Option<PathBuf> {
    let depth = exe_dir.strip_prefix(instance_root).ok()?.components();
    let up: PathBuf = depth.map(|_| "..").collect();
    Some(up.join(PROFILE_DIR_NAME))
}

/// Has the server keep to the instance's profile. Only on Linux: elsewhere it goes by the
/// fixed folder, whatever the version.
pub(super) fn direct_server(command: &mut Command, instance_root: &Path) -> Result<(), String> {
    if TargetPlatform::current() != TargetPlatform::Linux {
        return Ok(());
    }
    let dir = profile_dir(instance_root)?;
    create_dir(&config_dir(&dir))?;
    create_dir(&data_dir(&dir))?;
    command
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_DATA_HOME", dir.join("data"))
        // The start script of official TES3MP goes by this one. When it finds a server
        // config of the player's own there, it edits it and copies server scripts beside it.
        .env("HOME", dir);
    Ok(())
}

/// Before its first game, a profile gets the player's choices from the instance they played
/// last on the same OpenMW version, or else the settings of their own OpenMW. A game with
/// default settings is one that starts in a small window with the wrong keys.
fn start_with_the_players_choices(
    instance_root: &Path,
    own: &OpenMwPaths,
    players_own: &OpenMwPaths,
) {
    if own.settings_active.exists() {
        return;
    }
    // Settings last: a profile that has them is not looked at again.
    let copies: Vec<(PathBuf, PathBuf)> = match last_played_alike(instance_root) {
        Some(other) => VERSIONED_CHOICES
            .iter()
            .map(|name| (other.dir.join(name), own.dir.join(name)))
            .chain([(other.settings_active, own.settings_active.clone())])
            .collect(),
        // Only the settings: they are read by name, by any version.
        None => vec![(
            players_own.settings_active.clone(),
            own.settings_active.clone(),
        )],
    };
    for (from, to) in copies {
        if !from.is_file() || to.exists() {
            continue;
        }
        if let Err(err) = copy_file(&from, &to) {
            log::warn!("Starting with default settings: {err}");
        }
    }
}

/// The profile of the instance that was played last among those beside this one with the same
/// OpenMW version. This one has not been played.
fn last_played_alike(instance_root: &Path) -> Option<OpenMwPaths> {
    let version = openmw_runtime_version(&instance_tes3mp_dir(instance_root))?;
    let last_played = |paths: &OpenMwPaths| -> Option<SystemTime> {
        // With a session on record, the server's settings are still among the player's.
        let in_a_session = fs::metadata(&paths.session).is_ok_and(|file| file.len() > 0);
        let settings = fs::metadata(&paths.settings_active).ok()?;
        (!in_a_session).then(|| settings.modified().ok())?
    };
    fs::read_dir(instance_root.parent()?)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter_map(|other| {
            let paths = OpenMwPaths::in_dir(config_dir(&other.join(PROFILE_DIR_NAME)));
            let played = last_played(&paths)?;
            let alike = openmw_runtime_version(&instance_tes3mp_dir(&other)) == Some(version);
            alike.then_some((played, paths))
        })
        .max_by_key(|(played, _)| *played)
        .map(|(_, paths)| paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_shared_folder_is_used_only_where_the_game_cannot_be_told_another() {
        use TargetPlatform::{Linux, MacOs, Windows};
        for (version, linux, elsewhere) in [
            (Some((0, 47)), Reach::Environment, Reach::Shared),
            (Some((0, 48)), Reach::Options, Reach::Options),
            (Some((0, 51)), Reach::Options, Reach::Options),
            (Some((1, 0)), Reach::Options, Reach::Options),
            (None, Reach::Environment, Reach::Shared),
        ] {
            assert_eq!(reach(version, Linux), linux, "{version:?}");
            assert_eq!(reach(version, Windows), elsewhere, "{version:?}");
            assert_eq!(reach(version, MacOs), elsewhere, "{version:?}");
        }
    }

    #[test]
    fn a_windows_path_with_the_players_name_is_left_out_of_the_options() {
        let instance = Path::new("/home/Kåre/instances/Vvardenfell");
        for (exe_dir, profile) in [("tes3mp", "../profile"), ("tes3mp/TES3MP", "../../profile")] {
            assert_eq!(
                relative_profile(instance, &instance.join(exe_dir)),
                Some(PathBuf::from(profile))
            );
        }
    }

    #[test]
    fn a_first_game_starts_as_the_last_one_that_ended_on_the_same_version() {
        let dir = std::env::temp_dir().join(format!("lerevar-choices-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let instance = |name: &str, version: &str| {
            let resources = dir.join(name).join("tes3mp/resources");
            fs::create_dir_all(&resources).unwrap();
            fs::write(resources.join("version"), version).unwrap();
            let paths = OpenMwPaths::in_dir(config_dir(&dir.join(name).join(PROFILE_DIR_NAME)));
            fs::create_dir_all(&paths.dir).unwrap();
            paths
        };
        let played = |paths: &OpenMwPaths, hours_ago: u64| {
            let file = fs::File::create(&paths.settings_active).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(hours_ago * 3600))
                .unwrap();
        };
        instance("New", "0.47.0");
        let last_played = || last_played_alike(&dir.join("New")).map(|paths| paths.dir);
        played(&instance("Other version", "0.51.0"), 1);
        assert_eq!(last_played(), None);

        let before = instance("Before", "0.47.0");
        played(&before, 9);
        let last = instance("Last", "0.47.0");
        played(&last, 2);
        assert_eq!(last_played(), Some(last.dir.clone()));

        fs::write(&last.session, "a record").unwrap();
        assert_eq!(last_played(), Some(before.dir), "the last was cut short");

        let _ = fs::remove_dir_all(&dir);
    }

    /// A player who never had OpenMW has no such folder yet.
    #[test]
    fn the_shared_folder_is_made_when_there_is_none() {
        let dir = std::env::temp_dir().join(format!("lerevar-shared-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let profile = ClientProfile {
            reach: Reach::Shared,
            dir: dir.join("instance/profile"),
        };
        let players_own = OpenMwPaths::in_dir(dir.join("My Games/OpenMW"));

        let paths = profile
            .prepare_beside(&dir.join("instance"), players_own.clone())
            .unwrap();
        assert_eq!(paths.dir, players_own.dir);
        assert!(paths.dir.is_dir());

        let _ = fs::remove_dir_all(&dir);
    }
}
