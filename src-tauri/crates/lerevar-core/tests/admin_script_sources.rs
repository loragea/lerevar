//! The routes of the approved script sources, as a co-admin's client uses them, against a
//! repository on this machine that stands in for one on the internet.

#![cfg(target_os = "linux")]

mod co_admin_host;

use std::io::Write as _;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use co_admin_host::CoAdminHost;
use lerevar_core::admin::AdminScriptSourceState;
use lerevar_core::admin_client::scripts::{
    fetch_sources, read_changes, read_found, read_sources, read_versions,
};
use lerevar_core::admin_client::{AdminClient, AdminProblemKind};
use lerevar_core::process_manager::{Fence, FenceSettings};
use lerevar_core::server_scripts::sources::ScriptSources;
use lerevar_core::server_scripts::work_out::Answers;

const ADDRESS: &str = "https://github.com/tes3mp-scripts/VisualHarvesting";

fn can_be_tested() -> bool {
    let fence = Fence::try_out(Some(FenceSettings::default()));
    let Some(why) = fence.why_not() else {
        return true;
    };
    assert!(std::env::var_os("CI").is_none(), "{why}");
    // Past the harness, which keeps to itself what a test prints that goes well.
    let _ = writeln!(std::io::stderr(), "SKIPPED, not tested here: {why}");
    false
}

