//! Shared application state: the config snapshot, the event sink, and the
//! watch-channel senders that drive the sync-server supervisor (see
//! `supervisor.rs`).
//!
//! Moved into lerevar-core wholesale by the Tauri/core split (see
//! AGENTS.md, "Architecture"). The app crate's `lib.rs` still `app.manage`s
//! this behind `Mutex<AppState>` so `State<'_, Mutex<AppState>>` in
//! commands keeps working (via a `pub(crate) use lerevar_core::AppState`
//! shim). Fields are `pub` (widened from `pub(crate)`): this type is now a
//! genuinely public core type read/written from a dependent crate (config,
//! connection, sync_host, instance_data, ... on the core side, and the
//! app's command residues on the other), so `pub(crate)` — which only
//! reaches descendant modules of *this* crate — no longer covers every
//! caller.

use std::sync::Arc;

use tokio::sync::watch;

use crate::config::UnreadableConfig;
use crate::data::LerevarConfig;
use crate::reporter::EventSink;

#[derive(Default)]
pub struct AppState {
    pub event_sink: Option<Arc<dyn EventSink>>,
    pub lerevar_config_path: String,
    pub lerevar_config: LerevarConfig,
    /// Set when the app started without the config it had.
    pub unreadable_config: Option<UnreadableConfig>,
    pub server_port_tx: Option<watch::Sender<i32>>,
    pub server_retry_tx: Option<watch::Sender<u64>>,
    pub server_enabled_tx: Option<watch::Sender<bool>>,
    pub server_retry_generation: u64,
}

impl AppState {
    /// Starts or stops the sync server to match the config. Call it after a
    /// change to what [`LerevarConfig::needs_sync_server`] reads.
    pub fn update_sync_server(&self) {
        let needed = self.lerevar_config.needs_sync_server();
        if let Some(tx) = &self.server_enabled_tx {
            tx.send_if_modified(|enabled| std::mem::replace(enabled, needed) != needed);
        }
    }
}
