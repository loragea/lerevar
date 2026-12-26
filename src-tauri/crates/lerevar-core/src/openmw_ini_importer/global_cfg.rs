use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

use super::importer::{
    append_present_base_archives, apply_morrowind_ini_import, build_default_morrowind_ini,
    cfg_to_string, first_data_path, load_cfg_file, parse_cfg_contents, quote_data_path,
    resolve_morrowind_ini, unquote_data_path, ImportOptions, IniEncoding, MultiStrMap,
};
use super::settings_merge::{merge_settings_overlay, merge_user_session_changes};

pub const OPENMW_CFG: &str = "openmw.cfg";
pub const OPENMW_BACKUP_CFG: &str = "openmw.backup.cfg";
/// The player's `openmw.cfg` from before a session, when something other than Lerevar has
/// written a new one before the old could be put back.
pub const OPENMW_EARLIER_CFG: &str = "openmw.before-lerevar.cfg";
pub const OPENMW_LEREVAR_CFG: &str = "openmw.lerevar.cfg";
pub const OPENMW_SETTINGS: &str = "settings.cfg";
pub const OPENMW_SETTINGS_BACKUP: &str = "settings.backup.cfg";
/// Holds a [`SessionRecord`] while the player's files are swapped, with the [`Game`] on a
/// line after it once that has started, and is empty otherwise. Whoever swapped them keeps
/// it locked, so a record that is not locked is one whose Lerevar died.
pub const OPENMW_SESSION: &str = "openmw.lerevar-session.json";

/// Marks the `openmw.cfg` Lerevar puts in place while TES3MP runs. It is the first line
/// there, and further down once OpenMW's launcher has saved the file.
const COMPOSED_CFG_HEADER: &str = "# Lerevar active OpenMW config (managed during TES3MP launch)";

/// The files of a folder that a game reads its settings from: an instance's own, or the one
/// OpenMW uses by default.
#[derive(Debug, Clone)]
pub struct OpenMwPaths {
    pub dir: PathBuf,
    pub active: PathBuf,
    pub backup: PathBuf,
    pub earlier: PathBuf,
    pub settings_active: PathBuf,
    pub settings_backup: PathBuf,
    pub session: PathBuf,
}

impl OpenMwPaths {
    pub(crate) fn in_dir(dir: PathBuf) -> Self {
        Self {
            active: dir.join(OPENMW_CFG),
            backup: dir.join(OPENMW_BACKUP_CFG),
            earlier: dir.join(OPENMW_EARLIER_CFG),
            settings_active: dir.join(OPENMW_SETTINGS),
            settings_backup: dir.join(OPENMW_SETTINGS_BACKUP),
            session: dir.join(OPENMW_SESSION),
            dir,
        }
    }

    /// Whether the server's settings are among the player's in `settings_active`.
    pub(crate) fn has_session_on_record(&self) -> bool {
        fs::metadata(&self.session).is_ok_and(|file| file.len() > 0)
    }
}

pub struct OpenMwLaunchSession {
    paths: OpenMwPaths,
    record: SessionRecord,
    game: Option<Game>,
    /// The open, locked [`OPENMW_SESSION`].
    file: File,
}

/// What a launch changed, and so what has to be put back.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionRecord {
    openmw: Original,
    /// `None` when the launch left `settings.cfg` alone.
    settings: Option<SettingsRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SettingsRecord {
    original: Original,
    /// The instance's settings, which are not to stay in the player's file.
    overlay: String,
}

/// The process TES3MP was started as. It writes `settings.cfg` once more when it quits, so
/// nothing is put back while it runs.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Game {
    pid: u32,
    /// In seconds since 1970. Tells it from a later process with the same pid.
    started: u64,
}

impl Game {
    fn find(pid: u32) -> Option<Self> {
        let pid = Pid::from_u32(pid);
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        let process = system.process(pid)?;
        (process.status() != ProcessStatus::Zombie && !has_ended(pid.as_u32())).then(|| Self {
            pid: pid.as_u32(),
            started: process.start_time(),
        })
    }

