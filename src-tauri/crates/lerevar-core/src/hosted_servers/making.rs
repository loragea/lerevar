//! Making a server from one that the host runs.
//!
//! The new one gets a copy of the other's TES3MP, so that nothing is downloaded and
//! its build is one that the owner chose, and of its mods if that is wanted. It does
//! not get its world, and shares no file with it.
//!
//! **What can be refused is refused before anything is written.** Then the server is
//! put together in `.making/`, which a daemon that starts empties. It is written on
//! the list and moved to its place in the last two steps, in that order: a host that
//! ends between them has an entry without a folder, which any co-admin can delete,
//! and never a folder that nobody knows of. What fails is taken back ([`Unfinished`]).
//!
//! **The password** goes into the server's cfg. No message here has it.

use std::net::{Ipv4Addr, UdpSocket};
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use super::copying::{stays_within, Copy, NotCopied, Rules};
use super::deletion::delete;
use super::facts::look_at;
use super::list::Fate;
use super::manage::{no_port_left, now_rfc3339, Change, Management, Refusal, Why, NO_GAME_PORTS};
use super::name::check_server_name;
use super::{HostedServers, Others, Server};
use crate::admin::{AdminNewServer, AdminServer};
use crate::instance_data::{
    build_manifest, load_load_order, manifest_path, replace_file, save_load_order,
    should_skip_package_dir, LoadOrder,
};
use crate::instance_settings::{load_instance_settings, save_instance_settings};
use crate::instance_setup::{
    find_client_defaults_cfg, find_server_defaults_cfg, instance_tes3mp_dir,
    read_tes3mp_server_settings, require_server_password, server_home,
    write_tes3mp_client_connection, written_server_home, ServerCfg,
};
use crate::lerevar_server::state::{log_label, ServerContext};
use crate::openmw_ini_importer::{quote_data_path, unquote_data_path};
use crate::process_manager::find_tes3mp_server_exe;
use crate::runtime::{advertised_download_page, save_download_page};

/// What a TES3MP server keeps its world in, below the `data` of its home. These are
/// empty in a new install.
const WORLD: [&str; 6] = ["cell", "custom", "map", "player", "recordstore", "world"];

/// The world of a server that is set to keep it in a database.
const WORLD_DATABASE: &str = "database.db";

/// The longest display name and password, in characters.
const MOST_CHARACTERS: usize = 128;

const MOST_PLAYERS: u32 = 1000;

/// The server that a new one is made from.
struct Source {
    ctx: Arc<ServerContext>,
    root: PathBuf,
    data_dir: PathBuf,
}

/// Refuses what a server's cfg cannot hold. TES3MP reads the whole line behind a `=`
/// and leaves out the blanks around it.
fn check(new: &AdminNewServer, open_servers_allowed: bool) -> Result<(), Refusal> {
    let bad = |message: String| Refusal::new(Why::BadRequest, message);
    check_server_name(&new.name).map_err(bad)?;
    for (what, text) in [
        ("display name", &new.display_name),
        ("password", &new.password),
    ] {
        let fault = if text.chars().any(char::is_control) {
            "has a character in it that cannot be written, as a line break"
        } else if text.trim() != text {
            "begins or ends with a blank"
        } else if text.chars().count() > MOST_CHARACTERS {
            "is longer than 128 characters"
        } else {
            continue;
        };
        return Err(bad(format!("The {what} {fault}.")));
    }
    if new.display_name.is_empty() {
        return Err(bad("The server needs a display name.".to_string()));
    }
    if new
        .max_players
        .is_some_and(|players| !(1..=MOST_PLAYERS).contains(&players))
    {
        let message = format!("A server has room for 1 to {MOST_PLAYERS} players.");
        return Err(bad(message));
    }
    require_server_password(open_servers_allowed, &new.password).map_err(bad)
}

