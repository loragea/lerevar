//! What the routes do with a server's scripts.
//!
//! Whoever changes them holds [`ServerContext::admin_write_lock`]. The trial start takes
//! seconds, and only another change of the same server waits for it: the game goes on, and
//! may be started and stopped meanwhile.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::Serialize;

use super::choice::Given;
use super::trial::{excuse_the_owners, try_out, Run};
use super::{settings, Files, Set, SetScript, Sets, STOPPED_THE_GAME, VERSION};
use crate::admin::{
    AdminScriptSet, AdminScriptSettingsKind, AdminScriptsBack, AdminScriptsChange,
    AdminServerScript, AdminServerScripts, ADMIN_SCRIPTS_EVENT,
};
use crate::game_server;
use crate::instance_setup::{instance_tes3mp_dir, server_home};
use crate::lerevar_server::state::ServerContext;
use crate::process_manager::Limits;
use crate::reporter::emit_event;
use crate::server_scripts::problem::{forget_problem, problem};
use crate::server_scripts::worlds::world_copies;

/// Why the scripts stay as they are, in a sentence for the co-admin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotChanged {
    pub reason: Reason,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    BadRequest,
    /// The version, the source or the earlier set.
    NotThere,
    /// Two scripts collide, the trial start failed, or this host takes none.
    NotNow,
    /// Somebody has changed the scripts since the co-admin saw them.
    AnotherCounts,
    NoRoom,
    Failed,
}

impl NotChanged {
    pub(super) fn new(reason: Reason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

impl From<std::io::Error> for NotChanged {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::new(
                Reason::NoRoom,
                "The host's disk has no room for these scripts. Nothing was changed.",
            ),
            _ => Self::new(
                Reason::Failed,
                format!("The host cannot write the scripts: {error}. Nothing was changed."),
            ),
        }
    }
}

/// A server, and where it is.
#[derive(Clone, Copy)]
pub(crate) struct Server<'a> {
    pub ctx: &'a ServerContext,
    pub instance_root: &'a Path,
    pub data_dir: &'a Path,
}

/// For the journal, as the line of the request does not say which scripts it was about.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminScriptsEvent<'a> {
    admin: &'a str,
    set: u32,
    /// Each with its commit.
    scripts: Vec<String>,
}

