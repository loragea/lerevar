//! The repositories that the owner of the host has approved, and the host's copies of them.
//!
//! Beside the tokens of the first server lie `script-sources.json`, the list ([`list`]), and
//! `script-sources/` with a bare repository for each entry ([`copy`]). Only the owner's
//! commands write the list. The daemon fetches what is new when a co-admin asks, one source
//! at a time and in a thread of its own ([`ScriptSources::look_for_news`]).
//!
//! A repository is a stranger's, and so is the server that it comes from. All that is done
//! with one is done by `git` in a fence ([`git`]), and [`read`] says what comes out.

mod address;
mod copy;
mod git;
mod list;
mod read;
mod suggested;
#[cfg(all(test, target_os = "linux"))]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub use address::normalize_address;
pub use list::{ApprovedSource, HIGHEST_LIMIT_MB, USUAL_LIMIT_MB};
pub use suggested::suggested_sources;

use super::work_out::{self, Answers};
use super::{ApprovedScripts, Recipe, ScriptFile, SourceProblem};
use crate::admin::{
    admins_file_path, AdminFoundScripts, AdminOfferedScript, AdminScriptChanges, AdminScriptSource,
    AdminScriptSourceState, AdminScriptSources, AdminScriptVersion,
};
use address::{is_same_address, name_on_disk};
use copy::{Copy, Fault, From, Record};
use git::Git;
use list::{list_path, read_list, write_list};
use read::{Contents, Reader};
use suggested::{brings, suggested, suggested_in, suggested_named};

/// How long a source is left alone after it was asked for news, whatever came of it.
const BETWEEN_TWO_FETCHES: TimeDelta = TimeDelta::minutes(10);

const FILE_ENDING: &str = "bundle";

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Why a source was not approved, or its copy not brought up to date, in words for the owner
/// of the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotDone {
    pub why: String,
    /// The reason holds for every other source as well.
    pub for_all: bool,
}

impl NotDone {
    fn for_all(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            for_all: true,
        }
    }

    fn this_one(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            for_all: false,
        }
    }
}

impl std::convert::From<Fault> for NotDone {
    fn from(fault: Fault) -> Self {
        Self {
            why: fault.why().to_string(),
            for_all: matches!(fault, Fault::NoWayOut(_)),
        }
    }
}

impl std::fmt::Display for NotDone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

/// How many questions of co-admins have `git` read at the same time, on the whole host. Each
/// can keep a processor busy, which the games need.
const MOST_QUESTIONS: usize = 2;

/// How long a question waits for a place.
const PATIENCE: Duration = Duration::from_secs(10);

/// What the host has of its approved sources. One for the whole host, in the folder of its
/// first server.
pub struct ScriptSources {
    lerevar_dir: PathBuf,
    news: Mutex<News>,
    known: Mutex<HashMap<String, Known>>,
    questions: Arc<Semaphore>,
    /// Where tests have a repository instead of on the internet, by its address.
    #[cfg(any(test, feature = "test-util"))]
    stand_ins: HashMap<String, PathBuf>,
}

/// The sources that are asked for news.
#[derive(Default)]
struct News {
    /// The first is the one that is being fetched.
    ahead: VecDeque<String>,
    is_running: bool,
}