impl HostedServers {
    /// Makes a server and starts its game.
    pub(crate) fn make(&self, new: AdminNewServer, by: &str) -> Result<AdminServer, Refusal> {
        check(&new, self.first.open_servers_allowed)?;
        let name = new.name.as_str();
        let change = self.begin()?;
        let Change { management, .. } = change;
        let ports = management.game_ports.clone();
        let ports = ports.ok_or_else(|| Refusal::not_now(NO_GAME_PORTS))?;
        self.refuse_taken_name(&change, name)?;

        let source = self.source(new.copy_of.as_deref())?;
        // Nobody changes the mods while they are copied.
        let unchanged = source.ctx.admin_write_lock.clone().try_lock_owned();
        let unchanged = unchanged.map_err(|_| {
            Refusal::not_now(
                "The mods of the server to copy are being changed. Try again when that is done.",
            )
        })?;
        let port = self.free_port(&change, &ports)?;
        let not_yet = |error: NotCopied| not_copied(name, error, Why::NotNow);
        let load_order = self.load_order(&source, new.with_mods)?;
        let copy = management
            .look_over(&source, new.with_mods, &load_order)
            .map_err(not_yet)?;
        copy.refuse_without_room(&management.root_path)
            .map_err(not_yet)?;

        // The first server that is made here makes the list this process's own.
        management.own_the_list()?;
        let listed = management.list.records().map_err(Refusal::not_now)?;
        if management.sorted(listed).len() != change.listed {
            return Err(Refusal::not_now(
                "The list of servers has just been changed. Try again.",
            ));
        }

        let place = management.making.place_for(name).map_err(Refusal::failed)?;
        log::info!("{}{by} makes this server", log_label(name));
        let display_name = new.display_name.clone();
        self.set(name, Some(Server::Making { display_name }));
        let mut unfinished = Unfinished {
            servers: self,
            management,
            name,
            place: place.clone(),
            recorded: false,
            moved: false,
            hosted: false,
        };
        copy.into(&place, || management.runner.is_ending())
            .map_err(|error| not_copied(name, error, Why::Failed))?;
        management.refuse_if_ending()?;
        let own = Own {
            port,
            load_order,
            from: &source,
            new: &new,
        };
        own.write_settings(&place)
            .map_err(|error| failed(name, error))?;
        drop(unchanged);

        let id = uuid::Uuid::new_v4().to_string();
        let root = management.root_path.join(name);
        own.write_manifest(&id, &place, &root)
            .map_err(|error| failed(name, error))?;
        management.refuse_if_ending()?;

        let entry = json!({
            "name": name,
            "id": id,
            "displayName": new.display_name,
            "createdAt": now_rfc3339(),
            "createdBy": by,
        });
        management
            .list
            .add(entry)
            .map_err(|error| failed(name, error))?;
        unfinished.recorded = true;
        if std::fs::symlink_metadata(&root).is_ok() {
            return Err(failed(name, format!("{} is there by now", root.display())));
        }
        std::fs::rename(&place, &root)
            .map_err(|error| failed(name, format!("Cannot make {}: {error}", root.display())))?;
        unfinished.moved = true;

        let records = management.list.records();
        let mut servers = management.sorted(records.map_err(Refusal::failed)?);
        servers.retain(|(record, _)| record.id == id);
        let server = match servers.pop() {
            Some((_, server)) if server.fate == Fate::ToHost => server,
            _ => return Err(failed(name, "Its entry is not on the list".to_string())),
        };
        let ready = management.runner.make_ready(&server, true);
        let ctx = ready.map_err(|error| failed(name, error))?;
        self.begin_hosting(management, name, ctx)?;
        unfinished.hosted = true;
        log::info!("{}{by} made this server, game port {port}", log_label(name));
        self.entry(management, name)
    }

    /// A name is a folder and a word in an address, and some of either look alike in
    /// capitals. A removed server keeps its own.
    fn refuse_taken_name(&self, change: &Change, name: &str) -> Result<(), Refusal> {
        let alike = |other: &str| other.eq_ignore_ascii_case(name);
        let entry = change
            .entries
            .iter()
            .find(|(record, _)| alike(&record.name));
        if let Some((record, _)) = entry {
            let removed = match record.removed_at {
                Some(_) => " by a server that was removed. Deleting that for good frees it",
                None => "",
            };
            let message = format!("The name \"{name}\" is taken{removed}.");
            return Err(Refusal::not_now(message));
        }
        let root_path = &change.management.root_path;
        let cannot_read = |error| {
            let shown = root_path.display();
            Refusal::failed(format!("The host cannot read {shown}: {error}"))
        };
        let mut taken = self.get(name).is_some();
        for entry in std::fs::read_dir(root_path).map_err(cannot_read)? {
            let other = entry.map_err(cannot_read)?.file_name();
            taken |= other.to_str().is_some_and(alike);
        }
        if taken {
            return Err(Refusal::not_now(format!(
                "The name \"{name}\" is taken by something that the host has beside its servers."
            )));
        }
        Ok(())
    }

