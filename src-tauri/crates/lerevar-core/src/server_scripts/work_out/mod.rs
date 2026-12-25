//! Works out how a script from any repository is loaded.
//!
//! A repository says it in one of these ways, the surest first:
//!
//! 1. A comment of the script or a README has the line `kanaBank = require("custom.kanaBank")`.
//! 2. The code loads another file of its folder as `custom.kanaBank.config`, or the file lies in
//!    `scripts/custom/…` as on a server.
//! 3. There is one `main.lua` in a folder or a repository, whose name is the folder's.
//! 4. The file asks TES3MP to be called and no other file loads it. Then its place is no
//!    matter to anybody.
//!
//! What a script needs is read out of its code: the modules that it loads, and the global names
//! that it uses and neither makes nor finds in TES3MP. Whatever is not sure becomes a
//! [question](AdminScriptQuestion) or a note. Nothing of the repository is ever run, and
//! nothing but names is taken from it: each part of a [`Recipe`] is checked.

mod lines;
mod lua;
mod prose;
mod repository;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::recipe::is_script_name;
use super::{tes3mp, Recipe};
use crate::admin::{AdminFoundScript, AdminFoundScripts, AdminLeftOutFile, AdminScriptQuestion};
use lines::Line;
pub use repository::wanted;
use repository::Repository;

/// How many modules and names of one file are looked up.
const MOST_NAMES: usize = 200;
/// How often scripts that turned up because others need them may change what those are.
const MOST_ROUNDS: usize = 8;
const MOST_NOTES: usize = 6;

/// What a co-admin said about a script that could not be worked out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answers {
    /// The file that is the script.
    pub file: String,
    /// The line with `require` from its description.
    pub line: Option<String>,
    /// The names of the scripts that it needs, if they were asked for them.
    pub needs: Option<Vec<String>>,
}

/// A file that is loaded as a script.
struct Script {
    /// Without `custom`.
    module: Vec<String>,
    global: Option<String>,
    /// Whether its author wrote the line that loads it.
    is_told: bool,
    only_for_others: bool,
    /// Its author wrote several lines that differ, or one for another folder than `custom`.
    is_unsure: bool,
}

/// What a script needs, by what the repository or the shipped list knows.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Need {
    File(usize),
    Known(String),
}

/// What the files of a script show of it.
#[derive(Default)]
struct Shown {
    /// The file itself and those of its folder that it loads.
    parts: BTreeSet<usize>,
    /// Whether it takes its folder with it. If not, it is one file.
    has_folder: bool,
    needs: BTreeSet<Need>,
    /// Those of them whose names only show up in what is called later. They may be for a
    /// setting that is off.
    unsure: BTreeSet<Need>,
    /// What it uses only if it is there.
    welcome: BTreeSet<Need>,
    lacks: BTreeSet<String>,
    /// Another script or its own code uses it by this name.
    global: Option<String>,
}

/// A module that code names, whether it loads it, and the file that it means.
type Named = (Vec<String>, bool, Option<usize>);

struct Work<'a> {
    repository: Repository,
    source: &'a str,
    known: &'a [Recipe],
    /// By the number of their file.
    scripts: BTreeMap<usize, Script>,
    /// The modules in the code of each file.
    modules: Vec<Vec<Named>>,
    /// The files that give a global name a value, or are named so and return one.
    makers: HashMap<String, Vec<usize>>,
    /// Whether a file says that it is loaded as nothing is since TES3MP 0.7.
    older: Vec<bool>,
}

fn is_main(stem: &str) -> bool {
    stem.eq_ignore_ascii_case("main")
}

/// `prices.json`, and not `main.lua` or a name without a kind.
fn is_data(name: &str) -> bool {
    name.contains('.') && !name.ends_with(".lua")
}

/// Whether the name says that nobody is to load the file on a server.
fn is_example(stem: &str) -> bool {
    let stem = stem.to_ascii_lowercase();
    let words = ["example", "examples", "template", "tester", "sample"];
    words
        .iter()
        .any(|word| stem.starts_with(word) || stem.ends_with(word))
}

/// The file of the repository that a shipped recipe loads.
fn file_of(recipe: &Recipe) -> String {
    if !recipe.place.ends_with('/') {
        return recipe.path.clone();
    }
    let inner = recipe.module.splitn(3, '.').nth(2).unwrap_or_default();
    let file = format!("{}.lua", inner.replace('.', "/"));
    match recipe.path.as_str() {
        "" => file,
        folder => format!("{folder}/{file}"),
    }
}