impl Server<'_> {
    pub(super) fn sets(&self) -> Sets {
        Sets::of(self.data_dir)
    }

    /// Why this host starts no server with scripts, and what its owner can do about it.
    fn why_none(&self) -> Option<String> {
        let ctx = self.ctx;
        let manager = match (&ctx.process_manager, &ctx.approved_scripts) {
            (Some(manager), Some(_)) => manager,
            _ => return Some("Only the servers of a lerevar-host take scripts.".to_string()),
        };
        if !ctx.game_server.is_supervising() {
            let why = "This host serves mods and runs no game server (--sync-only), so it takes \
                       no scripts.";
            return Some(why.to_string());
        }
        let why = manager.fence().why_not()?;
        Some(format!(
            "Server scripts run only in a fence, and this host has none. {why}"
        ))
    }

    fn approved(&self) -> Vec<String> {
        let sources = self.ctx.approved_scripts.as_ref();
        sources
            .map(|sources| sources.approved())
            .unwrap_or_default()
    }

    /// Why nobody can go back to this set: the owner has withdrawn the approval of a source of
    /// it. What the server has now anyway can stay.
    fn withdrawn_from(&self, set: &Set, current: Option<&Set>) -> Option<String> {
        let approved = self.ctx.approved_scripts.as_ref()?.approved();
        let is_here = |script: &SetScript| {
            let here = |other: &SetScript| {
                let (one, other_one) = (&script.recipe, &other.recipe);
                (&one.source, &one.path, &script.commit)
                    == (&other_one.source, &other_one.path, &other.commit)
            };
            current.is_some_and(|current| current.scripts.iter().any(here))
        };
        let mut withdrawn = BTreeMap::<&str, Vec<&str>>::new();
        for script in &set.scripts {
            let recipe = &script.recipe;
            if !approved.contains(&recipe.source) && !is_here(script) {
                withdrawn
                    .entry(&recipe.source)
                    .or_default()
                    .push(&recipe.name);
            }
        }
        if withdrawn.is_empty() {
            return None;
        }
        let from = withdrawn
            .iter()
            .map(|(source, names)| format!("{} from {source}", names.join(", ")));
        let from: Vec<_> = from.collect();
        let sources: Vec<_> = withdrawn.into_keys().collect();
        Some(format!(
            "This choice has scripts from where the owner of this host no longer allows any: {}. \
             The owner can allow it again in a shell on the host with: lerevar-host scripts \
             approve {}",
            from.join("; "),
            sources.join(" ")
        ))
    }

    fn refuse_outdated(&self, seen: u32, current: Option<&Set>) -> Result<(), NotChanged> {
        if current.map_or(0, |set| set.number) == seen {
            return Ok(());
        }
        Err(NotChanged::new(
            Reason::AnotherCounts,
            "The scripts are not the ones you last read; somebody has changed them since. Nothing \
             was done. Read them again first.",
        ))
    }

    /// Nothing is guessed about a list that cannot be read. The next choice writes it anew.
    pub(super) fn current(&self) -> Option<Set> {
        self.sets().current().unwrap_or_else(|error| {
            log::error!("{}{error}", self.ctx.log_label);
            None
        })
    }

    /// Lets a set of `scripts` count from the next start of the game on.
    fn count(
        &self,
        made: &super::Unfinished,
        scripts: Vec<SetScript>,
        by: &str,
    ) -> Result<(), NotChanged> {
        let named = |script: &SetScript| format!("{}@{}", script.recipe.name, script.commit);
        let names = scripts.iter().map(named).collect();
        let set = Set {
            version: VERSION,
            // It gets its own there.
            number: 0,
            at: Utc::now().to_rfc3339(),
            by: by.to_string(),
            scripts,
        };
        let set = self.sets().count(made, set)?;
        if let Err(error) = forget_problem(self.data_dir) {
            log::error!("{}{error}", self.ctx.log_label);
        }
        let event = AdminScriptsEvent {
            admin: by,
            set,
            scripts: names,
        };
        emit_event(&*self.ctx.sink, ADMIN_SCRIPTS_EVENT, &event);
        Ok(())
    }
}

/// `GET /admin/scripts`.
pub(crate) fn show(server: Server) -> AdminServerScripts {
    let sets = server.sets();
    let current = server.current();
    let number = current.as_ref().map_or(0, |set| set.number);
    let (by, at) = current
        .as_ref()
        .map(|set| (set.by.clone(), set.at.clone()))
        .unzip();
    let has = current.as_ref().map(|set| &*set.scripts);
    let has = has.unwrap_or_default();
    let approved = server.approved();
    let sources = server.ctx.approved_scripts.as_ref();
    let because = server.why_none().or_else(|| {
        // Those that are there can still be taken out.
        (approved.is_empty() && has.is_empty()).then(|| {
            "The owner of this host has not allowed any scripts yet. They can do so on the host \
             with: lerevar-host scripts approve --suggested"
                .to_string()
        })
    });

    let scripts = has.iter().map(|script| {
        let SetScript { recipe, commit, .. } = script;
        let source_approved = approved.contains(&recipe.source);
        let needing = has
            .iter()
            .filter(|other| other.recipe.needs.contains(&recipe.name));
        let newer = sources.filter(|_| source_approved);
        AdminServerScript {
            name: recipe.name.clone(),
            source: recipe.source.clone(),
            path: recipe.path.clone(),
            commit: commit.clone(),
            date: script.date.clone(),
            tag: script.tag.clone(),
            about: recipe.about.clone(),
            needed_by: needing.map(|other| other.recipe.name.clone()).collect(),
            added_unasked: script.added_unasked,
            newer: newer.map_or(0, |sources| {
                sources.newer(&recipe.source, commit, &recipe.path)
            }),
            source_approved,
            settings: current
                .as_ref()
                .map_or(AdminScriptSettingsKind::None, |set| {
                    sets.settings_kind(set, script)
                }),
        }
    });
    let earlier = sets.numbers().into_iter().filter(|other| *other != number);
    let earlier = earlier.filter_map(|number| {
        let set = sets.read(number).ok()?;
        Some(AdminScriptSet {
            cannot_go_back_because: server.withdrawn_from(&set, current.as_ref()),
            set: set.number,
            at: set.at,
            by: set.by,
            scripts: set
                .scripts
                .into_iter()
                .map(|script| script.recipe.name)
                .collect(),
            stopped_the_game: sets.has_stopped_the_game(number),
        })
    });
    let copies = world_copies(server.data_dir);
    let started = game_server::started_with_scripts(server.ctx);
    AdminServerScripts {
        can_change: because.is_none(),
        cannot_change_because: because,
        set: number,
        by,
        at,
        wait_for_restart: started.is_some_and(|started| started != number),
        own_files: own_files(server.instance_root),
        scripts: scripts.collect(),
        earlier: earlier.collect(),
        problem: problem(server.data_dir, number),
        world_copies: copies.from,
        world_copy_problem: copies.problem,
    }
}

