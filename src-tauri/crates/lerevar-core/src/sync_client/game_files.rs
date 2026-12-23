//! Whether this player has the game files a host's mod list needs.
//!
//! A host sends its mods and never Morrowind's own files, so a list that uses
//! `Tribunal.esm` needs a player who owns it. TES3MP does not bend here: the
//! server compares a joining client's plugins with its own list, by name and
//! by CRC32, and closes the connection on the first difference. That is why a
//! file of another edition stops a player here exactly as a missing one does:
//! "play anyway" would only move the refusal to after the download. A server
//! whose owner has switched the comparison off lists no checksums in its
//! manifest (see `instance_data::manifest`), and then any edition will do.
//!
//! The check runs when a player joins and at the start of every sync, before
//! anything is downloaded. Names from the manifest are only compared with the
//! names in the player's folder, never turned into a path
//! ([`find_file_ignoring_case`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::data::RequiredDataFileEntry;
use crate::instance_data::{lerevar_dir, load_load_order, LerevarManifest, OFFICIAL_GAME_FILES};
use crate::instance_setup::{file_crc32_hex, BUILTIN_OMWSCRIPTS};
use crate::morrowind_locate::{find_file_ignoring_case, MORROWIND_ESM};
use crate::openmw_ini_importer::{is_archive_file, read_first_global_data_path};

use super::fetch::fetch_full_manifest;

/// The remembered checksums of the player's files, under the instance's
/// `.lerevar/`.
const CHECKSUM_CACHE_FILE: &str = "game-file-checksums.json";

/// How many file names a message spells out, and how long a name may be: both
/// come from the host.
const MAX_NAMES_SHOWN: usize = 5;
const MAX_NAME_LENGTH: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum GameFileFault {
    /// One of Morrowind's own files is not in the player's folder.
    Missing,
    /// It is there, and its checksum is not one the server accepts.
    WrongEdition,
    /// The server needs a file that is not part of Morrowind and that no
    /// package of the host brings. Only the host's owner can put that right.
    NotSent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GameFileIssue {
    pub file: String,
    pub fault: GameFileFault,
}

/// Why this player cannot play on a host's list with the files they have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GameFilesProblem {
    pub files: Vec<GameFileIssue>,
    /// The folder that was looked in; `None` when Lerevar knows of none.
    pub folder: Option<String>,
    /// The whole of it in words for the player, so that the app and the CLI
    /// say the same. Paragraphs are separated by a blank line.
    pub message: String,
}

/// The `game-files-problem` event a sync emits when it stops for one.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GameFilesProblemEvent {
    pub instance_id: String,
    pub problem: GameFilesProblem,
}

/// The `Data Files` folder the game would load on this computer: the one the
/// player chose during setup, which the OpenMW scaffold holds.
pub fn player_game_folder() -> Option<PathBuf> {
    read_first_global_data_path().and_then(|path| unquoted_path(&path))
}

/// The folder a synced instance plays with. The player's present choice comes
/// first, so choosing another copy of the game reaches the instances that
/// already exist. An instance on a profile that was never set up keeps the
/// folder it has on record.
pub fn instance_game_folder(current: Option<&Path>, data_dir: &Path) -> Option<PathBuf> {
    current.map(Path::to_path_buf).or_else(|| {
        load_load_order(data_dir)
            .ok()?
            .base_game_data
            .and_then(|path| unquoted_path(&path))
    })
}

fn unquoted_path(value: &str) -> Option<PathBuf> {
    let trimmed = value.trim();
    let path = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed);
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Asks the host for its list and checks `folder` against it, for a player who
/// has not joined yet and so has no instance.
pub async fn check_game_files_for_host(
    host: &str,
    port: u16,
    sync_password: Option<&str>,
    folder: Option<&Path>,
) -> Result<Option<GameFilesProblem>, String> {
    let manifest = fetch_full_manifest(host, port, sync_password).await?;
    check_game_files(&manifest, folder, None)
}

