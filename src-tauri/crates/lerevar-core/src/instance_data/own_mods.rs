//! The mod list of an instance that somebody hosts from the app: each change is on disk as
//! soon as it is made, and players get it when the host publishes a manifest.

use std::path::Path;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::load_order::{load_load_order, save_load_order, scan_and_merge_load_order};
use super::official_files::is_official_game_file;
use super::paths::manifest_path;
use super::progress::ProgressEmitter;
use super::types::{LoadOrder, LoadOrderEntry, PluginEntry, ResolvedOpenMwConfig};
use crate::admin_client::load_order::{plugin_order, LoadOrderEdit};
use crate::openmw_ini_importer::is_archive_file;

/// What the page with the mods of an instance shows.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OwnMods {
    pub load_order: LoadOrder,
    /// The enabled plugins as the game would load them, its own files among them.
    pub plugin_order: Vec<String>,
    /// Nobody has moved a plugin by hand.
    pub plugins_sorted_by_lerevar: bool,
    pub published: PublishedMods,
}

/// Whether players get the list that the page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum PublishedMods {
    /// There is no manifest yet, so they get nothing.
    None,
    Same,
    #[serde(rename_all = "camelCase")]
    Other {
        /// When the manifest was made that they get.
        generated_at: String,
    },
}

/// What a manifest says about the list. The files of its packages are left out, of which
/// there can be a hundred thousand.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishedList {
    generated_at: String,
    packages: Vec<PublishedPackage>,
    resolved: ResolvedOpenMwConfig,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishedPackage {
    relative_dir: String,
    priority: u32,
}

impl PublishedList {
    fn read(data_dir: &Path) -> Option<Self> {
        let contents = std::fs::read_to_string(manifest_path(data_dir)).ok()?;
        serde_json::from_str(&contents)
            .inspect_err(|error| log::warn!("Invalid manifest.json: {error}"))
            .ok()
    }

    fn is_of(&self, order: &LoadOrder, plugins: &[String]) -> bool {
        let mut on: Vec<&LoadOrderEntry> = order.entries.iter().filter(|e| e.enabled).collect();
        on.sort_by_key(|entry| entry.priority);
        let mut packages: Vec<&PublishedPackage> = self.packages.iter().collect();
        packages.sort_by_key(|package| package.priority);

        let mut archives: Vec<&str> = Vec::new();
        for PluginEntry { file, enabled } in on.iter().flat_map(|entry| &entry.plugins) {
            let listed = archives.iter().any(|name| name.eq_ignore_ascii_case(file));
            if *enabled && is_archive_file(file) && !is_official_game_file(file) && !listed {
                archives.push(file);
            }
        }
        on.iter()
            .map(|entry| &entry.relative_dir)
            .eq(packages.iter().map(|package| &package.relative_dir))
            && same_names(plugins, &self.resolved.content)
            && same_names(&archives, &self.resolved.archives)
    }
}

fn same_names<T: AsRef<str>>(these: &[T], those: &[String]) -> bool {
    these.len() == those.len()
        && these
            .iter()
            .zip(those)
            .all(|(this, that)| this.as_ref().eq_ignore_ascii_case(that))
}

pub fn own_mods(data_dir: &Path) -> Result<OwnMods, String> {
    Ok(shown(
        load_load_order(data_dir)?,
        PublishedList::read(data_dir),
    ))
}

fn shown(load_order: LoadOrder, published: Option<PublishedList>) -> OwnMods {
    let last = published.as_ref().map(|list| &list.resolved.content);
    let plugin_order = plugin_order(&load_order, last.map_or(&[], Vec::as_slice));
    let published = match published {
        None => PublishedMods::None,
        Some(list) if list.is_of(&load_order, &plugin_order) => PublishedMods::Same,
        Some(list) => PublishedMods::Other {
            generated_at: list.generated_at,
        },
    };
    OwnMods {
        plugin_order,
        plugins_sorted_by_lerevar: load_order.content_order.is_none(),
        load_order,
        published,
    }
}

/// Makes one change, and writes it down. It is made to what is on disk, so it cannot undo
/// what another one has changed there.
pub fn edit_own_mods(data_dir: &Path, edit: &LoadOrderEdit) -> Result<OwnMods, String> {
    let mut load_order = load_load_order(data_dir)?;
    let published = PublishedList::read(data_dir);
    let last = published.as_ref().map(|list| &list.resolved.content);
    edit.make(&mut load_order, last.map_or(&[], Vec::as_slice))?;
    save_load_order(data_dir, &load_order)?;
    Ok(shown(load_order, published))
}

