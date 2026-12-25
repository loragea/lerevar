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

use super::server_logs::remove_old_server_logs;
use crate::instance_setup::{instance_tes3mp_dir, openmw_runtime_version, OpenFolder};
use crate::openmw_ini_importer::{copy_file, resolve_openmw_global_paths, OpenMwPaths};
use crate::runtime::TargetPlatform;

pub(super) const PROFILE_DIR_NAME: &str = "profile";

/// TES3MP's own settings, which it reads after the defaults beside the program.
const TES3MP_CLIENT_CFG: &str = "tes3mp-client.cfg";

/// What a player chose in the game besides `settings.cfg`, in files that another OpenMW
/// version may read differently.
const VERSIONED_CHOICES: &[&str] = &["input_v3.xml", "gamecontrollerdb.txt", "shaders.yaml"];

/// How the client is told which folder is its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// With options, which OpenMW has since 0.48. They hold whatever the start script of a
    /// Linux build does to the environment.
    Options,
    /// With the environment alone, which every OpenMW follows on Linux.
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
    instance_root: PathBuf,
    platform: TargetPlatform,
    reach: Reach,
    dir: PathBuf,
    /// The folder of an OpenMW that is installed outside Lerevar.
    players_own: OpenMwPaths,
}

impl ClientProfile {
    pub(super) fn of(instance_root: &Path) -> Result<Self, String> {
        Self::on(
            TargetPlatform::current(),
            instance_root,
            resolve_openmw_global_paths()?,
        )
    }

    fn on(
        platform: TargetPlatform,
        instance_root: &Path,
        players_own: OpenMwPaths,
    ) -> Result<Self, String> {
        let version = openmw_runtime_version(&instance_tes3mp_dir(instance_root));
        Ok(Self {
            instance_root: instance_root.to_path_buf(),
            platform,
            reach: reach(version, platform),
            dir: profile_dir(instance_root)?,
            players_own,
        })
    }

    /// The folder the game will read, ready for a launch.
    pub(super) fn prepare(&self) -> Result<OpenMwPaths, String> {
        if self.reach == Reach::Shared {
            create_dir(&self.players_own.dir)?;
            return Ok(self.players_own.clone());
        }
        let own = OpenMwPaths::in_dir(config_dir(&self.dir));
        create_dir(&own.dir)?;
        create_dir(&data_dir(&self.dir))?;
        start_with_the_players_choices(&self.instance_root, &own, &self.players_own);
        Ok(own)
    }

