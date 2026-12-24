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
//! Which servers there are is in `servers.json` (`list.rs`).

mod list;
mod name;

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use axum::Router;

pub use list::{
    look_through, parse_game_ports, read_server_list, server_list_path, Fate, FirstServer,
    ListedServer, ServerRecord,
};
pub use name::{check_server_name, is_route};

use crate::lerevar_server::state::ServerContext;
use crate::lerevar_server::{host_router, router};

/// Every server this process hosts.
pub struct HostedServers {
    first: Arc<ServerContext>,
    others: Others,
}

/// The servers beside the first.
enum Others {
    /// This host has none and no list of any, so nothing is answered below the
    /// bare address but its own routes.
    None,
    /// There is a list and it cannot be read.
    Unknown,
    Named(RwLock<BTreeMap<String, Server>>),
}

/// A server beside the first.
#[derive(Clone)]
enum Server {
    /// Its mods are being hashed, or it waits for its turn.
    Starting,
    /// It could not be made ready. The log says why.
    Failed,
    Hosted(Router),
}

/// Where a request for a name goes.
pub(crate) enum Found {
    Server(Router),
    NoSuchServer,
    Starting,
    Failed,
    ListUnreadable,
}

impl HostedServers {
    /// `first` alone, at the bare address.
    pub fn new(first: Arc<ServerContext>) -> Self {
        Self {
            first,
            others: Others::None,
        }
    }

    /// `first`, and servers with these names that are still to be made ready.
    pub fn with_others(first: Arc<ServerContext>, names: impl IntoIterator<Item = String>) -> Self {
        let starting = names.into_iter().map(|name| (name, Server::Starting));
        Self {
            first,
            others: Others::Named(RwLock::new(starting.collect())),
        }
    }

    /// `first`, on a host whose list of the others cannot be read.
    pub fn with_unreadable_list(first: Arc<ServerContext>) -> Self {
        Self {
            first,
            others: Others::Unknown,
        }
    }

    /// The server `name` answers from now on.
    pub fn host(&self, name: &str, ctx: Arc<ServerContext>) {
        self.set(name, Server::Hosted(router(ctx)));
    }

    /// The server `name` says from now on that it could not be started.
    pub fn give_up(&self, name: &str) {
        self.set(name, Server::Failed);
    }

    fn set(&self, name: &str, server: Server) {
        if let Others::Named(others) = &self.others {
            let mut others = others.write().unwrap_or_else(PoisonError::into_inner);
            others.insert(name.to_string(), server);
        }
    }

    pub(crate) fn find(&self, name: &str) -> Found {
        let others = match &self.others {
            Others::None => return Found::NoSuchServer,
            Others::Unknown => return Found::ListUnreadable,
            Others::Named(others) => others,
        };
        let others = others.read().unwrap_or_else(PoisonError::into_inner);
        match others.get(name) {
            None => Found::NoSuchServer,
            Some(Server::Starting) => Found::Starting,
            Some(Server::Failed) => Found::Failed,
            Some(Server::Hosted(router)) => Found::Server(router.clone()),
        }
    }

    /// The routes of all of them.
    pub fn router(self: &Arc<Self>) -> Router {
        let first = router(self.first.clone());
        match self.others {
            Others::None => first,
            Others::Unknown | Others::Named(_) => host_router(first, self.clone()),
        }
    }
}