    fn is_running(self) -> bool {
        // Linux derives the time from the clock, which may have been set since.
        Self::find(self.pid).is_some_and(|now| now.started.abs_diff(self.started) <= 60)
    }
}

/// Whether a process that is still listed has ended. Windows lists it for a moment longer.
#[cfg(windows)]
fn has_ended(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };

    // SAFETY: the handle is checked before it is used, and closed once.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return false;
        }
        let ended = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
        CloseHandle(process);
        ended
    }
}

/// Elsewhere such a process is a zombie.
#[cfg(not(windows))]
fn has_ended(_: u32) -> bool {
    false
}

/// The player's own file from before the launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Original {
    /// Copied to the backup beside it.
    BackedUp,
    /// They had none.
    None,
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

pub fn resolve_openmw_global_paths() -> Result<OpenMwPaths, String> {
    resolve_openmw_global_dir().map(OpenMwPaths::in_dir)
}

pub fn resolve_global_openmw_cfg_path() -> Option<PathBuf> {
    resolve_openmw_global_paths().ok().map(|paths| paths.active)
}

/// Where Lerevar keeps the part of every instance's config that comes from the player's
/// Morrowind.
pub fn lerevar_openmw_scaffold_path() -> Result<PathBuf, String> {
    Ok(crate::config::lerevar_user_data_dir()?.join(OPENMW_LEREVAR_CFG))
}

pub fn validate_lerevar_openmw_scaffold() -> Result<bool, String> {
    let scaffold = lerevar_openmw_scaffold_path()?;
    Ok(scaffold.is_file() && read(&scaffold)?.contains("data="))
}

pub fn setup_lerevar_openmw_scaffold(morrowind_data_files: &Path) -> Result<(), String> {
    let scaffold = lerevar_openmw_scaffold_path()?;
    if let Some(dir) = scaffold.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;
    }

    if !crate::morrowind_locate::is_morrowind_data_files(morrowind_data_files) {
        return Err(format!(
            "Morrowind.esm not found in {}",
            morrowind_data_files.display()
        ));
    }

    let ini = match resolve_morrowind_ini(morrowind_data_files) {
        Some(morrowind_ini) => {
            super::importer::load_ini_file(&morrowind_ini, IniEncoding::Win1252)?
        }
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
        &scaffold,
        seed,
        ImportOptions {
            encoding: IniEncoding::Win1252,
            import_game_files: false,
            import_archives: true,
        },
        morrowind_data_files,
    )
}

/// Whether this is the config Lerevar composes for a running client, rather than one of the
/// player's own.
fn is_composed_cfg(contents: &[u8]) -> bool {
    String::from_utf8_lossy(contents).contains(COMPOSED_CFG_HEADER)
}

