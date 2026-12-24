mod admin;
mod by_name;
mod health;
mod sync;

use std::sync::Arc;

use axum::Router;

pub use admin::MAX_PACKAGE_UPLOAD_BYTES;
pub use by_name::host_router;

use crate::lerevar_server::state::ServerContext;

/// The routes of one server. Add new modules here and `.merge()` them in, under
/// `/admin` if the first word of a path is a new one ([`crate::hosted_servers::is_route`]).
pub fn router(ctx: Arc<ServerContext>) -> Router {
    Router::new()
        .merge(health::router())
        .merge(admin::router(ctx.clone()))
        .merge(sync::router().with_state(ctx))
}
