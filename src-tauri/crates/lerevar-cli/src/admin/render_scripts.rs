//! What `lerevar-cli admin scripts …` prints, for somebody who may never have seen a script:
//! what comes along, from when it counts, and what to do after a failure.

use std::collections::BTreeSet;
use std::io::Write;

use lerevar_core::admin::{
    AdminFoundScript, AdminFoundScripts, AdminScriptQuestion, AdminScriptSettings,
    AdminScriptSettingsKind, AdminScriptSourceState, AdminScriptSources, AdminScriptVersion,
    AdminServerScript, AdminServerScripts,
};
use lerevar_core::admin_client::host_words;
use lerevar_core::server_scripts::recipe::is_script_name;
use serde_json::{Map, Value};

type Out<'a> = &'a mut dyn Write;

macro_rules! say {
    ($out:expr, $($arg:tt)*) => {
        writeln!($out, $($arg)*).map_err(super::write_error)?
    };
}

pub const NO_SOURCES: &str = "The owner of this host has not allowed any scripts yet. They can do \
     that in a shell on the host, once:\n    lerevar-host scripts approve --suggested";

/// The day alone. A script's age is what counts.
fn day(time: &str) -> String {
    host_words(time.split('T').next().unwrap_or(time))
}

/// To the minute, as the host has it.
fn minute(time: &str) -> String {
    let time = host_words(time);
    match time.split_once('T') {
        Some((day, clock)) if clock.is_char_boundary(5) && clock.len() > 5 => {
            let zone = clock[5..].trim_start_matches(|c: char| ":.".contains(c) || c.is_numeric());
            let zone = match zone {
                "Z" | "+00:00" | "" => " UTC".to_string(),
                zone => format!(" ({zone})"),
            };
            format!("{day} {}{zone}", &clock[..5])
        }
        _ => time,
    }
}

fn short(commit: &str) -> String {
    host_words(commit).chars().take(10).collect()
}

/// `2022-04-02, 1.2 (0123456789)`
fn dated(date: &str, tag: Option<&str>, commit: &str) -> String {
    let tag = tag.map(|tag| format!(", {}", host_words(tag)));
    format!(
        "{}{} ({})",
        day(date),
        tag.unwrap_or_default(),
        short(commit)
    )
}

pub fn version(version: &AdminScriptVersion) -> String {
    let dated = dated(&version.date, version.tag.as_deref(), &version.commit);
    format!("{dated}  {}", host_words(&version.message))
}

fn command(address: &str, rest: &str) -> String {
    format!("    lerevar-cli admin --host {address} {rest}")
}

fn names<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let names: Vec<_> = names.into_iter().map(host_words).collect();
    names.join(", ")
}

/// What a server has.
pub fn scripts(has: &AdminServerScripts, address: &str, out: Out) -> Result<(), String> {
    if let Some(problem) = &has.problem {
        let script = host_words(&problem.script);
        say!(
            out,
            "The game stopped at {} because of {script}:",
            minute(&problem.at)
        );
        say!(out, "    {}", host_words(&problem.error));
        let can_go_back = has.to_go_back_to().is_some();
        let or_back = match can_go_back {
            true => ", or go back to the scripts from before",
            false => "",
        };
        say!(out, "Take the script out{or_back}:");
        // This is copied into a shell, and a hijacked host sends any name.
        if is_script_name(&script) {
            say!(
                out,
                "{}",
                command(address, &format!("scripts remove {script}"))
            );
        }
        if can_go_back {
            say!(out, "{}", command(address, "scripts back"));
        }
        say!(out, "and then restart the game:");
        say!(out, "{}", command(address, "restart"));
        say!(
            out,
            "To keep the scripts as they are, and only put this message away:"
        );
        say!(out, "{}\n", command(address, "scripts dismiss"));
    }

    if has.scripts.is_empty() {
        say!(
            out,
            "This server has no scripts that were added with Lerevar."
        );
    }
    for script in &has.scripts {
        one(script, out)?;
    }
    if has.own_files > 0 {
        say!(
            out,
            "\nThe owner has also put files into server/scripts/custom by hand: {}. Lerevar does \
             not touch them.",
            has.own_files
        );
    }

    if !has.earlier.is_empty() {
        say!(
            out,
            "\nChoices from before, which `scripts back <number>` brings back:"
        );
        for set in &has.earlier {
            let scripts = match set.scripts.is_empty() {
                true => "no scripts".to_string(),
                false => names(set.scripts.iter().map(String::as_str)),
            };
            let mark = match set.stopped_the_game {
                true => " (stopped the game)",
                false => "",
            };
            say!(
                out,
                "    {}  {} by {}: {scripts}{mark}",
                set.set,
                minute(&set.at),
                host_words(&set.by)
            );
            if let Some(why) = &set.cannot_go_back_because {
                say!(out, "        {}", host_words(why));
            }
        }
    }
    if let Some(newest) = has.world_copies.first() {
        say!(
            out,
            "\nThe host has a copy of the world from {}, before a change of scripts. The owner \
             can put it back.",
            minute(newest)
        );
    }
    if let Some(why) = &has.world_copy_problem {
        say!(out, "\n{}", host_words(why));
    }
    if !has.can_change {
        let why = has.cannot_change_because.as_deref();
        say!(
            out,
            "\nThe scripts cannot be changed. {}",
            host_words(why.unwrap_or_default())
        );
        if !has.scripts.is_empty() {
            say!(
                out,
                "All of them together can be taken out, and the server runs without any then:"
            );
            say!(out, "{}", command(address, "scripts remove --all"));
        }
    } else if has.scripts.is_empty() {
        say!(out, "What there is to add:");
        say!(out, "{}", command(address, "scripts available"));
    }
    if has.wait_for_restart {
        restart_is_due(address, out)?;
    }
    Ok(())
}