/// [`check_game_files`] for an instance, remembering the checksums between
/// syncs so that an ordinary one reads none of the files.
pub fn check_instance_game_files(
    manifest: &LerevarManifest,
    folder: Option<&Path>,
    data_dir: &Path,
) -> Result<Option<GameFilesProblem>, String> {
    let cache = lerevar_dir(data_dir).join(CHECKSUM_CACHE_FILE);
    check_game_files(manifest, folder, Some(&cache))
}

/// Compares the files in `folder` with what `manifest` needs a player to have.
/// `None` means they can play.
pub fn check_game_files(
    manifest: &LerevarManifest,
    folder: Option<&Path>,
    cache_path: Option<&Path>,
) -> Result<Option<GameFilesProblem>, String> {
    let mut cache = ChecksumCache::load(cache_path);
    let mut files = Vec::new();

    for needed in files_the_player_brings(manifest) {
        let official = official_name(&needed.file);
        let found = folder.and_then(|dir| find_file_ignoring_case(dir, &needed.file));
        let fault = match found {
            Some(path) if cache.is_accepted(&path, &needed.checksums)? => continue,
            _ if official.is_none() => GameFileFault::NotSent,
            Some(_) => GameFileFault::WrongEdition,
            None => GameFileFault::Missing,
        };
        files.push(GameFileIssue {
            file: official.map_or_else(|| displayable(&needed.file), str::to_string),
            fault,
        });
    }
    cache.save();

    if files.is_empty() {
        return Ok(None);
    }
    let folder = folder.map(|dir| dir.display().to_string());
    Ok(Some(GameFilesProblem {
        message: describe(&files, folder.as_deref()),
        files,
        folder,
    }))
}

/// The files `manifest` needs that do not arrive by themselves: neither in a
/// package nor with the TES3MP runtime.
fn files_the_player_brings(manifest: &LerevarManifest) -> Vec<RequiredDataFileEntry> {
    let sent: HashSet<String> = manifest
        .packages
        .iter()
        .flat_map(|package| &package.files)
        .filter_map(|file| file.path.rsplit(['/', '\\']).next())
        .map(str::to_ascii_lowercase)
        .collect();

    // What the server enforces. A host older than the field sends only the
    // plugin order, which names the same files and no checksums.
    let required = if manifest.required_data_files.is_empty() {
        manifest
            .resolved
            .content
            .iter()
            .map(|file| RequiredDataFileEntry {
                file: file.clone(),
                checksums: Vec::new(),
            })
            .collect()
    } else {
        manifest.required_data_files.clone()
    };

    required
        .into_iter()
        .filter(|entry| {
            !entry.file.eq_ignore_ascii_case(BUILTIN_OMWSCRIPTS)
                && !is_archive_file(&entry.file)
                // Whatever a package claims, the official files never travel.
                && (official_name(&entry.file).is_some()
                    || !sent.contains(&entry.file.to_ascii_lowercase()))
        })
        .collect()
}

/// `file` as Morrowind spells it, when it is exactly one of the game's own.
fn official_name(file: &str) -> Option<&'static str> {
    OFFICIAL_GAME_FILES
        .iter()
        .copied()
        .find(|official| official.eq_ignore_ascii_case(file))
}

/// A name the host made up, fit to stand in a sentence of Lerevar's: quoted,
/// and with nothing in it that a plugin's name does without, such as the parts
/// of a web address or a character that turns the text around.
fn displayable(name: &str) -> String {
    let mut shown: String = name
        .chars()
        .map(|c| match c {
            c if c.is_alphanumeric() || " -_.,'()[]&+!#".contains(c) => c,
            _ => '?',
        })
        .take(MAX_NAME_LENGTH)
        .collect();
    if name.chars().count() > MAX_NAME_LENGTH {
        shown.push('…');
    }
    format!("\"{shown}\"")
}

