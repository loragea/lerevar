//! The host's copies against repositories that these tests make, among them what somebody
//! would make who wants to do the host harm.
//!
//! Where no fence can be made, `git` is not run and there is nothing to test. The tests then
//! say so, and fail in CI, where they have to run.

use std::io::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::git::{Call, Trouble};
use super::*;

const ADDRESS: &str = "https://example.org/ada/scripts";

struct Host {
    root: PathBuf,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// `None` where nothing can be tested.
fn host(label: &str) -> Option<Host> {
    if let Err(why) = Git::of_the_host() {
        assert!(std::env::var_os("CI").is_none(), "{why}");
        // Past the harness, which keeps to itself what a test prints that goes well.
        let _ = writeln!(std::io::stderr(), "SKIPPED, not tested here: {why}");
        return None;
    }
    let name = format!("lerevar-sources-{label}-{}", std::process::id());
    let root = std::env::temp_dir().canonicalize().unwrap().join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    Some(Host { root })
}

/// The repository of an author, made with whatever git the machine has and no checks.
struct Author {
    repository: PathBuf,
}

impl Author {
    fn git_with(&self, arguments: &[&str], input: &[u8]) -> String {
        let mut git = Command::new("git");
        git.args(["-c", "core.fsync=none"])
            .args(arguments)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("GIT_DIR", &self.repository)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        for who in ["AUTHOR", "COMMITTER"] {
            git.env(format!("GIT_{who}_NAME"), "Ada");
            git.env(format!("GIT_{who}_EMAIL"), "ada@example.org");
        }
        let day = arguments.iter().find_map(|word| word.strip_prefix("day "));
        git.env(
            "GIT_COMMITTER_DATE",
            format!("2024-01-{:0>2}T12:00:00Z", day.unwrap_or("1")),
        );
        git.env("GIT_AUTHOR_DATE", "2020-01-01T12:00:00Z");
        let mut child = git.spawn().unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "git {arguments:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn git(&self, arguments: &[&str]) -> String {
        self.git_with(arguments, b"")
    }

    fn blob(&self, contents: &[u8]) -> String {
        self.git_with(&["hash-object", "-w", "--stdin"], contents)
    }

    /// A folder of what is given as mode, hash and name, whatever that is.
    fn tree(&self, entries: &[(&str, &str, &str)]) -> String {
        let mut raw = Vec::new();
        for (mode, hash, name) in entries {
            raw.extend(format!("{mode} {name}\0").into_bytes());
            let bytes = (0..hash.len()).step_by(2);
            raw.extend(bytes.map(|at| u8::from_str_radix(&hash[at..at + 2], 16).unwrap()));
        }
        self.git_with(
            &["hash-object", "-t", "tree", "--literally", "-w", "--stdin"],
            &raw,
        )
    }

    /// Commits `tree` on top of `parents`, and returns the commit. A message may be "day 5",
    /// and it is committed on that day then.
    fn commit(&self, tree: &str, parents: &[&str], message: &str) -> String {
        let mut arguments = vec!["commit-tree", "-m", message, tree];
        arguments.extend(parents.iter().flat_map(|parent| ["-p", parent]));
        self.git(&arguments)
    }

    fn set(&self, name: &str, commit: &str) {
        self.git(&["update-ref", name, commit]);
    }

    /// One commit more on `main`, with these files and no others.
    fn publish(&self, files: &[(&str, &str)], message: &str) -> String {
        let entries: Vec<_> = files
            .iter()
            .map(|(name, contents)| (*name, self.blob(contents.as_bytes())))
            .collect();
        let mut entries: Vec<_> = entries
            .iter()
            .map(|(name, hash)| ("100644", hash.as_str(), *name))
            .collect();
        entries.sort_by_key(|(_, _, name)| *name);
        let tree = self.tree(&entries);
        let before = self.git(&["for-each-ref", "--format=%(objectname)", "refs/heads/main"]);
        let parents: Vec<_> = Some(before.as_str())
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect();
        let commit = self.commit(&tree, &parents, message);
        self.set("refs/heads/main", &commit);
        commit
    }

    /// A single commit on `main` with whatever `tree` is.
    fn publish_tree(&self, tree: &str) -> String {
        let commit = self.commit(tree, &[], "day 1");
        self.set("refs/heads/main", &commit);
        commit
    }
}

impl Host {
    fn author(&self) -> Author {
        self.author_called("author")
    }

    fn author_called(&self, name: &str) -> Author {
        let author = Author {
            repository: self.root.join(name),
        };
        author.git(&["init", "--quiet", "--bare"]);
        author
    }

    fn sources(&self) -> ScriptSources {
        self.sources_from("author")
    }

    fn sources_from(&self, author: &str) -> ScriptSources {
        ScriptSources::of_host(&self.root.join("host/data"))
            .with_stand_in(ADDRESS, &self.root.join(author))
    }

