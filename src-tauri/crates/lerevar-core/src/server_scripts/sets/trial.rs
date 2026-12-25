//! Starting a server with a set before the set counts.
//!
//! It is the server's own program with its own scripts and the new ones, in the fence. It has
//! no network, a password that nobody knows, an empty world and copies of the files in
//! `server/data/custom`. So it cannot do anything to the players' server, which may run
//! meanwhile. It runs twice if there are settings files: first without any, which gives the
//! defaults of each version, and then with those that will count. All that it writes goes with the set's [`Unfinished`].

use std::path::Path;

use super::change::{NotChanged, Reason};
use super::loader::{MARK, OWN, STARTED};
use super::settings::{custom_folder, is_settings_file, SettingsFile};
use super::{Files, SetScript, Unfinished};
use crate::instance_setup::{find_server_defaults_cfg, instance_tes3mp_dir, OpenFolder, ServerCfg};
use crate::process_manager::{try_server, End, Ended, Fence, Limits, TrialFolders};

/// What TES3MP needs below `server/data`, and does not make itself.
const WORLD: [&str; 6] = ["cell", "custom", "map", "player", "recordstore", "world"];

/// What is copied of `server/data/custom`, where scripts write.
const MOST_BYTES: u64 = 64 << 20;
const MOST_ENTRIES: usize = 5_000;
const MOST_LEVELS: u32 = 8;

/// As much of an error as a co-admin is told.
const LONGEST_ERROR: usize = 600;

const LINES_FOR_THE_LOG: usize = 40;

/// Which settings files the scripts find.
#[derive(Clone, Copy)]
pub(super) enum Run<'a> {
    /// None, so that each makes its own.
    WithoutSettings,
    /// The server's, and these in the place of those of the same name.
    With(&'a [SettingsFile]),
}

/// A trial start that went well.
pub(super) struct Passed {
    /// The scripts' own files, as they have left them.
    pub custom: OpenFolder,
    /// The lines of the loader, or of whoever writes such lines.
    pub said: Vec<String>,
    /// Whether the server has settings files that the scripts did not find.
    pub left_out_settings: bool,
}

fn failed(error: String) -> NotChanged {
    NotChanged::new(
        Reason::Failed,
        format!("The host cannot try the scripts: {error}"),
    )
}

/// Runs the server in `instance_root` with the set in `made`, however that ends. With it comes
/// where it wrote, and what [`Passed::left_out_settings`] says.
fn start(
    fence: &Fence,
    instance_root: &Path,
    made: &Unfinished,
    scripts: &[(SetScript, Files)],
    run: Run,
    limits: Limits,
) -> Result<(Ended, TrialFolders, bool), NotChanged> {
    let (own, left_out_settings) =
        prepare(instance_root, made, scripts, run).map_err(|error| match error.kind() {
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => error.into(),
            _ => failed(error.to_string()),
        })?;
    let lua = made.set().join("lua");
    let ended =
        try_server(fence, instance_root, &lua, &own, (MARK, STARTED), limits).map_err(failed)?;
    let ended = ended.ok_or_else(|| {
        NotChanged::new(
            Reason::NotNow,
            "The host is trying the scripts of other servers right now. Try again in a minute.",
        )
    })?;
    Ok((ended, own, left_out_settings))
}

/// Starts the server in `instance_root` with the set in `made`. An error is a sentence for the
/// co-admin that names the script.
pub(super) fn try_out(
    fence: &Fence,
    instance_root: &Path,
    made: &Unfinished,
    scripts: &[(SetScript, Files)],
    run: Run,
    limits: Limits,
) -> Result<Passed, NotChanged> {
    let (ended, own, left_out_settings) = start(fence, instance_root, made, scripts, run, limits)?;
    let Some(why) = what_went_wrong(&ended) else {
        let custom = OpenFolder::open(&own.data).and_then(|data| data.folder("custom".as_ref()));
        return Ok(Passed {
            custom: custom.map_err(|error| failed(error.to_string()))?,
            said: ended.marked,
            left_out_settings,
        });
    };
    // For the owner of the host, as nobody else sees how a script failed.
    log::warn!("A trial start with other scripts failed. The last lines of it:");
    for line in ended.lines.iter().rev().take(LINES_FOR_THE_LOG).rev() {
        log::warn!(target: "tes3mp", "trial: {}", cut(line));
    }
    Err(NotChanged::new(Reason::NotNow, why))
}

