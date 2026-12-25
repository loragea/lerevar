//! The `/admin` route group: bearer authentication, a capability guard, and
//! the co-admin read and write routes.
//!
//! Two layers, in this order for every request under `/admin`:
//!
//! 1. [`authenticate`] — reads `Authorization: Bearer <token>`, re-reads
//!    `admins.json` ([`ServerContext::admins_file`]), and either rejects (401) or puts
//!    an [`AdminIdentity`] in the request extensions. Whatever the inner
//!    layers decide, it then writes one audit line through the `EventSink`,
//!    also when the caller has gone by then.
//! 2. A per-route capability guard — the route names the [`Capability`] it
//!    needs; a role that does not grant it gets 403. No handler ever asks
//!    whether the caller "is an admin".
//!
//! The store is re-read per request rather than cached: `lerevar-host admin
//! add` and `admin revoke` then take effect against a running daemon with no
//! reload signal, and the file is a few hundred bytes.
//!
//! Tokens are never logged, in any branch.
//!
//! **Stage, then apply.** Every write route except `POST /admin/apply`,
//! `POST /admin/restart` and `/admin/download-page` edits the staging area under
//! `<data dir>/.lerevar/staging/` and nothing else (`crate::admin::staging`);
//! apply is the one call that rewrites `data/`, `load-order.json` and
//! `manifest.json`, and it re-activates hosting so the served manifest and the
//! file cache are the new ones. Restart touches no files at all: it replaces
//! the TES3MP process so the applied plugin list finally takes effect
//! (`crate::game_server`). The download page is told to players at once: it
//! changes no file of theirs, so there is nothing to stage. Apply and restart
//! run on a blocking thread — apply hashes the whole data directory, restart
//! waits for the game port to be released — and every write route serializes on
//! [`ServerContext::admin_write_lock`], which those two take without waiting so
//! a second concurrent one is a `409` rather than a queue.
//!
//! **A request that has begun is finished** ([`to_the_end`]), whether or not
//! its caller waits. The write lock is then held for as long as the files are
//! being changed.
//!
//! **Two co-admins at once.** The load order is posted whole, and an apply or a
//! discard takes whatever is staged. A caller that says which state it read
//! ([`EXPECTED_REVISION_HEADER`]) gets a `412` when that state is gone.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Extension, OriginalUri, Path as AxumPath, Request, State};
use axum::http::{
    header::{AUTHORIZATION, CONTENT_LENGTH},
    HeaderMap, StatusCode,
};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use crate::admin::staging::{
    available_package_names, clear_staging, data_package_names, load_pending, save_pending,
    staged_archive_path, staged_package_dir, staging_dir, validate_pending_load_order,
    validate_staged_package_name,
};
use crate::admin::{
    admins_file_path, build_admin_status, current_revision, execute_apply,
    instance_name_for_rebuild, read_admins, read_load_order, read_pending, role_grants,
    stage_uploaded_archive, ApplyPlan, Capability, ADMIN_APPLY_EVENT, ADMIN_DOWNLOAD_PAGE_EVENT,
    ADMIN_REQUEST_EVENT, ADMIN_RESTART_EVENT, EXPECTED_REVISION_HEADER,
};
use crate::game_server::{self, StartError};
use crate::instance_data::{lerevar_dir, LoadOrder};
use crate::lerevar_server::state::ServerContext;
use crate::process_manager::ProcessRole;
use crate::reporter::emit_event;
use crate::runtime::{advertised_download_page, save_download_page, DownloadPage, RuntimeHint};
use crate::sync_host::{activate_hosting, NOT_HOSTING};

use super::sync::{hosting_runtime_hint, hosting_tes3mp_build, password_required, ManifestSummary};

/// The largest archive `PUT /admin/packages/{name}` takes. 4 GiB is above the
/// largest Morrowind package anyone ships (Tamriel Rebuilt is ~2 GiB unpacked)
/// and still a real ceiling. It bounds the bytes of one upload: not how many
/// arrive at once, nor how much an archive unpacks to.
///
/// [`upload_package`] holds to it itself. axum's own body limit does not reach
/// a handler that takes the raw `Body`, neither its 2 MiB default nor a
/// `DefaultBodyLimit` layer.
pub const MAX_PACKAGE_UPLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// The authenticated caller, put in the request extensions by
/// [`authenticate`] for the capability guard and the handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminIdentity {
    pub name: String,
    pub role: String,
}

/// Audit payload for one authenticated `/admin` request. Emitted after the
/// response is known, so `status` records what the caller actually got —
/// including a 403 from the capability guard — and `error` why, which a caller
/// who has gone does not get to read.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminRequestEvent {
    admin: String,
    role: String,
    method: String,
    path: String,
    status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The reason in an [`error_response`], kept on the response for the audit line.