/// Puts the instance's config in place of what is in the folder, and the host's settings over
/// the player's, until [`restore_openmw_launch`] takes them out again. `scaffold_path` is
/// [`lerevar_openmw_scaffold_path`].
pub fn begin_openmw_launch(
    paths: OpenMwPaths,
    scaffold_path: &Path,
    launch_cfg_path: &Path,
    launch_settings_path: Option<&Path>,
) -> Result<OpenMwLaunchSession, String> {
    if !scaffold_path.is_file() {
        return Err(
            "Lerevar OpenMW scaffold is missing (openmw.lerevar.cfg). Complete onboarding first."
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
        .ok_or("TES3MP is already running from Lerevar. Close it before launching again.")?;
    // Before the backups below, which would otherwise be made of that session's files and
    // replace the only copy of the player's own.
    if !finish_interrupted_session(&paths, &mut file)? {
        return Err(
            "TES3MP is still running from an earlier session. Close it before launching again."
                .to_string(),
        );
    }

    // All that can be refused is, before anything of the player's is touched.
    let composed = compose_active_openmw_cfg(&read(scaffold_path)?, &read(launch_cfg_path)?);
    let overlay = launch_settings_path
        .filter(|path| path.is_file())
        .map(read)
        .transpose()?;
    let own_settings = read_settings(&paths.settings_active)?;
    let merged = overlay
        .as_deref()
        .map(|overlay| merge_settings_overlay(&own_settings, overlay));

    let record = SessionRecord {
        openmw: back_up(&paths.active, &paths.backup)?,
        settings: match overlay {
            Some(overlay) => Some(SettingsRecord {
                original: back_up(&paths.settings_active, &paths.settings_backup)?,
                overlay,
            }),
            None => None,
        },
    };
    write_record(&mut file, Some(&record))?;

    let session = OpenMwLaunchSession {
        paths,
        record,
        game: None,
        file,
    };
    let swapped =
        replace_file(&session.paths.active, composed.as_bytes()).and_then(|()| match &merged {
            Some(merged) => replace_file(&session.paths.settings_active, merged.as_bytes()),
            None => Ok(()),
        });
    if let Err(error) = swapped {
        restore_openmw_launch(session)?;
        return Err(error);
    }
    Ok(session)
}

impl OpenMwLaunchSession {
    /// Puts the game on record, for a Lerevar that comes after this one.
    pub fn game_started(&mut self, pid: u32) -> Result<(), String> {
        self.game = Game::find(pid);
        let Some(game) = self.game else {
            return Ok(());
        };
        // Added to the record and not written over it, which a crash could cut short.
        let line = serde_json::to_string(&game).map_err(|e| e.to_string())?;
        writeln!(self.file, "\n{line}")
            .map_err(|e| format!("Failed to write {OPENMW_SESSION}: {e}"))
    }
}

/// Puts the player's own files back at the end of a session. When Lerevar has to go before
/// the game does, they stay on record for the next start.
pub fn restore_openmw_launch(mut session: OpenMwLaunchSession) -> Result<(), String> {
    if session.game.is_some_and(Game::is_running) {
        return Ok(());
    }
    put_back(&session.paths, &session.record, &mut session.file, false)
}

/// Puts back what a session left swapped because its Lerevar died before the end: killed,
/// crashed, or the computer went down. If its game still runs, that happens in the
/// background once the game is gone. Does nothing while another Lerevar has the session.
///
/// Only for OpenMW's default folder. An instance's own is put right when it is launched next,
/// since nothing else reads it.
pub fn restore_interrupted_openmw_launch() -> Result<(), String> {
    let paths = resolve_openmw_global_paths()?;
    if restore_interrupted_launch_at(&paths)? {
        return Ok(());
    }
    log::info!("TES3MP is still running from an earlier session; waiting for it to end");
    std::thread::spawn(move || {
        let mut last_error = String::new();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            match restore_interrupted_launch_at(&paths) {
                Ok(false) => {}
                Ok(true) => return,
                // Something may hold a file for a moment as the game ends.
                Err(err) if err == last_error => {}
                Err(err) => {
                    log::error!("Could not put back the OpenMW config of the last session: {err}");
                    last_error = err;
                }
            }
        }
    });
    Ok(())
}

/// `false` when the session's game still runs.
fn restore_interrupted_launch_at(paths: &OpenMwPaths) -> Result<bool, String> {
    if !paths.session.is_file() && !is_composed_cfg(&read_bytes(&paths.active)?.unwrap_or_default())
    {
        return Ok(true);
    }
    match open_session_file(paths)? {
        Some(mut file) => finish_interrupted_session(paths, &mut file),
        None => Ok(true),
    }
}

/// `false` when the session's game still runs.
fn finish_interrupted_session(paths: &OpenMwPaths, file: &mut File) -> Result<bool, String> {
    let mut contents = String::new();
    file.read_to_string(&mut contents)
        .map_err(|e| format!("Failed to read {}: {e}", paths.session.display()))?;
    let mut lines = contents.lines();
    let record = lines
        .next()
        .and_then(|line| serde_json::from_str::<SessionRecord>(line).ok());
    let game = lines
        .next()
        .and_then(|line| serde_json::from_str::<Game>(line).ok());
    if game.is_some_and(Game::is_running) {
        return Ok(false);
    }
    if let Some(record) = record {
        log::warn!(
            "The last TES3MP session was cut short; putting the player's own files back in {}",
            paths.dir.display()
        );
        put_back(paths, &record, file, true)?;
        return Ok(true);
    }

    // A Lerevar from before the record died during a session. When the backup is ours too,
    // it has already been lost, and what is there is all the player has.
    let is_ours = |path: &Path| Ok::<_, String>(read_bytes(path)?.map(|c| is_composed_cfg(&c)));
    if is_ours(&paths.active)? == Some(true) && is_ours(&paths.backup)? == Some(false) {
        log::warn!("Putting back the player's own files from an earlier session");
        copy_file(&paths.backup, &paths.active)?;
        if paths.settings_backup.is_file() {
            copy_file(&paths.settings_backup, &paths.settings_active)?;
        }
    }
    Ok(true)
}

/// The session file, locked; `None` when a running session holds it.
fn open_session_file(paths: &OpenMwPaths) -> Result<Option<File>, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&paths.session)
        .map_err(|e| format!("Failed to open {}: {e}", paths.session.display()))?;
    // A session that has just ended can hold its lock a moment longer: a program started
    // meanwhile, by any thread, shares it until that program is up.
    for _ in 0..25 {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
            // Some network file systems have no locks. The record still works without.
            Err(TryLockError::Error(e)) => {
                log::warn!("Could not lock {}: {e}", paths.session.display());
                return Ok(Some(file));
            }
        }
    }
    Ok(None)
}

