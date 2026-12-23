//! The hosts somebody is a co-admin of, and the token for each.
//!
//! A token can change what a whole group of players downloads, so it has a
//! file of its own beside `config.json`, whose contents go to the web view.
//! It leaves this module only inside an [`AdminClient`] for the address it was
//! entered with. The web view names a host by its id ([`SavedHost`]).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::client::AdminClient;
use super::problem::{AdminProblem, AdminProblemKind};
use super::server::{read_server, ManagedServer};
use crate::admin::write_private;
use crate::data::{InstanceConfig, LerevarConfig};
use crate::sync_client::{base_url, resolve_reachable_host};

const HOSTS_FILE: &str = "co-admin-hosts.json";

const MAX_TOKEN_LENGTH: usize = 256;

/// Neither `Debug` nor `TS`, so that it is not printed or exported by mistake.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostRecord {
    id: String,
    /// As [`AdminAddress::address`].
    address: String,
    /// Other addresses that led here ([`FoundAddress::looked_for`]). They tell
    /// which joined servers this host runs, and no token is sent to them.
    #[serde(default)]
    also_at: Vec<String>,
    /// What the host last called its server.
    #[serde(default)]
    server_name: Option<String>,
    token: String,
}

#[derive(Default, Serialize, Deserialize)]
struct HostsFile {
    #[serde(default)]
    hosts: Vec<HostRecord>,
}

/// A saved host as everybody but the HTTP client sees it: without the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SavedHost {
    pub id: String,
    #[serde(flatten)]
    pub address: AdminAddress,
    pub server_name: Option<String>,
    /// The joined servers that are at this address.
    pub instance_ids: Vec<String>,
}

/// Where a token is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminAddress {
    /// A full `http(s)://` address, written out in plain ASCII.
    pub address: String,
    /// Whether others on the way there can read the token.
    pub readable_on_the_way: bool,
}

/// What [`AdminAddress::find`] came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FoundAddress {
    #[serde(flatten)]
    pub address: AdminAddress,
    /// The address that was typed, written out. A server that was joined with it
    /// is still known by it, also if it leads to another one.
    pub looked_for: String,
}

impl AdminAddress {
    /// The address that `host`, as somebody types it, stands for.
    pub fn of(host: &str, port: u16) -> Result<Self, String> {
        let base = base_url(host, port)?;
        let url = Url::parse(&base).map_err(|error| format!("{base} is no address: {error}."))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err("The address must not contain a user name or password.".to_string());
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err("The address must not contain a ? or a #.".to_string());
        }
        let name = url.host_str().ok_or(format!("{base} names no host."))?;
        let loopback = name == "localhost"
            || name
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        Ok(Self {
            address: url.as_str().trim_end_matches('/').to_string(),
            readable_on_the_way: url.scheme() != "https" && !loopback,
        })
    }

    /// [`AdminAddress::of`] for the address that answers: a bare name that is
    /// only reached over HTTPS becomes that, as when a server is joined, and an
    /// address that sends its visitors to the same host over HTTPS becomes that
    /// too. No token is sent, so its owner sees first where it will go.
    pub async fn find(host: &str, port: u16) -> Result<FoundAddress, AdminProblem> {
        // Checked first, so that an address that will not do is not contacted.
        let looked_for = Self::of(host, port).map_err(AdminProblem::local)?.address;
        let unreachable =
            |message: String| AdminProblem::new(AdminProblemKind::Unreachable, message);
        let host = resolve_reachable_host(host, port)
            .await
            .map_err(unreachable)?;
        let found = Self::of(&host, port).map_err(AdminProblem::local)?;
        Ok(FoundAddress {
            address: found.moved_to_https().await.unwrap_or(found),
            looked_for,
        })
    }

    async fn moved_to_https(&self) -> Option<Self> {
        if self.address.starts_with("https://") {
            return None;
        }
        let reply = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .ok()?
            .get(format!("{}/ping", self.address))
            .send()
            .await
            .ok()?;
        if !reply.status().is_redirection() {
            return None;
        }
        let location = reply.headers().get(reqwest::header::LOCATION)?;
        let target = Self::of(location.to_str().ok()?.strip_suffix("/ping")?, 443).ok()?;
        let host_of = |address: &str| Url::parse(address).ok()?.host_str().map(str::to_string);
        (target.address.starts_with("https://")
            && host_of(&target.address) == host_of(&self.address))
        .then_some(target)
    }
}

/// The file with the saved hosts. One for the whole app, since a change reads
/// the file and writes it back.
pub struct SavedHosts {
    path: PathBuf,
    changing: Mutex<()>,
}

impl SavedHosts {
    /// The hosts kept beside this `config.json`.
    pub fn beside(config_path: &Path) -> Self {
        Self {
            path: config_path.with_file_name(HOSTS_FILE),
            changing: Mutex::new(()),
        }
    }

    pub fn list(&self, config: &LerevarConfig) -> Result<Vec<SavedHost>, AdminProblem> {
        let joined: Vec<(&InstanceConfig, String)> = config
            .synced_instances
            .iter()
            .flatten()
            .filter_map(|instance| {
                let host = instance.remote_host.as_deref()?;
                let address = AdminAddress::of(host, instance.remote_sync_port?).ok()?;
                Some((instance, address.address))
            })
            .collect();
        self.read()?
            .into_iter()
            .map(|record| {
                Ok(SavedHost {
                    instance_ids: joined
                        .iter()
                        .filter(|(_, address)| {
                            *address == record.address || record.also_at.contains(address)
                        })
                        .map(|(instance, _)| instance.id.clone())
                        .collect(),
                    address: AdminAddress::of(&record.address, 0).map_err(AdminProblem::local)?,
                    id: record.id,
                    server_name: record.server_name,
                })
            })
            .collect()
    }

