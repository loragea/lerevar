//! `/admin/scripts…`: the server scripts of one server ([`crate::server_scripts`]).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, Path as UrlPath, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use serde::Serialize;

use super::admin::{
    authenticate, blocking, error_response, hosted_instance, require_capability, write_lock,
    AdminIdentity,
};
use crate::admin::{AdminScriptsBack, AdminScriptsChange, AdminServerScripts, Capability};
use crate::lerevar_server::state::ServerContext;
use crate::server_scripts::sets::{
    change_scripts, dismiss_problem, show, show_settings, take_back, NotChanged, Reason, Server,
};

pub fn router(ctx: Arc<ServerContext>) -> Router {
    let needs = |capability| middleware::from_fn_with_state(capability, require_capability);
    let looking = Router::new()
        .route("/admin/scripts", get(show_scripts))
        .route("/admin/scripts/{name}/settings", get(show_script_settings))
        .route_layer(needs(Capability::Status));
    let changing = Router::new()
        .route("/admin/scripts", post(change))
        .route("/admin/scripts/back", post(back))
        .route("/admin/scripts/dismiss", post(dismiss))
        .route_layer(needs(Capability::Scripts));
    looking
        .merge(changing)
        .layer(middleware::from_fn_with_state(ctx.clone(), authenticate))
        .with_state(ctx)
}

async fn show_scripts(State(ctx): State<Arc<ServerContext>>) -> Response {
    answer(ctx, |server| Ok(show(server))).await
}

async fn show_script_settings(
    State(ctx): State<Arc<ServerContext>>,
    UrlPath(name): UrlPath<String>,
) -> Response {
    answer(ctx, move |server| show_settings(server, &name)).await
}

/// `POST /admin/scripts`. Answered when the trial start is over.
async fn change(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
    body: Bytes,
) -> Response {
    let change: AdminScriptsChange = match read(&body) {
        Ok(change) => change,
        Err(refused) => return refused,
    };
    let answered = answer_alone(ctx, move |server| {
        change_scripts(server, &change, &identity.name)
    });
    answered.await
}

async fn back(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
    body: Bytes,
) -> Response {
    let back: AdminScriptsBack = match read(&body) {
        Ok(back) => back,
        Err(refused) => return refused,
    };
    answer_alone(ctx, move |server| take_back(server, &back, &identity.name)).await
}

async fn dismiss(State(ctx): State<Arc<ServerContext>>) -> Response {
    answer_alone(ctx, dismiss_problem).await
}

#[allow(clippy::result_large_err)] // A response is what it is.
fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|error| {
        error_response(
            StatusCode::BAD_REQUEST,
            format!("The host does not understand this change of scripts: {error}"),
        )
    })
}

/// While nobody else changes anything of the server.
async fn answer_alone(
    ctx: Arc<ServerContext>,
    work: impl FnOnce(Server) -> Result<AdminServerScripts, NotChanged> + Send + 'static,
) -> Response {
    let _guard = match write_lock(&ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };
    answer(ctx.clone(), work).await
}

async fn answer<T: Serialize + Send + 'static>(
    ctx: Arc<ServerContext>,
    work: impl FnOnce(Server) -> Result<T, NotChanged> + Send + 'static,
) -> Response {
    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };
    let answered = blocking(move || {
        Ok(work(Server {
            ctx: &ctx,
            instance_root: &hosted.instance_root,
            data_dir: &hosted.data_dir,
        }))
    });
    match answered.await {
        Ok(Ok(answer)) => Json(answer).into_response(),
        Ok(Err(NotChanged { reason, message })) => {
            let status = match reason {
                Reason::BadRequest => StatusCode::BAD_REQUEST,
                Reason::NotThere => StatusCode::NOT_FOUND,
                Reason::NotNow => StatusCode::CONFLICT,
                Reason::AnotherCounts => StatusCode::PRECONDITION_FAILED,
                Reason::NoRoom => StatusCode::INSUFFICIENT_STORAGE,
                Reason::Failed => StatusCode::INTERNAL_SERVER_ERROR,
            };
            error_response(status, message)
        }
        Err(error) => error.into_response(),
    }
}
