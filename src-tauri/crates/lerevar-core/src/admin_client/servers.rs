//! The servers of a host as its co-admins see, make and remove them.
//!
//! These requests go to the host's own address. A server has the address below it
//! that its name says ([`server_address`]), and what a co-admin does to the server
//! itself is `super::server`, at that address.
//!
//! What a host says is shown, and decides neither where a request goes nor how much
//! there is to show: a name is part of an address only if a server can have it.

use std::collections::HashSet;

use reqwest::Url;
use serde::Serialize;
use ts_rs::TS;

use super::client::{AdminClient, Takes};
use super::host_text::{host_name, host_words};
use super::problem::{AdminProblem, AdminProblemKind};
use crate::admin::{AdminNewServer, AdminServer, AdminServerDeleted, AdminServers};
use crate::hosted_servers::check_server_name;

const SERVERS_ROUTE: &str = "/admin/servers";

/// More than any host has.
const MAX_SERVERS: usize = 1_000;

/// The servers of a host, and whether there can be another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HostServers {
    /// The host's own.
    pub address: String,
    pub can_make: bool,
    /// Why not, in the host's words, which are for the co-admin.
    pub cannot_make_because: Option<String>,
    pub free_ports: u32,
    /// The first server first. No two have the same name.
    pub servers: Vec<HostServer>,
}

/// One server of a host, with words that can be shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HostServer {
    #[serde(flatten)]
    pub server: AdminServer,
    /// What players enter, in full. `None` for a name that no server can have, and
    /// then nothing can be done to it.
    pub address: Option<String>,
}

impl HostServers {
    fn of(list: AdminServers, host: &str) -> Self {
        let mut names = HashSet::new();
        let servers = list.servers.into_iter();
        Self {
            address: host.to_string(),
            can_make: list.can_make,
            cannot_make_because: list.cannot_make_because.as_deref().map(host_words),
            free_ports: list.free_ports,
            servers: servers
                .take(MAX_SERVERS)
                .map(|server| HostServer::of(server, host))
                .filter(|server| names.insert(server.server.name.clone()))
                .collect(),
        }
    }

    /// The server `name`, which is empty for the first.
    pub fn find(&self, name: &str) -> Option<&AdminServer> {
        let mut servers = self.servers.iter().map(|server| &server.server);
        servers.find(|server| server.name == name)
    }
}

impl HostServer {
    /// `host` is the host's own address.
    fn of(server: AdminServer, host: &str) -> Self {
        let name = |text: Option<String>| text.as_deref().map(host_name);
        // What is no time cannot be shown as one.
        let time = |text: Option<String>| {
            text.filter(|text| chrono::DateTime::parse_from_rfc3339(text).is_ok())
        };
        Self {
            address: server_address(host, &server.name).ok(),
            server: AdminServer {
                first: server.name.is_empty(),
                name: host_name(&server.name),
                display_name: host_name(&server.display_name),
                error: server.error.as_deref().map(host_words),
                created_at: time(server.created_at),
                created_by: name(server.created_by),
                removed_at: time(server.removed_at),
                removed_by: name(server.removed_by),
                deletable_from: time(server.deletable_from),
                ..server
            },
        }
    }
}

/// The address of the server `name` on the host at `host`. The first server has the
/// empty name, and the host's own address.
pub fn server_address(host: &str, name: &str) -> Result<String, AdminProblem> {
    if name.is_empty() {
        return Ok(host.to_string());
    }
    check_server_name(name).map_err(AdminProblem::local)?;
    Ok(format!("{host}/{name}"))
}

/// The host's own address, if `address` is that of its server `name`: the one
/// without its last segment, which has to be that name. So nothing else than this
/// one step can come of what a host calls its server.
pub fn address_above(address: &str, name: &str) -> Option<String> {
    check_server_name(name).ok()?;
    let below = format!("/{name}");
    if !Url::parse(address).ok()?.path().ends_with(&below) {
        return None;
    }
    address.strip_suffix(&below).map(str::to_string)
}

