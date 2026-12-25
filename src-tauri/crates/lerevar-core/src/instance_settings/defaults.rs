use std::collections::BTreeMap;

use super::types::{
    InstanceSettings, SettingCategory, SettingDefinition, SettingValue, SettingValueType,
    Tes3mpGameSettingEntry, INSTANCE_SETTINGS_VERSION,
};

/// A gameplay switch, which TES3MP enforces.
fn bool_def(key: &str, label: &str, description: &str, default: bool) -> SettingDefinition {
    SettingDefinition {
        key: key.to_string(),
        category: SettingCategory::Tes3mpGameplay,
        section: None,
        value_type: SettingValueType::Boolean,
        label: label.to_string(),
        description: description.to_string(),
        default_value: Some(SettingValue::Boolean(default)),
        min_integer: None,
        max_integer: None,
    }
}

/// A gameplay number, which TES3MP enforces.
fn int_def(
    key: &str,
    label: &str,
    description: &str,
    default: i64,
    min: i64,
    max: i64,
) -> SettingDefinition {
    SettingDefinition {
        value_type: SettingValueType::Integer,
        default_value: Some(SettingValue::Integer(default)),
        min_integer: Some(min),
        max_integer: Some(max),
        ..bool_def(key, label, description, false)
    }
}

/// A setting in a section of OpenMW's `settings.cfg`. It has no default: until the host
/// sets it, it is each player's own.
fn openmw_def(
    category: SettingCategory,
    section: &str,
    key: &str,
    value_type: SettingValueType,
    label: &str,
    description: &str,
) -> SettingDefinition {
    SettingDefinition {
        category,
        section: Some(section.to_string()),
        value_type,
        default_value: None,
        ..bool_def(key, label, description, false)
    }
}

/// Curated settings exposed in the server management UI.
///
/// Gameplay mechanics are written to TES3MP `config.lua` (`config.gameSettings`) and enforced
/// by the game server when players connect. Those of OpenMW go into each player's
/// `settings.cfg` while TES3MP runs, and only the ones that the host has set. Their names are
/// those in the `defaults.bin` of TES3MP 0.8.1, which is OpenMW 0.47.
pub fn setting_definitions() -> Vec<SettingDefinition> {
    let graphics = SettingCategory::OpenMwGraphics;
    let shader = |key, value_type, label, description| {
        openmw_def(
            SettingCategory::OpenMwShaders,
            "Shaders",
            key,
            value_type,
            label,
            description,
        )
    };

    vec![
        bool_def(
            "best attack",
            "Always use best attack",
            "Use the strongest attack type (chop/slash/thrust) automatically.",
            false,
        ),
        bool_def(
            "prevent merchant equipping",
            "Prevent merchant equipping",
            "Stop merchants from equipping items sold to them.",
            false,
        ),
        bool_def(
            "enchanted weapons are magical",
            "Enchanted weapons are magical",
            "Enchanted weapons bypass normal weapon resistance on certain creatures.",
            true,
        ),
        bool_def(
            "barter disposition change is permanent",
            "Permanent barter disposition",
            "Disposition changes from trading persist after dialogue ends.",
            false,
        ),
        int_def(
            "strength influences hand to hand",
            "Strength influences hand to hand",
            "0 = ignore Strength, 1 = all actors, 2 = all except werewolves.",
            0,
            0,
            2,
        ),
        bool_def(
            "normalise race speed",
            "Normalise race speed",
            "Ignore race weight when calculating movement speed.",
            false,
        ),
        bool_def(
            "uncapped damage fatigue",
            "Uncapped damage fatigue",
            "Allow Damage Fatigue effects to reduce fatigue below zero.",
            false,
        ),
        bool_def(
            "NPCs avoid collisions",
            "NPCs avoid collisions",
            "NPCs attempt to avoid colliding with each other.",
            false,
        ),
        bool_def(
            "swim upward correction",
            "Swim upward correction",
            "Third-person swimming bias toward the surface.",
            false,
        ),
        bool_def(
            "trainers training skills based on base skill",
            "Trainers use base skill",
            "Trainer skill limits use base skill instead of fortified/drained values.",
            true,
        ),
        bool_def(
            "always allow stealing from knocked out actors",
            "Steal from knocked-out actors",
            "Allow pickpocketing actors knocked out during combat.",
            false,
        ),
        bool_def(
            "use magic item animations",
            "Magic item animations",
            "Play casting animations when using enchanted items and scrolls.",
            false,
        ),
        bool_def(
            "use additional anim sources",
            "Additional animation sources",
            "Load extra KF animation files from Animations/ folders (common for animation replacers).",
            false,
        ),
        bool_def(
            "shield sheathing",
            "Shield sheathing",
            "Display holstered shields when using compatible _sh assets.",
            false,
        ),
        bool_def(
            "weapon sheathing",
            "Weapon sheathing",
            "Display holstered weapons when using compatible _sh assets.",
            false,
        ),
        bool_def(
            "graphic herbalism",
            "Graphic herbalism",
            "Harvest plants visually when mods provide harvestable container models.",
            true,
        ),
        shader(
            "auto use object normal maps",
            SettingValueType::Boolean,
            "Auto object normal maps",
            "Detect normal maps from filename patterns (e.g. foo_n.dds).",
        ),
        shader(
            "auto use object specular maps",
            SettingValueType::Boolean,
            "Auto object specular maps",
            "Detect specular maps from filename patterns (e.g. foo_spec.dds).",
        ),
        shader(
            "auto use terrain normal maps",
            SettingValueType::Boolean,
            "Auto terrain normal maps",
            "Auto-detect terrain normal maps from filename patterns.",
        ),
        shader(
            "auto use terrain specular maps",
            SettingValueType::Boolean,
            "Auto terrain specular maps",
            "Auto-detect terrain specular/diffuse-spec maps.",
        ),
        shader(
            "force shaders",
            SettingValueType::Boolean,
            "Force shaders",
            "Render with shaders on all objects (not just bump-mapped).",
        ),
        shader(
            "clamp lighting",
            SettingValueType::Boolean,
            "Clamp lighting",
            "Cap per-object lighting to (1,1,1) for Morrowind-like lighting.",
        ),
        shader(
            "radial fog",
            SettingValueType::Boolean,
            "Radial fog",
            "Use eye-distance fog instead of clip-plane fog (wide FOV).",
        ),
        shader(
            "lighting method",
            SettingValueType::String,
            "Lighting method",
            "legacy, shaders compatibility or shaders.",
        ),
        shader(
            "normal map pattern",
            SettingValueType::String,
            "Normal map pattern",
            "Filename suffix for auto-detected normal maps.",
        ),
        shader(
            "specular map pattern",
            SettingValueType::String,
            "Specular map pattern",
            "Filename suffix for auto-detected specular maps.",
        ),
        shader(
            "apply lighting to environment maps",
            SettingValueType::Boolean,
            "Lighting on environment maps",
            "Environment-mapped objects receive scene lighting.",
        ),
        openmw_def(
            graphics,
            "Terrain",
            "distant terrain",
            SettingValueType::Boolean,
            "Distant terrain",
            "Show the land beyond the cells around the player.",
        ),
        openmw_def(
            graphics,
            "Terrain",
            "object paging",
            SettingValueType::Boolean,
            "Distant statics",
            "Show buildings, trees and rocks on distant terrain. Does nothing without it.",
        ),
        SettingDefinition {
            min_integer: Some(0),
            max_integer: Some(16),
            ..openmw_def(
                graphics,
                "Video",
                "antialiasing",
                SettingValueType::Integer,
                "Anti-aliasing",
                "Smooths jagged edges: 0 (off), 2, 4, 8 or 16.",
            )
        },
    ]
}