fn one(script: &AdminServerScript, out: Out) -> Result<(), String> {
    let version = dated(&script.date, script.tag.as_deref(), &script.commit);
    say!(out, "{}  {version}", host_words(&script.name));
    if !script.about.is_empty() {
        say!(out, "    {}", host_words(&script.about));
    }
    if !script.needed_by.is_empty() {
        let by = names(script.needed_by.iter().map(String::as_str));
        let goes = match script.added_unasked {
            true => ", and goes when nothing does any more",
            false => "",
        };
        say!(out, "    needed by {by}{goes}");
    }
    match script.newer {
        _ if !script.source_approved => say!(
            out,
            "    The owner no longer allows its source. It can stay with this version, also with \
             other settings. Once it is taken out, it cannot be added again."
        ),
        0 => {}
        1 => say!(out, "    There is a newer version."),
        newer => say!(out, "    There are {newer} newer versions."),
    }
    Ok(())
}

/// The scripts that a host finds in a source, beside those that Lerevar knows.
pub fn found(found: &AdminFoundScripts, source: &str, out: Out) -> Result<(), String> {
    let source = host_words(source);
    if found.scripts.is_empty() {
        say!(
            out,
            "The host finds no scripts in {source} that Lerevar does not know."
        );
    } else {
        say!(
            out,
            "Nobody at Lerevar has tried these scripts. The host has only read them. It tries what \
             you add before it counts.\n"
        );
    }
    for script in &found.scripts {
        say!(
            out,
            "{}  {}",
            host_words(&script.name),
            host_words(&script.file)
        );
        if let Some(recipe) = &script.recipe {
            if !recipe.about.is_empty() {
                say!(out, "    {}", host_words(&recipe.about));
            }
            if !recipe.needs.is_empty() {
                let needs = names(recipe.needs.iter().map(String::as_str));
                say!(out, "    needs {needs}");
            }
        } else {
            say!(
                out,
                "    {}",
                question(script, &source).replace('\n', "\n    ")
            );
        }
        if script.only_for_others {
            say!(
                out,
                "    Does nothing by itself. It comes along with a script that needs it."
            );
        }
        for note in &script.notes {
            say!(out, "    {}", host_words(note));
        }
    }
    if !found.left_out.is_empty() {
        say!(
            out,
            "\nFiles that the host does not take for scripts. If one of them is one all the same, \
             name it with --file:"
        );
    }
    for file in &found.left_out {
        say!(
            out,
            "    {}  {}",
            host_words(&file.file),
            host_words(&file.why)
        );
    }
    if found.cut {
        say!(
            out,
            "\nThere is more than the host reads, so some may be missing here."
        );
    }
    if !found.scripts.is_empty() {
        say!(out, "\nTo add one: scripts add <name> --source {source}");
    }
    Ok(())
}