/// `POST /admin/scripts`: tries the scripts and has them count from the next start of the
/// game on.
pub(crate) fn change_scripts(
    server: Server,
    change: &AdminScriptsChange,
    by: &str,
) -> Result<AdminServerScripts, NotChanged> {
    let current = server.current();
    server.refuse_outdated(change.set, current.as_ref())?;
    let sets = server.sets();
    sets.clear_left_behind();
    if change.scripts.is_empty() {
        // Also on a host that has no fence any more, where the server would not start with
        // those that it has.
        let made = sets.make()?;
        made.write(&[])?;
        server.count(&made, Vec::new(), by)?;
        return Ok(show(server));
    }

    let ctx = server.ctx;
    let (None, Some(sources), Some(manager)) = (
        server.why_none(),
        &ctx.approved_scripts,
        &ctx.process_manager,
    ) else {
        return Err(server.takes_none());
    };
    let given = Given {
        sets: &sets,
        current: current.as_ref(),
        sources: &**sources,
        instance_root: server.instance_root,
    };
    let mut scripts = given.choose(&change.scripts)?;
    let changes = settings::begin(&mut scripts, current.as_ref(), &change.scripts)?;
    let made = sets.make()?;
    made.write(&scripts)?;
    let run = |scripts: &[(SetScript, Files)], run| {
        let fence = manager.fence();
        let limits = Limits::default();
        try_out(fence, server.instance_root, &made, scripts, run, limits)
    };
    // Each script makes the settings file of its version.
    let first = run(&scripts, Run::WithoutSettings)?;
    let constants = |scripts: &[(SetScript, Files)]| {
        let constants = scripts.iter().map(|(script, _)| &script.settings.constants);
        constants.cloned().collect::<Vec<_>>()
    };
    let tried = constants(&scripts);
    let files = settings::after_first_run(
        server,
        current.as_ref(),
        changes,
        &mut scripts,
        &first.custom,
        &first.said,
    )?;
    if constants(&scripts) != tried {
        std::fs::remove_dir_all(made.set())?;
        made.write(&scripts)?;
    }
    // The one that is as the server will be.
    let said = match first.left_out_settings || !files.is_empty() {
        true => run(&scripts, Run::With(&files))?.said,
        false => first.said,
    };
    let make_before = || {
        let has = current.as_ref().map(|set| with_files(&sets, set));
        let has = has.transpose()?.unwrap_or_default();
        let before = sets.make()?;
        before.write(&has)?;
        Ok((before, has))
    };
    let (fence, limits) = (manager.fence(), Limits::default());
    excuse_the_owners(fence, server.instance_root, &said, make_before, limits)?;
    made.write_settings(&files)?;
    let scripts = scripts.into_iter().map(|(script, _)| script).collect();
    server.count(&made, scripts, by)?;
    Ok(show(server))
}

