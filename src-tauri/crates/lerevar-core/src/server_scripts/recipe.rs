//! What there is to know about a script in order to load it.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

/// How TES3MP's `scripts` folder calls the one for scripts that are not its own.
const FOLDER: &str = "custom";
const MOST_LETTERS: usize = 200;
const MOST_ENTRIES: usize = 50;

/// Where a script lies in its repository and how the server loads it.
///
/// It comes from the list that Lerevar ships, from what the host works out, or from a
/// co-admin's answers. The loader is written from it, as Lua. [`Recipe::check`] comes before
/// every use, whoever wrote it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct Recipe {
    /// One per server.
    pub name: String,
    /// The address of the repository, `https://…`.
    pub source: String,
    /// A file or a folder in the repository, and empty for all of it.
    pub path: String,
    /// Where that goes below `scripts/custom`: a file with its name, or a folder with a `/`
    /// at the end.
    pub place: String,
    /// What `require` is given: `custom.kanaBank`.
    pub module: String,
    /// The global variable that has what `require` returned, for scripts that others use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub global: Option<String>,
    /// The names of other scripts that are loaded before this one.
    #[serde(default)]
    pub needs: Vec<String>,
    /// Files of the repository, from its root, that go to `server/data/custom` if there is
    /// none of that name.
    #[serde(default)]
    pub data: Vec<String>,
    /// Switches of TES3MP's `config.lua`: true or false, a number or a text for each.
    #[serde(default)]
    #[ts(type = "Record<string, boolean | number | string>")]
    pub config: Map<String, Value>,
    /// A sentence for the co-admin.
    #[serde(default)]
    pub about: String,
    /// The commit that was run on TES3MP 0.8.1 before the recipe was shipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub tried: Option<String>,
}

impl Recipe {
    /// Whether everything in it is what it has to be, or a sentence that says what is not.
    /// It says nothing about whether such files are there.
    pub fn check(&self) -> Result<(), String> {
        if !is_script_name(&self.name) {
            return Err(
                "A script's name is made of up to 64 letters, digits, \"_\" and \"-\"".to_string(),
            );
        }
        let of = |what: &str| format!("The recipe of {} {what}", self.name);
        if !self.path.is_empty() && !is_path_in_a_repository(&self.path) {
            return Err(of("names no plain file or folder of its repository"));
        }
        let (place, is_folder) = match self.place.strip_suffix('/') {
            Some(folder) => (folder, true),
            None => (self.place.as_str(), false),
        };
        if !place.split('/').all(is_place_name) || !(is_folder || place.ends_with(".lua")) {
            return Err(of("names no plain place below scripts/custom"));
        }
        let mut module = self.module.split('.');
        if module.next() != Some(FOLDER)
            || self.module.len() > MOST_LETTERS
            || !module.clone().all(is_module_name)
            || module.clone().next().is_none()
        {
            return Err(of("has no module that begins with \"custom.\""));
        }
        let file = format!("{}.lua", module.collect::<Vec<_>>().join("/"));
        let is_there = match is_folder {
            true => file.starts_with(&self.place),
            false => file == place,
        };
        if !is_there {
            return Err(of("has a module that is not in the place of its files"));
        }
        if self
            .global
            .as_deref()
            .is_some_and(|name| !is_lua_name(name))
        {
            return Err(of("has a global that is no name in Lua"));
        }
        let lists = [self.needs.len(), self.data.len(), self.config.len()];
        if lists.iter().any(|length| *length > MOST_ENTRIES) {
            return Err(of("is too long"));
        }
        if !self.needs.iter().all(|name| is_script_name(name)) || self.needs.contains(&self.name) {
            return Err(of("needs something that is no other script"));
        }
        let is_data = |path: &String| {
            is_path_in_a_repository(path) && path.rsplit('/').next().is_some_and(is_place_name)
        };
        if !self.data.iter().all(is_data) {
            return Err(of("names a data file that is no plain file"));
        }
        let is_switch = |(name, value): (&String, &Value)| {
            is_lua_name(name)
                && match value {
                    Value::Bool(_) | Value::Number(_) => true,
                    Value::String(text) => {
                        text.len() <= MOST_LETTERS && !text.contains(char::is_control)
                    }
                    _ => false,
                }
        };
        if !self.config.iter().all(is_switch) {
            return Err(of("sets something in config.lua that is no switch"));
        }
        if self.about.len() > 1000 || self.about.contains(char::is_control) {
            return Err(of("has a description that is no short sentence"));
        }
        if self.tried.as_deref().is_some_and(|tried| !is_commit(tried)) {
            return Err(of("was tried with something that is no commit"));
        }
        Ok(())
    }
}