    /// Has `command`, which starts the client in `exe_dir`, use the folder.
    pub(super) fn direct(&self, command: &mut Command, exe_dir: &Path) -> Result<(), String> {
        if self.reach == Reach::Options {
            let dir = match self.platform {
                TargetPlatform::Windows => relative_profile(&self.instance_root, exe_dir),
                _ => None,
            }
            .unwrap_or_else(|| self.dir.clone());
            command.args(folder_options(&dir));
        }
        // Whatever OpenMW is told, TES3MP looks for a file of its own in the default folder.
        if self.platform == TargetPlatform::Linux {
            command
                .env("XDG_CONFIG_HOME", self.dir.join("config"))
                .env("XDG_DATA_HOME", self.dir.join("data"));
            return Ok(());
        }
        // Elsewhere that folder is fixed. The file can name another server, and TES3MP copies
        // it into `settings.cfg` as it quits, where it is an error at every later start.
        let players_file = self.players_own.dir.join(TES3MP_CLIENT_CFG);
        match players_file.exists() {
            true => Err(format!(
                "TES3MP would also read {}, which can send you to another server and keep the game from starting again. Rename or move that file, then launch again.",
                players_file.display()
            )),
            false => Ok(()),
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

/// Has the server keep to the instance's profile, and clears away its oldest logs there.
/// Only on Linux: elsewhere it goes by the fixed folder, whatever the version.
pub(super) fn direct_server(command: &mut Command, instance_root: &Path) -> Result<(), String> {
    if TargetPlatform::current() != TargetPlatform::Linux {
        return Ok(());
    }
    let dir = profile_dir(instance_root)?;
    make_server_folders(&dir)?;
    remove_old_server_logs(&dir, &config_dir(Path::new("")));
    command
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_DATA_HOME", dir.join("data"))
        // The start script of official TES3MP goes by this one. When it finds a server
        // config of the player's own there, it edits it and copies server scripts beside it.
        .env("HOME", dir);
    Ok(())
}

/// Makes the folders that a server gets in its `profile`. It writes in there itself, and
/// its scripts could have put a link in their place, so none is made behind one. What is
/// not made here the game makes as it starts, with no other rights than its own.
fn make_server_folders(profile: &Path) -> Result<(), String> {
    create_dir(profile)?;
    for folder in [config_dir(profile), data_dir(profile)] {
        if folder.is_dir() {
            continue;
        }
        let below = folder.strip_prefix(profile).unwrap_or(&folder);
        let made = OpenFolder::open(profile).and_then(|profile| {
            let mut parts = below.iter();
            parts.try_fold(profile, |folder, part| folder.make_folder(part))
        });
        if let Err(error) = made {
            log::warn!("Did not make {}: {error}", folder.display());
        }
    }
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
        None => {
            let settings = match players_own.has_session_on_record() {
                true => &players_own.settings_backup,
                false => &players_own.settings_active,
            };
            vec![(settings.clone(), own.settings_active.clone())]
        }
    };
    for (from, to) in copies {
        if !from.is_file() || to.exists() {
            continue;
        }
        // One that is not text would stop every launch from here on.
        let copied = fs::read_to_string(&from)
            .map_err(|e| format!("{}: {e}", from.display()))
            .and_then(|_| copy_file(&from, &to));
        if let Err(err) = copied {
            log::warn!("Starting with default settings: {err}");
        }
    }
}

/// The profile of the instance that was played last among those beside this one with the same
/// OpenMW version. This one has not been played.
fn last_played_alike(instance_root: &Path) -> Option<OpenMwPaths> {
    let version = openmw_runtime_version(&instance_tes3mp_dir(instance_root))?;
    let last_played = |paths: &OpenMwPaths| -> Option<SystemTime> {
        let settings = fs::metadata(&paths.settings_active).ok()?;
        (!paths.has_session_on_record()).then(|| settings.modified().ok())?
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

    #[cfg(unix)]
    #[test]
    fn no_folder_is_made_for_a_server_where_a_link_in_its_profile_leads() {
        use std::os::unix::fs::symlink;

        let dir = std::env::temp_dir().join(format!("lerevar-links-{}", uuid::Uuid::new_v4()));
        let (profile, elsewhere) = (dir.join("profile"), dir.join("elsewhere"));
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        symlink(&elsewhere, profile.join("config")).unwrap();
        let made = make_server_folders(&profile);
        let own = data_dir(&profile).is_dir();
        let there = fs::read_dir(&elsewhere).unwrap().count();
        fs::remove_dir_all(&dir).unwrap();
        // The game itself may still start.
        assert_eq!(made, Ok(()));
        assert!(own);
        assert_eq!(there, 0);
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

    /// An instance with TES3MP on `openmw`, and the folder of the player's own OpenMW.
    fn scratch(name: &str, openmw: &str) -> (PathBuf, PathBuf, OpenMwPaths) {
        let dir = std::env::temp_dir().join(format!("lerevar-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let instance = dir.join("instances/New");
        let tes3mp = instance_tes3mp_dir(&instance);
        fs::create_dir_all(tes3mp.join("resources")).unwrap();
        fs::write(tes3mp.join("resources/version"), openmw).unwrap();
        let players_own = OpenMwPaths::in_dir(dir.join("My Games/OpenMW"));
        (dir, instance, players_own)
    }

    /// A player who never had OpenMW has no such folder yet.
    #[test]
    fn the_shared_folder_is_made_when_there_is_none() {
        let (dir, instance, players_own) = scratch("shared", "0.47.0");

        let paths = ClientProfile::on(TargetPlatform::Windows, &instance, players_own.clone())
            .and_then(|profile| profile.prepare())
            .unwrap();
        assert_eq!(paths.dir, players_own.dir);
        assert!(paths.dir.is_dir());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_profile_leaves_out_what_a_host_set_in_the_players_own_folder() {
        let (dir, instance, players_own) = scratch("first-settings", "0.51.0");
        fs::create_dir_all(&players_own.dir).unwrap();
        fs::write(&players_own.settings_active, "the host's").unwrap();
        fs::write(&players_own.settings_backup, "the player's").unwrap();
        fs::write(&players_own.session, "a record").unwrap();

        let paths = ClientProfile::on(TargetPlatform::Windows, &instance, players_own)
            .and_then(|profile| profile.prepare())
            .unwrap();
        let settings = fs::read_to_string(paths.settings_active).unwrap();
        assert_eq!(settings, "the player's");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_profile_leaves_out_settings_that_would_stop_every_launch() {
        let (dir, instance, players_own) = scratch("damaged-settings", "0.51.0");
        fs::create_dir_all(&players_own.dir).unwrap();
        fs::write(&players_own.settings_active, b"\xff\xfe[\0V\0").unwrap();

        let paths = ClientProfile::on(TargetPlatform::Windows, &instance, players_own)
            .and_then(|profile| profile.prepare())
            .unwrap();
        assert!(!paths.settings_active.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_players_own_tes3mp_does_not_choose_the_server() {
        let (dir, instance, players_own) = scratch("own-server", "0.51.0");
        let direct = |platform| {
            ClientProfile::on(platform, &instance, players_own.clone())
                .and_then(|profile| profile.direct(&mut Command::new("tes3mp"), &instance))
        };
        fs::create_dir_all(&players_own.dir).unwrap();
        assert_eq!(direct(TargetPlatform::Windows), Ok(()));

        let file = players_own.dir.join(TES3MP_CLIENT_CFG);
        fs::write(&file, "").unwrap();
        let refusal = direct(TargetPlatform::Windows).unwrap_err();
        assert!(refusal.contains(file.to_str().unwrap()), "{refusal}");
        assert_eq!(
            direct(TargetPlatform::Linux),
            Ok(()),
            "it is not read there"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn options_on_windows_leave_out_the_players_name() {
        let (dir, instance, players_own) = scratch("windows-options", "0.51.0");
        let profile = ClientProfile::on(TargetPlatform::Windows, &instance, players_own).unwrap();
        for (exe_dir, up) in [("tes3mp", &[".."][..]), ("tes3mp/TES3MP", &["..", ".."])] {
            let mut command = Command::new("openmw.exe");
            profile
                .direct(&mut command, &instance.join(exe_dir))
                .unwrap();
            let relative = PathBuf::from_iter(up).join(PROFILE_DIR_NAME);
            let expected = folder_options(&relative).map(std::ffi::OsString::from);
            assert!(command.get_args().eq(&expected), "{command:?}");
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