fn describe(files: &[GameFileIssue], folder: Option<&str>) -> String {
    let with = |fault: GameFileFault| -> Vec<&str> {
        files
            .iter()
            .filter(|issue| issue.fault == fault)
            .map(|issue| issue.file.as_str())
            .collect()
    };
    let missing = with(GameFileFault::Missing);
    let wrong = with(GameFileFault::WrongEdition);
    let not_sent = with(GameFileFault::NotSent);

    let mut paragraphs = Vec::new();
    if !missing.is_empty() {
        paragraphs.push(match folder {
            None => format!(
                "This server needs your own copy of Morrowind, and Lerevar does not know where \
                 it is installed (it needs {}). Choose your copy of the game. If you do not have \
                 it, install it first: Lerevar never downloads Morrowind itself.",
                name_list(&missing)
            ),
            Some(folder) if missing.contains(&MORROWIND_ESM) => format!(
                "Lerevar cannot find your copy of Morrowind. It looked in {folder} for {}, which \
                 this server needs. If the game is installed somewhere else, choose that copy. If \
                 it is not installed, install it first: Lerevar never downloads Morrowind itself.",
                name_list(&missing)
            ),
            Some(folder) => format!(
                "This server needs {}, which your copy of Morrowind does not have. Lerevar looked \
                 in {folder} for {} and did not find {}. If you have another copy of the game that \
                 includes {}, choose that one. Otherwise install what is missing: the Game of the \
                 Year Edition sold on Steam and GOG has both expansions.",
                expansion_list(&missing),
                name_list(&missing),
                plural(&missing, "it", "them"),
                plural(&missing, "it", "them"),
            ),
        });
    }
    if !wrong.is_empty() {
        paragraphs.push(format!(
            "Your copy of Morrowind is not an edition this server accepts: {} in {} {} from the \
             server's. That happens when the game is in another language, or when a mod or a tool \
             has changed {}. If you have another copy of the game, choose that one. If a mod or a \
             tool made the change, reinstall Morrowind to undo it. If neither helps, send this \
             message to the server's owner.",
            name_list(&wrong),
            folder.unwrap_or_default(),
            plural(&wrong, "differs", "differ"),
            plural(&wrong, "the file", "the files"),
        ));
    }
    if !not_sent.is_empty() {
        let looked = folder.map_or_else(String::new, |folder| {
            format!(
                " Lerevar also looked in {folder} and did not find {} there.",
                plural(&not_sent, "the right one", "the right ones")
            )
        });
        paragraphs.push(format!(
            "This server needs {}, which {} not part of Morrowind, and does not send {} to its \
             players.{looked} Only the server's owner can fix this: send them this message.",
            name_list(&not_sent),
            plural(&not_sent, "is", "are"),
            plural(&not_sent, "it", "them"),
        ));
    }
    paragraphs.join("\n\n")
}

fn plural<'a>(names: &[&str], one: &'a str, many: &'a str) -> &'a str {
    if names.len() == 1 {
        one
    } else {
        many
    }
}

/// "a", "a and b", "a, b and c", and past [`MAX_NAMES_SHOWN`] a count.
fn name_list(names: &[&str]) -> String {
    let mut shown: Vec<String> = names
        .iter()
        .take(MAX_NAMES_SHOWN)
        .map(|name| name.to_string())
        .collect();
    if names.len() > MAX_NAMES_SHOWN {
        shown.push(format!("{} more", names.len() - MAX_NAMES_SHOWN));
    }
    match shown.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// "the Tribunal expansion", "the Tribunal and Bloodmoon expansions".
fn expansion_list(files: &[&str]) -> String {
    let names: Vec<&str> = files
        .iter()
        .map(|file| file.trim_end_matches(".esm"))
        .collect();
    format!(
        "the {} {}",
        name_list(&names),
        plural(files, "expansion", "expansions")
    )
}

/// One file's checksum, valid for as long as its size and time stay the same.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedChecksum {
    size: u64,
    modified_nanos: u64,
    crc32: String,
}

/// The checksums of files read at an earlier sync, by path.
///
/// Reading Morrowind.esm takes up to a second on a slow disk, and it all but
/// never changes. A remembered checksum may only let a player through: before
/// one is turned away the file is read again, because tools that edit plugins
/// often put the old modification time back.
struct ChecksumCache<'a> {
    path: Option<&'a Path>,
    entries: HashMap<String, CachedChecksum>,
    changed: bool,
}

