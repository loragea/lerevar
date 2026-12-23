//! An owner's link to where players can download the server's TES3MP: stored
//! with the instance, told to players at once, and never one that is not a
//! page.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lerevar_core::config::lerevar_config::load_lerevar_config_at;
use lerevar_core::connection::instance_edit::set_instance_download_page;
use lerevar_core::data::{InstanceConfig, LerevarConfig};
use lerevar_core::reporter::NullEventSink;
use lerevar_core::sync_host::{new_shared_sync_host, RuntimeAdvice};
use lerevar_core::AppState;

const PAGE: &str = "https://example.org/tes3mp";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let name = format!("lerevar-download-page-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn instance(id: &str, extra: serde_json::Value) -> InstanceConfig {
    let mut json = serde_json::json!({
        "id": id, "name": id, "description": "", "path": "/x", "dataDir": "/x/data",
    });
    json.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(json).unwrap()
}

#[test]
fn an_owner_sets_changes_and_removes_the_page() {
    let dir = Scratch::new();
    let config_path = dir.path().join("config.json");
    let state = Mutex::new(AppState {
        event_sink: Some(Arc::new(NullEventSink)),
        lerevar_config_path: config_path.display().to_string(),
        lerevar_config: LerevarConfig {
            owned_instances: Some(vec![
                instance("hosted", serde_json::json!({})),
                instance("idle", serde_json::json!({})),
            ]),
            synced_instances: Some(vec![instance(
                "joined",
                serde_json::json!({ "remoteHost": "192.0.2.1" }),
            )]),
            ..Default::default()
        },
        ..Default::default()
    });
    let sync_host = new_shared_sync_host();
    sync_host.lock().unwrap().hosting_instance_id = Some("hosted".to_string());
    let set = |id: &str, page: Option<&str>| {
        set_instance_download_page(
            &state,
            &sync_host,
            Arc::new(NullEventSink),
            id.to_string(),
            page.map(str::to_string),
        )
    };
    let served = || {
        let advice = sync_host.lock().unwrap().hosting_runtime_advice.clone();
        advice.download_page.map(String::from)
    };
    let stored = |index: usize| {
        let config = load_lerevar_config_at(&config_path).unwrap();
        config.owned_instances.unwrap()[index]
            .tes3mp_download_page
            .clone()
    };

    assert_eq!(set("idle", Some(PAGE)).unwrap().as_deref(), Some(PAGE));
    assert_eq!(stored(1).as_deref(), Some(PAGE));
    assert_eq!(served(), None, "another instance is the one hosting");

    set("hosted", Some(&format!(" {PAGE} "))).unwrap();
    assert_eq!(stored(0).as_deref(), Some(PAGE));
    assert_eq!(served().as_deref(), Some(PAGE));

    set("hosted", Some("http://example.org")).unwrap_err();
    assert_eq!(
        stored(0).as_deref(),
        Some(PAGE),
        "a refusal changes nothing"
    );

    assert_eq!(set("hosted", Some("  ")).unwrap(), None);
    assert_eq!(stored(0), None);
    assert_eq!(served(), None);

    let refused = set("joined", Some(PAGE)).unwrap_err();
    assert!(refused.contains("follows its host"), "{refused}");
}

/// A config written by hand can hold anything. What is unusable is not told to
/// players, and does not take the rest with it.
#[test]
fn unusable_advice_in_a_config_is_left_out() {
    let hint = |kind: &str| serde_json::json!({ "kind": kind, "path": "/opt/tes3mp" });
    let good_page = RuntimeAdvice::of(&instance(
        "a",
        serde_json::json!({ "tes3mpDownloadPage": PAGE, "runtimeHint": hint("localDirectory") }),
    ));
    assert_eq!(good_page.hint, None);
    assert_eq!(
        good_page.download_page.map(String::from).as_deref(),
        Some(PAGE)
    );

    let good_hint = RuntimeAdvice::of(&instance(
        "b",
        serde_json::json!({
            "tes3mpDownloadPage": "ask me",
            "runtimeHint": { "kind": "githubRelease", "repo": "owner/name", "releaseId": "", "tag": "1" },
        }),
    ));
    assert!(good_hint.hint.is_some());
    assert_eq!(good_hint.download_page, None);
}
