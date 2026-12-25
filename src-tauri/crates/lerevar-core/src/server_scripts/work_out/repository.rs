//! The files of a repository at one version, and which of them a module may mean.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::lines::{self, Line};
use super::lua::{self, LuaFile};

/// The largest file that is read, and how much is read in all.
const LARGEST_FILE: u64 = 1024 * 1024;
const MOST_BYTES: u64 = 4 * 1024 * 1024;
const MOST_FILES: usize = 400;
/// How many folders a file may lie in. No script lies as deep.
const DEEPEST: usize = 12;

/// One Lua file.
pub struct Lua {
    pub path: String,
    /// The folders above it.
    pub folders: Vec<String>,
    /// Its name without `.lua`.
    pub stem: String,
    pub code: LuaFile,
    /// The lines in its own comments.
    pub lines: Vec<Line>,
    /// The version of TES3MP that its folders name, or else its comments.
    pub version: Option<String>,
}

/// A README or what else describes the files beside and below it.
pub struct Description {
    pub folders: Vec<String>,
    pub text: String,
}

pub struct Repository {
    /// The last part of its address.
    pub name: String,
    pub lua: Vec<Lua>,
    pub descriptions: Vec<Description>,
    /// The other files, by their names.
    others: HashMap<String, Vec<String>>,
    /// Those names, by themselves in small letters.
    others_by_small: HashMap<String, BTreeSet<String>>,
    /// The Lua files by their names in small letters.
    by_stem: HashMap<String, Vec<usize>>,
}

fn is_lua(path: &str) -> bool {
    path.ends_with(".lua")
}

fn is_description(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let (stem, kind) = name.rsplit_once('.').unwrap_or((&name, ""));
    ["", "md", "txt", "markdown"].contains(&kind)
        && ["readme", "install", "instruction"]
            .iter()
            .any(|word| stem.contains(word))
}

/// Which files have to be read to work out the scripts, and whether some are left out because
/// there are too many or they are too large. `files` has each path with its size.
pub fn wanted(files: &[(String, u64)]) -> (Vec<String>, bool) {
    let mut wanted: Vec<_> = files
        .iter()
        .filter(|(path, _)| is_lua(path) || is_description(path))
        .collect();
    // What lies deep is seldom the script.
    wanted.sort_by_key(|(path, _)| (path.matches('/').count(), path));
    let (mut taken, mut bytes, mut cut) = (Vec::new(), 0, false);
    for (path, size) in wanted {
        let is_too_much = bytes + size > MOST_BYTES || taken.len() == MOST_FILES;
        if *size > LARGEST_FILE || is_too_much || path.matches('/').count() > DEEPEST {
            cut = true;
            continue;
        }
        bytes += size;
        taken.push(path.clone());
    }
    (taken, cut)
}

/// `0.8`, `0.8.1` in the name of a folder or a repository.
fn version_in(name: &str) -> Option<String> {
    let at = name
        .find("0.")
        .filter(|at| !name[..*at].ends_with(|c: char| c.is_ascii_digit() || c == '.'))?;
    let version = name[at..]
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()?;
    let version = version.trim_end_matches('.');
    let is_one = version.len() <= 8 && version.as_bytes().get(2).is_some_and(u8::is_ascii_digit);
    is_one.then(|| version.to_string())
}

/// The version that comments say a script is for, if they name TES3MP with only one.
fn version_told(comments: &str) -> Option<String> {
    let mut told = BTreeSet::new();
    for line in comments.lines().take(60) {
        let small = line.to_ascii_lowercase();
        let after = small.match_indices("tes3mp").filter_map(|(at, word)| {
            let after = &small[at + word.len()..];
            after
                .char_indices()
                .nth(12)
                .map_or(Some(after), |(end, _)| after.get(..end + 4))
        });
        told.extend(after.take(3).filter_map(version_in));
    }
    let mut minors: Vec<_> = told.iter().filter_map(|version| version.get(..3)).collect();
    minors.dedup();
    (minors.len() == 1).then(|| told.pop_last()).flatten()
}

