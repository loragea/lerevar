//! The host's copy of one approved repository: fetched, compared with what was there, and
//! taken in.
//!
//! What a fetch brings waits below `refs/new`. It counts as soon as the source's branches
//! go on from ours. A version that a co-admin once chose so stays to be had, and somebody
//! else who gets the address later is noticed if they do not go on from the old history.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::git::{last_words, size_on_disk, Call, Git, Trouble, TIME_TO_FETCH};
use crate::admin::write_private;

/// Branches and tags of one repository.
const MOST_REFS: usize = 5_000;
/// How long the list of their names may be when they are taken away again. Each takes a block
/// on the disk, so the limit of the size comes first.
const MOST_TO_UNDO: usize = 64 * 1024 * 1024;

/// What is known of a copy beside what is in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Record {
    /// When it was last brought up to date. RFC 3339, as the next one.
    pub fetched_at: Option<String>,
    /// When that was last tried.
    pub tried_at: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
    /// Whether what waits below `refs/new` does not go on from what is there.
    pub rewritten: bool,
}

/// Where a fetch goes.
#[derive(Debug, Clone, Copy)]
pub(super) enum From<'a> {
    Network(&'a str),
    /// A file that [`Copy::save`] made on another machine.
    File(&'a Path),
    /// Another repository on this machine, for tests.
    #[cfg(any(test, feature = "test-util"))]
    Folder(&'a Path),
}

/// Why a fetch did not bring the copy up to date, in words for the owner of the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Fault {
    /// This host reaches nobody, so other sources need not be tried.
    NoWayOut(String),
    Rewritten(String),
    Other(String),
}

impl Fault {
    pub fn why(&self) -> &str {
        let (Self::NoWayOut(why) | Self::Rewritten(why) | Self::Other(why)) = self;
        why
    }
}

impl std::convert::From<Trouble> for Fault {
    fn from(trouble: Trouble) -> Self {
        Self::Other(trouble.to_string())
    }
}

/// A folder with the repository and its record.
#[derive(Debug, Clone)]
pub(super) struct Copy {
    folder: PathBuf,
}

type Refs = BTreeMap<String, String>;

impl Copy {
    pub fn in_folder(folder: PathBuf) -> Self {
        Self { folder }
    }

    pub fn repository(&self) -> PathBuf {
        self.folder.join("repository")
    }

    fn record_path(&self) -> PathBuf {
        self.folder.join("record.json")
    }

    pub fn record(&self) -> Record {
        let written = std::fs::read(self.record_path()).unwrap_or_default();
        serde_json::from_slice(&written).unwrap_or_default()
    }

    pub fn note(&self, record: &Record) -> Result<(), String> {
        let record = serde_json::to_vec_pretty(record).map_err(|error| error.to_string())?;
        write_private(&self.record_path(), &record)
    }

    /// Whether there is anything in it yet.
    pub fn is_there(&self) -> bool {
        self.record().fetched_at.is_some() && self.repository().is_dir()
    }

    pub fn delete(&self) -> Result<(), String> {
        match std::fs::remove_dir_all(&self.folder) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("Cannot delete {}: {error}", self.folder.display()))
            }
            _ => Ok(()),
        }
    }

    /// Fetches what is new. The copy stays as it is where that fails.
    pub fn fetch(&self, git: &Git, from: From, limit: u64) -> Result<(), Fault> {
        let repository = self.repository();
        if !repository.join("HEAD").exists() {
            // One that was not finished.
            let _ = std::fs::remove_dir_all(&repository);
            std::fs::create_dir_all(&repository).map_err(|error| {
                Fault::Other(format!("Cannot make {}: {error}", repository.display()))
            })?;
            git.run(Call::writing(
                &repository,
                ["init", "--quiet", "--bare", "--template="],
            ))?;
        }
        self.clear_what_is_unfinished();
        let objects = self.objects();
        // Those of a fetch that nobody could undo, if they cannot be read.
        let waiting = self.refs(git, &["refs/new"]).unwrap_or_default();
        let brought = self
            .bring(git, from, limit)
            .and_then(|()| self.look_through(git, from, limit))
            .and_then(|()| self.new_refs(git).map(|_| ()));
        self.clear_what_is_unfinished();
        if brought.is_err() {
            self.undo(git, &objects, &waiting);
        }
        brought?;
        self.take_in(git, matches!(from, From::File(_)))
    }

    /// Not every version of git looks at each object in a file as it takes it in.
    fn look_through(&self, git: &Git, from: From, limit: u64) -> Result<(), Fault> {
        if !matches!(from, From::File(_)) {
            return Ok(());
        }
        let repository = self.repository();
        let mut check = Call::reading(&repository, ["fsck", "--no-dangling", "--no-progress"]);
        check.time = TIME_TO_FETCH;
        git.run(check)
            .map_err(|trouble| self.explain(trouble, from, limit))?;
        Ok(())
    }

    /// Every file of the repository. No link is followed: a git that a repository got the
    /// better of could have left one that leads to other files of the host.
    fn files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut ahead = vec![self.repository()];
        while let Some(folder) = ahead.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                match entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    true => ahead.push(entry.path()),
                    false => files.push(entry.path()),
                }
            }
        }
        files
    }

    fn objects(&self) -> HashSet<PathBuf> {
        let folder = self.repository().join("objects");
        let files = self.files().into_iter();
        files.filter(|file| file.starts_with(&folder)).collect()
    }

    /// Takes away what a fetch brought that is not to be had. It may have been whole when it
    /// was found to be too large, and would count for the size from then on.
    fn undo(&self, git: &Git, objects: &HashSet<PathBuf>, waiting: &Refs) {
        let repository = self.repository();
        let names = ["for-each-ref", "--format=%(refname)", "refs/new"];
        let mut call = Call::reading(&repository, names);
        call.most_output = MOST_TO_UNDO;
        let Ok(names) = git.run(call) else {
            return;
        };
        // As git has them. A name need not be UTF-8.
        let names = names.split(|b| *b == b'\n');
        let is_waiting = |name: &[u8]| {
            let name = std::str::from_utf8(name);
            name.is_ok_and(|name| waiting.contains_key(name))
        };
        let mut change = Vec::new();
        for name in names.filter(|name| !name.is_empty() && !is_waiting(name)) {
            change.extend([b"delete ", name, b"\n"].concat());
        }
        for (name, hash) in waiting {
            change.extend(format!("update {name} {hash}\n").into_bytes());
        }
        if !change.is_empty() {
            let mut call = Call::writing(&repository, ["update-ref", "--stdin"]);
            call.input = change;
            // As long as a name leads to an object, that has to be there.
            if git.run(call).is_err() {
                return;
            }
        }
        for file in self.objects().difference(objects) {
            let _ = std::fs::remove_file(file);
        }
    }

    fn bring(&self, git: &Git, from: From, limit: u64) -> Result<(), Fault> {
        let repository = self.repository();
        let too_large = || Fault::Other(too_large(limit));
        let (address, reads) = match from {
            From::Network(address) => (address.to_string(), None),
            From::File(path) => {
                let size = std::fs::metadata(path).map(|meta| meta.len());
                let size = size.map_err(|error| {
                    Fault::Other(format!("Cannot read {}: {error}", path.display()))
                })?;
                if size > limit {
                    return Err(too_large());
                }
                (path.display().to_string(), Some(path))
            }
            #[cfg(any(test, feature = "test-util"))]
            From::Folder(path) => (path.display().to_string(), Some(path)),
        };
        let left = limit.saturating_sub(size_on_disk(&repository, limit));
        if left == 0 {
            return Err(too_large());
        }
        let mut call = Call::writing(
            &repository,
            [
                "fetch",
                "--quiet",
                "--no-tags",
                "--prune",
                "--no-write-fetch-head",
                "--no-recurse-submodules",
                "--",
                &address,
                "+refs/heads/*:refs/new/heads/*",
                "+refs/tags/*:refs/new/tags/*",
            ],
        );
        call.reads = reads;
        call.network = matches!(from, From::Network(_));
        call.time = TIME_TO_FETCH;
        call.most_on_disk = Some(limit);
        match git.run(call) {
            Ok(_) => Ok(()),
            Err(trouble) => Err(self.explain(trouble, from, limit)),
        }
    }

    /// What git was at when it was stopped: files that would count for the size from then on,
    /// and locks that would keep every later one out. Only one is at work on a copy at a time.
    fn clear_what_is_unfinished(&self) {
        let objects = self.repository().join("objects");
        for file in self.files() {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            // A branch may be called `tmp_1`, and none ends with `.lock`.
            if name.ends_with(".lock") || (name.starts_with("tmp_") && file.starts_with(&objects)) {
                let _ = std::fs::remove_file(&file);
            }
        }
    }

    fn explain(&self, trouble: Trouble, from: From, limit: u64) -> Fault {
        let from = match from {
            From::Network(address) => address.to_string(),
            From::File(path) => path.display().to_string(),
            #[cfg(any(test, feature = "test-util"))]
            From::Folder(path) => path.display().to_string(),
        };
        match trouble {
            Trouble::TooLarge => Fault::Other(too_large(limit)),
            Trouble::TookTooLong => Fault::Other(format!(
                "{from} could not be fetched within {} seconds.",
                TIME_TO_FETCH.as_secs()
            )),
            Trouble::Failed(said) => explain(&said, &from, limit),
            other => other.into(),
        }
    }

    fn refs(&self, git: &Git, below: &[&str]) -> Result<Refs, Fault> {
        let format = "--format=%(refname) %(objectname) %(objecttype) %(*objecttype)";
        let mut arguments = vec!["for-each-ref", format];
        arguments.extend(below);
        let answer = match git.ask(Call::reading(&self.repository(), arguments)) {
            Err(Trouble::TooMuch(_)) => return Err(too_many_refs()),
            answer => answer?,
        };
        let mut refs = Refs::new();
        for line in answer.lines() {
            let mut words = line.split(' ');
            let (Some(name), Some(hash)) = (words.next(), words.next()) else {
                continue;
            };
            // A tag may name anything. Only a commit is a version.
            if words.any(|kind| kind == "commit") {
                refs.insert(name.to_string(), hash.to_string());
            }
        }
        if refs.len() > MOST_REFS {
            return Err(too_many_refs());
        }
        Ok(refs)
    }

    fn is_ancestor(&self, git: &Git, older: &str, newer: &str) -> Result<bool, Fault> {
        let not_in_newer = format!("^{newer}");
        let asked = ["rev-list", "--max-count=1", older, &not_in_newer];
        let missing = git.run(Call::reading(&self.repository(), asked))?;
        Ok(missing.is_empty())
    }

    /// Makes what waits below `refs/new` the source's branches and tags, if it goes on from
    /// those that are there. From a file it may also be older than they are.
    fn take_in(&self, git: &Git, may_be_older: bool) -> Result<(), Fault> {
        let ours = self.refs(git, &["refs/heads", "refs/tags"])?;
        let new = self.new_refs(git)?;
        let is_branch = |name: &&String| name.starts_with("refs/heads/");
        if !new.keys().any(|name| is_branch(&name)) && ours.is_empty() {
            return Err(Fault::Other(
                "There is nothing in the repository: it has no branch.".to_string(),
            ));
        }
        let rewritten = |what: String| {
            Err(Fault::Rewritten(format!(
                "{what}. The author may have changed the history, or somebody else has the \
                 address now. The copy stays as it was until the owner of the host says \
                 otherwise."
            )))
        };
        let short = |name: &str| name.splitn(3, '/').last().unwrap_or(name).to_string();
        let mut take = Refs::new();
        for (name, hash) in &new {
            match ours.get(name) {
                Some(before) if before == hash => {}
                None => {
                    take.insert(name.clone(), hash.clone());
                }
                Some(_) if !is_branch(&name) => {
                    return rewritten(format!(
                        "The tag {} is on another commit than before",
                        short(name)
                    ));
                }
                Some(before) => {
                    if self.is_ancestor(git, before, hash)? {
                        take.insert(name.clone(), hash.clone());
                    } else if !(may_be_older && self.is_ancestor(git, hash, before)?) {
                        return rewritten(format!(
                            "The branch {} does not go on from what it was",
                            short(name)
                        ));
                    }
                }
            }
        }
        let common = ours
            .keys()
            .filter(is_branch)
            .any(|name| new.contains_key(name));
        if !ours.is_empty() && !common {
            return rewritten("None of the branches from before is there any more".to_string());
        }
        self.set(git, &ours, &take, &new)
    }

    /// Takes in what waits, whatever was there. What was there stays to be had.
    pub fn take_in_anyway(&self, git: &Git) -> Result<(), Fault> {
        let ours = self.refs(git, &["refs/heads", "refs/tags"])?;
        let new = self.new_refs(git)?;
        if new.is_empty() {
            return Err(Fault::Other(
                "There is nothing new of this source that waits to be accepted.".to_string(),
            ));
        }
        self.set(git, &ours, &new, &new)
    }

    /// By the names that they have at the source.
    fn new_refs(&self, git: &Git) -> Result<Refs, Fault> {
        let new = self.refs(git, &["refs/new"])?.into_iter();
        let new = new.filter_map(|(name, hash)| {
            Some((format!("refs/{}", name.strip_prefix("refs/new/")?), hash))
        });
        Ok(new.collect())
    }

    /// Sets the refs in `take`. One of ours that goes or gives way is kept below `refs/old`.
    fn set(&self, git: &Git, ours: &Refs, take: &Refs, new: &Refs) -> Result<(), Fault> {
        let mut make_room = String::new();
        let mut keep = |hash: &str| make_room += &format!("update refs/old/{hash} {hash}\n");
        let mut gone = Vec::new();
        for (name, hash) in ours {
            let blocks = |other: &String| {
                other
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
                    || name
                        .strip_prefix(other.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            };
            // A branch `a` cannot be there beside one that is called `a/b`.
            if take.keys().any(blocks) {
                keep(hash);
                gone.push(name);
            } else if take.get(name).is_some_and(|new| new != hash) {
                keep(hash);
            }
        }
        for name in gone {
            make_room += &format!("delete {name}\n");
        }
        let mut change = String::new();
        for (name, hash) in take {
            change += &format!("update {name} {hash}\n");
        }
        for name in new.keys() {
            let waiting = name.replacen("refs/", "refs/new/", 1);
            change += &format!("delete {waiting}\n");
        }
        let repository = self.repository();
        for changes in [make_room, change] {
            if !changes.is_empty() {
                let mut call = Call::writing(&repository, ["update-ref", "--stdin"]);
                call.input = changes.into_bytes();
                git.run(call)?;
            }
        }
        git.run(Call::writing(&repository, ["pack-refs", "--all"]))?;
        Ok(())
    }

    /// Writes the branches and tags with all that they have to one file, for another
    /// machine to fetch from.
    pub fn save(&self, git: &Git, file: &Path) -> Result<(), String> {
        let repository = self.repository();
        // In the one folder that git sees, and then where it is wanted.
        let made = repository.join("made.bundle");
        let made_there = made.display().to_string();
        let mut call = Call::writing(
            &repository,
            [
                "bundle",
                "create",
                "--quiet",
                &made_there,
                "--branches",
                "--tags",
            ],
        );
        call.time = TIME_TO_FETCH;
        call.most_on_disk = Some(4_000_000_000);
        let saved = git.run(call).map_err(|trouble| trouble.to_string());
        let saved = saved.and_then(|_| {
            let copied = std::fs::copy(&made, file);
            copied.map_err(|error| format!("Cannot write {}: {error}", file.display()))
        });
        let _ = std::fs::remove_file(&made);
        saved.map(|_| ())
    }
}

