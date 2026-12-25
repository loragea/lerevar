//! What is in a copy: its versions, and the files of one.
//!
//! The repository is a stranger's. Every list has an end, a size is asked for before
//! anything is read, and only regular files with plain names come out.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use chrono::{DateTime, SecondsFormat, Utc};

use super::git::{Call, Git, Trouble};
use crate::admin::{AdminScriptChanges, AdminScriptVersion};
use crate::server_scripts::recipe::{is_commit, is_path_in_a_repository, is_place_name};
use crate::server_scripts::{ScriptFile, SourceProblem};

/// All files of one script together.
const MOST_BYTES: u64 = 5_000_000;
/// Files and folders of one script.
const MOST_ENTRIES: usize = 5_000;
const MOST_FOLDERS: usize = 200;
/// One name takes 1,000 bytes at most, and a few come at a time.
const MOST_LISTED: usize = 1024 * 1024;

const MOST_VERSIONS: usize = 100;
const MOST_DIFFERENCE: usize = 200_000;
/// Of which a version may be the child, when it joins branches.
const MOST_PARENTS: usize = 16;

/// What reaches the versions: the source's own branches and tags, and what they were before.
/// Not what waits to be accepted.
const REACHING: [&str; 3] = ["refs/heads", "refs/tags", "refs/old"];
const FROM_THERE: [&str; 3] = ["--branches", "--tags", "--glob=refs/old/*"];

/// The whole of a repository at one version, for a look at what is in it.
pub(super) struct Contents {
    pub names: Vec<String>,
    /// Of those that were asked for.
    pub texts: BTreeMap<String, String>,
    /// Whether there are more files than are listed.
    pub cut: bool,
}

pub(super) struct Reader<'a> {
    pub git: &'a Git,
    pub repository: &'a Path,
    /// For the sentences.
    pub address: &'a str,
}

impl From<Trouble> for SourceProblem {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::TooMuch(_) | Trouble::TooLarge => Self::Refused(trouble.to_string()),
            _ => Self::Failed(trouble.to_string()),
        }
    }
}

/// With "." git leaves out the commits that changed nothing.
fn or_all_of_it(path: &str) -> &str {
    if path.is_empty() {
        "."
    } else {
        path
    }
}

/// One line of `ls-tree`.
struct Entry {
    mode: String,
    hash: String,
    size: u64,
    name: Vec<u8>,
}

fn entries(listed: &[u8]) -> Option<Vec<Entry>> {
    let lines = listed.split(|b| *b == 0).filter(|line| !line.is_empty());
    let entry = |line: &[u8]| {
        let tab = line.iter().position(|b| *b == b'\t')?;
        let mut words = std::str::from_utf8(&line[..tab])
            .ok()?
            .split_ascii_whitespace();
        let (mode, _, hash) = (words.next()?, words.next()?, words.next()?);
        Some(Entry {
            mode: mode.to_string(),
            hash: hash.to_string(),
            // A folder has none.
            size: words.next()?.parse().unwrap_or(0),
            name: line[tab + 1..].to_vec(),
        })
    };
    lines.map(entry).collect()
}

