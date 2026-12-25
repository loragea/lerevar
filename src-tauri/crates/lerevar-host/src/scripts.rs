//! `lerevar-host scripts approve|list|withdraw|accept-rewritten|save-copies`.
//!
//! Which repositories co-admins may choose server scripts from. Only whoever has a shell
//! on the host says so: a co-admin's token that was stolen must not bring its own
//! programs. The daemon reads the list anew at each use, as it does with `admins.json`.
//!
//! What a command yields goes to stdout, and what it has to say about it to stderr.

use std::io::Write;
use std::path::Path;

use lerevar_core::admin::AdminScriptSourceState;
use lerevar_core::instance_data::resolve_package_data_dir;
use lerevar_core::server_scripts::sources::{
    how_many_known, normalize_address, save_copies, suggested_sources, ScriptSources,
    USUAL_LIMIT_MB,
};

use crate::cli::{Cli, ScriptsAction, Sources};
use crate::{config, instance};

const WHAT_IT_MEANS: &str =
    "To approve a repository is to trust its author, and whoever gets into \
     the author's account, with what they publish now and later. Scripts are programs. They run in \
     the fence round the game server, which keeps them from the rest of this host.";

const WITHOUT_INTERNET: &str = "A host without internet takes copies that another machine has \
     fetched: run `lerevar-host scripts save-copies <folder> --suggested` there, bring the folder \
     here, and run this command again with `--from <folder>`.";

pub fn run(cli: &Cli, action: &ScriptsAction) -> Result<i32, String> {
    let (mut out, mut notes) = (std::io::stdout(), std::io::stderr());
    // The one that needs no host.
    if let ScriptsAction::SaveCopies { folder, sources } = action {
        return save(folder, sources, &mut out, &mut notes);
    }
    let resolved = config::resolve_and_load_config(cli.config.as_deref())?;
    let instance = instance::select_owned_instance(&resolved.config, cli.instance.as_deref())?;
    let data_dir = resolve_package_data_dir(instance);
    is_the_right_user(&data_dir)?;
    if resolved.config.game_server_fence == Some(serde_json::Value::Bool(false)) {
        say(
            &mut notes,
            "The config of this host has \"gameServerFence\": false. As long as it has, no server \
             takes scripts from co-admins.",
        )?;
    }
    execute(
        &ScriptSources::of_host(&data_dir),
        action,
        &mut out,
        &mut notes,
    )
}

/// What root writes there the daemon cannot read.
#[cfg(target_os = "linux")]
fn is_the_right_user(data_dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt as _;

    let owner = |path: &Path| std::fs::metadata(path).map(|meta| meta.uid());
    match (owner(Path::new("/proc/self")), owner(data_dir)) {
        (Ok(0), Ok(theirs)) if theirs != 0 => Err(format!(
            "Run this as the user of the daemon, which could not read what root writes: put `sudo \
             -u '#{theirs}'` in front of it, or `sudo -u lerevar` where the package made that user."
        )),
        _ => Ok(()),
    }
}

#[cfg(not(target_os = "linux"))]
fn is_the_right_user(_: &Path) -> Result<(), String> {
    Ok(())
}

fn say(to: &mut dyn Write, line: &str) -> Result<(), String> {
    writeln!(to, "{line}").map_err(|error| format!("Failed to write output: {error}"))
}

fn addresses(sources: &Sources) -> Vec<String> {
    if sources.suggested {
        suggested_sources()
    } else {
        sources.addresses.clone()
    }
}

fn execute(
    sources: &ScriptSources,
    action: &ScriptsAction,
    out: &mut dyn Write,
    notes: &mut dyn Write,
) -> Result<i32, String> {
    match action {
        ScriptsAction::Approve {
            sources: which,
            from,
        } => approve(sources, which, from.as_deref(), out, notes),
        ScriptsAction::List => list(sources, out, notes),
        ScriptsAction::Withdraw { address } => {
            if !sources.withdraw(address)? {
                return Err(format!(
                    "{address} is not approved. `lerevar-host scripts list` shows what is."
                ));
            }
            say(
                notes,
                &format!(
                    "{address} is no longer approved, and its copy is deleted. A server that has a \
                     script from it keeps that until a co-admin takes it out."
                ),
            )?;
            Ok(0)
        }
        ScriptsAction::AcceptRewritten { address } => {
            let address = sources.accept_rewritten(address)?;
            say(
                notes,
                &format!(
                    "Co-admins can choose from what {address} has now. The versions from before \
                     stay as well."
                ),
            )?;
            Ok(0)
        }
        ScriptsAction::SaveCopies {
            folder,
            sources: which,
        } => save(folder, which, out, notes),
    }
}