/// After a trial start that passed and in which `said` tells that the owner's own scripts
/// failed: passes if they fail in the same way with the scripts from `before`. Then it is the
/// trial that they cannot do with, or they are broken anyway, and no co-admin can help either.
pub(super) fn excuse_the_owners(
    fence: &Fence,
    instance_root: &Path,
    said: &[String],
    make_before: impl FnOnce() -> Result<(Unfinished, Vec<(SetScript, Files)>), NotChanged>,
    limits: Limits,
) -> Result<(), NotChanged> {
    let failures = failures_of_the_owners(said);
    if failures.is_empty() {
        return Ok(());
    }
    let (before, scripts) = make_before()?;
    let run = Run::With(&[]);
    let (ended, ..) = start(fence, instance_root, &before, &scripts, run, limits)?;
    let known = failures_of_the_owners(&ended.marked);
    match failures.iter().find(|failure| !known.contains(failure)) {
        Some(new) => Err(NotChanged::new(
            Reason::NotNow,
            format!(
                "Nothing was changed. These scripts start, but with them {OWN} fails, which the \
                 owner of this host has put there and which did not fail so before: {}",
                cut(new)
            ),
        )),
        None => {
            log::warn!(
                "In a trial start with other scripts {OWN} failed, as it does without them: {}",
                cut(failures[0])
            );
            Ok(())
        }
    }
}

/// The errors of the owner's own scripts.
fn failures_of_the_owners(lines: &[String]) -> Vec<&str> {
    let said = lines.iter().filter_map(|line| line.split_once(MARK));
    let error = said.filter_map(|(_, said)| said.strip_prefix(OWN)?.strip_prefix(" failed: "));
    error.collect()
}

/// Makes the folders that the trial sees in the place of the server's own.
fn prepare(
    instance_root: &Path,
    made: &Unfinished,
    scripts: &[(SetScript, Files)],
    run: Run,
) -> std::io::Result<(TrialFolders, bool)> {
    let other = std::io::Error::other;
    let tes3mp = instance_tes3mp_dir(instance_root);
    let folder = made.trial(match run {
        Run::WithoutSettings => "trial",
        Run::With(_) => "second trial",
    });
    let own = TrialFolders {
        data: folder.join("data"),
        profile: folder.join("profile"),
        cfg: folder.join("cfg/tes3mp-server-default.cfg"),
    };
    std::fs::create_dir_all(&own.profile)?;
    for part in WORLD {
        std::fs::create_dir_all(own.data.join(part))?;
    }
    std::fs::write(
        own.data.join("banlist.json"),
        r#"{"playerNames":[],"ipAddresses":[]}"#,
    )?;
    std::fs::write(own.data.join("requiredDataFiles.json"), "[]")?;

    let custom = OpenFolder::open(&own.data.join("custom"))?;
    if let Some(real) = custom_folder(instance_root) {
        let mut left = (MOST_BYTES, MOST_ENTRIES);
        copy_plain_files(&real, &own.data.join("custom"), MOST_LEVELS, &mut left)?;
    }
    let mut left_out = false;
    match run {
        Run::WithoutSettings => {
            for entry in std::fs::read_dir(own.data.join("custom"))? {
                let entry = entry?;
                if is_settings_file(&entry.file_name()) && entry.file_type()?.is_file() {
                    std::fs::remove_file(entry.path())?;
                    left_out = true;
                }
            }
        }
        Run::With(files) => {
            for file in files {
                custom.replace(&file.name, &file.chosen)?;
            }
        }
    }
    bring_data(&custom, scripts.iter().map(|(_, files)| files))?;

    let cfg = find_server_defaults_cfg(&tes3mp).map_err(other)?;
    if let Some(folder) = own.cfg.parent() {
        std::fs::create_dir_all(folder)?;
        std::fs::copy(cfg, &own.cfg)?;
        let password = uuid::Uuid::new_v4().to_string();
        let cfg = ServerCfg {
            password: Some(&password),
            listed: Some(false),
            ..ServerCfg::default()
        };
        cfg.write(folder).map_err(other)?;
    }
    Ok((own, left_out))
}

/// Puts the data files that come with scripts into `custom`, where there is nothing of their
/// name yet. A script goes on to write in them.
pub(super) fn bring_data<'a>(
    custom: &OpenFolder,
    scripts: impl Iterator<Item = &'a Files>,
) -> std::io::Result<()> {
    for file in scripts.flat_map(|files| &files.data) {
        let is_there = custom
            .entries()?
            .any(|entry| entry.name.eq_ignore_ascii_case(&file.path));
        if !is_there {
            custom.replace(&file.path, &file.contents)?;
        }
    }
    Ok(())
}

/// Links, and whatever else is neither file nor folder, stay behind, as does what is over the
/// limits: a script that finds no file of its own makes one. Nobody else writes in `to`, and it
/// is gone after the trial, so no file is brought to the disk by itself: scripts can have
/// thousands.
pub(super) fn copy_plain_files(
    from: &OpenFolder,
    to: &Path,
    levels: u32,
    left: &mut (u64, usize),
) -> std::io::Result<()> {
    for entry in from.entries()? {
        if left.1 == 0 {
            return Ok(());
        }
        left.1 -= 1;
        if entry.is_dir {
            if let Some(from) = from.folder(&entry.name).ok().filter(|_| levels > 0) {
                let to = to.join(&entry.name);
                std::fs::create_dir(&to)?;
                copy_plain_files(&from, &to, levels - 1, left)?;
            }
            continue;
        }
        let Some(name) = entry.name.to_str() else {
            continue;
        };
        if let Ok(Some(contents)) = from.read(name, left.0) {
            left.0 -= contents.len() as u64;
            std::fs::write(to.join(name), contents)?;
        }
    }
    Ok(())
}

