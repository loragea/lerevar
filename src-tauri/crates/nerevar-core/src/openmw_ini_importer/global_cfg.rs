use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::importer::{
    append_present_base_archives, apply_morrowind_ini_import, build_default_morrowind_ini,
    cfg_to_string, first_data_path, load_cfg_file, parse_cfg_contents, quote_data_path,
    resolve_morrowind_ini, unquote_data_path, ImportOptions, IniEncoding, MultiStrMap,
};
use super::settings_merge::{merge_settings_overlay, merge_user_session_changes};

pub const OPENMW_CFG: &str = "openmw.cfg";
pub const OPENMW_BACKUP_CFG: &str = "openmw.backup.cfg";
pub const OPENMW_NEREVAR_CFG: &str = "openmw.nerevar.cfg";
pub const OPENMW_SETTINGS: &str = "settings.cfg";
pub const OPENMW_SETTINGS_BACKUP: &str = "settings.backup.cfg";
/// Holds a [`SessionRecord`] while the player's files are swapped, and is empty otherwise.
/// Whoever swapped them keeps it locked, so a record that is not locked is one whose
/// Nerevar died.
pub const OPENMW_SESSION: &str = "openmw.nerevar-session.json";

/// First line of the `openmw.cfg` Nerevar puts in place while TES3MP runs.
const COMPOSED_CFG_HEADER: &str =
    "# Nerevar active OpenMW config (managed during TES3MP launch)";

#[derive(Debug, Clone)]
pub struct OpenMwGlobalPaths {
    pub dir: PathBuf,
    pub active: PathBuf,
    pub backup: PathBuf,
    pub nerevar: PathBuf,
    pub settings_active: PathBuf,
    pub settings_backup: PathBuf,
    pub session: PathBuf,
}

impl OpenMwGlobalPaths {
    fn in_dir(dir: PathBuf) -> Self {
        Self {
            active: dir.join(OPENMW_CFG),
            backup: dir.join(OPENMW_BACKUP_CFG),
            nerevar: dir.join(OPENMW_NEREVAR_CFG),
            settings_active: dir.join(OPENMW_SETTINGS),
            settings_backup: dir.join(OPENMW_SETTINGS_BACKUP),
            session: dir.join(OPENMW_SESSION),
            dir,
        }
    }
}

pub struct GlobalOpenMwLaunchSession {
    paths: OpenMwGlobalPaths,
    record: SessionRecord,
    /// The open, locked [`OPENMW_SESSION`].
    file: File,
}

/// What a launch changed, and so what has to be put back. `None` for a file that is not
/// changed.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionRecord {
    openmw: Option<OpenMwRestoreStrategy>,
    settings: Option<OpenMwRestoreStrategy>,
    settings_overlay: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum OpenMwRestoreStrategy {
    /// Restore `openmw.cfg` from `openmw.backup.cfg`.
    FromBackup,
    /// No pre-launch config or backup existed; remove the composed `openmw.cfg` we wrote.
    RemoveActive,
}

/// Resolve the directory where OpenMW/TES3MP reads its per-user configuration,
/// matching OpenMW's platform-specific defaults.
#[cfg(windows)]
fn resolve_openmw_global_dir() -> Result<PathBuf, String> {
    let documents_dir =
        dirs::document_dir().ok_or_else(|| "Failed to resolve documents directory".to_string())?;
    Ok(documents_dir.join("My Games/OpenMW"))
}

