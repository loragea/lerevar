//! Finding the player's Morrowind `Data Files` directory without asking.
//!
//! Onboarding used to open a native file picker and hope the player knew
//! where their game lives. Most installs sit in one of a handful of places, so
//! Lerevar looks there first and asks only when nothing turns up — or when the
//! player says the found directory is the wrong one.
//!
//! A candidate is a directory *plus how it was found*, so the screen can say
//! where the suggestion came from. Only a directory that actually holds
//! [`MORROWIND_ESM`] is ever reported: a Steam library folder left behind by an
//! uninstall is not a Morrowind install.
//!
//! [`confirmed_candidates`] takes the list to check rather than building it,
//! which is what makes the search testable — [`find_morrowind_data_files`] is
//! the thin wrapper that feeds it this machine's real candidates.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::openmw_ini_importer::{
    parse_cfg_contents, resolve_global_openmw_cfg_path, unquote_data_path,
};

/// The file whose presence makes a directory a Morrowind `Data Files`.
pub const MORROWIND_ESM: &str = "Morrowind.esm";

/// Where a candidate directory came from, so the player can judge the
/// suggestion instead of being handed a bare path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum MorrowindCandidateSource {
    /// One of the libraries that Steam keeps games in.
    SteamLibrary,
    /// A GOG install at its default location.
    GogInstall,
    /// A `data=` line of the player's existing global `openmw.cfg`.
    OpenmwConfig,
    /// The install path Morrowind's own installer writes to the registry.
    WindowsRegistry,
}

/// A directory that holds `Morrowind.esm`, and how Lerevar found it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MorrowindCandidate {
    pub path: String,
    pub source: MorrowindCandidateSource,
}

/// Every `Data Files` directory this machine offers, best first.
///
/// The order is the order of [`default_candidate_paths`]: the packaged
/// installs first (they are where an unmodified copy of the game sits), then
/// whatever the player's own OpenMW configuration already points at, then the
/// Windows registry.
pub fn find_morrowind_data_files() -> Vec<MorrowindCandidate> {
    confirmed_candidates(default_candidate_paths())
}

/// The candidates worth checking on this machine, in preference order.
///
/// Split out from the check itself so the filtering can be tested against a
/// list a test controls.
pub fn default_candidate_paths() -> Vec<(PathBuf, MorrowindCandidateSource)> {
    let mut candidates = Vec::new();

    for path in packaged_install_paths() {
        candidates.push(path);
    }

    for path in global_openmw_data_paths() {
        candidates.push((path, MorrowindCandidateSource::OpenmwConfig));
    }

    #[cfg(windows)]
    if let Some(path) = registry_data_files_path() {
        candidates.push((path, MorrowindCandidateSource::WindowsRegistry));
    }

    candidates
}

/// Keeps the candidates that really are a Morrowind installation, in the order
/// given. A directory named twice — the same install found two ways — is
/// reported once, under the first source that named it.
pub fn confirmed_candidates<I>(candidates: I) -> Vec<MorrowindCandidate>
where
    I: IntoIterator<Item = (PathBuf, MorrowindCandidateSource)>,
{
    let mut found: Vec<MorrowindCandidate> = Vec::new();

    for (path, source) in candidates {
        if !is_morrowind_data_files(&path) {
            continue;
        }
        let path = path.to_string_lossy().into_owned();
        if found.iter().any(|candidate| candidate.path == path) {
            continue;
        }
        found.push(MorrowindCandidate { path, source });
    }

    found
}

/// True when `path` holds `Morrowind.esm` — the one test that separates a
/// Morrowind installation from any other directory.
pub fn is_morrowind_data_files(path: &Path) -> bool {
    find_file_ignoring_case(path, MORROWIND_ESM).is_some()
}