    /// Saves `token` for `address`, once the host there has accepted it. An
    /// address that is saved already keeps its id and gets the new token.
    /// `looked_for` is [`FoundAddress::looked_for`].
    pub async fn add(
        &self,
        address: &str,
        looked_for: &str,
        token: &str,
    ) -> Result<String, AdminProblem> {
        let written_out = |address: &str| {
            AdminAddress::of(address, 0)
                .map(|address| address.address)
                .map_err(AdminProblem::local)
        };
        let address = written_out(address)?;
        let looked_for = written_out(looked_for)?;
        let token = token.trim();
        if token.is_empty()
            || token.len() > MAX_TOKEN_LENGTH
            || !token.chars().all(|c| c.is_ascii_graphic())
        {
            return Err(AdminProblem::local(
                "That is not a co-admin token. It is one line of letters and digits.",
            ));
        }
        // What is saved has worked once. A token whose role does not even
        // allow looking is a token all the same.
        let server_name = match read_server(&client_for(&address, token)?).await {
            Ok(server) => server.status.instance_name,
            Err(problem) if problem.kind == AdminProblemKind::NotAllowed => None,
            Err(problem) => return Err(problem),
        };

        self.change(|hosts| {
            let also = (looked_for != address).then_some(looked_for);
            let known = hosts.iter_mut().find(|host| host.address == address);
            if let Some(host) = known {
                host.token = token.to_string();
                host.server_name = server_name;
                host.also_at
                    .extend(also.filter(|also| !host.also_at.contains(also)));
                return host.id.clone();
            }
            let id = uuid::Uuid::new_v4().to_string();
            hosts.push(HostRecord {
                id: id.clone(),
                address,
                also_at: also.into_iter().collect(),
                server_name,
                token: token.to_string(),
            });
            id
        })
    }

    /// Forgets the host and its token.
    pub fn forget(&self, id: &str) -> Result<(), AdminProblem> {
        self.change(|hosts| hosts.retain(|host| host.id != id))
    }

    /// The client for a saved host, which carries the token to its address.
    pub fn client(&self, id: &str) -> Result<AdminClient, AdminProblem> {
        let host = self
            .read()?
            .into_iter()
            .find(|host| host.id == id)
            .ok_or_else(|| AdminProblem::local("This host is not saved any more."))?;
        client_for(&host.address, &host.token)
    }

    /// Reads the server of a saved host, and keeps its name for the list.
    pub async fn read_server(&self, id: &str) -> Result<ManagedServer, AdminProblem> {
        let server = read_server(&self.client(id)?).await?;
        let name = &server.status.instance_name;
        let outdated = |host: &HostRecord| host.id == id && host.server_name != *name;
        if self.read()?.iter().any(outdated) {
            self.change(|hosts| {
                if let Some(host) = hosts.iter_mut().find(|host| outdated(host)) {
                    host.server_name.clone_from(name);
                }
            })?;
        }
        Ok(server)
    }

    fn read(&self) -> Result<Vec<HostRecord>, AdminProblem> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(AdminProblem::local(format!(
                    "Failed to read {}: {error}",
                    self.path.display()
                )))
            }
        };
        // Without serde's own words, which may quote the file.
        serde_json::from_str::<HostsFile>(&raw)
            .map(|file| file.hosts)
            .map_err(|error| {
                AdminProblem::local(format!(
                    "{} is damaged at line {}. Delete it, and add your hosts again.",
                    self.path.display(),
                    error.line()
                ))
            })
    }

    fn change<T>(&self, change: impl FnOnce(&mut Vec<HostRecord>) -> T) -> Result<T, AdminProblem> {
        let _changing = self
            .changing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut hosts = self.read()?;
        let result = change(&mut hosts);
        let contents = serde_json::to_string_pretty(&HostsFile { hosts })
            .map_err(|error| AdminProblem::local(format!("Failed to save the host: {error}")))?;
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| {
                AdminProblem::local(format!("Failed to create {}: {error}", folder.display()))
            })?;
        }
        write_private(&self.path, contents.as_bytes()).map_err(AdminProblem::local)?;
        Ok(result)
    }
}

fn client_for(address: &str, token: &str) -> Result<AdminClient, AdminProblem> {
    AdminClient::new(address, 0, token.to_string())
        .map(AdminClient::with_time_limit)
        .map_err(AdminProblem::local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_written_out_and_says_whether_the_token_can_be_read() {
        let of = |host: &str| AdminAddress::of(host, 25567).unwrap();
        for (typed, address, readable) in [
            ("myhost", "http://myhost:25567", true),
            ("192.168.1.5", "http://192.168.1.5:25567", true),
            ("https://MW.example.org/", "https://mw.example.org", false),
            (
                "https://example.org/lerevar/",
                "https://example.org/lerevar",
                false,
            ),
            ("http://127.0.0.1:1234", "http://127.0.0.1:1234", false),
            // The address shown is the address the token goes to.
            ("https://exämple.org", "https://xn--exmple-cua.org", false),
        ] {
            let found = of(typed);
            assert_eq!(found.address, address, "for {typed}");
            assert_eq!(found.readable_on_the_way, readable, "for {typed}");
        }
    }

    #[test]
    fn an_address_that_hides_where_it_leads_is_refused() {
        for bad in [
            "https://mw.example.org@evil.example",
            "https://user:secret@mw.example.org",
            "https://mw.example.org/?a=b",
            "https://mw.example.org/#x",
            "ftp://mw.example.org",
        ] {
            assert!(AdminAddress::of(bad, 25567).is_err(), "{bad} was taken");
        }
    }
}
