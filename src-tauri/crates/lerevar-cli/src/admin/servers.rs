//! `lerevar-cli admin server …`: which servers the host has.

use std::io::Write;
use std::path::Path;

use lerevar_core::admin::{AdminNewServer, AdminServer, AdminServerDeleted, AdminServers};
use lerevar_core::admin_client::{AdminClient, Takes};
use lerevar_core::hosted_servers::{check_server_name, KEPT_DAYS};

use super::{confirm, parse, raw, render};
use crate::cli::{AdminOptions, ServerAction};

const SERVERS_ROUTE: &str = "/admin/servers";

pub(super) const PASSWORD_ENV_VAR: &str = "LEREVAR_SERVER_PASSWORD";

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
        ServerAction::Add {
            name,
            display_name,
            password_file,
            max_players,
            copy_of,
            without_mods,
        } => {
            check_server_name(name)?;
            let environment = std::env::var(PASSWORD_ENV_VAR).ok();
            let new = AdminNewServer {
                name: name.clone(),
                display_name: display_name.clone(),
                password: password(password_file.as_deref(), environment)?,
                max_players: *max_players,
                copy_of: copy_of.clone(),
                with_mods: !without_mods,
            };
            eprintln!("Making the server. Copying the mods and hashing them can take minutes.");
            client.post_json(SERVERS_ROUTE, &new, None).await?
        }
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
            client
                .post_long(&format!("{route}/restore"), None, Takes::Copying)
                .await?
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
            client
                .post_long(&format!("{route}/purge"), None, Takes::Copying)
                .await?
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
        // One that was made today may go at once.
        if !server.deletable {
            write!(out, "It is kept for {KEPT_DAYS} days at least. ")
                .map_err(super::write_error)?;
        }
        writeln!(out, "`server restore {name}` brings it back.").map_err(super::write_error)?;
    }
    if let ServerAction::Add { name, .. } = action {
        writeln!(
            out,
            "Players enter {base}/{name} in the app, and the password. Its mods are changed with \
             --server {name}."
        )
        .map_err(super::write_error)?;
    }
    Ok(())
}

/// The password as it is written, but for the line break that an editor puts behind it.
/// It is never an argument, which every user of this machine could read, and no message
/// has it.
fn password(file: Option<&Path>, environment: Option<String>) -> Result<String, String> {
    let Some(file) = file else {
        return environment.ok_or(format!(
            "The server needs a password. Name a file that has it with --password-file, or \
             export {PASSWORD_ENV_VAR}."
        ));
    };
    password_in(file)
}

pub(super) fn password_in(file: &Path) -> Result<String, String> {
    let mut password = std::fs::read_to_string(file)
        .map_err(|error| format!("Cannot read the password in {}: {error}", file.display()))?;
    if password.ends_with('\n') {
        password.pop();
        if password.ends_with('\r') {
            password.pop();
        }
    }
    Ok(password)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_taken_as_it_is_written() {
        let path = std::env::temp_dir().join(format!("lerevar-password-{}", std::process::id()));
        for (written, taken) in [
            ("secret", "secret"),
            ("a # b\n", "a # b"),
            ("a\r\n", "a"),
            // The host says what is wrong with these.
            (" a \n\n", " a \n"),
            ("", ""),
        ] {
            std::fs::write(&path, written).unwrap();
            let read = password(Some(&path), Some("other".to_string()));
            assert_eq!(read, Ok(taken.to_string()));
        }
        std::fs::remove_file(&path).unwrap();
        assert!(password(Some(&path), Some("other".to_string())).is_err());
        assert_eq!(password(None, Some("a".to_string())), Ok("a".to_string()));
        let missing = password(None, None).unwrap_err();
        assert!(missing.contains("--password-file"), "{missing}");
    }
}
