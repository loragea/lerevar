//! What a start of the game does with the set that counts.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::settings::bring_settings;
use super::trial::bring_data;
use super::{read_json, write_json, Set, Sets};
use crate::instance_setup::{instance_tes3mp_dir, server_home, OpenFolder};
use crate::server_scripts::worlds::copy_world;
use crate::server_scripts::Recipe;

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    set: u32,
    /// Its files could not be put into `server/data`, so the next start tries again.
    #[serde(default)]
    lacks_files: bool,
}

/// The set that the game was started with the last time, also by a daemon before this one.
/// `None` for a game that never had one.
pub(crate) fn started(sets: &Sets) -> Option<u32> {
    read_started(sets).map(|started| started.set)
}

fn read_started(sets: &Sets) -> Option<Started> {
    read_json(&sets.0.join("started.json")).ok()?
}

/// The set that a game is about to be started with.
pub(crate) struct StartWith {
    sets: Sets,
    set: Option<Set>,
    lacks_files: bool,
}

impl StartWith {
    /// Reads which set counts. An error is one for co-admins to repair, by another choice.
    pub fn the_current_set(data_dir: &Path) -> Result<Self, String> {
        let sets = Sets::of(data_dir);
        match sets.current() {
            Ok(set) => Ok(Self {
                sets,
                set,
                lacks_files: false,
            }),
            Err(error) => Err(format!(
                "Which scripts it has is not known. Choose earlier ones, or none, under its \
                 scripts. {error}."
            )),
        }
    }

    /// 0 for a server that never had one.
    pub fn number(&self) -> u32 {
        self.set.as_ref().map_or(0, |set| set.number)
    }

    /// Those that co-admins chose, for a set that has any.
    pub fn recipes(&self) -> Vec<Recipe> {
        let scripts = self.set.iter().flat_map(|set| &set.scripts);
        scripts.map(|script| script.recipe.clone()).collect()
    }

    /// What TES3MP is to be shown, for a set with scripts in it. Without one it starts as if
    /// Lerevar knew no scripts.
    pub fn lua_folder(&self) -> Option<PathBuf> {
        let set = self.set.as_ref()?;
        (!set.scripts.is_empty()).then(|| self.sets.lua_folder(set.number))
    }

    /// Deletes what a host that was killed has left of a trial start. Not while somebody
    /// changes the scripts, whose trial this may be: they hold `changes`.
    pub fn clear_left_behind(&self, changes: &tokio::sync::Mutex<()>) {
        // Others give up when it is held, so it is for no more than there is to do.
        if self.sets.left_behind().is_empty() {
            return;
        }
        if let Ok(_nobody_else) = changes.try_lock() {
            self.sets.clear_left_behind();
        }
    }

    /// Everything that comes before the game, which does not run. Nothing here keeps it from
    /// starting: what goes wrong is in the log.
    pub fn prepare(&mut self, data_dir: &Path, instance_root: &Path, ending: impl Fn() -> bool) {
        let started = read_started(&self.sets);
        let is_new = started.as_ref().map_or(0, |started| started.set) != self.number();
        if !is_new && !started.is_some_and(|started| started.lacks_files) {
            return;
        }
        let tes3mp = instance_tes3mp_dir(instance_root);
        if is_new {
            // It logs why there is none, and co-admins see it with the scripts.
            let _ = copy_world(data_dir, &tes3mp, ending);
        }
        let brought = self.bring_data(&tes3mp);
        self.lacks_files = brought.is_err();
        if let Err(error) = brought {
            log::error!(
                "The files and settings of server scripts are not in server/data. The next start \
                 tries again: {error}"
            );
        }
    }

    fn bring_data(&self, tes3mp: &Path) -> Result<(), String> {
        let Some(set) = &self.set else {
            return Ok(());
        };
        let files = set.scripts.iter();
        let files = files.map(|script| self.sets.files(set.number, &script.recipe.name));
        let files = files.collect::<Result<Vec<_>, _>>()?;
        let has_settings = set
            .scripts
            .iter()
            .any(|script| script.settings.file.is_some());
        if files.iter().all(|files| files.data.is_empty()) && !has_settings {
            return Ok(());
        }
        let home = server_home(tes3mp).ok_or("the server's cfg does not say where its home is")?;
        let custom = OpenFolder::open(&home.join("data"))
            .and_then(|data| data.make_folder(OsStr::new("custom")));
        custom
            .and_then(|custom| {
                bring_data(&custom, files.iter())?;
                bring_settings(&self.sets, set, &custom)
            })
            .map_err(|error| error.to_string())
    }

    /// The game has been started with it.
    pub fn note(&self) {
        let now = Started {
            set: self.number(),
            lacks_files: self.lacks_files,
        };
        let before = read_started(&self.sets).unwrap_or_default();
        if before == now {
            return;
        }
        if let Err(error) = write_json(&self.sets.0.join("started.json"), &now) {
            log::error!("Cannot note which scripts the game was started with: {error}");
        }
    }
}