/// What was read from a copy, which is the same until something is fetched.
#[derive(Default)]
struct Known {
    of: Option<String>,
    versions: HashMap<(String, String), Option<AdminScriptVersion>>,
    newer: HashMap<(String, String), u32>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ScriptSources {
    /// Those of the host whose first server has its mods in `first_data_dir`.
    pub fn of_host(first_data_dir: &Path) -> Self {
        let lerevar_dir = admins_file_path(first_data_dir);
        Self {
            lerevar_dir: lerevar_dir.parent().unwrap_or(first_data_dir).to_path_buf(),
            news: Mutex::default(),
            known: Mutex::default(),
            questions: Arc::new(Semaphore::new(MOST_QUESTIONS)),
            #[cfg(any(test, feature = "test-util"))]
            stand_ins: HashMap::new(),
        }
    }

    /// A place for a question of a co-admin that has `git` read a copy, or `None` when none
    /// gets free soon. The place is taken until the permit is dropped, so that goes with the
    /// work.
    pub async fn place_for_a_question(&self) -> Option<OwnedSemaphorePermit> {
        let place = self.questions.clone().acquire_owned();
        tokio::time::timeout(PATIENCE, place).await.ok()?.ok()
    }

    /// Has the repository in `folder` answer for `address`.
    #[cfg(any(test, feature = "test-util"))]
    pub fn with_stand_in(mut self, address: &str, folder: &Path) -> Self {
        self.stand_ins
            .insert(address.to_string(), folder.to_path_buf());
        self
    }

    fn way_to<'a>(&'a self, address: &'a str) -> From<'a> {
        #[cfg(any(test, feature = "test-util"))]
        if let Some(folder) = self.stand_ins.get(address) {
            return From::Folder(folder);
        }
        From::Network(address)
    }

    pub fn list_path(&self) -> PathBuf {
        list_path(&self.lerevar_dir)
    }

    /// Read anew at each use, as the list of co-admins is.
    pub fn approvals(&self) -> Result<Vec<ApprovedSource>, String> {
        read_list(&self.lerevar_dir)
    }

    fn copies(&self) -> PathBuf {
        self.lerevar_dir.join("script-sources")
    }

    fn copy(&self, address: &str) -> Copy {
        Copy::in_folder(self.copies().join(name_on_disk(address)))
    }

    /// Held while a copy is written, by whichever process does it: the daemon, or a command
    /// of the owner. Waits for the other.
    fn lock_copies(&self) -> Result<File, String> {
        let copies = self.copies();
        let cannot = |error| format!("Cannot use {}: {error}", copies.display());
        std::fs::create_dir_all(&copies).map_err(cannot)?;
        let mut options = File::options();
        options.write(true).create(true).truncate(false);
        let lock = options.open(copies.join("lock")).map_err(cannot)?;
        if lock.try_lock().is_err() {
            log::info!("Waiting for another lerevar-host that is fetching script sources");
            lock.lock().map_err(cannot)?;
        }
        Ok(lock)
    }

    /// Approves `address` once its copy is there, or brings the copy up to date when it was
    /// approved already. `folder` has what [`save_copies`] made. Blocks for as long as the
    /// fetch takes. Returns the address as it is kept.
    pub fn approve(
        &self,
        address: &str,
        limit_mb: Option<u32>,
        folder: Option<&Path>,
    ) -> Result<String, NotDone> {
        let mut address = normalize_address(address).map_err(NotDone::this_one)?;
        let known = suggested_in(&address).next();
        // As it is written on our list, where capital letters may differ.
        if let Some(known) = known.map(|recipe| recipe.source.clone()) {
            address = known;
        }
        let git = Git::of_the_host().map_err(NotDone::for_all)?;
        let _lock = self.lock_copies().map_err(NotDone::for_all)?;
        let before = self.approvals().map_err(NotDone::for_all)?;
        let before = before
            .into_iter()
            .find(|s| is_same_address(&s.address, &address));
        let is_new = before.is_none();
        let mut source = before.unwrap_or(ApprovedSource {
            address,
            approved_at: now(),
            limit_mb: None,
        });
        source.limit_mb = limit_mb.or(source.limit_mb);

        let file = folder.map(|folder| file_in(folder, &source.address));
        if let Some(file) = file.as_ref().filter(|file| !file.is_file()) {
            return Err(NotDone::this_one(format!(
                "There is no copy of {} in that folder: it would be {}.",
                source.address,
                file.display()
            )));
        }
        let from = match &file {
            Some(file) => From::File(file),
            None => self.way_to(&source.address),
        };
        let copy = self.copy(&source.address);
        if is_new {
            // What an approval from before has left.
            copy.delete().map_err(NotDone::for_all)?;
        }
        if let Err(fault) = self.bring(&git, &source, from) {
            if is_new {
                let _ = copy.delete();
            }
            return Err(fault.into());
        }
        let address = source.address.clone();
        let mut list = self.approvals().map_err(NotDone::for_all)?;
        list.retain(|other| !is_same_address(&other.address, &address));
        list.push(source);
        write_list(&self.lerevar_dir, list).map_err(NotDone::for_all)?;
        Ok(address)
    }

    /// Fetches one source and notes what came of it. The caller holds the lock.
    fn bring(&self, git: &Git, source: &ApprovedSource, from: From) -> Result<(), Fault> {
        let copy = self.copy(&source.address);
        let mut record = copy.record();
        record.tried_at = Some(now());
        let done = copy.fetch(git, from, source.limit_bytes());
        match &done {
            Ok(()) => {
                record.fetched_at = record.tried_at.clone();
                record.error = None;
                record.rewritten = false;
            }
            Err(fault) => {
                record.error = Some(fault.why().to_string());
                record.rewritten |= matches!(fault, Fault::Rewritten(_));
            }
        }
        let noted = copy.note(&record).map_err(Fault::Other);
        done.and(noted)
    }

    /// Takes an approval back and deletes the copy. `false` when there was none.
    pub fn withdraw(&self, address: &str) -> Result<bool, String> {
        let address = normalize_address(address)?;
        let mut list = self.approvals()?;
        let before = list.len();
        list.retain(|source| !is_same_address(&source.address, &address));
        if list.len() == before {
            return Ok(false);
        }
        // First, so that nothing is chosen from it any more.
        write_list(&self.lerevar_dir, list)?;
        let _lock = self.lock_copies()?;
        // Whoever approved it anew meanwhile has written it down again.
        let mut list = self.approvals()?;
        let before = list.len();
        list.retain(|source| !is_same_address(&source.address, &address));
        if list.len() != before {
            write_list(&self.lerevar_dir, list)?;
        }
        self.copy(&address).delete()?;
        Ok(true)
    }

    /// Goes on with the history that a source has now, which is not the one from before.
    pub fn accept_rewritten(&self, address: &str) -> Result<String, String> {
        let source = self
            .find(&normalize_address(address)?)
            .map_err(|p| p.to_string())?;
        let git = Git::of_the_host()?;
        let _lock = self.lock_copies()?;
        let copy = self.copy(&source.address);
        let mut record = copy.record();
        if !record.rewritten {
            return Err(format!(
                "The history of {} goes on from what this host has. There is nothing to accept.",
                source.address
            ));
        }
        copy.take_in_anyway(&git)
            .map_err(|fault| fault.why().to_string())?;
        record.fetched_at = Some(now());
        record.error = None;
        record.rewritten = false;
        copy.note(&record)?;
        Ok(source.address)
    }

    fn find(&self, address: &str) -> Result<ApprovedSource, SourceProblem> {
        let list = self.approvals().map_err(|why| {
            log::error!("{why}");
            SourceProblem::Failed(
                "This host cannot read its list of approved script sources. Its log says why."
                    .to_string(),
            )
        })?;
        let mut list = list.into_iter();
        let source = list.find(|source| is_same_address(&source.address, address));
        source.ok_or_else(|| {
            let shown: String = address.chars().take(300).collect();
            SourceProblem::NotApproved(format!(
                "The owner of this host has not approved {shown:?} as a source of scripts."
            ))
        })
    }

    /// Asks a [`Reader`] about the copy of an approved source.
    fn ask<T>(
        &self,
        address: &str,
        question: impl FnOnce(&Reader) -> Result<T, SourceProblem>,
    ) -> Result<T, SourceProblem> {
        let source = self.find(address)?;
        let copy = self.copy(&source.address);
        if !copy.is_there() {
            return Err(SourceProblem::Failed(format!(
                "This host has no copy of {} yet.",
                source.address
            )));
        }
        let git = Git::of_the_host().map_err(SourceProblem::Failed)?;
        question(&Reader {
            git: &git,
            repository: &copy.repository(),
            address: &source.address,
        })
    }

    /// Whatever is known of the copy as it is now.
    fn known<T>(&self, address: &str, look: impl FnOnce(&mut Known) -> T) -> T {
        let of = self.copy(address).record().fetched_at;
        let mut known = locked(&self.known);
        let known = known.entry(address.to_ascii_lowercase()).or_default();
        if known.of != of {
            *known = Known {
                of,
                ..Known::default()
            };
        }
        look(known)
    }

    /// Every approved source with its state and its scripts. Blocks.
    pub fn list(&self) -> Result<AdminScriptSources, String> {
        self.listed(true)
    }

    /// [`ScriptSources::list`] without the scripts, for which each copy has to be read.
    pub fn states(&self) -> Result<Vec<AdminScriptSource>, String> {
        Ok(self.listed(false)?.sources)
    }

    fn listed(&self, with_scripts: bool) -> Result<AdminScriptSources, String> {
        let approved = self.approvals()?;
        let ahead = locked(&self.news).ahead.clone();
        let is_approved = |address: &str| {
            approved
                .iter()
                .any(|s| is_same_address(&s.address, address))
        };
        let source = |source: &ApprovedSource| {
            let address = &source.address;
            let copy = self.copy(address);
            let record = copy.record();
            let state = if ahead.contains(address) {
                AdminScriptSourceState::Fetching
            } else if record.rewritten {
                AdminScriptSourceState::Rewritten
            } else if record.error.is_some() || !copy.is_there() {
                AdminScriptSourceState::Failed
            } else {
                AdminScriptSourceState::Ready
            };
            let no_copy = || Some("This host has no copy of it yet.".to_string());
            let error = record
                .error
                .or_else(|| no_copy().filter(|_| !copy.is_there()));
            let offered = |recipe: &Recipe| {
                let along = brings(recipe);
                let lacking = along.iter().filter(|other| !is_approved(&other.source));
                AdminOfferedScript {
                    recipe: recipe.clone(),
                    version: self.version_to_offer(address, recipe),
                    lacks: lacking.map(|other| other.name.clone()).collect(),
                    brings: along.iter().map(|other| other.name.clone()).collect(),
                }
            };
            AdminScriptSource {
                address: address.clone(),
                state,
                fetched_at: record.fetched_at,
                error,
                scripts: suggested_in(address)
                    .filter(|_| with_scripts)
                    .map(offered)
                    .collect(),
            }
        };
        Ok(AdminScriptSources {
            sources: approved.iter().map(source).collect(),
        })
    }

    /// The one that was tried if the copy has it, or the newest.
    fn version_to_offer(&self, address: &str, recipe: &Recipe) -> Option<AdminScriptVersion> {
        let key = ("".to_string(), recipe.name.clone());
        let known = self.known(address, |known| known.versions.get(&key).cloned());
        if let Some(known) = known {
            return known;
        }
        let tried = recipe.tried.as_ref();
        let tried = tried.and_then(|tried| self.version(address, tried, &recipe.path).ok());
        let version = match tried {
            Some(tried) => Some(tried),
            None => match self.versions(address, &recipe.path) {
                Ok(versions) => versions.into_iter().next(),
                // It may be another time.
                Err(_) => return None,
            },
        };
        self.known(address, |known| known.versions.insert(key, version.clone()));
        version
    }

    /// Up to 100 versions of what is at `path`, the newest first. Blocks.
    pub fn versions(
        &self,
        address: &str,
        path: &str,
    ) -> Result<Vec<AdminScriptVersion>, SourceProblem> {
        let mut versions = self.ask(address, |reader| reader.versions(path))?;
        for version in &mut versions {
            version.tried = was_tried(address, path, &version.commit);
        }
        Ok(versions)
    }

    /// What is different at `path` from one version to another. Blocks.
    pub fn changes(
        &self,
        address: &str,
        path: &str,
        from: &str,
        to: &str,
    ) -> Result<AdminScriptChanges, SourceProblem> {
        let mut changes = self.ask(address, |reader| reader.changes(path, from, to))?;
        for version in &mut changes.versions {
            version.tried = was_tried(address, path, &version.commit);
        }
        Ok(changes)
    }

    /// The scripts that are in a source at one version, or with `answers` the one that a
    /// co-admin has named. Answers that cannot be used are refused. Blocks.
    pub fn found(
        &self,
        address: &str,
        commit: &str,
        answers: Option<&Answers>,
    ) -> Result<AdminFoundScripts, SourceProblem> {
        let source = self.find(address)?.address;
        let mut left_out = false;
        let Contents { names, texts, cut } = self.ask(&source, |reader| {
            reader.contents(commit, |files| {
                let (wanted, cut) = work_out::wanted(files);
                left_out = cut;
                wanted
            })
        })?;
        let known = suggested();
        let found = match answers {
            Some(answers) => work_out::answered(&source, &names, &texts, known, answers)
                .map_err(SourceProblem::Refused)?,
            None => work_out::work_out(&source, &names, &texts, known),
        };
        Ok(AdminFoundScripts {
            cut: cut || left_out,
            ..found
        })
    }

    /// Has one source, or all of them, looked at for news, and returns at once. One that was
    /// asked less than ten minutes ago is left alone.
    pub fn look_for_news(self: &Arc<Self>, address: Option<&str>) -> Result<(), SourceProblem> {
        let sources = match address {
            Some(address) => vec![self.find(address)?],
            None => self.approvals().map_err(SourceProblem::Failed)?,
        };
        let mut news = locked(&self.news);
        for source in sources {
            let record = self.copy(&source.address).record();
            if !news.ahead.contains(&source.address) && is_due(&record, Utc::now()) {
                news.ahead.push_back(source.address);
            }
        }
        if news.is_running || news.ahead.is_empty() {
            return Ok(());
        }
        let sources = self.clone();
        let thread = std::thread::Builder::new().name("script-sources".to_string());
        match thread.spawn(move || Fetching(&sources).all()) {
            Ok(_) => {
                news.is_running = true;
                Ok(())
            }
            Err(error) => {
                news.ahead.clear();
                Err(SourceProblem::Failed(format!("Cannot fetch now: {error}")))
            }
        }
    }

    fn fetch_one(&self, address: &str) -> Result<(), NotDone> {
        let git = Git::of_the_host().map_err(NotDone::for_all);
        let _lock = self.lock_copies().map_err(NotDone::for_all)?;
        // The owner may have taken it back meanwhile.
        let Ok(source) = self.find(address) else {
            return Ok(());
        };
        match git {
            Ok(git) => Ok(self.bring(&git, &source, self.way_to(&source.address))?),
            Err(not_done) => {
                let copy = self.copy(&source.address);
                let mut record = copy.record();
                record.error = Some(not_done.why.clone());
                let _ = std::fs::create_dir_all(self.copies().join(name_on_disk(address)));
                let _ = copy.note(&record);
                Err(not_done)
            }
        }
    }
}

/// Whether so much time has passed that the source may be asked again.
fn is_due(record: &Record, now: DateTime<Utc>) -> bool {
    let tried = record.tried_at.as_deref();
    let tried = tried.and_then(|tried| DateTime::parse_from_rfc3339(tried).ok());
    // One in the future is from before the clock was set right.
    tried.is_none_or(|tried| {
        let since = now.signed_duration_since(tried);
        since >= BETWEEN_TWO_FETCHES || since < TimeDelta::zero()
    })
}

fn was_tried(address: &str, path: &str, commit: &str) -> bool {
    suggested_in(address)
        .any(|recipe| recipe.path == path && recipe.tried.as_deref() == Some(commit))
}

/// The thread that fetches. Whatever ends it, the next one can start.
struct Fetching<'a>(&'a ScriptSources);

