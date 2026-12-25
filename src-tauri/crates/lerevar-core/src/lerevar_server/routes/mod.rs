mod admin;
mod by_name;
mod health;
mod host_admin;
mod script_sources;
mod scripts;
mod settings;
mod sync;

use std::sync::Arc;

use axum::Router;

pub use admin::MAX_PACKAGE_UPLOAD_BYTES;
pub(crate) use by_name::host_router;

use crate::hosted_servers::HostedServers;
use crate::lerevar_server::state::ServerContext;

/// The routes of a host with this one server and no way to have more, as the desktop
/// app is.
pub fn router(ctx: Arc<ServerContext>) -> Router {
    Arc::new(HostedServers::new(ctx)).router()
}

/// The routes of one server. Add new modules here and `.merge()` them in, under
/// `/admin` if the first word of a path is a new one ([`crate::hosted_servers::is_route`]).
/// What is about the host and not about one server goes in `host_admin`.
pub(crate) fn server_router(ctx: Arc<ServerContext>) -> Router {
    Router::new()
        .merge(health::router())
        .merge(admin::router(ctx.clone()))
        .merge(scripts::router(ctx.clone()))
        .merge(sync::router().with_state(ctx))
}