/// The file directly inside `dir` whose name is `name`, ignoring ASCII case:
/// a Linux install may hold `morrowind.esm`, which OpenMW loads all the same.
///
/// `name` is only ever compared with the names the directory lists, never
/// made part of a path. One with a separator or `..` in it therefore finds
/// nothing, which makes this safe for a name that a host sent.
pub fn find_file_ignoring_case(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|found| found.eq_ignore_ascii_case(name))
        })
        .map(|entry| entry.path())
        .find(|path| path.is_file())
}

/// The folders the `data=` entries of an OpenMW cfg name, in file order.
pub fn data_paths_in_openmw_cfg(contents: &str) -> Vec<PathBuf> {
    let cfg = parse_cfg_contents(contents);
    let Some(values) = cfg.get("data") else {
        return Vec::new();
    };

    values
        .iter()
        .map(|value| unquote_data_path(value))
        .collect()
}

/// The `data=` directories of the player's own global `openmw.cfg`, if they
/// have one. An unreadable or absent file simply contributes nothing.
fn global_openmw_data_paths() -> Vec<PathBuf> {
    let Some(path) = resolve_global_openmw_cfg_path() else {
        return Vec::new();
    };
    let Ok(contents) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    data_paths_in_openmw_cfg(&contents)
}

/// Where the two ways the game is sold put it: Steam in any of its libraries,
/// GOG at its default location.
#[cfg(windows)]
fn packaged_install_paths() -> Vec<(PathBuf, MorrowindCandidateSource)> {
    installs_of(
        &[PathBuf::from(r"C:\Program Files (x86)\Steam")],
        PathBuf::from(r"C:\GOG Games\Morrowind\Data Files"),
    )
}

#[cfg(not(windows))]
fn packaged_install_paths() -> Vec<(PathBuf, MorrowindCandidateSource)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    installs_of(
        &steam_folders(&home),
        home.join("GOG Games/Morrowind/Data Files"),
    )
}

fn installs_of(steam: &[PathBuf], gog: PathBuf) -> Vec<(PathBuf, MorrowindCandidateSource)> {
    steam
        .iter()
        .flat_map(|folder| steam_data_files(folder))
        .map(|path| (path, MorrowindCandidateSource::SteamLibrary))
        .chain([(gog, MorrowindCandidateSource::GogInstall)])
        .collect()
}

/// Where Steam itself lies on Linux: as a package of the distribution, and as a
/// Flatpak.
#[cfg(not(windows))]
fn steam_folders(home: &Path) -> Vec<PathBuf> {
    [
        ".steam/steam",
        ".local/share/Steam",
        ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    ]
    .iter()
    .map(|folder| home.join(folder))
    .collect()
}

/// Where Morrowind would be in each library of the Steam at `steam`: first the
/// one inside `steam`, then those on other drives, which Steam lists in
/// `libraryfolders.vdf`.
fn steam_data_files(steam: &Path) -> Vec<PathBuf> {
    let list = steam.join("steamapps").join("libraryfolders.vdf");
    let listed = read_library_list(&list)
        .map(|contents| libraries_in_vdf(&contents))
        .unwrap_or_default();

    let mut found = Vec::new();
    for library in std::iter::once(steam.to_path_buf()).chain(listed) {
        let data_files = library
            .join("steamapps")
            .join("common")
            .join("Morrowind")
            .join("Data Files");
        // A path that is not absolute would be looked up wherever Lerevar was
        // started.
        if library.is_absolute() && !found.contains(&data_files) {
            found.push(data_files);
        }
    }
    found
}

/// Steam's list also names every installed game, which is some tens of
/// kilobytes for a large collection.
const LONGEST_LIBRARY_LIST: u64 = 1024 * 1024;

/// More libraries than anybody has drives.
const MOST_LIBRARIES: usize = 64;

/// The start of the list, or `None` when there is no such file.
fn read_library_list(path: &Path) -> Option<String> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut contents = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(LONGEST_LIBRARY_LIST)
        .read_to_end(&mut contents)
        .ok()?;
    Some(String::from_utf8_lossy(&contents).into_owned())
}

