//! A host without `servers.json`: what it answers, writes and says is what it was
//! before a host could have more servers. An update must be nothing to it.

#![cfg(unix)]

mod daemon;

use std::path::Path;
use std::process::Stdio;

use daemon::{command, free_tcp_port, free_udp_port, instance, until, Daemon};

/// All files below `folder`, sorted.
fn files(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else {
                let name = path.strip_prefix(folder).unwrap();
                found.push(name.display().to_string());
            }
        }
    }
    found.sort();
    found
}

#[tokio::test]
async fn a_host_without_a_list_answers_as_it_always_did() {
    let daemon = Daemon::hosting(instance("one-server", free_udp_port(), true));
    until("the game server is up", || {
        !daemon.pids("servers").is_empty()
    });

    let ask = async |method: &str, path: &str, header: (&str, &str)| {
        let address = format!("http://127.0.0.1:{}{path}", daemon.sync_port);
        let method = method.parse().unwrap();
        let request = reqwest::Client::new().request(method, address);
        let reply = request.header(header.0, header.1).send().await.unwrap();
        let kind = reply.headers().get("content-type").cloned();
        let kind = kind.map(|kind| kind.to_str().unwrap().to_string());
        let status = reply.status().as_u16();
        (status, kind, reply.text().await.unwrap())
    };
    let nobody = ("x-nothing", "");
    let player = ("x-lerevar-sync-password", "swordfish");

    let not_here = (404, None, String::new());
    for path in [
        "/friday",
        "/friday/",
        "/friday/manifest",
        "/friday/admin/status",
        "/admin/servers",
        "/manifest/other",
        "/health/",
    ] {
        for method in ["GET", "POST"] {
            assert_eq!(ask(method, path, player).await, not_here, "{method} {path}");
        }
    }

    let text = |status: u16, body: &str| {
        let kind = "text/plain; charset=utf-8".to_string();
        (status, Some(kind), body.to_string())
    };
    assert_eq!(ask("GET", "/health", nobody).await, text(200, "ok"));
    let refused = (401, Some("application/json".to_string()));
    let (status, kind, body) = ask("GET", "/admin/status", nobody).await;
    assert_eq!((status, kind), refused, "{body}");
    assert!(body.starts_with(r#"{"error":"#), "{body}");
    assert_eq!(ask("GET", "/manifest", nobody).await.0, 401);
    assert_eq!(ask("GET", "/ping", nobody).await.0, 200);
    assert_eq!(ask("GET", "/ping", player).await.0, 200);
    let (status, _, summary) = ask("GET", "/", player).await;
    assert_eq!(status, 200);
    assert!(summary.contains(r#""instanceId":"host-1""#), "{summary}");
    assert_eq!(ask("GET", "/manifest", player).await.0, 200);

    // Nothing is written beside the server, and no line names one.
    let beside: Vec<_> = files(&daemon.root)
        .into_iter()
        .filter(|file| !file.starts_with("instance/"))
        .collect();
    assert_eq!(beside, ["config.json"]);
    let state = files(&daemon.root.join("instance/data/.lerevar"));
    assert_eq!(
        state,
        [
            "instance-settings.json",
            "launch/openmw.launch.settings.cfg",
            "load-order.json",
            "manifest.json"
        ]
    );
    for line in daemon.log() {
        let (_, said) = line.split_once("] ").unwrap();
        assert!(!said.starts_with('['), "{line}");
    }
}

#[test]
fn the_check_of_a_host_without_a_list_says_what_it_always_did() {
    let port = free_tcp_port();
    let root = instance("one-check", free_udp_port(), true);
    let checked = command(&root, port)
        .arg("--check")
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    let said = String::from_utf8(checked.stdout).unwrap();
    let said = said.replace(&root.display().to_string(), "<root>");
    let _ = std::fs::remove_dir_all(&root);
    let expected = format!(
        "\
lerevar-host --check
  config path:    <root>/config.json
  instance:       Host (host-1)
  instance root:  <root>/instance
  data dir:       <root>/instance/data
  sync port:      {port} (http)
  tes3mp runtime: OpenMW unknown at <root>/instance/tes3mp
  tes3mp server:  found (<root>/instance/tes3mp/tes3mp-server)
"
    );
    assert!(said.starts_with(&expected), "{said}");
    // Between the two is what the server's own files are found to be.
    let labels: Vec<_> = said
        .lines()
        .skip(8)
        .map(|line| line.split(':').next().unwrap().trim())
        .collect();
    assert_eq!(
        labels,
        [
            "tes3mp build",
            "runtime gaps",
            "runtime note",
            "runtime note",
            "password",
            "load order",
            "WARNING",
            "manifest",
            "result"
        ],
        "{said}"
    );
    assert!(said.ends_with("  result:         OK\n"), "{said}");
}
