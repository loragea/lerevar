use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::admin_client::host_words;
use crate::instance_data::{
    strip_official_game_files, strip_other_spellings, LerevarManifest, MANIFEST_VERSION,
    OLDEST_MANIFEST_VERSION,
};
use crate::sync_auth::SYNC_PASSWORD_HEADER;
use crate::sync_host::NOT_HOSTING;
use crate::sync_paths::refuse_escaping_paths;

use super::host_address::{base_url, sync_port};
use super::types::RemoteManifestSummary;

/// Formats a transport failure against the base URL the request actually used —
/// never a rebuilt one, so a URL host is reported exactly as it was reached.
///
/// `port_hint` is the configured sync port, and is `None` for a URL host: that
/// address carries its own port (or the scheme's default), so naming the ignored
/// `syncPort` field would only mislead.
fn connection_error(
    context: &str,
    base: &str,
    port_hint: Option<u16>,
    err: reqwest::Error,
) -> String {
    if err.is_connect() {
        match port_hint {
            Some(port) => format!(
                "{context} at {base}: could not connect. Check the address. If it is right, ask whoever runs the server whether it is on, and whether TCP port {port} is open to you."
            ),
            None => format!(
                "{context} at {base}: could not connect. Check the address. If it is right, ask whoever runs the server whether it is on and can be reached from outside."
            ),
        }
    } else if err.is_timeout() {
        format!("{context} at {base}: request timed out.")
    } else {
        format!("{context} at {base}: {err}")
    }
}

fn apply_sync_password(
    builder: reqwest::RequestBuilder,
    sync_password: Option<&str>,
) -> reqwest::RequestBuilder {
    match sync_password.filter(|password| !password.is_empty()) {
        Some(password) => builder.header(SYNC_PASSWORD_HEADER, password),
        None => builder,
    }
}

const NOT_HOSTING_YET: &str = "The server answers, but offers no mods yet. Whoever runs it has to press \"Save & host manifest\" in the data manager, or \"Start hosting last manifest\".";

const PASSWORD_REFUSED: &str =
    "The password is missing or wrong. Whoever runs the server can tell you the right one.";

/// More than a host has to say.
const MAX_SAID_BYTES: usize = 4 * 1024;

/// Why a host serves nothing at this address, in its own words: it has no such
/// server, or the server is not ready. `None` for a host without anything to
/// add, and for an answer that is not a Lerevar host's. A web server in front of
/// one answers with a page.
async fn host_says(mut response: reqwest::Response) -> Option<String> {
    use reqwest::StatusCode;

    let kind = response.headers().get(reqwest::header::CONTENT_TYPE)?;
    let plain = kind.as_bytes().starts_with(b"text/plain");
    if !plain
        || !matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::SERVICE_UNAVAILABLE
        )
    {
        return None;
    }
    let mut said = Vec::new();
    while let Some(piece) = response.chunk().await.ok()? {
        said.extend_from_slice(&piece);
        if said.len() > MAX_SAID_BYTES {
            said.truncate(MAX_SAID_BYTES);
            break;
        }
    }
    let words = host_words(String::from_utf8_lossy(&said).trim());
    (!words.is_empty() && words != NOT_HOSTING).then(|| format!("The host says: {words}"))
}

/// What every version of a host's answer has. A summary from before it had a version has
/// none.
#[derive(Deserialize)]
struct Versioned {
    version: Option<u64>,
}

/// Reads what a host sent, its version before anything else: what an app that is too old
/// for it makes of the rest is chance.
fn read_answer<T: DeserializeOwned>(answer: &[u8]) -> Result<T, String> {
    let version = serde_json::from_slice(answer).map(|Versioned { version }| version);
    match version {
        Ok(Some(version)) if version > MANIFEST_VERSION.into() => {
            return Err(format!(
                "This server needs a newer Lerevar than yours, which is {}. Update Lerevar, \
                 then try again.",
                env!("CARGO_PKG_VERSION")
            ));
        }
        Ok(Some(version)) if version < OLDEST_MANIFEST_VERSION.into() => {
            return Err(
                "This server runs a Lerevar that is too old for yours. Ask whoever runs it to \
                 update Lerevar there."
                    .to_string(),
            );
        }
        _ => {}
    }
    serde_json::from_slice(answer).map_err(|e| {
        format!(
            "Lerevar cannot read what this server sent. Check the address. If it is right, \
             update Lerevar, and ask whoever runs the server to do the same. ({e})"
        )
    })
}

