//! `/admin/script-sources…`: the repositories of server scripts that the owner of this host
//! has approved ([`crate::server_scripts::sources`]).
//!
//! Only at the host's own address, as every server chooses from the same ones. Co-admins
//! read them here and have the host look for news. No route approves one.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use super::admin::{authenticate, blocking, error_response, require_capability};
use crate::admin::{AdminScriptSourceFetch, AdminScriptSources, Capability};
use crate::lerevar_server::state::ServerContext;
use crate::server_scripts::sources::ScriptSources;
use crate::server_scripts::work_out::Answers;
use crate::server_scripts::SourceProblem;

const RETRY_AFTER_SECONDS: &str = "10";

pub fn router(first: Arc<ServerContext>) -> Router {
    let needs = |capability| middleware::from_fn_with_state(capability, require_capability);
    let looking = Router::new()
        .route("/admin/script-sources", get(list))
        .route("/admin/script-sources/versions", get(versions))
        .route("/admin/script-sources/changes", get(changes))
        .route("/admin/script-sources/found", get(found))
        .route_layer(needs(Capability::Status));
    let asking = Router::new()
        .route("/admin/script-sources/fetch", post(fetch))
        .route_layer(needs(Capability::Scripts));
    looking
        .merge(asking)
        .layer(middleware::from_fn_with_state(first.clone(), authenticate))
        .with_state(first)
}

/// Asks the host's copies on a blocking thread, as `git` reads them.
async fn answer<T: Serialize + Send + 'static>(
    ctx: Arc<ServerContext>,
    status: StatusCode,
    question: impl FnOnce(&Arc<ScriptSources>) -> Result<T, SourceProblem> + Send + 'static,
) -> Response {
    match ctx.script_sources.clone() {
        Some(sources) => reply(status, move || question(&sources)).await,
        None => takes_none(),
    }
}

/// As [`answer`], for what can keep `git` busy: only a few of these run at a time.
async fn answer_in_turn<T: Serialize + Send + 'static>(
    ctx: Arc<ServerContext>,
    question: impl FnOnce(&Arc<ScriptSources>) -> Result<T, SourceProblem> + Send + 'static,
) -> Response {
    let Some(sources) = ctx.script_sources.clone() else {
        return takes_none();
    };
    let Some(place) = sources.place_for_a_question().await else {
        let busy = error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "The host is busy with other questions about scripts. Try again in a moment.",
        );
        return ([(header::RETRY_AFTER, RETRY_AFTER_SECONDS)], busy).into_response();
    };
    // The work goes on when the caller is gone, and the place is free when it ends.
    let in_place = move || {
        let _place = place;
        question(&sources)
    };
    reply(StatusCode::OK, in_place).await
}

fn takes_none() -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        "This host takes no server scripts. Only lerevar-host does.",
    )
}

async fn reply<T: Serialize + Send + 'static>(
    status: StatusCode,
    question: impl FnOnce() -> Result<T, SourceProblem> + Send + 'static,
) -> Response {
    match blocking(move || Ok(question())).await {
        Ok(Ok(answer)) => (status, Json(answer)).into_response(),
        Ok(Err(problem)) => {
            let status = match problem {
                SourceProblem::NotApproved(_) | SourceProblem::NoSuchVersion(_) => {
                    StatusCode::NOT_FOUND
                }
                SourceProblem::Refused(_) => StatusCode::CONFLICT,
                SourceProblem::Failed(_) => StatusCode::INTERNAL_SERVER_ERROR,
            };
            error_response(status, problem.to_string())
        }
        Err(error) => error.into_response(),
    }
}

/// Which file is broken is for the log, and for the owner.
fn list_of(sources: &ScriptSources) -> Result<AdminScriptSources, SourceProblem> {
    sources.list().map_err(|why| {
        log::error!("{why}");
        SourceProblem::Failed(
            "This host cannot read its list of approved script sources. Its log says why."
                .to_string(),
        )
    })
}

async fn list(State(ctx): State<Arc<ServerContext>>) -> Response {
    if ctx.script_sources.is_none() {
        // As a host whose owner has approved none.
        let sources = Vec::new();
        return Json(AdminScriptSources { sources }).into_response();
    }
    answer(ctx, StatusCode::OK, |sources| list_of(sources)).await
}

#[derive(Deserialize)]
struct OfWhat {
    source: String,
    path: String,
}

async fn versions(
    State(ctx): State<Arc<ServerContext>>,
    of: Result<Query<OfWhat>, QueryRejection>,
) -> Response {
    let Ok(Query(of)) = of else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "Ask for versions with \"source\", an address, and \"path\", which may be empty.",
        );
    };
    answer_in_turn(ctx, move |sources| sources.versions(&of.source, &of.path)).await
}

#[derive(Deserialize)]
struct BetweenWhat {
    source: String,
    path: String,
    from: String,
    to: String,
}

async fn changes(
    State(ctx): State<Arc<ServerContext>>,
    between: Result<Query<BetweenWhat>, QueryRejection>,
) -> Response {
    let Ok(Query(of)) = between else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "Ask for changes with \"source\", an address, \"path\", which may be empty, and \
             \"from\" and \"to\", two versions.",
        );
    };
    answer_in_turn(ctx, move |sources| {
        sources.changes(&of.source, &of.path, &of.from, &of.to)
    })
    .await
}

#[derive(Deserialize)]
struct FoundWhere {
    source: String,
    commit: String,
    file: Option<String>,
    line: Option<String>,
    needs: Option<String>,
}

/// The scripts in a source at one version, or one of them by a co-admin's answers.
async fn found(
    State(ctx): State<Arc<ServerContext>>,
    asked: Result<Query<FoundWhere>, QueryRejection>,
) -> Response {
    let Ok(Query(asked)) = asked else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "Ask for scripts with \"source\", an address, and \"commit\", a version of it.",
        );
    };
    let (line, needs) = (asked.line, asked.needs);
    let answers = asked.file.map(|file| Answers {
        file,
        line,
        needs: needs.map(|needs| {
            let names = needs.split(',').map(str::trim);
            let names = names.filter(|name| !name.is_empty());
            names.map(str::to_string).collect()
        }),
    });
    answer_in_turn(ctx, move |sources| {
        sources.found(&asked.source, &asked.commit, answers.as_ref())
    })
    .await
}

/// `POST /admin/script-sources/fetch`. The host fetches in its own time, and the list says
/// when it is done.
async fn fetch(State(ctx): State<Arc<ServerContext>>, body: Bytes) -> Response {
    let Ok(fetch) = serde_json::from_slice::<AdminScriptSourceFetch>(&body) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "Say what to look at in JSON with \"source\", an address, or null for all of them.",
        );
    };
    answer(ctx, StatusCode::ACCEPTED, move |sources| {
        sources.look_for_news(fetch.source.as_deref())?;
        list_of(sources)
    })
    .await
}
