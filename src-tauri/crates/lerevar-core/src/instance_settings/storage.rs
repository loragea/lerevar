use std::path::Path;

use super::defaults::normalize_instance_settings;
use super::types::{InstanceSettings, INSTANCE_SETTINGS_VERSION};
use crate::instance_data::replace_file;

pub const INSTANCE_SETTINGS_FILE: &str = "instance-settings.json";

pub fn instance_settings_path(data_dir: &Path) -> std::path::PathBuf {
    crate::instance_data::lerevar_dir(data_dir).join(INSTANCE_SETTINGS_FILE)
}

pub fn launch_settings_overlay_path(data_dir: &Path) -> std::path::PathBuf {
    crate::instance_data::launch_settings_overlay_path(data_dir)
}

pub fn load_instance_settings(data_dir: &Path) -> Result<InstanceSettings, String> {
    crate::instance_data::ensure_instance_data_layout(data_dir)?;
    let path = instance_settings_path(data_dir);
    if !path.is_file() {
        return Ok(crate::instance_settings::defaults::default_instance_settings());
    }

    let contents = std::fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read instance settings: {e}"))?;
    let settings: InstanceSettings = serde_json::from_str(&contents)
        .map_err(|e| format!("Invalid instance settings JSON: {e}"))?;
    Ok(normalize_instance_settings(settings))
}

/// What a host is told when `settings` are about to replace a file from before version 2.
/// That happens once, as the new file has the new version.
pub(super) fn told_of_dropped_settings(
    data_dir: &Path,
    settings: &InstanceSettings,
) -> Option<String> {
    let old = std::fs::read(instance_settings_path(data_dir)).ok()?;
    let old: InstanceSettings = serde_json::from_slice(&old).ok()?;
    if old.version >= INSTANCE_SETTINGS_VERSION {
        return None;
    }
    let listed = |settings: &InstanceSettings| {
        let mut lines = Vec::new();
        for (section, entries) in &settings.openmw_settings {
            for (key, value) in entries {
                let value = value.as_settings_cfg_value();
                lines.push(format!("[{section}] {key} = {value}"));
            }
        }
        lines
    };
    let kept = listed(settings);
    let dropped: Vec<_> = listed(&old)
        .into_iter()
        .filter(|line| !kept.contains(line))
        .collect();
    if dropped.is_empty() {
        return None;
    }
    let kept = match kept.is_empty() {
        true => "none".to_string(),
        false => kept.join(", "),
    };
    Some(format!(
        "Players now choose their own graphics, except for what this server sets. These were \
         saved as Lerevar's defaults or did nothing, and are no longer sent: {}. Still sent: \
         {kept}. Set again what is to hold for every player.",
        dropped.join(", ")
    ))
}

pub fn save_instance_settings(data_dir: &Path, settings: &InstanceSettings) -> Result<(), String> {
    crate::instance_data::ensure_instance_data_layout(data_dir)?;
    let path = instance_settings_path(data_dir);
    let normalized = normalize_instance_settings(settings.clone());
    let json = serde_json::to_string_pretty(&normalized).map_err(|e| e.to_string())?;
    replace_file(&path, json.as_bytes())
        .map_err(|e| format!("Failed to write instance settings: {e}"))?;
    Ok(())
}

pub fn persist_settings_from_manifest(
    data_dir: &Path,
    settings: &InstanceSettings,
) -> Result<(), String> {
    save_instance_settings(data_dir, settings)?;
    write_launch_settings_overlay(data_dir, settings)
}

pub fn write_launch_settings_overlay(
    data_dir: &Path,
    settings: &InstanceSettings,
) -> Result<(), String> {
    crate::instance_data::ensure_instance_data_layout(data_dir)?;
    let path = launch_settings_overlay_path(data_dir);
    // They may come from the manifest of a host whose Lerevar still sends every default.
    let settings = normalize_instance_settings(settings.clone());
    let contents = super::openmw_settings::format_settings_overlay(&settings);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create launch settings directory: {e}"))?;
    }
    replace_file(&path, contents.as_bytes())
        .map_err(|e| format!("Failed to write launch settings overlay: {e}"))?;
    Ok(())
}