fn approve(
    sources: &ScriptSources,
    which: &Sources,
    from: Option<&Path>,
    out: &mut dyn Write,
    notes: &mut dyn Write,
) -> Result<i32, String> {
    let before = sources.approvals()?;
    let from = from.map(|folder| {
        let folder = folder.canonicalize().ok().filter(|folder| folder.is_dir());
        folder.ok_or("--from names no folder that this user can read.")
    });
    let from = from.transpose()?;
    say(notes, WHAT_IT_MEANS)?;
    let addresses = addresses(which);
    let mut done = 0;
    for address in &addresses {
        match sources.approve(address, which.limit, from.as_deref()) {
            Ok(address) => {
                done += 1;
                say(out, &format!("{address}  {}", known(&address)))?;
            }
            Err(not_done) => {
                let kept = normalize_address(address).unwrap_or_default();
                let mut before = before.iter();
                let was_approved = before.any(|source| source.address.eq_ignore_ascii_case(&kept));
                let state = match was_approved {
                    true => "Still approved, and not brought up to date",
                    false => "NOT approved",
                };
                say(notes, &format!("{state}: {address}\n  {not_done}"))?;
                if not_done.for_all {
                    if from.is_none() {
                        say(notes, WITHOUT_INTERNET)?;
                    }
                    break;
                }
            }
        }
    }
    let at_once = match done {
        0 => "",
        _ => " Co-admins see it at once.",
    };
    say(
        notes,
        &format!("{done} of {} done.{at_once}", addresses.len()),
    )?;
    Ok(if done == addresses.len() { 0 } else { 1 })
}

fn known(address: &str) -> String {
    match how_many_known(address) {
        0 => "none of the scripts on Lerevar's own list".to_string(),
        1 => "1 script on Lerevar's own list".to_string(),
        many => format!("{many} scripts on Lerevar's own list"),
    }
}

fn list(
    sources: &ScriptSources,
    out: &mut dyn Write,
    notes: &mut dyn Write,
) -> Result<i32, String> {
    let listed = sources.states()?;
    if listed.is_empty() {
        say(
            notes,
            "No repository is approved, so co-admins can choose no server scripts. Approve those \
             on Lerevar's own list with: lerevar-host scripts approve --suggested",
        )?;
        return Ok(0);
    }
    let limits = sources.approvals()?;
    say(
        out,
        &format!(
            "{:<10}  {:<20}  {:>7}  ADDRESS",
            "STATE", "FETCHED", "LIMIT"
        ),
    )?;
    for source in listed {
        let state = match source.state {
            AdminScriptSourceState::Ready => "ready",
            AdminScriptSourceState::Fetching => "fetching",
            AdminScriptSourceState::Failed => "FAILED",
            AdminScriptSourceState::Rewritten => "REWRITTEN",
        };
        let fetched = source.fetched_at.as_deref().unwrap_or("never");
        let limit = limits.iter().find(|limit| limit.address == source.address);
        let limit = limit.and_then(|limit| limit.limit_mb);
        let limit = format!("{} MB", limit.unwrap_or(USUAL_LIMIT_MB));
        say(
            out,
            &format!("{state:<10}  {fetched:<20}  {limit:>7}  {}", source.address),
        )?;
        if let Some(error) = source.error {
            say(notes, &format!("  {error}"))?;
        }
        if source.state == AdminScriptSourceState::Rewritten {
            say(
                notes,
                &format!(
                    "  Look at {} in a browser. If it is still the author's, run: lerevar-host \
                     scripts accept-rewritten {}",
                    source.address, source.address
                ),
            )?;
        }
    }
    Ok(0)
}

fn save(
    folder: &Path,
    which: &Sources,
    out: &mut dyn Write,
    notes: &mut dyn Write,
) -> Result<i32, String> {
    let mut written = Ok(());
    let all_well = save_copies(folder, &addresses(which), which.limit, |address, saved| {
        let said = match saved {
            Ok(file) => say(out, &format!("{address}  {}", file_name(file))),
            Err(why) => say(notes, &format!("NOT saved: {address}\n  {why}")),
        };
        written = std::mem::replace(&mut written, Ok(())).and(said);
    })?;
    written?;
    if all_well {
        let what = match which.suggested {
            true => "--suggested",
            false => "<address>…",
        };
        say(
            notes,
            &format!(
                "Bring {} to the host. There, as the user of the daemon: lerevar-host scripts \
                 approve {what} --from <folder>",
                folder.display()
            ),
        )?;
    }
    Ok(if all_well { 0 } else { 1 })
}

