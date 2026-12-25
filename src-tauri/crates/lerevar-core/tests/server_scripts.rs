//! Server scripts that a co-admin chooses, through the routes and with a real fence.
//!
//! The stand-in for TES3MP is a shell script that reads which scripts there are out of the
//! loader, as `tests` cannot have TES3MP, and runs each, so that a script here is shell. The
//! loader itself runs in the real server, in the test at the end, for whoever has one.
//!
//! Where no fence can be made there is nothing to test. The tests then say so, and fail in
//! CI, where they have to run.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod co_admin_host;

use std::collections::BTreeMap;
use std::io::Write as _;
use std::net::{Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use co_admin_host::{write, CoAdminHost};
use lerevar_core::admin::AdminScriptVersion;
use lerevar_core::game_server::{self, GameServer, StartError};
use lerevar_core::process_manager::{Fence, FenceSettings, ProcessManager, ProcessRole};
use lerevar_core::server_scripts::{ApprovedScripts, Recipe, ScriptFile, SourceProblem};
use serde_json::{json, Value};

const DEADLINE: Duration = Duration::from_secs(60);
const SOURCE: &str = "https://example.org/scripts";
const OTHER_SOURCE: &str = "https://example.org/more";

/// One choice after the other, as this many hosts never are on one machine.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const STAND_IN: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo "LUA_PATH is $LUA_PATH"
scripts=/lerevar/scripts/lerevarScripts.lua
own=server/scripts/customScripts.lua
if grep -q "^# In shell" $own; then
    . $own
fi
for name in $([ -f $scripts ] && sed -n 's/^    { name = "\([^"]*\)".*/\1/p' $scripts); do
    echo "[Lerevar] loading $name"
    . "/lerevar/scripts/custom/$name.lua"
done
echo "[Lerevar] all scripts loaded"
echo "[Lerevar] all scripts started"
read -r _
"#;

/// The commit of a version, by its number.
fn commit(version: u8) -> String {
    format!("{version:040x}")
}

/// Repositories of one script for each file, `<name>.lua`.
#[derive(Default)]
struct Copies(Mutex<BTreeMap<(String, u8), String>>, Mutex<Vec<String>>);

impl Copies {
    fn publish(&self, name: &str, version: u8, contents: &str) {
        let mut files = self.0.lock().unwrap();
        files.insert((name.to_string(), version), contents.to_string());
    }

    fn withdraw(&self) {
        self.1.lock().unwrap().clear();
    }
}

fn recipe(name: &str) -> Recipe {
    let needs: &[&str] = if name == "needy" { &["helper"] } else { &[] };
    let data: &[&str] = if name == "helper" {
        &["start/helper.json"]
    } else {
        &[]
    };
    let source = if name == "helper" {
        OTHER_SOURCE
    } else {
        SOURCE
    };
    let recipe = json!({
        "name": name, "source": source, "path": format!("{name}.lua"),
        "place": format!("{name}.lua"), "module": format!("custom.{name}"),
        "needs": needs, "data": data, "global": (name == "helper").then_some("helper"),
    });
    serde_json::from_value(recipe).unwrap()
}

impl ApprovedScripts for Copies {
    fn approved(&self) -> Vec<String> {
        self.1.lock().unwrap().clone()
    }

    fn suggested(&self, source: &str, name: &str) -> Option<Recipe> {
        Some(recipe(name)).filter(|recipe| recipe.source == source)
    }

    fn to_bring(&self, name: &str) -> Option<Result<(Recipe, AdminScriptVersion), SourceProblem>> {
        let recipe = recipe(name);
        let version = self.version(&recipe.source, &commit(1), &recipe.path);
        Some(version.map(|version| (recipe, version)))
    }

    fn files(&self, _: &str, of: &str, path: &str) -> Result<Vec<ScriptFile>, SourceProblem> {
        let file = |path: &str, contents: &str| {
            Ok(vec![ScriptFile {
                path: path.rsplit('/').next().unwrap().to_string(),
                contents: contents.into(),
            }])
        };
        if path == "start/helper.json" {
            return file(path, "{\"from\": \"the repository\"}");
        }
        let files = self.0.lock().unwrap();
        let mut found = files.iter();
        match found
            .find(|((name, version), _)| format!("{name}.lua") == path && commit(*version) == of)
        {
            Some((_, contents)) => file(path, contents),
            None => Err(SourceProblem::NoSuchVersion(format!("no {path} in {of}"))),
        }
    }

    fn version(
        &self,
        source: &str,
        of: &str,
        path: &str,
    ) -> Result<AdminScriptVersion, SourceProblem> {
        self.files(source, of, path)?;
        Ok(AdminScriptVersion {
            commit: of.to_string(),
            date: "2024-05-01T10:00:00+00:00".to_string(),
            tag: None,
            message: "Say hello".to_string(),
            tried: false,
        })
    }

    fn newer(&self, _: &str, _: &str, _: &str) -> u32 {
        2
    }
}

fn fence() -> Option<Fence> {
    let fence = Fence::try_out(Some(FenceSettings::default()));
    let Some(why) = fence.why_not() else {
        return Some(fence);
    };
    assert!(std::env::var_os("CI").is_none(), "{why}");
    // Past the harness, which keeps to itself what a test prints that goes well.
    let _ = writeln!(std::io::stderr(), "SKIPPED, not tested here: {why}");
    None
}

/// A host whose game server is `program`, with a co-admin and these copies.
struct Server {
    host: CoAdminHost,
    copies: Arc<Copies>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = game_server::stop_for_good(&self.host.context);
    }
}

