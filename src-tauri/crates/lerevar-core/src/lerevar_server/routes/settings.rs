//! `/admin/settings`: the display name, the player limit and the password of one server,
//! and whether it is listed publicly ([`crate::hosted_servers`]).
//!
//! At a server's own address, as its other co-admin routes. It is a router of its own
//! because the display name of a server is on the list of the host's servers.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;

use super::admin::{authenticate, error_response, require_capability, AdminIdentity};
use super::host_admin::answer;
use crate::admin::{AdminServerSettingsChange, Capability};
use crate::hosted_servers::HostedServers;
use crate::lerevar_server::state::ServerContext;

pub const ROUTE: &str = "/admin/settings";

#[derive(Clone)]
struct OneServer {
    ctx: Arc<ServerContext>,
    servers: Arc<HostedServers>,
}

pub fn router(ctx: Arc<ServerContext>, servers: Arc<HostedServers>) -> Router {
    let needs = |capability| middleware::from_fn_with_state(capability, require_capability);
    let looking = Router::new()
        .route(ROUTE, get(show))
        .route_layer(needs(Capability::Status));
    let changing = Router::new()
        .route(ROUTE, post(change))
        .route_layer(needs(Capability::Settings));
    looking
        .merge(changing)
        .layer(middleware::from_fn_with_state(ctx.clone(), authenticate))
        .with_state(OneServer { ctx, servers })
}

async fn show(State(OneServer { ctx, servers }): State<OneServer>) -> Response {
    answer(move || servers.settings(&ctx)).await
}

/// Its body is not taken as `Json`, whose refusal quotes what it cannot read, and that
/// may be the password.
async fn change(
    State(OneServer { ctx, servers }): State<OneServer>,
    Extension(identity): Extension<AdminIdentity>,
    body: Bytes,
) -> Response {
    let change = serde_json::from_slice::<AdminServerSettingsChange>(&body);
    let Some(change) = change.ok().filter(|change| !change.is_empty()) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "A change of a server's settings is JSON with one or more of \"displayName\" and \
             \"password\", which are text, \"maxPlayers\", a number, and \"listedPublicly\", \
             true or false, and nothing else.",
        );
    };
    answer(move || servers.change_settings(&ctx, &change, &identity.name)).await
}