#[derive(Clone)]
struct RefusalReason(String);

/// A reason may repeat what the caller sent, at any length.
const MAX_LOGGED_REASON: usize = 600;

#[derive(Serialize)]
struct AdminErrorBody {
    error: String,
}

pub(super) fn error_response(status: StatusCode, message: impl Into<String>) -> Response {
    let error: String = message.into();
    let logged = RefusalReason(error.chars().take(MAX_LOGGED_REASON).collect());
    (status, Extension(logged), Json(AdminErrorBody { error })).into_response()
}

/// The `/admin` group. Takes the context by value rather than through
/// `with_state` alone because [`authenticate`] is a `from_fn_with_state`
/// layer, which needs the state at construction time.
pub fn router(ctx: Arc<ServerContext>) -> Router {
    Router::new()
        .route(
            "/admin/status",
            get(admin_status).route_layer(middleware::from_fn_with_state(
                Capability::Status,
                require_capability,
            )),
        )
        .route(
            "/admin/load-order",
            get(get_load_order)
                .post(set_load_order)
                .route_layer(middleware::from_fn_with_state(
                    Capability::Stage,
                    require_capability,
                )),
        )
        .route(
            "/admin/discard",
            post(discard_pending).route_layer(middleware::from_fn_with_state(
                Capability::Stage,
                require_capability,
            )),
        )
        .route(
            "/admin/apply",
            post(apply).route_layer(middleware::from_fn_with_state(
                Capability::Apply,
                require_capability,
            )),
        )
        .route(
            "/admin/restart",
            post(restart).route_layer(middleware::from_fn_with_state(
                Capability::Restart,
                require_capability,
            )),
        )
        .route(
            "/admin/download-page",
            post(set_download_page)
                .delete(remove_download_page)
                .route_layer(middleware::from_fn_with_state(
                    Capability::Settings,
                    require_capability,
                )),
        )
        .route(
            "/admin/packages/{name}",
            put(upload_package)
                .delete(delete_package)
                .route_layer(middleware::from_fn_with_state(
                    Capability::Stage,
                    require_capability,
                )),
        )
        .layer(middleware::from_fn_with_state(ctx.clone(), authenticate))
        .with_state(ctx)
}

/// `Authorization: Bearer <token>`, or `None` when the header is missing,
/// unreadable, not a bearer, or empty. The scheme is matched
/// case-insensitively (RFC 7235); the token is not.
fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then(|| token.to_string())
}

/// Where this host's co-admins are listed. The sync-host lock is never held
/// across an await.
///
/// The error is the ingredients of a response rather than a built one, so the
/// happy path does not carry an axum `Response` around in a `Result`.
fn admins_file(ctx: &ServerContext) -> Result<PathBuf, (StatusCode, &'static str)> {
    if let Some(file) = &ctx.admins_file {
        return Ok(file.clone());
    }
    let host = ctx
        .sync_host
        .lock()
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Sync host lock poisoned"))?;
    let data_dir = host
        .hosting_data_dir
        .as_deref()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, NOT_HOSTING))?;
    Ok(admins_file_path(data_dir))
}

/// The hosted instance, cloned out from under the sync-host mutex in one
/// take. The lock is never held across an await.
pub(super) struct Hosted {
    instance_id: String,
    pub(super) instance_root: PathBuf,
    pub(super) data_dir: PathBuf,
    sync_password: String,
    /// What players are told that it is called, where the manifest does not say it.
    name: Option<String>,
}

pub(super) fn hosted_instance(ctx: &ServerContext) -> Result<Hosted, (StatusCode, &'static str)> {
    let host = ctx
        .sync_host
        .lock()
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Sync host lock poisoned"))?;

    let unavailable = (StatusCode::SERVICE_UNAVAILABLE, NOT_HOSTING);
    Ok(Hosted {
        instance_id: host.hosting_instance_id.clone().ok_or(unavailable)?,
        instance_root: host.hosting_instance_root.clone().ok_or(unavailable)?,
        data_dir: host.hosting_data_dir.clone().ok_or(unavailable)?,
        // An instance with no password hosts openly; that is a valid state,
        // not a missing one.
        sync_password: host.hosting_sync_password.clone().unwrap_or_default(),
        name: host.hosting_name.clone(),
    })
}

/// A failure from blocking admin work, carrying the status it deserves.
///
/// Core returns `String` errors, which all mean "the host could not do it"
/// (500); the cases that are the *caller's* fault — a body that is not an
/// archive, a load order naming a package that does not exist — are built
/// with [`AdminError::bad_request`] so the client is told so.
pub(super) struct AdminError {
    status: StatusCode,
    message: String,
}

