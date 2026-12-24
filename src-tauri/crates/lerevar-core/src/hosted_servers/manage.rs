//! What co-admins do to the servers of a running host: see which there are, remove
//! one, take that back, and delete one for good. `making.rs` has how they make one.
//!
//! **One change at a time.** Whoever comes while another is under way is refused and
//! does not wait. Players, and changes to the mods of other servers, wait for none.
//!
//! **The list is written before anything is done** that it has to know of. So a host
//! that is stopped halfway starts again with what was asked for, or with what was.
//!
//! **What a name means is looked up in the list**, and a folder follows from a name
//! that has passed [`super::check_server_name`]. No request names a path.
//!
//! Everything here is blocking.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use chrono::{DateTime, SecondsFormat, Utc};

use super::deletion::{
    delete, may_go, refuse_mounts, Clock, MakingFolder, MayGo, Times, KEPT_DAYS,
};
use super::facts::{look_at, Facts, Folder};
use super::list::{own_folders, sort_out, Fate, ListedServer, ServerRecord};
use super::list_file::{ListFile, NoLock};
use super::name::check_server_name;
use super::{HostedServers, NotHosted, Others, Server};
use crate::admin::{
    instance_name_for_rebuild, AdminServer, AdminServerDeleted, AdminServerState, AdminServers,
};
use crate::game_server::{is_running, stop_for_good, wait_for_first_start};
use crate::instance_setup::{find_server_defaults_cfg, instance_tes3mp_dir};
use crate::lerevar_server::state::{log_label, ServerContext};
use crate::sync_host::deactivate_hosting;

/// What the host does with a server that core has no part in.
pub trait Runner: Send + Sync {
    /// Everything short of answering for the server and starting its game. What
    /// it has for itself, as its game port, is its own from then on. One that has just
    /// been made has a manifest that needs no building.
    fn make_ready(
        &self,
        server: &ListedServer,
        just_made: bool,
    ) -> Result<Arc<ServerContext>, String>;

    /// Has the game of a server that is ready run from now on. `false` when the host
    /// is ending, and then nothing was started.
    fn start(&self, ctx: Arc<ServerContext>) -> bool;

    /// The server `name` is not hosted any more, and its game port is free.
    fn forget(&self, name: &str);

    /// Whether the host is ending.
    fn is_ending(&self) -> bool;
}

/// The first server, which no co-admin can remove.
pub struct FirstServer {
    pub id: String,
    pub root: PathBuf,
    pub data_dir: PathBuf,
}

/// What it takes to change which servers a host has.
pub struct Management {
    pub(super) root_path: PathBuf,
    first: FirstServer,
    /// The UDP ports that the owner has opened for more servers.
    pub(super) game_ports: Option<RangeInclusive<u16>>,
    /// Files and folders of the host that no server's folder can have in it.
    kept: Vec<PathBuf>,
    pub(super) runner: Arc<dyn Runner>,
    pub(super) list: ListFile,
    pub(super) making: MakingFolder,
    clock: Clock,
    changing: Mutex<()>,
}

/// A change that was not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub why: Why,
    pub message: String,
    /// For a server that is too new to be deleted.
    pub deletable_from: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// What was asked for can never be.
    BadRequest,
    NoSuchServer,
    NotNow,
    HostIsEnding,
    /// The disk is full.
    NoRoom,
    /// The host could not do it.
    Failed,
}

impl Refusal {
    pub(super) fn new(why: Why, message: impl Into<String>) -> Self {
        Self {
            why,
            message: message.into(),
            deletable_from: None,
        }
    }

    pub(super) fn not_now(message: impl Into<String>) -> Self {
        Self::new(Why::NotNow, message)
    }

    pub(super) fn failed(message: impl Into<String>) -> Self {
        Self::new(Why::Failed, message)
    }

    pub(super) fn ending() -> Self {
        Self::new(Why::HostIsEnding, "The host is being stopped.")
    }
}

