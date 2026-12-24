//! `lerevar-cli admin server …`: which servers the host has.

use std::io::Write;

use lerevar_core::admin::{AdminServer, AdminServerDeleted, AdminServers};
use lerevar_core::admin_client::AdminClient;
use lerevar_core::hosted_servers::{check_server_name, KEPT_DAYS};

use super::{confirm, parse, raw, render};
use crate::cli::{AdminOptions, ServerAction};

const SERVERS_ROUTE: &str = "/admin/servers";

pub async fn run(
    client: &AdminClient,
    options: &AdminOptions,
    action: &ServerAction,
    out: &mut dyn Write,
) -> Result<(), String> {
    if options.server.is_some() {
        return Err(
            "--server is for commands to one server. Leave it out, and name the server after \
             the command."
                .to_string(),
        );
    }
    let base = client.base_url();
    let response = match action {
        ServerAction::List => client.get(SERVERS_ROUTE).await?,
        ServerAction::Remove { name, yes } => {
            let route = route(name)?;
            let question = format!(
                "Removing \"{name}\" stops its game and lets nobody join {base}/{name} any more. \
                 Nothing is deleted, and `server restore {name}` brings it back. Continue?"
            );
            if !yes && !confirm(&question)? {
                return cancelled(out);
            }
            client.delete(&route, None).await?
        }
        ServerAction::Restore { name } => {
            let route = route(name)?;
            client.post_long(&format!("{route}/restore"), None).await?
        }
        ServerAction::Purge { name, yes } => {
            let route = route(name)?;
            let question = format!(
                "Purging \"{name}\" deletes its world, its characters and its mods for good. \
                 Continue?"
            );
            if !yes && !confirm(&question)? {
                return cancelled(out);
            }
            client.post_long(&format!("{route}/purge"), None).await?
        }
    }
    .into_success()?;
    if options.json {
        return raw(&response.body, out);
    }

    if let ServerAction::List = action {
        let list: AdminServers = parse(&response.body)?;
        return render::servers(&list, base, out);
    }
    if let ServerAction::Purge { name, .. } = action {
        let deleted: AdminServerDeleted = parse(&response.body)?;
        return render::server_deleted(name, &deleted, out);
    }
    let server: AdminServer = parse(&response.body)?;
    render::server(&server, base, out)?;
    if let ServerAction::Remove { name, .. } = action {
        writeln!(
            out,
            "It is kept for {KEPT_DAYS} days at least. `server restore {name}` brings it back."
        )
        .map_err(super::write_error)?;
    }
    Ok(())
}

/// Not for the host's sake, which looks at the name itself: a `/` in it would make
/// another address of this.
fn route(name: &str) -> Result<String, String> {
    check_server_name(name)?;
    Ok(format!("{SERVERS_ROUTE}/{name}"))
}

fn cancelled(out: &mut dyn Write) -> Result<(), String> {
    writeln!(out, "Cancelled; nothing was changed.").map_err(super::write_error)
}