impl<'a> ChecksumCache<'a> {
    fn load(path: Option<&'a Path>) -> Self {
        let entries = path
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|contents| serde_json::from_str(&contents).ok())
            .unwrap_or_default();
        Self {
            path,
            entries,
            changed: false,
        }
    }

    /// Whether the server would accept the file at `path`. No checksums means
    /// that it accepts any, as in TES3MP's own list.
    fn is_accepted(&mut self, path: &Path, checksums: &[String]) -> Result<bool, String> {
        if checksums.is_empty() {
            return Ok(true);
        }
        let accepts = |crc32: &str| {
            checksums
                .iter()
                .any(|checksum| checksum.eq_ignore_ascii_case(crc32))
        };

        let key = path.to_string_lossy().into_owned();
        let stamp = size_and_time(path);
        if let (Some((size, modified_nanos)), Some(cached)) = (stamp, self.entries.get(&key)) {
            if cached.size == size
                && cached.modified_nanos == modified_nanos
                && accepts(&cached.crc32)
            {
                return Ok(true);
            }
        }

        let crc32 = file_crc32_hex(path)?;
        let accepted = accepts(&crc32);
        if !accepted {
            log::warn!(
                "{key} has checksum {crc32}; the server accepts {}",
                checksums.join(", ")
            );
        }
        if let Some((size, modified_nanos)) = stamp {
            self.entries.insert(
                key,
                CachedChecksum {
                    size,
                    modified_nanos,
                    crc32,
                },
            );
            self.changed = true;
        }
        Ok(accepted)
    }

    /// Losing the cache costs a second at the next sync, so a failure to write
    /// it is no reason to stop this one.
    fn save(&self) {
        let (Some(path), true) = (self.path, self.changed) else {
            return;
        };
        let written = serde_json::to_string_pretty(&self.entries)
            .map_err(|e| e.to_string())
            .and_then(|json| {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(path, json).map_err(|e| e.to_string())
            });
        if let Err(error) = written {
            log::warn!("Could not write {}: {error}", path.display());
        }
    }
}

