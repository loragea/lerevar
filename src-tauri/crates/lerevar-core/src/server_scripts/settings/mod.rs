//! What a co-admin can set in a server script.
//!
//! Most scripts have their settings in one of two places: in constants at the top of their Lua
//! ([`constants`]), or in a JSON file that DataManager makes in `server/data/custom` when there
//! is none ([`json`]). Which one a script has is known once it has run. This knows nothing of
//! where a set of scripts lies on disk. Whoever keeps the sets does this:
//!
//! **When a set is chosen,** for each script a [`SettingsChange`]:
//!
//! 1. [`SettingsChange::begin`] with the files of the version as they are in the repository.
//!    Those of [`SettingsChange::files`] are the ones to run.
//! 2. The trial start runs with none of the settings files in its `server/data/custom`, so that
//!    each script makes its own. The loader has [`FILE_NAME_LUA`], and its lines go through
//!    [`noted_name`]. The first line for a script counts.
//! 3. [`SettingsChange::after_first_run`] with what the script made ([`file_name`]), with the
//!    file that the server has, and with the `defaults/` of the set that the server's file
//!    is from. The files may be others after that.
//! 4. The trial start runs again with [`SettingsChange::file`] in its `server/data/custom`, if a
//!    script has one. Without any, one run is enough.
//!
//! **In the set** are kept: [`SettingsChange::kept`] in `set.json`; for a script with a file also
//! what it made, as `defaults/<file>`, what counts from the next start, as `settings/<file>`, and
//! what the server had when the set was made, as `before/<file>`.
//!
//! **At the first start with the set,** and at no other, each file of `settings/` goes to
//! `server/data/custom`, through [`at_the_first_start`]. It is read and written there by means
//! of `OpenFolder`, since scripts write in that folder. After that the file is the script's.
//! A set that is chosen again gets a copy without `before/`: it brings back its settings
//! as they were.
//!
//! **To show them,** [`shown`] gets the server's file, or that of `settings/` as long as the
//! game was not started with the set.

mod constants;
mod json;
mod tokens;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::recipe::is_place_name;
use super::{Recipe, ScriptFile};
use crate::admin::{AdminScriptSetting, AdminScriptSettings, AdminScriptSettingsKind};
use constants::Constant;

/// Defines `settings_names(running, say)`, see there.
pub const FILE_NAME_LUA: &str = include_str!("file_name.lua");

/// No settings file is larger, and none is read further.
pub const LARGEST_FILE: usize = json::LARGEST_FILE;

const MOST_CONSTANTS: usize = 500;
const MOST_CHANGES: usize = 1000;
const MOST_ITEMS: usize = 1000;
const MOST_LETTERS: usize = 4000;

/// What `set.json` has of a script's settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KeptSettings {
    /// The file in `server/data/custom`, for a script that has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// What co-admins have set in the Lua, by [`AdminScriptSetting::key`].
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub constants: Map<String, Value>,
    /// What the version itself has for those.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub own: Map<String, Value>,
    /// What was set for an earlier version and counts no longer.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<String>,
}

/// The file in `server/data/custom` for a name that a script gave to DataManager. `None` for one
/// that is no plain name.
pub fn file_name(name: &str) -> Option<String> {
    let file = format!("__config_{name}.json");
    is_place_name(&file).then_some(file)
}

/// The script and the name in a line that [`FILE_NAME_LUA`] says, without what the loader
/// puts in front of it.
pub fn noted_name(line: &str) -> Option<(&str, &str)> {
    line.trim_end()
        .strip_prefix("settings of ")?
        .split_once(": ")
}

/// The settings of one script on their way into a new set.
#[derive(Debug, Clone)]
pub struct SettingsChange {
    script: String,
    published: Vec<ScriptFile>,
    changed: Vec<ScriptFile>,
    kept: KeptSettings,
    /// Changes that name a constant.
    of_constants: Map<String, Value>,
    /// Those that are for the file, by JSON pointer.
    of_file: Map<String, Value>,
    file: Option<Value>,
}