impl Fetching<'_> {
    fn all(self) {
        loop {
            let next = {
                let mut news = locked(&self.0.news);
                let next = news.ahead.front().cloned();
                // With the lock held, so that nobody adds one behind this.
                news.is_running = next.is_some();
                next
            };
            let Some(address) = next else {
                return;
            };
            match self.0.fetch_one(&address) {
                Ok(()) => log::info!("The copy of {address} is up to date"),
                Err(not_done) => log::warn!("No news of {address}: {not_done}"),
            }
            locked(&self.0.news).ahead.pop_front();
        }
    }
}

impl Drop for Fetching<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            *locked(&self.0.news) = News::default();
        }
    }
}

impl ApprovedScripts for ScriptSources {
    fn approved(&self) -> Vec<String> {
        let approved = self.approvals().unwrap_or_else(|why| {
            log::error!("{why}");
            Vec::new()
        });
        approved.into_iter().map(|source| source.address).collect()
    }

    fn to_bring(&self, name: &str) -> Option<Result<(Recipe, AdminScriptVersion), SourceProblem>> {
        let recipe = suggested_named(name)?;
        let version = self.find(&recipe.source).and_then(|source| {
            let version = self.version_to_offer(&source.address, recipe);
            version.ok_or_else(|| {
                SourceProblem::Failed(format!(
                    "This host has no version of {name} in its copy of {}.",
                    recipe.source
                ))
            })
        });
        Some(version.map(|version| (recipe.clone(), version)))
    }

