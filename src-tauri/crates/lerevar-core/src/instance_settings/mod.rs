mod defaults;
pub mod openmw_cfg_overrides;
mod openmw_settings;
mod storage;
mod tes3mp_lua;
mod types;

use std::path::Path;

pub use defaults::{default_instance_settings, normalize_instance_settings, setting_definitions};
pub use openmw_cfg_overrides::apply_openmw_cfg_override_lines;
pub use openmw_settings::format_settings_overlay;
pub use storage::{
    instance_settings_path, launch_settings_overlay_path, load_instance_settings,
    persist_settings_from_manifest, save_instance_settings, write_launch_settings_overlay,
};
pub(crate) use tes3mp_lua::enforces_data_files;
pub use types::{
    InstanceSettings, SettingCategory, SettingDefinition, SettingValue, SettingValueType,
    Tes3mpGameSettingEntry,
};

/// Moved from the app crate's `instance_settings::commands` in the mid-layer split
/// (step 6): `instance_data::manifest::build_manifest` (now core-side) calls this
/// directly to persist settings + the launch overlay + TES3MP lua during manifest
/// builds. It has no Tauri dependency of its own — only the two `#[tauri::command]`
/// wrappers that used to share its file (`get_instance_settings`,
/// `save_instance_settings_command`) stayed app-side.
pub fn apply_instance_settings_to_disk(
    instance_root: &Path,
    data_dir: &Path,
    settings: &InstanceSettings,
) -> Result<(), String> {
    let told = storage::told_of_dropped_settings(data_dir, settings);
    save_instance_settings(data_dir, settings)?;
    if let Some(told) = told {
        log::warn!("{told}");
    }
    write_launch_settings_overlay(data_dir, settings)?;
    tes3mp_lua::write_tes3mp_game_settings(
        &crate::instance_setup::instance_tes3mp_dir(instance_root),
        settings,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::{json, Value};

    use super::storage::told_of_dropped_settings;
    use super::*;
    use crate::instance_data::{manifest_path, resolve_instance_openmw_config};
    use crate::openmw_ini_importer::{begin_openmw_launch, restore_openmw_launch, OpenMwPaths};

    /// A folder for one test.
    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Folder {
        fn new() -> Self {
            let name = format!("lerevar-settings-{}", uuid::Uuid::new_v4());
            let folder = Self(std::env::temp_dir().join(name));
            std::fs::create_dir_all(folder.0.join(".lerevar")).unwrap();
            folder
        }
    }

    /// What a Lerevar from before version 2 saves and sends: a value for every setting it
    /// knew. This host has switched on two shader settings and one that never did anything.
    fn of_before_version_2() -> Value {
        json!({
            "version": 1,
            "tes3mpGameSettings": [{"name": "best attack", "value": {"boolean": true}}],
            "openmwSettings": {
                "Graphics": {
                    "antialias": {"boolean": false},
                    "distant statics": {"boolean": false},
                    "distant terrain": {"boolean": true}
                },
                "Shaders": {
                    "apply lighting to environment maps": {"boolean": false},
                    "auto use object normal maps": {"boolean": true},
                    "auto use object specular maps": {"boolean": false},
                    "auto use terrain normal maps": {"boolean": true},
                    "auto use terrain specular maps": {"boolean": false},
                    "clamp lighting": {"boolean": true},
                    "force shaders": {"boolean": false},
                    "lighting method": {"string": "default"},
                    "normal map pattern": {"string": "_n"},
                    "radial fog": {"boolean": false},
                    "specular map pattern": {"string": "_spec"}
                }
            },
            "openmwCfgOverrides": ["groundcover=Grass.esp"],
            "openmwSettingsCfgOverrides": "[Shaders]\nmax lights = 16"
        })
    }

    fn what_that_host_chose() -> Value {
        json!({"Shaders": {
            "auto use object normal maps": {"boolean": true},
            "auto use terrain normal maps": {"boolean": true}
        }})
    }

    fn openmw_settings(settings: &InstanceSettings) -> Value {
        serde_json::to_value(&settings.openmw_settings).unwrap()
    }

    #[test]
    fn settings_from_before_version_2_keep_only_what_somebody_chose() {
        let folder = Folder::new();
        let old = of_before_version_2().to_string();
        std::fs::write(instance_settings_path(&folder.0), old).unwrap();

        let settings = load_instance_settings(&folder.0).unwrap();
        assert_eq!(openmw_settings(&settings), what_that_host_chose());
        let gameplay = &settings.tes3mp_game_settings;
        let best_attack = gameplay.iter().find(|entry| entry.name == "best attack");
        assert_eq!(best_attack.unwrap().value, SettingValue::Boolean(true));
        assert_eq!(gameplay.len(), 16, "the others have their defaults");
        assert_eq!(settings.openmw_cfg_overrides, ["groundcover=Grass.esp"]);
        assert!(settings
            .openmw_settings_cfg_overrides
            .contains("max lights = 16"));

        let told = told_of_dropped_settings(&folder.0, &settings).unwrap();
        let (dropped, kept) = told.split_once("Still sent: ").unwrap();
        assert!(
            dropped.contains("[Graphics] distant terrain = true"),
            "{told}"
        );
        assert!(!dropped.contains("normal maps = true"), "{told}");
        assert!(
            kept.contains("auto use object normal maps = true"),
            "{told}"
        );
        save_instance_settings(&folder.0, &settings).unwrap();
        assert_eq!(told_of_dropped_settings(&folder.0, &settings), None);
        assert_eq!(load_instance_settings(&folder.0).unwrap(), settings);
    }

    #[test]
    fn a_host_can_choose_what_used_to_be_a_default() {
        let folder = Folder::new();
        let mut settings = load_instance_settings(&folder.0).unwrap();
        assert_eq!(openmw_settings(&settings), json!({}), "nothing is set");

        let shaders = settings
            .openmw_settings
            .entry("Shaders".into())
            .or_default();
        shaders.insert("force shaders".into(), SettingValue::Boolean(false));
        // The host's page shows this one as not set.
        shaders.insert("lighting method".into(), SettingValue::String(" ".into()));
        save_instance_settings(&folder.0, &settings).unwrap();
        assert_eq!(
            openmw_settings(&load_instance_settings(&folder.0).unwrap()),
            json!({"Shaders": {"force shaders": {"boolean": false}}})
        );
    }

    /// The manifest is what the player's Lerevar has of the host, and an old host's holds
    /// every default.
    #[test]
    fn a_player_plays_with_their_own_graphics_where_the_host_set_none() {
        let of_this_version = json!({"version": 2, "tes3mpGameSettings": [], "openmwSettings": what_that_host_chose()});
        for sent in [of_before_version_2(), of_this_version] {
            let folder = Folder::new();
            let data_dir = &folder.0;
            let manifest = json!({
                "version": 1,
                "instanceId": "a",
                "instanceName": "a",
                "generatedAt": "now",
                "packages": [],
                "resolved": {"encoding": "win1252", "dataPaths": [], "content": []},
                "totalDownloadBytes": 0,
                "instanceSettings": sent
            });
            std::fs::write(manifest_path(data_dir), manifest.to_string()).unwrap();
            resolve_instance_openmw_config(data_dir).unwrap();

            let paths = OpenMwPaths::in_dir(data_dir.join("profile"));
            std::fs::create_dir_all(&paths.dir).unwrap();
            std::fs::write(
                &paths.settings_active,
                "[Shaders]\nforce shaders = true\nradial fog = true\nlighting method = shaders\n\
                 auto use object normal maps = false\n[Terrain]\ndistant terrain = true\n",
            )
            .unwrap();
            let cfg = data_dir.join("openmw.cfg");
            std::fs::write(&cfg, "encoding=win1252\n").unwrap();
            let settings_cfg = || std::fs::read_to_string(&paths.settings_active).unwrap();

            let overlay = launch_settings_overlay_path(data_dir);
            let session = begin_openmw_launch(paths.clone(), &cfg, &cfg, Some(&overlay)).unwrap();
            let in_the_game = settings_cfg();
            for line in [
                "force shaders = true",
                "radial fog = true",
                "lighting method = shaders",
                "distant terrain = true",
                "auto use object normal maps = true",
            ] {
                assert!(in_the_game.contains(line), "{line} is not in {in_the_game}");
            }
            assert!(!in_the_game.contains("clamp lighting"), "{in_the_game}");

            let changed = in_the_game.replace("radial fog = true", "radial fog = false")
                + "[Video]\nantialiasing = 4\n";
            std::fs::write(&paths.settings_active, changed).unwrap();
            restore_openmw_launch(session).unwrap();
            let afterwards = settings_cfg();
            for line in [
                "force shaders = true",
                "radial fog = false",
                "antialiasing = 4",
                "auto use object normal maps = false",
            ] {
                assert!(afterwards.contains(line), "{line} is not in {afterwards}");
            }
            assert!(!afterwards.contains("terrain normal"), "{afterwards}");
        }
    }
}