impl<'a> Work<'a> {
    fn new(repository: Repository, source: &'a str, known: &'a [Recipe]) -> Self {
        let mut modules = Vec::new();
        for (at, file) in repository.lua.iter().enumerate() {
            let loads = file.code.loads.iter().map(|text| (text, true));
            let texts = file
                .code
                .texts
                .difference(&file.code.loads)
                .map(|text| (text, false));
            let named = loads.chain(texts).filter_map(|(text, is_loaded)| {
                let module = lines::module(text)?;
                let meant = repository.loaded(&module, at);
                (is_loaded || meant.is_some()).then_some((module, is_loaded, meant))
            });
            modules.push(named.take(MOST_NAMES).collect());
        }
        let mut makers: HashMap<String, Vec<usize>> = HashMap::new();
        for (at, file) in repository.lua.iter().enumerate() {
            let mut names = file.code.makes.clone();
            if file.code.returns.is_some() {
                let folder = file.folders.last().unwrap_or(&repository.name);
                let name = if is_main(&file.stem) {
                    folder
                } else {
                    &file.stem
                };
                names.insert(name.clone());
            }
            for name in names.into_iter().take(MOST_NAMES) {
                makers.entry(name).or_default().push(at);
            }
        }
        let files = repository.lua.iter().enumerate();
        let older = files.map(|(at, lua)| {
            let mut above = repository.descriptions_of(at).into_iter();
            lines::is_loaded_from_elsewhere(&lua.code.comments, &lua.stem)
                || above.any(|above| lines::is_loaded_from_elsewhere(&above.text, &lua.stem))
        });
        let older = older.collect();
        Self {
            repository,
            source,
            known,
            scripts: BTreeMap::new(),
            modules,
            makers,
            older,
        }
    }

    /// Takes the lines with `require` that authors wrote.
    fn take_lines(&mut self) {
        let mut told: Vec<(usize, Line)> = Vec::new();
        for (at, file) in self.repository.lua.iter().enumerate() {
            for line in &file.lines {
                let meant = self.repository.meant(&line.module, &file.folders, Some(at));
                // A line about another file stands there because this one needs it.
                if meant.contains(&at) {
                    told.push((at, line.clone()));
                }
            }
        }
        for description in &self.repository.descriptions {
            let mut here: BTreeMap<usize, Vec<Line>> = BTreeMap::new();
            for line in lines::find(&description.text) {
                // The line of a script that this one needs.
                let whole = format!("custom.{}", line.module.join("."));
                let mut known = self
                    .known
                    .iter()
                    .filter(|known| known.source != self.source);
                if known.any(|known| known.module == whole) {
                    continue;
                }
                for at in self
                    .repository
                    .meant(&line.module, &description.folders, None)
                {
                    here.entry(at).or_default().push(line.clone());
                }
            }
            for (at, mut lines) in here {
                // `DataManager.main` and `marks.main` in the README of marks, with one main.lua.
                let folder = self.repository.lua[at].folders.last();
                let folder = folder.unwrap_or(&self.repository.name);
                if let Some(own) = lines
                    .iter()
                    .position(|line| line.module.first() == Some(folder))
                {
                    lines.swap(0, own);
                }
                told.push((at, lines.swap_remove(0)));
            }
        }
        told.retain(|(at, _)| {
            let lua = &self.repository.lua[*at];
            lua.code.has_hooks || !(is_example(&lua.stem) || self.older[*at])
        });
        for (at, line) in told {
            if let Some(script) = self.scripts.get_mut(&at) {
                let own = self.repository.lua[at].lines.contains(&line);
                script.is_unsure |= own && script.module != line.module;
                script.global = script.global.take().or(line.global);
                continue;
            }
            let script = Script {
                module: line.module,
                global: line.global,
                is_told: true,
                only_for_others: false,
                is_unsure: false,
            };
            self.scripts.insert(at, script);
        }
    }

    /// What a folder is called on a server: as the code in it says, or its scripts, or as here.
    fn folder_name(&self, folders: &[String]) -> Option<String> {
        let here = |file: &usize| self.repository.lua[*file].folders == folders;
        for file in (0..self.modules.len()).filter(here) {
            let mut named = self.modules[file].iter();
            let own = named.find(|(module, _, meant)| {
                let is_here = |meant: usize| self.repository.base(meant, module) == folders;
                module.len() > 1 && meant.is_some_and(is_here)
            });
            if let Some((module, ..)) = own {
                return module.first().cloned();
            }
        }
        let mut told = self
            .scripts
            .iter()
            .filter(|(_, script)| script.module.len() > 1);
        let told =
            told.find(|(file, script)| self.repository.base(**file, &script.module) == folders);
        if let Some((_, script)) = told {
            return script.module.first().cloned();
        }
        let name = folders.last().unwrap_or(&self.repository.name);
        (!Repository::is_for_one_version(name)).then(|| name.clone())
    }