    fn suggested(&self, source: &str, name: &str) -> Option<Recipe> {
        let mut recipes = suggested_in(source);
        recipes.find(|recipe| recipe.name == name).cloned()
    }

    fn files(
        &self,
        source: &str,
        commit: &str,
        path: &str,
    ) -> Result<Vec<ScriptFile>, SourceProblem> {
        self.ask(source, |reader| reader.files(commit, path))
    }

    fn version(
        &self,
        source: &str,
        commit: &str,
        path: &str,
    ) -> Result<AdminScriptVersion, SourceProblem> {
        let mut version = self.ask(source, |reader| reader.version(commit, path))?;
        version.tried = was_tried(source, path, commit);
        Ok(version)
    }

    fn newer(&self, source: &str, commit: &str, path: &str) -> u32 {
        let key = (commit.to_string(), path.to_string());
        if self.find(source).is_err() {
            return 0;
        }
        if let Some(newer) = self.known(source, |known| known.newer.get(&key).copied()) {
            return newer;
        }
        let Ok(newer) = self.ask(source, |reader| reader.newer(commit, path)) else {
            return 0;
        };
        self.known(source, |known| known.newer.insert(key, newer));
        newer
    }
}

/// Where in `folder` the copy of a repository is that [`save_copies`] made.
pub fn file_in(folder: &Path, address: &str) -> PathBuf {
    folder.join(format!("{}.{FILE_ENDING}", name_on_disk(address)))
}

