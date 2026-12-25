//! What co-admins change of a server that is there: its display name, how many can play
//! on it, its password, and whether TES3MP's public list shows it.
//!
//! **All of it is in force from the next start of the game on,** and not before. The
//! change is written to the server's cfg, which every start reads (`game_server.rs`), and
//! until then players are asked for the old password and told the old name. A daemon that
//! runs no game has no such start, so there it is in force at once.
//!
//! **The display name is on the list too,** and players are told what the list says when
//! the game is started, whoever wrote it there. The list is written first, with the
//! hostname that the cfg has until then. A host that is stopped between the two writes the
//! cfg when it makes the server ready again ([`HostedServers::finish_renaming`]).
//!
//! **The password** goes into the cfg. No message here has it.

use std::path::PathBuf;

use super::list::{ListedServer, RENAMED_FROM};
use super::manage::{Refusal, Why};
use super::HostedServers;
use crate::admin::{instance_name_for_rebuild, AdminServerSettings, AdminServerSettingsChange};
use crate::game_server::{hold_to_write_cfg, started_with};
use crate::instance_setup::{
    instance_tes3mp_dir, read_tes3mp_server_settings, require_server_password, ServerCfg,
    Tes3mpServerSettings,
};
use crate::lerevar_server::state::{log_label, ServerContext};
use crate::sync_host::{set_hosting_password_and_name, NOT_HOSTING};

/// The longest display name and password, in characters.
const MOST_CHARACTERS: usize = 128;

const MOST_PLAYERS: u32 = 1000;

const NAME_OF_THE_FIRST: &str =
    "The name of the host's first server is in its config.json, which only its owner changes.";

/// What a co-admin wants a server to have, and nothing for what was not said.
pub(super) struct Values<'a> {
    pub display_name: Option<&'a str>,
    pub password: Option<&'a str>,
    pub max_players: Option<u32>,
    pub listed: Option<bool>,
}

impl Values<'_> {
    /// Refuses what a server's cfg cannot hold. TES3MP reads the whole line behind a `=`
    /// and leaves out the blanks around it.
    pub fn check(&self, open_servers_allowed: bool) -> Result<(), Refusal> {
        let bad = |message: String| Refusal::new(Why::BadRequest, message);
        for (what, text) in [
            ("display name", self.display_name),
            ("password", self.password),
        ] {
            let text = text.unwrap_or_default();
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
        if self.display_name.is_some_and(str::is_empty) {
            return Err(bad("The server needs a display name.".to_string()));
        }
        let allowed = 1..=MOST_PLAYERS;
        if self
            .max_players
            .is_some_and(|players| !allowed.contains(&players))
        {
            let message = format!("A server has room for 1 to {MOST_PLAYERS} players.");
            return Err(bad(message));
        }
        match self.password {
            Some(password) => require_server_password(open_servers_allowed, password).map_err(bad),
            None => Ok(()),
        }
    }
}

/// A server that is hosted, as [`ServerContext::sync_host`] has it.
struct Hosted {
    id: String,
    tes3mp_dir: PathBuf,
    data_dir: PathBuf,
    /// What players are told now that it is called.
    name: Option<String>,
}

impl Hosted {
    fn of(ctx: &ServerContext) -> Result<Self, Refusal> {
        // The app starts games on its own, and writes the cfg too.
        if ctx.process_manager.is_none() {
            return Err(Refusal::not_now(
                "This server is hosted by the Lerevar app, and its owner changes its settings \
                 there.",
            ));
        }
        let host = ctx.sync_host.lock();
        let host = host.map_err(|_| Refusal::failed("Sync host lock poisoned"))?;
        let not_hosting = || Refusal::new(Why::HostIsEnding, NOT_HOSTING);
        let root = host.hosting_instance_root.as_deref();
        Ok(Self {
            id: host.hosting_instance_id.clone().ok_or_else(not_hosting)?,
            tes3mp_dir: instance_tes3mp_dir(root.ok_or_else(not_hosting)?),
            data_dir: host.hosting_data_dir.clone().ok_or_else(not_hosting)?,
            name: host.hosting_name.clone(),
        })
    }

