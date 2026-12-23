//! A server is created, and keeps, a password unless the owner of the
//! installation allows servers without one.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lerevar_core::config::lerevar_config::{add_instance, set_allow_servers_without_password};
use lerevar_core::connection::instance_edit::update_instance;
use lerevar_core::data::{InstanceEditPayload, LerevarConfig, NewInstanceConfig};
use lerevar_core::reporter::NullEventSink;
use lerevar_core::runtime::RuntimeSource;
use lerevar_core::AppState;

const NEEDS_ONE: &str = "needs a password";

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let name = format!("lerevar-server-password-{label}-{}", std::process::id());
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

fn state_in(dir: &Path, config: LerevarConfig) -> Mutex<AppState> {
    Mutex::new(AppState {
        event_sink: Some(Arc::new(NullEventSink)),
        lerevar_config_path: dir.join("config.json").display().to_string(),
        lerevar_config: config,
        ..Default::default()
    })
}

#[tokio::test]
async fn no_server_is_created_without_a_password() {
    let dir = Scratch::new("create");
    let state = state_in(dir.path(), LerevarConfig::default());
    let root = dir.path().join("Open");
    let create = || {
        let new_instance = NewInstanceConfig {
            // Stops a create that was let through before it downloads anything.
            runtime: RuntimeSource::LocalDirectory {
                path: dir.path().join("absent").display().to_string(),
            },
            instance_name: "Open".into(),
            instance_description: String::new(),
            instance_root_path: root.display().to_string(),
            instance_data_dir: root.join("data").display().to_string(),
            server_host_name: "Open".into(),
            max_players: 4,
            server_port: 25565,
            password: " ".into(),
            master_server_enabled: false,
        };
        add_instance(&state, new_instance, None)
    };

    let refused = create().await.unwrap_err();
    assert!(refused.contains(NEEDS_ONE), "{refused}");

    set_allow_servers_without_password(&state, true).unwrap();
    let let_through = create().await.unwrap_err();
    assert!(!let_through.contains(NEEDS_ONE), "{let_through}");
}

#[test]
fn a_server_keeps_its_password_and_a_joined_one_needs_none() {
    let dir = Scratch::new("edit");
    let cfg = |name: &str, side: &str| {
        let tes3mp = dir.path().join(name).join("tes3mp");
        std::fs::create_dir_all(&tes3mp).unwrap();
        let cfg = tes3mp.join(format!("tes3mp-{side}-default.cfg"));
        let text =
            "[General]\nhostname = x\ndestinationAddress = x\nport = 25565\npassword = old\n";
        std::fs::write(&cfg, text).unwrap();
        cfg
    };
    let server_cfg = cfg("mine", "server");
    cfg("mine", "client");
    cfg("joined", "client");
    let instance = |name: &str, host: Option<&str>| {
        serde_json::from_value(serde_json::json!({
            "id": name, "name": name, "description": "", "remoteHost": host,
            "path": dir.path().join(name), "dataDir": dir.path().join(name).join("data"),
        }))
        .unwrap()
    };
    let config = LerevarConfig {
        owned_instances: Some(vec![instance("mine", None)]),
        synced_instances: Some(vec![instance("joined", Some("192.0.2.1"))]),
        ..Default::default()
    };
    let state = state_in(dir.path(), config);
    let clear_password = |id: &str| {
        let edit = InstanceEditPayload {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            host: "192.0.2.1".into(),
            port: 25565,
            password: String::new(),
        };
        update_instance(&state, Arc::new(NullEventSink), edit)
    };
    let kept = || {
        std::fs::read_to_string(&server_cfg)
            .unwrap()
            .contains("password = old")
    };

    let refused = clear_password("mine").err().expect("refused");
    assert!(refused.contains(NEEDS_ONE), "{refused}");
    assert!(kept());
    assert!(clear_password("joined").is_ok());

    set_allow_servers_without_password(&state, true).unwrap();
    assert!(clear_password("mine").is_ok());
    assert!(!kept());
}
