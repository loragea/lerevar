use std::fs::File;
use std::path::Path;

use crate::instance_settings::apply_openmw_cfg_override_lines;
use crate::openmw_ini_importer::MultiStrMap;

use super::load_order::load_load_order;
use super::manifest::load_manifest;
use super::paths::{ensure_instance_data_layout, launch_cfg_dir, launch_cfg_path};
use super::resolver::{resolve_load_order, resolve_synced_load_order};
use super::types::ResolvedOpenMwConfig;

/// What the game loads in this instance: the mods of its manifest, which are those that the
/// players of a server have. A host may have changed the load order since it was published.
pub fn resolve_instance_openmw_config(data_dir: &Path) -> Result<ResolvedOpenMwConfig, String> {
    let load_order = load_load_order(data_dir)?;
    if let Ok(manifest) = load_manifest(data_dir) {
        let _ = crate::instance_settings::write_launch_settings_overlay(
            data_dir,
            &manifest.instance_settings,
        );
        let published = manifest.load_order(load_order.base_game_data);
        resolve_synced_load_order(data_dir, &published, &manifest)
    } else {
        resolve_load_order(data_dir, &load_order)
    }
}

/// Write `{data_dir}/.lerevar/launch/openmw.launch.cfg`.
pub fn write_instance_launch_cfg(
    data_dir: &Path,
    resolved: &ResolvedOpenMwConfig,
    openmw_cfg_overrides: &[String],
) -> Result<(), String> {
    ensure_instance_data_layout(data_dir)?;
    write_resolved_to_path(&launch_cfg_path(data_dir), resolved, openmw_cfg_overrides)
}

pub fn write_ephemeral_openmw_cfg(
    data_dir: &Path,
    resolved: &ResolvedOpenMwConfig,
    openmw_cfg_overrides: &[String],
) -> Result<String, String> {
    write_instance_launch_cfg(data_dir, resolved, openmw_cfg_overrides)?;
    Ok(launch_cfg_dir(data_dir).to_string_lossy().into_owned())
}

fn write_resolved_to_path(
    path: &Path,
    resolved: &ResolvedOpenMwConfig,
    openmw_cfg_overrides: &[String],
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create launch cfg directory: {e}"))?;
    }

    let mut cfg: MultiStrMap = std::collections::BTreeMap::new();
    cfg.insert("encoding".to_string(), vec![resolved.encoding.clone()]);
    cfg.insert("data".to_string(), resolved.data_paths.clone());
    cfg.insert("content".to_string(), resolved.content.clone());
    // Package archives, after anything above. When the launch config is
    // composed with the player's base config, the base's (vanilla) archives
    // stay ahead of these — see `global_cfg::compose_active_openmw_cfg`.
    if !resolved.archives.is_empty() {
        cfg.insert("fallback-archive".to_string(), resolved.archives.clone());
    }
    apply_openmw_cfg_override_lines(&mut cfg, openmw_cfg_overrides);

    // The host names packages and plugins. A line break in a name would start a line of
    // its own, with any key, and on Windows a Ctrl-Z ends the file there.
    if let Some(value) = cfg
        .values()
        .flatten()
        .find(|v| v.contains(char::is_control))
    {
        return Err(format!(
            "A name in the mod list has a control character in it: {value:?}"
        ));
    }

    let mut file = File::create(path).map_err(|e| format!("Failed to create launch cfg: {e}"))?;
    crate::openmw_ini_importer::write_to_file(&mut file, &cfg)
        .map_err(|e| format!("Failed to write launch cfg: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_data::paths::{launch_cfg_dir, launch_cfg_path};
    use crate::instance_data::types::ResolvedOpenMwConfig;

    fn sample_resolved() -> ResolvedOpenMwConfig {
        ResolvedOpenMwConfig {
            encoding: "win1252".into(),
            data_paths: vec![
                "\"C:\\\\Morrowind\\\\Data Files\"".into(),
                "\"C:\\\\mods\\\\Better Bodies\"".into(),
            ],
            content: vec![
                "Morrowind.esm".into(),
                "Tribunal.esm".into(),
                "Bloodmoon.esm".into(),
                "Better Bodies.esp".into(),
            ],
            archives: vec![],
        }
    }

    #[test]
    fn writes_openmw_launch_cfg_in_launch_directory() {
        let dir = std::env::temp_dir().join(format!("lerevar-openmw-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let returned = write_ephemeral_openmw_cfg(&dir, &sample_resolved(), &[]).unwrap();
        assert_eq!(returned, launch_cfg_dir(&dir).to_string_lossy());
        assert!(launch_cfg_path(&dir).is_file());

        let contents = std::fs::read_to_string(launch_cfg_path(&dir)).unwrap();
        assert!(contents.contains("content=Better Bodies.esp"));
        assert!(contents.contains("data="));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_manual_openmw_cfg_overrides() {
        let dir = std::env::temp_dir().join(format!(
            "lerevar-openmw-cfg-overrides-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        write_ephemeral_openmw_cfg(&dir, &sample_resolved(), &["groundcover=Mod.esp".into()])
            .unwrap();

        let contents = std::fs::read_to_string(launch_cfg_path(&dir)).unwrap();
        assert!(contents.contains("groundcover=Mod.esp"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_with_a_line_break_cannot_add_a_line() {
        let dir = std::env::temp_dir().join(format!(
            "lerevar-openmw-cfg-line-break-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        // The last is a Ctrl-Z, where Windows ends the file.
        for hostile in [
            "x\nuser-data=/somewhere",
            "x\ruser-data=/somewhere",
            "x\u{1a}",
        ] {
            let mut in_content = sample_resolved();
            in_content.content.push(hostile.into());
            let mut in_data = sample_resolved();
            in_data.data_paths.push(hostile.into());

            for resolved in [in_content, in_data] {
                assert!(write_ephemeral_openmw_cfg(&dir, &resolved, &[]).is_err());
                assert!(!launch_cfg_path(&dir).exists());
            }
        }

        let line = "fallback=x\nuser-data=/somewhere".to_string();
        write_ephemeral_openmw_cfg(&dir, &sample_resolved(), &[line]).unwrap();
        let contents = std::fs::read_to_string(launch_cfg_path(&dir)).unwrap();
        assert!(!contents.contains("user-data"), "{contents}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_package_archives_as_fallback_archive_lines() {
        let dir = std::env::temp_dir().join(format!(
            "lerevar-openmw-cfg-archives-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let mut resolved = sample_resolved();
        resolved.content.push("Foo.esp".into());
        resolved.archives = vec!["Foo.bsa".into(), "Bar.bsa".into()];
        write_ephemeral_openmw_cfg(&dir, &resolved, &[]).unwrap();

        let contents = std::fs::read_to_string(launch_cfg_path(&dir)).unwrap();
        assert!(contents.contains("content=Foo.esp"));
        assert!(!contents.contains("content=Foo.bsa"), "{contents}");
        let archive_lines: Vec<&str> = contents
            .lines()
            .filter(|line| line.starts_with("fallback-archive="))
            .collect();
        assert_eq!(
            archive_lines,
            vec!["fallback-archive=Foo.bsa", "fallback-archive=Bar.bsa"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