impl SettingsChange {
    /// `before` is what the server's set has for the script so far, and `is_same_version` whether
    /// that is for the same files. `published` has the Lua by its path below `scripts/custom`. `changes` is [`crate::admin::AdminScriptChoice::settings`].
    /// An error is a sentence for the co-admin.
    pub fn begin(
        recipe: &Recipe,
        published: Vec<ScriptFile>,
        before: &KeptSettings,
        is_same_version: bool,
        changes: &Map<String, Value>,
    ) -> Result<Self, String> {
        let script = recipe.name.clone();
        if changes.len() > MOST_CHANGES {
            return Err(format!("These are too many settings for {script}"));
        }
        for (key, value) in changes {
            is_fit(value).map_err(|why| format!("{} of {script} {why}", quoted(key)))?;
        }
        let tidied = changes.iter().map(|(k, v)| (k.clone(), json::tidied(v)));
        let (of_file, of_constants) = tidied.partition(|(key, _)| key.starts_with('/'));
        let mut change = Self {
            script,
            changed: published.clone(),
            published,
            kept: KeptSettings::default(),
            of_constants,
            of_file,
            file: None,
        };
        if is_same_version {
            change.kept.dropped = before.dropped.clone();
        }
        change.set_constants(recipe, before)?;
        Ok(change)
    }

    fn set_constants(&mut self, recipe: &Recipe, before: &KeptSettings) -> Result<(), String> {
        let offered = offered_constants(recipe, &self.published, &Map::new());
        let of_name = |key: &str| offered.iter().find(|(name, _)| name == key);
        for (key, value) in &before.constants {
            match of_name(key) {
                Some((_, constant)) if json::is_same_type(&constant.default, value) => {
                    self.kept.constants.insert(key.clone(), value.clone());
                }
                _ => self.kept.dropped.push(key.clone()),
            }
        }
        for (key, value) in &self.of_constants {
            let Some((_, constant)) = of_name(key) else {
                return Err(no_setting(&self.script, key));
            };
            if value.is_null() {
                self.kept.constants.shift_remove(key);
            } else if json::is_same_type(&constant.default, value) {
                self.kept.constants.insert(key.clone(), value.clone());
            } else {
                return Err(wrong_type(&self.script, key, &constant.default));
            }
            self.kept.dropped.retain(|dropped| dropped != key);
        }
        for (key, _) in &self.kept.constants {
            if let Some((_, constant)) = of_name(key) {
                self.kept.own.insert(key.clone(), constant.default.clone());
            }
        }
        self.changed = with_constants(recipe, &self.published, &self.kept.constants)?;
        Ok(())
    }

    /// The files of the script as they are to run.
    pub fn files(&self) -> &[ScriptFile] {
        &self.changed
    }

    /// `asked` is the name that the script gave to DataManager, if it did, and `made` the file
    /// that came of it. `server` is the one that the server has, and `before` the defaults of
    /// the version that this one is from, if the host has them.
    pub fn after_first_run(
        &mut self,
        asked: Option<&str>,
        made: Option<&[u8]>,
        server: Option<&[u8]>,
        before: Option<&[u8]>,
    ) -> Result<(), String> {
        let name = asked.and_then(file_name);
        let defaults = made.and_then(json::read);
        let defaults = defaults.filter(|defaults| !json::entries(defaults).is_empty());
        let (Some(name), Some(defaults)) = (name, defaults) else {
            return match self.of_file.keys().next() {
                Some(key) => Err(no_setting(&self.script, key)),
                None => Ok(()),
            };
        };
        // The page shows the file and no constants then, and so none may count unseen.
        if let Some(key) = self.of_constants.keys().next() {
            return Err(no_setting(&self.script, key));
        }
        let constants = std::mem::take(&mut self.kept.constants);
        self.kept.own.clear();
        let mut dropped = std::mem::take(&mut self.kept.dropped);
        dropped.extend(constants.into_iter().map(|(key, _)| key));
        self.changed.clone_from(&self.published);

        let mut value = defaults.clone();
        if let Some(server) = server {
            // TES3MP would write the defaults over a file that it cannot read.
            match json::read(server) {
                None => dropped.push(name.clone()),
                Some(server) => {
                    let before = before.and_then(json::read);
                    let merged = json::merged(&defaults, before.as_ref(), &server);
                    value = merged.0;
                    dropped.extend(merged.1);
                }
            }
        }
        for (way, to) in &self.of_file {
            let default = defaults.pointer(way);
            let Some(now) = json::entry(&value, way) else {
                return Err(no_setting(&self.script, way));
            };
            if !to.is_null() && !json::may_become(now, default, to) {
                return Err(wrong_type(&self.script, way, now));
            }
            let to = if to.is_null() { default } else { Some(to) };
            json::set(&mut value, way, to.cloned());
            dropped.retain(|dropped| dropped != way);
        }
        let is_whole =
            json::read(&json::write(&value)).is_some_and(|read| json::is_same(&read, &value));
        if !is_whole {
            return Err(format!("The settings of {} are too long", self.script));
        }
        self.kept.dropped = json::without_doubles(dropped);
        self.kept.file = Some(name);
        self.file = Some(value);
        Ok(())
    }