impl AdminError {
    pub(super) fn into_response(self) -> Response {
        error_response(self.status, self.message)
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
}

impl From<String> for AdminError {
    fn from(message: String) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message,
        }
    }
}

/// Runs blocking filesystem work off the runtime thread, folding a panicked
/// or cancelled task into the same error type the work itself returns.
pub(super) async fn blocking<T, F>(work: F) -> Result<T, AdminError>
where
    F: FnOnce() -> Result<T, AdminError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) => Err(format!("Admin task failed: {error}").into()),
    }
}

/// Runs `work` whether or not the caller waits for it. The server drops a
/// handler whose connection is gone, and with it the write lock, while what the
/// handler started on a blocking thread goes on. A change that has begun must
/// also not stop halfway because a co-admin closed the app or a proxy gave up.
/// An upload whose caller goes ends on its own, since its body does.
async fn to_the_end(work: impl Future<Output = Response> + Send + 'static) -> Response {
    tokio::spawn(work).await.unwrap_or_else(|error| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Admin task failed: {error}"),
        )
    })
}

pub(super) type WriteLock<'a> = tokio::sync::MutexGuard<'a, ()>;

/// Waits for its turn to change the server's files. The server may have been
/// removed meanwhile, and another may have its folder by then.
pub(super) async fn write_lock(ctx: &ServerContext) -> Result<WriteLock<'_>, (StatusCode, String)> {
    unless_gone(ctx, ctx.admin_write_lock.lock().await)
}

/// The same for whoever is not to wait, and is told `busy` instead.
fn write_lock_now<'a>(
    ctx: &'a ServerContext,
    busy: &str,
) -> Result<WriteLock<'a>, (StatusCode, String)> {
    let lock = ctx.admin_write_lock.try_lock();
    unless_gone(
        ctx,
        lock.map_err(|_| (StatusCode::CONFLICT, busy.to_string()))?,
    )
}

fn unless_gone<'a>(
    ctx: &ServerContext,
    lock: WriteLock<'a>,
) -> Result<WriteLock<'a>, (StatusCode, String)> {
    if ctx.is_gone() {
        return Err((
            StatusCode::NOT_FOUND,
            "This server has been removed. Nothing was changed.".to_string(),
        ));
    }
    Ok(lock)
}

fn pending_response(data_dir: &Path) -> Response {
    Json(read_pending(data_dir)).into_response()
}

/// Refuses a change that its caller based on a state which is gone, so that
/// two co-admins do not undo each other's work unseen. Call it with the write
/// lock held. A caller that names no state is taken as it comes.
fn refuse_outdated(headers: &HeaderMap, data_dir: &Path) -> Result<(), (StatusCode, String)> {
    let Some(expected) = headers.get(EXPECTED_REVISION_HEADER) else {
        return Ok(());
    };
    let revision =
        current_revision(data_dir).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    if expected.as_bytes() == revision.as_bytes() {
        return Ok(());
    }
    Err((
        StatusCode::PRECONDITION_FAILED,
        "The staged changes or the load order are not the ones you last read; somebody has \
         changed them since. Nothing was done. Read them again first"
            .to_string(),
    ))
}

pub(super) async fn authenticate(
    State(ctx): State<Arc<ServerContext>>,
    // With the server's name, on a host that has several.
    OriginalUri(asked): OriginalUri,
    mut request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let path = asked.path().to_string();
    let label = &ctx.log_label;

    let Some(token) = bearer_token(request.headers()) else {
        log::warn!("{label}{method} {path}: rejected, no admin bearer token");
        return error_response(
            StatusCode::UNAUTHORIZED,
            "An admin bearer token is required: Authorization: Bearer <token>",
        );
    };

    let admins_file = match admins_file(&ctx) {
        Ok(file) => file,
        Err((status, message)) => return error_response(status, message),
    };

    let store = match read_admins(&admins_file) {
        Ok(store) => store,
        Err(error) => {
            log::error!("{label}{method} {path}: cannot read the admin store: {error}");
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The admin store could not be read",
            );
        }
    };

    let Some(identity) = store.authenticate(&token).map(|record| AdminIdentity {
        name: record.name.clone(),
        role: record.role.clone(),
    }) else {
        // Never the token, not even truncated.
        log::warn!("{label}{method} {path}: rejected, admin token not recognised");
        return error_response(StatusCode::UNAUTHORIZED, "Unrecognised admin token");
    };

    request.extensions_mut().insert(identity.clone());
    to_the_end(async move {
        let response = next.run(request).await;
        let reason = response.extensions().get::<RefusalReason>();
        emit_event(
            &*ctx.sink,
            ADMIN_REQUEST_EVENT,
            &AdminRequestEvent {
                admin: identity.name,
                role: identity.role,
                method: method.to_string(),
                path,
                status: response.status().as_u16(),
                error: reason.map(|reason| reason.0.clone()),
            },
        );
        response
    })
    .await
}