impl Management {
    /// `kept` is what the host has beside its servers and `root_path` may hold too:
    /// its config, its certificate, the app's instances, the game's own files.
    pub fn new(
        root_path: PathBuf,
        first: FirstServer,
        game_ports: Option<RangeInclusive<u16>>,
        kept: Vec<PathBuf>,
        runner: Arc<dyn Runner>,
    ) -> Self {
        Self {
            list: ListFile::in_folder(&root_path),
            making: MakingFolder::in_folder(&root_path),
            clock: Clock::start(),
            changing: Mutex::new(()),
            root_path,
            first,
            game_ports,
            kept,
            runner,
        }
    }

    /// Whether this host has a list of servers, or has had one.
    pub fn is_in_use(&self) -> bool {
        !matches!(self.making.exists(), Ok(false)) || self.list.exists()
    }

    /// Makes the list of servers this process's own, for as long as it runs. Then what
    /// an earlier one left half made or half deleted is its to clear away, which goes
    /// on after this has returned.
    pub fn lock_list(&self) -> Result<(), NoLock> {
        if !self.list.lock()? {
            return Ok(());
        }
        match self.making.left_behind() {
            Err(error) => log::error!("{error}"),
            Ok(left) if left.is_empty() => {}
            Ok(left) => {
                let making = self.making.clone();
                std::thread::spawn(move || {
                    for path in left {
                        match delete(&making, &path) {
                            Ok(()) => log::info!("Deleted {}, left behind", path.display()),
                            Err(error) => log::error!("{error}"),
                        }
                    }
                });
            }
        }
        Ok(())
    }

    pub(super) fn own_the_list(&self) -> Result<(), Refusal> {
        let locked = self.lock_list();
        locked.map_err(|error| Refusal::not_now(error.why()))
    }

    pub(super) fn sorted(&self, records: Vec<ServerRecord>) -> Vec<(ServerRecord, ListedServer)> {
        let sorted = sort_out(records.clone(), &self.root_path, &self.first.id);
        records.into_iter().zip(sorted).collect()
    }
}

/// A change under way, during which there is no other.
pub(super) struct Change<'a> {
    pub management: &'a Management,
    /// How many entries the list had.
    pub listed: usize,
    /// Every one of them that has its name to itself.
    pub entries: Vec<(ServerRecord, ListedServer)>,
    _alone: MutexGuard<'a, ()>,
}

impl Change<'_> {
    /// The entry that `name` means, which the daemon can make sense of.
    pub(super) fn find(
        &self,
        servers: &HostedServers,
        name: &str,
    ) -> Result<&ListedServer, Refusal> {
        let nobody = || {
            let message = format!("There is no server {name:?} on this host's list.");
            Err(Refusal::new(Why::NoSuchServer, message))
        };
        // A folder follows from it, so this does not rest on what the list says.
        if check_server_name(name).is_err() {
            return nobody();
        }
        let entry = self.entries.iter().find(|(_, server)| server.name == name);
        match entry.map(|(_, server)| server) {
            None if servers.get(name).is_some() => Err(Refusal::not_now(off_the_list(name))),
            None => nobody(),
            Some(server) => match &server.fate {
                Fate::Refused(why) => Err(only_the_owner(name, why)),
                _ => Ok(server),
            },
        }
    }

    /// What stands against hosting `name` once it is not removed any more.
    fn refuse_to_host(&self, name: &str) -> Result<(), Refusal> {
        let mut records: Vec<_> = self.entries.iter().map(|entry| entry.0.clone()).collect();
        for record in &mut records {
            if record.name == name {
                record.removed_at = None;
            }
        }
        let then = self.management.sorted(records);
        match then.iter().find(|(_, server)| server.name == name) {
            Some((_, server)) => match &server.fate {
                Fate::Refused(why) => Err(only_the_owner(name, why)),
                _ => Ok(()),
            },
            None => Ok(()),
        }
    }
}

pub(super) fn off_the_list(name: &str) -> String {
    format!(
        "The host's owner has taken \"{name}\" out of the list of servers, and it runs until the \
         host is started again."
    )
}

