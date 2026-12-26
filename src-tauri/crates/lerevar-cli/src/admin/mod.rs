//! `lerevar-cli admin` — the co-admin surface for a headless host.
//!
//! The HTTP client and the load-order edits are `lerevar_core::admin_client`,
//! which the desktop app's co-admin page uses too. What is here is the command
//! line's own: picking a token out of three possible sources ([`token`]), and
//! printing ([`render`]).
//!
//! Every command takes the same shape: build the request, let the host decide,
//! print either its raw body (`--json`) or a summary ([`render`]). Business
//! logic stays on the host — the CLI never writes to the host's filesystem,
//! never decides what an apply does, and never validates a load order the
//! host is about to validate itself.

pub mod render;
mod render_scripts;
mod scripts;
mod servers;
mod settings;
pub mod token;

use std::io::Write;

use lerevar_core::admin::{AdminStatus, StagedPackage};
use lerevar_core::admin_client::server::stage_edit;
use lerevar_core::admin_client::{
    load_order, open_for_host, package_name_from_archive, AdminClient, AdminProblem, Takes,
};
use lerevar_core::config::lerevar_user_data_dir;
use lerevar_core::hosted_servers::check_server_name;
use lerevar_core::instance_data::LoadOrder;
use lerevar_core::sync_client::{base_url, resolve_reachable_host};

use crate::cli::{AdminAction, AdminOptions, DownloadPageAction, LoadOrderAction};

const STATUS_ROUTE: &str = "/admin/status";
const LOAD_ORDER_ROUTE: &str = "/admin/load-order";
const DOWNLOAD_PAGE_ROUTE: &str = "/admin/download-page";

/// Builds the client for `options`, failing before any request when the host
/// address is unusable or no token was given.
///
/// The address is then resolved by `lerevar_core`'s
/// `resolve_reachable_host` — the rule the desktop app's connection form
/// uses — so a bare hostname that only answers over HTTPS (a host behind a
/// reverse proxy) is reached at `https://{host}`, with a note on stderr.
pub async fn connect(options: &AdminOptions) -> Result<AdminClient, String> {
    let host = options
        .host
        .as_deref()
        .ok_or_else(|| "No host. Pass --host <hostname, IP, or http(s):// URL>.".to_string())?;
    let token = token::resolve_token(
        options.token.as_deref(),
        options.token_file.as_deref(),
        token::token_from_environment().as_deref(),
    )?;
    let resolved = resolve_reachable_host(host, options.port).await?;
    if resolved != host {
        eprintln!(
            "lerevar-cli admin: nothing answered on port {}; using {resolved}. Pass --host {resolved} to skip the retry.",
            options.port
        );
    }
    let address = match &options.server {
        None => resolved,
        Some(name) => {
            check_server_name(name)?;
            format!("{}/{name}", base_url(&resolved, options.port)?)
        }
    };
    AdminClient::new(&address, options.port, token)
}

/// Runs one `admin` subcommand against `client`, writing what a person reads
/// to `out`.
///
/// The client is passed in rather than built here so a test can drive these
/// against an in-process server, and so `--json` and the summary path share
/// exactly one request each.
pub async fn run(
    client: &AdminClient,
    options: &AdminOptions,
    action: &AdminAction,
    out: &mut dyn Write,
) -> Result<(), String> {
    match action {
        AdminAction::Status => {
            let response = client.get(STATUS_ROUTE).await?.into_success()?;
            if options.json {
                return raw(&response.body, out);
            }
            let status: AdminStatus = parse(&response.body)?;
            render::status(&status, client.base_url(), out)
        }

        AdminAction::Upload { archive, name } => {
            let name = match name {
                Some(name) => lerevar_core::admin::validate_staged_package_name(name)?,
                None => package_name_from_archive(archive)
                    .map_err(|reason| format!("{reason} Pass --name."))?,
            };
            let mut told = false;
            let repacking = move |_, _| {
                if !std::mem::replace(&mut told, true) {
                    eprintln!(
                        "lerevar-cli admin: making a .zip of it, which is what a host takes."
                    );
                }
            };
            // A token that is not accepted is found out before the work.
            client.get("/admin/status").await?.into_success()?;
            let folder = lerevar_user_data_dir()?;
            let file = open_for_host(archive, &folder, Default::default(), repacking).await?;
            let response = client
                .put_file(&format!("/admin/packages/{name}"), file, |_, _| Ok(()))
                .await?
                .into_success()?;
            if options.json {
                return raw(&response.body, out);
            }
            let staged: StagedPackage = parse(&response.body)?;
            render::uploaded(&staged, out)
        }

        AdminAction::Remove { name } => {
            let response = client
                .delete(&format!("/admin/packages/{name}"), None)
                .await?
                .into_success()?;
            if options.json {
                return raw(&response.body, out);
            }
            writeln!(out, "Marked \"{name}\" for removal at apply.").map_err(write_error)?;
            pending_from(&response.body, out)
        }

        AdminAction::LoadOrder { action } => load_order_command(client, options, action, out).await,

        AdminAction::Enable { name } => {
            edit_load_order(client, options, out, |order| {
                let resolved = load_order::set_enabled(order, name, true)?;
                Ok(format!("Enabled \"{resolved}\" in the staged load order."))
            })
            .await
        }

        AdminAction::Disable { name } => {
            edit_load_order(client, options, out, |order| {
                let resolved = load_order::set_enabled(order, name, false)?;
                Ok(format!("Disabled \"{resolved}\" in the staged load order."))
            })
            .await
        }

        AdminAction::Order { names } => {
            edit_load_order(client, options, out, |order| {
                load_order::reorder(order, names)?;
                Ok(format!(
                    "Moved {} to the front of the staged load order.",
                    names.join(", ")
                ))
            })
            .await
        }

        AdminAction::Apply => {
            let response = client
                .post_long("/admin/apply", None, Takes::Copying)
                .await?
                .into_success()?;
            if options.json {
                return raw(&response.body, out);
            }
            render::applied(&response.json()?, out)
        }

        AdminAction::Discard => {
            let response = client.post("/admin/discard", None).await?.into_success()?;
            if options.json {
                return raw(&response.body, out);
            }
            writeln!(out, "Staging cleared.").map_err(write_error)?;
            pending_from(&response.body, out)
        }

        AdminAction::DownloadPage { action } => {
            let response = match action {
                DownloadPageAction::Set { address } => {
                    client
                        .post_json(
                            DOWNLOAD_PAGE_ROUTE,
                            &serde_json::json!({ "address": address }),
                            None,
                        )
                        .await?
                }
                DownloadPageAction::Remove => client.delete(DOWNLOAD_PAGE_ROUTE, None).await?,
            }
            .into_success()?;
            if options.json {
                return raw(&response.body, out);
            }
            render::download_page(&response.json()?, out)
        }

        AdminAction::Settings { action } => {
            settings::run(client, options, action.as_ref(), out).await
        }

        AdminAction::Scripts { action } => {
            scripts::run(client, options, action.as_ref(), out).await
        }

        AdminAction::Server { action } => servers::run(client, options, action, out).await,

        AdminAction::Restart { yes } => {
            let question = format!(
                "Restarting the TES3MP server at {} kicks everyone connected. Continue?",
                client.base_url()
            );
            if !yes && !confirm(&question)? {
                writeln!(out, "Cancelled; nothing was restarted.").map_err(write_error)?;
                return Ok(());
            }
            let response = client
                .post_long("/admin/restart", None, Takes::AStart)
                .await?
                .into_success()?;
            if options.json {
                return raw(&response.body, out);
            }
            render::restarted(&response.json()?, out)
        }
    }
}