    /// The module of a file whose author wrote no line, or why it is not taken for a script.
    fn module_of(&self, file: usize) -> Result<Vec<String>, String> {
        let lua = &self.repository.lua[file];
        if !lua.code.has_hooks && self.older[file] {
            return Err("It is for a TES3MP before 0.7, which loaded scripts otherwise.".into());
        }
        if is_example(&lua.stem) {
            return Err("Its name says that it is an example.".into());
        }
        let is_main = is_main(&lua.stem);
        if !is_main {
            let mut mains = self.scripts.keys().map(|at| &self.repository.lua[*at]);
            if mains.any(|other| other.stem == "main" && other.folders == lua.folders) {
                return Err("It lies beside a main.lua, and nothing says what it is for.".into());
            }
            if !lua.code.has_hooks {
                return Err("It does not ask TES3MP to be called, and no script uses it.".into());
            }
        }
        let custom = lua.folders.iter().rposition(|folder| folder == "custom");
        let custom = custom.filter(|at| *at == 0 || lua.folders[at - 1] == "scripts");
        if let Some(at) = custom {
            let below = lua.folders[at + 1..].iter().chain([&lua.stem]);
            return Ok(below.cloned().collect());
        }
        let folder = self.folder_name(&lua.folders);
        let loads_its_own = || {
            let mut named = self.modules[file].iter();
            named.any(|(module, _, meant)| module.len() > 1 && meant.is_some())
        };
        match folder {
            Some(folder) if is_main || loads_its_own() => Ok(vec![folder, lua.stem.clone()]),
            _ => Ok(vec![lua.stem.clone()]),
        }
    }

    /// Takes the scripts whose authors wrote no line, and gives back the other files with the
    /// reason for each.
    fn take_the_rest(&mut self) -> BTreeMap<usize, String> {
        let mut parts = BTreeSet::new();
        for (file, named) in self.modules.iter().enumerate() {
            let named = named.iter().filter_map(|(_, _, meant)| *meant);
            parts.extend(named.filter(|meant| *meant != file));
        }
        let mut left_out = BTreeMap::new();
        let files = 0..self.repository.lua.len();
        let (mains, others): (Vec<_>, Vec<_>) =
            files.partition(|file| is_main(&self.repository.lua[*file].stem));
        for file in mains.into_iter().chain(others) {
            if self.scripts.contains_key(&file) {
                continue;
            }
            if parts.contains(&file) {
                left_out.insert(file, "Another file loads it.".to_string());
                continue;
            }
            match self.module_of(file) {
                Err(why) => {
                    left_out.insert(file, why);
                }
                Ok(module) => {
                    let mut script = Script::found(module);
                    script.is_unsure = self.older[file];
                    self.scripts.insert(file, script);
                }
            }
        }
        left_out
    }

    /// Whether no other script lies in the folder that a script would take with it.
    fn is_alone(&self, file: usize, module: &[String]) -> bool {
        let base = self.repository.base(file, module);
        let mut others = self.scripts.keys().filter(|other| **other != file);
        !others.any(|other| self.repository.lua[*other].folders.starts_with(&base))
    }

    fn known_with(&self, is_it: impl Fn(&Recipe) -> bool) -> Option<Need> {
        let mut known = self.known.iter().filter(|recipe| is_it(recipe));
        known.next().map(|recipe| Need::Known(recipe.name.clone()))
    }

    /// Reads what a script needs. A file that turns out to be needed becomes a script too.
    fn show(&mut self, file: usize) -> Shown {
        let module = self.scripts[&file].module.clone();
        let base = self.repository.base(file, &module);
        let is_alone = module.len() > 1 && self.is_alone(file, &module);
        let mut shown = Shown {
            has_folder: is_alone && module.last().is_some_and(|stem| is_main(stem)),
            ..Shown::default()
        };
        let mut left = vec![file];
        while let Some(part) = left.pop() {
            if !shown.parts.insert(part) {
                continue;
            }
            for (named, is_loaded, meant) in self.modules[part].clone() {
                let Some(meant) = meant else {
                    let whole = format!("custom.{}", named.join("."));
                    let known = self.known_with(|known| {
                        let place = known.place.strip_suffix('/');
                        known.module == whole || place == named.first().map(String::as_str)
                    });
                    match known {
                        Some(known) => shown.needs.insert(known),
                        None => is_loaded && shown.lacks.insert(whole),
                    };
                    continue;
                };
                if meant == file {
                    continue;
                }
                let is_own = is_alone
                    && named.first() == module.first()
                    && self.repository.base(meant, &named) == base;
                if is_own {
                    shown.has_folder = true;
                    left.push(meant);
                    continue;
                }
                shown.needs.insert(Need::File(self.owner(meant, &named)));
            }
            let others = self.repository.lua[part].code.loads.iter();
            let others = others.filter(|text| lines::module(text).is_none());
            let lacks = others.filter(|text| !tes3mp::has_module(text));
            shown.lacks.extend(lacks.take(MOST_NAMES).cloned());
        }
        self.show_names(file, &mut shown);
        shown.needs.remove(&Need::File(file));
        let needs = shown.needs.clone();
        shown
            .welcome
            .retain(|need| !needs.contains(need) && *need != Need::File(file));
        shown
    }

