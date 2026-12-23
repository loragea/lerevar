//! The version lock: a player needs the TES3MP build their host runs. The
//! server names the *tag* and the *hash* of that build, the client decides
//! which repository a build may come from.
//!
//! Two pure decisions live here, both taken in core so the desktop app, the
//! CLI and the tests reach the same answer:
//!
//! - [`resolve_runtime_hint`] — what a host's advertised runtime does to the
//!   runtime picker before an instance exists. A hint naming a repository the
//!   player trusts preselects that repository and tag; one naming anything
//!   else preselects nothing but the official repository, and is reported.
//! - [`runtime_mismatch`] — whether the runtime an instance already has still
//!   satisfies what its host asks for, computed at every sync. The hashes
//!   decide where both are known, and the tags where one is not.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::build_hash::BuildHash;
use super::download_page::DownloadPage;
use super::source::{RuntimeHint, RuntimeSource, TargetPlatform, DEFAULT_TES3MP_REPO};
use super::trust::TrustedRuntimeRepos;

/// What a host's runtime suggestion means for this client's picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "camelCase")]
#[ts(export)]
pub enum RuntimeHintResolution {
    /// The host advertises nothing (or advertises something that cannot be a
    /// hint at all). The picker keeps whatever it had.
    NoHint,
    /// The host names a repository this client trusts: the picker takes both
    /// the repository and the tag, exactly as it did before the trust list
    /// existed.
    #[serde(rename_all = "camelCase")]
    Trusted {
        repo: String,
        tag: String,
        release_id: String,
        /// The asset file name the host named for *this* platform, empty
        /// when it named none — in which case the naming rules in
        /// `runtime::select_tes3mp_asset` pick the asset, as they always did.
        asset_name: String,
    },
    /// The host names a repository this client does not trust. Nothing is
    /// preselected from it: the picker falls back to the official repository
    /// with no release chosen, and `message` says why.
    #[serde(rename_all = "camelCase")]
    Untrusted {
        /// What the host named, for the message and nothing else.
        repo: String,
        tag: String,
        /// What the picker is set to instead.
        fallback_repo: String,
        message: String,
    },
}

/// Decides what a host's `runtime_hint` may do to this client's picker.
///
/// The ruling this implements: a server that could name the repository could
/// name one whose "TES3MP" is an executable of its choosing. So the tag is the
/// server's to set and the repository is not — a hinted repository is honoured
/// only when the player already trusts it, and is otherwise reported without
/// being preselected, downloaded, or stored.
///
/// `platform` is the platform the runtime is being installed for, which is
/// what decides which of the hint's per-platform asset names (if any) the
/// resolved source carries. The hint's own single `asset_name` is ignored, as
/// it always has been: one file name cannot be right on every platform.
pub fn resolve_runtime_hint(
    hint: Option<&RuntimeHint>,
    trusted: &TrustedRuntimeRepos,
    platform: TargetPlatform,
) -> RuntimeHintResolution {
    let Some(hint) = hint else {
        return RuntimeHintResolution::NoHint;
    };
    let RuntimeSource::GithubRelease {
        repo,
        release_id,
        tag,
        ..
    } = &hint.source
    else {
        return RuntimeHintResolution::NoHint;
    };

    // An empty repo in a hint means "the official one" (`normalize_runtime_hint`
    // defaults it on the host side; a hand-written config may still send it).
    let repo = if repo.trim().is_empty() {
        DEFAULT_TES3MP_REPO.to_string()
    } else {
        repo.clone()
    };

    if trusted.is_trusted(&repo) {
        RuntimeHintResolution::Trusted {
            repo,
            tag: tag.clone(),
            release_id: release_id.clone(),
            asset_name: hint
                .platform_assets
                .get(platform)
                .unwrap_or_default()
                .to_string(),
        }
    } else {
        RuntimeHintResolution::Untrusted {
            message: untrusted_hint_message(&repo, tag),
            repo,
            tag: tag.clone(),
            fallback_repo: DEFAULT_TES3MP_REPO.to_string(),
        }
    }
}

/// What a player is told when a server suggests a runtime from a repository
/// they have not trusted.
pub fn untrusted_hint_message(repo: &str, tag: &str) -> String {
    let version = if tag.trim().is_empty() {
        "an unnamed version".to_string()
    } else {
        format!("TES3MP {tag}")
    };
    format!(
        "This server suggests {version} from {repo}, which is not one of your \
         trusted sources. Lerevar will not download from it unless you add it \
         under Settings."
    )
}

