//! `/<name>/…`: the routes of the servers beside the first
//! ([`crate::hosted_servers`]).
//!
//! The host's own routes are matched first, so no server can take the place of
//! one. What is left comes here, and the server of that name gets the request
//! as if it had been sent to an address of its own.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::uri::PathAndQuery;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use tower::ServiceExt as _;

use super::admin::error_response;
use super::{host_admin, script_sources, server_router, settings};
use crate::hosted_servers::{check_server_name, is_route, Found, HostedServers, NotHosted};
use crate::lerevar_server::state::ServerContext;

/// The routes of `first`, which are at the host's own address, those of the host
/// itself, and below them the servers that have a name.
pub fn host_router(first: Arc<ServerContext>, servers: Arc<HostedServers>) -> Router {
    server_router(first.clone())
        .merge(host_admin::router(first.clone(), servers.clone()))
        .merge(script_sources::router(first.clone()))
        .merge(settings::router(first, servers.clone()))
        .merge(Router::new().fallback(by_name).with_state(servers))
}

fn is_the_list_of_servers(path: &str) -> bool {
    path == "admin/servers" || path.starts_with("admin/servers/")
}

fn is_about_script_sources(path: &str) -> bool {
    path == "admin/script-sources" || path.starts_with("admin/script-sources/")
}

async fn by_name(State(servers): State<Arc<HostedServers>>, mut request: Request) -> Response {
    let path = request.uri().path();
    let path = path.strip_prefix('/').unwrap_or(path);
    let (name, rest) = path.split_once('/').unwrap_or((path, ""));
    // A route that this release does not have, which a newer app may ask for.
    if name.is_empty() || is_route(name) {
        return StatusCode::NOT_FOUND.into_response();
    }

    let (status, reason) = match servers.find(name) {
        // As on every host before there could be a second server.
        Found::OnlyOne => return StatusCode::NOT_FOUND.into_response(),
        Found::Server { .. } if is_the_list_of_servers(rest) => (
            StatusCode::NOT_FOUND,
            format!(
                "The servers of this host are listed at its own address, without \"/{name}\": at \
                 /admin/servers."
            ),
        ),
        Found::Server { .. } if is_about_script_sources(rest) => (
            StatusCode::NOT_FOUND,
            format!(
                "The sources of server scripts are those of the whole host. They are at its own \
                 address, without \"/{name}\": at /admin/script-sources."
            ),
        ),
        Found::Server { ctx, router } => {
            let router = match rest == settings::ROUTE.trim_start_matches('/') {
                true => settings::router(ctx, servers),
                false => router,
            };
            let Some(uri) = below_the_name(request.uri(), rest) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            // The address that was asked for stays in the request's `OriginalUri`.
            *request.uri_mut() = uri;
            let answered = router.oneshot(request).await;
            return answered.unwrap_or_else(|never| match never {});
        }
        Found::NoSuchServer if check_server_name(name).is_ok() => (
            StatusCode::NOT_FOUND,
            format!("There is no server \"{name}\" at this address."),
        ),
        Found::NoSuchServer => (
            StatusCode::NOT_FOUND,
            "There is no such server at this address.".to_string(),
        ),
        // Everybody can read these, so they name no path and no setting.
        Found::Making => (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("The server \"{name}\" is being made. Try again in a few minutes."),
        ),
        Found::Starting => (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("The server \"{name}\" is starting. Try again in a few minutes."),
        ),
        Found::Failed => (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("The server \"{name}\" could not be started. The host's log says why."),
        ),
        Found::NotHosted(NotHosted::ByAnother) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "This host does not run its other servers now. The host's log says why.".to_string(),
        ),
        Found::NotHosted(NotHosted::ListUnreadable) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "The host cannot read its list of servers. The host's log says why.".to_string(),
        ),
    };
    // As the route would have answered: a co-admin's client reads JSON.
    if rest == "admin" || rest.starts_with("admin/") {
        error_response(status, reason)
    } else {
        (status, reason).into_response()
    }
}

/// `uri` as the server is asked for it, whose routes do not begin with a name.
fn below_the_name(uri: &Uri, rest: &str) -> Option<Uri> {
    let query = uri.query().map(|query| format!("?{query}"));
    let below: PathAndQuery = format!("/{rest}{}", query.unwrap_or_default())
        .parse()
        .ok()?;
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = Some(below);
    Uri::from_parts(parts).ok()
}