impl Reader<'_> {
    fn ask<S: Into<String>>(
        &self,
        arguments: impl IntoIterator<Item = S>,
    ) -> Result<String, Trouble> {
        self.git.ask(Call::reading(self.repository, arguments))
    }

    fn no_such_version(&self) -> SourceProblem {
        SourceProblem::NoSuchVersion(format!(
            "There is no such version in the host's copy of {}.",
            self.address
        ))
    }

    /// Whether one of the source's own branches or tags has `commit`. A server like GitHub
    /// hands out what strangers propose under the same address.
    fn is_reached(&self, commit: &str) -> Result<(), SourceProblem> {
        if !is_commit(commit) {
            return Err(self.no_such_version());
        }
        let arguments = [
            "for-each-ref",
            "--count=1",
            "--format=yes",
            "--contains",
            commit,
        ];
        match self.ask(arguments.into_iter().chain(REACHING)) {
            Ok(answer) if !answer.is_empty() => Ok(()),
            // It says so when there is no such commit at all.
            Ok(_) | Err(Trouble::Failed(_)) => Err(self.no_such_version()),
            Err(trouble) => Err(trouble.into()),
        }
    }

    /// Whether `path` in `commit` is another than in each commit that this one follows.
    fn has_changed(&self, commit: &str, path: &str) -> Result<bool, SourceProblem> {
        let mut asked = format!("{commit}:{path}\n");
        for parent in 1..=MOST_PARENTS {
            asked += &format!("{commit}^{parent}\n{commit}^{parent}:{path}\n");
        }
        let mut call = Call::reading(self.repository, ["cat-file", "--batch-check"]);
        call.input = asked.into_bytes();
        let answer = self.git.ask(call)?;
        // A hash, or nothing where it says that it is missing.
        let mut found = answer.lines().map(|line| {
            let hash = line.split(' ').next().unwrap_or_default();
            is_commit(hash)
                .then(|| hash.to_string())
                .filter(|_| !line.ends_with(" missing"))
        });
        let Some(here) = found.next().flatten() else {
            return Err(self.no_such_version());
        };
        let found: Vec<_> = found.collect();
        let mut parents = found.chunks(2).filter(|parent| parent[0].is_some());
        Ok(parents.all(|parent| parent.get(1).cloned().flatten().as_ref() != Some(&here)))
    }

    /// Commits as versions, by the arguments of `git log`, and only those that changed `path`
    /// if there is one.
    fn log(
        &self,
        arguments: Vec<String>,
        path: Option<&str>,
    ) -> Result<Vec<AdminScriptVersion>, Trouble> {
        // The first line of a message may be as long as the repository allows.
        let format = "--format=tformat:%H%x00%ct%x00%<(300,trunc)%s";
        let mut all = vec!["log".to_string(), format.to_string()];
        all.extend(arguments);
        all.push("--".to_string());
        all.extend(path.map(|path| or_all_of_it(path).to_string()));
        let answer = self.ask(all)?;
        if answer.is_empty() {
            return Ok(Vec::new());
        }
        let format = "--format=%(refname:strip=2) %(objectname) %(*objectname)";
        let names = self.ask([
            "for-each-ref",
            "--sort=version:refname",
            format,
            "refs/tags",
        ])?;
        let mut tags = HashMap::new();
        for line in names.lines() {
            let mut words = line.split(' ');
            let tag = words.next().unwrap_or_default();
            // The last is the commit itself, where the tag has a text of its own.
            if let Some(commit) = words.rfind(|word| !word.is_empty()) {
                tags.insert(commit, tag);
            }
        }
        let version = |line: &str| {
            let mut parts = line.splitn(3, '\0');
            let (commit, date, message) = (parts.next()?, parts.next()?, parts.next()?);
            let date = DateTime::from_timestamp(date.parse().ok()?, 0).unwrap_or_default();
            let plain = |c: char| if c.is_control() { ' ' } else { c };
            let message: String = message.trim_end().chars().map(plain).collect();
            Some(AdminScriptVersion {
                commit: commit.to_string(),
                date: DateTime::<Utc>::to_rfc3339_opts(&date, SecondsFormat::Secs, true),
                tag: tags.get(commit).map(|tag| tag.to_string()),
                message,
                tried: false,
            })
        };
        Ok(answer.lines().filter_map(version).collect())
    }

    /// The versions of `path`, the newest first.
    pub fn versions(&self, path: &str) -> Result<Vec<AdminScriptVersion>, SourceProblem> {
        self.check_path(path)?;
        let most = format!("--max-count={MOST_VERSIONS}");
        let mut arguments = vec!["--date-order".to_string(), most];
        arguments.extend(FROM_THERE.map(String::from));
        Ok(self.log(arguments, Some(path))?)
    }

    pub fn version(&self, commit: &str, path: &str) -> Result<AdminScriptVersion, SourceProblem> {
        self.check_path(path)?;
        self.is_reached(commit)?;
        if !self.has_changed(commit, path)? {
            return Err(self.no_such_version());
        }
        let versions = self.log(vec!["--no-walk".into(), commit.into()], None)?;
        let version = versions
            .into_iter()
            .find(|version| version.commit == commit);
        version.ok_or_else(|| self.no_such_version())
    }

    /// How many versions of `path` were made after `commit` and are not in it.
    pub fn newer(&self, commit: &str, path: &str) -> Result<u32, SourceProblem> {
        let version = self.version(commit, path)?;
        let made = DateTime::parse_from_rfc3339(&version.date).map_or(0, |date| date.timestamp());
        let since = format!("--max-age={made}");
        let without = format!("^{commit}");
        let path = or_all_of_it(path);
        let arguments = ["rev-list", "--count", &since];
        let arguments = arguments.into_iter().chain(FROM_THERE);
        let counted = self.ask(arguments.chain([without.as_str(), "--", path]))?;
        Ok(counted.trim().parse().unwrap_or(0))
    }

    /// What is different at `path` between two versions, and the versions between them.
    pub fn changes(
        &self,
        path: &str,
        from: &str,
        to: &str,
    ) -> Result<AdminScriptChanges, SourceProblem> {
        self.check_path(path)?;
        self.is_reached(from)?;
        self.is_reached(to)?;
        let most = format!("--max-count={MOST_VERSIONS}");
        let between = vec!["--date-order".into(), most, format!("{from}..{to}")];
        let versions = self.log(between, Some(path))?;
        let mut call = Call::reading(
            self.repository,
            [
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                from,
                to,
            ],
        );
        let path = or_all_of_it(path).to_string();
        call.arguments.extend(["--".to_string(), path]);
        call.most_output = MOST_DIFFERENCE;
        let (difference, cut) = match self.git.run(call) {
            Ok(difference) => (difference, false),
            Err(Trouble::TooMuch(mut beginning)) => {
                beginning.truncate(MOST_DIFFERENCE);
                (beginning, true)
            }
            Err(trouble) => return Err(trouble.into()),
        };
        Ok(AdminScriptChanges {
            versions,
            difference: String::from_utf8_lossy(&difference).into_owned(),
            cut,
        })
    }

    fn check_path(&self, path: &str) -> Result<(), SourceProblem> {
        if path.is_empty() || is_path_in_a_repository(path) {
            return Ok(());
        }
        Err(SourceProblem::NoSuchVersion(format!(
            "{path:?} is no file or folder of a repository."
        )))
    }

    fn list(&self, tree: &str, path: Option<&str>) -> Result<Vec<Entry>, SourceProblem> {
        let mut call = Call::reading(self.repository, ["ls-tree", "-z", "-l", tree]);
        if let Some(path) = path {
            call.arguments.extend(["--".to_string(), path.to_string()]);
        }
        call.most_output = MOST_LISTED;
        let listed = self.git.run(call)?;
        entries(&listed).ok_or_else(|| SourceProblem::Failed("git listed no files".to_string()))
    }

    /// The files at `path` in `commit`.
    pub fn files(&self, commit: &str, path: &str) -> Result<Vec<ScriptFile>, SourceProblem> {
        self.check_path(path)?;
        self.is_reached(commit)?;
        let refuse = |why: String| {
            SourceProblem::Refused(format!("{} is not taken: {why}", self.shown(path)))
        };
        let mut found: Vec<(String, Entry)> = Vec::new();
        let mut folders = Vec::new();
        if path.is_empty() {
            folders.push((String::new(), commit.to_string()));
        } else {
            let entry = self.list(commit, Some(path))?.into_iter().next();
            let entry = entry.ok_or_else(|| self.no_such_version())?;
            if entry.mode == "040000" {
                folders.push((String::new(), entry.hash));
            } else {
                let name = path.rsplit('/').next().unwrap_or(path).to_string();
                found.push((name, entry));
            }
        }

        let (mut seen, mut looked_into) = (0, 0);
        while let Some((below, tree)) = folders.pop() {
            looked_into += 1;
            let listed = self.list(&tree, None)?;
            seen += listed.len();
            if seen > MOST_ENTRIES || looked_into > MOST_FOLDERS {
                return Err(refuse("there are too many files in it.".to_string()));
            }
            for entry in listed {
                // What git and editors keep for themselves.
                if entry.name.starts_with(b".") {
                    continue;
                }
                let name = String::from_utf8_lossy(&entry.name);
                let place = format!("{below}{name}");
                if entry.mode == "040000" && is_place_name(&name) {
                    folders.push((format!("{place}/"), entry.hash));
                } else {
                    found.push((place, entry));
                }
            }
        }

        let mut names = HashMap::new();
        for (place, entry) in &found {
            let shown = place.escape_debug();
            if !matches!(entry.mode.as_str(), "100644" | "100755") {
                return Err(refuse(format!("\"{shown}\" is a link and no file.")));
            }
            if !place.split('/').all(is_place_name) {
                return Err(refuse(format!(
                    "the name \"{shown}\" has something else than letters, digits, spaces and \
                     - _ . in it."
                )));
            }
            // Its folders too, as another system would mix `A/` and `a/`.
            let ends = place.match_indices('/').map(|(at, _)| at);
            for name in ends.chain([place.len()]).map(|end| &place[..end]) {
                let before = names.insert(name.to_ascii_lowercase(), name);
                if before.is_some_and(|before| before != name) {
                    return Err(refuse(format!(
                        "it has \"{shown}\" twice, in capital and in small letters."
                    )));
                }
            }
        }
        let sizes = found.iter().map(|(_, entry)| entry.size);
        if sizes.fold(0, u64::saturating_add) > MOST_BYTES {
            let most = MOST_BYTES / 1_000_000;
            return Err(refuse(format!("it is larger than {most} MB.")));
        }
        self.read(found)
    }

    /// Every plain file in `commit`, and the texts of those that `choose` names, which gets
    /// each path with its size. What is no plain file is left out, as nothing is taken here.
    pub fn contents(
        &self,
        commit: &str,
        choose: impl FnOnce(&[(String, u64)]) -> Vec<String>,
    ) -> Result<Contents, SourceProblem> {
        self.is_reached(commit)?;
        let mut call = Call::reading(self.repository, ["ls-tree", "-r", "-z", "-l", commit]);
        call.most_output = MOST_LISTED;
        let (listed, cut) = match self.git.run(call) {
            Ok(listed) => (listed, false),
            Err(Trouble::TooMuch(mut beginning)) => {
                // Without the one in whose middle it ends.
                let whole = beginning.iter().rposition(|b| *b == 0).unwrap_or(0);
                beginning.truncate(whole);
                (beginning, true)
            }
            Err(trouble) => return Err(trouble.into()),
        };
        let listed = entries(&listed)
            .ok_or_else(|| SourceProblem::Failed("git listed no files".to_string()))?;
        let plain = |entry: Entry| {
            let name = String::from_utf8(entry.name.clone()).ok()?;
            let is_file = matches!(entry.mode.as_str(), "100644" | "100755");
            (is_file && is_path_in_a_repository(&name)).then_some((name, entry))
        };
        let mut files: BTreeMap<String, Entry> = listed.into_iter().filter_map(plain).collect();
        let sizes: Vec<_> = files
            .iter()
            .map(|(name, entry)| (name.clone(), entry.size))
            .collect();
        let wanted = choose(&sizes).into_iter();
        let wanted: Vec<_> = wanted
            .filter_map(|name| files.remove_entry(&name))
            .collect();
        let bytes = wanted.iter().map(|(_, entry)| entry.size);
        if bytes.fold(0, u64::saturating_add) > MOST_BYTES {
            return Err(SourceProblem::Refused(format!(
                "{} is too large to be read.",
                self.address
            )));
        }
        let read = self.read(wanted)?.into_iter();
        let text = |file: ScriptFile| {
            (
                file.path,
                String::from_utf8_lossy(&file.contents).into_owned(),
            )
        };
        Ok(Contents {
            names: sizes.into_iter().map(|(name, _)| name).collect(),
            texts: read.map(text).collect(),
            cut,
        })
    }

    fn shown(&self, path: &str) -> String {
        match path {
            "" => self.address.to_string(),
            path => format!("\"{}\" of {}", path.escape_debug(), self.address),
        }
    }

    /// The contents of files whose sizes are known to be small.
    fn read(&self, found: Vec<(String, Entry)>) -> Result<Vec<ScriptFile>, SourceProblem> {
        let mut call = Call::reading(self.repository, ["cat-file", "--batch"]);
        for (_, entry) in &found {
            call.input.extend(format!("{}\n", entry.hash).into_bytes());
        }
        // With a line before each file and a line break after it.
        call.most_output = MOST_BYTES as usize + 100 * found.len();
        let answer = self.git.run(call)?;
        let mut rest = answer.as_slice();
        let mut files = Vec::new();
        for (path, entry) in found {
            let contents = (|| {
                let end = rest.iter().position(|b| *b == b'\n')?;
                let said = std::str::from_utf8(&rest[..end]).ok()?;
                if said != format!("{} blob {}", entry.hash, entry.size) {
                    return None;
                }
                let size = usize::try_from(entry.size).ok()?;
                let contents = rest.get(end + 1..end + 1 + size)?;
                rest = rest.get(end + 2 + size..)?;
                Some(contents.to_vec())
            })();
            let contents = contents.ok_or_else(|| {
                SourceProblem::Failed(format!("\"{path}\" could not be read from the copy"))
            })?;
            files.push(ScriptFile { path, contents });
        }
        files.sort_by(|one, other| one.path.cmp(&other.path));
        Ok(files)
    }
}