/// What the host cannot find out about a script, and how to tell it.
pub fn question(script: &AdminFoundScript, source: &str) -> String {
    let (name, source) = (host_words(&script.name), host_words(source));
    // This is copied into a shell, and a hijacked host sends any name.
    let add = |rest: &str| match is_script_name(&name) {
        true => format!("\nscripts add {name} --source {source} {rest}"),
        false => String::new(),
    };
    match &script.question {
        Some(AdminScriptQuestion::WhichLine) => format!(
            "The host cannot find out how {name} is loaded. Its description may have a line with \
             `require`:{}",
            add("--line 'kanaBank = require(\"custom.kanaBank\")'")
        ),
        Some(AdminScriptQuestion::WhatItNeeds { maybe, lacks }) => {
            let maybe = names(maybe.iter().map(String::as_str));
            let lacks = names(lacks.iter().map(String::as_str));
            let maybe = match maybe.is_empty() {
                true => String::new(),
                false => format!(" It may need {maybe}."),
            };
            let lacks = match lacks.is_empty() {
                true => String::new(),
                false => format!(" It uses {lacks}, and the host does not know what that is."),
            };
            format!(
                "The host cannot find out which other scripts {name} needs.{maybe}{lacks} Say it \
                 with commas between the names, or \"\" for none:{}",
                add("--needs \"\"")
            )
        }
        Some(AdminScriptQuestion::CannotBeLoaded { why }) => {
            format!("{name} cannot be added. {}", host_words(why))
        }
        None => format!("The host does not say how {name} is loaded."),
    }
}

fn restart_is_due(address: &str, out: Out) -> Result<(), String> {
    say!(
        out,
        "\nThe game still runs with the scripts that it was started with. These count from its \
         next start on.\nA restart does that, and sends everybody who plays out:"
    );
    say!(out, "{}", command(address, "restart"));
    Ok(())
}

/// After a change: from when it counts.
fn counts_from(now: &AdminServerScripts, address: &str, out: Out) -> Result<(), String> {
    match now.wait_for_restart {
        true => restart_is_due(address, out),
        false => {
            say!(
                out,
                "\nThe game starts with these scripts the next time. No restart is due."
            );
            Ok(())
        }
    }
}

/// What the approved sources offer.
pub fn available(
    sources: &AdminScriptSources,
    has: &AdminServerScripts,
    out: Out,
) -> Result<(), String> {
    if sources.sources.is_empty() {
        say!(out, "{NO_SOURCES}");
        return Ok(());
    }
    for source in &sources.sources {
        say!(out, "{}", host_words(&source.address));
        let state = match source.state {
            AdminScriptSourceState::Ready => None,
            AdminScriptSourceState::Fetching => Some("The host is getting its scripts just now."),
            AdminScriptSourceState::Failed => Some("The host could not look for news there."),
            AdminScriptSourceState::Rewritten => Some(
                "Its history is no longer the one that the owner allowed. The host keeps to what \
                 it has until the owner decides.",
            ),
        };
        if let Some(state) = state {
            say!(out, "    {state}");
        }
        if let Some(error) = &source.error {
            say!(out, "    {}", host_words(error));
        }
        for script in &source.scripts {
            let name = host_words(&script.recipe.name);
            let is_there = has.scripts.iter().any(|one| one.name == script.recipe.name);
            let is_there = if is_there {
                "  (this server has it)"
            } else {
                ""
            };
            say!(out, "  {name}{is_there}");
            if !script.recipe.about.is_empty() {
                say!(out, "    {}", host_words(&script.recipe.about));
            }
            if let Some(version) = &script.version {
                let tried = match version.tried {
                    true => ", tried with TES3MP by those who make Lerevar",
                    false => "",
                };
                say!(
                    out,
                    "    {}{tried}",
                    dated(&version.date, version.tag.as_deref(), &version.commit)
                );
            }
            if !script.brings.is_empty() {
                let brings = names(script.brings.iter().map(String::as_str));
                say!(out, "    Also adds {brings}, which it needs.");
            }
            if !script.lacks.is_empty() {
                let lacks = names(script.lacks.iter().map(String::as_str));
                say!(
                    out,
                    "    Cannot be added: the owner has not allowed the source of {lacks}."
                );
            }
        }
    }
    say!(out, "\n`scripts add <name>` adds one.");
    Ok(())
}

pub fn added(
    name: &str,
    chosen: &AdminScriptVersion,
    before: &AdminServerScripts,
    now: &AdminServerScripts,
    address: &str,
    out: Out,
) -> Result<(), String> {
    let had = |name: &str| before.scripts.iter().any(|one| one.name == name);
    let what = match had(name) {
        true => "now has this version",
        false => "is added",
    };
    let version = dated(&chosen.date, chosen.tag.as_deref(), &chosen.commit);
    say!(
        out,
        "The server starts with these scripts. {name} {what}: {version}"
    );
    let new = now.scripts.iter().map(|one| one.name.as_str());
    let along: Vec<_> = new.filter(|one| *one != name && !had(one)).collect();
    if !along.is_empty() {
        say!(out, "Also added, since it needs them: {}", names(along));
    }
    counts_from(now, address, out)?;
    say!(
        out,
        "\nA trial does not show everything. If the game stops because of a script, `scripts` \
         says so, and `scripts back` takes the change back."
    );
    Ok(())
}