    /// The script that brings the file which code loads as `named`: the file by itself, or the
    /// script whose folder it is in.
    fn owner(&mut self, file: usize, named: &[String]) -> usize {
        if self.scripts.contains_key(&file) {
            return file;
        }
        let whole = self.scripts.iter().find(|(owner, script)| {
            script.module.len() > 1
                && script.module.first() == named.first()
                && self.repository.base(**owner, &script.module)
                    == self.repository.base(file, named)
                && self.is_alone(**owner, &script.module)
        });
        if let Some((owner, _)) = whole {
            return *owner;
        }
        let mut script = Script::found(named.to_vec());
        script.only_for_others = true;
        script.is_unsure = self.older[file];
        self.scripts.insert(file, script);
        file
    }

    /// Finds who makes the global names that a script uses.
    fn show_names(&mut self, file: usize, shown: &mut Shown) {
        let parts: Vec<_> = shown
            .parts
            .iter()
            .map(|part| &self.repository.lua[*part])
            .collect();
        let is_made = |name: &String| parts.iter().any(|part| part.code.makes.contains(name));
        let mut used: BTreeMap<String, lua::Use> = BTreeMap::new();
        for part in &parts {
            for (name, by_part) in part.code.uses.iter().take(MOST_NAMES) {
                let by_all = used.entry(name.clone()).or_default();
                by_all.is_asked |= by_part.is_asked;
                by_all.at_once |= by_part.at_once;
            }
        }
        used.retain(|name, _| !tes3mp::has_global(name) && !is_made(name));
        let lua = &self.repository.lua[file];
        let script = &self.scripts[&file];
        let own_name = match is_main(&lua.stem) {
            true => script.module.first().unwrap_or(&lua.stem),
            false => &lua.stem,
        };
        let own = [script.global.clone(), Some(own_name.clone())];
        let is_returned = lua.code.returns == Some(Some(own_name.clone()));
        let is_free = !tes3mp::is_taken_global(own_name) && !lua.code.makes.contains(own_name);
        if is_returned && !script.is_told && is_free {
            // "If you required it in the standard way, it is the global DataManager."
            shown.global = Some(own_name.clone());
        }
        let returns = lua.code.returns.is_some();
        for (name, how) in used {
            if returns && own.contains(&Some(name.clone())) {
                shown.global = Some(name);
                continue;
            }
            let is_asked = how.is_asked;
            let makers = self.makers.get(&name).cloned().unwrap_or_default();
            let makers = makers
                .into_iter()
                .filter(|maker| !shown.parts.contains(maker));
            if let Some(maker) = self.repository.nearest(makers, file) {
                if !is_asked || self.scripts.contains_key(&maker) {
                    let maker = Need::File(self.maker(maker, &name));
                    shown.add(maker, how);
                }
                continue;
            }
            let known =
                self.known_with(|known| known.global.as_ref() == Some(&name) || known.name == name);
            match known {
                Some(known) => shown.add(known, how),
                None if !is_asked => {
                    shown.lacks.insert(name);
                }
                None => {}
            }
        }
    }

    /// The script that gives others the global `name`.
    fn maker(&mut self, file: usize, name: &str) -> usize {
        let lua = &self.repository.lua[file];
        let global = (!lua.code.makes.contains(name)).then(|| name.to_string());
        if let Some(script) = self.scripts.get_mut(&file) {
            script.global = script.global.take().or(global);
            return file;
        }
        let module = match self.folder_name(&lua.folders) {
            Some(folder) if is_main(&lua.stem) => vec![folder, lua.stem.clone()],
            _ => vec![lua.stem.clone()],
        };
        let mut script = Script::found(module);
        script.global = global;
        script.only_for_others = true;
        script.is_unsure = self.older[file];
        self.scripts.insert(file, script);
        file
    }

