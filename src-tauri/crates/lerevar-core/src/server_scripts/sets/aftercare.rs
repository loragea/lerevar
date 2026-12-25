//! Where the copies of the world and the scripts that stopped a game come in. Until then a
//! server has neither.

use std::path::Path;

use crate::admin::AdminScriptProblem;

/// The copies of a server's world from before its scripts were changed.
#[derive(Default)]
pub(super) struct WorldCopies {
    /// From when they are, the newest first. RFC 3339.
    pub from: Vec<String>,
    /// Why there is none from before the last change.
    pub problem: Option<String>,
}

pub(super) fn world_copies(_data_dir: &Path) -> WorldCopies {
    WorldCopies::default()
}

/// Before the first start with another set, when nothing of the last game runs any more. An
/// error is a sentence for co-admins. The server starts all the same.
pub(super) fn copy_world(
    _data_dir: &Path,
    _tes3mp_dir: &Path,
    _ending: impl Fn() -> bool,
) -> Result<(), String> {
    Ok(())
}

/// Which script stopped the game, until that is forgotten or another set than `set` counts.
pub(super) fn problem(_data_dir: &Path, _set: u32) -> Option<AdminScriptProblem> {
    None
}

pub(super) fn forget_problem(_data_dir: &Path) -> Result<(), String> {
    Ok(())
}