    fn read_cfg(&self, ctx: &ServerContext) -> Result<Tes3mpServerSettings, Refusal> {
        read_tes3mp_server_settings(&self.tes3mp_dir).map_err(|error| {
            log::error!("{}{error}", ctx.log_label);
            Refusal::failed(
                "The host cannot read this server's tes3mp-server-default.cfg. Its log says why.",
            )
        })
    }
}

impl HostedServers {
    /// What the server of `ctx` has from the next start of its game on.
    pub(crate) fn settings(&self, ctx: &ServerContext) -> Result<AdminServerSettings, Refusal> {
        let hosted = Hosted::of(ctx)?;
        let cfg = hosted.read_cfg(ctx)?;
        let of_the_next_start = ctx.display_name();
        let fixed_because = match &ctx.name {
            None => Some(NAME_OF_THE_FIRST.to_string()),
            Some(name) => self.can_be_renamed(name).err(),
        };
        let wait_for_restart = started_with(ctx).is_some_and(|with| {
            let of = |settings: &Tes3mpServerSettings| {
                let Tes3mpServerSettings {
                    hostname,
                    password,
                    max_players,
                    listed,
                    ..
                } = settings.clone();
                (hostname, password, max_players, listed)
            };
            of(&with) != of(&cfg) || hosted.name != of_the_next_start
        });
        Ok(AdminServerSettings {
            display_name: of_the_next_start
                .unwrap_or_else(|| instance_name_for_rebuild(&hosted.data_dir, &hosted.id)),
            display_name_fixed_because: fixed_because,
            max_players: cfg.max_players,
            has_password: require_server_password(false, &cfg.password).is_ok(),
            listed_publicly: Some(cfg.listed),
            wait_for_restart,
        })
    }

    /// Whether a co-admin can change the server's name on the list, or why not.
    fn can_be_renamed(&self, name: &str) -> Result<(), String> {
        let management = self.management.as_ref().map_err(String::clone)?;
        let refused = |refusal: Refusal| refusal.message;
        management.own_the_list().map_err(refused)?;
        let records = management.list.records()?;
        match records.iter().any(|record| record.name == name) {
            true => Ok(()),
            false => Err(super::manage::off_the_list(name)),
        }
    }