/// The folders that a `libraryfolders.vdf` names, in file order.
///
/// Each library is a block with its folder behind `"path"`. Steam before 2021
/// wrote the folder behind the library's number instead, directly in the
/// outermost block; further in, a number is that of a game.
fn libraries_in_vdf(contents: &str) -> Vec<PathBuf> {
    let mut libraries = Vec::new();
    let mut depth = 0usize;
    let mut key: Option<String> = None;
    let mut rest = contents.chars();

    while let Some(c) = rest.next() {
        match c {
            '{' => {
                depth += 1;
                key = None;
            }
            '}' => {
                depth = depth.saturating_sub(1);
                key = None;
            }
            '"' => {
                let Some(text) = quoted_text(&mut rest) else {
                    break;
                };
                let Some(name) = key.take() else {
                    key = Some(text);
                    continue;
                };
                let numbered = depth == 1 && name.parse::<u32>().is_ok();
                if numbered || name.eq_ignore_ascii_case("path") {
                    libraries.push(PathBuf::from(text));
                    if libraries.len() == MOST_LIBRARIES {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    libraries
}

/// What stands before the closing quote, with `\\` and `\"` read as one
/// character. `None` when the text ends before that.
fn quoted_text(rest: &mut std::str::Chars) -> Option<String> {
    let mut text = String::new();
    loop {
        match rest.next()? {
            '"' => return Some(text),
            '\\' => text.push(rest.next()?),
            c => text.push(c),
        }
    }
}

/// The install path Morrowind's installer records, plus `Data Files`.
///
/// Read through `reg.exe` rather than a registry crate: the only registry
/// binding in the lock file (`winreg`) is a *build* dependency of
/// `tauri-build`, so binding to it here would add a shipped dependency for one
/// string. `reg.exe` ships with Windows and prints
/// `    Installed Path    REG_SZ    C:\...`, whose value is everything after
/// the type column.
#[cfg(windows)]
fn registry_data_files_path() -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    /// Same flag `process_manager::spawn` uses: no console window flashes up.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let output = Command::new("reg.exe")
        .args([
            "query",
            r"HKLM\SOFTWARE\WOW6432Node\Bethesda Softworks\Morrowind",
            "/v",
            "Installed Path",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let install_path = registry_query_value(&stdout, "Installed Path")?;
    Some(PathBuf::from(install_path).join("Data Files"))
}

/// The value of `name` in `reg.exe query` output: the line naming it holds the
/// value name, its type, and then the value, separated by runs of whitespace.
/// A value containing spaces survives because only the first two columns are
/// split off.
#[cfg(windows)]
fn registry_query_value(output: &str, name: &str) -> Option<String> {
    for line in output.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix(name) else {
            continue;
        };
        let rest = rest.trim_start();
        // The type column ("REG_SZ", "REG_EXPAND_SZ", ...) and then the value.
        let (_, value) = rest.split_once(char::is_whitespace)?;
        let value = value.trim();
        if value.is_empty() {
            return None;
        }
        return Some(value.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(label: &str) -> Scratch {
        let dir =
            std::env::temp_dir().join(format!("lerevar-morrowind-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    /// A directory that looks like a real `Data Files`.
    fn install(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MORROWIND_ESM), b"esm").unwrap();
        dir
    }

    #[test]
    fn a_directory_holding_the_esm_is_a_candidate() {
        let scratch = scratch("found");
        let steam = install(&scratch.0, "steam");

        let found = confirmed_candidates(vec![(
            steam.clone(),
            MorrowindCandidateSource::SteamLibrary,
        )]);

        assert_eq!(
            found,
            vec![MorrowindCandidate {
                path: steam.to_string_lossy().into_owned(),
                source: MorrowindCandidateSource::SteamLibrary,
            }]
        );
    }

    #[test]
    fn the_esm_is_found_whatever_its_letter_case() {
        let scratch = scratch("case");
        std::fs::write(scratch.0.join("morrowind.ESM"), b"esm").unwrap();

        assert!(is_morrowind_data_files(&scratch.0));
    }

    #[test]
    fn a_name_that_is_a_path_finds_nothing() {
        let scratch = scratch("traversal");
        let data_files = install(&scratch.0, "Data Files");
        std::fs::create_dir_all(data_files.join("sub")).unwrap();
        std::fs::write(data_files.join("sub/nested.esm"), b"esm").unwrap();
        std::fs::write(scratch.0.join("outside.esm"), b"esm").unwrap();
        let absolute = scratch.0.join("outside.esm");

        for name in [
            "../outside.esm",
            "sub/nested.esm",
            "./Morrowind.esm",
            absolute.to_str().unwrap(),
        ] {
            assert_eq!(find_file_ignoring_case(&data_files, name), None, "{name}");
        }
    }

    #[test]
    fn a_directory_without_the_esm_is_not_a_candidate() {
        let scratch = scratch("not-found");
        let empty = scratch.0.join("leftover");
        std::fs::create_dir_all(&empty).unwrap();
        let missing = scratch.0.join("never-existed");

        let found = confirmed_candidates(vec![
            (empty, MorrowindCandidateSource::SteamLibrary),
            (missing, MorrowindCandidateSource::GogInstall),
        ]);

        assert!(found.is_empty(), "found {found:?}");
    }

    #[test]
    fn candidates_keep_their_order_and_a_repeat_keeps_its_first_source() {
        let scratch = scratch("order");
        let steam = install(&scratch.0, "steam");
        let gog = install(&scratch.0, "gog");

        let found = confirmed_candidates(vec![
            (steam.clone(), MorrowindCandidateSource::SteamLibrary),
            (gog.clone(), MorrowindCandidateSource::GogInstall),
            // The same install, reached a second way.
            (steam.clone(), MorrowindCandidateSource::OpenmwConfig),
        ]);

        assert_eq!(
            found,
            vec![
                MorrowindCandidate {
                    path: steam.to_string_lossy().into_owned(),
                    source: MorrowindCandidateSource::SteamLibrary,
                },
                MorrowindCandidate {
                    path: gog.to_string_lossy().into_owned(),
                    source: MorrowindCandidateSource::GogInstall,
                },
            ]
        );
    }

    #[test]
    fn steams_list_names_the_libraries_and_not_the_games() {
        let vdf = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"label"		""
		"apps"
		{
			"22320"		"1100000000"
		}
	}
	"1"
	{
		"path"		"D:\\Steam \"Games\""
	}
}
"#;

        assert_eq!(
            libraries_in_vdf(vdf),
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r#"D:\Steam "Games""#),
            ]
        );
    }

    #[test]
    fn the_list_of_an_old_steam_is_read_too() {
        let vdf = "\"LibraryFolders\"\n{\n\t\"TimeNextStatsReport\"\t\"1\"\n\
                   \t\"ContentStatsID\"\t\"-2\"\n\t\"1\"\t\"/mnt/games\"\n}\n";

        assert_eq!(libraries_in_vdf(vdf), vec![PathBuf::from("/mnt/games")]);
    }

    #[test]
    fn a_list_that_is_cut_off_or_endless_does_no_harm() {
        assert!(libraries_in_vdf("\"libraryfolders\" { \"0\" { \"path\" \"/mnt").is_empty());
        assert!(libraries_in_vdf("}}}} \"path").is_empty());

        let endless = "\"path\" \"/mnt/games\"\n".repeat(MOST_LIBRARIES * 2);
        assert_eq!(libraries_in_vdf(&endless).len(), MOST_LIBRARIES);
    }

    #[test]
    fn only_the_start_of_an_oversized_list_is_read() {
        let scratch = scratch("oversized");
        let list = scratch.0.join("libraryfolders.vdf");
        std::fs::write(&list, vec![b' '; LONGEST_LIBRARY_LIST as usize + 10]).unwrap();

        assert_eq!(
            read_library_list(&list).unwrap().len() as u64,
            LONGEST_LIBRARY_LIST
        );
        assert_eq!(read_library_list(&scratch.0), None);
    }

    /// The game is found on the second drive, and a library without the game's
    /// files, one that is gone and one with no full path do not count.
    #[test]
    fn a_game_in_another_steam_library_is_found() {
        let scratch = scratch("steam-libraries");
        let steam = scratch.0.join("steam");
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        let drive = scratch.0.join("drive");
        let game = install(&drive, "steamapps/common/Morrowind/Data Files");
        let left_behind = scratch.0.join("left-behind");
        std::fs::create_dir_all(left_behind.join("steamapps/common/Morrowind/Data Files")).unwrap();

        let list: String = [
            &steam,
            &left_behind,
            &scratch.0.join("gone"),
            Path::new("drive"),
            &drive,
        ]
        .iter()
        .enumerate()
        .map(|(number, library)| {
            let path = library.to_string_lossy().replace('\\', r"\\");
            format!("\"{number}\" {{ \"path\" \"{path}\" }}\n")
        })
        .collect();
        std::fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!("\"libraryfolders\" {{ {list} }}"),
        )
        .unwrap();

        let candidates = steam_data_files(&steam);
        assert_eq!(candidates.len(), 4, "{candidates:?}");
        let found = confirmed_candidates(installs_of(&[steam], scratch.0.join("gog")));

        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            Path::new(&found[0].path).canonicalize().unwrap(),
            game.canonicalize().unwrap()
        );
        assert_eq!(found[0].source, MorrowindCandidateSource::SteamLibrary);
    }

    #[cfg(not(windows))]
    #[test]
    fn a_steam_from_flatpak_is_looked_at() {
        let scratch = scratch("flatpak");
        let game = install(
            &scratch.0,
            ".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Morrowind/Data Files",
        );

        let found = confirmed_candidates(installs_of(
            &steam_folders(&scratch.0),
            scratch.0.join("gog"),
        ));

        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].path, game.to_string_lossy());
    }

    #[test]
    fn data_lines_are_read_in_file_order_and_unquoted() {
        let cfg = concat!(
            "encoding=win1252\n",
            "data=/home/player/Morrowind/Data Files\n",
            "data=\"/home/player/Games/My Morrowind/Data Files\"\n",
            "content=Morrowind.esm\n",
        );

        assert_eq!(
            data_paths_in_openmw_cfg(cfg),
            vec![
                PathBuf::from("/home/player/Morrowind/Data Files"),
                PathBuf::from("/home/player/Games/My Morrowind/Data Files"),
            ]
        );
    }

    #[test]
    fn a_cfg_without_data_lines_yields_nothing() {
        assert!(data_paths_in_openmw_cfg("encoding=win1252\n").is_empty());
    }

    /// The cfg is the third source, so a Steam install still wins — but a game
    /// only the cfg knows about is found.
    #[test]
    fn a_data_line_can_be_the_only_candidate() {
        let scratch = scratch("cfg-only");
        let elsewhere = install(&scratch.0, "Games/My Morrowind/Data Files");
        let cfg = format!("data=\"{}\"\n", elsewhere.display());

        let candidates: Vec<_> = data_paths_in_openmw_cfg(&cfg)
            .into_iter()
            .map(|path| (path, MorrowindCandidateSource::OpenmwConfig))
            .collect();

        assert_eq!(
            confirmed_candidates(candidates),
            vec![MorrowindCandidate {
                path: elsewhere.to_string_lossy().into_owned(),
                source: MorrowindCandidateSource::OpenmwConfig,
            }]
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_registry_value_with_spaces_survives_the_parse() {
        let output = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Bethesda Softworks\\Morrowind\r\n    Installed Path    REG_SZ    C:\\Program Files (x86)\\Bethesda Softworks\\Morrowind\r\n";

        assert_eq!(
            registry_query_value(output, "Installed Path").as_deref(),
            Some(r"C:\Program Files (x86)\Bethesda Softworks\Morrowind")
        );
        assert_eq!(registry_query_value(output, "Nothing Here"), None);
    }
}
