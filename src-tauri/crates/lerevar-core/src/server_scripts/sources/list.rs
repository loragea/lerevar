//! `<data of the first server>/.lerevar/script-sources.json`: the repositories that the
//! owner of the host has approved. Only the owner's commands write it, and no route.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::address::{is_same_address, normalize_address};
use crate::admin::write_private;

const VERSION: u32 = 1;

/// All but a few of those that there are fit in.
pub const USUAL_LIMIT_MB: u32 = 50;
pub const HIGHEST_LIMIT_MB: u32 = 2000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovedSource {
    pub address: String,
    /// RFC 3339.
    pub approved_at: String,
    /// How large the copy may become. [`USUAL_LIMIT_MB`] without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_mb: Option<u32>,
}

impl ApprovedSource {
    pub fn limit_bytes(&self) -> u64 {
        u64::from(self.limit_mb.unwrap_or(USUAL_LIMIT_MB)) * 1_000_000
    }
}

#[derive(Serialize, Deserialize)]
struct List {
    version: u32,
    sources: Vec<ApprovedSource>,
}

pub(super) fn list_path(lerevar_dir: &Path) -> PathBuf {
    lerevar_dir.join("script-sources.json")
}

/// What is approved now. A file that cannot be used approves nothing, and nothing is
/// guessed from it.
pub(super) fn read_list(lerevar_dir: &Path) -> Result<Vec<ApprovedSource>, String> {
    let path = list_path(lerevar_dir);
    let cannot = |why: String| {
        format!(
            "The list of approved script sources, {}, cannot be used: {why}",
            path.display()
        )
    };
    let written = match std::fs::read_to_string(&path) {
        Ok(written) => written,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(cannot(error.to_string())),
    };
    let list: List = serde_json::from_str(&written).map_err(|error| cannot(error.to_string()))?;
    if list.version != VERSION {
        return Err(cannot(format!(
            "it has version {}, and this lerevar-host knows {VERSION}",
            list.version
        )));
    }
    // An owner may have edited it.
    for (at, source) in list.sources.iter().enumerate() {
        if normalize_address(&source.address).as_ref() != Ok(&source.address) {
            return Err(cannot(format!("{:?} is no address", source.address)));
        }
        let before = &list.sources[..at];
        if before
            .iter()
            .any(|s| is_same_address(&s.address, &source.address))
        {
            return Err(cannot(format!("{} is there twice", source.address)));
        }
    }
    Ok(list.sources)
}

pub(super) fn write_list(lerevar_dir: &Path, sources: Vec<ApprovedSource>) -> Result<(), String> {
    std::fs::create_dir_all(lerevar_dir)
        .map_err(|error| format!("Cannot make {}: {error}", lerevar_dir.display()))?;
    let list = List {
        version: VERSION,
        sources,
    };
    let list = serde_json::to_string_pretty(&list).map_err(|error| error.to_string())?;
    write_private(&list_path(lerevar_dir), list.as_bytes())
}