pub async fn read_servers(host: &AdminClient) -> Result<HostServers, AdminProblem> {
    let reply = host.get(SERVERS_ROUTE).await?.into_success()?;
    Ok(HostServers::of(reply.parse()?, host.base_url()))
}

/// Makes a server, which takes as long as copying and reading its mods. If the
/// connection breaks meanwhile the host goes on, and its list has the server.
pub async fn make_server(
    host: &AdminClient,
    new: &AdminNewServer,
) -> Result<HostServer, AdminProblem> {
    check_server_name(&new.name).map_err(AdminProblem::local)?;
    let reply = host
        .post_json_long(SERVERS_ROUTE, new, Takes::Copying)
        .await?;
    Ok(HostServer::of(
        reply.into_success()?.parse()?,
        host.base_url(),
    ))
}

/// Stops a server. Nothing of it is deleted.
pub async fn remove_server(host: &AdminClient, name: &str) -> Result<HostServer, AdminProblem> {
    let reply = host.delete(&route(name)?, None).await?;
    Ok(HostServer::of(
        reply.into_success()?.parse()?,
        host.base_url(),
    ))
}

/// Starts a server again that was removed, or that could not be started.
pub async fn restore_server(host: &AdminClient, name: &str) -> Result<HostServer, AdminProblem> {
    let route = format!("{}/restore", route(name)?);
    let reply = host.post_long(&route, None, Takes::Copying).await?;
    Ok(HostServer::of(
        reply.into_success()?.parse()?,
        host.base_url(),
    ))
}

/// Deletes a removed server for good. Returns what is left of it, if anything.
pub async fn purge_server(host: &AdminClient, name: &str) -> Result<Option<String>, AdminProblem> {
    let route = format!("{}/purge", route(name)?);
    let reply = host.post_long(&route, None, Takes::Copying).await?;
    let reply = reply.into_success()?;
    let deleted: AdminServerDeleted = reply.parse()?;
    Ok(deleted.note.as_deref().map(host_words))
}

/// The first server has none of these.
fn route(name: &str) -> Result<String, AdminProblem> {
    check_server_name(name).map_err(AdminProblem::local)?;
    Ok(format!("{SERVERS_ROUTE}/{name}"))
}

/// Whether an address that has no list of servers may be that of one server of a
/// host that has.
pub(super) fn may_be_below_the_host(problem: &AdminProblem) -> bool {
    use AdminProblemKind::{Refused, Unsupported};
    matches!(problem.kind, Refused | Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_is_one_step_above_its_server_and_nowhere_else() {
        for (address, name, above) in [
            (
                "https://mw.example.org/friday",
                "friday",
                Some("https://mw.example.org"),
            ),
            (
                "https://example.org/lerevar/friday",
                "friday",
                Some("https://example.org/lerevar"),
            ),
            // The last segment is another name, or no name of a server.
            ("https://mw.example.org/friday", "monday", None),
            ("https://mw.example.org/friday", "day", None),
            ("https://mw.example.org/friday", "", None),
            ("https://mw.example.org/a/friday", "a/friday", None),
            ("https://mw.example.org/admin", "admin", None),
            // The host's name is no segment.
            ("https://friday", "friday", None),
            ("https://mw.example.org", "example", None),
        ] {
            let found = address_above(address, name);
            assert_eq!(found.as_deref(), above, "for {name} at {address}");
        }
    }

    #[test]
    fn a_name_that_no_server_can_have_makes_no_address() {
        let of = |name: &str| server_address("https://mw.example.org", name);
        assert_eq!(of("").unwrap(), "https://mw.example.org");
        assert_eq!(of("friday").unwrap(), "https://mw.example.org/friday");
        for name in [
            "..",
            "/evil.example",
            "a/b",
            "@evil.example",
            "admin",
            "a?b",
        ] {
            assert!(of(name).is_err(), "{name}");
        }
    }
}
