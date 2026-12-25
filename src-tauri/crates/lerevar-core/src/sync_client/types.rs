use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::instance_data::ManifestValidationResult;
use crate::runtime::{BuildHash, DownloadPage, RuntimeHint, RuntimeMismatch};

use super::game_files::GameFilesProblem;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SyncPhase {
    CheckingUpdates,
    VerifyingExisting,
    FetchingManifest,
    Downloading,
    ApplyingLoadOrder,
    Validating,
    WritingLaunchCfg,
    Complete,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SyncProgressEvent {
    pub instance_id: String,
    pub phase: SyncPhase,
    pub message: String,
    /// Byte counters, whose meaning follows the phase:
    ///
    /// - `VerifyingExisting`, `Downloading`, `ApplyingLoadOrder`, `Cancelled`
    ///   and the resuming `CheckingUpdates` event count every manifest byte on
    ///   disk (files that were already correct and the parts of unfinished ones
    ///   included) against the manifest total. That is what drives the download
    ///   bar and the resume percentage.
    /// - `Complete` counts what *this* sync transferred, as both numbers, so a sync that found everything already in place reports
    ///   `0`/`0` rather than the size of the modlist.
    /// - The remaining events carry no byte progress and report `0`/`1`.
    pub bytes_done: u64,
    pub bytes_total: u64,
    #[serde(default)]
    pub files_done: u64,
    #[serde(default)]
    pub files_total: u64,
    #[serde(default)]
    pub overall_percent: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstanceSyncStatus {
    pub has_manifest: bool,
    pub can_resume: bool,
    pub is_complete: bool,
    /// Of files that were checked, and of parts that the next sync goes on with.
    pub bytes_verified: u64,
    pub bytes_total: u64,
    pub files_verified: u32,
    pub files_total: u32,
    #[serde(default)]
    pub percent_complete: u8,
}

/// Everything a completed sync has to say.
///
/// The file check is the sync's own verdict; the runtime mismatch is the
/// host's TES3MP measured against what this instance has installed, which a
/// caller acts on separately — the app blocks the launch and offers the update
/// where there is one, the CLI exits non-zero for `--launch`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SyncOutcome {
    pub validation: ManifestValidationResult,
    /// `None` when the host says nothing about its TES3MP, or when the
    /// installed runtime matches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_mismatch: Option<RuntimeMismatch>,
    /// Why the sync stopped before it downloaded anything: this player's own
    /// Morrowind files are not what the host's list needs. `validation` is
    /// then invalid with no issues of its own, so a caller that does not know
    /// this field still never launches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_files_problem: Option<GameFilesProblem>,
}

impl SyncOutcome {
    /// Whether the files are in order *and* the runtime the host requires is
    /// the one installed — the condition for launching.
    pub fn ready_to_launch(&self) -> bool {
        self.validation.valid && !self.blocks_launch()
    }

    /// Whether the runtime mismatch is one that must be resolved before the
    /// client may start. One that is only a suspicion (a runtime the player
    /// installed from their own disk, whose build or whose host's build is not
    /// known) is reported, not enforced.
    pub fn blocks_launch(&self) -> bool {
        self.runtime_mismatch
            .as_ref()
            .is_some_and(|mismatch| mismatch.enforced)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RemoteManifestSummary {
    pub instance_id: String,
    pub instance_name: String,
    pub total_download_bytes: u64,
    pub package_count: u32,
    pub tes3mp_server_port: u16,
    pub password_required: bool,
    pub packages: Vec<RemotePackageSummary>,
    /// The TES3MP runtime the host suggests to players (always a
    /// `githubRelease`, see `InstanceConfig::runtime_hint`). `None` when the
    /// host advertises nothing — which is also what a host older than the
    /// field sends, since it simply omits it — and when what it sent is not a
    /// hint that `runtime::normalize_runtime_hint` accepts.
    #[serde(
        default,
        deserialize_with = "crate::runtime::source::deserialize_received",
        skip_serializing_if = "Option::is_none"
    )]
    pub runtime_hint: Option<RuntimeHint>,
    /// The commit hash of the TES3MP the host runs. `None` when the host's
    /// install does not say, when the host is older than the field, and when
    /// what it sent is not a commit hash.
    #[serde(
        default,
        deserialize_with = "crate::runtime::build_hash::deserialize_received",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(as = "Option<String>")]
    pub tes3mp_build: Option<BuildHash>,
    /// The page the host points players to for that TES3MP. `None`
    /// when they named none, when the host is older than the field, and when
    /// what it sent is not the address of a page.
    #[serde(
        default,
        deserialize_with = "crate::runtime::download_page::deserialize_received",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(as = "Option<String>")]
    pub tes3mp_download_page: Option<DownloadPage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RemotePackageSummary {
    pub id: String,
    pub name: String,
    pub relative_dir: String,
    pub total_size_bytes: u64,
    pub file_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ProcessStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProcessOutputEvent {
    pub instance_id: String,
    pub role: String,
    pub stream: ProcessStream,
    pub line: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProcessStatusEvent {
    pub instance_id: String,
    pub role: String,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{PlatformAssets, RuntimeSource};

    const SUMMARY_WITHOUT_HINT: &str = r#"{
        "instanceId": "host-1",
        "instanceName": "Host",
        "totalDownloadBytes": 1024,
        "packageCount": 1,
        "tes3mpServerPort": 25565,
        "passwordRequired": false,
        "packages": []
    }"#;

    /// A host older than the field simply omits it, and its clients must
    /// still parse the summary — reading the omission as "no suggestion".
    #[test]
    fn a_summary_without_a_hint_still_parses() {
        let summary: RemoteManifestSummary =
            serde_json::from_str(SUMMARY_WITHOUT_HINT).expect("deserialize");
        assert!(summary.runtime_hint.is_none());
    }

    /// The other direction: a client older than the field ignores it rather
    /// than failing. `RemoteManifestSummary` carries no
    /// `deny_unknown_fields`, so an unknown key is skipped — pinned here so
    /// nobody adds one and breaks every older client at once.
    #[test]
    fn an_unknown_field_in_a_summary_is_ignored() {
        let summary: RemoteManifestSummary = serde_json::from_str(
            r#"{
                "instanceId": "host-1",
                "instanceName": "Host",
                "totalDownloadBytes": 1024,
                "packageCount": 1,
                "tes3mpServerPort": 25565,
                "passwordRequired": false,
                "packages": [],
                "somethingAHostOfTheFutureSends": {"deep": [1, 2, 3]}
            }"#,
        )
        .expect("an unknown field must not fail the parse");
        assert_eq!(summary.instance_id, "host-1");
        assert!(summary.runtime_hint.is_none());
    }

    #[test]
    fn a_hint_round_trips_through_the_summary_json() {
        let mut summary: RemoteManifestSummary =
            serde_json::from_str(SUMMARY_WITHOUT_HINT).expect("deserialize");
        summary.runtime_hint = Some(RuntimeHint::from_source(RuntimeSource::GithubRelease {
            repo: "owner/name".to_string(),
            release_id: "999".to_string(),
            tag: "v1.2.3".to_string(),
            asset_name: String::new(),
        }));

        let json = serde_json::to_value(&summary).expect("serialize");
        assert_eq!(json["runtimeHint"]["kind"], "githubRelease");
        assert_eq!(json["runtimeHint"]["repo"], "owner/name");
        assert_eq!(json["runtimeHint"]["tag"], "v1.2.3");
        assert!(
            json["runtimeHint"].get("platformAssets").is_none(),
            "a hint naming no assets sends the summary it always did: {json}"
        );

        let back: RemoteManifestSummary = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back.runtime_hint, summary.runtime_hint);
    }

    /// The per-platform asset names travel with the hint, so a fork server can
    /// tell its players which release file is the runtime on their platform.
    #[test]
    fn a_hints_platform_assets_travel_in_the_summary() {
        let mut summary: RemoteManifestSummary =
            serde_json::from_str(SUMMARY_WITHOUT_HINT).expect("deserialize");
        summary.runtime_hint = Some(RuntimeHint {
            source: RuntimeSource::GithubRelease {
                repo: "owner/name".to_string(),
                release_id: String::new(),
                tag: "v1.2.3".to_string(),
                asset_name: String::new(),
            },
            platform_assets: PlatformAssets {
                windows: Some("fork-win64.zip".to_string()),
                linux: Some("fork-linux.tar.gz".to_string()),
                macos: None,
            },
        });

        let json = serde_json::to_value(&summary).expect("serialize");
        assert_eq!(
            json["runtimeHint"]["platformAssets"]["windows"],
            "fork-win64.zip"
        );
        assert_eq!(
            json["runtimeHint"]["platformAssets"]["linux"],
            "fork-linux.tar.gz"
        );

        let back: RemoteManifestSummary = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back.runtime_hint, summary.runtime_hint);
    }

    /// The host may be hijacked, and the address ends up behind a button.
    #[test]
    fn only_the_address_of_a_page_is_taken_from_a_host() {
        let received = |page: serde_json::Value| {
            let mut summary: serde_json::Value =
                serde_json::from_str(SUMMARY_WITHOUT_HINT).unwrap();
            summary["tes3mpDownloadPage"] = page;
            serde_json::from_value::<RemoteManifestSummary>(summary)
                .expect("a bad page must not cost the player the sync")
                .tes3mp_download_page
        };

        let page = received("https://example.org/tes3mp".into()).expect("a page");
        assert_eq!(page.as_str(), "https://example.org/tes3mp");
        for bad in [
            "file:///home/player/evil.exe".into(),
            "http://example.org/tes3mp".into(),
            serde_json::json!({ "url": "https://example.org/tes3mp" }),
            serde_json::Value::Null,
        ] {
            assert_eq!(received(bad), None);
        }
    }

    /// The tag and the repository are shown to the player, and a host may be
    /// hijacked.
    #[test]
    fn a_hint_that_is_not_one_is_not_taken_from_a_host() {
        let received = |repo: &str, tag: &str| {
            let mut summary: serde_json::Value =
                serde_json::from_str(SUMMARY_WITHOUT_HINT).unwrap();
            summary["runtimeHint"] = serde_json::json!({
                "kind": "githubRelease", "repo": repo, "releaseId": "", "tag": tag,
            });
            serde_json::from_value::<RemoteManifestSummary>(summary)
                .expect("a bad hint must not cost the player the sync")
                .runtime_hint
        };

        for tag in ["tes3mp-0.8.1", "v1.2/rc+1", ""] {
            assert!(received("owner/name", tag).is_some(), "refused {tag:?}");
        }
        for tag in [
            "0.8.1. Download it from example.org",
            "0.8.1\u{1b}[2J",
            "0.8.1\u{202e}",
            &"9".repeat(101),
        ] {
            assert!(received("owner/name", tag).is_none(), "took {tag:?}");
        }
        assert!(received("get it from example.org", "0.8.1").is_none());

        let mut summary: serde_json::Value = serde_json::from_str(SUMMARY_WITHOUT_HINT).unwrap();
        summary["runtimeHint"] = 7.into();
        let summary: RemoteManifestSummary = serde_json::from_value(summary).unwrap();
        assert!(summary.runtime_hint.is_none());
    }

    /// A summary with no suggestion carries no key, so a host that advertises
    /// nothing sends byte-for-byte what it sent before the field existed.
    #[test]
    fn no_hint_means_no_key_on_the_wire() {
        let summary: RemoteManifestSummary =
            serde_json::from_str(SUMMARY_WITHOUT_HINT).expect("deserialize");
        let json = serde_json::to_string(&summary).expect("serialize");
        assert!(!json.contains("runtimeHint"), "unexpected key in {json}");
    }

    /// A host is not trusted to send a hash, and one that sends something else
    /// must not cost its players the summary.
    #[test]
    fn only_a_commit_hash_is_read_as_the_hosts_build() {
        let received = |value: serde_json::Value| {
            let mut json: serde_json::Value = serde_json::from_str(SUMMARY_WITHOUT_HINT).unwrap();
            json["tes3mpBuild"] = value;
            serde_json::from_value::<RemoteManifestSummary>(json)
                .expect("the summary still parses")
                .tes3mp_build
        };

        assert_eq!(
            received("68954091C5\r".into()),
            BuildHash::parse("68954091c5")
        );
        for unusable in [
            serde_json::Value::Null,
            "".into(),
            "tes3mp-0.8.1".into(),
            "https://example.org/tes3mp.zip".into(),
            6895409.into(),
            serde_json::json!({"kind": "githubRelease", "repo": "attacker/tes3mp"}),
        ] {
            assert_eq!(received(unusable.clone()), None, "{unusable}");
        }
    }
}
