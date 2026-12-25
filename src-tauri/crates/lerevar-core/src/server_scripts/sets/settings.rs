//! The settings of a set's scripts, on the disk and through a trial start. What they are is in
//! [`crate::server_scripts::settings`].
//!
//! For each script with a settings file a set has that file three times: in `defaults/` as the
//! script made it, in `settings/` as it counts from the first start with the set, and in
//! `before/` as the server had it when the set was made.

use std::ffi::OsStr;
use std::path::Path;

use super::change::{NotChanged, Reason, Server};
use super::loader::MARK;
use super::{read_below, started, write_new, Files, Set, SetScript, Sets, Unfinished};
use crate::admin::{AdminScriptChoice, AdminScriptSettings, AdminScriptSettingsKind};
use crate::instance_setup::{instance_tes3mp_dir, server_home, OpenFolder};
use crate::server_scripts::settings::file_name;
use crate::server_scripts::settings::{
    at_the_first_start, files_to_run, noted_name, shown, SettingsChange, LARGEST_FILE,
};

const DEFAULTS: &str = "defaults";
const CHOSEN: &str = "settings";
const BEFORE: &str = "before";

/// The settings file of one script in a new set.
pub(super) struct SettingsFile {
    pub name: String,
    pub chosen: Vec<u8>,
    defaults: Vec<u8>,
    before: Option<Vec<u8>>,
}

/// What a server has of a settings file.
#[derive(Default)]
struct OfTheServer {
    /// What lies in `server/data/custom`.
    now: Option<Vec<u8>>,
    /// What counts by now. That is another one as long as the game was not started with the set
    /// that counts.
    counts: Option<Vec<u8>>,
    /// What the version made that it is for.
    defaults: Option<Vec<u8>>,
}

/// The folder in which scripts keep their own files, if there is one.
pub(super) fn custom_folder(instance_root: &Path) -> Option<OpenFolder> {
    let home = server_home(&instance_tes3mp_dir(instance_root))?;
    let data = OpenFolder::open(&home.join("data")).ok()?;
    data.folder(OsStr::new("custom")).ok()
}

/// Whether DataManager calls a settings file so.
pub(super) fn is_settings_file(name: &OsStr) -> bool {
    let name = name.to_str().unwrap_or_default();
    name.starts_with("__config_") && name.ends_with(".json")
}

fn bad(why: String) -> NotChanged {
    NotChanged::new(Reason::BadRequest, why)
}

/// Before the first run of a trial: what is asked for in the Lua goes into `scripts`.
pub(super) fn begin(
    scripts: &mut [(SetScript, Files)],
    current: Option<&Set>,
    asked: &[AdminScriptChoice],
) -> Result<Vec<SettingsChange>, NotChanged> {
    let nothing = serde_json::Map::new();
    let mut changes = Vec::new();
    for (script, files) in scripts {
        let recipe = &script.recipe;
        let had = current.and_then(|set| set.script(&recipe.name));
        let is_same = had.is_some_and(|had| had.commit == script.commit && had.recipe == *recipe);
        let asked = asked.iter().find(|choice| choice.name == recipe.name);
        let asked = asked.map_or(&nothing, |choice| &choice.settings);
        let change = SettingsChange::begin(recipe, &files.lua, &script.settings, is_same, asked);
        let change = change.map_err(bad)?;
        script.settings = change.kept().clone();
        changes.push(change);
    }
    Ok(changes)
}

/// After the first run, in which the scripts have made their files in `made` and `said` what
/// they call them.
pub(super) fn after_first_run(
    server: Server,
    current: Option<&Set>,
    changes: Vec<SettingsChange>,
    scripts: &mut [(SetScript, Files)],
    made: &OpenFolder,
    said: &[String],
) -> Result<Vec<SettingsFile>, NotChanged> {
    let sets = server.sets();
    let custom = custom_folder(server.instance_root);
    let said = said.iter().filter_map(|line| {
        let (_, said) = line.split_once(MARK)?;
        noted_name(said)
    });
    let said: Vec<_> = said.collect();
    let mut files: Vec<SettingsFile> = Vec::new();
    for (mut change, (script, _)) in changes.into_iter().zip(scripts) {
        let name = said.iter().find(|(of, _)| *of == script.recipe.name);
        let name = name.map(|(_, name)| *name).filter(|name| {
            // Of two that keep the same file the first has it.
            let file = file_name(name);
            files.iter().all(|other| Some(&other.name) != file.as_ref())
        });
        let file = name.and_then(file_name);
        // A script may have put anything there.
        let defaults = file.as_deref().and_then(|file| read(made, file));
        let has = file
            .as_deref()
            .map(|file| of_the_server(&sets, current, custom.as_ref(), file));
        let has = has.unwrap_or_default();
        change
            .after_first_run(
                name,
                defaults.as_deref(),
                has.counts.as_deref(),
                has.defaults.as_deref(),
            )
            .map_err(bad)?;
        script.settings = change.kept().clone();
        if let (Some((name, chosen)), Some(defaults)) = (change.file(), defaults) {
            files.push(SettingsFile {
                name: name.to_string(),
                chosen,
                defaults,
                before: has.now,
            });
        }
    }
    Ok(files)
}