#[cfg(target_os = "macos")]
fn resolve_openmw_global_dir() -> Result<PathBuf, String> {
    let home_dir =
        dirs::home_dir().ok_or_else(|| "Failed to resolve home directory".to_string())?;
    Ok(home_dir.join("Library/Preferences/openmw"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn resolve_openmw_global_dir() -> Result<PathBuf, String> {
    let config_dir =
        dirs::config_dir().ok_or_else(|| "Failed to resolve config directory".to_string())?;
    Ok(config_dir.join("openmw"))
}

pub fn resolve_openmw_global_paths() -> Result<OpenMwGlobalPaths, String> {
    resolve_openmw_global_dir().map(OpenMwGlobalPaths::in_dir)
}

pub fn resolve_global_openmw_cfg_path() -> Option<PathBuf> {
    resolve_openmw_global_paths()
        .ok()
        .map(|paths| paths.active)
}

pub fn validate_nerevar_openmw_scaffold() -> Result<bool, String> {
    let paths = resolve_openmw_global_paths()?;
    if !paths.nerevar.is_file() {
        return Ok(false);
    }
    let contents = fs::read_to_string(&paths.nerevar)
        .map_err(|e| format!("Failed to read {}: {e}", paths.nerevar.display()))?;
    Ok(contents.contains("data="))
}

pub fn setup_nerevar_openmw_scaffold(morrowind_data_files: &Path) -> Result<(), String> {
    setup_scaffold_at(&resolve_openmw_global_paths()?, morrowind_data_files)
}

fn setup_scaffold_at(
    paths: &OpenMwGlobalPaths,
    morrowind_data_files: &Path,
) -> Result<(), String> {
    fs::create_dir_all(&paths.dir)
        .map_err(|e| format!("Failed to create {}: {e}", paths.dir.display()))?;

    if !crate::morrowind_locate::is_morrowind_data_files(morrowind_data_files) {
        return Err(format!(
            "Morrowind.esm not found in {}",
            morrowind_data_files.display()
        ));
    }

    // While TES3MP runs, the active file is Nerevar's own and the backup holds
    // the player's: copying one over the other would lose theirs for good.
    if paths.active.is_file() && !is_composed_cfg(&paths.active) {
        fs::copy(&paths.active, &paths.backup).map_err(|e| {
            format!(
                "Failed to back up {} to {}: {e}",
                paths.active.display(),
                paths.backup.display()
            )
        })?;
    }

    let ini = match resolve_morrowind_ini(morrowind_data_files) {
        Some(morrowind_ini) => super::importer::load_ini_file(&morrowind_ini, IniEncoding::Win1252)?,
        None => build_default_morrowind_ini(morrowind_data_files),
    };

    let mut seed = MultiStrMap::new();
    seed.insert("encoding".to_string(), vec!["win1252".to_string()]);
    seed.insert(
        "data".to_string(),
        vec![quote_data_path(morrowind_data_files)],
    );

    apply_morrowind_ini_import(
        &ini,
        &paths.nerevar,
        seed,
        ImportOptions {
            encoding: IniEncoding::Win1252,
            import_game_files: false,
            import_archives: true,
        },
        morrowind_data_files,
    )
}

/// Whether `path` is the config Nerevar composes for a running client, rather
/// than one of the player's own.
fn is_composed_cfg(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|contents| contents.starts_with(COMPOSED_CFG_HEADER))
}

/// Puts the instance's config in place of the player's, until
/// [`restore_global_openmw_launch`] puts theirs back.
pub fn begin_global_openmw_launch(
    launch_cfg_path: &Path,
    launch_settings_path: Option<&Path>,
) -> Result<GlobalOpenMwLaunchSession, String> {
    begin_launch_at(
        resolve_openmw_global_paths()?,
        launch_cfg_path,
        launch_settings_path,
    )
}

fn begin_launch_at(
    paths: OpenMwGlobalPaths,
    launch_cfg_path: &Path,
    launch_settings_path: Option<&Path>,
) -> Result<GlobalOpenMwLaunchSession, String> {
    if !paths.nerevar.is_file() {
        return Err(
            "Nerevar OpenMW scaffold is missing (openmw.nerevar.cfg). Complete onboarding first."
                .to_string(),
        );
    }
    if !launch_cfg_path.is_file() {
        return Err(format!(
            "Instance launch config not found at {}",
            launch_cfg_path.display()
        ));
    }

    let mut file = open_session_file(&paths)?
        .ok_or("TES3MP is already running from Nerevar. Close it before launching again.")?;
    // Before the backups below, which would otherwise be made of that session's files and
    // replace the only copy of the player's own.
    finish_interrupted_session(&paths, &mut file)?;

    let composed = compose_active_openmw_cfg(&read(&paths.nerevar)?, &read(launch_cfg_path)?);
    let settings_overlay = launch_settings_path
        .filter(|path| path.is_file())
        .map(read)
        .transpose()?;

    let record = SessionRecord {
        openmw: Some(back_up(&paths.active, &paths.backup)?),
        settings: match &settings_overlay {
            Some(_) => Some(back_up(&paths.settings_active, &paths.settings_backup)?),
            None => None,
        },
        settings_overlay,
    };
    write_record(&mut file, Some(&record))?;

    let session = GlobalOpenMwLaunchSession {
        paths,
        record,
        file,
    };
    if let Err(error) = swap_in(&session, &composed) {
        restore_global_openmw_launch(session, true)?;
        return Err(error);
    }
    Ok(session)
}

fn swap_in(session: &GlobalOpenMwLaunchSession, composed: &str) -> Result<(), String> {
    let paths = &session.paths;
    write(&paths.active, composed)?;
    if let Some(overlay) = &session.record.settings_overlay {
        let base = if paths.settings_active.is_file() {
            read(&paths.settings_active)?
        } else {
            String::new()
        };
        write(&paths.settings_active, &merge_settings_overlay(&base, overlay))?;
    }
    Ok(())
}

/// Puts the player's own files back at the end of a session.
///
/// The game writes `settings.cfg` once more when it quits. While it still runs
/// (`game_is_gone` false, when Nerevar itself has to go first) that file therefore stays on
/// record, for the next start of Nerevar to put back.
pub fn restore_global_openmw_launch(
    mut session: GlobalOpenMwLaunchSession,
    game_is_gone: bool,
) -> Result<(), String> {
    put_back(&session.paths, &session.record)?;
    session.record.openmw = None;
    let pending = !game_is_gone && session.record.settings.is_some();
    write_record(&mut session.file, pending.then_some(&session.record))
}

/// Puts back what a session left swapped because its Nerevar died before the end: killed,
/// crashed, or the computer went down. Does nothing while a session is running.
pub fn restore_interrupted_openmw_launch() -> Result<(), String> {
    restore_interrupted_launch_at(&resolve_openmw_global_paths()?)
}

fn restore_interrupted_launch_at(paths: &OpenMwGlobalPaths) -> Result<(), String> {
    if !paths.session.is_file() && !is_composed_cfg(&paths.active) {
        return Ok(());
    }
    match open_session_file(paths)? {
        Some(mut file) => finish_interrupted_session(paths, &mut file),
        None => Ok(()),
    }
}

fn finish_interrupted_session(paths: &OpenMwGlobalPaths, file: &mut File) -> Result<(), String> {
    let mut contents = String::new();
    file.read_to_string(&mut contents)
        .map_err(|e| format!("Failed to read {}: {e}", paths.session.display()))?;
    let record = match serde_json::from_str::<SessionRecord>(&contents) {
        Ok(record) => record,
        // Left by a version of Nerevar that kept no record.
        Err(_) if is_composed_cfg(&paths.active) => SessionRecord {
            openmw: Some(OpenMwRestoreStrategy::FromBackup),
            settings: None,
            settings_overlay: None,
        },
        Err(_) => return Ok(()),
    };
    log::warn!(
        "The last TES3MP session was cut short; putting the player's own files back in {}",
        paths.dir.display()
    );
    put_back(paths, &record)?;
    write_record(file, None)
}

/// The session file, locked; `None` when a running session holds it.
fn open_session_file(paths: &OpenMwGlobalPaths) -> Result<Option<File>, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&paths.session)
        .map_err(|e| format!("Failed to open {}: {e}", paths.session.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        // Some network file systems have no locks. The record still works without.
        Err(TryLockError::Error(e)) => {
            log::warn!("Could not lock {}: {e}", paths.session.display());
            Ok(Some(file))
        }
    }
}

/// Emptied and not deleted at the end of a session: a file deleted under another Nerevar
/// that has just opened it would leave the two holding different locks.
fn write_record(file: &mut File, record: Option<&SessionRecord>) -> Result<(), String> {
    let contents = match record {
        Some(record) => serde_json::to_string(record).map_err(|e| e.to_string())?,
        None => String::new(),
    };
    file.set_len(0)
        .and_then(|()| file.seek(SeekFrom::Start(0)))
        .and_then(|_| file.write_all(contents.as_bytes()))
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("Failed to write {OPENMW_SESSION}: {e}"))
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("Failed to read {}: {e}", path.display()))
}

