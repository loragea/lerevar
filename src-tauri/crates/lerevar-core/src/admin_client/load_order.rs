//! The edits a co-admin makes to a host's load order, as pure functions over
//! the document.
//!
//! The host has no "enable this one package" route: `POST /admin/load-order`
//! takes the whole document, the same one the desktop app writes. So each edit
//! is fetch, change, post — and the change is the only part worth reasoning
//! about, which is why it lives here with no HTTP and no filesystem in sight.
//!
//! Effective order is the `priority` field, not the position in `entries`
//! (`instance_data::manifest` sorts by it), so [`reorder`] rewrites both and
//! keeps them agreeing.

use serde::Deserialize;
use ts_rs::TS;

use crate::admin::{AdminLoadOrder, AdminPendingChanges};
use crate::instance_data::{LoadOrder, LoadOrderEntry, PluginEntry};
use crate::openmw_ini_importer::is_archive_file;

/// Gap between adjacent priorities after a reorder, matching what a scan
/// hands out (`merge_scanned_with_data_dir` steps by 10) so a later scan
/// appends above everything rather than colliding.
const PRIORITY_STEP: u32 = 10;

/// Whether `entry` is the one a co-admin means by `key`: its package
/// directory, its display name, or its id, matched case-insensitively.
fn matches(entry: &LoadOrderEntry, key: &str) -> bool {
    let key = key.trim();
    entry.relative_dir.eq_ignore_ascii_case(key)
        || entry.name.eq_ignore_ascii_case(key)
        || entry.id.eq_ignore_ascii_case(key)
}

/// Finds the entry a co-admin means by `name`, preferring a package-directory
/// match over a display-name one over an id.
fn find_entry(order: &LoadOrder, name: &str) -> Option<usize> {
    let name = name.trim();
    let by = |pick: fn(&LoadOrderEntry) -> &str| {
        order
            .entries
            .iter()
            .position(|entry| pick(entry).eq_ignore_ascii_case(name))
    };
    by(|entry| entry.relative_dir.as_str())
        .or_else(|| by(|entry| entry.name.as_str()))
        .or_else(|| by(|entry| entry.id.as_str()))
}

fn unknown(order: &LoadOrder, name: &str) -> String {
    let mut known: Vec<&str> = order
        .entries
        .iter()
        .map(|entry| entry.relative_dir.as_str())
        .collect();
    known.sort_unstable_by_key(|name| name.to_lowercase());
    if known.is_empty() {
        return format!("No package \"{name}\" in the load order, which is empty.");
    }
    format!(
        "No package \"{name}\" in the load order. It holds: {}.",
        known.join(", ")
    )
}

/// The load order an apply would start from: the staged one if there is one,
/// with the uploads in it and the removals out of it.
///
/// This is what the host's own rescan makes of `data/` at an apply, worked out
/// before it. A package that is uploaded and in no load order yet is enabled,
/// at the end. An edit has to start from it as well: the host refuses an order
/// that names a package it is about to delete.
pub fn order_after_apply(
    read: &AdminLoadOrder,
    changes: Option<&AdminPendingChanges>,
) -> LoadOrder {
    let staged = changes.map_or(&[][..], |changes| &changes.staged);
    let removals = changes.map_or(&[][..], |changes| &changes.removals);
    let is_staged = |dir: &str| staged.iter().any(|p| p.name.eq_ignore_ascii_case(dir));
    let stays = |dir: &str| {
        find_dir(&read.current, dir).is_some()
            && !removals.iter().any(|name| name.eq_ignore_ascii_case(dir))
    };

    let mut order = read.pending.as_ref().unwrap_or(&read.current).clone();
    order
        .entries
        .retain(|entry| is_staged(&entry.relative_dir) || stays(&entry.relative_dir));
    order.entries.sort_by_key(|entry| entry.priority);

    for entry in &read.current.entries {
        if stays(&entry.relative_dir) && find_dir(&order, &entry.relative_dir).is_none() {
            let priority = next_priority(&order);
            order.entries.push(LoadOrderEntry {
                id: fresh_entry_id(&order, &entry.id),
                enabled: true,
                priority,
                ..entry.clone()
            });
        }
    }
    for package in staged {
        let known = find_dir(&order, &package.name);
        let plugins = package
            .plugins
            .iter()
            .map(|file| PluginEntry {
                file: file.clone(),
                enabled: known
                    .and_then(|index| find_plugin(&order.entries[index], file))
                    .is_none_or(|plugin| plugin.enabled),
            })
            .collect();
        match known {
            Some(index) => {
                let entry = &mut order.entries[index];
                entry.relative_dir = package.name.clone();
                entry.kind = package.kind;
                entry.plugins = plugins;
            }
            None => {
                let entry = LoadOrderEntry {
                    id: fresh_entry_id(&order, &package.name),
                    name: package.name.clone(),
                    kind: package.kind,
                    relative_dir: package.name.clone(),
                    enabled: true,
                    priority: next_priority(&order),
                    plugins,
                    tree_checksum: None,
                };
                order.entries.push(entry);
            }
        }
    }
    order
}