fn split(path: &str) -> (Vec<String>, &str) {
    let mut parts: Vec<&str> = path.split('/').collect();
    let name = parts.pop().unwrap_or_default();
    (parts.into_iter().map(str::to_string).collect(), name)
}

fn is_below(folders: &[String], above: &[String]) -> bool {
    folders.starts_with(above)
}

fn in_common(one: &[String], other: &[String]) -> usize {
    one.iter()
        .zip(other)
        .take_while(|(one, other)| one == other)
        .count()
}

impl Repository {
    pub fn new(source: &str, names: &[String], texts: &BTreeMap<String, String>) -> Self {
        let name = source
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default();
        let of_all = version_in(name);
        let mut repository = Self {
            name: name.to_string(),
            lua: Vec::new(),
            descriptions: Vec::new(),
            others: HashMap::new(),
            others_by_small: HashMap::new(),
            by_stem: HashMap::new(),
        };
        for path in names
            .iter()
            .filter(|path| !is_lua(path) && !is_description(path))
        {
            let (_, name) = split(path);
            // The licence, and what git and editors keep for themselves.
            if name.starts_with('.') || !name.contains('.') {
                continue;
            }
            let others = repository.others.entry(name.to_string()).or_default();
            others.push(path.clone());
            let small = name.to_ascii_lowercase();
            let same = repository.others_by_small.entry(small).or_default();
            same.insert(name.to_string());
        }
        for (path, text) in texts {
            let (folders, name) = split(path);
            if !is_lua(path) {
                let text = text.clone();
                repository.descriptions.push(Description { folders, text });
                continue;
            }
            let stem = name.trim_end_matches(".lua").to_string();
            if stem.eq_ignore_ascii_case("customScripts") {
                // The author's own list of what is loaded.
                let text = text.clone();
                repository.descriptions.push(Description { folders, text });
                continue;
            }
            let code = lua::read(text);
            let by_folder = folders.iter().rev().find_map(|folder| version_in(folder));
            let version = by_folder.or_else(|| of_all.clone());
            let version = version.or_else(|| version_told(&code.comments));
            let same = repository
                .by_stem
                .entry(stem.to_ascii_lowercase())
                .or_default();
            same.push(repository.lua.len());
            repository.lua.push(Lua {
                path: path.clone(),
                lines: lines::find(&code.comments),
                folders,
                stem,
                code,
                version,
            });
        }
        repository
    }

    /// The Lua files that a module may mean, `module` without its `custom`. `folders` is where
    /// the text lies that names it, and `own` the file, if that text is in one.
    ///
    /// The file has the module's name and folders. Or it lies in a folder that is named
    /// otherwise here than on a server: the repository itself, that of a version, or that of
    /// the text.
    pub fn meant(&self, module: &[String], folders: &[String], own: Option<usize>) -> Vec<usize> {
        let Some((stem, above)) = module.split_last() else {
            return Vec::new();
        };
        let same = self.by_stem.get(&stem.to_ascii_lowercase());
        let below = same
            .into_iter()
            .flatten()
            .copied()
            .filter(|at| own == Some(*at) || is_below(&self.lua[*at].folders, folders));
        let below: Vec<usize> = below.collect();
        let fit = |fits: &dyn Fn(&Lua) -> bool| -> Vec<usize> {
            below
                .iter()
                .copied()
                .filter(|at| fits(&self.lua[*at]))
                .collect()
        };
        let whole = fit(&|lua| lua.stem == *stem && lua.folders.ends_with(above));
        if !whole.is_empty() {
            return whole;
        }
        let Some((_, inner)) = above.split_first() else {
            return fit(&|_| true);
        };
        let renamed = |lua: &Lua| {
            let is_here = lua.stem == *stem && lua.folders.ends_with(inner);
            let base = &lua.folders[..lua.folders.len().saturating_sub(inner.len())];
            let by_name = base.last().is_none_or(|name| version_in(name).is_some());
            is_here && (by_name || base == folders)
        };
        let mut found = fit(&renamed);
        if let Some(own) = own.filter(|_| found.is_empty()) {
            // Its own comment names it with a folder that the repository has not.
            found.extend((self.lua[own].stem == *stem).then_some(own));
        }
        found
    }

