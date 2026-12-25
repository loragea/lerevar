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

const STAND_IN: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo "LUA_PATH is $LUA_PATH"
scripts=/lerevar/scripts/lerevarScripts.lua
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
                .replace("port = 25565", &format!("port = {port}"))
                .replace("password =", "password = swordfish")
                .replace("enabled = true", "enabled = false");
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
        // One after the other, as this many hosts never are on one machine.
        static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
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
