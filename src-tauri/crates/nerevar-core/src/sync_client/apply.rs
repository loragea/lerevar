use std::path::Path;

use crate::instance_data::{
    save_load_order, LoadOrder, LoadOrderEntry, NerevarManifest, LOAD_ORDER_VERSION,
};
use crate::openmw_ini_importer::quote_data_path;

/// Rewrites the instance's load order from `manifest`, over the player's own
/// game files in `game_folder`.
///
/// The host's `baseGameData` is a path on the host's computer and is never
/// used: a path from a manifest must not decide what a player's game reads.
pub fn apply_manifest_to_load_order(
    data_dir: &Path,
    manifest: &NerevarManifest,
    game_folder: Option<&Path>,
) -> Result<LoadOrder, String> {
    let mut packages: Vec<_> = manifest.packages.iter().collect();
    packages.sort_by_key(|p| p.priority);

    let load_order = LoadOrder {
        version: LOAD_ORDER_VERSION,
        base_game_data: game_folder.map(quote_data_path),
        content_order: None,
        entries: packages
            .into_iter()
            .map(|pkg| LoadOrderEntry {
                id: pkg.id.clone(),
                name: pkg.name.clone(),
                kind: pkg.kind,
                relative_dir: pkg.relative_dir.clone(),
                enabled: true,
                priority: pkg.priority,
                plugins: pkg.plugins.clone(),
                tree_checksum: Some(pkg.tree_checksum.clone()),
            })
            .collect(),
    };

    save_load_order(data_dir, &load_order)?;
    Ok(load_order)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_data::load_load_order;

    /// A host's own game folder means nothing on a player's computer, or
    /// worse, something: it never becomes a `data=` path there.
    #[test]
    fn the_hosts_game_folder_is_never_used() {
        let dir = std::env::temp_dir().join(format!("nerevar-apply-base-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let manifest: NerevarManifest = serde_json::from_value(serde_json::json!({
            "version": 1,
            "instanceId": "x",
            "instanceName": "x",
            "generatedAt": "now",
            "baseGameData": "/home/player/private",
            "packages": [],
            "resolved": {"encoding": "win1252", "dataPaths": [], "content": []},
            "totalDownloadBytes": 0
        }))
        .unwrap();

        apply_manifest_to_load_order(&dir, &manifest, None).unwrap();
        assert_eq!(load_load_order(&dir).unwrap().base_game_data, None);

        let folder = Path::new("/games/Morrowind/Data Files");
        apply_manifest_to_load_order(&dir, &manifest, Some(folder)).unwrap();
        assert_eq!(
            load_load_order(&dir).unwrap().base_game_data.as_deref(),
            Some("\"/games/Morrowind/Data Files\"")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
