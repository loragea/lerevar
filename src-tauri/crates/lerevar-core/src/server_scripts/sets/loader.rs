//! The Lua that loads a set's scripts into TES3MP.
//!
//! What stands in a recipe goes into it as quoted text, numbers, `true` and `false`, and
//! nowhere else. The rest is the same for every set, in `loader.lua`. TES3MP finds both files
//! in the place of its own `customScripts.lua`, by [`LUA_PATH`].
//!
//! It prints lines that begin with `[Lerevar] `. The trial start and whoever looks for the
//! script that stopped a game go by them:
//!
//! - `loading <name>`, and after the last script `all scripts loaded`
//! - `running <name> in OnServerInit` or `OnServerPostInit`, for each handler of these
//! - `settings of <name>: <file>`, for a script that keeps its settings through DataManager
//! - `all scripts started`, from the last `OnServerPostInit` handler
//! - `script <name> failed: <error>`, with a traceback on the lines after it. The error that
//!   then ends TES3MP is the same text
//! - `the server's own customScripts.lua failed: <error>`

use serde_json::Value;

use crate::server_scripts::settings::FILE_NAME_LUA;
use crate::server_scripts::Recipe;

/// Where a game server sees its set, in the fence.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const PLACE: &str = "/lerevar/scripts";

/// TES3MP puts the folders of its own scripts behind what this has.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const LUA_PATH: &str = "/lerevar/scripts/?.lua;;";

/// What a new line of the loader begins with.
pub(crate) const MARK: &str = "[Lerevar] ";
pub(crate) const STARTED: &str = "all scripts started";

pub(super) const CUSTOM_SCRIPTS: &str = include_str!("custom_scripts.lua");

/// The loader for these scripts, in this order. Each recipe has been checked.
pub(super) fn loader<'a>(recipes: impl Iterator<Item = &'a Recipe> + Clone) -> String {
    let mut lua = String::from("-- Written by Lerevar, and written anew with each set.\n\n");
    lua += "local scripts = {\n";
    for recipe in recipes.clone() {
        let global = recipe.global.as_deref();
        let global = global.map_or("nil".to_string(), quoted);
        lua += &format!(
            "    {{ name = {}, module = {}, also = {}, global = {global} }},\n",
            quoted(&recipe.name),
            quoted(&recipe.module),
            quoted(&recipe.module.replace('.', "/")),
        );
    }
    lua += "}\nlocal switches = {\n";
    for (name, value) in recipes.flat_map(|recipe| &recipe.config) {
        let value = match value {
            Value::Bool(_) | Value::Number(_) => value.to_string(),
            Value::String(text) => quoted(text),
            // `Recipe::check` lets none through.
            _ => continue,
        };
        lua += &format!("    [{}] = {value},\n", quoted(name));
    }
    lua + "}\n" + FILE_NAME_LUA + include_str!("loader.lua")
}

/// `text` as Lua reads it again, whatever is in it.
fn quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b" _-./".contains(&byte) {
            quoted.push(byte.into());
        } else {
            quoted += &format!("\\{byte:03}");
        }
    }
    quoted + "\""
}

/// The names that a script may not take as its global: Lua's own, those of TES3MP 0.8.1
/// and of its scripts, as they are when its server has started.
pub(super) fn is_taken_global(name: &str) -> bool {
    // An event that a later TES3MP brings is one of its own as well.
    let is_event = name
        .strip_prefix("On")
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()));
    is_event || TAKEN.split_whitespace().any(|taken| taken == name)
}

const TAKEN: &str = "
    _G _VERSION arg assert bit collectgarbage coroutine debug dofile error ffi gcinfo getfenv
    getmetatable io ipairs jit load loadfile loadstring math module newproxy next os package pairs
    pcall print rawequal rawget rawlen rawset require select setfenv setmetatable string table
    tonumber tostring type unpack xpcall

    Cell Database LoadBanList LoadDataFileList LoadedCells Menus ObjectLoops Player Players
    RecordStore RecordStores SaveBanList StateHelper UpdateTime World WorldInstance animHelper
    banList class clientDataFiles clientVariableScopes color commandHandler config contentFixer
    customCommandHooks customEventHooks dataTableBuilder defaultCommands doesModuleExist
    enumerations eventHandler fileHelper guiHelper hourCounter inventoryHelper jsonInterface
    logicHandler menuHelper packetBuilder packetReader patterns pidsByIpAddress prefixZeroes
    prequire speechCollections speechHelper stateHelper tableHelper tes3mp time updateTimerId
";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A recipe is checked before it comes here. This holds all the same.
    #[test]
    fn nothing_in_a_recipe_ends_its_quotes() {
        let recipe: Recipe = serde_json::from_value(json!({
            "name": "a\"\nos.exit()--",
            "source": "", "path": "", "place": "a.lua",
            "module": "custom.a\\\" .. os.exit() .. \"",
            "global": "]]é",
            "config": {"x\"] = os.exit(), [\"y": "\\\"\u{0}", "number": 1.5, "on": true}
        }))
        .unwrap();
        let lua = loader(std::iter::once(&recipe));
        let (own, _) = lua.split_once(FILE_NAME_LUA).unwrap();
        for line in own.lines().filter(|line| line.starts_with("    ")) {
            // Outside of quotes there is only what is the same for each.
            let outside: String = line.split('"').step_by(2).collect();
            let is_known = |word: &str| {
                let known = ["name", "module", "also", "global", "true", "nil", "1.5"];
                word.is_empty() || known.contains(&word)
            };
            let mut words = outside.split(|c: char| !(c.is_alphanumeric() || c == '.'));
            assert!(words.all(is_known), "{line}");
        }
        assert!(own.contains(r#"global = "\093\093\195\169""#), "{own}");
    }

    #[test]
    fn a_script_does_not_take_a_name_that_the_server_uses() {
        for name in ["tes3mp", "Players", "string", "OnServerInit", "OnNewThing"] {
            assert!(is_taken_global(name), "{name}");
        }
        for name in ["DataManager", "kanaBank", "Only", "Ontology"] {
            assert!(!is_taken_global(name), "{name}");
        }
    }
}
