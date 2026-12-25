//! `lerevar-core`: the Tauri-free heart of Lerevar.
//!
//! Holds instance, sync, and process-management logic shared by the Tauri
//! desktop app and the headless `lerevar-host` daemon. See AGENTS.md's
//! "Architecture" section for what lives in which crate.

/// `User-Agent` for every outbound HTTP request Lerevar makes — the GitHub
/// releases API, runtime asset downloads, and the sync client's calls to a
/// host. GitHub's API rejects requests without one, and a host operator
/// reading access logs should be able to tell Lerevar traffic apart.
///
/// The version is `lerevar-core`'s own (`src-tauri/crates/lerevar-core/
/// Cargo.toml`), which is versioned independently of the `lerevar` desktop
/// app: every HTTP caller lives in this crate, so this is the version that
/// describes the code sending the request.
pub const USER_AGENT: &str = concat!("Lerevar-", env!("CARGO_PKG_VERSION"));

pub mod admin;
pub mod admin_client;
pub mod app_state;
pub mod config;
pub mod connection;
pub mod data;
mod disk_room;
pub mod disk_space;
pub mod game_server;
pub mod github_getters;
pub mod hosted_servers;
pub mod instance_data;
pub mod instance_settings;
pub mod instance_setup;
pub mod lerevar_server;
pub mod morrowind_locate;
pub mod openmw_ini_importer;
pub mod port_conflict;
pub mod process_manager;
pub mod reporter;
pub mod runtime;
pub mod server_scripts;
pub mod supervisor;
pub mod sync_auth;
pub mod sync_client;
pub mod sync_host;
pub mod sync_paths;

pub use app_state::AppState;