fn only_the_owner(name: &str, why: &str) -> Refusal {
    Refusal::not_now(format!(
        "Only the host's owner can change \"{name}\", in its list of servers. {why}"
    ))
}

pub(super) fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

impl HostedServers {
    /// Begins a change, or says why there can be none now.
    pub(super) fn begin(&self) -> Result<Change<'_>, Refusal> {
        let management = self.management.as_ref().map_err(Refusal::not_now)?;
        if management.runner.is_ending() {
            return Err(Refusal::ending());
        }
        let alone = match management.changing.try_lock() {
            Ok(alone) => alone,
            // It guards nothing that a panic could have left half done.
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                return Err(Refusal::not_now(
                    "Another server is being made, renamed, removed, restored or deleted. Try \
                     again when that is done.",
                ))
            }
        };
        self.why_not_hosted()
            .map_or(Ok(()), |why| Err(Refusal::not_now(why)))?;
        // Not on a host without a list, so that a refusal leaves nothing there.
        if management.is_in_use() {
            management.own_the_list()?;
        }
        let records = management.list.records().map_err(Refusal::not_now)?;
        let mut entries = management.sorted(records);
        let listed = entries.len();
        entries.retain(|(_, server)| server.fate != Fate::NameTaken);
        Ok(Change {
            management,
            listed,
            entries,
            _alone: alone,
        })
    }

    fn why_not_hosted(&self) -> Option<&'static str> {
        match &*self.others.read().unwrap_or_else(PoisonError::into_inner) {
            Others::NotHosted(NotHosted::ListUnreadable) => Some(
                "The host could not read its list of servers when it started. Its owner repairs \
                 servers.json, says the host's log, and starts the host again.",
            ),
            Others::NotHosted(NotHosted::ByAnother) => Some(
                "Another lerevar-host has this host's list of servers. Its owner stops one of the \
                 two and starts the other again.",
            ),
            _ => None,
        }
    }

    /// Every server, and whether there can be another.
    pub(crate) fn list(&self) -> AdminServers {
        let mut servers = vec![self.describe_first()];
        let first_port = servers[0].game_port;
        let none = |why: String, servers| AdminServers {
            can_make: false,
            cannot_make_because: Some(why),
            free_ports: 0,
            servers,
        };
        let not_hosted = self.why_not_hosted().map(str::to_string);
        let (management, why_not) = match (&self.management, not_hosted) {
            (Err(why), _) => (None, Some(why.clone())),
            (Ok(management), why) => (Some(management), why),
        };
        let records = match management.filter(|_| why_not.is_none()) {
            Some(management) => management.list.records(),
            None => Ok(Vec::new()),
        };
        let (records, why_not) = match records {
            Ok(records) => (records, why_not),
            Err(error) => (Vec::new(), Some(error)),
        };

        let mut entries = management.map_or(Vec::new(), |management| management.sorted(records));
        entries.retain(|(_, server)| server.fate != Fate::NameTaken);
        let folders = entries
            .iter()
            .map(|(_, server)| (server.name.clone(), server.root.clone()));
        let facts = look_at(folders.collect());
        for (record, server) in &entries {
            servers.push(self.describe(record, server, facts.get(&server.name)));
        }
        servers.extend(self.describe_unlisted(&servers));

        let Some(management) = management else {
            return none(why_not.unwrap_or_default(), servers);
        };
        if let Some(why) = why_not {
            return none(why, servers);
        }
        let Some(range) = management.game_ports.clone() else {
            return none(NO_GAME_PORTS.to_string(), servers);
        };
        let ports = facts.values().filter_map(|facts| facts.game_port);
        let taken: Vec<_> = ports.chain(first_port).collect();
        let free = range.clone().filter(|port| !taken.contains(port)).count();
        if free == 0 {
            return none(no_port_left(&range), servers);
        }
        AdminServers {
            can_make: true,
            cannot_make_because: None,
            free_ports: free as u32,
            servers,
        }
    }

    fn describe_first(&self) -> AdminServer {
        let (id, root, data_dir) = match self.first.sync_host.lock() {
            Ok(host) => (
                host.hosting_instance_id.clone(),
                host.hosting_instance_root.clone(),
                host.hosting_data_dir.clone(),
            ),
            Err(_) => (None, None, None),
        };
        let id = id.unwrap_or_default();
        let settings = root.and_then(|root| {
            crate::instance_setup::read_tes3mp_server_settings(&instance_tes3mp_dir(&root)).ok()
        });
        AdminServer {
            display_name: data_dir.map_or(id.clone(), |dir| instance_name_for_rebuild(&dir, &id)),
            first: true,
            game_port: settings.map(|settings| settings.port),
            ..running("", &self.first)
        }
    }

    /// `facts` are missing when its folder has not answered.
    fn describe(
        &self,
        record: &ServerRecord,
        server: &ListedServer,
        facts: Option<&Facts>,
    ) -> AdminServer {
        let name = &server.name;
        let hosted = self.get(name);
        let may_go = self.may_be_deleted(record, server, &hosted, facts);
        let is_missing = facts.is_some_and(|facts| facts.folder == Folder::Missing);
        let own = match &hosted {
            Some(hosted) => describe_hosted(name, hosted),
            None => match &server.fate {
                Fate::Refused(why) => with_state(name, AdminServerState::Failed, Some(why.clone())),
                Fate::Removed => {
                    let error = is_missing.then(|| "Its folder is gone.".to_string());
                    with_state(name, AdminServerState::Removed, error)
                }
                Fate::ToHost | Fate::NameTaken => {
                    with_state(name, AdminServerState::NotStarted, None)
                }
            },
        };
        let error = facts
            .is_none()
            .then(|| "Its folder does not answer.".to_string());
        AdminServer {
            display_name: record.display_name.clone(),
            error: own.error.clone().or(error),
            game_port: facts.and_then(|facts| facts.game_port),
            created_at: record.created_at.clone(),
            created_by: record.created_by.clone(),
            removed_at: record.removed_at.as_ref().map(|at| match at.as_str() {
                Some(text) => text.to_string(),
                None => at.to_string(),
            }),
            removed_by: record.removed_by.clone(),
            deletable: may_go.is_some_and(|may| may.now)
                || (is_missing && may_go_unseen(&hosted, server)),
            deletable_from: may_go.map(|may| may.from.to_rfc3339_opts(SecondsFormat::Secs, true)),
            ..own
        }
    }

    /// Servers that run and that an owner has taken off the list meanwhile, or that
    /// the list cannot tell about.
    fn describe_unlisted(&self, listed: &[AdminServer]) -> Vec<AdminServer> {
        let others = self.others.read().unwrap_or_else(PoisonError::into_inner);
        let Others::Named(others) = &*others else {
            return Vec::new();
        };
        others
            .iter()
            .filter(|(name, _)| !listed.iter().any(|server| server.name == **name))
            .map(|(name, server)| describe_hosted(name, server))
            .collect()
    }

    /// When a server that has been removed and has a folder may be deleted for good.
    fn may_be_deleted(
        &self,
        record: &ServerRecord,
        server: &ListedServer,
        hosted: &Option<Server>,
        facts: Option<&Facts>,
    ) -> Option<MayGo> {
        let management = self.management.as_ref().ok()?;
        let facts = facts?;
        if hosted.is_some() || server.fate != Fate::Removed || facts.folder == Folder::Missing {
            return None;
        }
        let time = |text: Option<&str>| {
            let time = DateTime::parse_from_rfc3339(text?).ok()?;
            Some(time.with_timezone(&Utc))
        };
        let times = Times {
            created: time(record.created_at.as_deref()),
            removed: time(record.removed_at.as_ref().and_then(|at| at.as_str())),
            used: facts.last_used,
        };
        may_go(times, management.clock.now())
    }

    /// Stops a server. Its folder, its name and its game port stay.
    pub(crate) fn remove(&self, name: &str, by: &str) -> Result<AdminServer, Refusal> {
        let change = self.begin()?;
        let server = change.find(self, name)?;
        let list = &change.management.list;
        let ctx = match self.get(name) {
            Some(Server::Making { .. } | Server::Starting) => return Err(still_starting(name)),
            Some(Server::Hosted { ctx, .. }) => Some(ctx),
            None if server.fate == Fate::Removed => return self.entry(change.management, name),
            Some(Server::Failed(_)) | None => None,
        };
        // Held to the end, so that whoever waits for it finds the server gone.
        let _unchanged = match &ctx {
            None => None,
            Some(ctx) => Some(ctx.admin_write_lock.clone().try_lock_owned().map_err(|_| {
                Refusal::not_now(format!(
                    "The mods of \"{name}\" are being changed. Try again when that is done."
                ))
            })?),
        };
        list.edit(name, |entry| {
            entry.insert("removedAt".to_string(), now_rfc3339().into());
            entry.insert("removedBy".to_string(), by.into());
        })
        .map_err(Refusal::failed)?;

        if let Some(ctx) = ctx {
            ctx.gone.store(true, Ordering::SeqCst);
            self.set(name, None);
            if let Err(error) = stop_hosting(&ctx) {
                let error = format!("It was removed, but its game server still runs: {error}");
                log::error!("{}{error}", ctx.log_label);
                self.give_up(name, &error);
                return Err(Refusal::failed(error));
            }
        }
        self.set(name, None);
        change.management.runner.forget(name);
        log::info!("{}{by} removed this server", log_label(name));
        self.entry(change.management, name)
    }

    /// Hosts a server again that was removed or could not be started.
    pub(crate) fn restore(&self, name: &str, by: &str) -> Result<AdminServer, Refusal> {
        let change = self.begin()?;
        let Change { management, .. } = change;
        let server = change.find(self, name)?;
        let before = match self.get(name) {
            Some(Server::Making { .. } | Server::Starting) => return Err(still_starting(name)),
            Some(Server::Hosted { .. }) => return self.entry(management, name),
            before => before,
        };
        change.refuse_to_host(name)?;
        self.set(name, Some(Server::Starting));
        self.finish_renaming(server);
        let ready = management.runner.make_ready(server, false).and_then(|ctx| {
            let restored = management.list.edit(name, |entry| {
                entry.shift_remove("removedAt");
                entry.shift_remove("removedBy");
            });
            restored.map(|()| ctx)
        });
        let ctx = match ready {
            Ok(ctx) => ctx,
            Err(error) => {
                if server.fate == Fate::Removed {
                    management.runner.forget(name);
                }
                // One that could not be started says from now on why it cannot now.
                self.set(name, before.map(|_| Server::Failed(error.clone())));
                return Err(Refusal::failed(format!(
                    "\"{name}\" could not be started: {error}"
                )));
            }
        };
        self.begin_hosting(management, name, ctx)?;
        log::info!("{}{by} restored this server", log_label(name));
        self.entry(management, name)
    }

    /// Answers for a server that is ready, and has its game run.
    pub(super) fn begin_hosting(
        &self,
        management: &Management,
        name: &str,
        ctx: Arc<ServerContext>,
    ) -> Result<(), Refusal> {
        if !management.runner.start(ctx.clone()) {
            return Err(Refusal::ending());
        }
        self.host(name, ctx.clone());
        wait_for_first_start(&ctx);
        Ok(())
    }

    /// Deletes a server for good, if it has been removed for long enough, was made
    /// today or has no folder any more.
    pub(crate) fn purge(&self, name: &str, by: &str) -> Result<AdminServerDeleted, Refusal> {
        let change = self.begin()?;
        let Change { management, .. } = change;
        let server = change.find(self, name)?;
        let hosted = self.get(name);
        if let Some(Server::Making { .. } | Server::Starting) = hosted {
            return Err(still_starting(name));
        }
        let folders = change.entries.iter();
        let folders = folders.map(|(_, server)| (server.name.clone(), server.root.clone()));
        let facts = look_at(folders.collect());
        let own = facts.get(name).ok_or_else(|| {
            Refusal::not_now(format!(
                "The folder of \"{name}\", or that of a server before it on the list, does not \
                 answer."
            ))
        })?;

        let note = if own.folder == Folder::Missing && may_go_unseen(&hosted, server) {
            management.list.remove(name).map_err(Refusal::failed)?;
            None
        } else {
            let record = change
                .entries
                .iter()
                .find(|(record, _)| record.name == name);
            let may_go = record
                .and_then(|(record, _)| self.may_be_deleted(record, server, &hosted, Some(own)));
            match may_go {
                Some(may) if may.now => {}
                Some(may) => {
                    return Err(Refusal {
                        deletable_from: Some(may.from.to_rfc3339_opts(SecondsFormat::Secs, true)),
                        ..Refusal::not_now(format!(
                            "\"{name}\" can be deleted from {} on. A removed server is kept for \
                             {KEPT_DAYS} days.",
                            may.from.format("%Y-%m-%d %H:%M UTC")
                        ))
                    })
                }
                None => {
                    return Err(Refusal::not_now(format!(
                        "\"{name}\" has not been removed. Remove it first."
                    )))
                }
            }
            if own.folder == Folder::There {
                management.refuse_what_is_not_its_own(&change, name, &server.root, &facts)?;
            }
            management.delete_folder(name, &server.root)?
        };
        self.set(name, None);
        management.runner.forget(name);
        log::info!("{}{by} deleted this server for good", log_label(name));
        Ok(AdminServerDeleted {
            name: name.to_string(),
            note,
        })
    }

    /// The entry of `name` as [`Self::list`] has it.
    pub(super) fn entry(
        &self,
        management: &Management,
        name: &str,
    ) -> Result<AdminServer, Refusal> {
        let records = management.list.records().map_err(Refusal::failed)?;
        let entry = management
            .sorted(records)
            .into_iter()
            .find(|(record, _)| record.name == name);
        let (record, server) =
            entry.ok_or_else(|| Refusal::failed(format!("\"{name}\" is gone from the list.")))?;
        let facts = look_at(vec![(name.to_string(), server.root.clone())]);
        Ok(self.describe(&record, &server, facts.get(name)))
    }
}