fn publish(folder: &Path, contents: &str) {
    let script = r#"
        [ -d .git ] || git init -q -b main .
        printf %s "$1" > main.lua && git add main.lua && git commit -q -m "Now $1"
    "#;
    std::fs::create_dir_all(folder).unwrap();
    let mut git = Command::new("sh");
    git.args(["-c", script, "sh", contents]).current_dir(folder);
    git.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    for who in ["AUTHOR", "COMMITTER"] {
        git.env(format!("GIT_{who}_NAME"), "Ada");
        git.env(format!("GIT_{who}_EMAIL"), "ada@example.org");
    }
    assert!(git.status().unwrap().success());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_co_admin_reads_the_approved_sources_and_asks_for_news() {
    if !can_be_tested() {
        return;
    }
    let mut sources = None;
    let host = CoAdminHost::start_with(&[], |context, instance| {
        let author = instance.with_file_name("author");
        publish(&author, "1");
        let of_host = ScriptSources::of_host(&instance.join("data"));
        let of_host = Arc::new(of_host.with_stand_in(ADDRESS, &author.join(".git")));
        sources = Some(of_host.clone());
        context.with_script_sources(of_host)
    })
    .await;
    let client = AdminClient::new(&host.address, 0, host.token.clone()).unwrap();
    let none = read_sources(&client).await.unwrap().unwrap();
    assert_eq!(none.sources, []);
    let unknown = read_versions(&client, ADDRESS, "").await.unwrap_err();
    assert_eq!(unknown.kind, AdminProblemKind::Refused);
    assert!(unknown.message.contains("has not approved"), "{unknown}");

    let approving = sources.unwrap();
    let approved = tokio::task::spawn_blocking(move || approving.approve(ADDRESS, None, None));
    approved.await.unwrap().unwrap();
    let source = read_sources(&client)
        .await
        .unwrap()
        .unwrap()
        .sources
        .remove(0);
    assert_eq!(
        (source.address.as_str(), source.state),
        (ADDRESS, AdminScriptSourceState::Ready)
    );
    let offered = &source.scripts[0];
    assert_eq!(offered.recipe.name, "VisualHarvesting");
    assert_eq!(offered.brings, ["DataManager"]);
    assert_eq!(offered.lacks, ["DataManager"]);
    // The one that was tried is not in there, so it is the newest.
    assert_eq!(offered.version.as_ref().unwrap().message, "Now 1");

    publish(&host.root.join("author"), "2");
    // It was asked a moment ago.
    let after = fetch_sources(&client, Some(ADDRESS)).await.unwrap();
    assert_eq!(after.sources[0].state, AdminScriptSourceState::Ready);
    let copies = host.data_dir.join(".lerevar/script-sources");
    let copies = std::fs::read_dir(copies).unwrap().flatten();
    let record = copies
        .map(|copy| copy.path().join("record.json"))
        .find(|path| path.exists());
    let record = record.unwrap();
    let written = std::fs::read_to_string(&record).unwrap();
    std::fs::write(
        &record,
        written.replace("\"triedAt\": \"20", "\"triedAt\": \"19"),
    )
    .unwrap();
    fetch_sources(&client, None).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let versions = loop {
        let versions = read_versions(&client, ADDRESS, "main.lua").await.unwrap();
        if versions.len() == 2 {
            break versions;
        }
        assert!(Instant::now() < deadline, "no news: {versions:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let (new, old) = (&versions[0].commit, &versions[1].commit);
    let changes = read_changes(&client, ADDRESS, "main.lua", old, new)
        .await
        .unwrap();
    assert!(changes.difference.contains("-1\n"), "{changes:?}");
    assert_eq!(changes.versions, versions[..1]);

    let found = read_found(&client, ADDRESS, new, None).await.unwrap();
    // The recipe that Lerevar ships for it.
    let shipped = found.scripts[0].recipe.as_ref();
    assert_eq!(shipped, Some(&source.scripts[0].recipe));
    let mut answers = Answers {
        file: "main.lua".to_string(),
        line: Some("harvest = require(\"custom.harvest & more.main\")".to_string()),
        needs: Some(vec!["DataManager".to_string()]),
    };
    let refused = read_found(&client, ADDRESS, new, Some(&answers)).await;
    let refused = refused.unwrap_err();
    assert_eq!(refused.kind, AdminProblemKind::Conflict);
    assert!(refused.message.contains("With this line"), "{refused}");
    answers.line = Some("harvest = require(\"custom.harvest.main\")".to_string());
    let found = read_found(&client, ADDRESS, new, Some(&answers))
        .await
        .unwrap();
    let recipe = found.scripts[0].recipe.as_ref().unwrap();
    assert_eq!(recipe.module, "custom.harvest.main");
    assert_eq!(recipe.global.as_deref(), Some("harvest"));
    assert_eq!(recipe.needs, ["DataManager"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_two_questions_have_git_read_at_a_time() {
    let mut sources = None;
    let host = CoAdminHost::start_with(&[], |context, instance| {
        let of_host = Arc::new(ScriptSources::of_host(&instance.join("data")));
        sources = Some(of_host.clone());
        context.with_script_sources(of_host)
    })
    .await;
    let sources = sources.unwrap();
    let ask = async |below: &str| {
        let address = format!("{}/admin/script-sources{below}", host.address);
        let asked = reqwest::Client::new().get(address);
        asked.bearer_auth(&host.token).send().await.unwrap()
    };
    let questions = [
        "/versions?source=a&path=",
        "/changes?source=a&path=&from=b&to=c",
        "/found?source=a&commit=b",
    ];
    let first = sources.place_for_a_question().await.unwrap();
    // Of an address that is not approved, so each is over at once.
    for question in questions {
        assert_eq!(ask(question).await.status(), 404, "{question}");
    }
    let second = sources.place_for_a_question().await.unwrap();
    let (one, two, three) = tokio::join!(ask(questions[0]), ask(questions[1]), ask(questions[2]));
    for refused in [one, two, three] {
        assert_eq!(refused.status(), 503);
        assert_eq!(refused.headers()["retry-after"], "10");
        assert!(refused.text().await.unwrap().contains("is busy"));
    }
    assert_eq!(ask("").await.status(), 200);
    drop((first, second));
    assert_eq!(ask(questions[0]).await.status(), 404);
}

/// The desktop app hosts as well, and takes no scripts.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_takes_no_scripts_has_no_sources() {
    let host = CoAdminHost::start(&[]).await;
    let client = AdminClient::new(&host.address, 0, host.token.clone()).unwrap();
    let none = read_sources(&client).await.unwrap().unwrap();
    assert_eq!(none.sources, []);
    let refused = fetch_sources(&client, None).await.unwrap_err();
    assert!(
        refused.message.contains("takes no server scripts"),
        "{refused}"
    );
    let stranger = AdminClient::new(&host.address, 0, "none".to_string()).unwrap();
    let refused = read_sources(&stranger).await.unwrap_err();
    assert_eq!(refused.kind, AdminProblemKind::TokenRefused);
}
