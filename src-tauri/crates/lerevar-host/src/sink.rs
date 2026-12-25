use lerevar_core::reporter::EventSink;

/// Host-local `EventSink`: turns core events into log lines instead of
/// forwarding them to a UI (there isn't one). `process-output` — the
/// TES3MP server's own stdout/stderr — goes to the `tes3mp` log target at
/// `info` so an admin tailing the journal sees the server talk; the other
/// named lifecycle events go to the `event` target at `info`; everything
/// else (progress spam — sync/scan progress events not relevant headless)
/// is downgraded to `debug`.
///
/// `admin-request`, `admin-apply`, `admin-download-page` and `admin-scripts` are in the
/// `info` set on purpose: they are the co-admin audit trail (who did what, what they
/// got back, what an apply changed, where players are pointed and which scripts a server
/// has), and they are only useful if they reach journald by default.
///
/// Each line of a server that is not the first of this host begins with its
/// `label`, see `ServerContext::log_label`.
#[derive(Default)]
pub struct LogEventSink {
    pub label: String,
}

impl EventSink for LogEventSink {
    fn emit(&self, event: &'static str, payload: serde_json::Value) {
        let label = &self.label;
        match event {
            "process-output" => {
                let line = payload.get("line").and_then(|v| v.as_str()).unwrap_or("");
                log::info!(target: "tes3mp", "{label}{line}");
            }
            "process-status"
            | "hosting-changed"
            | "port-conflicts-detected"
            | lerevar_core::admin::ADMIN_REQUEST_EVENT
            | lerevar_core::admin::ADMIN_APPLY_EVENT
            | lerevar_core::admin::ADMIN_DOWNLOAD_PAGE_EVENT
            | lerevar_core::admin::ADMIN_SCRIPTS_EVENT => {
                log::info!(target: "event", "{label}{event} {payload}");
            }
            _ => {
                log::debug!(target: "event", "{label}{event} {payload}");
            }
        }
    }
}