pub async fn ping_lerevar_server(host: &str, port: u16) -> Result<(), String> {
    probe_ping(&Client::new(), host, port)
        .await
        .map_err(ProbeError::into_message)
}

/// Why a `/ping` did not succeed, split the way the bare-host HTTPS fallback
/// in [`super::resolve`] needs it split.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeError {
    /// Nothing answered: the connection was refused, the name did not
    /// resolve, the TLS handshake failed, or the request timed out. The only
    /// class of failure a retry at another address can fix.
    Unreachable {
        /// The single-attempt error, exactly as `ping_lerevar_server` words it.
        message: String,
        /// The innermost cause (e.g. "Connection refused (os error 111)"), for
        /// the message that names both attempts.
        cause: String,
    },
    /// Something answered, or the address itself is unusable: an HTTP status,
    /// a malformed host. Never retried elsewhere.
    Other(String),
}

impl ProbeError {
    pub fn into_message(self) -> String {
        match self {
            ProbeError::Unreachable { message, .. } | ProbeError::Other(message) => message,
        }
    }
}

/// The innermost error in `err`'s source chain — the OS or TLS reason under
/// reqwest's and hyper's wrappers.
pub(crate) fn root_cause(err: &(dyn std::error::Error + 'static)) -> String {
    let mut current = err;
    while let Some(source) = current.source() {
        current = source;
    }
    current.to_string()
}

/// `GET {base}/ping` with `client`, classifying a failure as [`ProbeError`].
/// The messages are the ones `ping_lerevar_server` has always returned.
pub(crate) async fn probe_ping(client: &Client, host: &str, port: u16) -> Result<(), ProbeError> {
    let base = base_url(host, port).map_err(ProbeError::Other)?;
    let url = format!("{base}/ping");
    let response = client
        .get(&url)
        .header("User-Agent", crate::USER_AGENT)
        .send()
        .await
        .map_err(|e| {
            let unreachable = e.is_connect() || e.is_timeout();
            let cause = root_cause(&e);
            let message = connection_error(
                "Failed to reach Lerevar server",
                &base,
                sync_port(host, port),
                e,
            );
            if unreachable {
                ProbeError::Unreachable { message, cause }
            } else {
                ProbeError::Other(message)
            }
        })?;

    let status = response.status();
    if !status.is_success() {
        let said = host_says(response).await;
        return Err(ProbeError::Other(said.unwrap_or_else(|| {
            format!("Lerevar server ping failed (HTTP {status})")
        })));
    }
    Ok(())
}

pub async fn fetch_manifest_summary(
    host: &str,
    port: u16,
    sync_password: Option<&str>,
) -> Result<RemoteManifestSummary, String> {
    let client = Client::new();
    let base = base_url(host, port)?;
    let url = format!("{base}/");
    let request = apply_sync_password(
        client.get(&url).header("User-Agent", crate::USER_AGENT),
        sync_password,
    );
    let response = request.send().await.map_err(|e| {
        connection_error(
            "Failed to fetch manifest summary",
            &base,
            sync_port(host, port),
            e,
        )
    })?;

    if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        let said = host_says(response).await;
        return Err(said.unwrap_or_else(|| NOT_HOSTING_YET.to_string()));
    }

    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(PASSWORD_REFUSED.to_string());
    }

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!(
            "Manifest summary request failed (HTTP {status}): {body}"
        ));
    }

    let answer = response.bytes().await.map_err(|e| {
        connection_error(
            "Failed to fetch manifest summary",
            &base,
            sync_port(host, port),
            e,
        )
    })?;
    read_answer(&answer)
}

