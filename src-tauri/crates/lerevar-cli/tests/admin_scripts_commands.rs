//! `lerevar-cli admin scripts …` against a stand-in for a host, which takes what it is sent
//! and says what it has. A real one needs a TES3MP and a fence for that.

use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser as _;
use lerevar_cli::cli::{Cli, Command};
use lerevar_core::lerevar_server::{serve, try_bind};
use serde_json::{json, Value};

const SOURCE: &str = "https://example.org/scripts";

fn commit(letter: &str) -> String {
    letter.repeat(40)
}

/// What the host says of the server, and what it was sent.
struct Host {
    has: Value,
    sources: Value,
    sent: Vec<(&'static str, Value)>,
    /// What the next change is refused with.
    refuses: Option<(StatusCode, &'static str)>,
}

type Shared = Arc<Mutex<Host>>;
type Answer = (StatusCode, Json<Value>);

fn script(name: &str, letter: &str, needed_by: &[&str]) -> Value {
    json!({"name": name, "source": SOURCE, "path": format!("{name}.lua"),
        "commit": commit(letter), "date": "2022-04-02T10:00:00Z", "tag": null,
        "about": format!("What {name} does."), "neededBy": needed_by,
        "addedUnasked": !needed_by.is_empty(), "newer": 0, "sourceApproved": true,
        "settings": "constants"})
}

fn offered(name: &str, brings: &[&str], lacks: &[&str]) -> Value {
    json!({"recipe": {"name": name, "source": SOURCE, "path": format!("{name}.lua"),
            "place": format!("{name}.lua"), "module": format!("custom.{name}"),
            "about": format!("What {name} does.")},
        "version": {"commit": commit("a"), "date": "2022-04-02T10:00:00Z", "tag": null,
            "message": "Fix it", "tried": true},
        "brings": brings, "lacks": lacks})
}

fn host(scripts: Value) -> Host {
    Host {
        has: json!({"canChange": true, "cannotChangeBecause": null, "set": 7,
            "waitForRestart": false, "ownFiles": 0, "scripts": scripts,
            "earlier": [{"set": 6, "at": "2026-12-24T20:00:00Z", "by": "ada",
                "scripts": ["bank"]}],
            "problem": null, "worldCopies": [], "worldCopyProblem": null}),
        sources: json!({"sources": [{"address": SOURCE, "state": "ready", "fetchedAt": null,
            "error": null, "scripts": [offered("bank", &[], &[]),
                offered("housing", &["furniture"], &[]), offered("marks", &["data"], &["data"])]}]}),
        sent: Vec::new(),
        refuses: None,
    }
}

/// Takes a change without looking at it, but for what the CLI has to know of the host: it
/// adds what is needed.
fn take(shared: &Shared, route: &'static str, body: Value) -> Answer {
    let mut host = shared.lock().unwrap();
    host.sent.push((route, body.clone()));
    if let Some((status, error)) = host.refuses.take() {
        return (status, Json(json!({"error": error})));
    }
    if let Some(chosen) = body["scripts"].as_array() {
        let name = |one: &Value| one["name"].as_str().unwrap().to_string();
        let mut now: Vec<_> = chosen
            .iter()
            .map(|one| script(&name(one), &one["commit"].as_str().unwrap()[..1], &[]))
            .collect();
        let has = |now: &[Value], what: &str| now.iter().any(|one| name(one) == what);
        if has(&now, "housing") && !has(&now, "furniture") {
            now.insert(0, script("furniture", "f", &["housing"]));
        } else if !has(&now, "housing") {
            now.retain(|one| name(one) != "furniture");
        }
        host.has["scripts"] = json!(now);
    }
    host.has["waitForRestart"] = json!(true);
    (StatusCode::OK, Json(host.has.clone()))
}

fn recipe(name: &str, needs: &[&str]) -> Value {
    json!({"name": name, "source": SOURCE, "path": format!("{name}.lua"),
        "place": format!("{name}.lua"), "module": format!("custom.{name}"),
        "needs": needs, "data": [], "config": {}, "about": format!("What {name} does.")})
}

async fn found(Query(asked): Query<Vec<(String, String)>>) -> Answer {
    let asked: Vec<_> = asked
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let script = |name: &str, recipe: Value, question: Value| {
        json!({"name": name, "file": format!("{name}.lua"), "forVersion": null, "recipe": recipe,
            "question": question, "onlyForOthers": false, "notes": []})
    };
    let shop = |needs: &[&str]| script("shop", recipe("shop", needs), Value::Null);
    let menus = script("menus", recipe("menus", &["bank"]), Value::Null);
    let which = json!({"kind": "whichLine"});
    let what = json!({"kind": "whatItNeeds", "maybe": ["menus"], "lacks": ["json2"]});
    let newest = commit("e");
    assert_eq!(
        asked[..2],
        [("source", SOURCE), ("commit", newest.as_str())]
    );
    let scripts = match &asked[2..] {
        [] => json!([
            script("bank", recipe("bank", &[]), Value::Null),
            script("shop", Value::Null, what),
            menus,
            script("tolls", Value::Null, which.clone()),
            script("bad; touch gone", Value::Null, which),
            script("fair", recipe("fair", &["tolls"]), Value::Null)
        ]),
        [("file", "shop.lua"), ("needs", "menus")] => json!([shop(&["menus"]), menus]),
        [("file", "shop.lua"), ("needs", "")] => json!([shop(&[])]),
        [("file", "old.lua")] => json!([script("old", recipe("old", &[]), Value::Null)]),
        _ => {
            let error = json!({"error": format!("Not understood: {asked:?}")});
            return (StatusCode::CONFLICT, Json(error));
        }
    };
    let left_out = json!([{"file": "old.lua", "why": "It is an example."}]);
    let found = json!({"scripts": scripts, "leftOut": left_out, "cut": false});
    (StatusCode::OK, Json(found))
}

/// A server at the host's own address, and the same as `friday`.
fn routes(shared: Shared) -> Router {
    let server = || {
        Router::new()
            .route(
                "/admin/scripts",
                get(|State(host): State<Shared>| async move {
                    Json(host.lock().unwrap().has.clone())
                })
                .post(|State(host): State<Shared>, Json(body): Json<Value>| async move {
                    take(&host, "scripts", body)
                }),
            )
            .route(
                "/admin/scripts/back",
                post(|State(host): State<Shared>, Json(body): Json<Value>| async move {
                    take(&host, "back", body)
                }),
            )
            .route(
                "/admin/scripts/dismiss",
                post(|State(host): State<Shared>| async move { take(&host, "dismiss", json!({})) }),
            )
            .route(
                "/admin/scripts/bank/settings",
                get(|| async {
                    Json(json!({"kind": "constants", "dropped": ["old"], "entries": [
                        {"key": "days", "value": 3, "default": 7,
                            "explanation": "How long it lasts."},
                        {"key": "greeting", "value": "Welcome", "default": "Welcome",
                            "explanation": null}]}))
                }),
            )
    };
    let host =
        Router::new()
            .route(
                "/admin/script-sources",
                get(|State(host): State<Shared>| async move {
                    Json(host.lock().unwrap().sources.clone())
                }),
            )
            .route(
                "/admin/script-sources/versions",
                get(|Query(asked): Query<Vec<(String, String)>>| async move {
                    assert_eq!(asked[0], ("source".to_string(), SOURCE.to_string()));
                    let version = |letter: &str, tag: Option<&str>| {
                        json!({"commit": commit(letter), "date": "2020-01-01T00:00:00Z", "tag": tag,
                        "message": "Older", "tried": false})
                    };
                    // The newest version of a script is not that of the whole source.
                    let newest = if asked[1].1.is_empty() { "e" } else { "a" };
                    Json(json!([version(newest, None), version("b", Some("1.2"))]))
                }),
            )
            .route("/admin/script-sources/found", get(found));
    host.route("/ping", get(|| async {}))
        .merge(server())
        .nest("/friday", server())
        .with_state(shared)
}

struct Stand {
    host: Shared,
    port: u16,
}

impl Stand {
    async fn with(host: Host) -> Self {
        let host = Arc::new(Mutex::new(host));
        let listener = try_bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve(listener, routes(host.clone())));
        Self { host, port }
    }

    /// What a person sees who writes `line` behind `lerevar-cli admin … scripts`.
    async fn scripts(&self, line: &[&str]) -> Result<String, String> {
        let address = format!("http://127.0.0.1:{}", self.port);
        let to = ["lerevar-cli", "admin", "--host", &address];
        let line = to
            .iter()
            .chain(&["--token", "a token", "scripts"])
            .chain(line);
        let Command::Admin(command) = Cli::try_parse_from(line)
            .map_err(|error| error.to_string())?
            .command
        else {
            unreachable!()
        };
        let client = lerevar_cli::admin::connect(&command.options).await?;
        let mut out = Vec::new();
        lerevar_cli::admin::run(&client, &command.options, &command.action, &mut out).await?;
        Ok(String::from_utf8(out).unwrap())
    }

    fn sent(&self) -> Vec<(&'static str, Value)> {
        std::mem::take(&mut self.host.lock().unwrap().sent)
    }

    fn refuse_with(&self, status: StatusCode, error: &'static str) {
        self.host.lock().unwrap().refuses = Some((status, error));
    }
}

fn choice(name: &str, letter: &str) -> Value {
    json!({"name": name, "source": SOURCE, "commit": commit(letter)})
}

#[tokio::test]
async fn adding_a_script_sends_the_whole_choice_and_says_what_came_along() {
    let stand = Stand::with(host(json!([script("bank", "b", &[])]))).await;
    let text = stand.scripts(&["add", "housing"]).await.unwrap();
    let whole = json!({"set": 7, "scripts": [choice("bank", "b"), choice("housing", "a")]});
    assert_eq!(stand.sent(), [("scripts", whole)]);
    assert!(text.contains("housing is added: 2022-04-02"), "{text}");
    assert!(
        text.contains("Also added, since it needs them: furniture\n"),
        "{text}"
    );
    // From when it counts, and how to bring that about.
    assert!(text.contains("next start on"), "{text}");
    let restart = format!(
        "lerevar-cli admin --host http://127.0.0.1:{} restart\n",
        stand.port
    );
    assert!(text.contains(&restart), "{text}");

    let again = stand.scripts(&["add", "housing"]).await.unwrap_err();
    assert!(again.contains("already"), "{again}");
    // Its settings and its place among the needed ones are the host's to remember.
    let text = stand.scripts(&["add", "bank", "--version", "1.2"]).await;
    assert!(text.unwrap_err().contains("already"));
    let text = stand
        .scripts(&["add", "bank", "--version", "aaaaaaa"])
        .await;
    assert!(text.unwrap().contains("bank now has this version"));
    let sent = &stand.sent()[0].1["scripts"];
    assert_eq!(sent.as_array().unwrap().len(), 3);
    assert_eq!(sent[2], choice("bank", "a"));
}

#[tokio::test]
async fn a_script_that_lerevar_does_not_know_is_sent_with_its_recipe() {
    let stand = Stand::with(host(json!([]))).await;
    let from = ["--source", SOURCE];
    let text = stand.scripts(&["available", from[0], from[1]]).await;
    let text = text.unwrap();
    for says in [
        "It may need menus. It uses json2",
        "scripts add tolls --source https://example.org/scripts --line",
        "old.lua  It is an example.",
        "Nobody at Lerevar has tried",
    ] {
        assert!(text.contains(says), "{says}: {text}");
    }
    // This one is on Lerevar's list.
    assert!(!text.contains("What bank does"), "{text}");

    let new = |name: &str, needs: &[&str]| {
        json!({"name": name, "source": SOURCE, "commit": commit("a"),
            "recipe": recipe(name, needs)})
    };
    let add = |line: &[&'static str]| {
        let line: Vec<_> = ["add"].iter().chain(line).chain(&from).copied().collect();
        let stand = &stand;
        async move {
            let said = stand.scripts(&line).await;
            (said, stand.sent())
        }
    };
    // The host adds the bank itself, as Lerevar knows it.
    let (said, sent) = add(&["shop", "--needs", "menus"]).await;
    said.unwrap();
    let scripts = json!([new("shop", &["menus"]), new("menus", &["bank"])]);
    assert_eq!(sent[0].1["scripts"], scripts);

    stand.host.lock().unwrap().has["scripts"] = json!([]);
    let (said, sent) = add(&["shop", "--needs", ""]).await;
    said.unwrap();
    assert_eq!(sent[0].1["scripts"], json!([new("shop", &[])]));

    stand.host.lock().unwrap().has["scripts"] = json!([]);
    let (said, sent) = add(&["old", "--file", "old.lua", "--version", "1.2"]).await;
    said.unwrap();
    assert_eq!(sent[0].1["scripts"][0]["commit"], commit("b"));

    for (line, says) in [
        (&["shop"][..], "--needs"),
        (&["tolls"], "--line"),
        (&["fair"], "scripts add tolls"),
        (&["nothing"], "finds no script"),
        (&["shop", "--file", "old.lua"], "calls this script old"),
    ] {
        let (said, sent) = add(line).await;
        let error = said.unwrap_err();
        assert!(error.contains(says), "{line:?}: {error}");
        assert_eq!(sent, []);
    }
}

#[tokio::test]
async fn what_cannot_be_added_is_not_sent() {
    let stand = Stand::with(host(json!([]))).await;
    for (line, says) in [
        (&["add", "banc"][..], "`scripts available`"),
        (&["add", "Bank"], "there is bank"),
        (&["add", "marks"], "marks needs data"),
        (&["add", "bank", "--version", "2.0"], "no version \"2.0\""),
        (
            &["add", "bank", "--source", "https://example.org"],
            "has not allowed",
        ),
        (&["remove", "bank"], "no script \"bank\""),
        (&["settings", "bank", "set", "days=1"], "no script \"bank\""),
    ] {
        let error = stand.scripts(line).await.unwrap_err();
        assert!(error.contains(says), "{line:?}: {error}");
    }
    stand.host.lock().unwrap().sources = json!({"sources": []});
    let error = stand.scripts(&["add", "bank"]).await.unwrap_err();
    assert!(
        error.contains("lerevar-host scripts approve --suggested"),
        "{error}"
    );
    let why = "There is no fence.";
    stand.host.lock().unwrap().has["canChange"] = json!(false);
    stand.host.lock().unwrap().has["cannotChangeBecause"] = json!(why);
    let error = stand.scripts(&["add", "bank"]).await.unwrap_err();
    assert!(error.contains(why), "{error}");
    assert_eq!(stand.sent(), []);
}

#[tokio::test]
async fn a_script_goes_with_what_needs_it() {
    let furniture = script("furniture", "f", &["housing"]);
    let has = json!([
        furniture,
        script("housing", "a", &[]),
        script("bank", "b", &[])
    ]);
    let stand = Stand::with(host(has.clone())).await;
    let text = stand.scripts(&["remove", "furniture"]).await.unwrap();
    let whole = json!({"set": 7, "scripts": [choice("bank", "b")]});
    assert_eq!(stand.sent(), [("scripts", whole)]);
    assert!(text.contains("So is what needs it: housing\n"), "{text}");
    assert!(text.contains("done to the world stays"), "{text}");

    let stand = Stand::with(host(has)).await;
    let text = stand.scripts(&["remove", "housing"]).await.unwrap();
    assert!(
        text.contains("nothing needs any more: furniture\n"),
        "{text}"
    );
}

#[tokio::test]
async fn a_change_that_fails_says_what_became_of_it() {
    let stand = Stand::with(host(json!([]))).await;
    stand.refuse_with(StatusCode::CONFLICT, "bank failed: bank.lua:3: no");
    let error = stand.scripts(&["add", "bank"]).await.unwrap_err();
    assert!(error.contains("bank failed: bank.lua:3: no"), "{error}");
    assert!(error.contains("keeps the scripts that it has"), "{error}");
    stand.refuse_with(StatusCode::PRECONDITION_FAILED, "It is 8 now.");
    let error = stand.scripts(&["add", "bank"]).await.unwrap_err();
    assert!(error.contains("Somebody else"), "{error}");
    assert!(!error.contains("staged"), "{error}");
}

#[tokio::test]
async fn an_earlier_choice_comes_back_also_where_nothing_can_be_changed() {
    let mut without_a_fence = host(json!([script("bank", "b", &[])]));
    without_a_fence.has["canChange"] = json!(false);
    let stand = Stand::with(without_a_fence).await;
    let text = stand.scripts(&["back"]).await.unwrap();
    assert!(text.contains("The choice 6 is back"), "{text}");
    stand.scripts(&["back", "3"]).await.unwrap();
    let back = |to: u32| ("back", json!({"set": 7, "to": to}));
    assert_eq!(stand.sent(), [back(6), back(3)]);
    stand.host.lock().unwrap().has["earlier"] = json!([]);
    let error = stand.scripts(&["back"]).await.unwrap_err();
    assert!(error.contains("no earlier choice"), "{error}");
    assert_eq!(stand.sent(), []);
}

#[tokio::test]
async fn nobody_goes_back_to_what_stopped_the_game_without_saying_so() {
    let mut crashed = host(json!([script("bank", "b", &[])]));
    let earlier = |set: u32, stopped: bool| {
        json!({"set": set, "at": "2026-12-24T20:00:00Z", "by": "ada", "scripts": ["bank"],
            "stoppedTheGame": stopped})
    };
    crashed.has["earlier"] = json!([earlier(6, true), earlier(5, false), earlier(4, true)]);
    crashed.has["problem"] = json!({"script": "bank", "error": "no", "at": "2026-12-24T21:04:05Z"});
    let stand = Stand::with(crashed).await;
    let text = stand.scripts(&[]).await.unwrap();
    assert!(
        text.contains("by ada: bank (stopped the game)\n    5  "),
        "{text}"
    );
    assert!(text.contains("by ada: bank\n    4  "), "{text}");
    stand.scripts(&["back"]).await.unwrap();
    stand.scripts(&["back", "6"]).await.unwrap();
    let back = |to: u32| ("back", json!({"set": 7, "to": to}));
    assert_eq!(stand.sent(), [back(5), back(6)]);

    stand.host.lock().unwrap().has["earlier"] = json!([earlier(6, true)]);
    let error = stand.scripts(&["back"]).await.unwrap_err();
    assert!(error.contains("scripts back <number>"), "{error}");
    assert_eq!(stand.sent(), []);
    let text = stand.scripts(&[]).await.unwrap();
    assert!(!text.contains("scripts back\n"), "{text}");
}

#[tokio::test]
async fn going_back_leaves_out_what_the_owner_has_withdrawn() {
    let mut withdrawn = host(json!([script("bank", "b", &[])]));
    let earlier = |set: u32, why: Option<&str>| {
        json!({"set": set, "at": "2026-12-24T20:00:00Z", "by": "ada", "scripts": ["bank"],
            "cannotGoBackBecause": why})
    };
    withdrawn.has["earlier"] = json!([earlier(6, Some("Not allowed.")), earlier(5, None)]);
    let stand = Stand::with(withdrawn).await;
    let text = stand.scripts(&[]).await.unwrap();
    assert!(
        text.contains("bank\n        Not allowed.\n    5  "),
        "{text}"
    );
    stand.scripts(&["back"]).await.unwrap();
    assert_eq!(stand.sent(), [("back", json!({"set": 7, "to": 5}))]);
}

#[tokio::test]
async fn a_script_that_stopped_the_game_is_shown_with_what_to_do() {
    let mut stopped = host(json!([script("bank", "b", &[])]));
    stopped.has["problem"] = json!({"script": "bank", "error": "bank.lua:3: \u{1b}[2Jno",
        "at": "2026-12-24T21:04:05Z"});
    let stand = Stand::with(stopped).await;
    let text = stand.scripts(&[]).await.unwrap();
    let first = "The game stopped at 2026-12-24 21:04 UTC because of bank:\n    bank.lua:3: [2Jno";
    assert!(text.starts_with(first), "{text}");
    for command in [
        "scripts remove bank\n",
        "scripts back\n",
        "restart\n",
        "scripts dismiss\n",
    ] {
        assert!(text.contains(command), "{text}");
    }
    assert!(
        text.contains("6  2026-12-24 20:00 UTC by ada: bank\n"),
        "{text}"
    );
    stand.scripts(&["dismiss"]).await.unwrap();
    assert_eq!(stand.sent(), [("dismiss", json!({}))]);
}

/// The co-admin copies the commands into a shell, and a hijacked host chose this name.
#[tokio::test]
async fn no_command_has_a_name_in_it_that_a_shell_would_run() {
    let mut stopped = host(json!([script("bank", "b", &[])]));
    stopped.has["problem"] = json!({"script": "bank; touch gone", "error": "no",
        "at": "2026-12-24T21:04:05Z"});
    let stand = Stand::with(stopped).await;
    let text = stand.scripts(&[]).await.unwrap();
    assert!(text.contains("because of bank; touch gone:\n"), "{text}");
    for command in text.lines().filter(|line| line.contains("lerevar-cli ")) {
        assert!(!command.contains(';'), "{command}");
    }
    assert!(text.contains("scripts back\n"), "{text}");
    let line = ["available", "--source", SOURCE];
    let text = stand.scripts(&line).await.unwrap();
    assert!(text.contains("bad; touch gone"), "{text}");
    let mut commands = text.lines().filter(|line| line.contains("scripts add "));
    assert!(commands.all(|line| !line.contains(';')), "{text}");
}

/// A server with scripts does not start on a host that has lost its fence.
#[tokio::test]
async fn all_scripts_can_be_taken_out_where_nothing_can_be_changed() {
    let mut without_a_fence = host(json!([script("bank", "b", &[]), script("notes", "c", &[])]));
    let why = "There is no fence.";
    without_a_fence.has["canChange"] = json!(false);
    without_a_fence.has["cannotChangeBecause"] = json!(why);
    let stand = Stand::with(without_a_fence).await;
    let text = stand.scripts(&[]).await.unwrap();
    assert!(text.contains("scripts remove --all\n"), "{text}");
    let error = stand.scripts(&["remove", "bank"]).await.unwrap_err();
    assert!(error.contains(why) && error.contains("--all"), "{error}");
    assert_eq!(stand.sent(), []);

    let text = stand.scripts(&["remove", "--all"]).await.unwrap();
    assert_eq!(
        stand.sent(),
        [("scripts", json!({"set": 7, "scripts": []}))]
    );
    assert!(text.contains("taken out: bank, notes\n"), "{text}");
    let error = stand.scripts(&["remove", "--all"]).await.unwrap_err();
    assert!(error.contains("has no scripts"), "{error}");
    for line in [&["remove"][..], &["remove", "bank", "--all"]] {
        assert!(stand.scripts(line).await.is_err(), "{line:?}");
    }
    assert_eq!(stand.sent(), []);
}

#[tokio::test]
async fn settings_are_shown_and_sent_with_their_type() {
    let has = json!([script("bank", "b", &[]), script("notes", "c", &[])]);
    let stand = Stand::with(host(has)).await;
    let text = stand.scripts(&["settings", "bank"]).await.unwrap();
    assert!(
        text.starts_with(
            "days = 3  (it comes with 7)\n    How long it lasts.\ngreeting = Welcome\n"
        ),
        "{text}"
    );
    assert!(text.contains("gone with this one: old\n"), "{text}");
    let set = ["settings", "bank", "set", "days=30", "greeting=Hello there"];
    let text = stand.scripts(&set).await.unwrap();
    let mut bank = choice("bank", "b");
    bank["settings"] = json!({"days": 30, "greeting": "Hello there"});
    let whole = json!({"set": 7, "scripts": [bank, choice("notes", "c")]});
    assert_eq!(stand.sent(), [("scripts", whole)]);
    assert!(text.contains("    days = 30\n"), "{text}");
    let error = stand
        .scripts(&["settings", "bank", "set", "days=soon"])
        .await;
    assert!(error.unwrap_err().contains("days has to be a number"));
    assert_eq!(stand.sent(), []);
}

/// The sources are the host's, at its own address.
#[tokio::test]
async fn a_server_beside_the_first_gets_scripts_from_the_hosts_sources() {
    let stand = Stand::with(host(json!([]))).await;
    let text = stand.scripts(&["available", "--server", "friday"]).await;
    let text = text.unwrap();
    assert!(
        text.starts_with(&format!("{SOURCE}\n  bank\n    What bank does.\n")),
        "{text}"
    );
    assert!(text.contains("tried with TES3MP"), "{text}");
    assert!(
        text.contains("Also adds furniture, which it needs."),
        "{text}"
    );
    assert!(text.contains("not allowed the source of data"), "{text}");
    let text = stand
        .scripts(&["add", "bank", "--server", "friday"])
        .await
        .unwrap();
    let restart = format!(
        "--host http://127.0.0.1:{} --server friday restart\n",
        stand.port
    );
    assert!(text.contains(&restart), "{text}");
    assert_eq!(stand.sent().len(), 1);
    let json = stand.scripts(&["--json"]).await.unwrap();
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["scripts"][0]["name"], "bank");
}

#[tokio::test]
async fn a_host_from_before_scripts_is_said_to_be_older() {
    let listener = try_bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let older = Router::new().route("/ping", get(|| async {}));
    tokio::spawn(serve(listener, older));
    let host = Arc::new(Mutex::new(host(json!([]))));
    let stand = Stand { host, port };
    for line in [&[][..], &["available"], &["add", "bank"], &["dismiss"]] {
        let error = stand.scripts(line).await.unwrap_err();
        assert!(error.contains("older"), "{line:?}: {error}");
    }
}