fn too_large(limit: u64) -> String {
    format!(
        "The repository is larger than the {} MB that its copy may have. The owner of the host can \
         allow more: lerevar-host scripts approve <address> --limit <MB>.",
        limit / 1_000_000
    )
}

fn too_many_refs() -> Fault {
    Fault::Other(format!(
        "The repository has more than {MOST_REFS} branches and tags."
    ))
}

/// What the owner of the host can do about what git said when it could not fetch.
fn explain(said: &str, from: &str, limit: u64) -> Fault {
    let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
    // Its own limit stopped the program that writes the file.
    if has(&["signal 25", "File too large"]) {
        return Fault::Other(too_large(limit));
    }
    if has(&[
        "resolve proxy",
        "from proxy",
        "CONNECT tunnel",
        "proxy CONNECT",
    ]) {
        return Fault::NoWayOut(format!(
            "The proxy that https_proxy names does not let this host through to {from} ({}).",
            last_words(said)
        ));
    }
    if has(&["Could not resolve host"]) {
        return Fault::NoWayOut(format!(
            "This host cannot find the server of {from}. Either the address has a mistake in it, \
             or the host has no way to the internet."
        ));
    }
    let unreachable = [
        "Failed to connect",
        "Couldn't connect",
        "Could not connect",
        "timed out",
        "Connection refused",
        "unreachable",
    ];
    if has(&unreachable) {
        return Fault::NoWayOut(format!(
            "This host cannot connect to the server of {from}: something keeps it from the \
             internet, on port 443. If it needs a proxy, https_proxy has to name one that \
             answers."
        ));
    }
    Fault::Other(
        if has(&[
            "could not read Username",
            "not found",
            "Authentication failed",
            "error: 404",
        ]) {
            format!(
                "There is no public repository at {from}. See whether the address is right: open \
                 it in a browser."
            )
        } else if has(&[
            "error: 301",
            "error: 302",
            "error: 307",
            "error: 308",
            "redirect",
        ]) {
            format!(
                "{from} leads on to another address. Open it in a browser and approve the address \
                 that you end at."
            )
        } else if has(&["certificate", "SSL", "TLS"]) {
            format!(
                "The server of {from} did not prove who it is ({}). See that this host has the \
                 package `ca-certificates`, that its clock is right and that nothing between it \
                 and the internet opens the connection.",
                last_words(said)
            )
        } else if has(&[
            "fsck error",
            "in packed object",
            "in tree",
            "in commit",
            "in tag",
        ]) {
            format!(
                "The repository has something in it that git calls damaged or dangerous, and is \
                 not taken ({}).",
                last_words(said)
            )
        } else if has(&["No space left"]) {
            "This host has no room left on its disk for the repository.".to_string()
        } else {
            format!("{from} could not be fetched: {}", last_words(said))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What git and curl say in each case, and what the owner is told.
    #[test]
    fn a_fetch_that_fails_says_what_to_do() {
        let unable = "fatal: unable to access 'https://github.com/a/b/': ";
        for (said, told, no_way_out) in [
            (
                "Could not resolve host: github.com",
                "no way to the internet",
                true,
            ),
            (
                "Failed to connect to github.com port 443 after 2 ms",
                "port 443",
                true,
            ),
            ("CONNECT tunnel failed, response 403", "proxy", true),
            (
                "Received HTTP code 403 from proxy after CONNECT",
                "proxy",
                true,
            ),
            ("The requested URL returned error: 301", "leads on", false),
            (
                "server certificate verification failed",
                "ca-certificates",
                false,
            ),
            ("something new", "something new", false),
        ] {
            let fault = explain(&format!("{unable}{said}\n"), "https://github.com/a/b", 1);
            assert!(fault.why().contains(told), "{fault:?}");
            assert_eq!(matches!(fault, Fault::NoWayOut(_)), no_way_out, "{fault:?}");
        }
        for (said, told) in [
            (
                "fatal: could not read Username for 'https://github.com': terminal prompts \
                 disabled",
                "no public repository",
            ),
            (
                "error: index-pack died of signal 25",
                "larger than the 5 MB",
            ),
            (
                "error: object 0123: hasDotdot: contains '..'\nfatal: fsck error in packed object",
                "damaged or dangerous",
            ),
        ] {
            let fault = explain(said, "https://github.com/a/b", 5_000_000);
            assert!(
                matches!(&fault, Fault::Other(why) if why.contains(told)),
                "{fault:?}"
            );
        }
    }
}