fn find_dir(order: &LoadOrder, dir: &str) -> Option<usize> {
    order
        .entries
        .iter()
        .position(|entry| entry.relative_dir.eq_ignore_ascii_case(dir))
}

fn find_plugin<'a>(entry: &'a LoadOrderEntry, file: &str) -> Option<&'a PluginEntry> {
    entry
        .plugins
        .iter()
        .find(|plugin| plugin.file.eq_ignore_ascii_case(file))
}

/// Turns `name` on or off, returning the package directory it resolved to.
pub fn set_enabled(order: &mut LoadOrder, name: &str, enabled: bool) -> Result<String, String> {
    let index = find_entry(order, name).ok_or_else(|| unknown(order, name))?;
    order.entries[index].enabled = enabled;
    Ok(order.entries[index].relative_dir.clone())
}

/// One change to a load order, as somebody means it rather than as the
/// document that results. It can be made again on an order that somebody else
/// has changed meanwhile, where a whole document would undo their change.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum LoadOrderEdit {
    SetPackageEnabled {
        package: String,
        enabled: bool,
    },
    /// Puts a package right behind another one, or first.
    MovePackage {
        package: String,
        after: Option<String>,
    },
    SetPluginEnabled {
        package: String,
        plugin: String,
        enabled: bool,
    },
    /// Puts a plugin right behind another one, or first. From then on the
    /// order of the plugins is the co-admins' and not the host's.
    MovePlugin {
        plugin: String,
        after: Option<String>,
    },
    /// Leaves the order of the plugins to the host again.
    SortPluginsOnHost,
}

impl LoadOrderEdit {
    /// Makes the change. `host_order` is [`AdminLoadOrder::plugin_order`].
    pub fn make(&self, order: &mut LoadOrder, host_order: &[String]) -> Result<(), String> {
        let gone = |name: &str| format!("\"{name}\" is not in the load order any more.");
        let package_at = |order: &LoadOrder, name: &str| find_dir(order, name).ok_or(gone(name));
        match self {
            Self::SetPackageEnabled { package, enabled } => {
                let index = package_at(order, package)?;
                order.entries[index].enabled = *enabled;
            }
            Self::MovePackage { package, after } => {
                order.entries.sort_by_key(|entry| entry.priority);
                let from = package_at(order, package)?;
                let entry = order.entries.remove(from);
                let to = match after {
                    Some(after) => package_at(order, after)? + 1,
                    None => 0,
                };
                order.entries.insert(to, entry);
                renumber(&mut order.entries);
            }
            Self::SetPluginEnabled {
                package,
                plugin,
                enabled,
            } => {
                let index = package_at(order, package)?;
                order.entries[index]
                    .plugins
                    .iter_mut()
                    .find(|entry| entry.file.eq_ignore_ascii_case(plugin))
                    .ok_or(gone(plugin))?
                    .enabled = *enabled;
            }
            Self::MovePlugin { plugin, after } => {
                let mut names = plugin_order(order, host_order);
                // One that is off keeps its place for when it is on again.
                for (index, name) in order.content_order.iter().flatten().enumerate() {
                    if position(&names, name).is_none() {
                        names.insert(index.min(names.len()), name.clone());
                    }
                }
                let from = position(&names, plugin).ok_or(gone(plugin))?;
                let name = names.remove(from);
                let to = match after {
                    Some(after) => position(&names, after).ok_or(gone(after))? + 1,
                    None => 0,
                };
                names.insert(to, name);
                order.content_order = Some(names);
            }
            Self::SortPluginsOnHost => order.content_order = None,
        }
        Ok(())
    }
}