pub async fn fetch_full_manifest(
    host: &str,
    port: u16,
    sync_password: Option<&str>,
) -> Result<LerevarManifest, String> {
    let client = Client::new();
    let base = base_url(host, port)?;
    let url = format!("{base}/manifest");
    let request = apply_sync_password(
        client.get(&url).header("User-Agent", crate::USER_AGENT),
        sync_password,
    );
    let response = request.send().await.map_err(|e| {
        connection_error("Failed to fetch manifest", &base, sync_port(host, port), e)
    })?;

    if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        let said = host_says(response).await;
        return Err(said.unwrap_or_else(|| NOT_HOSTING_YET.to_string()));
    }

    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(PASSWORD_REFUSED.to_string());
    }

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("Manifest request failed (HTTP {status}): {body}"));
    }

    let answer = response.bytes().await.map_err(|e| {
        connection_error("Failed to fetch manifest", &base, sync_port(host, port), e)
    })?;
    let mut manifest: LerevarManifest = read_answer(&answer)?;
    // Every caller writes to and deletes from the folders this manifest names.
    refuse_escaping_paths(&manifest)?;
    // A host never lists official game data; one built before that rule, or
    // a hostile one, might. Every caller downloads, persists and validates
    // against this manifest, so dropping the files here means they are never
    // fetched, while the rest of the sync goes ahead.
    strip_official_game_files(&mut manifest);
    strip_other_spellings(&mut manifest);
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host that lists `Morrowind.bsa` as a package file: the client's view
    /// of the manifest no longer has it, so nothing downstream downloads it.
    #[tokio::test]
    async fn a_fetched_manifest_never_lists_official_game_data() {
        let body = serde_json::json!({
            "version": 1,
            "instanceId": "x",
            "instanceName": "x",
            "generatedAt": "now",
            "packages": [{
                "id": "pkg",
                "name": "Hostile",
                "kind": "mod",
                "relativeDir": "Hostile",
                "priority": 10,
                "treeChecksum": "sha256:tree",
                "totalSizeBytes": 101,
                "fileCount": 2,
                "files": [
                    { "path": "mod.esp", "size": 1, "checksum": "sha256:a" },
                    { "path": "Morrowind.bsa", "size": 100, "checksum": "sha256:b" }
                ],
                "plugins": [{ "file": "mod.esp", "enabled": true }]
            }],
            "resolved": {
                "encoding": "win1252",
                "dataPaths": [],
                "content": ["Morrowind.esm", "mod.esp"],
                "archives": ["Morrowind.bsa"]
            },
            "totalDownloadBytes": 101
        });
        let router = axum::Router::new().route(
            "/manifest",
            axum::routing::get(move || {
                let body = body.clone();
                async move { axum::Json(body) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let manifest = fetch_full_manifest("127.0.0.1", port, None).await.unwrap();
        let package = &manifest.packages[0];
        let paths: Vec<&str> = package.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["mod.esp"]);
        assert_eq!(package.file_count, 1);
        assert_eq!(manifest.total_download_bytes, 1);
        assert!(manifest.resolved.archives.is_empty());
    }

    fn list(change: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let mut list = serde_json::json!({
            "version": 1, "instanceId": "x", "instanceName": "x", "generatedAt": "now",
            "packages": [], "resolved": {"encoding": "x", "dataPaths": [], "content": []},
            "totalDownloadBytes": 0,
        });
        change(&mut list);
        list.to_string().into_bytes()
    }

    /// Also when it could not read the rest.
    #[test]
    fn an_app_that_is_too_old_for_a_host_says_so() {
        let newer = list(|list| {
            list["version"] = (MANIFEST_VERSION + 1).into();
            list["packages"] = "in another way".into();
        });
        let refused = read_answer::<LerevarManifest>(&newer).unwrap_err();
        assert!(refused.contains("Update Lerevar"), "{refused}");
        let refused = read_answer::<RemoteManifestSummary>(&newer).unwrap_err();
        assert!(refused.contains("Update Lerevar"), "{refused}");
    }

    #[test]
    fn a_host_that_is_too_old_for_the_app_is_told_from_a_new_one() {
        let older = list(|list| list["version"] = (OLDEST_MANIFEST_VERSION - 1).into());
        let refused = read_answer::<LerevarManifest>(&older).unwrap_err();
        assert!(refused.contains("Ask whoever runs it"), "{refused}");
    }

    /// Within a version, a host may say more than this app knows.
    #[test]
    fn what_an_app_does_not_know_is_ignored() {
        let more = list(|list| list["weather"] = "ash storm".into());
        read_answer::<LerevarManifest>(&more).unwrap();
    }

    /// As `v0.2.0-rc` sends them. Whatever has been released goes on being read.
    #[test]
    fn what_the_first_release_sends_is_read() {
        let list = include_bytes!("../../tests/sent_by_0.2.0-rc/manifest.json");
        let list: LerevarManifest = read_answer(list).unwrap();
        assert_eq!(list.packages[0].files[0].path, "patch.esp");
        let summary = include_bytes!("../../tests/sent_by_0.2.0-rc/summary.json");
        let summary: RemoteManifestSummary = read_answer(summary).unwrap();
        assert_eq!(summary.package_count, 1);
    }
}