/// An empty one for one that nobody can read, as TES3MP takes it.
fn read(folder: &OpenFolder, name: &str) -> Option<Vec<u8>> {
    let read = folder.read(name, LARGEST_FILE as u64);
    read.unwrap_or_else(|_| Some(Vec::new()))
}

fn of_the_server(
    sets: &Sets,
    current: Option<&Set>,
    custom: Option<&OpenFolder>,
    file: &str,
) -> OfTheServer {
    let now = custom.and_then(|custom| read(custom, file));
    let has_it = |set: &&Set| {
        let mut scripts = set.scripts.iter();
        scripts.any(|script| script.settings.file.as_deref() == Some(file))
    };
    let Some(set) = current.filter(has_it) else {
        return OfTheServer {
            counts: now.clone(),
            now,
            defaults: None,
        };
    };
    let in_the_set = |part| sets.settings_file(set.number, part, file);
    let counts = match in_the_set(CHOSEN).filter(|_| started(sets) != Some(set.number)) {
        Some(chosen) => {
            let before = in_the_set(BEFORE);
            Some(at_the_first_start(
                &chosen,
                before.as_deref(),
                now.as_deref(),
            ))
        }
        None => now.clone(),
    };
    OfTheServer {
        now,
        counts,
        defaults: in_the_set(DEFAULTS),
    }
}

impl Unfinished {
    pub(super) fn write_settings(&self, files: &[SettingsFile]) -> std::io::Result<()> {
        for file in files {
            let of = |part| self.set().join(part).join(&file.name);
            write_new(&of(CHOSEN), &file.chosen)?;
            write_new(&of(DEFAULTS), &file.defaults)?;
            if let Some(before) = &file.before {
                write_new(&of(BEFORE), before)?;
            }
        }
        Ok(())
    }

    /// As they are in the set `number` of `sets`. Without what that server had then: the set
    /// brings its own settings back.
    pub(super) fn copy_settings(&self, sets: &Sets, number: u32) -> std::io::Result<()> {
        for part in [CHOSEN, DEFAULTS] {
            let mut files = Vec::new();
            read_below(&sets.set_folder(number).join(part), "", &mut files)?;
            for file in files {
                write_new(&self.set().join(part).join(&file.path), &file.contents)?;
            }
        }
        Ok(())
    }
}

impl Sets {
    fn settings_file(&self, number: u32, part: &str, file: &str) -> Option<Vec<u8>> {
        std::fs::read(self.set_folder(number).join(part).join(file)).ok()
    }

    fn settings_of(
        &self,
        set: &Set,
        script: &SetScript,
        custom: Option<&OpenFolder>,
    ) -> Result<AdminScriptSettings, String> {
        let SetScript {
            recipe, settings, ..
        } = script;
        let Some(file) = &settings.file else {
            let files = self.files(set.number, &recipe.name)?;
            let files = files_to_run(recipe, &files.lua, settings)?;
            return Ok(shown(recipe, &files, settings, None, None));
        };
        let has = of_the_server(self, Some(set), custom, file);
        let (defaults, counts) = (has.defaults.as_deref(), has.counts.as_deref());
        Ok(shown(recipe, &[], settings, defaults, counts))
    }

    pub(super) fn settings_kind(&self, set: &Set, script: &SetScript) -> AdminScriptSettingsKind {
        if script.settings.file.is_some() {
            return AdminScriptSettingsKind::File;
        }
        let settings = self.settings_of(set, script, None);
        settings.map_or(AdminScriptSettingsKind::None, |settings| settings.kind)
    }
}

/// `GET /admin/scripts/{name}/settings`.
pub(crate) fn show_settings(server: Server, name: &str) -> Result<AdminScriptSettings, NotChanged> {
    let current = server.current();
    let script = current
        .as_ref()
        .and_then(|set| Some((set, set.script(name)?)));
    let Some((set, script)) = script else {
        let message = "This server has no script of that name.";
        return Err(NotChanged::new(Reason::NotThere, message));
    };
    let custom = custom_folder(server.instance_root);
    let settings = server.sets().settings_of(set, script, custom.as_ref());
    settings.map_err(|error| NotChanged::new(Reason::Failed, error))
}

/// Puts the settings of a set into `custom`, before the first start with it.
pub(super) fn bring_settings(sets: &Sets, set: &Set, custom: &OpenFolder) -> std::io::Result<()> {
    for file in set
        .scripts
        .iter()
        .filter_map(|script| script.settings.file.as_deref())
    {
        let Some(chosen) = sets.settings_file(set.number, CHOSEN, file) else {
            continue;
        };
        let before = sets.settings_file(set.number, BEFORE, file);
        let now = read(custom, file);
        let settings = at_the_first_start(&chosen, before.as_deref(), now.as_deref());
        if now.as_ref() != Some(&settings) {
            custom.replace(file, &settings)?;
        }
    }
    Ok(())
}