/// What a host lacks to fetch scripts, besides a fence. `None` when it has it.
pub fn lacking() -> Option<String> {
    git::find_git().err()
}

/// How many of the scripts that Lerevar knows are in a source.
pub fn how_many_known(address: &str) -> usize {
    suggested_in(address).count()
}

/// Fetches repositories on a machine with internet and puts a file for each into `folder`,
/// for [`ScriptSources::approve`] on a host without. Nothing is approved by that. `tell` gets
/// each address with what came of it.
pub fn save_copies(
    folder: &Path,
    addresses: &[String],
    limit_mb: Option<u32>,
    mut tell: impl FnMut(&str, &Result<PathBuf, NotDone>),
) -> Result<bool, String> {
    let git = Git::of_any_machine()?;
    if !git.is_fenced() {
        log::info!("git runs without a fence here, as it does when you clone a repository");
    }
    std::fs::create_dir_all(folder)
        .map_err(|error| format!("Cannot make {}: {error}", folder.display()))?;
    let folder = folder
        .canonicalize()
        .map_err(|error| format!("Cannot use {}: {error}", folder.display()))?;
    let mut all_well = true;
    for address in addresses {
        let source = normalize_address(address).map(|address| ApprovedSource {
            address,
            approved_at: String::new(),
            limit_mb,
        });
        let saved = source.map_err(NotDone::this_one).and_then(|source| {
            let copy = Copy::in_folder(folder.join(format!(".making-{}", std::process::id())));
            let file = file_in(&folder, &source.address);
            let from = From::Network(&source.address);
            let fetched = copy
                .fetch(&git, from, source.limit_bytes())
                .map_err(NotDone::from);
            let saved = fetched
                .and_then(|()| copy.save(&git, &file).map_err(NotDone::this_one))
                .map(|()| file);
            let _ = copy.delete();
            saved
        });
        tell(address, &saved);
        all_well &= saved.is_ok();
        if saved.is_err_and(|not_done| not_done.for_all) {
            break;
        }
    }
    Ok(all_well)
}
