mod admin;
mod health;
mod sync;

use std::sync::Arc;

use axum::Router;

pub use admin::MAX_PACKAGE_UPLOAD_BYTES;

use crate::lerevar_server::state::ServerContext;

/// Application HTTP routes. Add new modules here and `.merge()` them in.
pub fn router(ctx: Arc<ServerContext>) -> Router {
    Router::new()
        .merge(health::router())
        .merge(admin::router(ctx.clone()))
        .merge(sync::router().with_state(ctx))
}