/// Emptied and not deleted at the end of a session: a file deleted under another Lerevar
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

/// `None` when there is no such file. One that is there and cannot be read is an error: it
/// may be the only copy of something.
fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Failed to read {}: {e}", path.display())),
    }
}

/// A `settings.cfg`, which may not be there.
fn read_settings(path: &Path) -> Result<String, String> {
    String::from_utf8(read_bytes(path)?.unwrap_or_default())
        .map_err(|e| format!("{} is not UTF-8 text: {e}", path.display()))
}

/// Replaces `path` in one step and has it on the disk before returning, so that no crash
/// leaves half a file, or a record of a file that is not there yet.
fn replace_file(path: &Path, contents: &[u8]) -> Result<(), String> {
    // A player who keeps this file elsewhere behind a link keeps the link.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let temporary = target.with_extension("lerevar-tmp");
    let write = || -> std::io::Result<()> {
        let mut file = File::create(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &target)?;
        #[cfg(unix)]
        if let Some(dir) = target.parent() {
            File::open(dir)?.sync_all()?;
        }
        Ok(())
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&temporary);
        format!("Failed to write {}: {e}", path.display())
    })
}

pub(crate) fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    let contents = fs::read(from).map_err(|e| format!("Failed to read {}: {e}", from.display()))?;
    replace_file(to, &contents)
}

fn remove_file(path: &Path) -> Result<(), String> {
    fs::remove_file(path).map_err(|e| format!("Failed to remove {}: {e}", path.display()))
}

/// Copies the player's file aside, if they have one.
fn back_up(active: &Path, backup: &Path) -> Result<Original, String> {
    if !active.is_file() {
        return Ok(Original::None);
    }
    copy_file(active, backup)?;
    Ok(Original::BackedUp)
}

/// `interrupted` when some time may have passed since the session, in which the player may
/// have changed things themselves.
fn put_back(
    paths: &OpenMwPaths,
    record: &SessionRecord,
    file: &mut File,
    interrupted: bool,
) -> Result<(), String> {
    // One that fails does not keep the other from the player. The record then stays, and
    // doing either again changes nothing.
    let settings = match &record.settings {
        Some(settings) => put_settings_back(paths, settings, interrupted),
        None => Ok(()),
    };
    let openmw = put_openmw_cfg_back(paths, record.openmw);
    settings.and(openmw)?;
    write_record(file, None)
}