fn write(path: &Path, contents: &str) -> Result<(), String> {
    fs::write(path, contents).map_err(|e| format!("Failed to write {}: {e}", path.display()))
}

/// Copies the player's file aside, if they have one, and says how to put it back.
fn back_up(active: &Path, backup: &Path) -> Result<OpenMwRestoreStrategy, String> {
    let restore = resolve_restore_strategy(active.is_file(), backup.is_file());
    if active.is_file() {
        fs::copy(active, backup).map_err(|e| {
            format!(
                "Failed to back up {} to {}: {e}",
                active.display(),
                backup.display()
            )
        })?;
    }
    Ok(restore)
}

fn put_back(paths: &OpenMwGlobalPaths, record: &SessionRecord) -> Result<(), String> {
    if let Some(strategy) = record.openmw {
        apply_openmw_restore(paths, strategy)?;
    }
    if let Some(strategy) = record.settings {
        apply_settings_restore(paths, strategy, record.settings_overlay.as_deref())?;
    }
    Ok(())
}

fn resolve_restore_strategy(had_active_cfg: bool, had_backup: bool) -> OpenMwRestoreStrategy {
    if had_active_cfg || had_backup {
        OpenMwRestoreStrategy::FromBackup
    } else {
        OpenMwRestoreStrategy::RemoveActive
    }
}