/// Takes in the mod folders that have come and gone. What has been changed in the list stays.
pub fn scan_own_mods(
    data_dir: &Path,
    progress: &mut Option<ProgressEmitter>,
) -> Result<LoadOrder, String> {
    let mut load_order = scan_and_merge_load_order(data_dir, progress)?;
    if put_the_game_first(&mut load_order) {
        save_load_order(data_dir, &load_order)?;
    }
    Ok(load_order)
}

/// An order from Mod Organizer need not name the game's own files, and what an order does
/// not name comes last. Returns whether that was so.
pub fn put_the_game_first(load_order: &mut LoadOrder) -> bool {
    const GAME: [&str; 3] = ["Morrowind.esm", "Tribunal.esm", "Bloodmoon.esm"];
    let Some(order) = &mut load_order.content_order else {
        return false;
    };
    let named = |name: &String| GAME.iter().any(|game| game.eq_ignore_ascii_case(name));
    if load_order.base_game_data.is_none() || order.iter().any(named) {
        return false;
    }
    order.splice(0..0, GAME.map(String::from));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_data::{
        build_manifest, delete_package, load_manifest, resolve_instance_openmw_config,
    };
    use std::path::PathBuf;

    /// An instance with four mods, each with a plugin, on a disk that is cleared at the end.
    struct Instance(PathBuf);

    impl Drop for Instance {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Instance {
        fn new(label: &str) -> Self {
            let name = format!("lerevar-own-mods-{label}-{}", uuid::Uuid::new_v4());
            let this = Self(std::env::temp_dir().join(name));
            let tes3mp = this.0.join("tes3mp");
            std::fs::create_dir_all(tes3mp.join("server/data")).unwrap();
            std::fs::create_dir_all(tes3mp.join("server/scripts")).unwrap();
            std::fs::write(tes3mp.join("server/scripts/config.lua"), "config = {}\n").unwrap();
            let cfg = "[General]\nport = 25565\npassword = \n";
            std::fs::write(tes3mp.join("tes3mp-server-default.cfg"), cfg).unwrap();
            for name in ["a", "b", "c", "d"] {
                let folder = this.data().join(name);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join(format!("{name}.omwscripts")), name).unwrap();
            }
            std::fs::write(this.data().join("b/b.bsa"), "archive").unwrap();
            let mut order = scan_and_merge_load_order(&this.data(), &mut None).unwrap();
            order.base_game_data = None;
            order.entries.sort_by_key(|entry| entry.name.clone());
            for (index, entry) in order.entries.iter_mut().enumerate() {
                entry.priority = index as u32 + 1;
            }
            save_load_order(&this.data(), &order).unwrap();
            this
        }

        fn data(&self) -> PathBuf {
            self.0.join("data")
        }

        fn publish(&self) {
            let order = load_load_order(&self.data()).unwrap();
            build_manifest("i", "I", &self.0, &self.data(), &order, &mut None).unwrap();
        }

        fn edit(&self, edit: LoadOrderEdit) -> OwnMods {
            edit_own_mods(&self.data(), &edit).unwrap()
        }

        fn is_published(&self) -> bool {
            own_mods(&self.data()).unwrap().published == PublishedMods::Same
        }
    }

    fn turn(package: &str, enabled: bool) -> LoadOrderEdit {
        LoadOrderEdit::SetPackageEnabled {
            package: package.to_string(),
            enabled,
        }
    }

    fn move_plugin(plugin: &str) -> LoadOrderEdit {
        LoadOrderEdit::MovePlugin {
            plugin: plugin.to_string(),
            after: None,
        }
    }

    fn dirs(order: &LoadOrder) -> Vec<(&str, bool)> {
        let dirs = order.entries.iter();
        dirs.map(|entry| (entry.relative_dir.as_str(), entry.enabled))
            .collect()
    }

    #[test]
    fn a_scan_and_a_deletion_leave_the_changes_that_were_made() {
        let instance = Instance::new("kept");
        instance.edit(turn("b", false));
        instance.edit(LoadOrderEdit::MovePackage {
            package: "d".to_string(),
            after: None,
        });
        instance.edit(move_plugin("c.omwscripts"));

        std::fs::create_dir_all(instance.data().join("new")).unwrap();
        std::fs::write(instance.data().join("new/new.esp"), "").unwrap();
        scan_own_mods(&instance.data(), &mut None).unwrap();
        let order = load_load_order(&instance.data()).unwrap();
        let a = order.entries.iter().find(|entry| entry.name == "a");
        delete_package(&instance.0, &instance.data(), &a.unwrap().id).unwrap();

        let mods = own_mods(&instance.data()).unwrap();
        let expected = [("d", true), ("b", false), ("c", true), ("new", true)];
        assert_eq!(dirs(&mods.load_order), expected);
        assert_eq!(
            mods.plugin_order,
            ["c.omwscripts", "d.omwscripts", "new.esp"]
        );
    }

    #[test]
    fn the_page_knows_when_players_get_another_list() {
        let instance = Instance::new("published");
        assert_eq!(
            own_mods(&instance.data()).unwrap().published,
            PublishedMods::None
        );
        instance.publish();
        assert!(instance.is_published());

        let changes = [
            (turn("a", false), turn("a", true)),
            (
                LoadOrderEdit::MovePackage {
                    package: "b".to_string(),
                    after: None,
                },
                LoadOrderEdit::MovePackage {
                    package: "b".to_string(),
                    after: Some("a".to_string()),
                },
            ),
            (
                move_plugin("c.omwscripts"),
                LoadOrderEdit::SortPluginsOnHost,
            ),
        ];
        let plugin = |enabled| LoadOrderEdit::SetPluginEnabled {
            package: "b".to_string(),
            plugin: "b.bsa".to_string(),
            enabled,
        };
        for (change, back) in changes.into_iter().chain([(plugin(false), plugin(true))]) {
            let shown = instance.edit(change.clone()).published;
            assert!(
                matches!(shown, PublishedMods::Other { .. }),
                "{change:?}: {shown:?}"
            );
            assert_eq!(instance.edit(back).published, PublishedMods::Same);
        }

        instance.edit(move_plugin("c.omwscripts"));
        instance.publish();
        assert!(instance.is_published());
    }

    /// Players get what is on the page only when the host publishes it.
    #[test]
    fn deleting_a_mod_publishes_nothing_else() {
        let instance = Instance::new("deleted");
        instance.publish();
        let before = load_manifest(&instance.data()).unwrap();
        instance.edit(turn("b", false));
        instance.edit(move_plugin("d.omwscripts"));
        let order = load_load_order(&instance.data()).unwrap();
        let c = order.entries.iter().find(|entry| entry.name == "c");
        delete_package(&instance.0, &instance.data(), &c.unwrap().id).unwrap();

        let after = load_manifest(&instance.data()).unwrap();
        let packages = after.packages.iter();
        let packages: Vec<_> = packages.map(|package| &package.relative_dir).collect();
        assert_eq!(packages, ["a", "b", "d"]);
        let content = ["a.omwscripts", "b.omwscripts", "d.omwscripts"];
        assert_eq!(after.resolved.content, content);
        assert_eq!(after.resolved.archives, ["b.bsa"]);
        assert_eq!(after.resolved.data_paths.len(), 3);
        let required: Vec<_> = before
            .required_data_files
            .into_iter()
            .filter(|entry| entry.file != "c.omwscripts")
            .collect();
        assert_eq!(after.required_data_files, required);
        assert!(after.total_download_bytes < before.total_download_bytes);
        assert_ne!(after.generated_at, before.generated_at);
        assert!(!instance.is_published());
    }

    /// The host's own game goes to the host's own server, which wants what players have.
    #[test]
    fn the_hosts_own_game_loads_what_is_published() {
        let instance = Instance::new("own-game");
        instance.publish();
        let published = load_manifest(&instance.data()).unwrap().resolved;
        instance.edit(turn("b", false));
        instance.edit(move_plugin("d.omwscripts"));
        let loaded = resolve_instance_openmw_config(&instance.data()).unwrap();
        assert_eq!(loaded.content, published.content);
        assert_eq!(loaded.archives, published.archives);
        assert_eq!(loaded.data_paths, published.data_paths);
    }

    #[test]
    fn an_order_without_the_game_has_it_first() {
        let mut order = LoadOrder {
            base_game_data: Some("/games/Data Files".to_string()),
            content_order: Some(vec!["mod.esp".to_string()]),
            ..LoadOrder::default()
        };
        assert!(put_the_game_first(&mut order));
        let names = order.content_order.clone().unwrap();
        assert_eq!(
            names,
            ["Morrowind.esm", "Tribunal.esm", "Bloodmoon.esm", "mod.esp"]
        );
        assert!(!put_the_game_first(&mut order));
    }
}