/// `None` for a server that came up.
fn what_went_wrong(ended: &Ended) -> Option<String> {
    let how = match ended.end {
        End::Passed => return None,
        End::Exited(_) => "it ended while it started",
        End::TooLong => "it did not come to an end with starting in time",
        End::PrintedTooMuch => "it printed without an end",
    };
    let nothing = "The server did not start with these scripts, and nothing was changed.";
    let of_the_owners = failures_of_the_owners(&ended.marked);
    let (name, error) = match blame(&ended.marked) {
        Some(blamed) => blamed,
        None => {
            let mut lines = ended.lines.iter().rev();
            let last = lines.find(|line| !line.trim().is_empty());
            let last = last.map(|line| format!(" The last that it said: {}", cut(line)));
            let last = last.unwrap_or_default();
            return Some(format!("{nothing} In the trial {how}.{last}"));
        }
    };
    let what = match (error, ended.end) {
        (Some(error), _) => format!("{name} failed: {}", cut(&error)),
        (None, End::Exited(_)) => format!("It ended while {name} was starting."),
        (None, End::PrintedTooMuch) => {
            format!("{name} printed without an end while it was starting.")
        }
        (None, _) => format!("{name} did not come to an end with starting in time."),
    };
    Some(if name == OWN {
        format!(
            "{nothing} The cause is none of them: {what} That file is for the owner of this host \
             to look at. In a trial it has no network, and can write only in the server's own \
             folders."
        )
    } else if let Some(before) = of_the_owners.first() {
        // It may miss something for that reason.
        format!(
            "{nothing} {what} Before that, {OWN} had failed: {}",
            cut(before)
        )
    } else {
        format!("{nothing} {what}")
    })
}

/// Which script stopped a server that printed `lines`, and its error if there was one.
///
/// The words are those of the loader. A script can print them too, and then blames another:
/// what comes of that is a wrong name in a message. An error of the owner's own scripts is not
/// counted, as a trial goes on after it.
fn blame(lines: &[String]) -> Option<(String, Option<String>)> {
    // A script may have printed something before it without a line break.
    let of_the_loader = |line: &'_ String| {
        line.find(MARK)
            .map(|at| line[at + MARK.len()..].to_string())
    };
    let said: Vec<_> = lines.iter().filter_map(of_the_loader).collect();
    let failed = said.iter().find_map(|said| {
        let (name, error) = said.strip_prefix("script ")?.split_once(" failed: ")?;
        Some((name.to_string(), Some(error.to_string())))
    });
    failed.or_else(|| {
        let last = said.last()?;
        let running = || Some(last.strip_prefix("running ")?.rsplit_once(" in ")?.0);
        let name = last.strip_prefix("loading ").or_else(running)?;
        Some((name.to_string(), None))
    })
}

fn cut(text: &str) -> String {
    let mut plain = text.chars().filter(|c| !c.is_control());
    let mut cut: String = plain.by_ref().take(LONGEST_ERROR).collect();
    if plain.next().is_some() {
        cut.push('…');
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blamed(lines: &[&str]) -> Option<(String, Option<String>)> {
        blame(
            &lines
                .iter()
                .map(|line| line.to_string())
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn the_script_that_stopped_the_trial_is_named() {
        let (a, b) = ("[Lerevar] loading a", "[Lerevar] loading b");
        let named =
            |name: &str, error: Option<&str>| Some((name.to_string(), error.map(str::to_string)));
        assert_eq!(
            blamed(&["x", a, "y", &format!("no end{b}"), "z"]),
            named("b", None)
        );
        assert_eq!(
            blamed(&[a, b, "[Lerevar] script a failed: no", "stack traceback:"]),
            named("a", Some("no"))
        );
        assert_eq!(
            blamed(&[
                a,
                "[Lerevar] all scripts loaded",
                "[Lerevar] running a in OnServerInit"
            ]),
            named("a", None)
        );
        assert_eq!(blamed(&[a, "[Lerevar] all scripts loaded"]), None);
        let own = format!("[Lerevar] running {OWN} in OnServerInit");
        assert_eq!(blamed(&[&own]), named(OWN, None));
        let failed = format!("[Lerevar] {OWN} failed: no network");
        assert_eq!(blamed(&[&failed, a]), named("a", None));
        assert_eq!(blamed(&["loading a"]), None);
    }

    #[test]
    fn an_error_is_cut_and_has_no_control_characters() {
        let long = format!("\u{1b}[31m{}", "é".repeat(LONGEST_ERROR + 10));
        let cut = cut(&long);
        assert_eq!(cut.chars().count(), LONGEST_ERROR + 1);
        assert!(cut.starts_with("[31mé") && cut.ends_with('…'));
    }
}