pub fn removed(
    name: &str,
    leaving: &BTreeSet<&str>,
    before: &AdminServerScripts,
    now: &AdminServerScripts,
    address: &str,
    out: Out,
) -> Result<(), String> {
    say!(out, "{name} is taken out.");
    let others: Vec<_> = leaving
        .iter()
        .filter(|one| **one != name)
        .copied()
        .collect();
    if !others.is_empty() {
        say!(out, "So is what needs it: {}", names(others));
    }
    let is_there = |name: &str| now.scripts.iter().any(|one| one.name == name);
    let had = before.scripts.iter().map(|one| one.name.as_str());
    let unneeded: Vec<_> = had
        .filter(|one| !leaving.contains(one) && !is_there(one))
        .collect();
    if !unneeded.is_empty() {
        say!(
            out,
            "So is what nothing needs any more: {}",
            names(unneeded)
        );
    }
    say!(
        out,
        "What it has done to the world stays, and so do the files that it has written."
    );
    counts_from(now, address, out)
}

pub fn all_removed(
    before: &AdminServerScripts,
    now: &AdminServerScripts,
    address: &str,
    out: Out,
) -> Result<(), String> {
    let had = before.scripts.iter().map(|one| one.name.as_str());
    say!(out, "All scripts are taken out: {}", names(had));
    say!(
        out,
        "What they have done to the world stays, and so do the files that they have written."
    );
    counts_from(now, address, out)
}

pub fn taken_back(
    to: u32,
    now: &AdminServerScripts,
    address: &str,
    out: Out,
) -> Result<(), String> {
    let scripts = match now.scripts.is_empty() {
        true => "no scripts".to_string(),
        false => names(now.scripts.iter().map(|one| one.name.as_str())),
    };
    say!(
        out,
        "The choice {to} is back, with the settings from then: {scripts}"
    );
    say!(out, "What scripts have done to the world stays.");
    counts_from(now, address, out)
}

pub fn dismissed(out: Out) -> Result<(), String> {
    say!(
        out,
        "The message is put away. The scripts are as they were."
    );
    Ok(())
}

/// One line for a value, whatever is in it.
fn shown(value: &Value) -> String {
    match value {
        Value::String(text) if !text.is_empty() => host_words(text),
        value => host_words(&value.to_string()),
    }
}

pub fn settings(
    name: &str,
    settings: &AdminScriptSettings,
    address: &str,
    out: Out,
) -> Result<(), String> {
    if settings.kind == AdminScriptSettingsKind::None || settings.entries.is_empty() {
        say!(
            out,
            "{name} has nothing that can be set here. What it has can only be changed in its code."
        );
        return Ok(());
    }
    for entry in &settings.entries {
        let default = match entry.value == entry.default {
            true => String::new(),
            false => format!("  (it comes with {})", shown(&entry.default)),
        };
        say!(
            out,
            "{} = {}{default}",
            host_words(&entry.key),
            shown(&entry.value)
        );
        if let Some(explanation) = &entry.explanation {
            say!(out, "    {}", host_words(explanation));
        }
    }
    if !settings.dropped.is_empty() {
        say!(
            out,
            "\nSet for an earlier version, and gone with this one: {}",
            names(settings.dropped.iter().map(String::as_str))
        );
    }
    say!(out, "\nTo change one or more of them:");
    say!(
        out,
        "{}",
        command(
            address,
            &format!("scripts settings {name} set '<key>=<value>'")
        )
    );
    Ok(())
}

pub fn set(
    name: &str,
    values: &Map<String, Value>,
    now: &AdminServerScripts,
    address: &str,
    out: Out,
) -> Result<(), String> {
    say!(out, "The server starts with these settings of {name}:");
    for (key, value) in values {
        say!(out, "    {} = {}", host_words(key), shown(value));
    }
    counts_from(now, address, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_shown_to_the_minute_with_its_zone() {
        for (time, text) in [
            ("2026-12-24T21:04:05.123Z", "2026-12-24 21:04 UTC"),
            ("2026-12-24T21:04:05+00:00", "2026-12-24 21:04 UTC"),
            ("2026-12-24T21:04:05+01:00", "2026-12-24 21:04 (+01:00)"),
            ("yesterday", "yesterday"),
            ("T1", "T1"),
            ("aTéééé", "aTéééé"),
        ] {
            assert_eq!(minute(time), text);
        }
    }
}
