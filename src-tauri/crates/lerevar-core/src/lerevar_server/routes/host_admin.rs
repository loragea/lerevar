//! `/admin/servers…`: which servers this host has ([`crate::hosted_servers`]).
//!
//! Only at the host's own address, for the co-admins of the host, who are those of
//! its first server. Whoever asks below a server's name is told where the list is.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Serialize;

use super::admin::{authenticate, blocking, error_response, require_capability, AdminIdentity};
use crate::admin::{AdminNewServer, Capability};
use crate::hosted_servers::{HostedServers, Refusal, Why};
use crate::lerevar_server::state::ServerContext;

pub fn router(first: Arc<ServerContext>, servers: Arc<HostedServers>) -> Router {
    let needs = |capability| middleware::from_fn_with_state(capability, require_capability);
    let looking = Router::new()
        .route("/admin/servers", get(list))
        .route_layer(needs(Capability::Status));
    let changing = Router::new()
        .route("/admin/servers", post(make))
        .route("/admin/servers/{name}", delete(remove))
        .route("/admin/servers/{name}/restore", post(restore))
        .route("/admin/servers/{name}/purge", post(purge))
        // The first server has no name.
        .route("/admin/servers/", delete(not_the_first))
        .route("/admin/servers//restore", post(not_the_first))
        .route("/admin/servers//purge", post(not_the_first))
        .route_layer(needs(Capability::Servers));
    looking
        .merge(changing)
        .layer(middleware::from_fn_with_state(first, authenticate))
        .with_state(servers)
}

async fn list(State(servers): State<Arc<HostedServers>>) -> Response {
    match blocking(move || Ok(servers.list())).await {
        Ok(list) => Json(list).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /admin/servers`. Answered when the new server is hosted.
///
/// Its body is not taken as `Json`, whose refusal quotes what it cannot read, and that
/// may be the password.
async fn make(
    State(servers): State<Arc<HostedServers>>,
    Extension(identity): Extension<AdminIdentity>,
    body: Bytes,
) -> Response {
    let Ok(new) = serde_json::from_slice::<AdminNewServer>(&body) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "A new server is JSON with \"name\", \"displayName\" and \"password\", which are text, \
             and \"withMods\", which is true or false. It may have \"maxPlayers\", a number, and \
             \"copyOf\", the name of a server, and nothing else.",
        );
    };
    let mut made = answer(move || servers.make(new, &identity.name)).await;
    if made.status() == StatusCode::OK {
        *made.status_mut() = StatusCode::CREATED;
    }
    made
}

async fn remove(
    State(servers): State<Arc<HostedServers>>,
    Extension(identity): Extension<AdminIdentity>,
    Path(name): Path<String>,
) -> Response {
    answer(move || servers.remove(&name, &identity.name)).await
}

async fn restore(
    State(servers): State<Arc<HostedServers>>,
    Extension(identity): Extension<AdminIdentity>,
    Path(name): Path<String>,
) -> Response {
    answer(move || servers.restore(&name, &identity.name)).await
}

async fn purge(
    State(servers): State<Arc<HostedServers>>,
    Extension(identity): Extension<AdminIdentity>,
    Path(name): Path<String>,
) -> Response {
    answer(move || servers.purge(&name, &identity.name)).await
}

async fn not_the_first() -> Response {
    error_response(
        StatusCode::CONFLICT,
        "This is the host's first server. Co-admins cannot remove it, and it is not restored or \
         deleted either.",
    )
}

/// Makes the change on a blocking thread. It is not stopped when the caller goes:
/// `authenticate` sees to that.
pub(super) async fn answer<T: Serialize + Send + 'static>(
    change: impl FnOnce() -> Result<T, Refusal> + Send + 'static,
) -> Response {
    match blocking(move || Ok(change())).await {
        Ok(Ok(done)) => Json(done).into_response(),
        Ok(Err(refusal)) => refused(refusal),
        Err(error) => error.into_response(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TooNew {
    error: String,
    deletable_from: String,
}

fn refused(refusal: Refusal) -> Response {
    let status = match refusal.why {
        Why::BadRequest => StatusCode::BAD_REQUEST,
        Why::NoRoom => StatusCode::INSUFFICIENT_STORAGE,
        Why::NoSuchServer => StatusCode::NOT_FOUND,
        Why::NotNow => StatusCode::CONFLICT,
        Why::HostIsEnding => StatusCode::SERVICE_UNAVAILABLE,
        Why::Failed => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let Some(deletable_from) = refusal.deletable_from else {
        return error_response(status, refusal.message);
    };
    let mut response = error_response(status, refusal.message.clone());
    // What the audit line says is kept in the response beside its body.
    *response.body_mut() = Json(TooNew {
        error: refusal.message,
        deletable_from,
    })
    .into_response()
    .into_body();
    response
}