    /// The name of the settings file and what is to be in it, for a script that has one.
    pub fn file(&self) -> Option<(&str, Vec<u8>)> {
        let (name, value) = self.kept.file.as_deref().zip(self.file.as_ref())?;
        Some((name, json::write(value)))
    }

    pub fn kept(&self) -> &KeptSettings {
        &self.kept
    }
}

/// What goes to `server/data/custom` at the first start with a set: `chosen`, with what was
/// changed in the server's file since the set was made. `before` is that file as it was then,
/// and `now` as it is.
pub fn at_the_first_start(chosen: &[u8], before: Option<&[u8]>, now: Option<&[u8]>) -> Vec<u8> {
    let read = |file: Option<&[u8]>| file.and_then(json::read);
    match (json::read(chosen), read(before), read(now)) {
        (Some(chosen), Some(before), Some(now)) if !json::is_same(&before, &now) => {
            json::write(&json::merged(&chosen, Some(&before), &now).0)
        }
        _ => chosen.to_vec(),
    }
}

/// What the page shows. `files` are those that run. For a script with a file, `defaults` is what
/// it made and `now` what counts.
pub fn shown(
    recipe: &Recipe,
    files: &[ScriptFile],
    kept: &KeptSettings,
    defaults: Option<&[u8]>,
    now: Option<&[u8]>,
) -> AdminScriptSettings {
    let entries: Vec<_> = if kept.file.is_some() {
        let defaults = defaults.and_then(json::read).unwrap_or_default();
        let now = now.and_then(json::read).unwrap_or_else(|| defaults.clone());
        let entry = |(key, value): (String, &Value)| AdminScriptSetting {
            default: defaults.pointer(&key).cloned().unwrap_or_default(),
            value: value.clone(),
            key,
            explanation: None,
        };
        let mut entries = json::entries(&now);
        // Lua writes the file in another order at every start.
        entries.sort_by_cached_key(|(key, _)| json::place_in_order(key));
        entries.into_iter().map(entry).collect()
    } else {
        let entry = |(key, constant): (String, Constant)| AdminScriptSetting {
            key,
            value: constant.value,
            default: constant.default,
            explanation: constant.explanation,
        };
        let constants = offered_constants(recipe, files, &kept.own);
        constants.into_iter().map(entry).collect()
    };
    let kind = match (&kept.file, entries.is_empty()) {
        (Some(_), _) => AdminScriptSettingsKind::File,
        (None, false) => AdminScriptSettingsKind::Constants,
        (None, true) => AdminScriptSettingsKind::None,
    };
    AdminScriptSettings {
        kind,
        entries,
        dropped: kept.dropped.clone(),
    }
}