    fn name(&self, file: usize) -> String {
        let module = &self.scripts[&file].module;
        let (stem, above) = module
            .split_last()
            .map_or(("", &[][..]), |(s, a)| (s.as_str(), a));
        let is_beside_main = || {
            let mut others = self.scripts.iter().filter(|(other, _)| **other != file);
            others.any(|(_, other)| match other.module.split_last() {
                Some((stem, folders)) => is_main(stem) && folders == above,
                None => false,
            })
        };
        let name = match above.last() {
            Some(folder) if is_main(stem) => folder.clone(),
            Some(folder) if ["config", "init"].contains(&stem) || is_beside_main() => {
                format!("{folder}-{stem}")
            }
            _ => stem.to_string(),
        };
        let plain = |c: char| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        };
        name.chars().map(plain).take(64).collect()
    }
}

impl Shown {
    fn add(&mut self, need: Need, how: lua::Use) {
        if how.is_asked {
            self.welcome.insert(need);
            return;
        }
        let is_new = self.needs.insert(need.clone());
        if how.at_once {
            self.unsure.remove(&need);
        } else if is_new {
            self.unsure.insert(need);
        }
    }
}

impl Script {
    fn found(module: Vec<String>) -> Self {
        Self {
            module,
            global: None,
            is_told: false,
            only_for_others: false,
            is_unsure: false,
        }
    }
}

/// What the descriptions of a script say beyond the line that loads it.
#[derive(Default)]
struct Told {
    data: BTreeSet<String>,
    maybe: BTreeSet<String>,
    /// The other scripts that it names where it says what is needed or loaded first.
    named: BTreeSet<String>,
    notes: Vec<String>,
    /// Why it cannot be loaded, whatever is answered.
    obstacle: Option<String>,
    about: String,
}

impl Told {
    /// No more than are shown, as a stranger's text can give any number.
    fn note(&mut self, note: impl FnOnce() -> String) {
        if self.notes.len() < MOST_NOTES {
            let note = note();
            if !self.notes.contains(&note) {
                self.notes.push(note);
            }
        }
    }
}

/// Where a file for `server/data` goes, by what is behind `data/custom` in a line or behind
/// `custom` in the code.
fn is_right_in_custom(line: &str) -> Option<bool> {
    let small = line.to_ascii_lowercase().replace('\\', "/");
    let at = small.find("data/custom")?;
    let behind = small[at + "data/custom".len()..].strip_prefix('/');
    Some(!behind.is_some_and(|behind| behind.starts_with(|c: char| c.is_alphanumeric())))
}

