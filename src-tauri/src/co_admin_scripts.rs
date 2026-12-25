//! Commands of the section "Scripts" on the co-admin page. What they do is
//! `lerevar_core::admin_client::scripts`. The page names a server by its own address, and
//! what the owner has approved is asked for at the address of the server's host.

use lerevar_core::admin::{
    AdminFoundScripts, AdminScriptChanges, AdminScriptSettings, AdminScriptSources,
    AdminScriptVersion, AdminScriptsBack, AdminScriptsChange, AdminServerScripts,
};
use lerevar_core::admin_client::{
    scripts, AdminClient, AdminProblem, AdminProblemKind, SavedHosts,
};
use lerevar_core::server_scripts::work_out::Answers;
use tauri::State;

type Answer<T> = Result<T, AdminProblem>;

fn explained<T>(answer: Answer<T>) -> Answer<T> {
    answer.map_err(|problem| match problem.kind {
        AdminProblemKind::Changed => AdminProblem::new(
            AdminProblemKind::Changed,
            "Somebody else has changed the scripts since this page last read them, so nothing \
             was done. The page now shows them as they are. Look at them again first.",
        ),
        _ => problem.explained(),
    })
}

fn host_of(hosts: &SavedHosts, host_id: &str, address: &str) -> Answer<AdminClient> {
    Ok(hosts.server_on_host(host_id, address)?.0)
}

/// `None` from a host that is older than scripts.
#[tauri::command]
pub async fn get_co_admin_scripts(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<Option<AdminServerScripts>> {
    explained(scripts::read_scripts(&hosts.client(&host_id, &address)?).await)
}

/// Answered when the host has tried them.
#[tauri::command]
pub async fn change_co_admin_scripts(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    change: AdminScriptsChange,
) -> Answer<AdminServerScripts> {
    explained(scripts::change_scripts(&hosts.client(&host_id, &address)?, &change).await)
}

#[tauri::command]
pub async fn take_back_co_admin_scripts(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    back: AdminScriptsBack,
) -> Answer<AdminServerScripts> {
    explained(scripts::take_back(&hosts.client(&host_id, &address)?, &back).await)
}

#[tauri::command]
pub async fn dismiss_co_admin_script_problem(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<AdminServerScripts> {
    explained(scripts::dismiss_problem(&hosts.client(&host_id, &address)?).await)
}

#[tauri::command]
pub async fn get_co_admin_script_settings(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    script: String,
) -> Answer<AdminScriptSettings> {
    explained(scripts::read_script_settings(&hosts.client(&host_id, &address)?, &script).await)
}

/// `None` from a host that is older than scripts.
#[tauri::command]
pub async fn get_co_admin_script_sources(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<Option<AdminScriptSources>> {
    explained(scripts::read_sources(&host_of(&hosts, &host_id, &address)?).await)
}

#[tauri::command]
pub async fn list_co_admin_script_versions(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    source: String,
    path: String,
) -> Answer<Vec<AdminScriptVersion>> {
    let host = host_of(&hosts, &host_id, &address)?;
    explained(scripts::read_versions(&host, &source, &path).await)
}

#[tauri::command]
pub async fn get_co_admin_script_changes(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    source: String,
    path: String,
    from: String,
    to: String,
) -> Answer<AdminScriptChanges> {
    let host = host_of(&hosts, &host_id, &address)?;
    explained(scripts::read_changes(&host, &source, &path, &from, &to).await)
}

/// The scripts that the host finds in a source at `commit`. With a `file` it is that script by
/// the co-admin's answers, and what it needs from there.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn find_co_admin_scripts(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    source: String,
    commit: String,
    file: Option<String>,
    line: Option<String>,
    needs: Option<Vec<String>>,
) -> Answer<AdminFoundScripts> {
    let host = host_of(&hosts, &host_id, &address)?;
    let answers = file.map(|file| Answers { file, line, needs });
    explained(scripts::read_found(&host, &source, &commit, answers.as_ref()).await)
}

/// Has the host look for newer versions, in all sources. What it finds is there later.
#[tauri::command]
pub async fn fetch_co_admin_script_sources(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<AdminScriptSources> {
    explained(scripts::fetch_sources(&host_of(&hosts, &host_id, &address)?, None).await)
}