/// A host needing another TES3MP than the one this instance has installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RuntimeMismatch {
    pub instance_id: String,
    /// The tag the host asks for. Empty when it names none and only the
    /// builds' hashes differ.
    pub required_tag: String,
    /// The tag of the runtime this instance has. Empty when the instance's
    /// runtime is not a GitHub release, or was installed by a build that did
    /// not record the tag.
    pub installed_tag: String,
    /// The repository an update would be fetched from: the instance's own,
    /// which the player chose. Never the hinted one on the strength of the
    /// hint alone. Empty when the instance's runtime came from no repository.
    pub repo: String,
    /// Whether this blocks launching. False when there is nothing to compare —
    /// one side's build hash is unknown, and the runtime came from a folder or
    /// an archive or has no recorded source — in which case the mismatch is
    /// reported and nothing else.
    pub enforced: bool,
    /// Whether installing `required_tag` from `repo` is worth offering. False
    /// when this instance already has that tag, and when no tag or no
    /// repository is known: the player then needs the host's page or its owner's answer.
    pub offers_update: bool,
    /// The repository the host named, which may not be `repo`. Empty when it
    /// named none.
    pub hint_repo: String,
    /// Whether the player trusts `hint_repo`.
    pub hint_repo_trusted: bool,
    /// The page the host points to for its TES3MP, for the player to
    /// open if they choose. Lerevar has not checked what is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<String>")]
    pub download_page: Option<DownloadPage>,
    /// The whole thing in words, the page's address included, so the app, the
    /// CLI and the daemon say the same. Some places show nothing else.
    pub message: String,
}

/// The builds on the two sides, each as far as it is known.
#[derive(Debug, Clone, Default)]
pub struct Builds {
    pub host: Option<BuildHash>,
    pub installed: Option<BuildHash>,
    /// Where the host says its own can be downloaded.
    pub download_page: Option<DownloadPage>,
}

/// Compares the runtime an instance has against the one its host requires.
///
/// The build hashes decide when both are known, since TES3MP itself admits by
/// them: equal ones match under any tag, and different ones are certain to be
/// refused. When either is unknown the tags are compared.
///
/// `None` means "nothing to say".
pub fn runtime_mismatch(
    instance_id: &str,
    hint: Option<&RuntimeSource>,
    installed: Option<&RuntimeSource>,
    builds: &Builds,
    trusted: &TrustedRuntimeRepos,
) -> Option<RuntimeMismatch> {
    let by_tag = tag_mismatch(instance_id, hint, installed, trusted);
    let mut mismatch = match (&builds.host, &builds.installed) {
        (Some(host), Some(have)) if host == have => return None,
        (Some(host), Some(have)) => match by_tag {
            Some(mismatch) if mismatch.offers_update => mismatch,
            _ => {
                let mut mismatch =
                    build_mismatch(instance_id, hint, installed, host, have, trusted);
                if builds.download_page.is_none() {
                    mismatch.message.push_str(
                        " Ask the server's owner which build it is and where to get it, then choose \
                         that build under \"TES3MP\" on this server's page in Lerevar.",
                    );
                }
                mismatch
            }
        },
        _ => by_tag?,
    };
    if let Some(page) = &builds.download_page {
        mismatch.message.push_str(&format!(
            " This server links to a page to download its TES3MP from. Once you have \
             the file, choose it under \"TES3MP\" on this server's page in Lerevar, as the \
             \"Archive file\". Lerevar has not checked the page: {page}"
        ));
        mismatch.download_page = Some(page.clone());
    }
    Some(mismatch)
}