    /// The server `name`, or the first.
    fn source(&self, name: Option<&str>) -> Result<Source, Refusal> {
        let ctx = match name.filter(|name| !name.is_empty()) {
            None => self.first.clone(),
            Some(name) => match self.get(name) {
                Some(Server::Hosted { ctx, .. }) => ctx,
                _ => {
                    return Err(Refusal::not_now(format!(
                        "There is no server {name:?} that runs, to make the new one from."
                    )))
                }
            },
        };
        let (root, data_dir) = folders(&ctx)
            .ok_or_else(|| Refusal::failed("The server to copy is not hosted any more."))?;
        Ok(Source {
            ctx,
            root,
            data_dir,
        })
    }

    /// The lowest port that no server has, one that was removed included, and that no
    /// other program uses.
    fn free_port(&self, change: &Change, range: &RangeInclusive<u16>) -> Result<u16, Refusal> {
        let entries = change.entries.iter();
        let listed = entries.map(|(_, server)| (server.name.clone(), server.root.clone()));
        let facts = look_at(listed.collect());
        let silent = change
            .entries
            .iter()
            .find(|(_, server)| !facts.contains_key(&server.name));
        if let Some((_, server)) = silent {
            return Err(Refusal::not_now(format!(
                "Which game ports are free is not known: the folder of \"{}\" does not answer.",
                server.name
            )));
        }
        let mut taken: Vec<_> = facts.values().filter_map(|facts| facts.game_port).collect();
        // The first server, and those that run and are not on the list any more.
        let hosted = self.hosted().into_iter().filter_map(|ctx| folders(&ctx));
        let settings =
            hosted.map(|(root, _)| read_tes3mp_server_settings(&instance_tes3mp_dir(&root)));
        taken.extend(settings.flatten().map(|settings| settings.port));

        let mut free = range
            .clone()
            .filter(|port| !taken.contains(port))
            .peekable();
        if free.peek().is_none() {
            return Err(Refusal::not_now(no_port_left(range)));
        }
        free.find(|port| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, *port)).is_ok())
            .ok_or_else(|| {
                Refusal::not_now(
                    "Other programs on the host use every game port that no server has.",
                )
            })
    }

    fn hosted(&self) -> Vec<Arc<ServerContext>> {
        let mut hosted = vec![self.first.clone()];
        let others = self.others.read();
        if let Others::Named(others) = &*others.unwrap_or_else(|poisoned| poisoned.into_inner()) {
            hosted.extend(others.values().filter_map(|server| match server {
                Server::Hosted { ctx, .. } => Some(ctx.clone()),
                _ => None,
            }));
        }
        hosted
    }

    /// The mod list that the new server begins with.
    fn load_order(&self, source: &Source, with_mods: bool) -> Result<LoadOrder, Refusal> {
        let load = |data_dir: &Path| load_load_order(data_dir).map_err(Refusal::failed);
        if with_mods {
            let load_order = load(&source.data_dir)?;
            let outside = load_order.entries.iter().find(|entry| {
                let mut parts = Path::new(&entry.relative_dir).components();
                !parts.all(|part| matches!(part, Component::Normal(_)))
            });
            if let Some(entry) = outside {
                return Err(Refusal::not_now(format!(
                    "The mod \"{}\" is not in the folder of the server to copy, so it cannot come \
                     along. Make the server without mods, or have the host's owner move it there.",
                    entry.name
                )));
            }
            return Ok(load_order);
        }
        let first = folders(&self.first).map(|(_, data_dir)| load(&data_dir));
        Ok(LoadOrder {
            base_game_data: first.transpose()?.and_then(|first| first.base_game_data),
            ..LoadOrder::default()
        })
    }
}

