//! The scripts that one server has.
//!
//! A **set** is a whole choice of scripts. It is written once and never changed, in
//! `<data dir>/.lerevar/scripts/sets/<number>/`:
//!
//! - `set.json`: the number, when, by whom, and each script with its recipe and commit
//! - `files/<script>/`: its files as they are in its repository, `lua/` those that are loaded
//!   and `data/` those for `server/data/custom`
//! - `lua/`: what TES3MP is shown ([`loader`]), with what co-admins have set in the scripts
//! - `defaults/`, `settings/` and `before/`: the scripts' settings files ([`settings`])
//! - `stopped-the-game`: there once one of its scripts did. It is the one thing that comes
//!   later
//!
//! So a server starts without the copies of the repositories, and keeps its scripts when the
//! owner of the host takes an approval back.
//!
//! `scripts.json` beside `sets/` says which set counts from the next start of the game on.
//! If it cannot be read nothing is guessed: the server does not start, and a co-admin's next
//! choice writes it anew. `started.json` says which set the game was started with the last
//! time.
//!
//! [`choice`] makes a set of what a co-admin asks for, [`trial`] starts a server with it
//! beside the real one, [`change`] is what the routes do, and [`start`] what a start of the
//! game does with the set that counts.

mod change;
mod choice;
mod loader;
mod settings;
mod start;
mod trial;

pub(crate) use change::{
    change_scripts, copy_current_set, dismiss_problem, show, take_back, NotChanged, Reason, Server,
};
#[cfg(target_os = "linux")]
pub(crate) use loader::{IN_TRIAL, LUA_PATH, PLACE};
pub(crate) use settings::show_settings;
use start::started;
pub(crate) use start::StartWith;

use std::io::{Error, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::settings::{files_to_run, KeptSettings};
use super::{Recipe, ScriptFile};
use crate::hosted_servers::{delete, MakingFolder};
use crate::instance_data::{lerevar_dir, replace_file};

const VERSION: u32 = 1;
/// How many sets are kept, the one that counts included.
const KEPT: usize = 10;
const STOPPED_THE_GAME: &str = "stopped-the-game";

/// What `set.json` says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Set {
    version: u32,
    #[serde(rename = "set")]
    pub number: u32,
    /// RFC 3339.
    pub at: String,
    pub by: String,
    /// In the order in which they are loaded.
    pub scripts: Vec<SetScript>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetScript {
    pub recipe: Recipe,
    pub commit: String,
    pub date: String,
    pub tag: Option<String>,
    /// It is there because another needs it, and goes with the last of those.
    pub added_unasked: bool,
    #[serde(default)]
    pub settings: KeptSettings,
}

impl Set {
    fn script(&self, name: &str) -> Option<&SetScript> {
        self.scripts
            .iter()
            .find(|script| script.recipe.name == name)
    }
}

/// A script's files as they are in its repository.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Files {
    /// Below `scripts/custom`.
    pub lua: Vec<ScriptFile>,
    /// For `server/data/custom`.
    pub data: Vec<ScriptFile>,
}

#[derive(Serialize, Deserialize)]
struct Counts {
    version: u32,
    current: u32,
}

/// The folder that a server's sets are in.
pub(crate) struct Sets(PathBuf);

impl Sets {
    pub fn of(data_dir: &Path) -> Self {
        Self(lerevar_dir(data_dir).join("scripts"))
    }

    fn set_folder(&self, number: u32) -> PathBuf {
        self.0.join("sets").join(number.to_string())
    }

    /// What TES3MP is shown of a set.
    pub fn lua_folder(&self, number: u32) -> PathBuf {
        self.set_folder(number).join("lua")
    }

    /// The set that counts, and `None` for a server that never had one.
    pub fn current(&self) -> Result<Option<Set>, String> {
        let path = self.0.join("scripts.json");
        let counts: Option<Counts> = read_json(&path)?;
        let Some(counts) = counts else {
            return Ok(None);
        };
        if counts.version != VERSION {
            return Err(format!(
                "{} is of another version of Lerevar",
                path.display()
            ));
        }
        self.read(counts.current).map(Some)
    }