impl Work<'_> {
    /// The text of the descriptions that is about this script and no other.
    fn own_text(&self, file: usize) -> String {
        let mut own = String::new();
        let descriptions = self.repository.descriptions_of(file);
        for description in descriptions {
            let mut below = self.scripts.iter().filter(|(other, script)| {
                let folders = &self.repository.lua[**other].folders;
                **other != file
                    && !script.only_for_others
                    && folders.starts_with(&description.folders)
            });
            own.push('\n');
            match below.next() {
                None => own.push_str(&description.text),
                Some(_) => {
                    let section = prose::section(&description.text, &self.name(file));
                    own.push_str(&section.unwrap_or_default());
                }
            }
        }
        own
    }

    fn tell(&self, file: usize, shown: &Shown) -> Told {
        let mut told = Told::default();
        let folder = |name: &str| {
            format!("It wants {name} in server/data. The app puts files right into custom there.")
        };
        // Each name is looked up once, however often a stranger wrote it.
        let mut looked_up: HashMap<String, Option<&String>> = HashMap::new();
        let mut other_file = |name: &str| match looked_up.get(name) {
            Some(path) => *path,
            None => {
                let path = self.repository.other_file(name, file);
                looked_up.insert(name.to_string(), path);
                path
            }
        };
        let mut placed = BTreeSet::new();
        let texts = shown.parts.iter().flat_map(|part| {
            let code = &self.repository.lua[*part].code;
            code.texts.difference(&code.loads).take(MOST_NAMES)
        });
        for text in texts {
            let (below, name) = text.rsplit_once('/').unwrap_or(("", text));
            let here = match text.strip_suffix(name).is_some_and(|_| name.contains('.')) {
                true => other_file(name),
                false => None,
            };
            match (below, here) {
                ("custom", Some(path)) => {
                    placed.insert(name.to_string());
                    told.data.insert(path.clone());
                }
                ("custom", None) if is_data(name) => {
                    if let Some(own) = self.repository.written_otherwise(name) {
                        told.obstacle = Some(format!(
                            "Its code asks for {name}, and the file is called {own}. On Linux \
                             those are two."
                        ));
                    }
                }
                ("", Some(_)) if name.ends_with(".json") && name != "requiredDataFiles.json" => {
                    placed.insert(name.to_string());
                    told.obstacle = Some(folder(name));
                }
                (below, _) if lines::module(text).is_none() || is_data(name) => {
                    // TES3MP makes no folder when a script saves something in it.
                    let inner = below
                        .strip_prefix("custom/")
                        .filter(|inner| !inner.is_empty());
                    if inner.is_some() {
                        told.obstacle = Some(folder(&format!("the folder {below}")));
                    }
                }
                _ => {}
            }
        }

        let own = self.own_text(file);
        told.about = prose::about(&own).unwrap_or_default();
        let own = format!("{}\n{own}", self.repository.lua[file].code.header);
        let names: HashMap<String, String> = self
            .scripts
            .iter()
            .filter(|(other, _)| **other != file)
            .map(|(other, _)| self.name(*other))
            .chain(self.known.iter().map(|known| known.name.clone()))
            .map(|name| (name.to_ascii_lowercase(), name))
            .collect();
        let shown_needs = shown.needs.iter().chain(&shown.welcome);
        let shown_needs: BTreeSet<String> = shown_needs.map(|need| self.name_of(need)).collect();
        let of_older = |word: &str| tes3mp::CORE_FILES.contains(&word);
        for line in prose::lines(&own).filter(|line| !line.is_empty()) {
            let mut seen = BTreeSet::new();
            let mut files = prose::words(line).filter(|word| word.contains('.'));
            let is_right = is_right_in_custom(line);
            while let Some(word) = files.find(|word| seen.insert(*word)) {
                let Some(path) = other_file(word) else {
                    if of_older(word)
                        && self
                            .repository
                            .loaded(&[word.replace(".lua", "")], file)
                            .is_none()
                    {
                        told.note(|| {
                            format!(
                                "Its description speaks of TES3MP's own file {word}, which the \
                                 app does not change: \"{}\"",
                                prose::quoted(line)
                            )
                        });
                    }
                    continue;
                };
                match is_right {
                    Some(true) => told.data.insert(path.clone()),
                    Some(false) if !placed.contains(word) => {
                        told.obstacle = Some(folder(word));
                        true
                    }
                    _ => continue,
                };
                placed.insert(word.to_string());
            }
            if line.contains("config.lua") && !line.contains("customScripts") {
                told.note(|| {
                    let quoted = prose::quoted(line);
                    format!("Its description speaks of TES3MP's config.lua: \"{quoted}\"")
                });
            }
            if let Some((needed, welcome)) = prose::needs(line) {
                let mut is_known = false;
                let mut asked = |words: &BTreeSet<String>, is_needed: bool| {
                    for word in words {
                        let Some(name) = names.get(&word.to_ascii_lowercase()) else {
                            continue;
                        };
                        is_known = true;
                        told.named.insert(name.clone());
                        if is_needed && !shown_needs.contains(name) {
                            told.maybe.insert(name.clone());
                        }
                    }
                };
                asked(&needed, true);
                asked(&welcome, false);
                if !is_known && prose::begins_with_a_need(line) {
                    told.note(|| format!("Its description says: \"{}\"", prose::quoted(line)));
                }
            } else if prose::tells_how_to_load(line) {
                let words = prose::words(line).flat_map(|word| word.split('.'));
                let words = words.map(str::to_ascii_lowercase);
                told.named
                    .extend(words.filter_map(|word| names.get(&word).cloned()));
            } else if is_right == Some(true) && line.contains("folder called") {
                told.obstacle = Some(folder("a folder in custom"));
            }
        }
        for path in self.repository.beside(file) {
            let name = path.rsplit('/').next().unwrap_or(path);
            if name.ends_with(".json") && !placed.contains(name) && told.obstacle.is_none() {
                told.note(|| format!("Beside it lies {name}, and nothing says what it is for."));
            }
        }
        told
    }

    fn name_of(&self, need: &Need) -> String {
        match need {
            Need::File(file) => self.name(*file),
            Need::Known(name) => name.clone(),
        }
    }

    /// Everything about one script, for the co-admin.
    fn finish(&self, file: usize, shown: &Shown, answers: Option<&Answers>) -> AdminFoundScript {
        let lua = &self.repository.lua[file];
        let script = &self.scripts[&file];
        let mut told = self.tell(file, shown);
        let mut found = AdminFoundScript {
            name: self.name(file),
            file: lua.path.clone(),
            for_version: lua.version.clone(),
            recipe: None,
            question: None,
            only_for_others: script.only_for_others,
            notes: Vec::new(),
        };
        // A recipe that was tried is better than one that was worked out.
        let mut shipped = self
            .known
            .iter()
            .filter(|known| known.source == self.source);
        if let Some(shipped) = shipped.find(|known| answers.is_none() && file_of(known) == lua.path)
        {
            found.name = shipped.name.clone();
            found.recipe = Some(shipped.clone());
            return found;
        }

        let module = &script.module;
        let place = module.join("/");
        let folder = self.repository.base(file, module).join("/");
        let (path, place) = match (shown.has_folder, module.first()) {
            (true, Some(first)) => (folder, format!("{first}/")),
            _ => (lua.path.clone(), format!("{place}.lua")),
        };
        let unsure = shown.unsure.iter().map(|need| self.name_of(need));
        let unsure: BTreeSet<_> = unsure.filter(|name| !told.named.contains(name)).collect();
        told.maybe.extend(unsure.iter().cloned());
        let given = answers.and_then(|answers| answers.needs.as_ref());
        let mut needs: BTreeSet<_> = shown.needs.iter().map(|need| self.name_of(need)).collect();
        if let Some(given) = given {
            // They were asked about what is not sure, and of the rest nothing was said.
            needs.retain(|need| !unsure.contains(need));
            needs.extend(given.iter().cloned());
        }
        let recipe = Recipe {
            name: found.name.clone(),
            source: self.source.to_string(),
            path,
            place,
            module: format!("custom.{}", module.join(".")),
            global: script.global.clone().or_else(|| shown.global.clone()),
            needs: needs.into_iter().collect(),
            data: told.data.iter().cloned().collect(),
            config: Default::default(),
            about: std::mem::take(&mut told.about),
            tried: None,
        };

        if lua
            .version
            .as_deref()
            .is_some_and(|version| version < "0.8")
        {
            let version = lua.version.as_deref().unwrap_or_default();
            found
                .notes
                .push(format!("It was written for TES3MP {version}."));
        }
        for need in &shown.welcome {
            found.notes.push(format!(
                "It works together with {}, if that is there.",
                self.name_of(need)
            ));
        }
        if script
            .global
            .as_deref()
            .is_some_and(tes3mp::is_taken_global)
        {
            told.obstacle = Some("It would take a name that TES3MP itself uses.".to_string());
        }
        let has_question = given.is_none() && !(told.maybe.is_empty() && shown.lacks.is_empty());
        let is_told = answers.is_some_and(|answers| answers.line.is_some());
        found.question = if let Some(why) = told.obstacle {
            Some(AdminScriptQuestion::CannotBeLoaded { why })
        } else if recipe.check().is_err() || (script.is_unsure && !is_told) {
            Some(AdminScriptQuestion::WhichLine)
        } else if has_question {
            Some(AdminScriptQuestion::WhatItNeeds {
                maybe: told.maybe.into_iter().collect(),
                lacks: shown.lacks.iter().cloned().collect(),
            })
        } else {
            None
        };
        if found.question.is_none() {
            found.recipe = Some(recipe);
        }
        if !script.is_told && !script.only_for_others && !is_told {
            found.notes.push(
                "Its author does not say how it is loaded. The host goes by its name and its code."
                    .to_string(),
            );
        }
        for note in told.notes {
            if !found.notes.contains(&note) {
                found.notes.push(note);
            }
        }
        found.notes.truncate(MOST_NOTES);
        found
    }

    /// What each script shows. Those that turn up on the way are looked at as well.
    fn show_all(&mut self) -> BTreeMap<usize, Shown> {
        let mut seen = BTreeSet::new();
        let mut shown = BTreeMap::new();
        for _ in 0..MOST_ROUNDS {
            loop {
                let files = self.scripts.keys().copied();
                let new: Vec<usize> = files.filter(|file| !seen.contains(file)).collect();
                if new.is_empty() {
                    break;
                }
                for file in new {
                    self.show(file);
                    seen.insert(file);
                }
            }
            // One that turned up may lie in the folder of another, which then is not its alone.
            let files: Vec<usize> = self.scripts.keys().copied().collect();
            shown = files.iter().map(|file| (*file, self.show(*file))).collect();
            if files.len() == self.scripts.len() {
                break;
            }
        }
        without_circles(shown)
    }
}