/// The folder of a server and that of its mods.
fn folders(ctx: &ServerContext) -> Option<(PathBuf, PathBuf)> {
    let host = ctx.sync_host.lock().ok()?;
    let root = host.hosting_instance_root.clone()?;
    Some((root, host.hosting_data_dir.clone()?))
}

fn failed(name: &str, error: String) -> Refusal {
    log::error!("{}This server could not be made: {error}", log_label(name));
    Refusal::failed(format!("\"{name}\" could not be made: {error}"))
}

fn not_copied(name: &str, error: NotCopied, otherwise: Why) -> Refusal {
    log::error!("{}This server is not made: {}", log_label(name), error.log);
    let why = if error.disk_is_full {
        Why::NoRoom
    } else {
        otherwise
    };
    Refusal::new(why, error.why)
}

impl Management {
    fn refuse_if_ending(&self) -> Result<(), Refusal> {
        match self.runner.is_ending() {
            true => Err(Refusal::ending()),
            false => Ok(()),
        }
    }

    /// Everything that the new server gets a copy of.
    fn look_over(
        &self,
        source: &Source,
        with_mods: bool,
        load_order: &LoadOrder,
    ) -> Result<Copy, NotCopied> {
        let unfit = |why: &str, more: String| NotCopied {
            why: format!("{why} Only the host's owner can change that."),
            log: format!("{why} {more}"),
            disk_is_full: false,
        };
        let cannot_read = |path: &Path, error: String| {
            unfit(
                "The host cannot read the server to copy.",
                format!("{}: {error}", path.display()),
            )
        };
        let real = |path: &Path| path.canonicalize();
        let root_path = real(&self.root_path)
            .map_err(|error| cannot_read(&self.root_path, error.to_string()))?;

        let tes3mp = instance_tes3mp_dir(&source.root);
        let cfg = find_server_defaults_cfg(&tes3mp).map_err(|error| cannot_read(&tes3mp, error))?;
        if let Some(home) = written_server_home(&tes3mp) {
            let cfg_there = cfg.strip_prefix(&source.root).unwrap_or(&cfg);
            if !stays_within(cfg_there, &home) {
                return Err(unfit(
                    "The server to copy keeps its world outside its own folder, and the new one \
                     would write to it too.",
                    format!("Its cfg {} has home = {}", cfg.display(), home.display()),
                ));
            }
        }
        let world = homes(&tes3mp).into_iter().map(|home| home.join("data"));
        let world: Vec<_> = world.collect();
        let in_world = |name: &str| world.iter().map(|data| data.join(name)).collect::<Vec<_>>();
        let emptied = WORLD.iter().flat_map(|name| in_world(name));
        let emptied: Vec<_> = emptied.filter_map(|path| real(&path).ok()).collect();
        // With the files that SQLite keeps beside it.
        let databases =
            ["", "-journal", "-wal", "-shm"].map(|end| format!("{WORLD_DATABASE}{end}"));
        let databases = databases.iter().flat_map(|name| in_world(name));
        let databases: Vec<_> = databases.filter_map(|path| real(&path).ok()).collect();

        let mut copy = Copy::default();
        let rules = Rules {
            keeps_links_within: true,
            emptied: &emptied,
            left_out: &databases,
            without_official_files: false,
            root_path: &root_path,
        };
        copy.add(&tes3mp, &instance_tes3mp_dir(Path::new("")), &rules)?;
        if !with_mods {
            return Ok(copy);
        }

        let base_game = load_order.base_game_data.as_deref();
        let base_game = base_game.map(|path| Path::new(path.trim_matches('"')));
        let base_game: Vec<_> = base_game
            .and_then(|path| real(path).ok())
            .into_iter()
            .collect();
        let rules = Rules {
            keeps_links_within: false,
            emptied: &[],
            left_out: &base_game,
            without_official_files: true,
            root_path: &root_path,
        };
        let failed = |error: std::io::Error| cannot_read(&source.data_dir, error.to_string());
        for entry in std::fs::read_dir(&source.data_dir).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name();
            if should_skip_package_dir(&name.to_string_lossy()) {
                continue;
            }
            // A mod is a folder. Files beside them are nobody's.
            if entry.path().is_file() {
                continue;
            }
            copy.add(&entry.path(), &Path::new("data").join(&name), &rules)?;
        }
        Ok(copy)
    }
}