fn apply_openmw_restore(
    paths: &OpenMwGlobalPaths,
    strategy: OpenMwRestoreStrategy,
) -> Result<(), String> {
    match strategy {
        OpenMwRestoreStrategy::FromBackup => {
            if paths.backup.is_file() {
                fs::copy(&paths.backup, &paths.active).map_err(|e| {
                    format!(
                        "Failed to restore {} from {}: {e}",
                        paths.active.display(),
                        paths.backup.display()
                    )
                })?;
                return Ok(());
            }

            if paths.active.is_file() {
                fs::remove_file(&paths.active).map_err(|e| {
                    format!(
                        "Failed to remove swapped OpenMW config at {}: {e}",
                        paths.active.display()
                    )
                })?;
            }
        }
        OpenMwRestoreStrategy::RemoveActive => {
            if paths.active.is_file() {
                fs::remove_file(&paths.active).map_err(|e| {
                    format!(
                        "Failed to remove swapped OpenMW config at {}: {e}",
                        paths.active.display()
                    )
                })?;
            }
        }
    }

    Ok(())
}

fn apply_settings_restore(
    paths: &OpenMwGlobalPaths,
    strategy: OpenMwRestoreStrategy,
    overlay: Option<&str>,
) -> Result<(), String> {
    match strategy {
        OpenMwRestoreStrategy::FromBackup => {
            if paths.settings_backup.is_file() {
                let backup = fs::read_to_string(&paths.settings_backup).map_err(|e| {
                    format!(
                        "Failed to read {}: {e}",
                        paths.settings_backup.display()
                    )
                })?;
                let restored = if let (Some(overlay_contents), true) =
                    (overlay, paths.settings_active.is_file())
                {
                    let active = fs::read_to_string(&paths.settings_active).map_err(|e| {
                        format!(
                            "Failed to read {}: {e}",
                            paths.settings_active.display()
                        )
                    })?;
                    merge_user_session_changes(
                        &backup,
                        &active,
                        overlay_contents,
                    )
                } else {
                    backup
                };
                fs::write(&paths.settings_active, restored).map_err(|e| {
                    format!(
                        "Failed to restore {} from {}: {e}",
                        paths.settings_active.display(),
                        paths.settings_backup.display()
                    )
                })?;
                return Ok(());
            }

            if paths.settings_active.is_file() {
                fs::remove_file(&paths.settings_active).map_err(|e| {
                    format!(
                        "Failed to remove swapped OpenMW settings at {}: {e}",
                        paths.settings_active.display()
                    )
                })?;
            }
        }
        OpenMwRestoreStrategy::RemoveActive => {
            if paths.settings_active.is_file() {
                fs::remove_file(&paths.settings_active).map_err(|e| {
                    format!(
                        "Failed to remove swapped OpenMW settings at {}: {e}",
                        paths.settings_active.display()
                    )
                })?;
            }
        }
    }

    Ok(())
}

pub fn read_nerevar_base_data_path() -> Option<String> {
    let paths = resolve_openmw_global_paths().ok()?;
    if !paths.nerevar.is_file() {
        return None;
    }
    let cfg = load_cfg_file(&paths.nerevar).ok()?;
    first_data_path(&cfg).map(|path| path.to_string_lossy().into_owned())
}

