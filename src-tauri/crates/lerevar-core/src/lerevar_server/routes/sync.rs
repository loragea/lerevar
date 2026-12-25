use std::io::SeekFrom;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::Serialize;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::instance_data::{load_manifest, LerevarManifest};
use crate::instance_settings::enforces_data_files;
use crate::instance_setup::{instance_tes3mp_dir, read_tes3mp_server_settings};
use crate::lerevar_server::state::ServerContext;
use crate::runtime::{
    advertised_download_page, server_build, BuildHash, DownloadPage, RuntimeHint,
};
use crate::sync_auth::{sync_password_matches, sync_password_required, SYNC_PASSWORD_HEADER};
use crate::sync_host::{get_package_file_path, NOT_HOSTING};
use crate::sync_paths::normalize_manifest_file_path;

/// What `GET /` serves, and what `POST /admin/apply` answers with so an admin
/// sees exactly the summary a client would fetch next.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ManifestSummary {
    /// That of the manifest, so that an app that is too old for it learns so before
    /// anything else.
    pub version: u32,
    pub instance_id: String,
    pub instance_name: String,
    pub total_download_bytes: u64,
    pub package_count: u32,
    pub tes3mp_server_port: u16,
    pub password_required: bool,
    pub packages: Vec<ManifestPackageSummary>,
    /// The runtime the operator advertises, when there is one. Omitted
    /// entirely otherwise, which is also what a host older than the field
    /// sends — a client reads both as "no suggestion".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_hint: Option<RuntimeHint>,
    /// The commit hash of the TES3MP this host runs, omitted when the install
    /// does not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tes3mp_build: Option<BuildHash>,
    /// The page players are pointed to for that TES3MP, omitted when none is
    /// set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tes3mp_download_page: Option<DownloadPage>,
}

impl ManifestSummary {
    /// The summary for `manifest`, given the facts that live outside it.
    pub(super) fn of(
        manifest: &LerevarManifest,
        password_required: bool,
        runtime_hint: Option<RuntimeHint>,
        tes3mp_build: Option<BuildHash>,
        tes3mp_download_page: Option<DownloadPage>,
    ) -> Self {
        let packages: Vec<ManifestPackageSummary> = manifest
            .packages
            .iter()
            .map(|p| ManifestPackageSummary {
                id: p.id.clone(),
                name: p.name.clone(),
                relative_dir: p.relative_dir.clone(),
                total_size_bytes: p.total_size_bytes,
                file_count: p.file_count,
            })
            .collect();

        Self {
            version: manifest.version,
            instance_id: manifest.instance_id.clone(),
            instance_name: manifest.instance_name.clone(),
            total_download_bytes: manifest.total_download_bytes,
            package_count: packages.len() as u32,
            tes3mp_server_port: manifest.tes3mp_server_port,
            password_required,
            packages,
            runtime_hint,
            tes3mp_build,
            tes3mp_download_page,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ManifestPackageSummary {
    pub id: String,
    pub name: String,
    pub relative_dir: String,
    pub total_size_bytes: u64,
    pub file_count: u32,
}

pub fn router() -> Router<Arc<ServerContext>> {
    Router::new()
        .route("/", get(root_manifest_summary))
        .route("/manifest", get(get_full_manifest))
        .route(
            "/packages/{package_id}/files/{*file_path}",
            get(serve_package_file),
        )
}

async fn hosting_data_dir(
    state: &ServerContext,
) -> Result<std::path::PathBuf, (StatusCode, String)> {
    let host = state.sync_host.lock().map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Lock poisoned".to_string(),
        )
    })?;

    let data_dir = host
        .hosting_data_dir
        .clone()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, NOT_HOSTING.to_string()))?;

    Ok(data_dir)
}

/// What players go by at one moment: what the game was last started with, whatever the
/// server's cfg or the manifest on disk say by now.
struct InForce {
    password: String,
    /// Where the manifest does not say it.
    name: Option<String>,
}

impl InForce {
    fn of(state: &ServerContext) -> Result<Self, (StatusCode, String)> {
        let host = state.sync_host.lock().map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Lock poisoned".to_string(),
            )
        })?;
        let name = host.hosting_name.clone();
        if let Some(password) = host.hosting_sync_password.clone() {
            return Ok(Self { password, name });
        }
        let instance_root = host
            .hosting_instance_root
            .clone()
            .ok_or((StatusCode::SERVICE_UNAVAILABLE, NOT_HOSTING.to_string()))?;
        drop(host);

        let settings = read_tes3mp_server_settings(&instance_tes3mp_dir(&instance_root));
        let password = settings
            .map_err(|error| {
                // Anybody can ask, and the error names folders of the host.
                log::error!("Players are turned away: {error}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "The settings of the TES3MP server cannot be read. The log of Lerevar on \
                     the host says why."
                        .to_string(),
                )
            })?
            .password;
        Ok(Self { password, name })
    }

    /// The manifest on disk is from its last build, which may have read a password that
    /// the game does not ask for yet. Whoever is let in with the old one must not learn
    /// the new one from it.
    fn put_into(self, manifest: &mut LerevarManifest) {
        manifest.tes3mp_server_password = self.password;
        if let Some(name) = self.name {
            manifest.instance_name = name;
        }
    }
}