impl Server {
    async fn start(fence: Fence) -> Self {
        Self::start_with(fence, None).await
    }

    /// With the TES3MP in this folder, or the stand-in for it.
    async fn start_with(fence: Fence, real: Option<PathBuf>) -> Self {
        let copies = Arc::new(Copies::default());
        *copies.1.lock().unwrap() = vec![SOURCE.to_string(), OTHER_SOURCE.to_string()];
        let approved = copies.clone();
        let host = CoAdminHost::start_with(&[], |ctx, instance| {
            let tes3mp = instance.join("tes3mp");
            if let Some(real) = &real {
                std::fs::remove_dir_all(&tes3mp).unwrap();
                let copied = Command::new("cp").arg("-r").arg(real).arg(&tes3mp).status();
                assert!(copied.unwrap().success());
            }
            let free = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = free.local_addr().unwrap().port();
            let cfg = "[General]\nlocalAddress = 0.0.0.0\nport = 25565\npassword =\n\
                       [Plugins]\nhome = ./server\n";
            let of_the_real = real.as_ref().map(|real| {
                std::fs::read_to_string(real.join("tes3mp-server-default.cfg")).unwrap()
            });
            let cfg = of_the_real
                .as_deref()
                .unwrap_or(cfg)
                .replace("0.0.0.0", "127.0.0.1")
                .replace("password =", "password = swordfish")
                .replace("enabled = true", "enabled = false");
            // Whatever port a real one has, two tests may have the same.
            let with_port = |line: &str| match line.starts_with("port =") {
                true => format!("port = {port}\n"),
                false => format!("{line}\n"),
            };
            let cfg: String = cfg.lines().map(with_port).collect();
            write(&tes3mp.join("tes3mp-server-default.cfg"), cfg.as_bytes());
            write(
                &tes3mp.join("server/scripts/customScripts.lua"),
                b"print(\"the owner's scripts are here\")\n",
            );
            std::fs::create_dir_all(tes3mp.join("server/scripts/custom")).unwrap();
            std::fs::create_dir_all(tes3mp.join("server/data/custom")).unwrap();
            if real.is_none() {
                write_program(&tes3mp.join("tes3mp-server"));
            }
            let manager = ProcessManager::ending_whole_groups().fenced(fence);
            let game = GameServer::default();
            game.mark_supervising();
            ctx.with_process_manager(Arc::new(manager))
                .with_game_server(game)
                .with_approved_scripts(approved)
        })
        .await;
        Self { host, copies }
    }

    fn instance(&self) -> PathBuf {
        self.host.root.join("instance")
    }

    fn world(&self) -> PathBuf {
        self.instance().join("tes3mp/server/data")
    }

    fn own(&self) -> PathBuf {
        self.host.data_dir.join(".lerevar/scripts")
    }

    async fn ask(&self, body: Option<Value>, below: &str) -> (u16, Value) {
        let address = format!("{}/admin/scripts{below}", self.host.address);
        let client = reqwest::Client::new();
        let request = match body {
            Some(body) => client.post(address).json(&body),
            None => client.get(address),
        };
        let reply = request.bearer_auth(&self.host.token).send().await.unwrap();
        (reply.status().as_u16(), reply.json().await.unwrap())
    }

    async fn show(&self) -> Value {
        let (status, shown) = self.ask(None, "").await;
        assert_eq!(status, 200, "{shown}");
        shown
    }

    /// Asks for these scripts, each with its version.
    async fn choose(&self, seen: u32, scripts: &[(&str, u8)]) -> (u16, Value) {
        let _turn = TURN.lock().await;
        let scripts: Vec<_> = scripts
            .iter()
            .map(|(name, version)| {
                let source = recipe(name).source;
                json!({"name": name, "source": source, "commit": commit(*version)})
            })
            .collect();
        self.ask(Some(json!({"set": seen, "scripts": scripts})), "")
            .await
    }

    async fn restart(&self) -> Result<(), StartError> {
        let ctx = self.host.context.clone();
        let restarted = tokio::task::spawn_blocking(move || game_server::restart(&ctx));
        restarted.await.unwrap().map(drop)
    }

    fn is_running(&self) -> bool {
        game_server::is_running(&self.host.context) == Some(true)
    }