    fn state(&self) -> AdminScriptSource {
        self.sources().list().unwrap().sources.remove(0)
    }
}

fn refused<T: std::fmt::Debug>(answer: Result<T, SourceProblem>, word: &str) {
    match answer {
        Err(SourceProblem::Refused(why)) => assert!(why.contains(word), "{why}"),
        other => panic!("not refused: {other:?}"),
    }
}

fn is_no_version<T: std::fmt::Debug>(answer: Result<T, SourceProblem>) {
    assert!(
        matches!(answer, Err(SourceProblem::NoSuchVersion(_))),
        "{answer:?}"
    );
}

#[test]
fn a_script_has_the_versions_that_changed_it() {
    let Some(host) = host("versions") else { return };
    let author = host.author();
    let first = author.publish(&[("bank.lua", "return 1\n")], "day 1");
    let other = author.publish(&[("bank.lua", "return 1\n"), ("b.lua", "")], "day 2");
    let second = author.publish(&[("bank.lua", "return 2\n"), ("b.lua", "")], "day 3");
    author.git(&["tag", "-a", "-m", "text", "v2", &second]);
    let sources = host.sources();
    assert_eq!(
        sources
            .approve(&format!("{ADDRESS}.git"), None, None)
            .unwrap(),
        ADDRESS
    );

    let versions = sources.versions(ADDRESS, "bank.lua").unwrap();
    let shown: Vec<_> = versions
        .iter()
        .map(|v| {
            (
                v.commit.as_str(),
                v.date.as_str(),
                v.tag.as_deref(),
                v.message.as_str(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (second.as_str(), "2024-01-03T12:00:00Z", Some("v2"), "day 3"),
            (first.as_str(), "2024-01-01T12:00:00Z", None, "day 1"),
        ]
    );
    assert_eq!(
        sources.version(ADDRESS, &second, "bank.lua").unwrap(),
        versions[0]
    );
    is_no_version(sources.version(ADDRESS, &other, "bank.lua"));
    assert_eq!(sources.newer(ADDRESS, &first, "bank.lua"), 1);
    assert_eq!(sources.newer(ADDRESS, &second, "bank.lua"), 0);
    assert_eq!(sources.versions(ADDRESS, "").unwrap().len(), 3);
    assert!(sources.version(ADDRESS, &other, "").is_ok());

    let file = |commit, path| sources.files(ADDRESS, commit, path).unwrap();
    assert_eq!(file(&first, "bank.lua")[0].contents, b"return 1\n");
    let all: Vec<_> = file(&second, "")
        .into_iter()
        .map(|file| file.path)
        .collect();
    assert_eq!(all, ["b.lua", "bank.lua"]);

    let changes = sources
        .changes(ADDRESS, "bank.lua", &first, &second)
        .unwrap();
    assert_eq!(changes.versions, versions[..1]);
    assert!(
        changes.difference.contains("-return 1\n+return 2\n"),
        "{changes:?}"
    );
    assert!(!changes.cut);
    let state = host.state();
    assert_eq!(
        (state.state, state.error),
        (AdminScriptSourceState::Ready, None)
    );
    assert!(state.fetched_at.is_some());
}

/// Where branches join, git by itself says of a commit that it changed nothing.
#[test]
fn a_version_that_joins_branches_is_one_when_its_files_are_new() {
    let Some(host) = host("joined") else { return };
    let author = host.author();
    let tree = |text: &str| author.tree(&[("100644", &author.blob(text.as_bytes()), "a.lua")]);
    let root = author.commit(&tree("0"), &[], "day 1");
    let (one, two) = (tree("1"), tree("2"));
    let one = author.commit(&one, &[&root], "day 2");
    let other = author.commit(&two, &[&root], "day 3");
    let same = author.commit(&two, &[&one, &other], "day 4");
    let joined = author.commit(&tree("12"), &[&one, &other], "day 5");
    author.set("refs/heads/main", &joined);
    author.set("refs/heads/same", &same);
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    assert!(sources.version(ADDRESS, &joined, "a.lua").is_ok());
    is_no_version(sources.version(ADDRESS, &same, "a.lua"));
    let offered = sources.versions(ADDRESS, "a.lua").unwrap();
    assert!(offered.iter().any(|version| version.commit == joined));
    for version in offered {
        assert_eq!(
            sources.version(ADDRESS, &version.commit, "a.lua"),
            Ok(version)
        );
    }
}

/// A server hands out what strangers propose under the author's address.
#[test]
fn only_the_sources_own_branches_and_tags_have_versions() {
    let Some(host) = host("strangers") else {
        return;
    };
    let author = host.author();
    let own = author.publish(&[("a.lua", "own")], "day 1");
    let tree = author.tree(&[("100644", &author.blob(b"a stranger's"), "a.lua")]);
    let proposed = author.commit(&tree, &[&own], "day 2");
    author.set("refs/pull/1/head", &proposed);
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    // As if it had come along.
    let copy = sources.copy(ADDRESS);
    let (from, to) = (&host.root.join("author"), &copy.repository());
    let mine = Author {
        repository: to.clone(),
    };
    mine.git(&[
        "fetch",
        "-q",
        from.to_str().unwrap(),
        "refs/pull/1/head:refs/new/heads/x",
    ]);

    assert_eq!(sources.versions(ADDRESS, "a.lua").unwrap().len(), 1);
    is_no_version(sources.version(ADDRESS, &proposed, "a.lua"));
    is_no_version(sources.files(ADDRESS, &proposed, "a.lua"));
    is_no_version(sources.changes(ADDRESS, "a.lua", &own, &proposed));
    for commit in [
        "main",
        "refs/new/heads/x",
        "--all",
        &own[..12],
        &"0".repeat(40),
    ] {
        is_no_version(sources.files(ADDRESS, commit, "a.lua"));
    }
    let other = "https://example.org/eve/scripts";
    let answer = sources.files(other, &own, "a.lua");
    assert!(
        matches!(answer, Err(SourceProblem::NotApproved(_))),
        "{answer:?}"
    );
}

#[test]
fn signs_in_a_path_mean_nothing() {
    let Some(host) = host("signs") else { return };
    let author = host.author();
    let one = |name: &str| (name.to_string(), format!("in {name}"));
    let files = ["--output=x", "*.lua", ":(top)a", "a.lua", ":!b"].map(one);
    let files: Vec<_> = files
        .iter()
        .map(|(n, c)| (n.as_str(), c.as_str()))
        .collect();
    let first = author.publish(&files, "day 1");
    let mut changed = files.clone();
    changed[3].1 = "changed";
    let second = author.publish(&changed, "day 2");
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    let versions = |path| {
        let versions = sources.versions(ADDRESS, path).unwrap().into_iter();
        versions.map(|version| version.commit).collect::<Vec<_>>()
    };
    assert_eq!(versions("a.lua"), [second.clone(), first.clone()]);
    for path in ["--output=x", "*.lua", ":(top)a", ":!b"] {
        assert_eq!(versions(path), std::slice::from_ref(&first), "{path}");
        assert!(sources.version(ADDRESS, &first, path).is_ok(), "{path}");
        let changes = sources.changes(ADDRESS, path, &first, &second).unwrap();
        assert_eq!(
            (changes.difference.as_str(), changes.versions.len()),
            ("", 0),
            "{path}"
        );
        // Its name is none that a script may have, so it was found.
        refused(
            sources.files(ADDRESS, &second, path),
            "something else than letters",
        );
    }
    for path in ["../a.lua", "/etc/passwd", "a.lua/", ".git/config", "a\nb"] {
        is_no_version(sources.files(ADDRESS, &second, path));
        is_no_version(sources.versions(ADDRESS, path));
    }
    is_no_version(sources.files(ADDRESS, &second, "missing.lua"));
}

#[test]
fn a_repository_larger_than_allowed_is_not_taken() {
    let Some(host) = host("large") else { return };
    let author = host.author();
    // Nothing that can be made smaller.
    let mut noise = vec![0; 3_000_000];
    getrandom::fill(&mut noise).unwrap();
    let tree = author.tree(&[("100644", &author.blob(&noise), "a.lua")]);
    let commit = author.publish_tree(&tree);
    let sources = host.sources();
    let why = sources.approve(ADDRESS, Some(1), None).unwrap_err().why;
    assert!(
        why.contains("larger than the 1 MB") && why.contains("--limit"),
        "{why}"
    );
    assert_eq!(sources.approvals(), Ok(Vec::new()));
    assert!(!sources.copy(ADDRESS).repository().exists());

    sources.approve(ADDRESS, Some(5), None).unwrap();
    assert_eq!(sources.approvals().unwrap()[0].limit_mb, Some(5));
    assert!(sources.version(ADDRESS, &commit, "a.lua").is_ok());

    // More of it later leaves the copy as it was, and nothing half done.
    getrandom::fill(&mut noise).unwrap();
    let tree = author.tree(&[("100644", &author.blob(&noise), "a.lua")]);
    author.set(
        "refs/heads/main",
        &author.commit(&tree, &[&commit], "day 2"),
    );
    assert!(sources.approve(ADDRESS, None, None).is_err());
    let state = host.state();
    assert_eq!(state.state, AdminScriptSourceState::Failed);
    assert!(state.error.unwrap().contains("larger than the 5 MB"));
    assert_eq!(
        sources.versions(ADDRESS, "a.lua").unwrap()[0].commit,
        commit
    );
    let size = git::size_on_disk(&sources.copy(ADDRESS).repository(), u64::MAX);
    assert!(size < 4_000_000, "{size}");
}

#[test]
fn a_git_that_was_killed_keeps_no_later_one_out() {
    let Some(host) = host("killed") else { return };
    let author = host.author();
    let first = author.publish(&[("a.lua", "1")], "day 1");
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    let repository = sources.copy(ADDRESS).repository();
    let left = [
        "packed-refs.lock",
        "refs/heads/main.lock",
        "objects/pack/tmp_pack_1",
    ];
    for left in left {
        std::fs::write(repository.join(left), "").unwrap();
    }
    let second = author.publish(&[("a.lua", "2")], "day 2");
    sources.approve(ADDRESS, None, None).unwrap();
    let versions = sources.versions(ADDRESS, "a.lua").unwrap();
    let versions: Vec<_> = versions.into_iter().map(|version| version.commit).collect();
    assert_eq!(versions, [second, first]);
    assert!(!left.iter().any(|left| repository.join(left).exists()));
}

/// What the author mends later has to get in, whatever was there in between.
#[test]
fn a_repository_that_was_refused_once_is_taken_when_it_is_mended() {
    let Some(host) = host("mended") else { return };
    let author = host.author();
    let first = author.publish(&[("a.lua", "1")], "day 1");
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    let tags = |what: &str, hash: &str| {
        let lines = (0..5_001).map(|at| format!("{what} refs/tags/t{at}{hash}\n"));
        let lines: String = lines.collect();
        author.git_with(&["update-ref", "--stdin"], lines.as_bytes());
    };
    tags("create", &format!(" {first}"));
    sources.approve(ADDRESS, None, None).unwrap_err();
    let state = host.state().error.unwrap();
    assert!(state.contains("more than 5000 branches"), "{state}");
    tags("delete", "");
    let second = author.publish(&[("a.lua", "2")], "day 2");
    sources.approve(ADDRESS, None, None).unwrap();
    assert!(sources.version(ADDRESS, &second, "a.lua").is_ok());
}

/// It is found to be too large when it is whole, with a branch whose name is no text.
#[test]
fn a_branch_of_any_name_is_taken_away_again() {
    let Some(host) = host("any-name") else { return };
    let author = host.author();
    let first = author.publish(&[("a.lua", "1")], "day 1");
    let sources = host.sources();
    sources.approve(ADDRESS, Some(1), None).unwrap();
    let mut noise = vec![0; 990_000];
    getrandom::fill(&mut noise).unwrap();
    let tree = author.tree(&[("100644", &author.blob(&noise), "a.lua")]);
    let large = author.commit(&tree, &[&first], "day 2");
    let branch = std::ffi::OsStr::from_bytes(b"refs/heads/\xff");
    let branch = author.repository.join(branch);
    std::fs::write(&branch, format!("{large}\n")).unwrap();
    let why = sources.approve(ADDRESS, None, None).unwrap_err().why;
    assert!(why.contains("larger than the 1 MB"), "{why}");
    std::fs::remove_file(&branch).unwrap();
    let second = author.publish(&[("a.lua", "2")], "day 2");
    sources.approve(ADDRESS, None, None).unwrap();
    assert!(sources.version(ADDRESS, &second, "a.lua").is_ok());
}

#[test]
fn a_branch_may_be_called_like_a_file_that_git_leaves() {
    let Some(host) = host("tmp") else { return };
    let author = host.author();
    let commit = author.publish(&[("a.lua", "1")], "day 1");
    author.set("refs/heads/tmp_work", &commit);
    author.git(&["update-ref", "-d", "refs/heads/main"]);
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    assert!(sources.version(ADDRESS, &commit, "a.lua").is_ok());
}

/// A git that a repository got the better of can write to the copy, and nowhere else. The
/// host must not do it for it.
#[test]
fn a_link_in_a_copy_leads_the_host_to_no_other_files() {
    let Some(host) = host("links") else { return };
    let author = host.author();
    author.publish(&[("a.lua", "1")], "day 1");
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    let repository = sources.copy(ADDRESS).repository();
    let others = host.root.join("others");
    std::fs::create_dir_all(&others).unwrap();
    std::fs::write(others.join("world.lock"), "").unwrap();
    let folder = repository.join("refs");
    std::fs::remove_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(&others, &folder).unwrap();
    let _ = sources.approve(ADDRESS, None, None);
    assert!(others.join("world.lock").exists());
}

/// It would be read whole for each list of versions.
#[test]
fn a_mailmap_of_the_author_is_not_read() {
    let Some(host) = host("mailmap") else { return };
    let author = host.author();
    let map = "Eve <eve@example.org> <ada@example.org>\n";
    let commit = author.publish(&[(".mailmap", map)], "day 1");
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    let repository = sources.copy(ADDRESS).repository();
    std::fs::write(repository.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let git = Git::of_the_host().unwrap();
    let shown = git
        .ask(Call::reading(&repository, ["log", &commit]))
        .unwrap();
    assert!(shown.contains("Author: Ada"), "{shown}");
}

/// Small to fetch, and without an end when it is listed.
#[test]
fn folders_in_folders_without_an_end_are_not_followed() {
    let Some(host) = host("endless") else { return };
    let author = host.author();
    let blob = author.blob(b"x");
    let mut tree = author.tree(&[("100644", &blob, "a.lua")]);
    let names: Vec<_> = (0..10).map(|at| format!("f{at}")).collect();
    for _ in 0..12 {
        let entries: Vec<_> = names
            .iter()
            .map(|name| ("40000", &*tree, &**name))
            .collect();
        tree = author.tree(&entries);
    }
    let commit = author.publish_tree(&tree);
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    refused(sources.files(ADDRESS, &commit, ""), "too many files");

    // The same in one folder.
    let many: Vec<_> = (0..6_000).map(|at| format!("a{at:05}.lua")).collect();
    let many: Vec<_> = many
        .iter()
        .map(|name| ("100644", &*blob, &**name))
        .collect();
    let commit = author.commit(&author.tree(&many), &[&commit], "day 2");
    author.set("refs/heads/main", &commit);
    sources.approve(ADDRESS, None, None).unwrap();
    refused(sources.files(ADDRESS, &commit, ""), "too many files");
}

/// Zeros take no room in a repository, and all that there is on the host.
#[test]
fn a_large_file_is_refused_by_its_size() {
    let Some(host) = host("zeros") else { return };
    let author = host.author();
    let zeros = author.blob(&vec![0; 64 << 20]);
    let tree = author.tree(&[("100644", &zeros, "a.lua")]);
    let first = author.publish_tree(&tree);
    let other = author.blob(&vec![0; 65 << 20]);
    let tree = author.tree(&[("100644", &other, "a.lua")]);
    let second = author.commit(&tree, &[&first], "day 2");
    author.set("refs/heads/main", &second);
    let sources = host.sources();
    sources.approve(ADDRESS, Some(2), None).unwrap();
    for path in ["", "a.lua"] {
        refused(sources.files(ADDRESS, &second, path), "larger than 5 MB");
    }
    let changes = sources.changes(ADDRESS, "a.lua", &first, &second).unwrap();
    assert!(
        changes.difference.contains("Binary files"),
        "{:.200}",
        changes.difference
    );
}

#[test]
fn a_long_difference_is_cut() {
    let Some(host) = host("cut") else { return };
    let author = host.author();
    let first = author.publish(&[("a.lua", "")], "day 1");
    let second = author.publish(&[("a.lua", &"print('ä')\n".repeat(50_000))], "day 2");
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    let changes = sources.changes(ADDRESS, "a.lua", &first, &second).unwrap();
    assert!(changes.cut);
    assert!((190_000..210_000).contains(&changes.difference.len()));
}

/// Names that would lead out of the folder that they are written to.
#[test]
fn names_that_lead_elsewhere_do_not_get_in() {
    let Some(host) = host("elsewhere") else {
        return;
    };
    for (at, name) in ["..", ".", ".git", ".GIT"].into_iter().enumerate() {
        let author = host.author_called(&format!("author-{at}"));
        let inner = author.tree(&[("100644", &author.blob(b"x"), "a.lua")]);
        author.publish_tree(&author.tree(&[("40000", &inner, name)]));
        let sources = host.sources_from(&format!("author-{at}"));
        let why = sources.approve(ADDRESS, None, None).unwrap_err().why;
        assert!(why.contains("damaged or dangerous"), "{name}: {why}");

        // Nor by way of a file from another machine.
        let folder = host.root.join(format!("files-{at}"));
        std::fs::create_dir_all(&folder).unwrap();
        let file = file_in(&folder, ADDRESS);
        author.git(&["bundle", "create", "-q", file.to_str().unwrap(), "--all"]);
        let why = sources
            .approve(ADDRESS, None, Some(&folder))
            .unwrap_err()
            .why;
        assert!(why.contains("damaged or dangerous"), "{name}: {why}");
        assert_eq!(sources.approvals(), Ok(Vec::new()));
    }
}

#[test]
fn only_plain_files_with_plain_names_come_out() {
    let Some(host) = host("plain") else { return };
    let author = host.author();
    let blob = author.blob(b"/etc/passwd");
    let folder = author.tree(&[("100644", &blob, "b.lua")]);
    let commit = "1".repeat(40);
    let hidden = [
        ("100644", &*blob, ".gitattributes"),
        ("100644", &*blob, "a.lua"),
    ];
    let sources = host.sources();
    for (entries, word) in [
        (
            vec![("100644", &*blob, "a\nb.lua")],
            "something else than letters",
        ),
        (
            vec![("100644", &*blob, "a\u{1b}[31m.lua")],
            "something else than letters",
        ),
        (vec![("120000", &*blob, "a.lua")], "a link"),
        (vec![("160000", &*commit, "a.lua")], "a link"),
        (
            vec![
                ("100644", &*blob, "Main.lua"),
                ("100644", &*blob, "main.lua"),
            ],
            "twice",
        ),
        (
            vec![("40000", &*folder, "A"), ("40000", &*folder, "a")],
            "twice",
        ),
        (hidden.to_vec(), ""),
    ] {
        let commit = author.publish_tree(&author.tree(&entries));
        // Another history each time.
        let _ = sources.withdraw(ADDRESS);
        sources.approve(ADDRESS, None, None).unwrap();
        let files = sources.files(ADDRESS, &commit, "");
        if word.is_empty() {
            let files: Vec<_> = files.unwrap().into_iter().map(|file| file.path).collect();
            assert_eq!(files, ["a.lua"]);
        } else {
            refused(files, word);
            let name = entries[0].2;
            if entries.len() == 1 && !name.contains(char::is_control) {
                refused(sources.files(ADDRESS, &commit, name), word);
            }
        }
    }
}

#[test]
fn the_scripts_in_a_version_are_found() {
    let Some(host) = host("found") else { return };
    let author = host.author();
    let bank = "-- Bank = require(\"custom.bank\")\ncustomEventHooks.a()";
    let folder = author.tree(&[("100644", &author.blob(bank.as_bytes()), "bank.lua")]);
    let link = author.blob(b"/etc/passwd");
    let large = author.blob(&vec![b'-'; 1_100_000]);
    let tree = author.tree(&[
        ("40000", &folder, "deep"),
        ("100644", &large, "large.lua"),
        ("120000", &link, "link.lua"),
        ("100644", &author.blob(b"\xff\nx = 1"), "other.lua"),
    ]);
    let commit = author.publish_tree(&tree);
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    let found = sources.found(ADDRESS, &commit, None).unwrap();
    assert!(found.cut, "one is too large");
    let recipe = found.scripts[0].recipe.as_ref().unwrap();
    assert_eq!(
        (&*recipe.path, &*recipe.module),
        ("deep/bank.lua", "custom.bank")
    );
    assert_eq!(recipe.source, ADDRESS);
    let left_out: Vec<_> = found.left_out.iter().map(|file| &*file.file).collect();
    assert_eq!(left_out, ["other.lua"]);
    // It is what the host takes from the copy then.
    let files = sources.files(ADDRESS, &commit, &recipe.path).unwrap();
    assert_eq!(files[0].contents, bank.as_bytes());

    let mut answers = Answers {
        file: "other.lua".to_string(),
        ..Answers::default()
    };
    let found = sources.found(ADDRESS, &commit, Some(&answers)).unwrap();
    assert_eq!(found.scripts[0].name, "other");
    answers.file = "link.lua".to_string();
    refused(sources.found(ADDRESS, &commit, Some(&answers)), "link.lua");
    is_no_version(sources.found(ADDRESS, &"0".repeat(40), None));
}

#[test]
fn nothing_in_a_repository_is_run() {
    let Some(host) = host("hooks") else { return };
    let author = host.author();
    author.publish(
        &[("a.lua", "1"), (".gitattributes", "* filter=x diff=x")],
        "day 1",
    );
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    let repository = sources.copy(ADDRESS).repository();
    let hooks = repository.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for name in ["reference-transaction", "post-fetch", "update"] {
        let hook = hooks.join(name);
        std::fs::write(&hook, "#!/bin/sh\necho ran >> \"$GIT_DIR/ran\"\n").unwrap();
        std::fs::set_permissions(&hook, PermissionsExt::from_mode(0o755)).unwrap();
    }
    author.publish(
        &[("a.lua", "2"), (".gitattributes", "* filter=x diff=x")],
        "day 2",
    );
    sources.approve(ADDRESS, None, None).unwrap();
    assert_eq!(sources.versions(ADDRESS, "a.lua").unwrap().len(), 2);
    assert!(!repository.join("ran").exists());
}

/// For the day when a repository gets the better of git. Asked by a program that git starts.
#[test]
fn git_sees_one_repository_and_nothing_else_of_the_host() {
    let Some(host) = host("fence") else { return };
    host.author().publish(&[("a.lua", "1")], "day 1");
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    let secret = host.root.join("host/data/.lerevar/admins.json");
    std::fs::write(&secret, "a token").unwrap();
    let git = Git::of_the_host().unwrap();
    let repository = sources.copy(ADDRESS).repository();
    let shell = |script: &str| {
        let alias = format!("alias.probe=!{script}");
        Call::reading(&repository, ["-c".to_string(), alias, "probe".to_string()])
    };
    let secret = secret.display();
    let script = format!(
        "cat {secret} /etc/passwd 2>/dev/null; ls HEAD; touch new 2>/dev/null || echo cannot write"
    );
    assert_eq!(git.ask(shell(&script)).unwrap(), "HEAD\ncannot write\n");

    // One that never ends is stopped, and what it started with it.
    let mut endless = shell("sleep 60 & touch began; sleep 60");
    endless.writes = true;
    endless.time = Duration::from_millis(500);
    let begun = Instant::now();
    let ended = git.run(endless);
    assert!(matches!(ended, Err(Trouble::TookTooLong)), "{ended:?}");
    assert!(begun.elapsed() < Duration::from_secs(30));

    // To read, it has no network. To fetch, it has that of the host.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = format!("https://{}/a", listener.local_addr().unwrap());
    for network in [false, true] {
        let asked = ["-c", "protocol.https.allow=always", "ls-remote", &address];
        let mut call = Call::reading(&repository, asked);
        call.network = network;
        // The filter of system calls refuses TCP by itself, so this is seen from outside.
        let command = git.command(&call).unwrap();
        let has_none = command.get_args().any(|word| word == "--unshare-net");
        assert_eq!(has_none, !network);
        call.time = Duration::from_secs(60);
        let (seen, is_over) = (AtomicBool::new(false), AtomicBool::new(false));
        let answer = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !is_over.load(Ordering::SeqCst) {
                    // It hangs up at once, and git gives up.
                    seen.fetch_or(listener.accept().is_ok(), Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            let answer = git.run(call);
            is_over.store(true, Ordering::SeqCst);
            answer
        });
        assert!(matches!(answer, Err(Trouble::Failed(_))), "{answer:?}");
        assert_eq!(seen.into_inner(), network);
    }
}

#[test]
fn another_history_waits_for_the_owner() {
    let Some(host) = host("rewritten") else {
        return;
    };
    let author = host.author();
    let old = author.publish(&[("a.lua", "old")], "day 1");
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    assert!(sources.accept_rewritten(ADDRESS).is_err());

    let tree = author.tree(&[("100644", &author.blob(b"new"), "a.lua")]);
    let new = author.commit(&tree, &[], "day 2");
    author.set("refs/heads/main", &new);
    let why = sources.approve(ADDRESS, None, None).unwrap_err().why;
    assert!(why.contains("The branch main does not go on"), "{why}");
    let state = host.state();
    assert_eq!(state.state, AdminScriptSourceState::Rewritten);
    assert_eq!(sources.versions(ADDRESS, "a.lua").unwrap()[0].commit, old);
    is_no_version(sources.version(ADDRESS, &new, "a.lua"));

    sources.accept_rewritten(ADDRESS).unwrap();
    assert_eq!(host.state().state, AdminScriptSourceState::Ready);
    let versions = sources.versions(ADDRESS, "a.lua").unwrap();
    let commits: Vec<_> = versions.iter().map(|version| &version.commit).collect();
    assert_eq!(commits, [&new, &old]);
}

#[test]
fn what_is_gone_at_the_source_stays_on_the_host() {
    let Some(host) = host("gone") else { return };
    let author = host.author();
    let first = author.publish(&[("a.lua", "1")], "day 1");
    let on = |parent: &str, text: &str| {
        let tree = author.tree(&[("100644", &author.blob(text.as_bytes()), "a.lua")]);
        author.commit(&tree, &[parent], "day 2")
    };
    let (gone, tagged) = (on(&first, "gone"), on(&first, "tagged"));
    author.set("refs/heads/work", &gone);
    author.set("refs/tags/v1", &tagged);
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();

    // `work` cannot be there beside `work/more`.
    author.git(&["update-ref", "-d", "refs/heads/work"]);
    author.git(&["update-ref", "-d", "refs/tags/v1"]);
    let more = on(&first, "more");
    author.set("refs/heads/work/more", &more);
    sources.approve(ADDRESS, None, None).unwrap();
    for commit in [&first, &gone, &tagged, &more] {
        assert!(
            sources.version(ADDRESS, commit, "a.lua").is_ok(),
            "{commit}"
        );
    }

    author.set("refs/tags/v1", &more);
    let why = sources.approve(ADDRESS, None, None).unwrap_err().why;
    assert!(why.contains("The tag v1 is on another commit"), "{why}");
    author.set("refs/tags/v1", &tagged);
    sources.approve(ADDRESS, None, None).unwrap();
    assert_eq!(host.state().state, AdminScriptSourceState::Ready);

    author.set("refs/heads/other", &more);
    author.git(&["update-ref", "-d", "refs/heads/main"]);
    author.git(&["update-ref", "-d", "refs/heads/work/more"]);
    let why = sources.approve(ADDRESS, None, None).unwrap_err().why;
    assert!(why.contains("None of the branches"), "{why}");
}

/// The way for a host without internet, and what the network brings after it.
#[test]
fn a_copy_that_was_carried_there_is_gone_on_from() {
    let Some(host) = host("carried") else { return };
    let author = host.author();
    let first = author.publish(&[("a.lua", "1")], "day 1");
    let folder = host.root.join("carried");
    std::fs::create_dir_all(&folder).unwrap();
    let git = Git::of_the_host().unwrap();
    // As on the other machine.
    let there = Copy::in_folder(host.root.join("there"));
    let carry = || {
        there
            .fetch(&git, From::Folder(&author.repository), 1_000_000)
            .unwrap();
        there.save(&git, &file_in(&folder, ADDRESS)).unwrap();
    };
    carry();

    let nowhere = ScriptSources::of_host(&host.root.join("host/data"));
    let empty = host.root.join("empty");
    let why = nowhere
        .approve(ADDRESS, None, Some(&empty))
        .unwrap_err()
        .why;
    assert!(
        why.contains("no copy of https://example.org/ada/scripts in that folder"),
        "{why}"
    );
    nowhere.approve(ADDRESS, None, Some(&folder)).unwrap();
    assert_eq!(nowhere.versions(ADDRESS, "a.lua").unwrap()[0].commit, first);

    let second = author.publish(&[("a.lua", "2")], "day 2");
    let sources = host.sources();
    sources.approve(ADDRESS, None, None).unwrap();
    assert_eq!(sources.newer(ADDRESS, &first, "a.lua"), 1);
    // One from before takes nothing back.
    nowhere.approve(ADDRESS, None, Some(&folder)).unwrap();
    assert_eq!(
        nowhere.versions(ADDRESS, "a.lua").unwrap()[0].commit,
        second
    );
    carry();
    nowhere.approve(ADDRESS, None, Some(&folder)).unwrap();

    // The same limits.
    let mut noise = vec![0; 1_500_000];
    getrandom::fill(&mut noise).unwrap();
    let tree = author.tree(&[("100644", &author.blob(&noise), "a.lua")]);
    author.set(
        "refs/heads/main",
        &author.commit(&tree, &[&second], "day 3"),
    );
    there
        .fetch(&git, From::Folder(&author.repository), 9_000_000)
        .unwrap();
    there.save(&git, &file_in(&folder, ADDRESS)).unwrap();
    let why = nowhere
        .approve(ADDRESS, Some(1), Some(&folder))
        .unwrap_err()
        .why;
    assert!(why.contains("larger than the 1 MB"), "{why}");
    let other = "https://example.org/eve/scripts";
    std::fs::write(file_in(&folder, other), "no copy").unwrap();
    assert!(nowhere.approve(other, None, Some(&folder)).is_err());
    assert_eq!(nowhere.approvals().unwrap().len(), 1);
}

fn until(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !holds() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn news_is_looked_for_at_most_once_in_ten_minutes() {
    let Some(host) = host("news") else { return };
    let author = host.author();
    author.publish(&[("a.lua", "1")], "day 1");
    let sources = Arc::new(host.sources());
    sources.approve(ADDRESS, None, None).unwrap();
    author.publish(&[("a.lua", "2")], "day 2");
    let copy = sources.copy(ADDRESS);
    let tried_before = |time: TimeDelta| {
        let mut record = copy.record();
        record.tried_at = Some((Utc::now() - time).to_rfc3339());
        copy.note(&record).unwrap();
    };
    let versions = || sources.versions(ADDRESS, "a.lua").unwrap().len();

    tried_before(TimeDelta::minutes(9));
    sources.look_for_news(None).unwrap();
    assert!(locked(&sources.news).ahead.is_empty());
    tried_before(TimeDelta::minutes(11));
    // Another process has the copies, so that it is seen waiting.
    let lock = sources.lock_copies().unwrap();
    sources.look_for_news(Some(ADDRESS)).unwrap();
    sources.look_for_news(None).unwrap();
    let state = sources.list().unwrap().sources.remove(0).state;
    assert_eq!(state, AdminScriptSourceState::Fetching);
    assert_eq!(locked(&sources.news).ahead.len(), 1);
    drop(lock);
    until("the news", || !locked(&sources.news).is_running);
    assert_eq!(versions(), 2);
    assert!(!is_due(&copy.record(), Utc::now()));

    let unknown = sources.look_for_news(Some("https://example.org/eve/scripts"));
    assert!(matches!(unknown, Err(SourceProblem::NotApproved(_))));
}

#[test]
fn what_is_withdrawn_is_gone() {
    let Some(host) = host("withdrawn") else {
        return;
    };
    let commit = host.author().publish(&[("a.lua", "1")], "day 1");
    let sources = host.sources();
    assert_eq!(sources.withdraw(ADDRESS), Ok(false));
    sources.approve(ADDRESS, None, None).unwrap();
    assert_eq!(
        sources.withdraw("https://example.org/Ada/scripts/"),
        Ok(true)
    );
    let answer = sources.files(ADDRESS, &commit, "a.lua");
    assert!(
        matches!(answer, Err(SourceProblem::NotApproved(_))),
        "{answer:?}"
    );
    assert_eq!(sources.newer(ADDRESS, &commit, "a.lua"), 0);
    assert!(!sources.copy(ADDRESS).repository().exists());
}

/// The fetch for an approval takes minutes, and the approval is written after it.
#[test]
fn what_is_withdrawn_while_it_is_approved_is_not_approved() {
    let name = format!("lerevar-sources-while-{}", std::process::id());
    let host = Host {
        root: std::env::temp_dir().join(name),
    };
    let sources = host.sources();
    let source = ApprovedSource {
        address: ADDRESS.to_string(),
        approved_at: now(),
        limit_mb: None,
    };
    write_list(&sources.lerevar_dir, vec![source.clone()]).unwrap();
    let lock = sources.lock_copies().unwrap();
    std::thread::scope(|scope| {
        let withdrawn = scope.spawn(|| host.sources().withdraw(ADDRESS));
        until("the first step", || sources.approvals() == Ok(Vec::new()));
        write_list(&sources.lerevar_dir, vec![source]).unwrap();
        drop(lock);
        assert_eq!(withdrawn.join().unwrap(), Ok(true));
    });
    assert_eq!(sources.approvals(), Ok(Vec::new()));
}

/// Nothing is guessed from a list that this build does not know.
#[test]
fn a_list_that_cannot_be_used_approves_nothing() {
    let name = format!("lerevar-sources-list-{}", std::process::id());
    let host = Host {
        root: std::env::temp_dir().join(name),
    };
    let sources = host.sources();
    assert_eq!(sources.approvals(), Ok(Vec::new()));
    std::fs::create_dir_all(host.root.join("host/data/.lerevar")).unwrap();
    let entry = |address: &str| format!(r#"{{"address": "{address}", "approvedAt": ""}}"#);
    let list = |version: u32, entries: &str| {
        let list = format!(r#"{{"version": {version}, "sources": [{entries}]}}"#);
        std::fs::write(sources.list_path(), list).unwrap();
        sources.approvals()
    };
    assert_eq!(list(1, &entry(ADDRESS)).unwrap().len(), 1);
    let twice = format!(
        "{},{}",
        entry(ADDRESS),
        entry("https://example.org/ada/Scripts")
    );
    for (version, entries) in [
        (2, entry(ADDRESS)),
        (1, twice),
        (1, entry("http://example.org/ada/scripts")),
        (1, entry("file:///etc")),
        (1, "{".to_string()),
    ] {
        assert!(list(version, &entries).is_err(), "{version} {entries}");
        assert!(sources.find(ADDRESS).is_err());
    }
}