impl Server<'_> {
    fn takes_none(&self) -> NotChanged {
        NotChanged::new(Reason::NotNow, self.why_none().unwrap_or_default())
    }
}

/// `POST /admin/scripts/back`: an earlier set counts again, as a new one. Nothing is tried, so
/// that nothing stands between a co-admin and what worked.
pub(crate) fn take_back(
    server: Server,
    back: &AdminScriptsBack,
    by: &str,
) -> Result<AdminServerScripts, NotChanged> {
    let current = server.current();
    server.refuse_outdated(back.set, current.as_ref())?;
    let sets = server.sets();
    let set = sets.read(back.to).map_err(|error| {
        log::warn!("{}{error}", server.ctx.log_label);
        let message = format!(
            "The host has no scripts of the number {} any more.",
            back.to
        );
        NotChanged::new(Reason::NotThere, message)
    })?;
    if !set.scripts.is_empty() && server.why_none().is_some() {
        return Err(server.takes_none());
    }
    if let Some(why) = server.withdrawn_from(&set, current.as_ref()) {
        let message = format!("Nothing was changed. {why}");
        return Err(NotChanged::new(Reason::NotThere, message));
    }
    sets.clear_left_behind();
    let made = sets.make()?;
    made.write(&with_files(&sets, &set)?)?;
    made.copy_settings(&sets, set.number)?;
    // They are the same scripts.
    if sets.has_stopped_the_game(back.to) {
        std::fs::write(made.set().join(STOPPED_THE_GAME), "")?;
    }
    server.count(&made, set.scripts, by)?;
    Ok(show(server))
}

fn with_files(sets: &Sets, set: &Set) -> Result<Vec<(SetScript, Files)>, NotChanged> {
    let scripts = set.scripts.iter().map(|script| {
        let files = sets.files(set.number, &script.recipe.name);
        Ok((script.clone(), files?))
    });
    let scripts: Result<_, String> = scripts.collect();
    scripts.map_err(|error| NotChanged::new(Reason::Failed, error))
}

/// `POST /admin/scripts/dismiss`.
pub(crate) fn dismiss_problem(server: Server) -> Result<AdminServerScripts, NotChanged> {
    forget_problem(server.data_dir).map_err(|error| NotChanged::new(Reason::Failed, error))?;
    Ok(show(server))
}

/// For a new server in `place`, which has nothing yet: the scripts that the one in `from` has
/// now, as its first set. Whoever calls this keeps them from being changed meanwhile.
pub(crate) fn copy_current_set(from: &Path, place: &Path, by: &str) -> Result<(), String> {
    let sets = Sets::of(from);
    let Some(set) = sets.current()?.filter(|set| !set.scripts.is_empty()) else {
        return Ok(());
    };
    let copy = || {
        let own = Sets::of(place);
        let made = own.make()?;
        made.write(&with_files(&sets, &set)?)?;
        made.copy_settings(&sets, set.number)?;
        let set = Set {
            at: Utc::now().to_rfc3339(),
            by: by.to_string(),
            ..set.clone()
        };
        own.count(&made, set)?;
        Ok::<_, NotChanged>(())
    };
    copy().map_err(|error| error.message)
}

/// How many files the owner has put into the server's own folder for scripts.
fn own_files(instance_root: &Path) -> u32 {
    const MOST_ENTRIES: u32 = 10_000;
    let home = server_home(&instance_tes3mp_dir(instance_root));
    let mut ahead: Vec<PathBuf> = home
        .map(|home| home.join("scripts/custom"))
        .into_iter()
        .collect();
    let (mut files, mut seen) = (0, 0);
    while let Some(folder) = ahead.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MOST_ENTRIES {
                return files;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => ahead.push(entry.path()),
                // As `.gitkeep`, which TES3MP brings.
                _ if entry.file_name().as_encoded_bytes().starts_with(b".") => {}
                _ => files += 1,
            }
        }
    }
    files
}
