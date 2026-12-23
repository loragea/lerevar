/// A shutdown request: SIGTERM or SIGINT on Unix (what systemd and an
/// interactive Ctrl-C send), Ctrl-C elsewhere so the crate still builds and
/// runs sensibly on Windows even though the daemon is Linux-first.
///
/// From [`ShutdownSignal::install`] on such a request no longer ends the process
/// by itself, so it has to come before anything that must be stopped in order.
#[cfg(unix)]
pub struct ShutdownSignal {
    sigterm: tokio::signal::unix::Signal,
    sigint: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl ShutdownSignal {
    pub fn install() -> Result<Self, String> {
        use tokio::signal::unix::{signal, SignalKind};

        let handler = |kind| {
            signal(kind).map_err(|error| format!("Failed to install a signal handler: {error}"))
        };
        Ok(Self {
            sigterm: handler(SignalKind::terminate())?,
            sigint: handler(SignalKind::interrupt())?,
        })
    }

    pub async fn received(&mut self) {
        tokio::select! {
            _ = self.sigterm.recv() => log::info!("Received SIGTERM"),
            _ = self.sigint.recv() => log::info!("Received SIGINT"),
        }
    }
}

#[cfg(not(unix))]
pub struct ShutdownSignal;

#[cfg(not(unix))]
impl ShutdownSignal {
    pub fn install() -> Result<Self, String> {
        Ok(Self)
    }

    pub async fn received(&mut self) {
        let _ = tokio::signal::ctrl_c().await;
        log::info!("Received Ctrl-C");
    }
}