/// Per-route guard: the caller authenticated, but does their role grant this?
pub(super) async fn require_capability(
    State(required): State<Capability>,
    request: Request,
    next: Next,
) -> Response {
    let Some(identity) = request.extensions().get::<AdminIdentity>().cloned() else {
        // Unreachable while `authenticate` wraps this layer; a 500 rather than
        // an open door if that wiring is ever changed.
        log::error!("capability guard ran without an authenticated identity");
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Admin identity missing from the request",
        );
    };

    if !role_grants(&identity.role, required) {
        return error_response(
            StatusCode::FORBIDDEN,
            format!(
                "Role \"{}\" does not grant the \"{required}\" capability",
                identity.role
            ),
        );
    }

    next.run(request).await
}

async fn admin_status(State(ctx): State<Arc<ServerContext>>) -> Response {
    let (instance_id, data_dir, name) = match ctx.sync_host.lock() {
        Ok(host) => (
            host.hosting_instance_id.clone(),
            host.hosting_data_dir.clone(),
            host.hosting_name.clone(),
        ),
        Err(_) => {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Sync host lock poisoned")
        }
    };

    // Only the embedder that owns the TES3MP child can answer these; a lock
    // error there is "cannot tell", which is what `null` means.
    let supervised = match (ctx.process_manager.as_ref(), instance_id.as_deref()) {
        (Some(manager), Some(id)) => Some((manager, id)),
        _ => None,
    };
    let tes3mp_server_running =
        supervised.and_then(|(manager, id)| manager.is_running(id, ProcessRole::Server).ok());
    // Only meaningful for a server that is up: the manager keeps an exited
    // child's entry around until its watcher reaps it, and a launch time for a
    // process that is gone would read as uptime it does not have.
    let tes3mp_server_started_at = supervised
        .filter(|_| tes3mp_server_running == Some(true))
        .and_then(|(manager, id)| manager.started_at(id, ProcessRole::Server).ok().flatten())
        .map(|started| started.to_rfc3339());
    let tes3mp_server_down = (tes3mp_server_running == Some(false))
        .then(|| ctx.game_server.down())
        .flatten();

    let mut status = build_admin_status(
        instance_id,
        data_dir.as_deref(),
        tes3mp_server_running,
        tes3mp_server_started_at,
        tes3mp_server_down,
        ctx.tes3mp_plugin_list_stale.load(Ordering::Relaxed),
    );
    status.server_name = ctx.name.clone();
    status.instance_name = name.or(status.instance_name);
    Json(status).into_response()
}

/// `PUT /admin/packages/{name}` — stage an archive as a package.
///
/// The body is the archive itself, raw: no multipart, so a client is one
/// `curl --upload-file` and a server-side upload is one streamed write. It
/// lands in a file of its own, is extracted into `staging/<name>/`, and is
/// recorded in `pending.json`; `data/` is untouched until apply. A name that
/// already exists in `data/` is a replace-at-apply, which the pending set
/// records and `GET /admin/status` reports.
///
/// An upload that is refused, or that ends before its last byte, changes
/// nothing: no `.part` and no half-extracted tree stays, and what was staged
/// under the name before is still there. One that arrived whole is staged also
/// if its sender is gone by then.
async fn upload_package(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
    AxumPath(name): AxumPath<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let name = match validate_staged_package_name(&name) {
        Ok(name) => name,
        Err(reason) => return error_response(StatusCode::BAD_REQUEST, reason),
    };
    if announced_length(&headers).is_some_and(|length| length > MAX_PACKAGE_UPLOAD_BYTES) {
        let (status, reason) = too_large(MAX_PACKAGE_UPLOAD_BYTES);
        return error_response(status, reason);
    }

    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    // Received before the write lock is taken: gigabytes over a home line take
    // hours, and nobody else could change anything meanwhile.
    let received = match ReceivedArchive::create_in(&hosted.data_dir) {
        Ok(received) => received,
        Err(error) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    let archive_bytes = match stream_body_to_file(body, &received.0, MAX_PACKAGE_UPLOAD_BYTES).await
    {
        Ok(bytes) => bytes,
        Err((status, reason)) => return error_response(status, reason),
    };
    if announced_length(&headers).is_some_and(|length| length != archive_bytes) {
        return error_response(StatusCode::BAD_REQUEST, "The upload did not arrive whole");
    }

    stage_received(ctx, identity, hosted, name, received, archive_bytes).await
}

/// Makes a staged package of an archive that has arrived whole.
async fn stage_received(
    ctx: Arc<ServerContext>,
    identity: AdminIdentity,
    hosted: Hosted,
    name: String,
    received: ReceivedArchive,
    archive_bytes: u64,
) -> Response {
    // Serialized with every other admin write: two uploads landing at once
    // would otherwise read and write `pending.json` over each other.
    let _guard = match write_lock(&ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };

    let data_dir = hosted.data_dir.clone();
    let staged_by = identity.name.clone();
    let staged_name = name.clone();
    let staged = blocking(move || -> Result<_, AdminError> {
        let archive = staged_archive_path(&data_dir, &staged_name);
        let staging = staging_dir(&data_dir);
        std::fs::create_dir_all(&staging)
            .map_err(|error| format!("Failed to create {}: {error}", staging.display()))?;
        std::fs::rename(&received.0, &archive)
            .map_err(|error| format!("Failed to move the upload into staging: {error}"))?;
        let replaces_existing = data_package_names(&data_dir)?
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&staged_name));
        // A body that is not a readable archive is the client's mistake.
        let staged = stage_uploaded_archive(
            &data_dir,
            &staged_name,
            archive_bytes,
            replaces_existing,
            &staged_by,
        )
        .map_err(AdminError::bad_request)?;
        let mut pending = load_pending(&data_dir)?;
        pending.upsert_staged(staged.clone());
        save_pending(&data_dir, &pending)?;
        Ok(staged)
    })
    .await;

    match staged {
        Ok(staged) => Json(staged).into_response(),
        // Extraction refuses a body that is not an archive; that is the
        // client's mistake, not the host's.
        Err(error) => error.into_response(),
    }
}

