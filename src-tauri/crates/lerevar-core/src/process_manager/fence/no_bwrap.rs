//! There is no fence on this system.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::FenceSettings;

const WHY: &str = "Only a host on Linux can have a fence round its game servers.";

pub(super) fn try_out(_: &FenceSettings) -> Result<(PathBuf, bool), String> {
    Err(WHY.to_string())
}

pub(super) fn around(
    _: &Path,
    _: bool,
    _: &FenceSettings,
    _: &Path,
    _: &Path,
) -> Result<Command, String> {
    Err(WHY.to_string())
}

pub(super) fn around_a_tool(
    _: &Path,
    _: bool,
    _: &Path,
    _: &super::Tool,
) -> Result<Command, String> {
    Err(WHY.to_string())
}

pub(super) fn dead_links(_: &FenceSettings, _: &Path) -> Result<Vec<PathBuf>, String> {
    Err(WHY.to_string())
}
