//! The server scripts that co-admins choose. What the host sends is shown to them, and the
//! names in it become parts of paths and texts here, never of a file or a program.

use super::client::AdminClient;
use super::host_text::{host_lines, host_name, host_words};
use super::problem::{AdminProblem, AdminProblemKind};
use crate::admin::{
    AdminScriptChanges, AdminScriptSettings, AdminScriptSourceFetch, AdminScriptSources,
    AdminScriptVersion, AdminScriptsBack, AdminScriptsChange, AdminServerScripts,
};
use crate::server_scripts::recipe::is_script_name;

const SCRIPTS_ROUTE: &str = "/admin/scripts";
const SOURCES_ROUTE: &str = "/admin/script-sources";

/// `None` from a host that is older than scripts.
fn unless_older<T>(answer: Result<T, AdminProblem>) -> Result<Option<T>, AdminProblem> {
    match answer {
        Ok(answer) => Ok(Some(answer)),
        Err(problem) if problem.kind == AdminProblemKind::Unsupported => Ok(None),
        Err(problem) => Err(problem),
    }
}

fn names(names: &mut [String]) {
    names.iter_mut().for_each(|name| *name = host_name(name));
}

fn cleaned(mut scripts: AdminServerScripts) -> AdminServerScripts {
    let words = |text: &mut String| *text = host_words(text);
    scripts.cannot_change_because.iter_mut().for_each(words);
    scripts.world_copy_problem.iter_mut().for_each(words);
    for script in &mut scripts.scripts {
        words(&mut script.about);
        script.name = host_name(&script.name);
        names(&mut script.needed_by);
        script.tag = script.tag.as_deref().map(host_name);
    }
    for set in &mut scripts.earlier {
        set.by = host_name(&set.by);
        names(&mut set.scripts);
    }
    if let Some(problem) = &mut scripts.problem {
        words(&mut problem.error);
        problem.script = host_name(&problem.script);
    }
    scripts
}

fn cleaned_version(mut version: AdminScriptVersion) -> AdminScriptVersion {
    version.message = host_words(&version.message);
    version.tag = version.tag.as_deref().map(host_name);
    version
}

fn cleaned_sources(mut sources: AdminScriptSources) -> AdminScriptSources {
    for source in &mut sources.sources {
        source.error = source.error.as_deref().map(host_words);
        for script in &mut source.scripts {
            script.recipe.about = host_words(&script.recipe.about);
            script.recipe.name = host_name(&script.recipe.name);
            names(&mut script.brings);
            names(&mut script.lacks);
            script.version = script.version.take().map(cleaned_version);
        }
    }
    sources
}

/// The scripts of one server.
pub async fn read_scripts(
    server: &AdminClient,
) -> Result<Option<AdminServerScripts>, AdminProblem> {
    let reply = server.get(SCRIPTS_ROUTE).await?.into_success();
    let scripts = unless_older(reply)?.map(|reply| reply.parse());
    Ok(scripts.transpose()?.map(cleaned))
}

/// Has the host try the scripts, which takes seconds, and use them from the next start of the
/// game on.
pub async fn change_scripts(
    server: &AdminClient,
    change: &AdminScriptsChange,
) -> Result<AdminServerScripts, AdminProblem> {
    let reply = server.post_json_long(SCRIPTS_ROUTE, change).await?;
    Ok(cleaned(reply.into_success()?.parse()?))
}

/// Has an earlier choice count again.
pub async fn take_back(
    server: &AdminClient,
    back: &AdminScriptsBack,
) -> Result<AdminServerScripts, AdminProblem> {
    let route = format!("{SCRIPTS_ROUTE}/back");
    let reply = server.post_json(&route, back, None).await?;
    Ok(cleaned(reply.into_success()?.parse()?))
}

/// Forgets why the game stopped.
pub async fn dismiss_problem(server: &AdminClient) -> Result<AdminServerScripts, AdminProblem> {
    let route = format!("{SCRIPTS_ROUTE}/dismiss");
    let reply = server.post(&route, None).await?;
    Ok(cleaned(reply.into_success()?.parse()?))
}

pub async fn read_script_settings(
    server: &AdminClient,
    script: &str,
) -> Result<AdminScriptSettings, AdminProblem> {
    if !is_script_name(script) {
        return Err(AdminProblem::local(format!("{script:?} is no script")));
    }
    let route = format!("{SCRIPTS_ROUTE}/{script}/settings");
    let mut settings: AdminScriptSettings = server.get(&route).await?.into_success()?.parse()?;
    for entry in &mut settings.entries {
        entry.explanation = entry.explanation.as_deref().map(host_words);
    }
    names(&mut settings.dropped);
    Ok(settings)
}

/// What the owner of the host has approved. `host` is the client for the host's own address.
pub async fn read_sources(host: &AdminClient) -> Result<Option<AdminScriptSources>, AdminProblem> {
    let reply = host.get(SOURCES_ROUTE).await?.into_success();
    let sources = unless_older(reply)?.map(|reply| reply.parse());
    Ok(sources.transpose()?.map(cleaned_sources))
}

pub async fn read_versions(
    host: &AdminClient,
    source: &str,
    path: &str,
) -> Result<Vec<AdminScriptVersion>, AdminProblem> {
    let asked = [("source", source), ("path", path)];
    let route = format!("{SOURCES_ROUTE}/versions");
    let reply = host.get_asking(&route, &asked).await?;
    let versions: Vec<AdminScriptVersion> = reply.into_success()?.parse()?;
    Ok(versions.into_iter().map(cleaned_version).collect())
}

/// What changed between two versions. The difference keeps its lines, and is shown as text.
pub async fn read_changes(
    host: &AdminClient,
    source: &str,
    path: &str,
    from: &str,
    to: &str,
) -> Result<AdminScriptChanges, AdminProblem> {
    let asked = [
        ("source", source),
        ("path", path),
        ("from", from),
        ("to", to),
    ];
    let route = format!("{SOURCES_ROUTE}/changes");
    let reply = host.get_asking(&route, &asked).await?;
    let changes: AdminScriptChanges = reply.into_success()?.parse()?;
    let versions = changes.versions.into_iter().map(cleaned_version).collect();
    Ok(AdminScriptChanges {
        versions,
        difference: host_lines(&changes.difference),
        ..changes
    })
}

/// Has the host look for news, of one source or of all.
pub async fn fetch_sources(
    host: &AdminClient,
    source: Option<&str>,
) -> Result<AdminScriptSources, AdminProblem> {
    let source = source.map(str::to_string);
    let fetch = AdminScriptSourceFetch { source };
    let route = format!("{SOURCES_ROUTE}/fetch");
    let reply = host.post_json(&route, &fetch, None).await?;
    Ok(cleaned_sources(reply.into_success()?.parse()?))
}