    async fn until_the_game_says(&self, words: &str) {
        let begun = Instant::now();
        loop {
            let events = self.host.journal.events();
            let mut lines = events
                .iter()
                .filter_map(|(_, event)| event["line"].as_str());
            if lines.any(|line| line.contains(words)) {
                return;
            }
            assert!(
                begun.elapsed() < DEADLINE,
                "never said {words:?}: {events:#?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Nothing of a trial is left.
    fn is_tidy(&self) -> bool {
        let left = std::fs::read_dir(self.own().join(".making"));
        left.is_ok_and(|mut left| left.next().is_none())
    }
}

/// By a process of its own: a program that this process has open for writing while another
/// test starts one cannot be run.
fn write_program(path: &Path) {
    let made = Command::new("sh")
        .args([
            "-c",
            r#"printf %s "$1" > "$2" && chmod +x "$2""#,
            "sh",
            STAND_IN,
        ])
        .arg(path)
        .status();
    assert!(made.unwrap().success());
}

fn names(shown: &Value) -> Vec<&str> {
    let scripts = shown["scripts"].as_array().unwrap().iter();
    scripts
        .map(|script| script["name"].as_str().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_choice_counts_from_the_next_start_on_and_brings_what_it_needs() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    server.restart().await.unwrap();
    server.copies.publish("needy", 1, "echo needy is here");
    server.copies.publish("helper", 1, "echo helper is here");
    let before = server.show().await;
    assert_eq!(before["set"], 0);
    assert_eq!([&before["by"], &before["at"]], [&Value::Null; 2]);
    assert_eq!(before["canChange"], true, "{before}");

    let (status, shown) = server.choose(0, &[("needy", 1)]).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["set"], 1);
    assert_eq!(shown["by"], "ada");
    let at = shown["at"].as_str().unwrap();
    chrono::DateTime::parse_from_rfc3339(at).unwrap();
    assert_eq!(shown["waitForRestart"], true);
    assert_eq!(names(&shown), ["helper", "needy"]);
    assert_eq!(shown["scripts"][0]["addedUnasked"], true);
    assert_eq!(shown["scripts"][0]["neededBy"], json!(["needy"]));
    assert_eq!(shown["scripts"][1]["newer"], 2);
    assert!(server.is_tidy());
    // The game that runs is the one from before.
    assert!(!server.world().join("custom/helper.json").exists());
    let audit = json!({"admin": "ada", "set": 1, "scripts": [
        format!("helper@{}", commit(1)), format!("needy@{}", commit(1))]});
    let events = server.host.journal.events();
    assert!(events.contains(&("admin-scripts", audit)), "{events:#?}");

    server.restart().await.unwrap();
    server.until_the_game_says("needy is here").await;
    server
        .until_the_game_says("LUA_PATH is /lerevar/scripts/?.lua;;")
        .await;
    assert_eq!(server.show().await["waitForRestart"], false);
    let data = server.world().join("custom/helper.json");
    assert_eq!(
        std::fs::read(&data).unwrap(),
        b"{\"from\": \"the repository\"}"
    );

    // What a script wrote there stays, and what nobody needs any more goes.
    std::fs::write(&data, "of the game").unwrap();
    server.copies.publish("single", 1, ":");
    let (status, shown) = server.choose(1, &[("single", 1), ("helper", 1)]).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(names(&shown), ["single"]);
    let (_, shown) = server.ask(Some(json!({"set": 2, "to": 1})), "/back").await;
    assert_eq!(names(&shown), ["helper", "needy"], "{shown}");
    assert_eq!(shown["set"], 3);
    server.restart().await.unwrap();
    assert_eq!(std::fs::read(&data).unwrap(), b"of the game");
}

#[tokio::test(flavor = "multi_thread")]
async fn scripts_that_fail_in_the_trial_change_nothing() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    write(&server.world().join("custom/own.txt"), b"of the players");
    server.restart().await.unwrap();
    let pid = |server: &Server| {
        let manager = server.host.context.process_manager.as_ref().unwrap();
        manager
            .pid("co-admin-instance", ProcessRole::Server)
            .unwrap()
    };
    let game = pid(&server);
    server.copies.publish("good", 1, ":");
    // It finds the files that scripts have, may do with them what it wants, and is gone.
    let host = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    host.set_nonblocking(true).unwrap();
    let port = host.local_addr().unwrap().port().to_string();
    let bad = "cat server/data/custom/own.txt && echo gone > server/data/custom/own.txt\n\
         mkdir -p server/data/cell/deep && chmod 0 server/data/cell/deep\n\
         grep -q swordfish tes3mp-server-default.cfg && echo '[Lerevar] script a failed: knows'\n\
         command -v bash || echo '[Lerevar] script a failed: no bash'\n\
         bash -c 'echo hello > /dev/udp/127.0.0.1/PORT'\n\
         echo '[Lerevar] script bad failed: it is broken'; exit 134";
    server.copies.publish("bad", 1, &bad.replace("PORT", &port));
    let (status, refused) = server.choose(0, &[("good", 1), ("bad", 1)]).await;
    assert_eq!(status, 409, "{refused}");
    let error = refused["error"].as_str().unwrap();
    assert!(error.contains("bad failed: it is broken"), "{error}");
    assert!(host.recv(&mut [0; 9]).is_err(), "it has a network");
    assert_eq!(server.show().await["set"], 0);
    assert!(server.is_tidy());
    let own = std::fs::read(server.world().join("custom/own.txt")).unwrap();
    assert_eq!(own, b"of the players");
    assert_eq!(pid(&server), game);
    assert!(server.is_running());

    server.copies.publish("bad", 2, "exit 0");
    let (_, refused) = server.choose(0, &[("bad", 2)]).await;
    let error = refused["error"].as_str().unwrap();
    assert!(error.contains("ended while bad was starting"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_stops_the_game_is_named_until_somebody_has_seen_it() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    write(&server.world().join("world/world.json"), b"the old world");
    server.copies.publish(
        "later",
        1,
        "[ -e server/data/custom/now ] && {\n\
         echo '  what():  [Lerevar] script later failed: swordfish is wrong' >&2; exit 134; }",
    );
    let (status, shown) = server.choose(0, &[("later", 1)]).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["worldCopies"], json!([]));
    server.restart().await.unwrap();
    server.until_the_game_says("all scripts started").await;
    let shown = server.show().await;
    assert_eq!(shown["worldCopies"].as_array().unwrap().len(), 1);
    assert_eq!(shown["problem"], Value::Null);
    let copy = server.own().join("worlds/1/data/world/world.json");
    assert_eq!(std::fs::read(copy).unwrap(), b"the old world");

    write(&server.world().join("custom/now"), b"");
    let context = &server.host.context;
    let loop_of_the_host = tokio::spawn(game_server::keep_running(context.clone()));
    server.restart().await.unwrap();
    let deadline = Instant::now() + DEADLINE;
    let shown = loop {
        let shown = server.show().await;
        if !shown["problem"].is_null() {
            break shown;
        }
        assert!(
            Instant::now() < deadline,
            "{:#?}",
            server.host.journal.events()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(shown["problem"]["script"], "later");
    assert_eq!(shown["problem"]["error"], "(not shown) is wrong");
    std::fs::remove_file(server.world().join("custom/now")).unwrap();
    let (_, shown) = server.ask(Some(json!({})), "/dismiss").await;
    assert_eq!(shown["problem"], Value::Null, "{shown}");
    assert_eq!(shown["set"], 1);

    // Its set keeps a mark, and so does what is made of it by going back to it.
    server.choose(1, &[]).await;
    server.ask(Some(json!({"set": 2, "to": 1})), "/back").await;
    let (_, shown) = server.choose(3, &[]).await;
    let marks = shown["earlier"].as_array().unwrap().iter();
    let marks: Vec<_> = marks
        .map(|set| (&set["set"], &set["stoppedTheGame"]))
        .collect();
    let (yes, no) = (json!(true), json!(false));
    let numbers = [json!(3), json!(2), json!(1)];
    assert_eq!(
        marks,
        [(&numbers[0], &yes), (&numbers[1], &no), (&numbers[2], &yes)]
    );
    game_server::stop_for_good(context).unwrap();
    loop_of_the_host.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_choice_that_somebody_was_faster_with_is_refused() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    server.copies.publish("single", 1, ":");
    assert_eq!(server.choose(0, &[("single", 1)]).await.0, 200);
    assert_eq!(server.choose(0, &[]).await.0, 412);
    let back = |to: u32| Some(json!({"set": 1, "to": to}));
    assert_eq!(server.ask(back(9), "/back").await.0, 404);
    let old = Some(json!({"set": 0, "to": 1}));
    assert_eq!(server.ask(old, "/back").await.0, 412);
    let (status, shown) = server.choose(1, &[("single", 2)]).await;
    assert_eq!(status, 404, "{shown}");

    // Its scripts stay when the owner takes the approval back, and can be taken out.
    server.copies.withdraw();
    let shown = server.show().await;
    assert_eq!(shown["canChange"], true);
    assert_eq!(shown["scripts"][0]["sourceApproved"], false);
    assert_eq!(server.choose(1, &[("single", 1)]).await.0, 200);
    assert_eq!(server.choose(2, &[]).await.0, 200);
    let (status, shown) = server.choose(3, &[("single", 1)]).await;
    assert_eq!(status, 404, "{shown}");
    assert_eq!(server.show().await["canChange"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_goes_back_to_a_script_from_a_withdrawn_source() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    for version in [1, 2] {
        server.copies.publish("single", version, ":");
    }
    assert_eq!(server.choose(0, &[("single", 1)]).await.0, 200);
    assert_eq!(server.choose(1, &[]).await.0, 200);
    assert_eq!(server.choose(2, &[("single", 2)]).await.0, 200);
    assert_eq!(server.choose(3, &[("single", 2)]).await.0, 200);
    let why = |shown: &Value| -> Vec<(u64, bool)> {
        let earlier = shown["earlier"].as_array().unwrap().iter();
        earlier
            .map(|set| {
                let why = set["cannotGoBackBecause"].as_str();
                assert!(why.is_none_or(|why| {
                    why.contains(&format!("single from {SOURCE}"))
                        && why.contains("scripts approve")
                }));
                (set["set"].as_u64().unwrap(), why.is_some())
            })
            .collect()
    };
    let can = [(3, false), (2, false), (1, false)];
    assert_eq!(why(&server.show().await), can);

    server.copies.withdraw();
    // The server has the script of 3 now, at that version.
    let shown = server.show().await;
    assert_eq!(why(&shown), [(3, false), (2, false), (1, true)]);
    let back = |seen: u32, to: u32| Some(json!({"set": seen, "to": to}));
    let (status, refused) = server.ask(back(4, 1), "/back").await;
    assert_eq!(status, 404, "{refused}");
    let error = refused["error"].as_str().unwrap();
    assert!(error.contains(&format!("single from {SOURCE}")), "{error}");
    assert_eq!(server.show().await["set"], 4);
    assert_eq!(server.ask(back(4, 3), "/back").await.0, 200);
    assert_eq!(server.ask(back(5, 2), "/back").await.0, 200);
    // Not even the version that the server had a moment ago.
    assert_eq!(server.ask(back(6, 3), "/back").await.0, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_ten_sets_are_kept_and_the_one_of_the_game() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    server.copies.publish("single", 1, ":");
    assert_eq!(server.choose(0, &[("single", 1)]).await.0, 200);
    server.restart().await.unwrap();
    for seen in 1..12 {
        assert_eq!(server.choose(seen, &[]).await.0, 200);
    }
    let shown = server.show().await;
    let earlier = shown["earlier"].as_array().unwrap().iter();
    let earlier: Vec<_> = earlier.map(|set| set["set"].as_u64().unwrap()).collect();
    assert_eq!(earlier, [11, 10, 9, 8, 7, 6, 5, 4, 3, 1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_fence_a_server_with_scripts_does_not_start() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    server.copies.publish("single", 1, ":");
    assert_eq!(server.choose(0, &[("single", 1)]).await.0, 200);
    let sets = server.own();

    let open = Server::start(Fence::try_out(None)).await;
    let copied = Command::new("cp")
        .arg("-r")
        .arg(&sets)
        .arg(open.own())
        .status();
    assert!(copied.unwrap().success());
    let shown = open.show().await;
    assert_eq!(names(&shown), ["single"]);
    assert_eq!(shown["canChange"], false);
    let refused = open.restart().await.unwrap_err();
    assert!(matches!(&refused, StartError::Refused(why) if why.contains("only in a fence")));
    assert!(!open.is_running());
    assert_eq!(open.choose(1, &[("single", 1)]).await.0, 409);
    assert_eq!(open.choose(1, &[]).await.0, 200);
    open.restart().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_that_cannot_be_read_stops_the_server_until_a_co_admin_chooses() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    server.copies.publish("single", 1, ":");
    assert_eq!(server.choose(0, &[("single", 1)]).await.0, 200);
    for unreadable in [
        "{\"version\": 2, \"current\": 1}",
        "{",
        "{\"version\": 1, \"current\": 7}",
    ] {
        std::fs::write(server.own().join("scripts.json"), unreadable).unwrap();
        let refused = server.restart().await.unwrap_err();
        assert!(matches!(&refused, StartError::Refused(why) if why.contains("is not known")));
        let shown = server.show().await;
        assert_eq!((&shown["set"], names(&shown).len()), (&json!(0), 0));
        let back = Some(json!({"set": 0, "to": 1}));
        let (status, shown) = server.ask(back, "/back").await;
        assert_eq!(status, 200, "{shown}");
        assert_eq!(names(&shown), ["single"]);
        server.restart().await.unwrap();
    }
}

/// The stand-in runs the owner's file if that says that it is shell. It says what the loader
/// would.
#[tokio::test(flavor = "multi_thread")]
async fn an_owners_script_that_fails_in_every_trial_keeps_no_other_out() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    for name in ["single", "helper", "lost"] {
        server.copies.publish(name, 1, ":");
    }
    let own = server.world().with_file_name("scripts/customScripts.lua");
    let owner_has = |shell: &str| std::fs::write(&own, format!("# In shell\n{shell}\n")).unwrap();
    const FAILED: &str = "echo \"[Lerevar] the server's own customScripts.lua failed: ";

    owner_has(&format!("{FAILED}no database\""));
    let (status, shown) = server.choose(0, &[("helper", 1)]).await;
    assert_eq!(status, 200, "{shown}");
    // Something else than before.
    let only_with = |name: &str, not: &str| {
        let there = format!("/lerevar/scripts/custom/{name}.lua");
        format!("[ {not} -f {there} ] && {FAILED}no {name}\" || :")
    };
    owner_has(&only_with("helper", "!"));
    let refusal = async |scripts: &[(&str, u8)]| {
        let (status, refused) = server.choose(1, scripts).await;
        assert_eq!(status, 409, "{refused}");
        assert!(server.is_tidy());
        refused["error"].as_str().unwrap().to_string()
    };
    let error = refusal(&[("single", 1)]).await;
    assert!(
        error.contains("did not fail so before: no helper"),
        "{error}"
    );

    owner_has("echo \"[Lerevar] loading the server's own customScripts.lua\"; exit 3");
    let error = refusal(&[("single", 1)]).await;
    assert!(error.contains("The cause is none of them"), "{error}");

    owner_has(&format!("{FAILED}no database\""));
    server.copies.publish("lost", 1, "exit 3");
    let error = refusal(&[("lost", 1)]).await;
    assert!(error.contains("while lost was starting"), "{error}");
    assert!(error.contains("had failed: no database"), "{error}");
}

/// Keeps its settings as DataManager does: it makes the file with its own defaults if there is
/// none, and takes the one that is there as it is.
fn keeps_a_file(name: &str, defaults: &str) -> String {
    format!(
        "f=server/data/custom/__config_The_{name}.json\n\
         echo '[Lerevar] settings of {name}: The_{name}'\n\
         [ -f $f ] || echo '{defaults}' > $f\n\
         echo \"{name} has $(tr -d ' \\n' < $f)\""
    )
}

impl Server {
    async fn settings_of(&self, name: &str) -> Value {
        let (status, settings) = self.ask(None, &format!("/{name}/settings")).await;
        assert_eq!(status, 200, "{settings}");
        settings
    }

    /// Each entry as its key, its value and the version's own.
    async fn values_of(&self, name: &str) -> Value {
        let settings = self.settings_of(name).await;
        let entries = settings["entries"].as_array().unwrap().iter();
        entries
            .map(|entry| json!([entry["key"], entry["value"], entry["default"]]))
            .collect()
    }

    async fn set(&self, seen: u32, name: &str, version: u8, settings: Value) -> (u16, Value) {
        let script = json!({
            "name": name, "source": SOURCE, "commit": commit(version), "settings": settings,
        });
        let change = json!({"set": seen, "scripts": [script]});
        let _turn = TURN.lock().await;
        self.ask(Some(change), "").await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_settings_file_goes_from_version_to_version_with_what_was_changed() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    let first = r#"{"price":1,"rank":1,"old":1}"#;
    server
        .copies
        .publish("shop", 1, &keeps_a_file("shop", first));
    let (status, shown) = server.set(0, "shop", 1, json!({"/price": 5})).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["scripts"][0]["settings"], "file");
    let file = server.world().join("custom/__config_The_shop.json");
    // Not before the game is started with it.
    assert!(!file.exists());
    let expected = json!([["/old", 1, 1], ["/price", 5, 1], ["/rank", 1, 1]]);
    assert_eq!(server.values_of("shop").await, expected);
    server.restart().await.unwrap();
    server
        .until_the_game_says(r#"shop has {"price":5,"rank":1,"old":1}"#)
        .await;

    // Somebody sets something in the game, and then there is a new version.
    std::fs::write(&file, r#"{"price":5,"rank":3,"old":2}"#).unwrap();
    assert_eq!(server.values_of("shop").await[2], json!(["/rank", 3, 1]));
    // It ends the server when it does not find what it looks for.
    let second = keeps_a_file("shop", r#"{"price":2,"rank":2,"new":7}"#);
    let second = format!("{second}\ngrep -q new $f || exit 134");
    server.copies.publish("shop", 2, &second);
    let (status, shown) = server.set(1, "shop", 2, json!({})).await;
    assert_eq!(status, 200, "{shown}");
    let settings = server.settings_of("shop").await;
    assert_eq!(settings["dropped"], json!(["/old"]));
    let expected = json!([["/new", 7, 7], ["/price", 5, 2], ["/rank", 3, 2]]);
    assert_eq!(server.values_of("shop").await, expected);

    // Another choice before the restart, and something that is set in the game meanwhile.
    let (status, shown) = server.set(2, "shop", 2, json!({"/new": 8})).await;
    assert_eq!(status, 200, "{shown}");
    std::fs::write(&file, r#"{"price":6,"rank":3,"old":2}"#).unwrap();
    server.restart().await.unwrap();
    server
        .until_the_game_says(r#"shop has {"price":6,"rank":3,"new":8}"#)
        .await;

    // It is the script's from then on.
    std::fs::write(&file, r#"{"price":6,"rank":4,"new":8}"#).unwrap();
    server.restart().await.unwrap();
    server
        .until_the_game_says(r#"shop has {"price":6,"rank":4,"new":8}"#)
        .await;

    // The first choice again, with its settings.
    let (status, shown) = server.ask(Some(json!({"set": 3, "to": 1})), "/back").await;
    assert_eq!(status, 200, "{shown}");
    server.restart().await.unwrap();
    let expected = json!([["/old", 1, 1], ["/price", 5, 1], ["/rank", 1, 1]]);
    assert_eq!(server.values_of("shop").await, expected);
    assert!(server.is_tidy());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_constant_in_a_script_is_changed_in_what_runs_and_kept_for_the_next_version() {
    let Some(fence) = fence() else { return };
    let server = Server::start(fence).await;
    server.copies.publish("shop", 1, &shell_and_lua(1));
    server.copies.publish("shop", 2, &shell_and_lua(2));
    let (status, refused) = server
        .set(0, "shop", 1, json!({"price": "1; exit 1"}))
        .await;
    assert_eq!(status, 400, "{refused}");
    let (status, refused) = server.set(0, "shop", 1, json!({"/price": 5})).await;
    assert_eq!(status, 400, "{refused}");
    let (status, shown) = server.set(0, "shop", 1, json!({"price": 5})).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["scripts"][0]["settings"], "constants");
    assert_eq!(server.values_of("shop").await, json!([["price", 5, 1]]));
    let settings = server.settings_of("shop").await;
    assert_eq!(settings["entries"][0]["explanation"], "What it costs");

    let (status, shown) = server.set(1, "shop", 2, json!({})).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(server.values_of("shop").await, json!([["price", 5, 2]]));
    server.restart().await.unwrap();
    server.until_the_game_says("shop is a price = 5 --").await;

    let (_, shown) = server.set(2, "shop", 2, json!({"price": null})).await;
    assert_eq!(
        server.values_of("shop").await,
        json!([["price", 2, 2]]),
        "{shown}"
    );
    assert_eq!(server.ask(None, "/other/settings").await.0, 404);

    // Also when the owner takes the approval of its source back. Its version stays then.
    server.copies.withdraw();
    let (status, shown) = server.set(3, "shop", 2, json!({"price": 6})).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(server.values_of("shop").await, json!([["price", 6, 2]]));
    let (status, shown) = server.set(4, "shop", 1, json!({})).await;
    assert_eq!(status, 404, "{shown}");
}

/// A comment and a constant to Lua. The shell prints the line of the constant.
fn shell_and_lua(price: u8) -> String {
    format!(
        "--[[ 2> /dev/null; echo \"shop is a $(grep '^price' /lerevar/scripts/custom/shop.lua)\"\n\
         : ]]\n\n\
         price = {price} -- What it costs\n"
    )
}

const HELPER: &str = r#"
local helper = {}
function helper.greet() return "greetings from the helper" end
print("the helper is loaded")
return helper
"#;

const NEEDY: &str = r#"
assert(require("custom/helper") == helper and require("custom.helper") == helper)
customEventHooks.registerHandler("OnServerPostInit", function(status, more)
    assert(status.validDefaultHandler and more == nil)
    print(helper.greet())
end)
customCommandHooks.registerCommand("greet", function() end)
"#;

/// The loader in the server that it is for. `LEREVAR_TES3MP` is the folder of a TES3MP 0.8.1
/// for Linux, of which a copy is used.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a TES3MP 0.8.1 at $LEREVAR_TES3MP"]
async fn the_real_server_loads_scripts_and_names_the_one_that_fails() {
    let real = std::env::var_os("LEREVAR_TES3MP").expect("$LEREVAR_TES3MP is set");
    let fence = fence().expect("there is a fence");
    let server = Server::start_with(fence, Some(real.into())).await;
    let world = server.world().join("world/world.json");
    server.copies.publish("helper", 1, HELPER);
    server.copies.publish("needy", 1, NEEDY);
    let (status, shown) = server.choose(0, &[("needy", 1)]).await;
    assert_eq!(status, 200, "{shown}");
    assert!(!world.exists());
    server.restart().await.unwrap();
    server
        .until_the_game_says("greetings from the helper")
        .await;
    server
        .until_the_game_says("the owner's scripts are here")
        .await;
    server
        .until_the_game_says("[Lerevar] all scripts started")
        .await;
    let events = server.host.journal.events();
    let loaded = events
        .iter()
        .filter(|(_, event)| event["line"] == "the helper is loaded");
    assert_eq!(loaded.count(), 1);

    for (lua, error) in [
        ("this is no Lua", "broken.lua:1: '=' expected"),
        (
            "local a = nil\nreturn a.b",
            "broken failed: /lerevar/scripts/custom/broken.lua:2: ",
        ),
        (
            "customEventHooks.registerHandler('OnServerPostInit', function() nothing() end)",
            "broken failed: /lerevar/scripts/custom/broken.lua:1: ",
        ),
        ("tes3mp.StopServer(1)", "while broken was starting"),
        ("while true do end", "broken did not come to an end"),
        (
            "customEventHooks.registerHandler('OnServerInit', function() while true do end end)",
            "broken did not come to an end",
        ),
        (
            "while true do print('again and again') end",
            "broken printed without an end",
        ),
    ] {
        server.copies.publish("broken", 1, lua);
        let (status, refused) = server.choose(1, &[("needy", 1), ("broken", 1)]).await;
        let _ = writeln!(
            std::io::stderr(),
            "{lua}\n    {status} {}",
            refused["error"]
        );
        assert_eq!(status, 409, "{lua}: {refused}");
        assert!(
            refused["error"].as_str().unwrap().contains(error),
            "{lua}: {refused}"
        );
        assert!(server.is_tidy());
    }
    assert!(server.is_running());
}

/// Like the script of that name, in what it does with settings.
const DATA_MANAGER: &str = r#"
DataManager = {}
function DataManager.loadConfiguration(name, default)
    local path = "custom/__config_" .. name .. ".json"
    local config = jsonInterface.load(path) or default
    jsonInterface.save(path, config)
    return config
end
return DataManager
"#;

const SHOP: &str = r#"
local color = "red" -- Of what it says
local config = DataManager.loadConfiguration("The Shop", {price = 1, names = {"a"}, deep = {on = true}})
print("the shop: " .. config.price .. config.names[1] .. tostring(config.deep.on))
"#;

/// As above.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a TES3MP 0.8.1 at $LEREVAR_TES3MP"]
async fn the_real_server_tells_where_a_script_keeps_its_settings() {
    let real = std::env::var_os("LEREVAR_TES3MP").expect("$LEREVAR_TES3MP is set");
    let fence = fence().expect("there is a fence");
    let server = Server::start_with(fence, Some(real.into())).await;
    server.copies.publish("DataManager", 1, DATA_MANAGER);
    server.copies.publish("shop", 1, SHOP);
    let settings = json!({"/price": 7.5, "/names": ["é \"b\""]});
    let script = |name: &str, settings: Value| json!({"name": name, "source": SOURCE, "commit": commit(1), "settings": settings});
    let scripts = [script("DataManager", json!({})), script("shop", settings)];
    let change = json!({"set": 0, "scripts": scripts});
    let (status, shown) = server.ask(Some(change), "").await;
    assert_eq!(status, 200, "{shown}");
    let expected = json!([
        ["/deep/on", true, true],
        ["/names", ["é \"b\""], ["a"]],
        ["/price", 7.5, 1]
    ]);
    assert_eq!(server.values_of("shop").await, expected);
    server.restart().await.unwrap();
    server.until_the_game_says("the shop: 7.5é \"b\"true").await;
    assert_eq!(server.values_of("shop").await, expected);
}

/// A folder that is gone after the test.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let name = format!("lerevar-opened-{}", uuid::Uuid::new_v4());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir(&folder).unwrap();
        Self(folder)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const CONTENT: &str = "the owner's script is content";

/// What an owner's script may do that no trial lets it: reach a database, and write into a
/// folder that the fence opens.
fn needs_what_no_trial_has(port: u16, folder: &Path) -> [String; 2] {
    let [high, low] = port.to_be_bytes();
    let reach = format!(
        r#"
local ffi = require("ffi")
ffi.cdef[[
    int socket(int, int, int);
    int connect(int, const void *, unsigned int);
    char *strerror(int);
]]
local address = ffi.new("unsigned char[16]", {{2, 0, {high}, {low}, 127, 0, 0, 1}})
local socket = ffi.C.socket(2, 1, 0)
local answer = socket >= 0 and ffi.C.connect(socket, address, 16)
if answer ~= 0 then
    error("no database: " .. ffi.string(ffi.C.strerror(ffi.errno())))
end
print("{CONTENT}")
"#
    );
    let write = format!(
        r#"
local file = assert(io.open("{}/statistics.txt", "w"))
file:write("nobody yet")
file:close()
print("{CONTENT}")
"#,
        folder.display()
    );
    [reach, write]
}

/// As above.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a TES3MP 0.8.1 at $LEREVAR_TES3MP"]
async fn the_real_server_takes_scripts_beside_an_owners_that_no_trial_can_run() {
    let real = std::env::var_os("LEREVAR_TES3MP").expect("$LEREVAR_TES3MP is set");
    let database = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let opened = Scratch::new();
    let fence = Fence::try_out(Some(FenceSettings {
        write: vec![opened.0.clone()],
        tcp: true,
    }));
    let server = Server::start_with(fence, Some(real.into())).await;
    server.copies.publish("helper", 1, HELPER);
    let own = server.world().with_file_name("scripts/customScripts.lua");
    let port = database.local_addr().unwrap().port();
    let mut seen = 0;
    for lua in needs_what_no_trial_has(port, &opened.0) {
        let later =
            format!("customEventHooks.registerHandler('OnServerPostInit', function() {lua} end)");
        for lua in [lua, later] {
            let content = format!("{CONTENT} {seen}");
            std::fs::write(&own, lua.replace(CONTENT, &content)).unwrap();
            let (status, shown) = server.choose(seen, &[("helper", 1)]).await;
            assert_eq!(status, 200, "{lua}: {shown}");
            seen += 1;
            // It has both in the game.
            server.restart().await.unwrap();
            server.until_the_game_says(&content).await;
        }
    }

    for (lua, error) in [
        (
            "while true do end",
            "customScripts.lua did not come to an end",
        ),
        ("tes3mp.StopServer(1)", "customScripts.lua was starting"),
    ] {
        std::fs::write(&own, lua).unwrap();
        let (status, refused) = server.choose(seen, &[("helper", 1)]).await;
        assert_eq!(status, 409, "{lua}: {refused}");
        let refused = refused["error"].as_str().unwrap();
        assert!(refused.contains("The cause is none of them"), "{refused}");
        assert!(refused.contains(error), "{refused}");
    }

    std::fs::write(&own, "require('custom.helper')").unwrap();
    let (status, shown) = server.choose(seen, &[("helper", 1)]).await;
    assert_eq!(status, 200, "{shown}");
    server.copies.publish("single", 1, "print('alone')");
    let (status, refused) = server.choose(seen + 1, &[("single", 1)]).await;
    assert_eq!(status, 409, "{refused}");
    let refused = refused["error"].as_str().unwrap();
    assert!(
        refused.contains("module 'custom.helper' not found"),
        "{refused}"
    );
}