    /// The file that a module means in the code of `from`.
    pub fn loaded(&self, module: &[String], from: usize) -> Option<usize> {
        let file = &self.lua[from];
        let (stem, above) = module.split_last()?;
        let same = self.by_stem.get(&stem.to_ascii_lowercase())?;
        let whole = |at: &usize| {
            let lua = &self.lua[*at];
            lua.stem == *stem && lua.folders.ends_with(above)
        };
        let whole = self.nearest(same.iter().copied().filter(whole), from);
        // Its own folder may have another name here.
        let renamed = |at: &usize| {
            let lua = &self.lua[*at];
            let inner = above.get(1..).unwrap_or_default();
            let base = lua.folders.len().saturating_sub(inner.len());
            lua.stem == *stem
                && !above.is_empty()
                && lua.folders.ends_with(inner)
                && is_below(&file.folders, &lua.folders[..base])
        };
        whole.or_else(|| self.nearest(same.iter().copied().filter(renamed), from))
    }

    /// The one that is most likely meant from `from`: for the same version, and close by.
    pub fn nearest(&self, all: impl Iterator<Item = usize>, from: usize) -> Option<usize> {
        let file = &self.lua[from];
        all.filter(|at| *at != from).max_by_key(|at| {
            let other = &self.lua[*at];
            let common = in_common(&other.folders, &file.folders);
            let apart = other.folders.len() - common;
            (
                other.version == file.version,
                common,
                std::cmp::Reverse((apart, *at)),
            )
        })
    }

    /// How far above a file the folder lies that `module` begins with.
    pub fn base(&self, file: usize, module: &[String]) -> Vec<String> {
        let folders = &self.lua[file].folders;
        let inner = module.len().saturating_sub(2);
        folders[..folders.len().saturating_sub(inner)].to_vec()
    }

    /// The file of this name that is no Lua and closest to `from`.
    pub fn other_file(&self, name: &str, from: usize) -> Option<&String> {
        let folders = &self.lua[from].folders;
        self.others.get(name)?.iter().max_by_key(|path| {
            let (own, _) = split(path);
            let common = in_common(&own, folders);
            (common, std::cmp::Reverse((own.len() - common, *path)))
        })
    }

    /// How a file is written here whose name has other capital letters in the code. Windows
    /// takes the two for one, and Linux does not.
    pub fn written_otherwise(&self, name: &str) -> Option<&String> {
        let mut same = self.others_by_small.get(&name.to_ascii_lowercase())?.iter();
        same.find(|own| *own != name)
    }

    /// The other files that lie right beside a Lua file.
    pub fn beside(&self, file: usize) -> impl Iterator<Item = &String> {
        let folder = self.lua[file].folders.join("/");
        let all = self.others.values().flatten();
        all.filter(move |path| path.rsplit_once('/').map_or("", |(own, _)| own) == folder)
    }

    /// The descriptions that lie above a file, the closest first.
    pub fn descriptions_of(&self, file: usize) -> Vec<&Description> {
        let folders = &self.lua[file].folders;
        let above = self.descriptions.iter();
        let mut above: Vec<_> = above
            .filter(|text| is_below(folders, &text.folders))
            .collect();
        above.sort_by_key(|text| std::cmp::Reverse(text.folders.len()));
        above
    }

    pub fn is_for_one_version(folder: &str) -> bool {
        version_in(folder).is_some()
    }
}