/// Returns what was in force when the password was looked at.
fn verify_sync_password(
    state: &ServerContext,
    headers: &HeaderMap,
) -> Result<InForce, (StatusCode, String)> {
    let in_force = InForce::of(state)?;

    // Not `to_str`, which gives up at the first letter outside ASCII.
    let provided = headers
        .get(SYNC_PASSWORD_HEADER)
        .and_then(|value| std::str::from_utf8(value.as_bytes()).ok());

    if sync_password_matches(&in_force.password, provided) {
        Ok(in_force)
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            "Sync password required or incorrect".to_string(),
        ))
    }
}

pub(super) fn password_required(state: &ServerContext) -> Result<bool, (StatusCode, String)> {
    Ok(sync_password_required(&InForce::of(state)?.password))
}

/// The runtime hint the hosted instance advertises, snapshotted into the
/// hosting state when hosting started (the request path has no config to
/// read).
pub(super) fn hosting_runtime_hint(
    state: &ServerContext,
) -> Result<Option<RuntimeHint>, (StatusCode, String)> {
    let host = state.sync_host.lock().map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Lock poisoned".to_string(),
        )
    })?;
    Ok(host.hosting_runtime_hint.clone())
}

/// The build of the hosted instance's TES3MP server. Read for each request, so
/// that replacing the install needs nothing else.
pub(super) fn hosting_tes3mp_build(
    state: &ServerContext,
) -> Result<Option<BuildHash>, (StatusCode, String)> {
    let instance_root = state
        .sync_host
        .lock()
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Lock poisoned".to_string(),
            )
        })?
        .hosting_instance_root
        .clone();
    Ok(instance_root.and_then(|root| server_build(&instance_tes3mp_dir(&root))))
}

async fn root_manifest_summary(
    State(state): State<Arc<ServerContext>>,
    headers: HeaderMap,
) -> Result<Json<ManifestSummary>, (StatusCode, String)> {
    let in_force = verify_sync_password(&state, &headers)?;
    let data_dir = hosting_data_dir(&state).await?;
    let mut manifest = load_manifest(&data_dir).map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let password_required = sync_password_required(&in_force.password);
    in_force.put_into(&mut manifest);
    let runtime_hint = hosting_runtime_hint(&state)?;
    let tes3mp_build = hosting_tes3mp_build(&state)?;

    Ok(Json(ManifestSummary::of(
        &manifest,
        password_required,
        runtime_hint,
        tes3mp_build,
        advertised_download_page(&data_dir),
    )))
}

/// Where the host keeps its files is nobody else's business, and on Windows it names the
/// owner. Players have folders of their own.
fn leave_out_own_paths(manifest: &mut LerevarManifest) {
    manifest.base_game_data = None;
    // Older apps want the field.
    manifest.resolved.data_paths.clear();
}

async fn get_full_manifest(
    State(state): State<Arc<ServerContext>>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    let in_force = verify_sync_password(&state, &headers)?;
    let data_dir = hosting_data_dir(&state).await?;
    let mut manifest = load_manifest(&data_dir).map_err(|e| (StatusCode::NOT_FOUND, e))?;
    in_force.put_into(&mut manifest);
    leave_out_own_paths(&mut manifest);

    // Clients stop a player whose files the server would refuse. A server that
    // compares nothing refuses no edition, and an empty checksum list is how
    // TES3MP says that any will do. Looked up for each player, so that the
    // owner's change needs no new manifest.
    let instance_root = state
        .sync_host
        .lock()
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Lock poisoned".to_string(),
            )
        })?
        .hosting_instance_root
        .clone();
    if instance_root.is_some_and(|root| !enforces_data_files(&instance_tes3mp_dir(&root))) {
        for entry in &mut manifest.required_data_files {
            entry.checksums.clear();
        }
    }
    if !takes_gzip(&headers) {
        return Ok(Json(manifest).into_response());
    }
    let packed = tokio::task::spawn_blocking(move || packed_json(&manifest)).await;
    let packed = packed
        .map_err(std::io::Error::other)
        .flatten()
        .map_err(|e| {
            log::error!("Cannot compress the manifest: {e}");
            let said = "The host cannot send its list of mods. Its log says why.";
            (StatusCode::INTERNAL_SERVER_ERROR, said.to_string())
        })?;
    let headers = [
        (header::CONTENT_TYPE, "application/json"),
        (header::CONTENT_ENCODING, "gzip"),
        (header::VARY, "accept-encoding"),
    ];
    Ok((headers, packed).into_response())
}

