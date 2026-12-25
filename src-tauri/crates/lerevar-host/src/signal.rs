/// A shutdown request: SIGTERM, SIGINT or SIGHUP on Unix (what systemd, an
/// interactive Ctrl-C and a terminal that is closed send), Ctrl-C elsewhere so the
/// crate still builds and runs sensibly on Windows even though the daemon is
/// Linux-first.
///
/// Whoever starts the daemon with `nohup` wants it to outlive the terminal. That has it
/// begin with SIGHUP ignored, and then the signal stays ignored.
///
/// From [`ShutdownSignal::install`] on such a request no longer ends the process
/// by itself, so it has to come before anything that must be stopped in order.
#[cfg(unix)]
pub struct ShutdownSignal {
    sigterm: tokio::signal::unix::Signal,
    sigint: tokio::signal::unix::Signal,
    /// `None` where it is ignored.
    sighup: Option<tokio::signal::unix::Signal>,
}

#[cfg(unix)]
impl ShutdownSignal {
    pub fn install() -> Result<Self, String> {
        use tokio::signal::unix::{signal, SignalKind};

        let handler = |kind| {
            signal(kind).map_err(|error| format!("Failed to install a signal handler: {error}"))
        };
        let sighup = match is_ignored(libc::SIGHUP) {
            true => None,
            false => Some(handler(SignalKind::hangup())?),
        };
        Ok(Self {
            sigterm: handler(SignalKind::terminate())?,
            sigint: handler(SignalKind::interrupt())?,
            sighup,
        })
    }

    pub async fn received(&mut self) {
        tokio::select! {
            _ = self.sigterm.recv() => log::info!("Received SIGTERM"),
            _ = self.sigint.recv() => log::info!("Received SIGINT"),
            Some(_) = async { self.sighup.as_mut()?.recv().await } => {
                log::info!("Received SIGHUP");
            }
        }
    }
}

#[cfg(unix)]
fn is_ignored(signal: libc::c_int) -> bool {
    // SAFETY: all zeroes is a valid `sigaction`. With no new action given, the call only
    // writes the present one to `now`, which outlives it.
    unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &mut now) == 0
            && now.sa_sigaction == libc::SIG_IGN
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