fn size_and_time(path: &Path) -> Option<(u64, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((metadata.len(), modified.as_nanos() as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A player's `Data Files` folder, and an instance's cache beside it.
    struct Player {
        root: PathBuf,
    }

    impl Player {
        fn new(tag: &str, files: &[(&str, &str)]) -> Self {
            let root = std::env::temp_dir()
                .join(format!("lerevar-game-files-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let player = Self { root };
            fs::create_dir_all(player.folder()).unwrap();
            for (name, contents) in files {
                fs::write(player.folder().join(name), contents).unwrap();
            }
            player
        }

        fn folder(&self) -> PathBuf {
            self.root.join("Data Files")
        }

        fn check(&self, manifest: &LerevarManifest) -> Option<GameFilesProblem> {
            check_game_files(manifest, Some(&self.folder()), None).unwrap()
        }

        fn check_remembering(&self, manifest: &LerevarManifest) -> Option<GameFilesProblem> {
            let cache = self.root.join("cache.json");
            check_game_files(manifest, Some(&self.folder()), Some(&cache)).unwrap()
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn crc(contents: &str) -> String {
        format!("0x{:08X}", crc32fast::hash(contents.as_bytes()))
    }

    /// What a host requires, as `(file, accepted checksums)`, and the paths of
    /// the files its one package brings.
    fn manifest(required: &[(&str, &[String])], sent: &[&str]) -> LerevarManifest {
        let required: Vec<_> = required
            .iter()
            .map(|(file, checksums)| serde_json::json!({"file": file, "checksums": checksums}))
            .collect();
        let files: Vec<_> = sent
            .iter()
            .map(|path| serde_json::json!({"path": path, "size": 1, "checksum": "x"}))
            .collect();
        serde_json::from_value(serde_json::json!({
            "version": 1,
            "instanceId": "host",
            "instanceName": "Host",
            "generatedAt": "now",
            "packages": [{
                "id": "mods",
                "name": "Mods",
                "kind": "mod",
                "relativeDir": "Mods",
                "priority": 10,
                "treeChecksum": "x",
                "totalSizeBytes": 1,
                "fileCount": files.len(),
                "files": files,
            }],
            "resolved": {"encoding": "win1252", "dataPaths": [], "content": []},
            "totalDownloadBytes": 1,
            "requiredDataFiles": required,
        }))
        .unwrap()
    }

    fn faults(problem: Option<GameFilesProblem>) -> Vec<(String, GameFileFault)> {
        problem
            .map(|problem| {
                problem
                    .files
                    .into_iter()
                    .map(|issue| (issue.file, issue.fault))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_player_with_the_accepted_files_has_no_problem() {
        let player = Player::new("ok", &[("morrowind.ESM", "english"), ("Tribunal.esm", "t")]);
        let host = manifest(
            &[
                (
                    "Morrowind.esm",
                    &[crc("russian"), crc("english").to_lowercase()],
                ),
                ("Tribunal.esm", &[crc("t")]),
            ],
            &[],
        );
        assert_eq!(player.check(&host), None);
    }

    #[test]
    fn a_missing_file_and_another_edition_are_told_apart() {
        let player = Player::new("faults", &[("Morrowind.esm", "german")]);
        let host = manifest(
            &[
                ("morrowind.esm", &[crc("english")]),
                ("Bloodmoon.esm", &[crc("b")]),
            ],
            &[],
        );

        let problem = player.check(&host).expect("neither file will do");
        assert_eq!(
            faults(Some(problem.clone())),
            vec![
                ("Morrowind.esm".to_string(), GameFileFault::WrongEdition),
                ("Bloodmoon.esm".to_string(), GameFileFault::Missing),
            ]
        );
        let folder = player.folder().display().to_string();
        assert_eq!(problem.folder.as_deref(), Some(folder.as_str()));
        for named in ["Morrowind.esm", "Bloodmoon.esm", folder.as_str()] {
            assert!(problem.message.contains(named), "{}", problem.message);
        }
    }

    #[test]
    fn a_player_without_a_folder_is_missing_everything() {
        let host = manifest(&[("Morrowind.esm", &[])], &[]);
        let problem = check_game_files(&host, None, None).unwrap();
        assert_eq!(
            faults(problem),
            vec![("Morrowind.esm".to_string(), GameFileFault::Missing)]
        );
    }

    /// TES3MP's own rule, and what a host sends when its server compares
    /// nothing.
    #[test]
    fn no_checksums_means_any_edition() {
        let player = Player::new("any", &[("Morrowind.esm", "anything")]);
        assert_eq!(
            player.check(&manifest(&[("Morrowind.esm", &[])], &[])),
            None
        );
    }

    /// Only what does not arrive by itself is the player's business. An archive
    /// is no plugin, whatever an old host lists.
    #[test]
    fn files_that_arrive_with_the_mods_or_the_runtime_are_not_asked_for() {
        let player = Player::new("sent", &[]);
        let host = manifest(
            &[
                ("builtin.omwscripts", &[]),
                ("Mod.esp", &[crc("mod")]),
                ("Mod.bsa", &[]),
            ],
            &["Sub/mod.ESP"],
        );
        assert_eq!(player.check(&host), None);
    }

    /// A host that lists an official file among its own is no reason to
    /// expect it: it never travels.
    #[test]
    fn a_package_that_claims_an_official_file_does_not_bring_it() {
        let player = Player::new("claims", &[]);
        let host = manifest(&[("Tribunal.esm", &[])], &["Tribunal.esm"]);
        assert_eq!(
            faults(player.check(&host)),
            vec![("Tribunal.esm".to_string(), GameFileFault::Missing)]
        );
    }

    #[test]
    fn a_plugin_nobody_sends_is_the_owners_to_fix_unless_the_player_has_it() {
        let player = Player::new("not-sent", &[("Local.esp", "local")]);
        let host = manifest(
            &[
                ("Local.esp", &[crc("local")]),
                ("Forgotten.esp", &[crc("forgotten")]),
            ],
            &[],
        );
        assert_eq!(
            faults(player.check(&host)),
            vec![("\"Forgotten.esp\"".to_string(), GameFileFault::NotSent)]
        );
    }

    /// The names stand in a message that speaks for Lerevar.
    #[test]
    fn a_hosts_name_cannot_pass_for_lerevars_own_words() {
        assert_eq!(
            displayable("Tamriel_Data (HD).esm"),
            "\"Tamriel_Data (HD).esm\""
        );
        assert_eq!(
            displayable("a patch\": get http://evil.example/fix\n\u{202e}"),
            "\"a patch?? get http???evil.example?fix??\""
        );
        let long = displayable(&"x".repeat(500));
        assert_eq!(long.chars().count(), MAX_NAME_LENGTH + 3);
    }

    /// A host that predates `requiredDataFiles` still names its plugins.
    #[test]
    fn an_older_hosts_plugin_order_is_checked_too() {
        let player = Player::new("older", &[("Morrowind.esm", "any")]);
        let mut host = manifest(&[], &["Mod.esp"]);
        host.resolved.content = ["Morrowind.esm", "Tribunal.esm", "Mod.esp"]
            .map(str::to_string)
            .to_vec();
        assert_eq!(
            faults(player.check(&host)),
            vec![("Tribunal.esm".to_string(), GameFileFault::Missing)]
        );
    }

    /// The host's names never leave the folder: a file elsewhere on the disk
    /// is not found, so the answer gives nothing away about it.
    #[test]
    fn a_name_that_is_a_path_reaches_nothing_outside_the_folder() {
        let player = Player::new("escape", &[]);
        fs::write(player.root.join("secret.esp"), "secret").unwrap();
        fs::create_dir(player.folder().join("Sub")).unwrap();
        fs::write(player.folder().join("Sub/inner.esp"), "inner").unwrap();
        let absolute = player.root.join("secret.esp").display().to_string();

        for name in ["../secret.esp", absolute.as_str(), "Sub/inner.esp"] {
            assert_eq!(
                faults(player.check(&manifest(&[(name, &[])], &[])))
                    .iter()
                    .map(|(_, fault)| *fault)
                    .collect::<Vec<_>>(),
                vec![GameFileFault::NotSent],
                "{name} must not be found"
            );
        }
    }

    /// Rewrites a file and puts its old modification time back, as plugin
    /// editors do.
    fn replace_keeping_time(path: &Path, contents: &str) {
        let modified = fs::metadata(path).unwrap().modified().unwrap();
        fs::write(path, contents).unwrap();
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
    }

    #[test]
    fn an_unchanged_file_is_not_read_again() {
        let player = Player::new("cache", &[("Morrowind.esm", "right")]);
        let esm = player.folder().join("Morrowind.esm");
        let host = manifest(&[("Morrowind.esm", &[crc("right")])], &[]);
        assert_eq!(player.check_remembering(&host), None);

        // Same size and time, other bytes: only reading the file would show it.
        replace_keeping_time(&esm, "wrong");
        assert_eq!(player.check_remembering(&host), None);

        fs::write(&esm, "changed").unwrap();
        assert_eq!(
            faults(player.check_remembering(&host)),
            vec![("Morrowind.esm".to_string(), GameFileFault::WrongEdition)]
        );
    }

    /// A player who put the right file back must not be held to the old one.
    #[test]
    fn a_file_is_read_again_before_it_is_turned_down() {
        let player = Player::new("reread", &[("Morrowind.esm", "wrong")]);
        let host = manifest(&[("Morrowind.esm", &[crc("right")])], &[]);
        assert!(player.check_remembering(&host).is_some());

        replace_keeping_time(&player.folder().join("Morrowind.esm"), "right");
        assert_eq!(player.check_remembering(&host), None);
    }

    #[test]
    fn the_players_present_folder_comes_before_the_recorded_one() {
        let data_dir =
            std::env::temp_dir().join(format!("lerevar-game-folder-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data_dir);
        assert_eq!(instance_game_folder(None, &data_dir), None);

        crate::instance_data::save_load_order(
            &data_dir,
            &crate::instance_data::LoadOrder {
                version: crate::instance_data::LOAD_ORDER_VERSION,
                base_game_data: Some("\"/old/Data Files\"".to_string()),
                content_order: None,
                entries: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(
            instance_game_folder(None, &data_dir),
            Some(PathBuf::from("/old/Data Files"))
        );
        assert_eq!(
            instance_game_folder(Some(Path::new("/new")), &data_dir),
            Some(PathBuf::from("/new"))
        );

        let _ = fs::remove_dir_all(&data_dir);
    }
}