impl Management {
    /// Refuses to delete `folder` if anything in it belongs to somebody else, or if it
    /// does not look like a server: a name on the list may be that of any folder
    /// beside the servers.
    fn refuse_what_is_not_its_own(
        &self,
        change: &Change,
        name: &str,
        folder: &Path,
        facts: &BTreeMap<String, Facts>,
    ) -> Result<(), Refusal> {
        let by_the_owner = |why: String| {
            Refusal::not_now(format!(
                "\"{name}\" is not deleted: {why}. Only the host's owner can sort that out."
            ))
        };
        let real = folder
            .canonicalize()
            .map_err(|error| by_the_owner(format!("its folder cannot be looked at, {error}")))?;
        if let Err(error) = find_server_defaults_cfg(&instance_tes3mp_dir(&real)) {
            return Err(by_the_owner(format!(
                "its folder does not look like a server's. {error}"
            )));
        }
        let first = own_folders(&self.first.root, &self.first.data_dir);
        if first.iter().any(|own| real.starts_with(own)) {
            return Err(by_the_owner(
                "its folder is in the first server's".to_string(),
            ));
        }
        let kept = [&self.first.root, &self.first.data_dir];
        let kept = kept.into_iter().chain(&self.kept);
        let kept = kept
            .filter_map(|path| path.canonicalize().ok())
            .chain(first);
        if let Some(kept) = kept.into_iter().find(|kept| kept.starts_with(&real)) {
            return Err(by_the_owner(format!(
                "{} is in its folder, and is not its own",
                kept.display()
            )));
        }
        for (_, other) in &change.entries {
            if other.name == name {
                continue;
            }
            // Links can lead from one server into another.
            match facts.get(&other.name) {
                None => {
                    return Err(by_the_owner(format!(
                        "\"{}\" may have files in its folder, and the folder of that one does not \
                         answer",
                        other.name
                    )))
                }
                Some(facts) if facts.own.iter().any(|own| own.starts_with(&real)) => {
                    return Err(by_the_owner(format!(
                        "\"{}\" has files in its folder",
                        other.name
                    )))
                }
                Some(_) => {}
            }
        }
        refuse_mounts(&real).map_err(by_the_owner)
    }

