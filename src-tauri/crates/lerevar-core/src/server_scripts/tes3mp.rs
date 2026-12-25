//! What a script finds in TES3MP 0.8.1 without anybody's help.

/// The global names of Lua and of TES3MP's own scripts, as they are when its server has
/// started.
pub fn has_global(name: &str) -> bool {
    GLOBALS.split_whitespace().any(|known| known == name)
}

/// Whether a script may not take `name` as its global. An event that a later TES3MP brings
/// is one of its own as well.
pub fn is_taken_global(name: &str) -> bool {
    let is_event = name
        .strip_prefix("On")
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()));
    is_event || has_global(name)
}

/// What `require` finds: TES3MP's own files and what LuaJIT has built in.
pub fn has_module(name: &str) -> bool {
    let name = name.replace('/', ".");
    MODULES.split_whitespace().any(|known| known == name)
}

/// The files of TES3MP that scripts for older versions had the owner change.
pub const CORE_FILES: &[&str] = &[
    "serverCore.lua",
    "server.lua",
    "eventHandler.lua",
    "commandHandler.lua",
    "logicHandler.lua",
    "defaultCommands.lua",
    "guiHelper.lua",
    "base.lua",
];

const GLOBALS: &str = "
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

const MODULES: &str = "
    bit cjson debug ffi io io2 jit math os package string table table.clear table.new

    animHelper cell.base cell.json classy clientVariableScopes color commandHandler config
    contentFixer customCommandHooks customEventHooks dataTableBuilder database defaultCommands
    dkjson enumerations eventHandler fileHelper guiHelper inventoryHelper jsonInterface
    logicHandler menuHelper packetBuilder packetReader patterns player.base player.json
    recordstore.base recordstore.json speechCollections speechHelper stateHelper tableHelper time
    utils world.base world.json
";

#[cfg(test)]
mod tests {
    use super::*;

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