fn position(names: &[String], name: &str) -> Option<usize> {
    names.iter().position(|n| n.eq_ignore_ascii_case(name))
}

/// The game's own plugins, for a host that does not say which it has.
const GAME_PLUGINS: [&str; 3] = ["Morrowind.esm", "Tribunal.esm", "Bloodmoon.esm"];

/// The enabled plugins of `order` in the order the game would load them, the
/// game's own among them.
///
/// An order somebody has set is followed as the host follows it: a plugin it
/// does not name comes last. Otherwise the host sorts by what each plugin
/// depends on, which only it can read; `host_order` is its last result, and a
/// plugin that is newer than that is put behind those of its own sort.
pub fn plugin_order(order: &LoadOrder, host_order: &[String]) -> Vec<String> {
    let mut entries: Vec<&LoadOrderEntry> = order.entries.iter().filter(|e| e.enabled).collect();
    entries.sort_by_key(|entry| entry.priority);
    let of_packages: Vec<&str> = entries
        .iter()
        .flat_map(|entry| &entry.plugins)
        .filter(|plugin| plugin.enabled && !is_archive_file(&plugin.file))
        .map(|plugin| plugin.file.as_str())
        .collect();
    let of_the_game = GAME_PLUGINS.into_iter().filter(|name| {
        if host_order.is_empty() {
            order.base_game_data.is_some()
        } else {
            position(host_order, name).is_some()
        }
    });

    let mut names: Vec<String> = Vec::new();
    let known = order.content_order.as_deref().unwrap_or(host_order);
    let on = |name: &str| {
        of_packages.iter().any(|n| n.eq_ignore_ascii_case(name))
            || of_the_game.clone().any(|n| n.eq_ignore_ascii_case(name))
    };
    for name in known {
        if on(name) && position(&names, name).is_none() {
            names.push(name.clone());
        }
    }
    // The game's own come first where nobody says otherwise, and last in an
    // order that somebody made without them, as at the host.
    let mut rest: Vec<&str> = of_packages.clone();
    if order.content_order.is_some() {
        rest.extend(of_the_game);
    } else {
        rest.splice(0..0, of_the_game);
    }
    for name in rest {
        if position(&names, name).is_some() {
            continue;
        }
        let at = if order.content_order.is_some() {
            names.len()
        } else {
            names
                .iter()
                .rposition(|n| plugin_sort(n) <= plugin_sort(name))
                .map_or(0, |index| index + 1)
        };
        names.insert(at, name.to_string());
    }
    names
}

/// Masters, then plugins, then what only OpenMW reads, as the host sorts them.
fn plugin_sort(name: &str) -> u8 {
    let name = name.to_ascii_lowercase();
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("esm") => 0,
        Some("esp") => 1,
        _ => 2,
    }
}