/// The file an upload arrives in, `<data dir>/.lerevar/uploads/<id>.part`. It
/// is outside `staging/`, which an apply or a discard may clear meanwhile. The
/// file goes with this value, also when the sender hangs up.
struct ReceivedArchive(PathBuf);

/// How long an upload may have received nothing before it counts as left behind
/// by a host that was stopped.
const ABANDONED_UPLOAD_AGE: Duration = Duration::from_secs(24 * 60 * 60);

impl ReceivedArchive {
    fn create_in(data_dir: &Path) -> Result<Self, String> {
        let dir = lerevar_dir(data_dir).join("uploads");
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("Failed to create {}: {error}", dir.display()))?;
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let age = entry.metadata().and_then(|file| file.modified());
            if age.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > ABANDONED_UPLOAD_AGE)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(Self(dir.join(format!("{}.part", uuid::Uuid::new_v4()))))
    }
}

impl Drop for ReceivedArchive {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn announced_length(headers: &HeaderMap) -> Option<u64> {
    headers.get(CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}

fn too_large(limit: u64) -> (StatusCode, String) {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        format!("The archive is larger than this host takes, which is {limit} bytes"),
    )
}

/// Streams a request body to `path`, returning the bytes written, and stops at
/// the first chunk that goes over `limit`: a body need not announce its length.
/// The caller removes the file on failure.
async fn stream_body_to_file(
    body: Body,
    path: &Path,
    limit: u64,
) -> Result<u64, (StatusCode, String)> {
    let failed = |reason: String| (StatusCode::BAD_REQUEST, reason);
    let mut file = tokio::fs::File::create(path)
        .await
        .map_err(|error| failed(format!("Failed to create {}: {error}", path.display())))?;

    let mut stream = body.into_data_stream();
    let mut written = 0u64;
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|error| failed(format!("Failed to read the upload body: {error}")))?;
        written = written.saturating_add(chunk.len() as u64);
        if written > limit {
            return Err(too_large(limit));
        }
        file.write_all(&chunk)
            .await
            .map_err(|error| failed(format!("Failed to write {}: {error}", path.display())))?;
    }
    file.flush()
        .await
        .map_err(|error| failed(format!("Failed to flush {}: {error}", path.display())))?;

    Ok(written)
}

