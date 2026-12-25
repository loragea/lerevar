//! `lerevar-cli admin settings`: the display name, the player limit and the password of
//! one server, and whether TES3MP's public list shows it.

use std::io::Write;

use lerevar_core::admin::{AdminServerSettings, AdminServerSettingsChange};
use lerevar_core::admin_client::AdminClient;

use super::servers::{password_in, PASSWORD_ENV_VAR};
use super::{parse, raw, render};
use crate::cli::{AdminOptions, SettingsAction};

const SETTINGS_ROUTE: &str = "/admin/settings";

pub async fn run(
    client: &AdminClient,
    options: &AdminOptions,
    action: Option<&SettingsAction>,
    out: &mut dyn Write,
) -> Result<(), String> {
    let response = match action {
        None => client.get(SETTINGS_ROUTE).await?,
        Some(SettingsAction::Set {
            display_name,
            max_players,
            password_file,
            password_from_env,
            listed,
        }) => {
            let password = match password_file {
                Some(file) => Some(password_in(file)?),
                None if *password_from_env => Some(password_of_environment()?),
                None => None,
            };
            let change = AdminServerSettingsChange {
                display_name: display_name.clone(),
                password,
                max_players: *max_players,
                listed_publicly: *listed,
            };
            if change.is_empty() {
                return Err(
                    "Say what to change: --display-name, --max-players, --password-file, \
                     --password-from-env or --listed."
                        .to_string(),
                );
            }
            client.post_json(SETTINGS_ROUTE, &change, None).await?
        }
    }
    .into_success()?;
    if options.json {
        return raw(&response.body, out);
    }
    let settings: AdminServerSettings = parse(&response.body)?;
    render::settings(&settings, client.base_url(), out)
}

fn password_of_environment() -> Result<String, String> {
    std::env::var(PASSWORD_ENV_VAR)
        .map_err(|_| format!("There is no password in {PASSWORD_ENV_VAR}. Export it first."))
}