/// Two builds that differ, with no update to offer for it.
fn build_mismatch(
    instance_id: &str,
    hint: Option<&RuntimeSource>,
    installed: Option<&RuntimeSource>,
    host: &BuildHash,
    have: &BuildHash,
    trusted: &TrustedRuntimeRepos,
) -> RuntimeMismatch {
    let (hint_repo, required_tag) = match hint {
        Some(RuntimeSource::GithubRelease { repo, tag, .. }) if !repo.trim().is_empty() => {
            (repo.clone(), tag.trim().to_string())
        }
        Some(RuntimeSource::GithubRelease { tag, .. }) => {
            (DEFAULT_TES3MP_REPO.to_string(), tag.trim().to_string())
        }
        _ => (String::new(), String::new()),
    };
    let (repo, installed_tag) = match installed {
        Some(RuntimeSource::GithubRelease { repo, tag, .. }) => (repo.clone(), tag.clone()),
        _ => (String::new(), String::new()),
    };

    let tags = if required_tag.is_empty() {
        String::new()
    } else if required_tag == installed_tag {
        format!(" Both are called {required_tag}.")
    } else {
        format!(" It asks for TES3MP {required_tag}.")
    };
    let (host, have) = short_hashes(host, have);
    let message = format!(
        "This server runs a different build of TES3MP ({host}) from yours ({have}) and would \
         turn you away.{tags}"
    );

    RuntimeMismatch {
        instance_id: instance_id.to_string(),
        required_tag,
        installed_tag,
        repo,
        enforced: true,
        offers_update: false,
        hint_repo_trusted: trusted.is_trusted(&hint_repo),
        hint_repo,
        download_page: None,
        message,
    }
}

/// Ten digits tell two builds apart and can be read out to someone. Where they
/// do not, one hash is the other shortened, and both are shown in full.
fn short_hashes<'a>(a: &'a BuildHash, b: &'a BuildHash) -> (&'a str, &'a str) {
    let short = |hash: &'a BuildHash| hash.as_str().get(..10).unwrap_or(hash.as_str());
    if short(a) == short(b) {
        (a.as_str(), b.as_str())
    } else {
        (short(a), short(b))
    }
}

