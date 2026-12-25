//! The servers that one host runs under one address.
//!
//! The first one is at the bare address, as on a host that has no other. Another
//! has a name, and everything a server answers to is below that:
//! `https://host/friday/manifest`, `https://host/friday/admin/apply`. Each has a
//! [`ServerContext`] of its own, and with it a password, a write lock, a staging
//! area and a game server that no other server shares.
//!
//! A server is found by its name for every request, so one that is still being
//! made ready, or that could not be, says so at its address and holds up nobody.
//!
//! Which servers there are is in `servers.json`: `list.rs` reads it and
//! `list_file.rs` writes it. Co-admins change that while the host runs
//! (`manage.rs`), make new ones (`making.rs`, `copying.rs`), change the settings of one
//! (`settings.rs`), and `deletion.rs` has the
//! rules for what they may delete.

mod copying;
mod deletion;
mod facts;
mod list;
mod list_file;
mod making;
mod manage;
mod name;
mod settings;

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use axum::Router;

pub(crate) use copying::{free_bytes, ROOM_TO_LEAVE};
pub use deletion::KEPT_DAYS;
pub(crate) use deletion::{delete, MakingFolder};
pub use list::{
    parse_game_ports, read_server_list, server_list_path, sort_out, Claim, Fate, ListedServer,
    ServerRecord, Taken,
};
pub use list_file::NoLock;
pub use manage::{FirstServer, Management, Runner};
pub(crate) use manage::{Refusal, Why};
pub use name::{check_server_name, is_route};

use crate::lerevar_server::state::ServerContext;
use crate::lerevar_server::{host_router, server_router};

/// Every server this process hosts.
pub struct HostedServers {
    first: Arc<ServerContext>,
    others: RwLock<Others>,
    /// What it takes to change which servers there are, or why nobody can.
    management: Result<Management, String>,
}

/// The servers beside the first.
enum Others {
    /// This host has none and no list of any, so nothing is answered below the
    /// bare address but its own routes.
    None,
    NotHosted(NotHosted),
    Named(BTreeMap<String, Server>),
}

/// Why a host that has a list of servers hosts none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotHosted {
    ListUnreadable,
    /// Another process does.
    ByAnother,
}

/// A server beside the first.
#[derive(Clone)]
enum Server {
    /// It is being copied, and there is nothing at its address yet.
    Making { display_name: String },
    /// Its mods are being hashed, or it waits for its turn.
    Starting,
    /// It could not be made ready, and this is why.
    Failed(String),
    Hosted {
        ctx: Arc<ServerContext>,
        router: Router,
    },
}

/// Where a request for a name goes.
pub(crate) enum Found {
    Server {
        ctx: Arc<ServerContext>,
        router: Router,
    },
    NoSuchServer,
    Making,
    Starting,
    Failed,
    NotHosted(NotHosted),
    /// As no such server, on a host that has never had another.
    OnlyOne,
}

impl HostedServers {
    /// `first` alone, at the bare address.
    pub fn new(first: Arc<ServerContext>) -> Self {
        Self::having(first, Others::None)
    }

    /// `first`, and servers with these names that are still to be made ready.
    pub fn with_others(first: Arc<ServerContext>, names: impl IntoIterator<Item = String>) -> Self {
        let starting = names.into_iter().map(|name| (name, Server::Starting));
        Self::having(first, Others::Named(starting.collect()))
    }

    /// `first`, on a host that does not host the others on its list.
    pub fn without_the_others(first: Arc<ServerContext>, why: NotHosted) -> Self {
        Self::having(first, Others::NotHosted(why))
    }

    fn having(first: Arc<ServerContext>, others: Others) -> Self {
        Self {
            first,
            others: RwLock::new(others),
            management: Err("Only a lerevar-host can have more than one server.".to_string()),
        }
    }

    /// Lets co-admins change which servers there are, or tells them why they cannot.
    pub fn with_management(mut self, management: Result<Management, String>) -> Self {
        self.management = management;
        self
    }

    pub fn management(&self) -> Option<&Management> {
        self.management.as_ref().ok()
    }

    /// The server `name` answers from now on.
    pub fn host(&self, name: &str, ctx: Arc<ServerContext>) {
        let router = server_router(ctx.clone());
        self.set(name, Some(Server::Hosted { ctx, router }));
    }

    /// The server `name` says from now on that it could not be started.
    pub fn give_up(&self, name: &str, why: &str) {
        self.set(name, Some(Server::Failed(why.to_string())));
    }

    /// Nothing is said of the server `name` any more with `None`.
    fn set(&self, name: &str, server: Option<Server>) {
        let mut others = self.others.write().unwrap_or_else(PoisonError::into_inner);
        if matches!(*others, Others::None) && server.is_some() {
            *others = Others::Named(BTreeMap::new());
        }
        if let Others::Named(others) = &mut *others {
            match server {
                Some(server) => others.insert(name.to_string(), server),
                None => others.remove(name),
            };
        }
    }

    fn get(&self, name: &str) -> Option<Server> {
        match &*self.others.read().unwrap_or_else(PoisonError::into_inner) {
            Others::Named(others) => others.get(name).cloned(),
            _ => None,
        }
    }

    pub(crate) fn find(&self, name: &str) -> Found {
        let others = match &*self.others.read().unwrap_or_else(PoisonError::into_inner) {
            Others::None => return Found::OnlyOne,
            Others::NotHosted(why) => return Found::NotHosted(*why),
            Others::Named(others) => others.get(name).cloned(),
        };
        match others {
            None => Found::NoSuchServer,
            Some(Server::Making { .. }) => Found::Making,
            Some(Server::Starting) => Found::Starting,
            Some(Server::Failed(_)) => Found::Failed,
            Some(Server::Hosted { ctx, router }) => Found::Server { ctx, router },
        }
    }

    /// The routes of all of them.
    pub fn router(self: &Arc<Self>) -> Router {
        host_router(self.first.clone(), self.clone())
    }
}
