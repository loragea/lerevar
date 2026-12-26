//! Commands of the co-admin page. What they do is `lerevar_core::admin_client`;
//! here the id of a saved host and the address that the page shows become the client
//! that carries the token there, and a refusal gets the words the page shows.

use std::sync::{Arc, Mutex};

use lerevar_core::admin::{
    AdminNewServer, AdminServerSettings, AdminServerSettingsChange, StagedPackage,
};
use lerevar_core::admin_client::load_order::LoadOrderEdit;
use lerevar_core::admin_client::server::{self, EditedServer, Made, ManagedServer};
use lerevar_core::admin_client::servers::{self, HostServer, HostServers};
use lerevar_core::admin_client::settings;
use lerevar_core::admin_client::{
    AdminAddress, AdminProblem, AdminUploads, ChosenArchive, FoundAddress, SavedHost, SavedHosts,
};
use tauri::{AppHandle, Manager, State};

use crate::reporter::TauriEventSink;
use crate::AppState;

type Answer<T> = Result<T, AdminProblem>;

fn explained<T>(answer: Answer<T>) -> Answer<T> {
    answer.map_err(AdminProblem::explained)
}

fn explained_after(answer: Answer<Made>) -> Answer<Made> {
    explained(answer.map(explained))
}

#[tauri::command]
pub fn list_co_admin_hosts(
    hosts: State<'_, SavedHosts>,
    state: State<'_, Mutex<AppState>>,
) -> Answer<Vec<SavedHost>> {
    let config = state
        .lock()
        .map_err(|_| AdminProblem::local("App state lock poisoned"))?
        .lerevar_config
        .clone();
    hosts.list(&config)
}

/// The full address behind what somebody typed, to be shown before they enter
/// the token that will be sent there.
#[tauri::command]
pub async fn find_co_admin_host(host: String, port: u16) -> Answer<FoundAddress> {
    explained(AdminAddress::find(&host, port).await)
}

/// Saves a host once it has accepted `token`, and returns its id. The token
/// comes in here and goes out to nobody but the host.
#[tauri::command]
pub async fn add_co_admin_host(
    hosts: State<'_, SavedHosts>,
    address: String,
    looked_for: String,
    token: String,
) -> Answer<String> {
    explained(hosts.add(&address, &looked_for, &token).await)
}

#[tauri::command]
pub fn forget_co_admin_host(hosts: State<'_, SavedHosts>, host_id: String) -> Answer<()> {
    hosts.forget(&host_id)
}

#[tauri::command]
pub async fn get_co_admin_server(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<ManagedServer> {
    explained(hosts.read_server(&host_id, &address).await)
}

#[tauri::command]
pub async fn edit_co_admin_load_order(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    seen: String,
    edit: LoadOrderEdit,
) -> Answer<EditedServer> {
    explained(server::edit_server(&hosts.client(&host_id, &address)?, &seen, &edit).await)
}

#[tauri::command]
pub async fn remove_co_admin_package(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    package: String,
    staged_at: Option<String>,
) -> Answer<Made> {
    let client = hosts.client(&host_id, &address)?;
    explained_after(server::remove_package(&client, &package, staged_at.as_deref()).await)
}

#[tauri::command]
pub async fn apply_co_admin_changes(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    seen: String,
) -> Answer<Made> {
    explained_after(server::apply_changes_seen(&hosts.client(&host_id, &address)?, &seen).await)
}

#[tauri::command]
pub async fn discard_co_admin_changes(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    seen: String,
) -> Answer<Made> {
    explained_after(server::discard_changes_seen(&hosts.client(&host_id, &address)?, &seen).await)
}

#[tauri::command]
pub async fn restart_co_admin_game_server(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<Made> {
    explained_after(server::restart_server(&hosts.client(&host_id, &address)?).await)
}

/// An empty `page` removes the link.
#[tauri::command]
pub async fn set_co_admin_download_page(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    page: String,
) -> Answer<Made> {
    explained_after(server::set_download_page(&hosts.client(&host_id, &address)?, &page).await)
}

#[tauri::command]
pub async fn get_co_admin_settings(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<Option<AdminServerSettings>> {
    explained(settings::read_settings(&hosts.client(&host_id, &address)?).await)
}

/// The change may have a password in it, which goes to the host and nowhere else.
#[tauri::command]
pub async fn change_co_admin_settings(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    change: AdminServerSettingsChange,
) -> Answer<AdminServerSettings> {
    explained(settings::change_settings(&hosts.client(&host_id, &address)?, &change).await)
}

#[tauri::command]
pub async fn list_co_admin_servers(
    hosts: State<'_, SavedHosts>,
    host_id: String,
) -> Answer<HostServers> {
    explained(hosts.read_servers(&host_id).await)
}

/// Makes a server on the host whose own address is `address`. Answered when the server
/// is up. Its password goes to the host and nowhere else.
#[tauri::command]
pub async fn make_co_admin_server(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    new: AdminNewServer,
) -> Answer<HostServer> {
    explained(servers::make_server(&hosts.host_client(&host_id, &address)?, &new).await)
}

#[tauri::command]
pub async fn remove_co_admin_server(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<HostServer> {
    let (host, name) = hosts.server_on_host(&host_id, &address)?;
    explained(servers::remove_server(&host, &name).await)
}

#[tauri::command]
pub async fn restore_co_admin_server(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<HostServer> {
    let (host, name) = hosts.server_on_host(&host_id, &address)?;
    explained(servers::restore_server(&host, &name).await)
}

/// Returns what is left of the server, if anything.
#[tauri::command]
pub async fn purge_co_admin_server(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<Option<String>> {
    let (host, name) = hosts.server_on_host(&host_id, &address)?;
    explained(servers::purge_server(&host, &name).await)
}

/// Lets the co-admin choose mod archives. An empty list means they chose none.
#[tauri::command]
pub async fn pick_co_admin_archives(
    uploads: State<'_, AdminUploads>,
) -> Answer<Vec<ChosenArchive>> {
    let chosen = rfd::AsyncFileDialog::new()
        .set_title("Select mod archives to upload")
        .add_filter("Mod archives", &["zip", "7z", "rar", "tar.gz", "tgz"])
        .add_filter("All files", &["*"])
        .pick_files()
        .await;
    Ok(chosen
        .unwrap_or_default()
        .iter()
        .map(|file| uploads.choose(file.path()))
        .collect())
}

#[tauri::command]
pub async fn upload_co_admin_archive(
    app: AppHandle,
    uploads: State<'_, AdminUploads>,
    host_id: String,
    address: String,
    upload_id: String,
    path: String,
    package_name: String,
) -> Answer<StagedPackage> {
    let client = app.state::<SavedHosts>().client(&host_id, &address)?;
    let sink = Arc::new(TauriEventSink::new(app));
    explained(
        uploads
            .upload(&client, sink, &upload_id, &path, &package_name)
            .await,
    )
}

#[tauri::command]
pub fn cancel_co_admin_upload(uploads: State<'_, AdminUploads>, upload_id: String) {
    uploads.cancel(&upload_id);
}
