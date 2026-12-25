//! Turning `/admin` response bodies into something readable in a terminal.
//!
//! Every command also has a `--json` mode that prints the host's body
//! verbatim, so nothing here has to be parseable — these are the lines a
//! person reads, and the raw body is the one a script reads.

use std::io::Write;

use lerevar_core::admin::{
    AdminPendingChanges, AdminServer, AdminServerDeleted, AdminServerSettings, AdminServerState,
    AdminServers, AdminStatus, StagedPackage,
};
use lerevar_core::admin_client::host_words;

type Out<'a> = &'a mut dyn Write;

fn write_error(error: std::io::Error) -> String {
    format!("Failed to write output: {error}")
}

macro_rules! say {
    ($out:expr, $($arg:tt)*) => {
        writeln!($out, $($arg)*).map_err(write_error)?
    };
}

/// Bytes as a person reads them. Decimal units, because that is what mod
/// hosting sites and the desktop app both quote.
fn bytes(count: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = count as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{count} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// A manifest age in the units a person cares about at that scale.
fn age(seconds: i64) -> String {
    match seconds {
        s if s < 90 => format!("{s} s ago"),
        s if s < 5400 => format!("{} min ago", s / 60),
        s if s < 172_800 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86_400),
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

fn kind_of(package: &StagedPackage) -> &'static str {
    match package.kind {
        lerevar_core::instance_data::PackageKind::Mod => "mod",
        lerevar_core::instance_data::PackageKind::Replacer => "replacer",
    }
}

/// `GET /admin/status`, as a summary.
pub fn status(status: &AdminStatus, base_url: &str, out: Out) -> Result<(), String> {
    say!(out, "Host        {base_url}");

    match (&status.instance_name, &status.instance_id) {
        _ if !status.hosting => say!(
            out,
            "Hosting     no — the host has no instance activated for sync"
        ),
        (Some(name), Some(id)) => say!(out, "Hosting     yes — {name} ({id})"),
        (None, Some(id)) => say!(out, "Hosting     yes — {id}"),
        _ => say!(out, "Hosting     yes"),
    }

    match &status.load_order {
        Some(summary) => say!(
            out,
            "Load order  {}, {} enabled",
            plural(summary.entry_count as usize, "package", "packages"),
            plural(summary.enabled_plugin_count as usize, "plugin", "plugins")
        ),
        None => say!(out, "Load order  none on disk yet"),
    }

    match &status.manifest {
        Some(manifest) => {
            let when = match manifest.age_seconds {
                Some(seconds) => format!("{} ({})", manifest.generated_at, age(seconds)),
                None => manifest.generated_at.clone(),
            };
            say!(out, "Manifest    generated {when}");
        }
        None => say!(out, "Manifest    none built yet"),
    }

    match (
        status.tes3mp_server_running,
        &status.tes3mp_server_started_at,
    ) {
        (Some(true), Some(since)) => say!(out, "TES3MP      running since {since}"),
        (Some(true), None) => say!(out, "TES3MP      running"),
        (Some(false), _) => match &status.tes3mp_server_down {
            Some(down) => {
                let since = host_words(&down.since);
                say!(
                    out,
                    "TES3MP      DOWN since {since}. The host keeps trying to start it."
                );
                if let Some(error) = &down.last_start_error {
                    let error = host_words(error);
                    say!(out, "            The last start failed: {error}");
                }
            }
            None => say!(out, "TES3MP      not running"),
        },
        (None, _) => say!(
            out,
            "TES3MP      unknown — this host supervises no game server"
        ),
    }

    if status.tes3mp_plugin_list_stale {
        say!(
            out,
            "            STALE: the running server still enforces the plugin list from before \
             the last apply."
        );
        say!(
            out,
            "            `lerevar-cli admin restart` publishes it — and kicks everyone \
             connected."
        );
    }

    if let Some(page) = &status.tes3mp_download_page {
        say!(out, "Download    players are pointed to {page} for TES3MP");
    }

    pending(status.pending_changes.as_ref(), out)
}

/// The staged set, under a `Pending` heading. `None` is "nothing staged",
/// which is what the host sends rather than an empty object.
pub fn pending(changes: Option<&AdminPendingChanges>, out: Out) -> Result<(), String> {
    let Some(changes) = changes else {
        say!(out, "Pending     nothing staged");
        return Ok(());
    };

    let mut parts = Vec::new();
    if !changes.staged.is_empty() {
        parts.push(plural(changes.staged.len(), "upload", "uploads"));
    }
    if !changes.removals.is_empty() {
        parts.push(plural(changes.removals.len(), "removal", "removals"));
    }
    if changes.has_load_order {
        parts.push("a load order".to_string());
    }
    say!(out, "Pending     {}", parts.join(", "));

    for package in &changes.staged {
        let replaces = if package.replaces_existing {
            ", replaces the one in data/"
        } else {
            ""
        };
        say!(
            out,
            "            + {} ({}, {}, {} archive{replaces}) staged by {}",
            package.name,
            kind_of(package),
            plural(package.plugins.len(), "plugin", "plugins"),
            bytes(package.archive_bytes),
            package.staged_by
        );
    }
    for name in &changes.removals {
        say!(out, "            - {name}");
    }
    if changes.has_load_order {
        say!(
            out,
            "            ~ a load order is waiting (`load-order get --pending` shows it)"
        );
    }
    Ok(())
}

/// What `PUT /admin/packages/{name}` found in the archive it just took.
pub fn uploaded(package: &StagedPackage, out: Out) -> Result<(), String> {
    say!(
        out,
        "Staged \"{}\" — {}, {} archive, {} extracted.",
        package.name,
        kind_of(package),
        bytes(package.archive_bytes),
        bytes(package.extracted_bytes)
    );
    if package.plugins.is_empty() {
        say!(out, "  No plugins in it (assets only).");
    } else {
        say!(
            out,
            "  {}: {}",
            plural(package.plugins.len(), "plugin", "plugins"),
            package.plugins.join(", ")
        );
    }
    if package.replaces_existing {
        say!(
            out,
            "  A package of this name is already in data/; apply will replace it."
        );
    }
    say!(out, "Nothing is live until `lerevar-cli admin apply`.");
    Ok(())
}

/// The manifest summary `POST /admin/apply` answers with. Parsed loosely
/// because the summary type is private to the server's route module.
pub fn applied(body: &serde_json::Value, out: Out) -> Result<(), String> {
    let name = body["instanceName"].as_str().unwrap_or("the instance");
    let packages = body["packageCount"].as_u64().unwrap_or(0);
    let download = body["totalDownloadBytes"].as_u64().unwrap_or(0);
    say!(
        out,
        "Applied. \"{name}\" now serves {} totalling {}.",
        plural(packages as usize, "package", "packages"),
        bytes(download)
    );
    say!(out, "Players pick it up on their next sync.");
    say!(
        out,
        "A running TES3MP server keeps the old plugin list until `lerevar-cli admin restart`."
    );
    Ok(())
}

/// What `/admin/download-page` answers with.
pub fn download_page(body: &serde_json::Value, out: Out) -> Result<(), String> {
    match body["tes3mpDownloadPage"].as_str() {
        Some(page) => say!(
            out,
            "Players without this server's TES3MP are now pointed to {page}"
        ),
        None => say!(out, "The link is removed. Players are pointed to no page."),
    }
    Ok(())
}

/// The outcome `POST /admin/restart` answers with.
pub fn restarted(body: &serde_json::Value, out: Out) -> Result<(), String> {
    let pid = match body["pid"].as_u64() {
        Some(pid) => format!(" (pid {pid})"),
        None => String::new(),
    };
    if body["wasRunning"].as_bool() == Some(false) {
        say!(out, "The TES3MP server was not running; started it{pid}.");
    } else {
        say!(out, "TES3MP restarted{pid}.");
    }
    if let Some(started) = body["startedAt"].as_str() {
        say!(out, "Up since {started}.");
    }
    Ok(())
}

/// `/admin/settings`, for a look and after a change alike.
pub fn settings(settings: &AdminServerSettings, address: &str, out: Out) -> Result<(), String> {
    say!(out, "Server      {address}");
    say!(out, "Name        {}", host_words(&settings.display_name));
    if let Some(why) = &settings.display_name_fixed_because {
        say!(out, "            {}", host_words(why));
    }
    match settings.max_players {
        Some(1) => say!(out, "Room for    1 player"),
        Some(most) => say!(out, "Room for    {most} players"),
        None => say!(out, "Room for    as many as TES3MP allows on its own"),
    }
    let password = match settings.has_password {
        true => "yes",
        false => "no, so anybody can join",
    };
    say!(out, "Password    {password}");
    match settings.listed_publicly {
        Some(true) => say!(out, "Listed      yes, in TES3MP's server browser"),
        Some(false) => say!(out, "Listed      no"),
        None => {}
    }
    if settings.wait_for_restart {
        say!(
            out,
            "\nThe game still runs with what it was started with, and players need the \
             password from then.\nA restart changes that, and sends everybody who plays \
             out:\n    \
             lerevar-cli admin --host {address} restart"
        );
    } else {
        say!(out, "\nNo restart is due.");
    }
    Ok(())
}

/// `GET /admin/servers`.
pub fn servers(list: &AdminServers, base_url: &str, out: Out) -> Result<(), String> {
    for one in &list.servers {
        server(one, base_url, out)?;
    }
    match &list.cannot_make_because {
        None => say!(
            out,
            "There is room for {}.",
            plural(list.free_ports as usize, "more server", "more servers")
        ),
        Some(why) => say!(out, "No more servers can be made: {}", host_words(why)),
    }
    Ok(())
}

/// One server: its address, which players join by, and how it is doing.
pub fn server(server: &AdminServer, base_url: &str, out: Out) -> Result<(), String> {
    let address = match server.first {
        true => base_url.to_string(),
        false => format!("{base_url}/{}", host_words(&server.name)),
    };
    let state = match (server.state, server.game_server_running) {
        (AdminServerState::Running, Some(false)) => "runs, but its game is DOWN",
        (AdminServerState::Running, _) => "runs",
        (AdminServerState::Making, _) => "is being made",
        (AdminServerState::Starting, _) => "is starting",
        (AdminServerState::Failed, _) => "FAILED",
        (AdminServerState::NotStarted, _) => "is not started, `server restore` starts it",
        (AdminServerState::Removed, _) => "is removed",
    };
    say!(out, "{address}");
    say!(out, "    {} {state}", host_words(&server.display_name));
    if let Some(error) = &server.error {
        say!(out, "    {}", host_words(error));
    }
    if let Some(port) = server.game_port {
        say!(out, "    game port {port}");
    }
    let by = |what: &str, at: &Option<String>, who: &Option<String>| {
        let at = host_words(at.as_deref()?);
        let who = who.as_deref().map(|who| format!(" by {}", host_words(who)));
        Some(format!("{what} {at}{}", who.unwrap_or_default()))
    };
    let made = by("made", &server.created_at, &server.created_by);
    let removed = by("removed", &server.removed_at, &server.removed_by);
    for line in [made, removed].into_iter().flatten() {
        say!(out, "    {line}");
    }
    match &server.deletable_from {
        _ if server.deletable => say!(out, "    `server purge` can delete it for good"),
        Some(from) => say!(out, "    can be deleted for good from {}", host_words(from)),
        None => {}
    }
    Ok(())
}

/// What `POST /admin/servers/{name}/purge` answers with.
pub fn server_deleted(name: &str, deleted: &AdminServerDeleted, out: Out) -> Result<(), String> {
    say!(out, "Deleted \"{name}\" for good.");
    if let Some(note) = &deleted.note {
        say!(out, "{}", host_words(note));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lerevar_core::admin::AdminGameServerDown;

    #[test]
    fn bytes_reads_as_a_person_would_say_it() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1_000), "1.0 kB");
        assert_eq!(bytes(12_300_000), "12.3 MB");
        assert_eq!(bytes(4_000_000_000), "4.0 GB");
    }

    #[test]
    fn age_switches_units_rather_than_printing_a_million_seconds() {
        assert_eq!(age(5), "5 s ago");
        assert_eq!(age(600), "10 min ago");
        assert_eq!(age(7_200), "2 h ago");
        assert_eq!(age(864_000), "10 days ago");
    }

    fn empty_status() -> AdminStatus {
        AdminStatus {
            hosting: false,
            server_name: None,
            instance_id: None,
            instance_name: None,
            load_order: None,
            manifest: None,
            tes3mp_server_running: None,
            tes3mp_server_started_at: None,
            tes3mp_server_down: None,
            pending_changes: None,
            tes3mp_plugin_list_stale: false,
            tes3mp_download_page: None,
            revision: None,
        }
    }

    fn printed(shown: &AdminStatus) -> String {
        let mut out = Vec::new();
        status(shown, "http://myhost:25567", &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_game_server_that_is_down_says_since_when_and_why() {
        let text = printed(&AdminStatus {
            tes3mp_server_running: Some(false),
            tes3mp_server_down: Some(AdminGameServerDown {
                since: "2026-12-23T20:00:00+00:00".to_string(),
                last_start_error: Some("This server needs a password.".to_string()),
            }),
            ..empty_status()
        });
        assert!(text.contains("DOWN since 2026-12-23T20:00"), "{text}");
        assert!(
            text.contains("last start failed: This server needs a password."),
            "{text}"
        );
    }

    #[test]
    fn a_host_that_is_not_hosting_says_so_rather_than_printing_blanks() {
        let text = printed(&empty_status());
        assert!(text.contains("http://myhost:25567"), "{text}");
        assert!(text.contains("Hosting     no"), "{text}");
        assert!(text.contains("none built yet"), "{text}");
        assert!(text.contains("nothing staged"), "{text}");
    }
}
