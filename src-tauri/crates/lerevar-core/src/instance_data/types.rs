use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::instance_settings::InstanceSettings;

// ResolvedOpenMwConfig/RequiredDataFileEntry moved into `data.rs` ahead of the rest of
// `instance_data` in the leaf-layer split (step 5), because
// `instance_setup::required_data_files` needed them directly and `data.rs` moved first.
// Now that `instance_data` itself is core-side too (mid-layer split, step 6), this is a
// plain intra-crate re-export rather than a cross-crate shim — still not moving the
// structs back here, `instance_setup` keeps depending on `data.rs` directly.
pub use crate::data::{RequiredDataFileEntry, ResolvedOpenMwConfig};

pub const LOAD_ORDER_VERSION: u32 = 1;

/// The version of what a host sends to players: its list of mods and the summary of it.
///
/// A player's app refuses a higher number than its own, so raising it shuts out everybody
/// who has not updated. A change goes without that when an app that knows nothing of it
/// still ends up with the right files and settings: a new field that may be ignored, a new
/// route. It needs a higher number when such an app would do something wrong, or could not
/// read the list: a field that is gone or means something else, a new word where there is a
/// fixed set of them, such as [`PackageKind`], or a file that has to be treated in a new way.
pub const MANIFEST_VERSION: u32 = 1;

/// The oldest version this app can still work with. It goes up only when support for the
/// lists of older hosts is taken out.
pub const OLDEST_MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PackageKind {
    Mod,
    Replacer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PluginEntry {
    pub file: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LoadOrderEntry {
    pub id: String,
    pub name: String,
    pub kind: PackageKind,
    /// Path relative to instance data dir, e.g. `Better Bodies`.
    pub relative_dir: String,
    pub enabled: bool,
    pub priority: u32,
    #[serde(default)]
    pub plugins: Vec<PluginEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree_checksum: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LoadOrder {
    pub version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_game_data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_order: Option<Vec<String>>,
    pub entries: Vec<LoadOrderEntry>,
}

impl Default for LoadOrder {
    fn default() -> Self {
        Self {
            version: LOAD_ORDER_VERSION,
            base_game_data: None,
            content_order: None,
            entries: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ManifestFileEntry {
    pub path: String,
    pub size: u64,
    pub checksum: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ManifestPackage {
    pub id: String,
    pub name: String,
    pub kind: PackageKind,
    pub relative_dir: String,
    pub priority: u32,
    pub tree_checksum: String,
    pub total_size_bytes: u64,
    pub file_count: u32,
    pub files: Vec<ManifestFileEntry>,
    #[serde(default)]
    pub plugins: Vec<PluginEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LerevarManifest {
    pub version: u32,
    pub instance_id: String,
    pub instance_name: String,
    pub generated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_game_data: Option<String>,
    pub packages: Vec<ManifestPackage>,
    pub resolved: ResolvedOpenMwConfig,
    pub total_download_bytes: u64,
    /// TES3MP game server port from the host's `tes3mp-server-default.cfg` [General] section.
    #[serde(default = "default_tes3mp_server_port")]
    pub tes3mp_server_port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tes3mp_server_password: String,
    #[serde(default = "default_required_data_files")]
    pub required_data_files: Vec<RequiredDataFileEntry>,
    #[serde(default)]
    pub instance_settings: InstanceSettings,
}

impl LerevarManifest {
    /// The load order that its packages make up, over the game in `base_game_data`.
    pub fn load_order(&self, base_game_data: Option<String>) -> LoadOrder {
        let entry = |package: &ManifestPackage| LoadOrderEntry {
            id: package.id.clone(),
            name: package.name.clone(),
            kind: package.kind,
            relative_dir: package.relative_dir.clone(),
            enabled: true,
            priority: package.priority,
            plugins: package.plugins.clone(),
            tree_checksum: Some(package.tree_checksum.clone()),
        };
        let mut entries: Vec<_> = self.packages.iter().map(entry).collect();
        entries.sort_by_key(|entry| entry.priority);
        LoadOrder {
            base_game_data,
            entries,
            ..LoadOrder::default()
        }
    }
}

fn default_required_data_files() -> Vec<RequiredDataFileEntry> {
    Vec::new()
}

fn default_tes3mp_server_port() -> u16 {
    25565
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ManifestValidationIssue {
    pub package_id: String,
    pub relative_dir: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ManifestValidationResult {
    pub valid: bool,
    pub issues: Vec<ManifestValidationIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ScannedPackage {
    pub name: String,
    pub kind: PackageKind,
    pub relative_dir: String,
    pub plugins: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree_checksum: Option<String>,
}