    /// Changes the server of `ctx`. All that is asked for is done, or nothing.
    pub(crate) fn change_settings(
        &self,
        ctx: &ServerContext,
        change: &AdminServerSettingsChange,
        by: &str,
    ) -> Result<AdminServerSettings, Refusal> {
        let values = Values {
            display_name: change.display_name.as_deref(),
            password: change.password.as_deref(),
            max_players: change.max_players,
            listed: change.listed_publicly,
        };
        values.check(ctx.open_servers_allowed)?;
        let hosted = Hosted::of(ctx)?;

        if ctx.game_server.is_preparing() {
            return Err(Refusal::not_now(
                "The host is copying this server's world before it starts with other scripts. Try \
                 again in a minute.",
            ));
        }
        // Held to the end, as what is taken below.
        let list = match (&ctx.name, values.display_name) {
            (_, None) => None,
            (None, Some(_)) => {
                return Err(Refusal::not_now(format!(
                    "{NAME_OF_THE_FIRST} Nothing was changed."
                )))
            }
            (Some(name), Some(display_name)) => {
                let change = self.begin()?;
                change.find(self, name)?;
                Some((change, name, display_name))
            }
        };
        let unchanged = ctx.admin_write_lock.try_lock();
        let _unchanged = unchanged.map_err(|_| {
            Refusal::not_now(
                "Another change to this server is under way. Try again when that is done.",
            )
        })?;
        if ctx.is_gone() {
            return Err(Refusal::new(
                Why::NoSuchServer,
                "This server has been removed. Nothing was changed.",
            ));
        }
        let _held = hold_to_write_cfg(ctx);

        let before = hosted.read_cfg(ctx)?;
        let supervised = ctx.game_server.is_supervising();
        // A start of the game would look at this itself.
        let may_be_in_force = |password: &str| {
            require_server_password(ctx.open_servers_allowed, password).map_err(|error| {
                Refusal::not_now(format!(
                    "{error} There is none in its cfg now. Set one too."
                ))
            })
        };
        // Nor is one shown to strangers that they could join.
        if !supervised || values.listed == Some(true) {
            may_be_in_force(values.password.unwrap_or(&before.password))?;
        }
        let cfg = ServerCfg {
            hostname: values.display_name,
            max_players: values.max_players,
            password: values.password,
            listed: values.listed,
            ..ServerCfg::default()
        };
        let write_cfg = || cfg.write(&hosted.tes3mp_dir);
        let written = match &list {
            None => write_cfg(),
            Some((change, name, display_name)) => {
                let list = &change.management.list;
                list.rename(name, display_name, &before.hostname, write_cfg)
                    .map_err(Refusal::failed)?
            }
        };
        if let Err(error) = written {
            log::error!("{}Its settings were not changed: {error}", ctx.log_label);
            return Err(Refusal::failed(
                "The host cannot write this server's tes3mp-server-default.cfg. Nothing was \
                 changed, and its log says why.",
            ));
        }

        if !supervised {
            // As the cfg has it now, whoever wrote it there.
            let password = hosted.read_cfg(ctx)?.password;
            may_be_in_force(&password)?;
            set_hosting_password_and_name(&ctx.sync_host, &hosted.id, password, ctx.display_name())
                .map_err(Refusal::failed)?;
        }
        log::info!(
            "{}{by} changed {}: {}. In force {}",
            ctx.log_label,
            match ctx.name {
                Some(_) => "this server",
                None => "the first server",
            },
            values.in_words(),
            match supervised {
                true => "when its game is started the next time",
                false => "now",
            }
        );
        self.settings(ctx)
    }

    /// Has the cfg of a server follow its display name, where the host was stopped before
    /// it did. Not if the owner has given it another hostname since. Call it before the
    /// server is made ready.
    pub fn finish_renaming(&self, server: &ListedServer) {
        let (Some(from), Ok(management)) = (&server.renamed_from, &self.management) else {
            return;
        };
        let tes3mp_dir = instance_tes3mp_dir(&server.root);
        let cfg = ServerCfg {
            hostname: Some(&server.display_name),
            ..ServerCfg::default()
        };
        let finished = read_tes3mp_server_settings(&tes3mp_dir)
            .and_then(|settings| match settings.hostname == *from {
                true => cfg.write(&tes3mp_dir),
                false => Ok(()),
            })
            .and_then(|()| {
                management.list.edit(&server.name, |entry| {
                    entry.shift_remove(RENAMED_FROM);
                })
            });
        if let Err(error) = finished {
            log::error!(
                "{}Its game may still have its old name: {error}",
                log_label(&server.name)
            );
        }
    }
}

impl Values<'_> {
    /// For the log, which has no password.
    fn in_words(&self) -> String {
        let password = self.password.map(|password| {
            let there_is_one = require_server_password(false, password).is_ok();
            let words = ["no password", "another password"];
            words[usize::from(there_is_one)].to_string()
        });
        let named = self.display_name.map(|name| format!("called {name:?}"));
        let players = self.max_players.map(|players| format!("{players} players"));
        let listed = self.listed.map(|listed| {
            let words = ["not listed publicly", "listed publicly"];
            words[usize::from(listed)].to_string()
        });
        let all: Vec<_> = [named, players, password, listed]
            .into_iter()
            .flatten()
            .collect();
        all.join(", ")
    }
}