/// Where the server in `tes3mp_dir` keeps its world and its scripts: what its cfg
/// says, and what the scripts of a release expect.
fn homes(tes3mp_dir: &Path) -> Vec<PathBuf> {
    let cfg = find_server_defaults_cfg(tes3mp_dir).ok();
    let usual = cfg.and_then(|cfg| Some(cfg.parent()?.join("server")));
    let mut homes: Vec<_> = server_home(tes3mp_dir).into_iter().chain(usual).collect();
    homes.dedup();
    homes
}

/// What the new server has that the one it is made from has not.
struct Own<'a> {
    port: u16,
    load_order: LoadOrder,
    from: &'a Source,
    new: &'a AdminNewServer,
}

impl Own<'_> {
    /// Gives the copy in `place` its own cfg, and what is kept beside the mods.
    fn write_settings(&self, place: &Path) -> Result<(), String> {
        let (new, tes3mp) = (self.new, instance_tes3mp_dir(place));
        if find_tes3mp_server_exe(&instance_tes3mp_dir(&self.from.root)).is_ok() {
            find_tes3mp_server_exe(&tes3mp)?;
        }
        ServerCfg {
            hostname: Some(&new.display_name),
            max_players: new.max_players,
            port: Some(self.port),
            password: Some(&new.password),
            listed: Some(false),
        }
        .write(&tes3mp)?;
        // Which has the password of the other server in it.
        if find_client_defaults_cfg(&tes3mp).is_ok() {
            write_tes3mp_client_connection(&tes3mp, "127.0.0.1", self.port, "")?;
        }
        let home = homes(&tes3mp).into_iter().next();
        let world = home
            .ok_or("Its TES3MP has no folder for a world")?
            .join("data");
        for part in WORLD {
            let folder = world.join(part);
            std::fs::create_dir_all(&folder)
                .map_err(|error| format!("Cannot make {}: {error}", folder.display()))?;
        }

        let data_dir = place.join("data");
        std::fs::create_dir_all(&data_dir)
            .map_err(|error| format!("Cannot make {}: {error}", data_dir.display()))?;
        save_load_order(&data_dir, &self.load_order)?;
        if new.with_mods {
            let settings = load_instance_settings(&self.from.data_dir)?;
            save_instance_settings(&data_dir, &settings)?;
        }
        let page = advertised_download_page(&self.from.data_dir);
        save_download_page(&data_dir, page.as_ref())
    }

    /// Builds what players are served, which hashes all of its mods. The server is in
    /// `place` still, and is to be at `root`.
    fn write_manifest(&self, id: &str, place: &Path, root: &Path) -> Result<(), String> {
        let data_dir = place.join("data");
        let name = &self.new.display_name;
        let mut manifest = build_manifest(id, name, place, &data_dir, &self.load_order, &mut None)?;
        for path in &mut manifest.resolved.data_paths {
            let there = unquote_data_path(path);
            if let Ok(below) = there.strip_prefix(place) {
                *path = quote_data_path(&root.join(below));
            }
        }
        let contents =
            serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
        replace_file(&manifest_path(&data_dir), contents.as_bytes())
    }
}

/// A server that is being made. Unless it is hosted in the end, nothing is left of it.
struct Unfinished<'a> {
    servers: &'a HostedServers,
    management: &'a Management,
    name: &'a str,
    /// In `.making/`.
    place: PathBuf,
    recorded: bool,
    moved: bool,
    hosted: bool,
}

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        if self.hosted {
            return;
        }
        let label = log_label(self.name);
        if self.moved {
            let root = self.management.root_path.join(self.name);
            if let Err(error) = std::fs::rename(&root, &self.place) {
                // It is whole, and on the list for a co-admin to start or to remove.
                log::error!("{label}Cannot take back {}: {error}", root.display());
                self.servers.set(self.name, None);
                return;
            }
        }
        if self.recorded {
            if let Err(error) = self.management.list.remove(self.name) {
                log::error!("{label}{error}");
            }
        }
        self.management.runner.forget(self.name);
        self.servers.set(self.name, None);
        if let Err(error) = delete(&self.management.making, &self.place) {
            log::error!("{label}{error}");
        }
    }
}
