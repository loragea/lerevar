use std::path::{Path, PathBuf};

use super::types::InstanceSettings;
use crate::instance_setup::server_homes;

const CONFIG_LUA: &str = "config.lua";

/// The `config.lua` that the server in `tes3mp_dir` reads, by the `home` in its cfg.
/// Nothing is searched: the game server's scripts can put a file of that name where a
/// search comes by.
pub fn find_tes3mp_config_lua(tes3mp_dir: &Path) -> Result<PathBuf, String> {
    let homes = server_homes(tes3mp_dir).into_iter();
    let places: Vec<_> = homes
        .map(|home| home.join("scripts").join(CONFIG_LUA))
        .collect();
    match places.iter().find(|path| path.is_file()) {
        Some(path) => Ok(path.clone()),
        None => {
            let places: Vec<_> = places
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            Err(format!("Could not find {}", places.join(" or ")))
        }
    }
}

pub fn write_tes3mp_game_settings(
    tes3mp_dir: &Path,
    settings: &InstanceSettings,
) -> Result<PathBuf, String> {
    let path = find_tes3mp_config_lua(tes3mp_dir)?;
    let contents = std::fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    let updated = patch_game_settings_block(&contents, settings);
    std::fs::write(&path, updated)
        .map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
    Ok(path)
}

/// Whether this server turns away a client whose plugins differ from its list.
///
/// That is `config.enforceDataFiles` in `config.lua`, which TES3MP ships as
/// `true` and an owner may switch off. A file that cannot be read, or says
/// nothing about it, counts as the default.
pub(crate) fn enforces_data_files(tes3mp_dir: &Path) -> bool {
    find_tes3mp_config_lua(tes3mp_dir)
        .and_then(|path| std::fs::read_to_string(path).map_err(|e| e.to_string()))
        .map_or(true, |contents| data_files_enforced_in(&contents))
}

/// The last assignment wins, as it does when Lua runs the file.
fn data_files_enforced_in(config_lua: &str) -> bool {
    config_lua
        .lines()
        .filter_map(|line| {
            let code = line.split("--").next().unwrap_or_default();
            let (name, value) = code.split_once('=')?;
            (name.trim() == "config.enforceDataFiles")
                .then(|| value.trim_matches(|c: char| c.is_whitespace() || c == ';') != "false")
        })
        .last()
        .unwrap_or(true)
}

fn patch_game_settings_block(contents: &str, settings: &InstanceSettings) -> String {
    let marker = "config.gameSettings";
    let Some(start) = contents.find(marker) else {
        return append_game_settings_block(contents, settings);
    };

    let Some(open_brace) = contents[start..].find('{') else {
        return append_game_settings_block(contents, settings);
    };

    let block_start = start + open_brace;
    let Some(close_brace) = find_matching_brace(contents, block_start) else {
        return append_game_settings_block(contents, settings);
    };

    let mut out = String::new();
    out.push_str(&contents[..start]);
    out.push_str(&render_game_settings_block(settings));
    out.push_str(&contents[close_brace + 1..]);
    out
}

fn append_game_settings_block(contents: &str, settings: &InstanceSettings) -> String {
    let mut out = contents.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&render_game_settings_block(settings));
    out
}

fn render_game_settings_block(settings: &InstanceSettings) -> String {
    let mut out = String::from("config.gameSettings = {\n");
    for entry in &settings.tes3mp_game_settings {
        out.push_str(&format!(
            "    {{ name = \"{}\", value = {} }},\n",
            escape_lua_string(&entry.name),
            entry.value.as_lua_literal()
        ));
    }
    out.push_str("}\n");
    out
}

fn find_matching_brace(contents: &str, open_index: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (offset, ch) in contents[open_index..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(open_index + offset);
                }
            }
            _ => {}
        }
    }
    None
}

fn escape_lua_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_settings::defaults::default_instance_settings;

    #[test]
    fn config_lua_is_the_one_that_the_home_in_the_cfg_has() {
        let dir = std::env::temp_dir().join(format!("lerevar-lua-{}", uuid::Uuid::new_v4()));
        let write = |path: &str, contents: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        };
        let found = || find_tes3mp_config_lua(&dir).map(|path| path.canonicalize().unwrap());
        let cfg = "TES3MP/tes3mp-server-default.cfg";
        write(cfg, "[Plugins]\nhome = ./world\n");
        write("TES3MP/world/data/config.lua", "a script's");
        let none = found();
        write("TES3MP/server/scripts/config.lua", "");
        write("TES3MP/world/scripts/config.lua", "");
        let by_the_cfg = found();
        write(cfg, "[General]\nport = 1\n");
        let usual = found();
        let real = dir.canonicalize().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(none.is_err(), "{none:?}");
        let expected = |home: &str| Ok(real.join("TES3MP").join(home).join("scripts/config.lua"));
        assert_eq!(by_the_cfg, expected("world"));
        assert_eq!(usual, expected("server"));
    }

    #[test]
    fn data_files_are_enforced_unless_the_owner_switched_it_off() {
        assert!(data_files_enforced_in("config = {}\n"));
        assert!(data_files_enforced_in("config.enforceDataFiles = true\n"));
        assert!(!data_files_enforced_in(
            "config.enforceDataFiles = false -- friends only\n"
        ));
        assert!(!data_files_enforced_in(
            "config.enforceDataFiles = false;\n"
        ));
        assert!(
            data_files_enforced_in("-- config.enforceDataFiles = false\n"),
            "a commented-out line changes nothing"
        );
        assert!(!data_files_enforced_in(
            "config.enforceDataFiles = true\nconfig.enforceDataFiles = false\n"
        ));
    }

    #[test]
    fn replaces_existing_game_settings_block() {
        let input = r#"config = {}
config.gameSettings = {
    { name = "best attack", value = true },
}
config.other = 1
"#;
        let settings = default_instance_settings();
        let output = patch_game_settings_block(input, &settings);
        assert!(output.contains("config.gameSettings = {"));
        assert!(!output.contains("{ name = \"best attack\", value = true }"));
        assert!(output.contains("best attack"));
        assert!(output.contains("config.other = 1"));
    }
}