/// Of two scripts that need each other, the one that only uses the other's name later does
/// without. Otherwise neither could be loaded first.
fn without_circles(mut shown: BTreeMap<usize, Shown>) -> BTreeMap<usize, Shown> {
    let mut users: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for (file, of_file) in &shown {
        for need in &of_file.needs {
            if let Need::File(need) = need {
                users.entry(*need).or_default().insert(*file);
            }
        }
    }
    for (file, of_file) in &mut shown {
        // All that need this one, by way of others too.
        let (mut above, mut left) = (BTreeSet::new(), vec![*file]);
        while let Some(next) = left.pop() {
            for user in users.get(&next).into_iter().flatten() {
                if above.insert(*user) {
                    left.push(*user);
                }
            }
        }
        for need in of_file.unsure.clone() {
            let Need::File(first) = need else { continue };
            if above.contains(&first) {
                of_file.unsure.remove(&need);
                of_file.needs.remove(&need);
                of_file.welcome.insert(need);
                users.entry(first).or_default().remove(file);
            }
        }
    }
    shown
}

/// Says of a script that one which it needs cannot be chosen yet.
fn note_what_is_open(scripts: &mut [AdminFoundScript]) {
    let is_open = |script: &&AdminFoundScript| script.recipe.is_none();
    let open = scripts.iter().filter(is_open);
    let open: BTreeSet<String> = open.map(|script| script.name.clone()).collect();
    for script in scripts {
        let needs = script.recipe.iter().flat_map(|recipe| &recipe.needs);
        let of_open = needs.filter(|need| open.contains(*need));
        let notes = of_open.map(|need| {
            format!("It needs {need}, which cannot be chosen before its own question is answered.")
        });
        script.notes.splice(0..0, notes.collect::<Vec<_>>());
    }
}