/// `DELETE /admin/packages/{name}`.
///
/// A staged package is simply dropped from staging — the upload never
/// happened. A package in `data/` is marked for removal, and apply is what
/// deletes it. A name that is neither is a `404`. Which of the two it is may
/// change while a co-admin looks at it, so this takes a revision as well.
async fn delete_package(
    State(ctx): State<Arc<ServerContext>>,
    AxumPath(name): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let name = match validate_staged_package_name(&name) {
        Ok(name) => name,
        Err(reason) => return error_response(StatusCode::BAD_REQUEST, reason),
    };

    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let _guard = match write_lock(&ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };
    if let Err((status, message)) = refuse_outdated(&headers, &hosted.data_dir) {
        return error_response(status, message);
    }

    let data_dir = hosted.data_dir.clone();
    let target = name.clone();
    let found = blocking(move || -> Result<bool, AdminError> {
        let mut pending = load_pending(&data_dir)?;
        if let Some(taken_back) = pending.remove_staged(&target) {
            // The record first: files without one are in nobody's way.
            save_pending(&data_dir, &pending)?;
            let staged = staged_package_dir(&data_dir, &taken_back.name);
            if let Err(error) = std::fs::remove_dir_all(&staged) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    return Err(format!("Failed to delete {}: {error}", staged.display()).into());
                }
            }
            return Ok(true);
        }

        let Some(existing) = data_package_names(&data_dir)?
            .into_iter()
            .find(|existing| existing.eq_ignore_ascii_case(&target))
        else {
            return Ok(false);
        };
        pending.mark_removal(&existing);
        save_pending(&data_dir, &pending)?;
        Ok(true)
    })
    .await;

    match found {
        Ok(true) => pending_response(&hosted.data_dir),
        Ok(false) => error_response(
            StatusCode::NOT_FOUND,
            format!("No package \"{name}\" in the data directory or in staging"),
        ),
        Err(error) => error.into_response(),
    }
}

