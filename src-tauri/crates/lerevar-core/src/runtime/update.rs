//! Replacing an instance's TES3MP with another one.
//!
//! The old install stays where it is until the new one has been downloaded,
//! extracted and inspected: a failed replacement leaves a playable instance
//! behind, not an empty `tes3mp/` directory.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use log::{info, warn};

use crate::github_getters::fetch_github_releases;
use crate::reporter::EventSink;

use super::acquire::acquire;
use super::source::{RuntimeSource, TargetPlatform};
use super::trust::TrustedRuntimeRepos;

/// The release with the tag a host requires, as a source to install from.
///
/// The version comes from the host; the repository does not (see
/// `runtime::trust`). So the tag is looked up in the repository the *instance*
/// was installed from, and not at all if the player no longer trusts that
/// repository. Only a `githubRelease` names one.
pub async fn find_required_release(
    installed: Option<&RuntimeSource>,
    required_tag: &str,
    trusted: &TrustedRuntimeRepos,
) -> Result<RuntimeSource, String> {
    let Some(installed @ RuntimeSource::GithubRelease { repo, .. }) = installed else {
        return Err(
            "This server's TES3MP did not come from a repository, so Lerevar cannot look up \
             another version for it. Choose one on the server's page in Lerevar."
                .to_string(),
        );
    };
    trusted.require_trusted_source(installed)?;

    let releases = fetch_github_releases(repo, "Tes3MP").await?;
    let release = releases
        .iter()
        .find(|release| release.tag_name == required_tag)
        .ok_or_else(|| {
            format!(
                "{repo} publishes no release tagged {required_tag}. Ask the server's operator \
                 which build to install."
            )
        })?;

    Ok(RuntimeSource::GithubRelease {
        repo: repo.clone(),
        release_id: release.id.to_string(),
        tag: release.tag_name.clone(),
        // Not carried over: a file name pinned for the old release names
        // nothing in the new one. The platform rules pick again.
        asset_name: String::new(),
    })
}

/// A complete TES3MP beside the one it is to replace. It is removed again when
/// it is dropped without replacing it.
#[derive(Debug)]
pub struct StagedRuntime(PathBuf);

/// Installs `source` beside `tes3mp_dir`, which is not touched.
pub async fn stage_runtime(
    tes3mp_dir: &Path,
    source: &RuntimeSource,
    trusted: &TrustedRuntimeRepos,
    platform: TargetPlatform,
    sink: Arc<dyn EventSink>,
    operation_id: Option<String>,
) -> Result<StagedRuntime, String> {
    let staged = StagedRuntime(beside(tes3mp_dir, "updating")?);
    acquire(source, &staged.0, platform, sink, operation_id, trusted)
        .await
        .and_then(|info| info.require_complete())
        .map_err(|err| {
            format!("{err} The runtime already installed for this instance was left in place.")
        })?;
    Ok(staged)
}

impl StagedRuntime {
    /// Puts this one in the place of `tes3mp_dir`.
    pub fn replace(self, tes3mp_dir: &Path) -> Result<(), String> {
        let retired = beside(tes3mp_dir, "previous")?;
        if tes3mp_dir.exists() {
            std::fs::rename(tes3mp_dir, &retired).map_err(|e| {
                format!(
                    "Failed to set the old runtime aside ({}): {e}",
                    tes3mp_dir.display()
                )
            })?;
        }
        if let Err(e) = std::fs::rename(&self.0, tes3mp_dir) {
            // Put the old one back: a half-swapped instance is worse than one
            // that never changed.
            let old = match std::fs::rename(&retired, tes3mp_dir) {
                Err(_) if retired.exists() => format!(" The old one is in {}.", retired.display()),
                _ => String::new(),
            };
            return Err(format!(
                "Failed to install the new runtime at {}: {e}.{old}",
                tes3mp_dir.display()
            ));
        }
        remove_dir(&retired);
        info!("Replaced the TES3MP runtime at {}", tes3mp_dir.display());
        Ok(())
    }
}

impl Drop for StagedRuntime {
    fn drop(&mut self) {
        remove_dir(&self.0);
    }
}

fn beside(tes3mp_dir: &Path, what: &str) -> Result<PathBuf, String> {
    let parent = tes3mp_dir
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", tes3mp_dir.display()))?;
    Ok(parent.join(format!("tes3mp.{what}-{}", uuid::Uuid::new_v4())))
}

fn remove_dir(path: &Path) {
    if path.exists() {
        if let Err(err) = std::fs::remove_dir_all(path) {
            warn!("Failed to remove {}: {err}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reporter::CollectingEventSink;

    /// A local runtime has no repository to look a tag up in; the refusal has
    /// to say that rather than failing later against an empty repo string.
    #[tokio::test]
    async fn a_tag_is_not_looked_up_for_a_local_runtime() {
        let local = RuntimeSource::LocalDirectory {
            path: "/opt/tes3mp".to_string(),
        };
        let trusted = TrustedRuntimeRepos::builtin_only();
        let error = find_required_release(Some(&local), "0.8.1", &trusted)
            .await
            .expect_err("there is no release list to search");
        assert!(error.contains("did not come from a repository"), "{error}");
    }

    /// The trust check comes before the network call: an untrusted repository
    /// is refused without Lerevar ever contacting it.
    #[tokio::test]
    async fn an_untrusted_repository_is_refused_before_any_request() {
        let untrusted = RuntimeSource::GithubRelease {
            repo: "attacker/tes3mp".to_string(),
            release_id: "1".to_string(),
            tag: "0.8.0".to_string(),
            asset_name: String::new(),
        };
        let trusted = TrustedRuntimeRepos::builtin_only();
        let refusal = "not one of your trusted runtime sources";

        let error = find_required_release(Some(&untrusted), "0.8.1", &trusted)
            .await
            .expect_err("an untrusted repository is never asked");
        assert!(error.contains(refusal), "{error}");

        let dir = std::env::temp_dir().join("lerevar-update-untrusted");
        let error = stage_runtime(
            &dir.join("tes3mp"),
            &untrusted,
            &trusted,
            TargetPlatform::Linux,
            Arc::new(CollectingEventSink::default()),
            None,
        )
        .await
        .expect_err("an untrusted repository is never fetched from");
        assert!(error.contains(refusal), "{error}");
        assert!(!dir.exists(), "nothing may be written for a refused source");
    }
}