/// The scripts in a repository. `names` are all of its files, and `texts` has those that
/// [`wanted`] named. `known` are the recipes that Lerevar ships.
pub fn work_out(
    source: &str,
    names: &[String],
    texts: &BTreeMap<String, String>,
    known: &[Recipe],
) -> AdminFoundScripts {
    let mut work = Work::new(Repository::new(source, names, texts), source, known);
    work.take_lines();
    let mut left_out = work.take_the_rest();
    let shown = work.show_all();
    let mut scripts: Vec<_> = shown
        .iter()
        .map(|(file, shown)| work.finish(*file, shown, None))
        .collect();
    note_what_is_open(&mut scripts);
    scripts.sort_by_cached_key(|script| {
        let version = script.for_version.as_deref().unwrap_or("0.8");
        let (is_older, name) = (version < "0.8", script.name.to_lowercase());
        (is_older, script.only_for_others, name, script.file.clone())
    });
    left_out.retain(|file, _| !shown.contains_key(file));
    let left_out = left_out.into_iter().map(|(file, why)| AdminLeftOutFile {
        file: work.repository.lua[file].path.clone(),
        why,
    });
    AdminFoundScripts {
        scripts,
        left_out: left_out.collect(),
        cut: false,
    }
}

/// The script that a co-admin named, by their answers, and after it what it needs from the
/// same repository. An error is a sentence for them.
pub fn answered(
    source: &str,
    names: &[String],
    texts: &BTreeMap<String, String>,
    known: &[Recipe],
    answers: &Answers,
) -> Result<AdminFoundScripts, String> {
    let mut work = Work::new(Repository::new(source, names, texts), source, known);
    let mut files = work.repository.lua.iter();
    let file = files
        .position(|lua| lua.path == answers.file)
        .ok_or_else(|| format!("There is no Lua file {:?} in this version.", answers.file))?;
    let needs = answers.needs.iter().flatten();
    if let Some(wrong) = needs.clone().find(|name| !is_script_name(name)) {
        return Err(format!("{wrong:?} is not the name of a script."));
    }
    let line = answers.line.as_deref().map(|line| -> Result<Line, String> {
        let found = lines::find(line);
        let [line] = found.as_slice() else {
            return Err(
                "That is not one line like kanaBank = require(\"custom.kanaBank\").".into(),
            );
        };
        Ok(line.clone())
    });
    work.take_lines();
    work.take_the_rest();
    if let Some(line) = line.transpose()? {
        let mut script = Script::found(line.module);
        script.global = line.global;
        work.scripts.insert(file, script);
    } else if !work.scripts.contains_key(&file) {
        let stem = work.repository.lua[file].stem.clone();
        let module = work.module_of(file).unwrap_or_else(|_| vec![stem]);
        work.scripts.insert(file, Script::found(module));
    }
    let shown = work.show_all();
    let mut wanted = vec![file];
    let mut at = 0;
    while let Some(next) = wanted.get(at).copied() {
        let needs = shown.get(&next).into_iter().flat_map(|shown| &shown.needs);
        for need in needs {
            if let Need::File(need) = need {
                if !wanted.contains(need) {
                    wanted.push(*need);
                }
            }
        }
        at += 1;
    }
    let of = |at: &usize| {
        shown
            .get(at)
            .map(|shown| work.finish(*at, shown, (*at == file).then_some(answers)))
    };
    let scripts: Vec<_> = wanted.iter().filter_map(of).collect();
    if let Some(AdminFoundScript {
        recipe: None,
        question: Some(AdminScriptQuestion::WhichLine),
        ..
    }) = scripts.first()
    {
        return Err("With this line the file would not be where the line looks for it.".into());
    }
    Ok(AdminFoundScripts {
        scripts,
        left_out: Vec::new(),
        cut: false,
    })
}