pub fn is_script_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

/// The full hash, as only that names one commit for good.
pub fn is_commit(commit: &str) -> bool {
    commit.len() == 40
        && commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A relative path of plain names, which may have any letters. It is not yet safe as an
/// argument of a program, since it may begin with `-` or hold `*`.
pub fn is_path_in_a_repository(path: &str) -> bool {
    let is_plain = |name: &str| {
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name.eq_ignore_ascii_case(".git")
            && !name.contains(|c: char| c.is_control() || c == '\\')
    };
    path.len() <= 1000 && path.split('/').all(is_plain)
}

/// A name that a script's file may have on the host. None begins with a dot or ends with one
/// or a space.
pub fn is_place_name(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"_-. ".contains(&b);
    (1..=MOST_LETTERS).contains(&name.len())
        && name.bytes().all(plain)
        && !name.starts_with(['.', ' '])
        && !name.ends_with(['.', ' '])
}

fn is_module_name(name: &str) -> bool {
    is_place_name(name) && !name.contains('.')
}

fn is_lua_name(name: &str) -> bool {
    const WORDS: &[&str] = &[
        "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if",
        "in", "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
    ];
    (1..=MOST_LETTERS).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && !WORDS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bank() -> Value {
        json!({
            "name": "kanaBank",
            "source": "https://example.org/scripts",
            "path": "0.8/kanaBank/kanaBank.lua",
            "place": "kanaBank.lua",
            "module": "custom.kanaBank",
            "global": "kanaBank",
            "needs": ["DataManager"],
            "data": ["0.8/kanaBank/bank.json"],
            "config": {"allowOnContainerForUnloadedCells": true},
            "about": "A bank for each player.",
            "tried": "0123456789abcdef0123456789abcdef01234567"
        })
    }

    fn checked(change: impl FnOnce(&mut Value)) -> Result<(), String> {
        let mut recipe = bank();
        change(&mut recipe);
        serde_json::from_value::<Recipe>(recipe).unwrap().check()
    }

    #[test]
    fn a_recipe_for_a_file_and_one_for_a_folder_are_good() {
        assert_eq!(checked(|_| ()), Ok(()));
        let folder = |recipe: &mut Value| {
            recipe["path"] = json!("");
            recipe["place"] = json!("tes3mp-mmar/");
            recipe["module"] = json!("custom.tes3mp-mmar.main");
        };
        assert_eq!(checked(folder), Ok(()));
        assert_eq!(checked(|r| r["path"] = json!("Größe (new)/a.lua")), Ok(()));
    }

    /// The loader and the paths of its files are made from these.
    #[test]
    fn nothing_in_a_recipe_can_be_a_way_out_or_lua() {
        for (field, values) in [
            ("name", json!(["", "a b", "a/b", "a\"b", "é"])),
            (
                "path",
                json!(["/etc", "a/../b", "a//b", "a/", ".git/x", "a\nb", "a\\b", "./a"]),
            ),
            (
                "place",
                json!([
                    "",
                    "/",
                    "kanaBank",
                    "../kanaBank.lua",
                    "a/../kanaBank.lua",
                    "/kanaBank.lua",
                    ".kanaBank.lua",
                    "a\"]].lua",
                    "a;b.lua"
                ]),
            ),
            (
                "module",
                json!([
                    "",
                    "custom",
                    "custom.",
                    "kanaBank",
                    "custom..kanaBank",
                    "custom.other",
                    "custom.kanaBank\")os.exit(\"",
                    "custom/kanaBank"
                ]),
            ),
            ("global", json!(["", "end", "1a", "a.b", "a=1 b", "a b"])),
            ("needs", json!([["a/b"], ["kanaBank"], vec!["a"; 51]])),
            (
                "data",
                json!([["../a.json"], ["a/.hidden"], [""], ["a/b\"c.json"]]),
            ),
            (
                "config",
                json!([{"a b": true}, {"a": null}, {"a": [1]}, {"a": "\n"}, {"end": true}]),
            ),
            ("about", json!(["a\nb", "a\u{1b}[31m"])),
            (
                "tried",
                json!([
                    "main",
                    "0123456",
                    "0123456789ABCDEF0123456789ABCDEF01234567"
                ]),
            ),
        ] {
            for value in values.as_array().unwrap() {
                let refused = checked(|recipe| recipe[field] = value.clone());
                assert!(refused.is_err(), "{field}: {value}");
            }
        }
    }
}