fn put_openmw_cfg_back(paths: &OpenMwPaths, original: Original) -> Result<(), String> {
    let own = match original {
        Original::BackedUp => read_bytes(&paths.backup)?,
        Original::None => None,
    };
    match (read_bytes(&paths.active)?, own) {
        // The game never writes this file. One that is not ours, the player made since, and
        // it stays. The next launch makes a new backup, so the old one is put aside.
        (Some(active), own) if !is_composed_cfg(&active) => match own {
            Some(own) if own != active => replace_file(&paths.earlier, &own),
            _ => Ok(()),
        },
        (_, Some(own)) => replace_file(&paths.active, &own),
        (Some(_), None) => remove_file(&paths.active),
        (None, None) => Ok(()),
    }
}

fn put_settings_back(
    paths: &OpenMwPaths,
    record: &SettingsRecord,
    interrupted: bool,
) -> Result<(), String> {
    let own = match record.original {
        Original::BackedUp => read_settings(&paths.settings_backup)?,
        Original::None => String::new(),
    };
    let after = read_settings(&paths.settings_active)?;

    let restored = merge_user_session_changes(&own, &after, &record.overlay, interrupted);
    if record.original == Original::None && restored == merge_settings_overlay("", "") {
        return match paths.settings_active.is_file() {
            true => remove_file(&paths.settings_active),
            false => Ok(()),
        };
    }
    replace_file(&paths.settings_active, restored.as_bytes())
}

pub fn read_lerevar_base_data_path() -> Option<String> {
    let scaffold = lerevar_openmw_scaffold_path().ok()?;
    if !scaffold.is_file() {
        return None;
    }
    let cfg = load_cfg_file(&scaffold).ok()?;
    first_data_path(&cfg).map(|path| path.to_string_lossy().into_owned())
}

pub fn read_first_global_data_path() -> Option<String> {
    read_lerevar_base_data_path().or_else(|| {
        let path = resolve_global_openmw_cfg_path()?;
        if !path.exists() {
            return None;
        }
        let cfg = load_cfg_file(&path).ok()?;
        first_data_path(&cfg).map(|path| path.to_string_lossy().into_owned())
    })
}