pub fn read_first_global_data_path() -> Option<String> {
    read_nerevar_base_data_path().or_else(|| {
        let path = resolve_global_openmw_cfg_path()?;
        if !path.exists() {
            return None;
        }
        let cfg = load_cfg_file(&path).ok()?;
        first_data_path(&cfg).map(|path| path.to_string_lossy().into_owned())
    })
}

fn compose_active_openmw_cfg(nerevar_base: &str, launch_overlay: &str) -> String {
    let mut base = parse_cfg_contents(nerevar_base);
    let launch = parse_cfg_contents(launch_overlay);
    // Before the merge, so the base game's archives are registered ahead of
    // the launch overlay's package archives: OpenMW lets a later archive
    // override an earlier one, and a mod's archive must win over vanilla.
    let data_dir = first_data_path(&base).or_else(|| first_data_path(&launch));
    if let Some(data_dir) = data_dir {
        ensure_base_game_archives(&mut base, &data_dir);
    }
    let merged = merge_launch_overlay(base, launch);

    let mut out = format!("{COMPOSED_CFG_HEADER}\n");
    out.push_str(&cfg_to_string(&merged));
    out
}

/// Repair configs imported before the base-archive rule existed: register any
/// of the three base-game archives that sit in `data_dir` (the first `data=`
/// directory) but are missing from `fallback-archive`. Never reorders or
/// removes entries.
fn ensure_base_game_archives(cfg: &mut MultiStrMap, data_dir: &Path) {
    let mut archives = cfg.get("fallback-archive").cloned().unwrap_or_default();
    let before = archives.len();
    append_present_base_archives(&mut archives, data_dir);
    if archives.len() != before {
        cfg.insert("fallback-archive".to_string(), archives);
    }
}

fn merge_launch_overlay(mut base: MultiStrMap, launch: MultiStrMap) -> MultiStrMap {
    if let Some(encoding) = launch.get("encoding").and_then(|values| values.first()) {
        base.insert("encoding".to_string(), vec![encoding.clone()]);
    }

    if let Some(content) = launch.get("content") {
        base.insert("content".to_string(), content.clone());
    }

    if let Some(launch_data) = launch.get("data") {
        let base_data = base.entry("data".to_string()).or_default();
        for path in launch_data {
            if !base_data
                .iter()
                .any(|existing| data_paths_equal(existing, path))
            {
                base_data.push(path.clone());
            }
        }
    }

    for (key, values) in launch {
        if matches!(key.as_str(), "encoding" | "content" | "data") {
            continue;
        }
        // Archive names are file names OpenMW matches without regard to
        // case, so `tribunal.bsa` already registers `Tribunal.bsa`.
        let case_insensitive = key == "fallback-archive";
        let target = base.entry(key).or_default();
        for value in values {
            let listed = target.iter().any(|existing| {
                if case_insensitive {
                    existing.trim().eq_ignore_ascii_case(value.trim())
                } else {
                    existing == &value
                }
            });
            if !listed {
                target.push(value);
            }
        }
    }

    base
}

#[cfg(windows)]
fn normalize_data_path(path: &str) -> String {
    unquote_data_path(path)
        .to_string_lossy()
        .replace('/', "\\")
        .to_lowercase()
}

#[cfg(not(windows))]
fn normalize_data_path(path: &str) -> String {
    // Unix filesystems are case-sensitive and use '/' separators, so preserve
    // case and separators. A false non-match merely yields a harmless
    // duplicate `data=` line.
    unquote_data_path(path).to_string_lossy().into_owned()
}