/// The constants of a script with their keys: the name, and for a file beside the one that is
/// loaded first `<file>:<name>`.
fn offered_constants(
    recipe: &Recipe,
    files: &[ScriptFile],
    own: &Map<String, Value>,
) -> Vec<(String, Constant)> {
    let mut found = Vec::new();
    for (prefix, file) in lua_files(recipe, files) {
        let constants =
            constants::constants(&file.contents, |name| own.get(&format!("{prefix}{name}")));
        let named = constants
            .into_iter()
            .map(|constant| (format!("{prefix}{}", constant.name), constant));
        found.extend(named);
    }
    found.truncate(MOST_CONSTANTS);
    found
}

/// The Lua of a script, the file that is loaded first in front, each with what its keys begin
/// with.
fn lua_files<'a>(recipe: &Recipe, files: &'a [ScriptFile]) -> Vec<(String, &'a ScriptFile)> {
    let module = recipe.module.split_once('.').map(|(_, module)| module);
    let main = module.unwrap_or_default().replace('.', "/") + ".lua";
    let lua = files.iter().filter(|file| file.path.ends_with(".lua"));
    let (first, others): (Vec<_>, Vec<_>) = lua.partition(|file| file.path == main);
    let first = first.into_iter().map(|file| (String::new(), file));
    let others = others.into_iter().map(|file| {
        let path = file.path.strip_prefix(&recipe.place);
        (format!("{}:", path.unwrap_or(&file.path)), file)
    });
    first.chain(others).collect()
}

fn with_constants(
    recipe: &Recipe,
    files: &[ScriptFile],
    values: &Map<String, Value>,
) -> Result<Vec<ScriptFile>, String> {
    let mut changed = files.to_vec();
    for (prefix, file) in lua_files(recipe, files) {
        let of_this = values.iter().filter_map(|(key, value)| {
            let name = key.strip_prefix(prefix.as_str())?;
            (!name.contains(':')).then_some((name, value))
        });
        let of_this: Vec<_> = of_this.collect();
        if of_this.is_empty() {
            continue;
        }
        let contents = constants::with_values(&file.contents, &of_this)
            .map_err(|why| format!("{}: {why}", recipe.name))?;
        for changed in changed.iter_mut().filter(|other| other.path == file.path) {
            changed.contents.clone_from(&contents);
        }
    }
    Ok(changed)
}

/// Whether a value from a co-admin is one that a setting may have at all.
fn is_fit(value: &Value) -> Result<(), &'static str> {
    match value {
        Value::Null | Value::Bool(_) => Ok(()),
        Value::Number(number) => {
            let is_exact = |n: f64| n.abs() <= constants::LARGEST_WHOLE;
            match number.as_f64().is_some_and(is_exact) {
                true => Ok(()),
                false => Err("is too large a number"),
            }
        }
        Value::String(text) if text.chars().count() > MOST_LETTERS => Err("is too long"),
        Value::String(text) => {
            let is_shown = |c: char| !c.is_control() || matches!(c, '\n' | '\t');
            match text.chars().all(is_shown) {
                true => Ok(()),
                false => Err("has a character that no text has"),
            }
        }
        Value::Array(list) if list.len() > MOST_ITEMS => Err("has too many items"),
        Value::Array(list) => {
            let is_item = |item: &Value| !matches!(item, Value::Null | Value::Array(_));
            match list.iter().all(is_item) {
                true => list.iter().try_for_each(is_fit),
                false => Err("may only have numbers, texts, true and false in it"),
            }
        }
        Value::Object(_) => Err("cannot be set as a whole"),
    }
}

fn no_setting(script: &str, key: &str) -> String {
    format!("{script} has no setting {}", quoted(key))
}

fn wrong_type(script: &str, key: &str, now: &Value) -> String {
    let what = match now {
        Value::Bool(_) => "true or false",
        Value::Number(_) => "a number",
        Value::String(_) => "a text",
        _ => "a list of the same kind of items",
    };
    format!("{} of {script} has to be {what}", quoted(key))
}

/// A key as the co-admin sent it, short enough for a sentence.
fn quoted(key: &str) -> String {
    let start: String = key.chars().take(100).collect();
    format!("{start:?}")
}

#[cfg(test)]
mod tests;