async fn get_load_order(State(ctx): State<Arc<ServerContext>>) -> Response {
    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let data_dir = hosted.data_dir.clone();
    match blocking(move || Ok(read_load_order(&data_dir)?)).await {
        Ok(view) => Json(view).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /admin/load-order` — stage a load order.
///
/// The body is exactly the document the desktop app saves and the daemon
/// reads, so the rules are the same file's rules; on top of them, an entry
/// may name a staged package but not a package that will exist nowhere after
/// apply. Nothing is written to `load-order.json` until apply.
async fn set_load_order(
    State(ctx): State<Arc<ServerContext>>,
    headers: HeaderMap,
    Json(load_order): Json<LoadOrder>,
) -> Response {
    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let _guard = match write_lock(&ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };
    if let Err((status, message)) = refuse_outdated(&headers, &hosted.data_dir) {
        return error_response(status, message);
    }

    let data_dir = hosted.data_dir.clone();
    let stored = blocking(move || -> Result<(), AdminError> {
        let mut pending = load_pending(&data_dir)?;
        let available = available_package_names(&data_dir, &pending)?;
        validate_pending_load_order(&load_order, &available).map_err(AdminError::bad_request)?;
        pending.load_order = Some(load_order);
        save_pending(&data_dir, &pending)?;
        Ok(())
    })
    .await;

    match stored {
        Ok(()) => pending_response(&hosted.data_dir),
        Err(error) => error.into_response(),
    }
}

/// `POST /admin/discard` — throw the whole pending set away.
async fn discard_pending(State(ctx): State<Arc<ServerContext>>, headers: HeaderMap) -> Response {
    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let _guard = match write_lock(&ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };
    if let Err((status, message)) = refuse_outdated(&headers, &hosted.data_dir) {
        return error_response(status, message);
    }

    let data_dir = hosted.data_dir.clone();
    match blocking(move || Ok(clear_staging(&data_dir)?)).await {
        Ok(()) => pending_response(&hosted.data_dir),
        Err(error) => error.into_response(),
    }
}

/// The address goes in the journal, since the audit line of the request says
/// only that a co-admin changed it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminDownloadPageEvent {
    admin: String,
    download_page: Option<DownloadPage>,
}

#[derive(Deserialize)]
struct DownloadPageRequest {
    address: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DownloadPageResponse {
    tes3mp_download_page: Option<DownloadPage>,
}

/// `POST /admin/download-page` — point players to the page this server's
/// TES3MP can be downloaded from.
async fn set_download_page(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
    Json(request): Json<DownloadPageRequest>,
) -> Response {
    match DownloadPage::parse(&request.address) {
        Ok(page) => change_download_page(&ctx, identity, Some(page)).await,
        Err(reason) => error_response(StatusCode::BAD_REQUEST, reason),
    }
}

/// `DELETE /admin/download-page` — point players nowhere.
async fn remove_download_page(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
) -> Response {
    change_download_page(&ctx, identity, None).await
}

async fn change_download_page(
    ctx: &ServerContext,
    identity: AdminIdentity,
    page: Option<DownloadPage>,
) -> Response {
    let hosted = match hosted_instance(ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let _guard = match write_lock(ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };

    let stored = page.clone();
    if let Err(error) =
        blocking(move || Ok(save_download_page(&hosted.data_dir, stored.as_ref())?)).await
    {
        return error.into_response();
    }
    emit_event(
        &*ctx.sink,
        ADMIN_DOWNLOAD_PAGE_EVENT,
        &AdminDownloadPageEvent {
            admin: identity.name,
            download_page: page.clone(),
        },
    );
    Json(DownloadPageResponse {
        tes3mp_download_page: page,
    })
    .into_response()
}

/// Payload of the one event an apply emits, so the daemon's journal records
/// what changed and — the part an operator has to act on — that the running
/// TES3MP server is now behind the manifest.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminApplyEvent {
    admin: String,
    installed: Vec<String>,
    removed: Vec<String>,
    wrote_load_order: bool,
    package_count: u32,
    tes3mp_plugin_list_stale: bool,
}

/// `POST /admin/apply` — the approval step.
///
/// Serialized behind the server's admin write lock, taken without waiting so
/// a second apply is a `409` instead of a queue. The body of the work runs on
/// a blocking thread (a manifest rebuild hashes every enabled package), and
/// hosting is re-activated afterwards so the manifest cache is dropped and
/// clients are served the new one.
///
/// Applying with nothing pending is a `200` that still rebuilds — the way to
/// regenerate a manifest after editing files on the host by hand.
async fn apply(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
    headers: HeaderMap,
) -> Response {
    let _guard = match write_lock_now(
        &ctx,
        "Another admin change is already being applied; try again when it finishes",
    ) {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };

    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };
    if let Err((status, message)) = refuse_outdated(&headers, &hosted.data_dir) {
        return error_response(status, message);
    }
    let runtime_hint = match hosting_runtime_hint(&ctx) {
        Ok(hint) => hint,
        Err((status, message)) => return error_response(status, message),
    };

    let instance_id = hosted.instance_id.clone();
    let instance_root = hosted.instance_root.clone();
    let data_dir = hosted.data_dir.clone();
    let instance_name = hosted.name.clone();
    let outcome = blocking(move || {
        let instance_name =
            instance_name.unwrap_or_else(|| instance_name_for_rebuild(&data_dir, &instance_id));
        Ok(execute_apply(
            &instance_id,
            &instance_name,
            &instance_root,
            &data_dir,
        )?)
    })
    .await;
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => return error.into_response(),
    };

    let activated = blocking({
        let ctx = Arc::clone(&ctx);
        let runtime_hint = runtime_hint.clone();
        move || Ok(serve_applied(&ctx, runtime_hint)?)
    })
    .await;
    let stale = match activated {
        Ok(stale) => stale,
        Err(error) => {
            return error_response(
                error.status,
                format!(
                    "Applied, but re-activating hosting failed: {}",
                    error.message
                ),
            )
        }
    };
    if stale {
        log::warn!(
            "{}Applied {} staged package(s) and {} removal(s) for \"{}\": the running TES3MP \
             server still enforces the old plugin list until it is restarted",
            ctx.log_label,
            outcome.plan.installs.len(),
            outcome.plan.removals.len(),
            hosted.instance_id
        );
    }

    emit_event(
        &*ctx.sink,
        ADMIN_APPLY_EVENT,
        &AdminApplyEvent {
            admin: identity.name,
            installed: plan_names(&outcome.plan),
            removed: outcome.plan.removals.clone(),
            wrote_load_order: outcome.plan.writes_load_order,
            package_count: outcome.manifest.packages.len() as u32,
            tes3mp_plugin_list_stale: stale,
        },
    );

    let password_required = match password_required(&ctx) {
        Ok(required) => required,
        Err((status, message)) => return error_response(status, message),
    };
    let tes3mp_build = match hosting_tes3mp_build(&ctx) {
        Ok(build) => build,
        Err((status, message)) => return error_response(status, message),
    };

    Json(ManifestSummary::of(
        &outcome.manifest,
        password_required,
        runtime_hint,
        tes3mp_build,
        advertised_download_page(&hosted.data_dir),
    ))
    .into_response()
}

/// Has players served what an apply has put on disk. Returns whether the game
/// server runs with the plugin list from before.
///
/// The host may start a dead game server at any moment, which reads that list
/// and sets the sync password. So this waits for such a start to end, and takes
/// the password from after it.
fn serve_applied(ctx: &ServerContext, runtime_hint: Option<RuntimeHint>) -> Result<bool, String> {
    let _held = ctx.game_server.hold();
    let hosted = hosted_instance(ctx).map_err(|(_, message)| message.to_string())?;

    // The manifest on disk is new, so the cache indexed by the old one has to
    // go; `activate_hosting` is the same call the GUI and the daemon make and
    // it clears the cache as part of pointing hosting at the data directory.
    activate_hosting(
        &ctx.sync_host,
        &ctx.manifest_cache,
        hosted.instance_id.clone(),
        hosted.data_dir,
        hosted.instance_root,
        hosted.sync_password,
        runtime_hint,
        ctx.sink.clone(),
    )?;

    // Apply deliberately does not restart TES3MP, which reads its plugin list
    // once at start. A server that is positively not running cannot be stale;
    // anything else (running, or an embedder that cannot tell) is.
    let server_running = ctx.process_manager.as_ref().and_then(|manager| {
        manager
            .is_running(&hosted.instance_id, ProcessRole::Server)
            .ok()
    });
    let stale = server_running != Some(false);
    if stale {
        ctx.tes3mp_plugin_list_stale.store(true, Ordering::Relaxed);
    }
    Ok(stale)
}

/// Payload of the event a restart emits, next to the audit line every
/// `/admin` request already writes.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminRestartEvent {
    admin: String,
    pid: Option<u32>,
    started_at: Option<String>,
    /// Whether there was a live server to stop, or the restart started one
    /// that had already gone away.
    was_running: bool,
}

/// `POST /admin/restart` — stop the TES3MP dedicated server and start it again
/// now.
///
/// The lever apply deliberately does not pull: TES3MP reads its plugin list
/// once, at start, so an applied mod list only reaches players' sessions after
/// this. It kicks everyone connected, which is why the admin chooses the
/// moment.
///
/// A server that is down is started at once, also one that has never come up.
///
/// Only the embedder that supervises the game server can restart it, so a `409`
/// — not a `500` — is the answer on the desktop app and on a `--sync-only`
/// daemon, and nothing is attempted in either case. Serialized behind the same
/// write lock as apply, taken without waiting: a restart queued behind a
/// five-minute rebuild is never what the caller meant.
async fn restart(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
) -> Response {
    if ctx.process_manager.is_none() {
        return error_response(
            StatusCode::CONFLICT,
            "This host does not supervise a TES3MP dedicated server, so there is nothing to \
             restart",
        );
    }
    if !ctx.game_server.is_supervising() {
        return error_response(
            StatusCode::CONFLICT,
            "This host is not running a TES3MP dedicated server (started with --sync-only), so \
             there is nothing to restart",
        );
    }

    let _guard = match write_lock_now(
        &ctx,
        "Another admin change is in progress; try again when it finishes",
    ) {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };

    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let outcome = blocking({
        let ctx = Arc::clone(&ctx);
        move || {
            game_server::restart(&ctx).map_err(|error| match error {
                StartError::Refused(reason) => AdminError {
                    status: StatusCode::CONFLICT,
                    message: format!("Not restarted: {reason}"),
                },
                StartError::ShuttingDown => AdminError {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    message: "Not restarted: the host is being stopped".to_string(),
                },
                StartError::Failed(reason) => reason.into(),
            })
        }
    })
    .await;

    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => return error.into_response(),
    };

    log::info!(
        "{}TES3MP server restarted by admin {} for instance \"{}\"{}",
        ctx.log_label,
        identity.name,
        hosted.instance_id,
        match outcome.pid {
            Some(pid) => format!(" (pid {pid})"),
            None => String::new(),
        }
    );

    emit_event(
        &*ctx.sink,
        ADMIN_RESTART_EVENT,
        &AdminRestartEvent {
            admin: identity.name,
            pid: outcome.pid,
            started_at: outcome.started_at.clone(),
            was_running: outcome.was_running,
        },
    );

    Json(outcome).into_response()
}

fn plan_names(plan: &ApplyPlan) -> Vec<String> {
    plan.installs
        .iter()
        .map(|install| install.name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(value: &str) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
        map
    }

    /// The body comes in pieces and without a length, which is how a client
    /// would get around a check of the header alone.
    #[tokio::test]
    async fn an_upload_that_grows_past_the_limit_is_refused() {
        let path = std::env::temp_dir().join(format!("lerevar-upload-{}", uuid::Uuid::new_v4()));
        let body = || {
            Body::from_stream(futures_util::stream::iter([
                Ok::<_, std::io::Error>("1234"),
                Ok("5678"),
            ]))
        };

        assert_eq!(stream_body_to_file(body(), &path, 8).await, Ok(8));

        let (status, _) = stream_body_to_file(body(), &path, 7).await.unwrap_err();
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(std::fs::metadata(&path).unwrap().len() <= 7);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_bearer_header_yields_its_token() {
        assert_eq!(
            bearer_token(&headers("Bearer abc123")).as_deref(),
            Some("abc123")
        );
        assert_eq!(
            bearer_token(&headers("bearer abc123")).as_deref(),
            Some("abc123")
        );
        assert_eq!(
            bearer_token(&headers("BEARER  abc123 ")).as_deref(),
            Some("abc123")
        );
    }

    #[test]
    fn anything_that_is_not_a_non_empty_bearer_token_yields_none() {
        assert!(bearer_token(&HeaderMap::new()).is_none());
        assert!(bearer_token(&headers("Basic abc123")).is_none());
        assert!(bearer_token(&headers("Bearer")).is_none());
        assert!(bearer_token(&headers("Bearer ")).is_none());
        assert!(bearer_token(&headers("abc123")).is_none());
    }
}