fn data_paths_equal(left: &str, right: &str) -> bool {
    normalize_data_path(left) == normalize_data_path(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_merges_launch_overlay_without_duplicate_keys() {
        let composed = compose_active_openmw_cfg(
            "encoding=win1252\ndata=\"C:\\\\Morrowind\\\\Data Files\"",
            "encoding=win1252\ndata=\"C:\\\\Morrowind\\\\Data Files\"\ndata=\"C:\\\\mods\\\\Better Bodies\"\ncontent=Morrowind.esm\ncontent=Tribunal.esm\ncontent=Bloodmoon.esm\ncontent=Better Bodies.esp",
        );
        assert_eq!(composed.matches("encoding=").count(), 1);
        assert_eq!(composed.matches("data=").count(), 2);
        assert!(composed.contains("content=Better Bodies.esp"));
    }

    #[test]
    fn compose_merges_manual_openmw_cfg_overrides() {
        let composed = compose_active_openmw_cfg(
            "encoding=win1252\ndata=\"C:\\\\Morrowind\\\\Data Files\"",
            "content=Morrowind.esm\ngroundcover=Mod.esp",
        );
        assert!(composed.contains("groundcover=Mod.esp"));
        assert!(composed.contains("content=Morrowind.esm"));
    }

    #[cfg(windows)]
    #[test]
    fn data_paths_equal_ignores_quotes_and_case() {
        assert!(data_paths_equal(
            r#""C:\Morrowind\Data Files""#,
            "c:/morrowind/data files"
        ));
    }

    #[cfg(not(windows))]
    #[test]
    fn data_paths_equal_ignores_quotes_and_whitespace() {
        // Quotes and surrounding whitespace are still ignored.
        assert!(data_paths_equal(
            r#"  "/home/user/morrowind/Data Files"  "#,
            "/home/user/morrowind/Data Files"
        ));
        // Case is significant on case-sensitive unix filesystems.
        assert!(!data_paths_equal(
            "/home/user/Morrowind/Data Files",
            "/home/user/morrowind/data files"
        ));
        // Identical unix paths compare equal.
        assert!(data_paths_equal(
            "/opt/games/morrowind/Data Files",
            "/opt/games/morrowind/Data Files"
        ));
    }

    #[test]
    fn restore_strategy_prefers_backup_when_available() {
        assert_eq!(
            resolve_restore_strategy(false, true),
            OpenMwRestoreStrategy::FromBackup
        );
        assert_eq!(
            resolve_restore_strategy(true, false),
            OpenMwRestoreStrategy::FromBackup
        );
        assert_eq!(
            resolve_restore_strategy(false, false),
            OpenMwRestoreStrategy::RemoveActive
        );
    }

    #[test]
    fn restore_removes_composed_cfg_when_no_prior_config() {
        let dir = std::env::temp_dir().join(format!("nerevar-openmw-restore-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let paths = OpenMwGlobalPaths::in_dir(dir.clone());
        fs::write(&paths.active, "content=Better Bodies.esp\n").unwrap();

        apply_openmw_restore(&paths, OpenMwRestoreStrategy::RemoveActive).unwrap();
        assert!(!paths.active.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_copies_backup_when_present() {
        let dir =
            std::env::temp_dir().join(format!("nerevar-openmw-restore-backup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let paths = OpenMwGlobalPaths::in_dir(dir.clone());
        fs::write(&paths.backup, "encoding=win1252\n").unwrap();
        fs::write(&paths.active, "content=Better Bodies.esp\n").unwrap();

        apply_openmw_restore(&paths, OpenMwRestoreStrategy::FromBackup).unwrap();
        assert_eq!(
            fs::read_to_string(&paths.active).unwrap(),
            "encoding=win1252\n"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// Choosing another Morrowind folder while TES3MP runs: the active file is
    /// then Nerevar's, and the player's own lives only in the backup.
    #[test]
    fn setup_backs_up_the_players_cfg_but_never_a_composed_one() {
        let dir = std::env::temp_dir().join(format!("nerevar-setup-backup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let data_files = dir.join("Data Files");
        fs::create_dir_all(&data_files).unwrap();
        fs::write(data_files.join("Morrowind.esm"), b"TES3").unwrap();
        let paths = OpenMwGlobalPaths::in_dir(dir.clone());

        fs::write(&paths.active, "content=The player's own.esp\n").unwrap();
        setup_scaffold_at(&paths, &data_files).unwrap();
        assert_eq!(
            fs::read_to_string(&paths.backup).unwrap(),
            "content=The player's own.esp\n"
        );

        let composed = compose_active_openmw_cfg("encoding=win1252\n", "content=Mod.esp\n");
        fs::write(&paths.active, composed).unwrap();
        setup_scaffold_at(&paths, &data_files).unwrap();
        assert_eq!(
            fs::read_to_string(&paths.backup).unwrap(),
            "content=The player's own.esp\n",
            "a running client's config must not replace the player's backup"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    const PLAYERS_CFG: &str = "content=The player's own.esp\n";
    const PLAYERS_SETTINGS: &str = "[Shaders]\nforce shaders = false\n";

    /// A player's OpenMW folder with their own two files, and an instance ready to launch.
    fn player_and_instance(name: &str) -> (OpenMwGlobalPaths, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("nerevar-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let paths = OpenMwGlobalPaths::in_dir(dir.clone());
        fs::write(&paths.active, PLAYERS_CFG).unwrap();
        fs::write(&paths.settings_active, PLAYERS_SETTINGS).unwrap();
        fs::write(&paths.nerevar, "encoding=win1252\n").unwrap();
        let cfg = dir.join("launch.cfg");
        fs::write(&cfg, "content=The host's.esp\n").unwrap();
        let settings = dir.join("launch.settings.cfg");
        fs::write(&settings, "[Shaders]\nforce shaders = true\n").unwrap();
        (paths, cfg, settings)
    }

    fn assert_the_players_own(paths: &OpenMwGlobalPaths) {
        assert_eq!(fs::read_to_string(&paths.active).unwrap(), PLAYERS_CFG);
        let settings = fs::read_to_string(&paths.settings_active).unwrap();
        assert!(settings.contains("force shaders = false"), "{settings}");
    }

    /// A session that is dropped stands for a Nerevar that died: the files stay as they
    /// are, and the system lets go of the lock.
    #[test]
    fn a_launch_after_an_interrupted_one_keeps_the_players_files() {
        let (paths, cfg, settings) = player_and_instance("interrupted-launch");

        drop(begin_launch_at(paths.clone(), &cfg, Some(&settings)).unwrap());
        assert!(is_composed_cfg(&paths.active));

        let session = begin_launch_at(paths.clone(), &cfg, Some(&settings)).unwrap();
        restore_global_openmw_launch(session, true).unwrap();
        assert_the_players_own(&paths);

        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[test]
    fn an_interrupted_session_is_put_right_at_the_next_start() {
        let (paths, cfg, settings) = player_and_instance("interrupted-start");
        drop(begin_launch_at(paths.clone(), &cfg, Some(&settings)).unwrap());

        restore_interrupted_launch_at(&paths).unwrap();
        assert_the_players_own(&paths);

        // Once only: from here on the files are the player's to change.
        fs::write(&paths.active, "content=Changed since.esp\n").unwrap();
        restore_interrupted_launch_at(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(&paths.active).unwrap(),
            "content=Changed since.esp\n"
        );

        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[test]
    fn a_running_session_is_left_alone() {
        let (paths, cfg, settings) = player_and_instance("running-session");
        let session = begin_launch_at(paths.clone(), &cfg, Some(&settings)).unwrap();
        let swapped = fs::read_to_string(&paths.active).unwrap();

        assert!(begin_launch_at(paths.clone(), &cfg, Some(&settings)).is_err());
        restore_interrupted_launch_at(&paths).unwrap();
        assert_eq!(fs::read_to_string(&paths.active).unwrap(), swapped);

        restore_global_openmw_launch(session, true).unwrap();
        assert_the_players_own(&paths);
        let _ = fs::remove_dir_all(&paths.dir);
    }

    /// Nerevar goes first, and the game writes its settings when it quits.
    #[test]
    fn settings_a_game_wrote_after_nerevar_left_are_put_right_at_the_next_start() {
        let (paths, cfg, settings) = player_and_instance("game-outlives");
        let session = begin_launch_at(paths.clone(), &cfg, Some(&settings)).unwrap();
        let in_the_game = fs::read_to_string(&paths.settings_active).unwrap();

        restore_global_openmw_launch(session, false).unwrap();
        assert_the_players_own(&paths);
        fs::write(&paths.settings_active, in_the_game).unwrap();

        restore_interrupted_launch_at(&paths).unwrap();
        assert_the_players_own(&paths);
        let _ = fs::remove_dir_all(&paths.dir);
    }

    fn archive_compose_dir(name: &str, bsas: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nerevar-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let data_files = dir.join("Data Files");
        fs::create_dir_all(&data_files).unwrap();
        for bsa in bsas {
            fs::write(data_files.join(bsa), b"BSA").unwrap();
        }
        dir
    }

    fn composed_archives(composed: &str) -> Vec<String> {
        parse_cfg_contents(composed)
            .get("fallback-archive")
            .cloned()
            .unwrap_or_default()
    }

    /// The host names the instance's folder and its packages, so a name the game reads
    /// back differently would point it at another folder. The expected lines follow the
    /// game's own reader, `Files::MaybeQuotedPath` in OpenMW.
    #[test]
    fn a_folder_name_with_special_characters_reaches_the_game_whole() {
        for (folder, line) in [
            ("/home/p/..#x/data/Mod", "data=/home/p/..#x/data/Mod"),
            ("/home/p/R&D/Mod", "data=/home/p/R&D/Mod"),
            (
                "/home/p/Bits & Bobs #2",
                "data=\"/home/p/Bits && Bobs #2\"",
            ),
            (
                "/home/p/data/&.&.\" x",
                "data=\"/home/p/data/&&.&&.&\" x\"",
            ),
        ] {
            let launch = format!("data={}\n", quote_data_path(Path::new(folder)));
            let composed = compose_active_openmw_cfg("data=/home/p/Morrowind\n", &launch);
            assert!(composed.lines().any(|l| l == line), "{composed}");

            let read_back = first_data_path(&parse_cfg_contents(line));
            assert_eq!(read_back.as_deref(), Some(Path::new(folder)));
        }
    }

    #[test]
    fn compose_adds_expansion_archives_present_in_base_data_dir() {
        let dir = archive_compose_dir(
            "compose-archives-missing",
            &["Morrowind.bsa", "Tribunal.bsa", "Bloodmoon.bsa"],
        );
        let base = format!(
            "data={}\nfallback-archive=Morrowind.bsa\n",
            quote_data_path(&dir.join("Data Files"))
        );
        let composed = compose_active_openmw_cfg(&base, "content=Morrowind.esm");
        assert_eq!(
            composed_archives(&composed),
            vec!["Morrowind.bsa", "Tribunal.bsa", "Bloodmoon.bsa"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compose_leaves_complete_archive_list_unchanged() {
        let dir = archive_compose_dir(
            "compose-archives-complete",
            &["Morrowind.bsa", "Tribunal.bsa", "Bloodmoon.bsa"],
        );
        let base = format!(
            "data={}\nfallback-archive=Morrowind.bsa\nfallback-archive=Bloodmoon.bsa\nfallback-archive=tribunal.bsa\n",
            quote_data_path(&dir.join("Data Files"))
        );
        let composed = compose_active_openmw_cfg(&base, "content=Morrowind.esm");
        assert_eq!(
            composed_archives(&composed),
            vec!["Morrowind.bsa", "Bloodmoon.bsa", "tribunal.bsa"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compose_adds_nothing_when_only_morrowind_bsa_exists() {
        let dir = archive_compose_dir("compose-archives-vanilla", &["Morrowind.bsa"]);
        let base = format!(
            "data={}\nfallback-archive=Morrowind.bsa\n",
            quote_data_path(&dir.join("Data Files"))
        );
        let composed = compose_active_openmw_cfg(&base, "content=Morrowind.esm");
        assert_eq!(composed_archives(&composed), vec!["Morrowind.bsa"]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The player's base config registers only `Morrowind.bsa`; the
    /// expansions' archives are found on disk; the launch overlay carries a
    /// package archive. Vanilla comes first, then the package's, each once.
    #[test]
    fn compose_puts_vanilla_archives_before_package_archives() {
        let dir = archive_compose_dir(
            "compose-archives-package",
            &["Morrowind.bsa", "Tribunal.bsa", "Bloodmoon.bsa"],
        );
        let base = format!(
            "data={}\nfallback-archive=Morrowind.bsa\n",
            quote_data_path(&dir.join("Data Files"))
        );
        let launch = "content=Morrowind.esm\ncontent=Foo.esp\n\
                      fallback-archive=Foo.bsa\nfallback-archive=morrowind.bsa\n";
        let composed = compose_active_openmw_cfg(&base, launch);
        assert_eq!(
            composed_archives(&composed),
            vec!["Morrowind.bsa", "Tribunal.bsa", "Bloodmoon.bsa", "Foo.bsa"]
        );
        assert!(!composed.contains("content=Foo.bsa"));
        let _ = fs::remove_dir_all(&dir);
    }
}
