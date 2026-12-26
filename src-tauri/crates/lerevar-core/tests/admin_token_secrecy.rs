//! Where a co-admin's token, and the password of a server they make, must not turn
//! up. In a program of its own, since it listens to everything the process logs.

mod co_admin_host;

use std::sync::{Arc, Mutex};

use co_admin_host::{scratch, write, zip, CoAdminHost};
use lerevar_core::admin::{revoke_admin, AdminNewServer, AdminServerSettingsChange};
use lerevar_core::admin_client::server::{edit_server, set_download_page};
use lerevar_core::admin_client::servers::make_server;
use lerevar_core::admin_client::settings::change_settings;
use lerevar_core::admin_client::{
    load_order::LoadOrderEdit, AdminProblemKind, AdminUploads, SavedHosts,
};
use lerevar_core::data::LerevarConfig;
use lerevar_core::reporter::CollectingEventSink;

struct Listener(Mutex<String>);

impl log::Log for Listener {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        let line = format!("{} {}\n", record.target(), record.args());
        self.0.lock().unwrap().push_str(&line);
    }

    fn flush(&self) {}
}

static HEARD: Listener = Listener(Mutex::new(String::new()));

#[tokio::test]
async fn a_token_is_in_its_file_and_nowhere_else() {
    log::set_logger(&HEARD).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    log::info!("listening");

    let host = CoAdminHost::start(&[("ModA", &["a.esp"])]).await;
    let profile = scratch("co-admin-profile");
    let hosts = SavedHosts::beside(&profile.join("config.json"));
    let mut told = String::new();

    // Wrong tokens first: neither is saved.
    let wrong = "f".repeat(64);
    let refused = hosts
        .add(&host.address, &host.address, &wrong)
        .await
        .unwrap_err();
    assert_eq!(refused.kind, AdminProblemKind::TokenRefused);
    told += &serde_json::to_string(&refused.explained()).unwrap();
    let two_lines = format!("{}\n{}", host.token, host.token);
    let refused = hosts
        .add(&host.address, &host.address, &two_lines)
        .await
        .unwrap_err();
    told += &serde_json::to_string(&refused.explained()).unwrap();
    let mut config = LerevarConfig::default();
    assert!(hosts.list(&config).unwrap().is_empty());

    // As it is copied from a file, with the end of its line.
    let id = hosts
        .add(
            &format!("{}/", host.address),
            &host.address,
            &format!("{}\n", host.token),
        )
        .await
        .unwrap();
    let port = host.address.rsplit(':').next().unwrap().parse().unwrap();
    config.synced_instances = Some(vec![
        joined("friday", "127.0.0.1", port),
        joined("another", "127.0.0.1", 1),
    ]);
    let list = hosts.list(&config).unwrap();
    assert_eq!(list[0].joined.len(), 1);
    assert_eq!(list[0].joined[0].instance_id, "friday");
    assert_eq!(list[0].server_name.as_deref(), Some("Friday Server"));
    told += &serde_json::to_string(&list).unwrap();

    // Everything the page does, including what fails.
    let client = hosts.client(&id, &host.address).unwrap();
    let page = hosts.read_server(&id, &host.address).await.unwrap();
    told += &serde_json::to_string(&page).unwrap();
    let edit = LoadOrderEdit::SetPackageEnabled {
        package: "ModA".to_string(),
        enabled: false,
    };
    let edited = edit_server(&client, &page.seen, &edit).await.unwrap();
    told += &serde_json::to_string(&edited).unwrap();
    let made = set_download_page(&client, "https://example.org/tes3mp").await;
    told += &serde_json::to_string(&made.unwrap()).unwrap();
    let archive = profile.join("New.zip");
    write(&archive, &zip(&["New/new.esp"]));
    let events = Arc::new(CollectingEventSink::default());
    let uploads = AdminUploads::new(profile.join("repacked"));
    let chosen = uploads.choose(&archive).path;
    let staged = uploads
        .upload(&client, events.clone(), "one", &chosen, "New")
        .await
        .unwrap();
    told += &serde_json::to_string(&staged).unwrap();
    // This host has neither of the two routes, so that both fail.
    let password = "the password of friday";
    let new = AdminNewServer {
        name: "friday".to_string(),
        display_name: "Friday".to_string(),
        password: password.to_string(),
        max_players: None,
        copy_of: None,
        with_mods: true,
    };
    let refused = make_server(&client, &new).await.unwrap_err();
    told += &serde_json::to_string(&refused.explained()).unwrap();
    let change = AdminServerSettingsChange {
        password: Some(password.to_string()),
        ..AdminServerSettingsChange::default()
    };
    let refused = change_settings(&client, &change).await.unwrap_err();
    told += &serde_json::to_string(&refused.explained()).unwrap();
    revoke_admin(&host.data_dir, "ada").unwrap();
    let revoked = hosts.read_server(&id, &host.address).await.unwrap_err();
    assert_eq!(revoked.kind, AdminProblemKind::TokenRefused);
    told += &serde_json::to_string(&revoked).unwrap();

    told += &format!("{:?}", events.events());
    told += &format!("{:?}", host.journal.events());
    let heard = HEARD.0.lock().unwrap().clone();
    assert!(heard.contains("listening"));
    for (place, text) in [("what the page is told", &told), ("the log", &heard)] {
        for token in [&host.token, &wrong] {
            assert!(!text.contains(token.as_str()), "the token is in {place}");
        }
        assert!(!text.contains(password), "the password is in {place}");
    }

    let having = |words: &str| -> Vec<_> {
        std::fs::read_dir(&profile)
            .unwrap()
            .map(|file| file.unwrap().path())
            .filter(|path| String::from_utf8_lossy(&std::fs::read(path).unwrap()).contains(words))
            .collect()
    };
    let files = having(&host.token);
    assert_eq!(files, [profile.join("co-admin-hosts.json")]);
    assert!(having(password).is_empty());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&files[0]).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "only the player may read it");
    }

    hosts.forget(&id).unwrap();
    assert!(!std::fs::read_to_string(&files[0])
        .unwrap()
        .contains(&host.token));
    std::fs::remove_dir_all(&profile).unwrap();
}

fn joined(id: &str, host: &str, port: u16) -> lerevar_core::data::InstanceConfig {
    serde_json::from_value(serde_json::json!({
        "id": id, "name": id, "description": "", "path": "", "dataDir": "",
        "remoteHost": host, "remoteSyncPort": port,
    }))
    .unwrap()
}