    /// Deletes the folder of `name` and its entry on the list. Returns what is left.
    fn delete_folder(&self, name: &str, folder: &Path) -> Result<Option<String>, Refusal> {
        let link = std::fs::read_link(folder).ok();
        let place = self.making.place_for(name).map_err(Refusal::failed)?;
        std::fs::rename(folder, &place).map_err(|error| {
            Refusal::failed(format!("Cannot move {}: {error}", folder.display()))
        })?;
        if let Err(error) = self.list.remove(name) {
            let back = std::fs::rename(&place, folder);
            let left = back.map_err(|_| format!(" Its folder is now {}.", place.display()));
            return Err(Refusal::failed(error + &left.err().unwrap_or_default()));
        }
        if let Err(error) = delete(&self.making, &place) {
            log::error!("{}{error}", log_label(name));
            return Ok(Some(
                "Not all of its files could be deleted. The host tries again when it is started \
                 the next time, and its log says why."
                    .to_string(),
            ));
        }
        Ok(link.map(|link| {
            format!(
                "Its folder was a link to {}. The link is deleted, and what it leads to is still \
                 there.",
                link.display()
            )
        }))
    }
}

pub(super) const NO_GAME_PORTS: &str =
    "The host has no ports for more servers. Its owner opens some in the \
    firewall and names them in config.json, as in \"gamePorts\": \"25566-25570\", and starts the \
    host again.";