    pub fn read(&self, number: u32) -> Result<Set, String> {
        let path = self.set_folder(number).join("set.json");
        let set: Option<Set> = read_json(&path)?;
        let set = set.ok_or_else(|| format!("{} is not there", path.display()))?;
        if set.version != VERSION {
            return Err(format!(
                "{} is of another version of Lerevar",
                path.display()
            ));
        }
        Ok(set)
    }

    /// Which there are, the newest first.
    pub fn numbers(&self) -> Vec<u32> {
        let folders = std::fs::read_dir(self.0.join("sets"));
        let names = folders.into_iter().flatten().flatten();
        let mut numbers: Vec<u32> = names
            .filter_map(|folder| folder.file_name().to_str()?.parse().ok())
            .collect();
        numbers.sort_unstable_by(|a, b| b.cmp(a));
        numbers
    }

    /// Whether a script of the set `number` has stopped the game, or one of the set that it was
    /// made from by going back.
    pub fn has_stopped_the_game(&self, number: u32) -> bool {
        self.set_folder(number).join(STOPPED_THE_GAME).exists()
    }

    pub fn note_that_it_stopped_the_game(&self, number: u32) -> std::io::Result<()> {
        std::fs::write(self.set_folder(number).join(STOPPED_THE_GAME), "")
    }

    /// The files of a script that is in the set `number`.
    fn files(&self, number: u32, script: &str) -> Result<Files, String> {
        let folder = self.set_folder(number).join("files").join(script);
        let read = |part: &str| {
            let mut files = Vec::new();
            read_below(&folder.join(part), "", &mut files)
                .map_err(|error| format!("Cannot read {}: {error}", folder.display()))?;
            Ok::<_, String>(files)
        };
        Ok(Files {
            lua: read("lua")?,
            data: read("data")?,
        })
    }

    /// A folder for a set that does not count yet. It goes with what is returned.
    fn make(&self) -> std::io::Result<Unfinished> {
        std::fs::create_dir_all(&self.0)?;
        let making = MakingFolder::in_folder(&self.0);
        let place = making.place_for("set").map_err(Error::other)?;
        std::fs::create_dir(&place)?;
        Ok(Unfinished { making, place })
    }

    fn left_behind(&self) -> Vec<PathBuf> {
        let making = MakingFolder::in_folder(&self.0);
        making.left_behind().unwrap_or_default()
    }

    /// Deletes what a host that was killed has left. Only while nobody changes scripts.
    fn clear_left_behind(&self) {
        let making = MakingFolder::in_folder(&self.0);
        let left = self.left_behind();
        for error in left.iter().filter_map(|path| delete(&making, path).err()) {
            log::error!("{error}");
        }
    }

    /// The set in `made` counts from now on, under the next number.
    fn count(&self, made: &Unfinished, mut set: Set) -> std::io::Result<u32> {
        let before = self.current().ok().flatten().map(|set| set.number);
        let newest = self.numbers().first().copied().max(before).unwrap_or(0);
        set.number = newest
            .checked_add(1)
            .ok_or_else(|| Error::other("there are no numbers left"))?;
        let about = serde_json::to_vec_pretty(&set)?;
        write_new(&made.set().join("set.json"), &about)?;
        std::fs::create_dir_all(self.0.join("sets"))?;
        std::fs::rename(made.set(), self.set_folder(set.number))?;
        let counts = Counts {
            version: VERSION,
            current: set.number,
        };
        if let Err(error) = write_json(&self.0.join("scripts.json"), &counts) {
            let _ = std::fs::rename(self.set_folder(set.number), made.set());
            return Err(error);
        }
        self.keep_the_last(set.number);
        Ok(set.number)
    }

    fn keep_the_last(&self, current: u32) {
        let started = started(self);
        let making = MakingFolder::in_folder(&self.0);
        for number in self.numbers().into_iter().skip(KEPT) {
            if number == current || Some(number) == started {
                continue;
            }
            // In one step, so that no half of one is left.
            let gone = making.place_for("old").and_then(|place| {
                std::fs::rename(self.set_folder(number), &place)
                    .map_err(|error| format!("Cannot delete the set {number}: {error}"))?;
                delete(&making, &place)
            });
            if let Err(error) = gone {
                log::error!("{error}");
            }
        }
    }
}