async fn load_order_command(
    client: &AdminClient,
    options: &AdminOptions,
    action: &LoadOrderAction,
    out: &mut dyn Write,
) -> Result<(), String> {
    match action {
        LoadOrderAction::Get { pending } => {
            let response = client.get(LOAD_ORDER_ROUTE).await?.into_success()?;
            if options.json {
                return raw(&response.body, out);
            }
            let view = response.json()?;
            let document = if *pending {
                match view.get("pending") {
                    Some(serde_json::Value::Null) | None => {
                        return Err(
                            "No load order is staged; `load-order get` shows the one on disk."
                                .to_string(),
                        )
                    }
                    Some(document) => document,
                }
            } else {
                view.get("current").ok_or_else(|| {
                    "The host's load-order reply had no \"current\" document.".to_string()
                })?
            };
            raw(
                &serde_json::to_string_pretty(document).map_err(|e| e.to_string())?,
                out,
            )
        }

        LoadOrderAction::Set { file } => {
            let text = std::fs::read_to_string(file)
                .map_err(|error| format!("Failed to read {}: {error}", file.display()))?;
            // Parsed here only to fail on a typo before the upload; the host
            // validates it properly and its verdict is the one that counts.
            let document: LoadOrder = serde_json::from_str(&text).map_err(|error| {
                format!("{} is not a load-order document: {error}", file.display())
            })?;
            let response = client
                .post_json(LOAD_ORDER_ROUTE, &document, None)
                .await?
                .into_success()?;
            if options.json {
                return raw(&response.body, out);
            }
            writeln!(
                out,
                "Staged the load order from {} ({} entries).",
                file.display(),
                document.entries.len()
            )
            .map_err(write_error)?;
            pending_from(&response.body, out)
        }
    }
}

/// The shared body of `enable`, `disable` and `order`: `edit` changes the
/// document the next apply will start from, and the result is staged.
async fn edit_load_order<F>(
    client: &AdminClient,
    options: &AdminOptions,
    out: &mut dyn Write,
    edit: F,
) -> Result<(), String>
where
    F: Fn(&mut LoadOrder) -> Result<String, String>,
{
    let staged = stage_edit(client, |order, _| edit(order).map_err(AdminProblem::local)).await?;

    if options.json {
        return raw(&staged.reply.body, out);
    }
    writeln!(out, "{}", staged.made).map_err(write_error)?;
    writeln!(out, "Staged, not live: run `lerevar-cli admin apply`.").map_err(write_error)?;
    pending_from(&staged.reply.body, out)
}

/// Renders the `pendingChanges` every staging write answers with.
fn pending_from(body: &str, out: &mut dyn Write) -> Result<(), String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Body {
        pending_changes: Option<lerevar_core::admin::AdminPendingChanges>,
    }
    let parsed: Body = parse(body)?;
    render::pending(parsed.pending_changes.as_ref(), out)
}

fn parse<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, String> {
    serde_json::from_str(body)
        .map_err(|error| format!("The host's reply did not parse ({error}): {body}"))
}

fn raw(body: &str, out: &mut dyn Write) -> Result<(), String> {
    writeln!(out, "{}", body.trim_end()).map_err(write_error)
}

fn write_error(error: std::io::Error) -> String {
    format!("Failed to write output: {error}")
}

/// Asks before a command that players notice at once, or that cannot be undone.
fn confirm(question: &str) -> Result<bool, String> {
    eprint!("{question} [y/N] ");
    std::io::stderr().flush().map_err(write_error)?;
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|error| format!("Failed to read the answer: {error}"))?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes" | "Yes"))
}