/// What Lerevar wrote into every host's settings before version 2, whether the host had
/// touched them or not: section, key and value.
const FILLED_IN_BEFORE_VERSION_2: &[(&str, &str, &str)] = &[
    ("Shaders", "auto use object normal maps", "false"),
    ("Shaders", "auto use object specular maps", "false"),
    ("Shaders", "auto use terrain normal maps", "false"),
    ("Shaders", "auto use terrain specular maps", "false"),
    ("Shaders", "force shaders", "false"),
    ("Shaders", "clamp lighting", "true"),
    ("Shaders", "radial fog", "false"),
    ("Shaders", "lighting method", "default"),
    ("Shaders", "normal map pattern", "_n"),
    ("Shaders", "specular map pattern", "_spec"),
    ("Shaders", "apply lighting to environment maps", "false"),
];

/// The settings of before version 2 that no OpenMW has.
const UNKNOWN_TO_OPENMW: &[(&str, &str)] = &[
    ("Graphics", "distant terrain"),
    ("Graphics", "distant statics"),
    ("Graphics", "antialias"),
];

/// Takes out of settings from before version 2 what the host may never have chosen. A value
/// other than the one that was filled in can only be a person's, so it stays.
fn drop_what_was_filled_in(settings: &mut InstanceSettings) {
    for (section, entries) in &mut settings.openmw_settings {
        entries.retain(|key, value| {
            let value = value.as_settings_cfg_value();
            !FILLED_IN_BEFORE_VERSION_2.contains(&(section.as_str(), key.as_str(), value.as_str()))
                && !UNKNOWN_TO_OPENMW.contains(&(section.as_str(), key.as_str()))
        });
    }
}

pub fn default_instance_settings() -> InstanceSettings {
    let tes3mp_game_settings = setting_definitions()
        .into_iter()
        .filter(|definition| definition.category == SettingCategory::Tes3mpGameplay)
        .filter_map(|definition| {
            Some(Tes3mpGameSettingEntry {
                name: definition.key,
                value: definition.default_value?,
            })
        })
        .collect();

    InstanceSettings {
        version: INSTANCE_SETTINGS_VERSION,
        tes3mp_game_settings,
        openmw_settings: BTreeMap::new(),
        openmw_cfg_overrides: Vec::new(),
        openmw_settings_cfg_overrides: String::new(),
    }
}

/// Every gameplay setting has a value afterwards, and of OpenMW's only those are there that
/// the host has set.
pub fn normalize_instance_settings(mut settings: InstanceSettings) -> InstanceSettings {
    if settings.version < INSTANCE_SETTINGS_VERSION {
        drop_what_was_filled_in(&mut settings);
        settings.version = INSTANCE_SETTINGS_VERSION;
    }
    // An empty text sets nothing. The host's page shows it as not set.
    for entries in settings.openmw_settings.values_mut() {
        entries.retain(|_, value| !value.as_settings_cfg_value().trim().is_empty());
    }
    settings
        .openmw_settings
        .retain(|_, entries| !entries.is_empty());

    settings.openmw_cfg_overrides = settings
        .openmw_cfg_overrides
        .iter()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();

    for default_entry in default_instance_settings().tes3mp_game_settings {
        if !settings
            .tes3mp_game_settings
            .iter()
            .any(|entry| entry.name == default_entry.name)
        {
            settings.tes3mp_game_settings.push(default_entry);
        }
    }

    settings
}