fn compose_active_openmw_cfg(lerevar_base: &str, launch_overlay: &str) -> String {
    let mut base = parse_cfg_contents(lerevar_base);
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
pub(crate) mod tests {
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

    const PLAYERS_CFG: &str = "content=The player's own.esp\n";
    const PLAYERS_SETTINGS: &str = "[Camera]\nviewing distance = 3000\n";
    const HOSTS_SETTINGS: &str = "[Camera]\nviewing distance = 7168\n";

    /// A player's OpenMW folder with their own two files, and an instance ready to launch.
    fn player_and_instance(name: &str) -> (OpenMwPaths, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("lerevar-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let paths = OpenMwPaths::in_dir(dir.clone());
        fs::write(&paths.active, PLAYERS_CFG).unwrap();
        fs::write(&paths.settings_active, PLAYERS_SETTINGS).unwrap();
        fs::write(dir.join(OPENMW_LEREVAR_CFG), "encoding=win1252\n").unwrap();
        let cfg = dir.join("launch.cfg");
        fs::write(&cfg, "content=The host's.esp\n").unwrap();
        let settings = dir.join("launch.settings.cfg");
        fs::write(&settings, HOSTS_SETTINGS).unwrap();
        (paths, cfg, settings)
    }

    fn launch(
        paths: &OpenMwPaths,
        cfg: &Path,
        settings: Option<&Path>,
    ) -> Result<OpenMwLaunchSession, String> {
        let scaffold = paths.dir.join(OPENMW_LEREVAR_CFG);
        begin_openmw_launch(paths.clone(), &scaffold, cfg, settings)
    }

    /// A session that has begun, its folder, and whether the player's own files are back.
    pub(crate) fn begun_session(name: &str) -> (OpenMwLaunchSession, PathBuf, fn(&Path) -> bool) {
        let (paths, cfg, settings) = player_and_instance(name);
        let session = launch(&paths, &cfg, Some(&settings)).unwrap();
        (session, paths.dir, |dir| {
            text(&dir.join(OPENMW_CFG)) == PLAYERS_CFG
        })
    }

    /// Launches and lets the session go without its end, as a Lerevar that dies does: the
    /// files stay as they are, and the system releases the lock.
    fn launch_and_die(paths: &OpenMwPaths, cfg: &Path, settings: &Path) {
        drop(launch(paths, cfg, Some(settings)).unwrap());
        assert!(is_composed_cfg(&fs::read(&paths.active).unwrap()));
        assert!(text(&paths.settings_active).contains("= 7168"));
    }

    fn text(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn assert_the_players_own(paths: &OpenMwPaths) {
        assert_eq!(text(&paths.active), PLAYERS_CFG);
        let settings = text(&paths.settings_active);
        assert!(settings.contains("viewing distance = 3000"), "{settings}");
        assert!(!settings.contains("7168"), "{settings}");
    }

    #[test]
    fn a_session_ends_with_the_players_own_files_and_what_they_changed_in_the_game() {
        let (paths, cfg, settings) = player_and_instance("session");
        let session = launch(&paths, &cfg, Some(&settings)).unwrap();
        let in_the_game = text(&paths.settings_active) + "\n[GUI]\nsubtitles = true\n";
        fs::write(&paths.settings_active, in_the_game).unwrap();

        restore_openmw_launch(session).unwrap();
        assert_the_players_own(&paths);
        assert!(text(&paths.settings_active).contains("subtitles = true"));
        assert_eq!(text(&paths.session), "", "nothing is left on record");

        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[test]
    fn a_player_with_neither_file_keeps_only_what_they_changed_in_the_game() {
        let (paths, cfg, settings) = player_and_instance("session-no-files");
        for changed_in_the_game in ["", "\n[GUI]\nsubtitles = true\n"] {
            let _ = fs::remove_file(&paths.active);
            let _ = fs::remove_file(&paths.settings_active);
            // From some earlier session, and not to come back.
            fs::write(&paths.backup, "content=Old.esp\n").unwrap();
            fs::write(&paths.settings_backup, PLAYERS_SETTINGS).unwrap();

            let session = launch(&paths, &cfg, Some(&settings)).unwrap();
            let in_the_game = text(&paths.settings_active) + changed_in_the_game;
            fs::write(&paths.settings_active, in_the_game).unwrap();
            restore_openmw_launch(session).unwrap();

            assert!(!paths.active.exists());
            if changed_in_the_game.is_empty() {
                assert!(!paths.settings_active.exists());
            } else {
                let after = text(&paths.settings_active);
                assert!(after.contains("subtitles = true"), "{after}");
                assert!(!after.contains("viewing distance"), "{after}");
            }
        }
        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[test]
    fn a_launch_that_fails_halfway_leaves_the_players_files() {
        let (paths, cfg, settings) = player_and_instance("half-launch");
        fs::remove_file(&paths.settings_active).unwrap();
        fs::create_dir_all(paths.settings_active.join("in the way")).unwrap();

        assert!(launch(&paths, &cfg, Some(&settings)).is_err());
        assert_eq!(text(&paths.active), PLAYERS_CFG);
        assert_eq!(text(&paths.session), "");

        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[test]
    fn a_launch_after_an_interrupted_one_keeps_the_players_files() {
        let (paths, cfg, settings) = player_and_instance("interrupted-launch");
        launch_and_die(&paths, &cfg, &settings);

        let session = launch(&paths, &cfg, Some(&settings)).unwrap();
        restore_openmw_launch(session).unwrap();
        assert_the_players_own(&paths);

        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[test]
    fn an_interrupted_session_is_put_right_at_the_next_start() {
        let (paths, cfg, settings) = player_and_instance("interrupted-start");
        launch_and_die(&paths, &cfg, &settings);

        restore_interrupted_launch_at(&paths).unwrap();
        assert_the_players_own(&paths);

        let _ = fs::remove_dir_all(&paths.dir);
    }

    /// Otherwise the player's files would stay away until Lerevar is started again.
    #[test]
    fn a_game_that_has_just_ended_does_not_run() {
        let mut still_there = 0;
        for _ in 0..100 {
            let mut game = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" })
                .args(if cfg!(windows) {
                    &["-n", "60", "127.0.0.1"][..]
                } else {
                    &["60"]
                })
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let found = Game::find(game.id());
            game.kill().unwrap();
            game.wait().unwrap();
            still_there += u32::from(found.unwrap().is_running());
        }
        assert_eq!(still_there, 0, "of 100");
    }

    /// Lerevar is gone, by itself or killed, and the game writes its settings when it quits.
    #[test]
    fn a_game_that_outlives_its_lerevar_is_waited_for() {
        let (paths, cfg, settings) = player_and_instance("game-outlives");
        let ways: [fn(OpenMwLaunchSession); 2] =
            [|session| restore_openmw_launch(session).unwrap(), drop];
        for lerevar_goes in ways {
            let mut game = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" })
                .args(if cfg!(windows) {
                    &["-n", "60", "127.0.0.1"][..]
                } else {
                    &["60"]
                })
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let mut session = launch(&paths, &cfg, Some(&settings)).unwrap();
            session.game_started(game.id()).unwrap();
            lerevar_goes(session);

            let swapped = text(&paths.active);
            assert!(!restore_interrupted_launch_at(&paths).unwrap());
            assert!(launch(&paths, &cfg, Some(&settings)).is_err());
            assert_eq!(text(&paths.active), swapped);

            let when_it_quits = text(&paths.settings_active) + "\n[GUI]\nsubtitles = true\n";
            fs::write(&paths.settings_active, when_it_quits).unwrap();
            game.kill().unwrap();
            game.wait().unwrap();
            assert!(restore_interrupted_launch_at(&paths).unwrap());
            assert_the_players_own(&paths);
            assert!(text(&paths.settings_active).contains("subtitles = true"));
            assert_eq!(text(&paths.session), "", "nothing is left on record");
        }
        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[test]
    fn what_the_player_changes_after_an_interrupted_session_is_kept() {
        let (paths, cfg, settings) = player_and_instance("changed-since");
        launch_and_die(&paths, &cfg, &settings);

        fs::write(&paths.active, "content=Changed since.esp\n").unwrap();
        fs::write(
            &paths.settings_active,
            "[Camera]\nviewing distance = 5000\n",
        )
        .unwrap();
        restore_interrupted_launch_at(&paths).unwrap();
        assert_eq!(text(&paths.active), "content=Changed since.esp\n");
        assert_eq!(
            text(&paths.earlier),
            PLAYERS_CFG,
            "and the one before is not lost"
        );
        assert!(text(&paths.settings_active).contains("viewing distance = 5000"));

        // Nothing is on record any more, so this one is their own choice.
        fs::write(&paths.settings_active, HOSTS_SETTINGS).unwrap();
        restore_interrupted_launch_at(&paths).unwrap();
        assert_eq!(text(&paths.settings_active), HOSTS_SETTINGS);

        let _ = fs::remove_dir_all(&paths.dir);
    }

    /// OpenMW's launcher moves comments when it saves the file, and it saves it on Play.
    #[test]
    fn a_config_the_launcher_saved_during_a_session_is_not_the_players() {
        let (paths, cfg, settings) = player_and_instance("launcher-saved");
        launch_and_die(&paths, &cfg, &settings);
        let composed = text(&paths.active);
        let (marker, rest) = composed.split_once('\n').unwrap();
        fs::write(
            &paths.active,
            format!("{rest}{marker}\ncontent=Added.esp\n"),
        )
        .unwrap();

        restore_interrupted_launch_at(&paths).unwrap();
        assert_the_players_own(&paths);

        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[test]
    fn settings_that_are_not_text_stop_a_launch_only_until_they_are_repaired() {
        let (paths, cfg, settings) = player_and_instance("not-text");
        let not_utf8 = b"[General]\nname = \xf6\n";
        fs::write(&paths.settings_active, not_utf8).unwrap();
        assert!(launch(&paths, &cfg, Some(&settings)).is_err());
        assert_eq!(text(&paths.active), PLAYERS_CFG);
        assert_eq!(fs::read(&paths.settings_active).unwrap(), not_utf8);

        fs::write(&paths.settings_active, PLAYERS_SETTINGS).unwrap();
        let session = launch(&paths, &cfg, Some(&settings)).unwrap();
        restore_openmw_launch(session).unwrap();
        assert_the_players_own(&paths);

        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_config_that_cannot_be_read_just_now_is_not_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let (paths, cfg, settings) = player_and_instance("unreadable");
        launch_and_die(&paths, &cfg, &settings);
        fs::write(&paths.active, "content=Changed since.esp\n").unwrap();
        let readable = |mode| fs::set_permissions(&paths.active, fs::Permissions::from_mode(mode));

        readable(0o000).unwrap();
        assert!(restore_interrupted_launch_at(&paths).is_err());
        readable(0o644).unwrap();
        assert_eq!(text(&paths.active), "content=Changed since.esp\n");
        restore_interrupted_launch_at(&paths).unwrap();
        assert_eq!(text(&paths.active), "content=Changed since.esp\n");
        assert_eq!(text(&paths.earlier), PLAYERS_CFG);

        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[test]
    fn a_running_session_is_left_alone() {
        let (paths, cfg, settings) = player_and_instance("running-session");
        let session = launch(&paths, &cfg, Some(&settings)).unwrap();
        let swapped = text(&paths.active);

        assert!(launch(&paths, &cfg, Some(&settings)).is_err());
        restore_interrupted_launch_at(&paths).unwrap();
        assert_eq!(text(&paths.active), swapped);

        restore_openmw_launch(session).unwrap();
        assert_the_players_own(&paths);
        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[test]
    fn a_launch_waits_for_a_session_that_is_just_ending() {
        let (paths, cfg, settings) = player_and_instance("just-ending");
        let ending = open_session_file(&paths).unwrap().unwrap();
        let end = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(ending);
        });
        let session = launch(&paths, &cfg, Some(&settings)).unwrap();
        end.join().unwrap();
        restore_openmw_launch(session).unwrap();

        let _ = fs::remove_dir_all(&paths.dir);
    }

    /// Versions before the record left nothing but the swapped files and their backups.
    #[test]
    fn a_session_an_older_lerevar_left_is_put_right_when_its_backup_is_the_players() {
        let (paths, cfg, settings) = player_and_instance("older-session");
        launch_and_die(&paths, &cfg, &settings);
        fs::remove_file(&paths.session).unwrap();
        restore_interrupted_launch_at(&paths).unwrap();
        assert_the_players_own(&paths);

        // That version launched twice: the backup is Lerevar's too, and what is in place
        // is all the player has.
        launch_and_die(&paths, &cfg, &settings);
        fs::remove_file(&paths.session).unwrap();
        fs::copy(&paths.active, &paths.backup).unwrap();
        let edited = text(&paths.active) + "content=Added since.esp\n";
        fs::write(&paths.active, &edited).unwrap();
        restore_interrupted_launch_at(&paths).unwrap();
        assert_eq!(text(&paths.active), edited);

        let _ = fs::remove_dir_all(&paths.dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_config_kept_behind_a_link_stays_behind_it() {
        let (paths, cfg, settings) = player_and_instance("linked-config");
        let kept = paths.dir.join("elsewhere.cfg");
        fs::rename(&paths.active, &kept).unwrap();
        std::os::unix::fs::symlink(&kept, &paths.active).unwrap();

        let session = launch(&paths, &cfg, Some(&settings)).unwrap();
        restore_openmw_launch(session).unwrap();
        assert!(paths.active.is_symlink());
        assert_eq!(text(&kept), PLAYERS_CFG);

        let _ = fs::remove_dir_all(&paths.dir);
    }

    fn archive_compose_dir(name: &str, bsas: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lerevar-{name}-{}", std::process::id()));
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
            ("/home/p/Bits & Bobs #2", "data=\"/home/p/Bits && Bobs #2\""),
            ("/home/p/data/&.&.\" x", "data=\"/home/p/data/&&.&&.&\" x\""),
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