/// The comparison by tag alone. `None` when the host advertises no runtime,
/// advertises one with no tag, or the installed runtime already carries that
/// tag.
///
/// A host may only pin the *version*. Where that version comes from is the
/// instance's own repository — so a mismatch reported against an untrusted
/// hint still points the update at the repository the player chose, and says
/// that the suggestion itself was not trusted.
fn tag_mismatch(
    instance_id: &str,
    hint: Option<&RuntimeSource>,
    installed: Option<&RuntimeSource>,
    trusted: &TrustedRuntimeRepos,
) -> Option<RuntimeMismatch> {
    let Some(RuntimeSource::GithubRelease {
        repo: hint_repo,
        tag: required_tag,
        ..
    }) = hint
    else {
        return None;
    };
    if required_tag.trim().is_empty() {
        return None;
    }

    let hint_repo = if hint_repo.trim().is_empty() {
        DEFAULT_TES3MP_REPO.to_string()
    } else {
        hint_repo.clone()
    };
    let hint_repo_trusted = trusted.is_trusted(&hint_repo);

    let (repo, installed_tag, enforced, reason) = match installed {
        Some(RuntimeSource::GithubRelease { repo, tag, .. }) => {
            if tag == required_tag {
                return None;
            }
            let have = if tag.trim().is_empty() {
                "a version this instance never recorded".to_string()
            } else {
                tag.clone()
            };
            (
                repo.clone(),
                tag.clone(),
                true,
                format!("This server now requires TES3MP {required_tag}; you have {have}."),
            )
        }
        Some(RuntimeSource::LocalDirectory { .. }) => (
            String::new(),
            String::new(),
            false,
            format!(
                "This server requires TES3MP {required_tag}. This instance runs a build you \
                 installed from a folder of your own, so Lerevar cannot check its version."
            ),
        ),
        Some(RuntimeSource::Archive { .. }) => (
            String::new(),
            String::new(),
            false,
            format!(
                "This server requires TES3MP {required_tag}. This instance runs a build you \
                 installed from an archive of your own, so Lerevar cannot check its version."
            ),
        ),
        None => (
            String::new(),
            String::new(),
            false,
            format!(
                "This server requires TES3MP {required_tag}. This instance records no runtime \
                 source, so Lerevar cannot check its version."
            ),
        ),
    };

    let mut message = reason;
    if !hint_repo_trusted {
        message.push(' ');
        message.push_str(&format!(
            "The server suggests {hint_repo}, which is not one of your trusted sources"
        ));
        message.push_str(&if enforced {
            format!("; Lerevar looks for {required_tag} in {repo} instead.")
        } else {
            ".".to_string()
        });
    }

    Some(RuntimeMismatch {
        instance_id: instance_id.to_string(),
        required_tag: required_tag.clone(),
        installed_tag,
        repo,
        enforced,
        offers_update: enforced,
        hint_repo,
        hint_repo_trusted,
        download_page: None,
        message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::LerevarConfig;
    use crate::runtime::trust::add_trusted_repo;
    use crate::runtime::PlatformAssets;

    fn github(repo: &str, tag: &str) -> RuntimeSource {
        RuntimeSource::GithubRelease {
            repo: repo.to_string(),
            release_id: "4242".to_string(),
            tag: tag.to_string(),
            asset_name: String::new(),
        }
    }

    fn hint(repo: &str, tag: &str) -> RuntimeHint {
        RuntimeHint::from_source(github(repo, tag))
    }

    fn trusting(repo: &str) -> TrustedRuntimeRepos {
        let mut config = LerevarConfig::default();
        add_trusted_repo(&mut config, repo).expect("a repository");
        TrustedRuntimeRepos::from_config(&config)
    }

    #[test]
    fn no_hint_resolves_to_nothing() {
        assert_eq!(
            resolve_runtime_hint(
                None,
                &TrustedRuntimeRepos::builtin_only(),
                TargetPlatform::Linux
            ),
            RuntimeHintResolution::NoHint
        );
    }

    /// Only a GitHub release can be a hint; anything else is treated as no
    /// suggestion at all rather than as an instruction to read a path.
    #[test]
    fn a_local_hint_resolves_to_nothing() {
        let local = RuntimeHint::from_source(RuntimeSource::LocalDirectory {
            path: "/srv/tes3mp".to_string(),
        });
        assert_eq!(
            resolve_runtime_hint(
                Some(&local),
                &TrustedRuntimeRepos::builtin_only(),
                TargetPlatform::Linux
            ),
            RuntimeHintResolution::NoHint
        );
    }

    #[test]
    fn a_trusted_hint_preselects_the_repository_and_the_tag() {
        let hint = hint(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1");
        assert_eq!(
            resolve_runtime_hint(
                Some(&hint),
                &TrustedRuntimeRepos::builtin_only(),
                TargetPlatform::Linux
            ),
            RuntimeHintResolution::Trusted {
                repo: DEFAULT_TES3MP_REPO.to_string(),
                tag: "tes3mp-0.8.1".to_string(),
                release_id: "4242".to_string(),
                asset_name: String::new(),
            }
        );
    }

    /// The trust list, not the app's defaults, is what widens this: a fork the
    /// player added is honoured exactly like the official repository.
    #[test]
    fn a_player_added_repository_makes_its_hint_trusted() {
        let hint = hint("Victor/MundusPatensMP", "0.9.0");
        assert_eq!(
            resolve_runtime_hint(
                Some(&hint),
                &trusting("victor/munduspatensmp"),
                TargetPlatform::Linux
            ),
            RuntimeHintResolution::Trusted {
                repo: "Victor/MundusPatensMP".to_string(),
                tag: "0.9.0".to_string(),
                release_id: "4242".to_string(),
                asset_name: String::new(),
            }
        );
    }

    /// The per-platform map is what a fork's own asset names travel in: each
    /// platform gets the name meant for it, and a platform the host did not
    /// name falls back to the naming rules (an empty `asset_name`).
    #[test]
    fn a_trusted_hint_carries_this_platforms_asset_name() {
        let mut hinted = hint("Victor/MundusPatensMP", "0.9.0");
        hinted.platform_assets = PlatformAssets {
            windows: Some("MundusPatensMP-win64.zip".to_string()),
            linux: Some("MundusPatensMP-linux-x86_64.tar.gz".to_string()),
            macos: None,
        };
        let trusted = trusting("victor/munduspatensmp");

        for (platform, expected) in [
            (TargetPlatform::Windows, "MundusPatensMP-win64.zip"),
            (TargetPlatform::Linux, "MundusPatensMP-linux-x86_64.tar.gz"),
            (TargetPlatform::MacOs, ""),
        ] {
            let resolution = resolve_runtime_hint(Some(&hinted), &trusted, platform);
            let RuntimeHintResolution::Trusted { asset_name, .. } = resolution else {
                panic!("a trusted repository resolves trusted: {resolution:?}");
            };
            assert_eq!(asset_name, expected, "wrong asset for {platform:?}");
        }
    }

    /// The map is the host's *suggestion*, so it cannot smuggle a download
    /// past the trust list: an untrusted hint still preselects nothing.
    #[test]
    fn an_untrusted_hints_platform_assets_are_not_used() {
        let mut hinted = hint("attacker/tes3mp", "0.8.1");
        hinted.platform_assets = PlatformAssets {
            linux: Some("payload.tar.gz".to_string()),
            ..PlatformAssets::default()
        };

        let resolution = resolve_runtime_hint(
            Some(&hinted),
            &TrustedRuntimeRepos::builtin_only(),
            TargetPlatform::Linux,
        );
        assert!(
            matches!(resolution, RuntimeHintResolution::Untrusted { .. }),
            "unexpected resolution: {resolution:?}"
        );
    }

    #[test]
    fn an_untrusted_hint_preselects_the_official_repo_and_no_tag() {
        let hinted = hint("attacker/tes3mp", "0.8.1");
        let resolution = resolve_runtime_hint(
            Some(&hinted),
            &TrustedRuntimeRepos::builtin_only(),
            TargetPlatform::Linux,
        );
        let RuntimeHintResolution::Untrusted {
            repo,
            tag,
            fallback_repo,
            message,
        } = resolution
        else {
            panic!("an untrusted repository must not be preselected: {resolution:?}");
        };
        assert_eq!(repo, "attacker/tes3mp");
        assert_eq!(tag, "0.8.1");
        assert_eq!(fallback_repo, DEFAULT_TES3MP_REPO);
        assert_eq!(
            message,
            "This server suggests TES3MP 0.8.1 from attacker/tes3mp, which is not one of \
             your trusted sources. Lerevar will not download from it unless you add it \
             under Settings."
        );
    }

    #[test]
    fn an_empty_hint_repo_means_the_official_one() {
        let hinted = hint("", "0.8.1");
        assert!(matches!(
            resolve_runtime_hint(
                Some(&hinted),
                &TrustedRuntimeRepos::builtin_only(),
                TargetPlatform::Linux
            ),
            RuntimeHintResolution::Trusted { ref repo, .. } if repo == DEFAULT_TES3MP_REPO
        ));
    }

    #[test]
    fn the_same_tag_is_not_a_mismatch() {
        assert_eq!(
            runtime_mismatch(
                "i1",
                Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1")),
                Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1")),
                &Builds::default(),
                &TrustedRuntimeRepos::builtin_only(),
            ),
            None
        );
    }

    #[test]
    fn no_hint_is_not_a_mismatch() {
        assert_eq!(
            runtime_mismatch(
                "i1",
                None,
                Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.0")),
                &Builds::default(),
                &TrustedRuntimeRepos::builtin_only(),
            ),
            None
        );
    }

    /// A host that advertises a repository but no tag pins nothing: there is
    /// no version to compare against.
    #[test]
    fn a_hint_without_a_tag_is_not_a_mismatch() {
        assert_eq!(
            runtime_mismatch(
                "i1",
                Some(&github(DEFAULT_TES3MP_REPO, "")),
                Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.0")),
                &Builds::default(),
                &TrustedRuntimeRepos::builtin_only(),
            ),
            None
        );
    }

    #[test]
    fn a_different_tag_is_an_enforced_mismatch_against_the_instances_own_repo() {
        let mismatch = runtime_mismatch(
            "i1",
            Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1")),
            Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.0")),
            &Builds::default(),
            &TrustedRuntimeRepos::builtin_only(),
        )
        .expect("0.8.0 does not satisfy 0.8.1");

        assert_eq!(mismatch.instance_id, "i1");
        assert_eq!(mismatch.required_tag, "tes3mp-0.8.1");
        assert_eq!(mismatch.installed_tag, "tes3mp-0.8.0");
        assert_eq!(mismatch.repo, DEFAULT_TES3MP_REPO);
        assert!(mismatch.enforced);
        assert!(mismatch.hint_repo_trusted);
        assert_eq!(
            mismatch.message,
            "This server now requires TES3MP tes3mp-0.8.1; you have tes3mp-0.8.0."
        );
    }

    /// The update never follows the server's repository on the server's word:
    /// an untrusted hint still pins the version, and the client looks for it
    /// where the player's own instance came from.
    #[test]
    fn an_untrusted_hint_still_pins_the_tag_but_not_the_repository() {
        let mismatch = runtime_mismatch(
            "i1",
            Some(&github("attacker/tes3mp", "0.9.9")),
            Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1")),
            &Builds::default(),
            &TrustedRuntimeRepos::builtin_only(),
        )
        .expect("a different tag is a mismatch whoever suggested it");

        assert_eq!(mismatch.repo, DEFAULT_TES3MP_REPO);
        assert_eq!(mismatch.hint_repo, "attacker/tes3mp");
        assert!(!mismatch.hint_repo_trusted);
        assert!(mismatch.enforced);
        assert!(
            mismatch.message.contains("not one of your trusted sources"),
            "{}",
            mismatch.message
        );
    }

    #[test]
    fn a_local_runtime_is_reported_but_not_enforced() {
        for installed in [
            RuntimeSource::LocalDirectory {
                path: "/opt/tes3mp".to_string(),
            },
            RuntimeSource::Archive {
                path: "/opt/tes3mp.tar.gz".to_string(),
            },
        ] {
            let mismatch = runtime_mismatch(
                "i1",
                Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1")),
                Some(&installed),
                &Builds::default(),
                &TrustedRuntimeRepos::builtin_only(),
            )
            .expect("the requirement is still worth reporting");
            assert!(!mismatch.enforced, "{installed:?} must not block a launch");
            assert!(mismatch.installed_tag.is_empty());
            assert!(
                mismatch.message.contains("cannot check its version"),
                "{}",
                mismatch.message
            );
        }
    }

    /// Nothing is fetched for such a runtime, so the player is not told that
    /// something will be, least of all from the repository just called untrusted.
    #[test]
    fn a_local_runtime_is_not_said_to_update_from_an_untrusted_repository() {
        let mismatch = runtime_mismatch(
            "i1",
            Some(&github("attacker/tes3mp", "0.9.9")),
            Some(&RuntimeSource::LocalDirectory {
                path: "/opt/tes3mp".to_string(),
            }),
            &Builds::default(),
            &TrustedRuntimeRepos::builtin_only(),
        )
        .expect("the requirement is still worth reporting");
        assert_eq!(mismatch.repo, "");
        assert!(
            mismatch.message.ends_with(
                "The server suggests attacker/tes3mp, which is not one of your trusted sources."
            ),
            "{}",
            mismatch.message
        );
    }

    #[test]
    fn an_instance_with_no_recorded_runtime_is_reported_but_not_enforced() {
        let mismatch = runtime_mismatch(
            "i1",
            Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1")),
            None,
            &Builds::default(),
            &TrustedRuntimeRepos::builtin_only(),
        )
        .expect("worth reporting");
        assert!(!mismatch.enforced);
        assert!(mismatch.message.contains("records no runtime source"));
    }

    /// An instance installed before Lerevar recorded tags cannot be shown to
    /// satisfy the requirement, so it is treated as a mismatch — with a
    /// message that says the version is unknown rather than naming a wrong one.
    #[test]
    fn an_instance_with_an_unrecorded_tag_is_a_mismatch() {
        let mismatch = runtime_mismatch(
            "i1",
            Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1")),
            Some(&RuntimeSource::from_legacy_release_id("65767406")),
            &Builds::default(),
            &TrustedRuntimeRepos::builtin_only(),
        )
        .expect("an unknown version cannot be shown to match");
        assert!(mismatch.enforced);
        assert!(mismatch.installed_tag.is_empty());
        assert!(
            mismatch.message.contains("never recorded"),
            "{}",
            mismatch.message
        );
    }

    const OFFICIAL: &str = "68954091c54d0596037c4fb54d2812313b7582a1";
    const FORK: &str = "f5d26f9ddc8c091b113cfcd9142959c1c7c8a92d";

    fn builds(host: &str, installed: &str) -> Builds {
        Builds {
            host: BuildHash::parse(host),
            installed: BuildHash::parse(installed),
            download_page: None,
        }
    }

    fn every_kind_of_source() -> [Option<RuntimeSource>; 4] {
        [
            Some(github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1")),
            Some(RuntimeSource::LocalDirectory {
                path: "/opt/tes3mp".to_string(),
            }),
            Some(RuntimeSource::Archive {
                path: "/opt/tes3mp.tar.gz".to_string(),
            }),
            None,
        ]
    }

    #[test]
    fn the_same_build_matches_whatever_the_tags_and_the_source_say() {
        for installed in every_kind_of_source() {
            assert_eq!(
                runtime_mismatch(
                    "i1",
                    Some(&github("attacker/tes3mp", "another-name")),
                    installed.as_ref(),
                    &builds(OFFICIAL, OFFICIAL),
                    &TrustedRuntimeRepos::builtin_only(),
                ),
                None,
                "{installed:?}"
            );
        }
    }

    /// The same tag, no tag and no hint at all leave nothing to fetch, and
    /// neither does a runtime that came from the player's own disk.
    #[test]
    fn another_build_blocks_and_sends_the_player_to_the_owner() {
        for installed in every_kind_of_source() {
            for hint in [
                None,
                Some(github(DEFAULT_TES3MP_REPO, "")),
                Some(github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1")),
            ] {
                let mismatch = runtime_mismatch(
                    "i1",
                    hint.as_ref(),
                    installed.as_ref(),
                    &builds(FORK, OFFICIAL),
                    &TrustedRuntimeRepos::builtin_only(),
                )
                .expect("TES3MP refuses another build");
                assert!(mismatch.enforced, "{installed:?} {hint:?}");
                assert!(!mismatch.offers_update, "{installed:?} {hint:?}");
                for said in [
                    "different build of TES3MP (f5d26f9ddc) from yours (68954091c5)",
                    "Ask the server's owner",
                ] {
                    assert!(mismatch.message.contains(said), "{}", mismatch.message);
                }
            }
        }
    }

    /// Whatever the difference is, the player gets the host's page and what to
    /// do with it, and is not sent to ask for what the page already answers.
    #[test]
    fn every_mismatch_points_to_the_hosts_page() {
        let page = DownloadPage::parse("https://example.org/tes3mp").unwrap();
        let hint = github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1");
        let older = Some(github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.0"));
        for installed in every_kind_of_source().into_iter().chain([older]) {
            for builds in [Builds::default(), builds(FORK, OFFICIAL)] {
                let same_tag = installed.as_ref() == Some(&hint);
                if same_tag && builds.host.is_none() {
                    continue;
                }
                let mismatch = runtime_mismatch(
                    "i1",
                    Some(&hint),
                    installed.as_ref(),
                    &Builds {
                        download_page: Some(page.clone()),
                        ..builds
                    },
                    &TrustedRuntimeRepos::builtin_only(),
                )
                .expect("a mismatch");
                assert_eq!(mismatch.download_page.as_ref(), Some(&page));
                let message = &mismatch.message;
                assert!(
                    message.contains("choose it under \"TES3MP\" on this server's page"),
                    "{message}"
                );
                assert!(message.ends_with(page.as_str()), "{message}");
                assert!(!message.contains("Ask the server's owner"), "{message}");
            }
        }
    }

    #[test]
    fn another_build_under_another_tag_offers_the_update() {
        let mismatch = runtime_mismatch(
            "i1",
            Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1")),
            Some(&github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.0")),
            &builds(OFFICIAL, FORK),
            &TrustedRuntimeRepos::builtin_only(),
        )
        .expect("another tag and another build");
        assert!(mismatch.enforced);
        assert!(mismatch.offers_update);
        assert_eq!(mismatch.required_tag, "tes3mp-0.8.1");
    }

    /// One known build says nothing: the tags decide, as without hashes.
    #[test]
    fn one_unknown_build_leaves_the_tags_to_decide() {
        let trusted = TrustedRuntimeRepos::builtin_only();
        let hint = github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.1");
        for installed in every_kind_of_source()
            .into_iter()
            .chain([Some(github(DEFAULT_TES3MP_REPO, "tes3mp-0.8.0"))])
        {
            let compare = |builds: &Builds| {
                runtime_mismatch("i1", Some(&hint), installed.as_ref(), builds, &trusted)
            };
            let by_tag = compare(&Builds::default());
            assert_eq!(compare(&builds(OFFICIAL, "")), by_tag);
            assert_eq!(compare(&builds("", OFFICIAL)), by_tag);
        }
    }

    #[test]
    fn a_shortened_hash_is_shown_beside_the_full_one() {
        let mismatch = runtime_mismatch(
            "i1",
            None,
            None,
            &builds(&OFFICIAL[..10], OFFICIAL),
            &TrustedRuntimeRepos::builtin_only(),
        )
        .expect("TES3MP compares the whole text");
        assert!(
            mismatch.message.contains(&format!("({OFFICIAL})")),
            "{}",
            mismatch.message
        );
    }
}