/// Whether the client can unpack gzip. Older apps cannot, and do not ask for it.
fn takes_gzip(headers: &HeaderMap) -> bool {
    let named = headers.get_all(header::ACCEPT_ENCODING).iter();
    let mut named = named
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','));
    // `gzip;q=0` says that it cannot.
    named.any(|encoding| {
        let (name, weight) = encoding.split_once(';').unwrap_or((encoding, ""));
        let weight = weight.trim().strip_prefix("q=").unwrap_or("1");
        name.trim().eq_ignore_ascii_case("gzip") && weight.parse() != Ok(0.0)
    })
}

/// A list of 60,000 files is 9 MB of much the same text.
fn packed_json(manifest: &LerevarManifest) -> std::io::Result<Vec<u8>> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
    serde_json::to_writer(std::io::BufWriter::new(&mut packed), manifest)?;
    packed.finish()
}

/// How much of a file is read at once.
const PIECE_BYTES: usize = 64 * 1024;

/// Sends a file, or the rest of it to a player who has its beginning.
///
/// The checksum in the manifest is the file's `ETag`. A player who asks for the rest
/// sends the one they know as `If-Range`, and gets the whole file if it is another by
/// now.
async fn serve_package_file(
    State(state): State<Arc<ServerContext>>,
    headers: HeaderMap,
    AxumPath((package_id, file_path)): AxumPath<(String, String)>,
) -> Result<Response, (StatusCode, String)> {
    verify_sync_password(&state, &headers)?;
    let data_dir = hosting_data_dir(&state).await?;

    let relative = normalize_manifest_file_path(&file_path).map_err(|reason| {
        (
            StatusCode::BAD_REQUEST,
            format!("Invalid file path for package {package_id}: {reason}"),
        )
    })?;

    let hosted = get_package_file_path(&state.manifest_cache, &data_dir, &package_id, &relative)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?
        .ok_or((StatusCode::NOT_FOUND, "File not in manifest".to_string()))?;

    let unreadable =
        |e: std::io::Error| (StatusCode::NOT_FOUND, format!("Failed to read file: {e}"));
    let mut file = File::open(&hosted.path).await.map_err(unreadable)?;
    let length = file.metadata().await.map_err(unreadable)?.len();
    let etag = format!("\"{}\"", hosted.checksum);

    let asked = |name: HeaderName| headers.get(name).and_then(|value| value.to_str().ok());
    let same_file = asked(header::IF_RANGE).is_none_or(|known| known == etag);
    let range = asked(header::RANGE).filter(|_| same_file);
    let part = range.map_or(Part::Whole, |range| part_asked_for(range, length));

    let mut response = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag);
    let (start, bytes) = match part {
        Part::Whole => (0, length),
        Part::Bytes { first, last } => {
            response = response.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!("bytes {first}-{last}/{length}"),
            );
            (first, last - first + 1)
        }
        Part::BeyondTheEnd => {
            response = response
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{length}"));
            (0, 0)
        }
    };
    file.seek(SeekFrom::Start(start))
        .await
        .map_err(unreadable)?;
    // Never more than was announced, also from a file that has grown since.
    let stream = ReaderStream::with_capacity(file.take(bytes), PIECE_BYTES);
    response
        .header(header::CONTENT_LENGTH, bytes)
        .body(Body::from_stream(stream))
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Whole,
    /// Both are sent too.
    Bytes {
        first: u64,
        last: u64,
    },
    BeyondTheEnd,
}

/// What a `Range` header asks for of a file with `length` bytes. Only `bytes=N-` and
/// `bytes=N-M` are answered. Whoever asks for anything else gets the whole file, which a
/// server may always send.
fn part_asked_for(range: &str, length: u64) -> Part {
    let Some((first, last)) = range
        .trim()
        .strip_prefix("bytes=")
        .and_then(|asked| asked.split_once('-'))
    else {
        return Part::Whole;
    };
    let last = match last {
        "" => Ok(u64::MAX),
        last => last.parse(),
    };
    match (first.parse::<u64>(), last) {
        (Ok(first), Ok(last)) if first <= last => {
            if first >= length {
                return Part::BeyondTheEnd;
            }
            let last = last.min(length - 1);
            Part::Bytes { first, last }
        }
        _ => Part::Whole,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_plain_range_is_answered_with_a_part() {
        let part = |range| part_asked_for(range, 1000);
        let bytes = |first, last| Part::Bytes { first, last };
        assert_eq!(part("bytes=100-"), bytes(100, 999));
        assert_eq!(part("bytes=0-9"), bytes(0, 9));
        assert_eq!(part("bytes=999-5000"), bytes(999, 999));
        assert_eq!(part("bytes=1000-"), Part::BeyondTheEnd);
        assert_eq!(part_asked_for("bytes=0-", 0), Part::BeyondTheEnd);
        for other in ["bytes=-500", "bytes=0-1,5-9", "bytes=9-1", "items=0-9"] {
            assert_eq!(part(other), Part::Whole, "{other}");
        }
    }
}