pub(super) fn no_port_left(range: &RangeInclusive<u16>) -> String {
    let (first, last) = (range.start(), range.end());
    let opened = if first == last {
        first.to_string()
    } else {
        format!("{first} to {last}")
    };
    format!(
        "No game port is free. The host's owner has opened {opened}. Deleting a removed server \
         for good frees its port."
    )
}

fn still_starting(name: &str) -> Refusal {
    Refusal::not_now(format!(
        "\"{name}\" is still being made ready. Try again when it runs."
    ))
}

/// Whether a server whose folder is gone can be taken off the list, which loses no
/// world.
fn may_go_unseen(hosted: &Option<Server>, server: &ListedServer) -> bool {
    matches!(hosted, None | Some(Server::Failed(_))) && !matches!(server.fate, Fate::Refused(_))
}

fn with_state(name: &str, state: AdminServerState, error: Option<String>) -> AdminServer {
    AdminServer {
        name: name.to_string(),
        display_name: name.to_string(),
        first: false,
        state,
        error,
        game_port: None,
        game_server_running: None,
        created_at: None,
        created_by: None,
        removed_at: None,
        removed_by: None,
        deletable: false,
        deletable_from: None,
    }
}

fn describe_hosted(name: &str, server: &Server) -> AdminServer {
    match server {
        Server::Making { display_name } => AdminServer {
            display_name: display_name.clone(),
            ..with_state(name, AdminServerState::Making, None)
        },
        Server::Starting => with_state(name, AdminServerState::Starting, None),
        Server::Failed(why) => with_state(name, AdminServerState::Failed, Some(why.clone())),
        Server::Hosted { ctx, .. } => running(name, ctx),
    }
}

fn running(name: &str, ctx: &ServerContext) -> AdminServer {
    let game_server_running = is_running(ctx).filter(|_| ctx.game_server.is_supervising());
    let down = ctx.game_server.down();
    let down = down.filter(|_| game_server_running == Some(false));
    AdminServer {
        game_server_running,
        ..with_state(
            name,
            AdminServerState::Running,
            down.and_then(|down| down.last_start_error),
        )
    }
}

/// Ends the game of a server, and tells players nothing of its mods any more.
fn stop_hosting(ctx: &ServerContext) -> Result<(), String> {
    if ctx.game_server.is_supervising() {
        stop_for_good(ctx)?;
    }
    deactivate_hosting(&ctx.sync_host, &ctx.manifest_cache, ctx.sink.clone())
}