/// An id no entry is using. Derived from the package name rather than random
/// so the same upload staged twice produces the same document.
fn fresh_entry_id(order: &LoadOrder, package: &str) -> String {
    let taken = |candidate: &str| order.entries.iter().any(|entry| entry.id == candidate);
    if !taken(package) {
        return package.to_string();
    }
    (2u32..)
        .map(|n| format!("{package}-{n}"))
        .find(|candidate| !taken(candidate))
        .expect("an unused suffix exists")
}

/// Priorities 10, 20, 30 … in the sequence of `entries`.
fn renumber(entries: &mut [LoadOrderEntry]) {
    for (index, entry) in entries.iter_mut().enumerate() {
        entry.priority = (index as u32 + 1).saturating_mul(PRIORITY_STEP);
    }
}

fn next_priority(order: &LoadOrder) -> u32 {
    order
        .entries
        .iter()
        .map(|entry| entry.priority)
        .max()
        .unwrap_or(0)
        .saturating_add(PRIORITY_STEP)
}

/// Moves `names` to the front of the load order, in the order given;
/// everything else keeps its relative order behind them.
///
/// Rewrites every priority, which is what makes the result readable: the
/// document that comes back has priorities 10, 20, 30 … in the sequence the
/// game will load them.
pub fn reorder(order: &mut LoadOrder, names: &[String]) -> Result<(), String> {
    // Built beside the document, not in it: a reorder that names something
    // unknown must leave the caller's load order exactly as it found it.
    //
    // Sorted by priority first, because that is the order the host loads them
    // in, which is what "keep their relative order" has to mean.
    let mut rest: Vec<LoadOrderEntry> = order.entries.clone();
    rest.sort_by_key(|entry| entry.priority);

    let mut moved: Vec<LoadOrderEntry> = Vec::with_capacity(names.len());
    for name in names {
        let Some(position) = rest.iter().position(|entry| matches(entry, name)) else {
            return Err(if moved.iter().any(|entry| matches(entry, name)) {
                format!("\"{name}\" is listed twice in the new order.")
            } else {
                unknown(order, name)
            });
        };
        moved.push(rest.remove(position));
    }

    moved.append(&mut rest);
    renumber(&mut moved);
    order.entries = moved;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::StagedPackage;
    use crate::instance_data::{PackageKind, LOAD_ORDER_VERSION};

    fn entry(name: &str, priority: u32, enabled: bool) -> LoadOrderEntry {
        LoadOrderEntry {
            id: format!("id-{name}"),
            name: name.to_string(),
            kind: PackageKind::Mod,
            relative_dir: name.to_string(),
            enabled,
            priority,
            plugins: vec![PluginEntry {
                file: format!("{name}.esp"),
                enabled: true,
            }],
            tree_checksum: None,
        }
    }

    fn order(entries: Vec<LoadOrderEntry>) -> LoadOrder {
        LoadOrder {
            version: LOAD_ORDER_VERSION,
            base_game_data: None,
            content_order: None,
            entries,
        }
    }

    fn staged(name: &str, plugins: &[&str]) -> StagedPackage {
        StagedPackage {
            name: name.to_string(),
            kind: PackageKind::Mod,
            plugins: plugins.iter().map(|p| p.to_string()).collect(),
            replaces_existing: false,
            archive_bytes: 1,
            extracted_bytes: 1,
            staged_at: "2026-09-06T10:00:00+00:00".to_string(),
            staged_by: "ada".to_string(),
        }
    }

    fn sequence(order: &LoadOrder) -> Vec<(String, u32)> {
        order
            .entries
            .iter()
            .map(|entry| (entry.relative_dir.clone(), entry.priority))
            .collect()
    }

    // ---- enable / disable ---------------------------------------------------------

    #[test]
    fn enabling_flips_the_entry_and_touches_nothing_else() {
        let mut doc = order(vec![entry("ModA", 10, false), entry("ModB", 20, true)]);
        assert_eq!(set_enabled(&mut doc, "ModA", true).unwrap(), "ModA");
        assert!(doc.entries[0].enabled);
        assert!(doc.entries[1].enabled);
        assert_eq!(doc.entries[0].priority, 10);
        assert_eq!(doc.entries.len(), 2);
    }

    #[test]
    fn disabling_flips_it_back() {
        let mut doc = order(vec![entry("ModA", 10, true)]);
        set_enabled(&mut doc, "moda", false).unwrap();
        assert!(!doc.entries[0].enabled);
    }

    #[test]
    fn a_package_is_found_by_directory_display_name_or_id() {
        let mut doc = order(vec![LoadOrderEntry {
            name: "Better Bodies".to_string(),
            relative_dir: "BetterBodies".to_string(),
            ..entry("x", 10, false)
        }]);
        for key in ["BetterBodies", "better bodies", "id-x"] {
            doc.entries[0].enabled = false;
            set_enabled(&mut doc, key, true).unwrap_or_else(|e| panic!("{key}: {e}"));
            assert!(doc.entries[0].enabled, "for {key}");
        }
    }

    #[test]
    fn an_unknown_name_lists_what_is_there() {
        let mut doc = order(vec![entry("ModA", 10, true)]);
        let error = set_enabled(&mut doc, "Nope", true).unwrap_err();
        assert!(error.contains("Nope"), "{error}");
        assert!(error.contains("ModA"), "{error}");
    }

    fn read(current: LoadOrder, pending: Option<LoadOrder>) -> AdminLoadOrder {
        AdminLoadOrder {
            current,
            pending,
            revision: None,
            plugin_order: Vec::new(),
        }
    }

    fn changes(staged: Vec<StagedPackage>, removals: &[&str]) -> AdminPendingChanges {
        AdminPendingChanges {
            staged,
            removals: removals.iter().map(|name| name.to_string()).collect(),
            has_load_order: false,
        }
    }

    #[test]
    fn an_upload_is_enabled_at_the_end_until_somebody_says_otherwise() {
        let read = read(order(vec![entry("ModA", 10, true)]), None);
        let changes = changes(vec![staged("New Mod", &["new.esp"])], &[]);
        let mut doc = order_after_apply(&read, Some(&changes));
        assert_eq!(
            sequence(&doc),
            vec![("ModA".to_string(), 10), ("New Mod".to_string(), 20)]
        );
        assert!(doc.entries[1].enabled);
        assert!(doc.entries[1].plugins[0].enabled);
        assert_ne!(doc.entries[1].id, doc.entries[0].id);

        assert_eq!(set_enabled(&mut doc, "new mod", false).unwrap(), "New Mod");
        assert!(!doc.entries[1].enabled);
    }

    #[test]
    fn an_upload_over_a_package_keeps_its_place_and_what_was_turned_off() {
        let mut old = entry("ModA", 10, false);
        old.plugins[0].enabled = false;
        let read = read(order(vec![old, entry("ModB", 20, true)]), None);
        let changes = changes(vec![staged("moda", &["ModA.esp", "extra.esp"])], &[]);
        let doc = order_after_apply(&read, Some(&changes));
        assert_eq!(doc.entries.len(), 2);
        let replaced = &doc.entries[0];
        assert!(!replaced.enabled);
        // The host looks the package up by the spelling it is uploaded with.
        assert_eq!(replaced.relative_dir, "moda");
        let plugins: Vec<bool> = replaced.plugins.iter().map(|p| p.enabled).collect();
        assert_eq!(plugins, vec![false, true]);
    }

    #[test]
    fn what_is_removed_or_taken_back_is_not_in_an_order_sent_to_the_host() {
        // ModB is marked for removal. An upload named Gone was put in the
        // staged order, and then taken back.
        let current = order(vec![entry("ModA", 10, true), entry("ModB", 20, true)]);
        let pending = order(vec![
            entry("Gone", 10, true),
            entry("ModB", 20, true),
            entry("ModA", 30, true),
        ]);
        let doc = order_after_apply(
            &read(current, Some(pending)),
            Some(&changes(vec![], &["ModB"])),
        );
        assert_eq!(sequence(&doc), vec![("ModA".to_string(), 30)]);
    }

    fn dirs(order: &LoadOrder) -> Vec<&str> {
        let mut entries: Vec<_> = order.entries.iter().collect();
        entries.sort_by_key(|entry| entry.priority);
        entries.iter().map(|e| e.relative_dir.as_str()).collect()
    }

    #[test]
    fn a_package_moves_behind_the_one_named_wherever_that_is_by_now() {
        let mut doc = order(vec![
            entry("ModC", 30, true),
            entry("ModA", 10, true),
            entry("ModB", 20, true),
        ]);
        let edit = |package: &str, after: Option<&str>| LoadOrderEdit::MovePackage {
            package: package.to_string(),
            after: after.map(str::to_string),
        };
        edit("ModA", Some("ModC")).make(&mut doc, &[]).unwrap();
        assert_eq!(dirs(&doc), ["ModB", "ModC", "ModA"]);
        edit("ModC", None).make(&mut doc, &[]).unwrap();
        assert_eq!(dirs(&doc), ["ModC", "ModB", "ModA"]);
        assert!(edit("ModC", Some("Gone")).make(&mut doc, &[]).is_err());
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn moving_a_plugin_starts_from_the_order_the_host_worked_out() {
        // The order of the packages would load b.esp before the master it
        // needs, which the host knows and this computer does not.
        let mut doc = order(vec![
            entry("b", 10, true),
            entry("a", 20, true),
            entry("off", 30, false),
        ]);
        let host = names(&["Morrowind.esm", "a.esp", "b.esp"]);
        assert_eq!(plugin_order(&doc, &host), host);

        // A new plugin goes behind them, until the host has sorted it.
        doc.entries.push(entry("new", 40, true));
        let edit = LoadOrderEdit::MovePlugin {
            plugin: "new.esp".to_string(),
            after: Some("a.esp".to_string()),
        };
        edit.make(&mut doc, &host).unwrap();
        let expected = names(&["Morrowind.esm", "a.esp", "new.esp", "b.esp"]);
        assert_eq!(doc.content_order, Some(expected.clone()));

        // One that is turned off comes back to its place.
        doc.entries[1].enabled = false;
        assert_eq!(
            plugin_order(&doc, &host),
            names(&["Morrowind.esm", "new.esp", "b.esp"])
        );
        let back = LoadOrderEdit::MovePlugin {
            plugin: "b.esp".to_string(),
            after: Some("Morrowind.esm".to_string()),
        };
        back.make(&mut doc, &host).unwrap();
        doc.entries[1].enabled = true;
        assert_eq!(
            plugin_order(&doc, &host),
            names(&["Morrowind.esm", "b.esp", "a.esp", "new.esp"])
        );

        LoadOrderEdit::SortPluginsOnHost
            .make(&mut doc, &host)
            .unwrap();
        assert_eq!(doc.content_order, None);
    }

    #[test]
    fn without_word_from_the_host_masters_come_before_plugins() {
        let mut lua = entry("lua", 5, true);
        lua.plugins[0].file = "ui.omwscripts".to_string();
        let mut master = entry("master", 30, true);
        master.plugins[0].file = "Tamriel_Data.esm".to_string();
        master.plugins.push(PluginEntry {
            file: "Tamriel_Data.bsa".to_string(),
            enabled: true,
        });
        let mut doc = order(vec![lua, entry("a", 10, true), master]);
        doc.base_game_data = Some("/srv/morrowind".to_string());
        assert_eq!(
            plugin_order(&doc, &[]),
            names(&[
                "Morrowind.esm",
                "Tribunal.esm",
                "Bloodmoon.esm",
                "Tamriel_Data.esm",
                "a.esp",
                "ui.omwscripts"
            ])
        );
    }

    #[test]
    fn an_appended_entry_does_not_reuse_an_id_already_in_the_document() {
        let doc = order(vec![
            LoadOrderEntry {
                id: "New Mod".to_string(),
                ..entry("ModA", 10, true)
            },
            LoadOrderEntry {
                id: "New Mod-2".to_string(),
                ..entry("ModB", 20, true)
            },
        ]);
        assert_eq!(fresh_entry_id(&doc, "New Mod"), "New Mod-3");
        assert_eq!(fresh_entry_id(&doc, "Other"), "Other");
    }

    // ---- order ---------------------------------------------------------------------

    #[test]
    fn the_named_entries_move_to_the_front_in_the_order_given() {
        let mut doc = order(vec![
            entry("ModA", 10, true),
            entry("ModB", 20, true),
            entry("ModC", 30, true),
            entry("ModD", 40, true),
        ]);
        reorder(&mut doc, &["ModC".into(), "ModA".into()]).unwrap();
        assert_eq!(
            sequence(&doc),
            vec![
                ("ModC".to_string(), 10),
                ("ModA".to_string(), 20),
                ("ModB".to_string(), 30),
                ("ModD".to_string(), 40),
            ]
        );
    }

    #[test]
    fn the_unnamed_rest_keeps_its_relative_order_by_priority_not_by_position() {
        // Stored out of priority order, the way a hand-edited document can be.
        let mut doc = order(vec![
            entry("ModD", 40, true),
            entry("ModB", 20, true),
            entry("ModC", 30, true),
            entry("ModA", 10, true),
        ]);
        reorder(&mut doc, &["ModD".into()]).unwrap();
        assert_eq!(
            sequence(&doc),
            vec![
                ("ModD".to_string(), 10),
                ("ModA".to_string(), 20),
                ("ModB".to_string(), 30),
                ("ModC".to_string(), 40),
            ]
        );
    }

    #[test]
    fn naming_every_entry_is_a_full_reorder() {
        let mut doc = order(vec![entry("ModA", 10, true), entry("ModB", 20, true)]);
        reorder(&mut doc, &["ModB".into(), "ModA".into()]).unwrap();
        assert_eq!(
            sequence(&doc),
            vec![("ModB".to_string(), 10), ("ModA".to_string(), 20)]
        );
    }

    #[test]
    fn reordering_preserves_enabled_flags_and_plugins() {
        let mut doc = order(vec![entry("ModA", 10, false), entry("ModB", 20, true)]);
        reorder(&mut doc, &["ModB".into()]).unwrap();
        assert!(doc.entries[0].enabled);
        assert!(!doc.entries[1].enabled);
        assert_eq!(doc.entries[1].plugins[0].file, "ModA.esp");
    }

    #[test]
    fn an_unknown_name_in_a_reorder_is_refused_and_changes_nothing() {
        let mut doc = order(vec![entry("ModA", 10, true), entry("ModB", 20, true)]);
        let before = sequence(&doc);
        let error = reorder(&mut doc, &["ModB".into(), "Nope".into()]).unwrap_err();
        assert!(error.contains("Nope"), "{error}");
        assert_eq!(sequence(&doc), before, "a refused reorder is a no-op");
    }

    #[test]
    fn naming_the_same_entry_twice_is_refused_as_a_duplicate() {
        let mut doc = order(vec![entry("ModA", 10, true), entry("ModB", 20, true)]);
        let error = reorder(&mut doc, &["ModA".into(), "moda".into()]).unwrap_err();
        assert!(error.contains("twice"), "{error}");
    }

    #[test]
    fn reordering_an_empty_document_with_no_names_is_a_no_op() {
        let mut doc = order(vec![]);
        reorder(&mut doc, &[]).unwrap();
        assert!(doc.entries.is_empty());
    }
}