/// A set that is being made and tried, with all that belongs to that.
struct Unfinished {
    making: MakingFolder,
    place: PathBuf,
}

impl Unfinished {
    fn set(&self) -> PathBuf {
        self.place.join("set")
    }

    /// What a run of the trial start writes to.
    fn trial(&self, run: &str) -> PathBuf {
        self.place.join(run)
    }

    /// Writes the files of `scripts`, which are in their order.
    fn write(&self, scripts: &[(SetScript, Files)]) -> std::io::Result<()> {
        let set = self.set();
        let lua = set.join("lua");
        std::fs::create_dir_all(lua.join("custom"))?;
        let recipes = scripts.iter().map(|(script, _)| &script.recipe);
        write_new(
            &lua.join("customScripts.lua"),
            loader::CUSTOM_SCRIPTS.as_bytes(),
        )?;
        write_new(
            &lua.join("lerevarScripts.lua"),
            loader::loader(recipes).as_bytes(),
        )?;
        for (script, files) in scripts {
            let own = set.join("files").join(&script.recipe.name);
            for file in &files.lua {
                write_new(&own.join("lua").join(&file.path), &file.contents)?;
            }
            let running = files_to_run(&script.recipe, &files.lua, &script.settings);
            for file in running.map_err(Error::other)? {
                write_new(&lua.join("custom").join(&file.path), &file.contents)?;
            }
            for file in &files.data {
                write_new(&own.join("data").join(&file.path), &file.contents)?;
            }
        }
        Ok(())
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Err(error) = delete(&self.making, &self.place) {
            log::error!("{error}");
        }
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    let cannot = |error: String| format!("Cannot read {}: {error}", path.display());
    match std::fs::read(path) {
        Ok(contents) => serde_json::from_slice(&contents)
            .map(Some)
            .map_err(|error| cannot(error.to_string())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(cannot(error.to_string())),
    }
}

/// Whoever is stopped meanwhile leaves the one from before.
fn write_json(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let contents = serde_json::to_vec_pretty(value)?;
    replace_file(path, &contents).map_err(Error::other)
}

/// Writes a file that is not there yet, and the folders that it is in, down to the disk.
fn write_new(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut file = std::fs::File::create_new(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// The files in a folder that only the host writes to, by their path in it.
fn read_below(folder: &Path, below: &str, files: &mut Vec<ScriptFile>) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(folder) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    let mut entries = entries.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_str().ok_or(ErrorKind::InvalidData)?;
        let path = format!("{below}{name}");
        if entry.file_type()?.is_dir() {
            read_below(&entry.path(), &format!("{path}/"), files)?;
        } else {
            let contents = std::fs::read(entry.path())?;
            files.push(ScriptFile { path, contents });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_scripts::sets::start::StartWith;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch() -> Scratch {
        let name = format!("lerevar-sets-{}", uuid::Uuid::new_v4());
        let scratch = Scratch(std::env::temp_dir().join(name));
        std::fs::create_dir_all(&scratch.0).unwrap();
        scratch
    }

    fn script() -> (SetScript, Files) {
        let recipe = serde_json::json!({
            "name": "hello", "source": "https://example.org/hello", "path": "hello.lua",
            "place": "hello.lua", "module": "custom.hello", "data": ["hello.json"],
        });
        let script = SetScript {
            recipe: serde_json::from_value(recipe).unwrap(),
            commit: "0".repeat(40),
            date: String::new(),
            tag: None,
            added_unasked: false,
            settings: KeptSettings::default(),
        };
        let file = |path: &str| ScriptFile {
            path: path.to_string(),
            contents: path.as_bytes().to_vec(),
        };
        let files = Files {
            lua: vec![file("hello.lua")],
            data: vec![file("hello.json")],
        };
        (script, files)
    }

    fn count(sets: &Sets, scripts: &[(SetScript, Files)]) -> u32 {
        let made = sets.make().unwrap();
        made.write(scripts).unwrap();
        let set = Set {
            version: VERSION,
            number: 0,
            at: String::new(),
            by: "ada".to_string(),
            scripts: scripts.iter().map(|(script, _)| script.clone()).collect(),
        };
        sets.count(&made, set).unwrap()
    }

    #[test]
    fn a_server_made_from_another_has_its_scripts_as_its_first_set() {
        let scratch = scratch();
        let (from, to) = (scratch.0.join("from"), scratch.0.join("to"));
        copy_current_set(&from, &to, "grace").unwrap();
        assert_eq!(Sets::of(&to).current().unwrap(), None);

        let sets = Sets::of(&from);
        count(&sets, &[]);
        assert_eq!(count(&sets, &[script()]), 2);
        copy_current_set(&from, &to, "grace").unwrap();
        let copy = Sets::of(&to);
        let set = copy.current().unwrap().unwrap();
        assert_eq!((set.number, set.by.as_str()), (1, "grace"));
        assert_eq!(set.scripts, [script().0]);
        assert_eq!(copy.numbers(), [1]);
        assert_eq!(copy.files(1, "hello").unwrap(), script().1);
        let loaded = copy.lua_folder(1).join("custom/hello.lua");
        assert_eq!(std::fs::read(loaded).unwrap(), b"hello.lua");
        assert!(copy.left_behind().is_empty());
    }

    #[test]
    fn what_a_killed_host_left_goes_unless_somebody_changes_the_scripts() {
        let scratch = scratch();
        let sets = Sets::of(&scratch.0);
        std::mem::forget(sets.make().unwrap());
        let start = StartWith::the_current_set(&scratch.0).unwrap();
        let changes = tokio::sync::Mutex::new(());
        let change = changes.try_lock().unwrap();
        start.clear_left_behind(&changes);
        assert_eq!(sets.left_behind().len(), 1);
        drop(change);
        start.clear_left_behind(&changes);
        assert!(sets.left_behind().is_empty());
    }

    #[test]
    fn files_that_could_not_be_brought_are_brought_at_the_next_start() {
        let scratch = scratch();
        let home = scratch.0.join("tes3mp/server");
        std::fs::create_dir_all(home.join("data")).unwrap();
        let cfg = "[Plugins]\nhome = ./server\n";
        std::fs::write(scratch.0.join("tes3mp/tes3mp-server-default.cfg"), cfg).unwrap();
        let data_dir = scratch.0.join("data");
        let sets = Sets::of(&data_dir);
        count(&sets, &[script()]);
        let start = || {
            let mut start = StartWith::the_current_set(&data_dir).unwrap();
            start.prepare(&data_dir, &scratch.0, || false);
            start.note();
            assert_eq!(started(&sets), Some(1));
        };
        // Something else lies in the place of the folder.
        let custom = home.join("data/custom");
        std::fs::write(&custom, "").unwrap();
        start();
        std::fs::remove_file(&custom).unwrap();
        start();
        let brought = custom.join("hello.json");
        assert_eq!(std::fs::read(&brought).unwrap(), b"hello.json");
        // Once they were there they are the script's.
        std::fs::remove_file(&brought).unwrap();
        start();
        assert!(!brought.exists());
    }

    /// A script writes there, and the host then reads and writes there by itself.
    #[cfg(unix)]
    #[test]
    fn links_in_the_folder_of_the_scripts_data_are_not_followed() {
        use crate::instance_setup::OpenFolder;

        let scratch = scratch();
        let secret = scratch.0.join("secret");
        std::fs::write(&secret, "of the host").unwrap();
        let (real, copy) = (scratch.0.join("real"), scratch.0.join("copy"));
        for folder in [&real, &copy] {
            std::fs::create_dir(folder).unwrap();
        }
        std::os::unix::fs::symlink(&secret, real.join("linked")).unwrap();
        std::os::unix::fs::symlink(&secret, real.join("hello.json")).unwrap();
        // As long as a name can be.
        let plain = "p".repeat(255);
        std::fs::write(real.join(&plain), "of a script").unwrap();
        let opened = |path: &Path| OpenFolder::open(path).unwrap();
        trial::copy_plain_files(&opened(&real), &copy, 1, &mut (1000, 10)).unwrap();
        let copied = std::fs::read_dir(&copy).unwrap();
        let copied: Vec<_> = copied.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(copied, [plain.as_str()]);

        trial::bring_data(&opened(&real), [script().1].iter()).unwrap();
        assert_eq!(std::fs::read(&secret).unwrap(), b"of the host");
    }
}
