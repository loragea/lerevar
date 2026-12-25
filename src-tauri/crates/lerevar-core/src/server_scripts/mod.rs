//! Server scripts that co-admins choose from repositories which the host's owner has
//! approved.
//!
//! A script is a [`Recipe`], a commit and the files that the two name. Scripts are programs
//! by strangers. They run only in the fence round the game server
//! ([`crate::process_manager::Fence`]), and nothing here runs one outside it.

pub mod problem;
pub mod recipe;
pub(crate) mod sets;
pub mod settings;
pub mod sources;
mod tes3mp;
pub mod work_out;
pub mod worlds;

pub use recipe::Recipe;

use crate::admin::AdminScriptVersion;

/// One file of a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFile {
    /// Below what was asked for, with `/`. The file's own name when a file was asked for.
    pub path: String,
    pub contents: Vec<u8>,
}

/// Why the host's copies did not give what was asked for. Each has a sentence for the
/// co-admin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceProblem {
    /// The owner has not approved the address, or no longer does.
    NotApproved(String),
    /// None of the source's own branches and tags reaches the commit, or it has no such
    /// file or folder.
    NoSuchVersion(String),
    /// What is there is no script as the host takes them: too large, too many files, a
    /// link, a name that is not plain.
    Refused(String),
    /// The copy could not be read.
    Failed(String),
}

impl std::fmt::Display for SourceProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::NotApproved(why)
        | Self::NoSuchVersion(why)
        | Self::Refused(why)
        | Self::Failed(why)) = self;
        f.write_str(why)
    }
}

/// The host's copies of the approved repositories, as the servers' sets of scripts see them.
///
/// `path` is that of a [`Recipe`]: a file, a folder, or empty for the whole repository.
/// Every call blocks. What comes back are plain files with plain relative names, within the
/// limits of size and number.
pub trait ApprovedScripts: Send + Sync {
    /// The addresses that the owner has approved.
    fn approved(&self) -> Vec<String>;

    /// The recipe that Lerevar ships for a script of this name in this source.
    fn suggested(&self, source: &str, name: &str) -> Option<Recipe>;

    /// What comes along when a script needs `name` and the server has none of that name: the
    /// recipe that Lerevar ships under it, whatever its source, and the version to choose.
    /// `None` if it is on no list.
    fn to_bring(&self, name: &str) -> Option<Result<(Recipe, AdminScriptVersion), SourceProblem>>;

    /// The files at `path` in `commit`.
    fn files(
        &self,
        source: &str,
        commit: &str,
        path: &str,
    ) -> Result<Vec<ScriptFile>, SourceProblem>;

    /// `commit` as a version of `path`.
    fn version(
        &self,
        source: &str,
        commit: &str,
        path: &str,
    ) -> Result<AdminScriptVersion, SourceProblem>;

    /// How many versions of `path` are newer than `commit`. 0 when that is not known.
    fn newer(&self, source: &str, commit: &str, path: &str) -> u32;
}
