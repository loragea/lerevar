//! What `/admin/servers` answers: the servers of a host, as its co-admins see them.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// `GET /admin/servers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminServers {
    /// Whether a co-admin can make another server now.
    pub can_make: bool,
    /// Why not, and what the owner can do about it.
    pub cannot_make_because: Option<String>,
    /// How many of the game ports that the owner has opened no server has.
    pub free_ports: u32,
    /// The first server first, and the others in the order of the host's list.
    pub servers: Vec<AdminServer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum AdminServerState {
    /// It is being copied.
    Making,
    /// Its mods are being looked through, or it waits for its turn.
    Starting,
    /// Players can sync with it. Whether its game runs is
    /// [`AdminServer::game_server_running`].
    Running,
    /// It could not be started. [`AdminServer::error`] says why.
    Failed,
    /// The owner has put it on the list since the host started. A restore starts it.
    NotStarted,
    Removed,
}

/// One server of a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminServer {
    /// Its word in the address, and empty for the first server.
    pub name: String,
    pub display_name: String,
    /// The one at the host's own address, which cannot be removed.
    pub first: bool,
    pub state: AdminServerState,
    pub error: Option<String>,
    /// `null` when it is not known.
    pub game_port: Option<u16>,
    /// `null` for one that is not hosted, and on a host that runs no game servers.
    pub game_server_running: Option<bool>,
    /// RFC 3339, as the times below.
    pub created_at: Option<String>,
    pub created_by: Option<String>,
    pub removed_at: Option<String>,
    pub removed_by: Option<String>,
    /// Whether it may be deleted for good now.
    pub deletable: bool,
    /// From when on a removed server may be.
    pub deletable_from: Option<String>,
}

/// What `POST /admin/servers` is sent. It has the server's password, so it is not to be
/// had as text for a log: there is no `Debug`.
#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct AdminNewServer {
    /// Its word in the address, which never changes.
    pub name: String,
    /// What players' apps and TES3MP call it.
    pub display_name: String,
    pub password: String,
    /// As many as the server it is made from with `null`.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max_players: Option<u32>,
    /// The server whose TES3MP, and mods, it gets. `null` is the first.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub copy_of: Option<String>,
    /// Whether it gets the mods too, or begins without any.
    pub with_mods: bool,
}

/// `POST /admin/servers/{name}/purge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminServerDeleted {
    pub name: String,
    /// What has not been deleted with it, if anything.
    pub note: Option<String>,
}
