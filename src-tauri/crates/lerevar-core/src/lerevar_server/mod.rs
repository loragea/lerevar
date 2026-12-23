mod routes;
pub mod state;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use log::info;

pub use routes::{router, MAX_PACKAGE_UPLOAD_BYTES};

/// Binds through `std`, whose sockets child processes do not inherit. On
/// Windows Tokio's own are inherited: a game started by Lerevar then kept the
/// port open after Lerevar had gone, and the next Lerevar could not have it.
pub async fn try_bind(port: i32) -> Result<tokio::net::TcpListener, String> {
    let addr = format!("0.0.0.0:{port}");
    let bind = || {
        let listener = std::net::TcpListener::bind(&addr)?;
        listener.set_nonblocking(true)?;
        tokio::net::TcpListener::from_std(listener)
    };
    bind().map_err(|error: std::io::Error| format!("Failed to bind to {addr}: {error}"))
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    ctx: Arc<state::ServerContext>,
) -> Result<(), String> {
    let app = router(ctx);
    let addr = listener.local_addr().map_err(|error| error.to_string())?;
    info!("LEREVAR SERVER: listening on {addr}");

    axum::serve(listener, app)
        .await
        .map_err(|error| error.to_string())
}

pub async fn start_web_server_on_port(
    port: i32,
    ctx: Arc<state::ServerContext>,
) -> Result<(), String> {
    let listener = try_bind(port).await?;
    serve(listener, ctx).await
}

/// What [`Transport::serve`] hands back: the running server, boxed so the
/// trait stays object-safe.
pub type ServeFuture = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

/// How a bound listener becomes a running HTTP service.
///
/// Every route, extractor, and piece of state is shared no matter which
/// implementation is in play; only the bytes on the wire differ. The desktop
/// app and a daemon with no certificate configured use [`PlainHttp`];
/// `lerevar-host` implements this trait over rustls when the operator supplies
/// one. Keeping it a trait is the point: the server-side TLS stack lives
/// entirely in the daemon's crate, so core — and therefore the desktop app —
/// never links one.
pub trait Transport: Send + Sync + 'static {
    fn serve(
        &self,
        listener: tokio::net::TcpListener,
        ctx: Arc<state::ServerContext>,
    ) -> ServeFuture;
}

/// Plain HTTP: [`serve`] behind the [`Transport`] trait, and the only
/// transport core itself provides.
pub struct PlainHttp;

impl Transport for PlainHttp {
    fn serve(
        &self,
        listener: tokio::net::TcpListener,
        ctx: Arc<state::ServerContext>,
    ) -> ServeFuture {
        Box::pin(serve(listener, ctx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[tokio::test]
    async fn a_running_child_does_not_keep_the_port_taken() {
        let listener = try_bind(0).await.unwrap();
        let port = i32::from(listener.local_addr().unwrap().port());

        let mut child = if cfg!(windows) {
            Command::new("ping")
        } else {
            Command::new("sleep")
        };
        if cfg!(windows) {
            child.args(["-n", "60", "127.0.0.1"]);
        } else {
            child.arg("60");
        }
        let mut child = child.stdout(Stdio::null()).spawn().unwrap();

        drop(listener);
        // Any program that another test starts holds the port too, for the
        // moment before it is running. This child stays for a minute.
        let mut again = try_bind(port).await;
        for _ in 0..50 {
            if again.is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            again = try_bind(port).await;
        }
        let _ = child.kill();
        let _ = child.wait();
        again.unwrap();
    }
}