fn file_name(file: &Path) -> String {
    let name = file.file_name().unwrap_or(file.as_os_str());
    name.to_string_lossy().into_owned()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::cli::Command;
    use clap::Parser;
    use lerevar_core::process_manager::{Fence, FenceSettings};
    use lerevar_core::server_scripts::sources::file_in;

    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(label: &str) -> Scratch {
        let name = format!("lerevar-host-scripts-{label}-{}", std::process::id());
        let dir = std::env::temp_dir().canonicalize().unwrap().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    /// Runs what follows `lerevar-host scripts`, and returns its code, stdout and stderr.
    fn call(host: &Scratch, words: &[&str]) -> (Result<i32, String>, String, String) {
        let words = ["lerevar-host", "scripts"].iter().chain(words);
        let Some(Command::Scripts { action }) = Cli::try_parse_from(words).unwrap().command else {
            panic!("another command");
        };
        let (mut out, mut notes) = (Vec::new(), Vec::new());
        let sources = ScriptSources::of_host(&host.0.join("data"));
        let code = execute(&sources, &action, &mut out, &mut notes);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (code, text(out), text(notes))
    }

    const ADDRESS: &str = "https://github.com/tes3mp-scripts/DataManager";

    /// The way of an owner whose host has no internet.
    #[test]
    fn an_owner_approves_lists_and_withdraws() {
        let fence = Fence::try_out(Some(FenceSettings::default()));
        if let Some(why) = fence.why_not() {
            assert!(std::env::var_os("CI").is_none(), "{why}");
            let _ = writeln!(std::io::stderr(), "SKIPPED, not tested here: {why}");
            return;
        }
        let host = scratch("way");
        let folder = host.0.join("copies");
        std::fs::create_dir_all(&folder).unwrap();
        let script = r#"
            git init -q -b main . && echo 1 > main.lua && git add . && git commit -q -m one &&
            git bundle create -q "$1" --branches
        "#;
        let mut git = std::process::Command::new("sh");
        git.args(["-c", script, "sh"])
            .arg(file_in(&folder, ADDRESS));
        let author = host.0.join("author");
        std::fs::create_dir_all(&author).unwrap();
        git.current_dir(author)
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        for who in ["AUTHOR", "COMMITTER"] {
            git.env(format!("GIT_{who}_NAME"), "Ada");
            git.env(format!("GIT_{who}_EMAIL"), "ada@example.org");
        }
        assert!(git.status().unwrap().success());

        let (code, out, notes) = call(&host, &["list"]);
        assert_eq!((code, out.as_str()), (Ok(0), ""));
        assert!(notes.contains("approve --suggested"), "{notes}");

        let from = folder.to_str().unwrap();
        let (code, out, notes) = call(&host, &["approve", ADDRESS, "--from", from]);
        assert_eq!(code, Ok(0), "{notes}");
        assert!(out.starts_with(ADDRESS), "{out}");
        assert!(notes.contains("trust its author"), "{notes}");
        // One of them is in the folder, and each of the others is named.
        let (code, out, notes) = call(&host, &["approve", "--suggested", "--from", from]);
        assert_eq!((code, out.lines().count()), (Ok(1), 1));
        assert_eq!(
            notes.matches("NOT approved").count(),
            suggested_sources().len() - 1
        );

        // Written otherwise it is the same one.
        let written = format!("{}.git", ADDRESS.to_lowercase());
        let empty = host.0.to_str().unwrap();
        let (code, _, notes) = call(&host, &["approve", &written, "--from", empty]);
        assert_eq!(code, Ok(1));
        assert!(notes.contains("Still approved"), "{notes}");

        let (code, out, _) = call(&host, &["list"]);
        assert_eq!((code, out.lines().count()), (Ok(0), 2));
        assert!(out.contains("ready") && out.contains("50 MB"), "{out}");

        assert!(call(&host, &["accept-rewritten", ADDRESS]).0.is_err());
        assert_eq!(call(&host, &["withdraw", ADDRESS]).0, Ok(0));
        assert!(call(&host, &["withdraw", ADDRESS]).0.is_err());
    }

    #[test]
    fn a_mistake_in_an_address_approves_nothing() {
        let host = scratch("typo");
        let (code, out, notes) = call(&host, &["approve", "github.com/Atkana/tes3mp-scripts"]);
        assert_eq!((code, out.as_str()), (Ok(1), ""));
        assert!(
            notes.contains("https://github.com/Atkana/tes3mp-scripts"),
            "{notes}"
        );
        for words in [
            &["approve"][..],
            &["approve", "https://a.org/b", "--suggested"],
            &["approve", "https://a.org/b", "--limit", "0"],
        ] {
            let words = ["lerevar-host", "scripts"].iter().chain(words);
            assert!(Cli::try_parse_from(words).is_err());
        }
    }
}
