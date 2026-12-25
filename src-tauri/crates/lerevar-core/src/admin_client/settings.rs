//! The settings of a server that co-admins change: what it is called, for how many
//! players it is, its password, and whether TES3MP's public list shows it. They are
//! written at once, and the game has them from its next start on.

use super::client::AdminClient;
use super::host_text::{host_name, host_words};
use super::problem::AdminProblem;
use crate::admin::{AdminServerSettings, AdminServerSettingsChange};

const SETTINGS_ROUTE: &str = "/admin/settings";

/// The texts are the host's, and shown to the co-admin.
fn cleaned(settings: AdminServerSettings) -> AdminServerSettings {
    let fixed_because = settings.display_name_fixed_because.as_deref();
    AdminServerSettings {
        display_name: host_name(&settings.display_name),
        display_name_fixed_because: fixed_because.map(host_words),
        ..settings
    }
}

/// `None` from a host that is older than these settings.
pub async fn read_settings(
    server: &AdminClient,
) -> Result<Option<AdminServerSettings>, AdminProblem> {
    use super::problem::AdminProblemKind::Unsupported;
    let reply = server.get(SETTINGS_ROUTE).await?.into_success();
    let settings: AdminServerSettings = match reply {
        Ok(reply) => reply.parse()?,
        Err(problem) if problem.kind == Unsupported => return Ok(None),
        Err(problem) => return Err(problem),
    };
    Ok(Some(cleaned(settings)))
}

pub async fn change_settings(
    server: &AdminClient,
    change: &AdminServerSettingsChange,
) -> Result<AdminServerSettings, AdminProblem> {
    let reply = server.post_json(SETTINGS_ROUTE, change, None).await?;
    let settings: AdminServerSettings = reply.into_success()?.parse()?;
    Ok(cleaned(settings))
}
