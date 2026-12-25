//! What the co-admin routes say of server scripts ([`crate::server_scripts`]).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::server_scripts::Recipe;

/// `GET /admin/scripts`, and what each change of a server's scripts answers: what the server
/// has from the next start of its game on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminServerScripts {
    pub can_change: bool,
    /// Why not, and what the owner can do about it. There is no fence, for one.
    pub cannot_change_because: Option<String>,
    /// The number of the set, which a change names. 0 for a server that never had one.
    pub set: u32,
    /// Who made that set. `null` for a server that never had one, and from a host that does
    /// not say.
    #[ts(optional = nullable)]
    pub by: Option<String>,
    /// When. RFC 3339.
    #[ts(optional = nullable)]
    pub at: Option<String>,
    /// Whether the game that runs now was started with another set.
    pub wait_for_restart: bool,
    /// How many files the owner has put into `server/scripts/custom` by hand.
    pub own_files: u32,
    /// In the order in which they are loaded.
    pub scripts: Vec<AdminServerScript>,
    /// The sets from before that are still kept, the newest first.
    pub earlier: Vec<AdminScriptSet>,
    /// Why the game stopped, when a script was the cause.
    pub problem: Option<AdminScriptProblem>,
    /// From when the copies of the world are that the host has made before a change of
    /// scripts, the newest first. RFC 3339.
    pub world_copies: Vec<String>,
    /// Why there is none from before the last change, where that is so.
    pub world_copy_problem: Option<String>,
}

impl AdminServerScripts {
    /// What going back means when nobody says how far: the newest set from before that can be
    /// chosen and with which no script has stopped the game. The set that did is the newest one
    /// right after somebody went back from it.
    pub fn to_go_back_to(&self) -> Option<&AdminScriptSet> {
        let mut earlier = self.earlier.iter();
        earlier.find(|set| !set.stopped_the_game && set.cannot_go_back_because.is_none())
    }
}

/// One script that a server has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminServerScript {
    pub name: String,
    pub source: String,
    pub path: String,
    pub commit: String,
    /// When the commit was made. RFC 3339.
    pub date: String,
    pub tag: Option<String>,
    pub about: String,
    /// The scripts of this server that need it. It goes with the last of them if nobody
    /// has asked for it.
    pub needed_by: Vec<String>,
    /// Whether it is there only because another needs it.
    pub added_unasked: bool,
    /// How many versions are newer. 0 also when the host no longer knows.
    pub newer: u32,
    /// Whether the owner still approves its source. If not, its version stays, and it cannot
    /// come back once it is taken out.
    pub source_approved: bool,
    pub settings: AdminScriptSettingsKind,
}

/// Where a script has what a co-admin can set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum AdminScriptSettingsKind {
    /// In a JSON file in `server/data/custom`.
    File,
    /// In assignments at the top of its Lua.
    Constants,
    /// Only in its code, if anywhere.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminScriptSet {
    pub set: u32,
    /// RFC 3339.
    pub at: String,
    pub by: String,
    pub scripts: Vec<String>,
    /// Whether one of its scripts has stopped the game.
    #[serde(default)]
    pub stopped_the_game: bool,
    /// Why nobody can go back to it, and what the owner can do about it. `null` also from a
    /// host that does not say.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cannot_go_back_because: Option<String>,
}

/// The text is a stranger's program's. It is cut to a length, and has no password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminScriptProblem {
    pub script: String,
    pub error: String,
    /// RFC 3339.
    pub at: String,
}

/// What `POST /admin/scripts` is sent: all the scripts that the server is to have. The host
/// adds what they need. It answers when the trial start is over, which takes seconds.
///
/// 409 with a sentence in `error` that names the script, if the trial start failed or two
/// scripts collide. 412 if another set counts by now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct AdminScriptsChange {
    /// [`AdminServerScripts::set`] as the co-admin saw it.
    pub set: u32,
    pub scripts: Vec<AdminScriptChoice>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct AdminScriptChoice {
    pub name: String,
    pub source: String,
    pub commit: String,
    /// For one that is on no list. `null` takes the recipe that the server has, or the
    /// one that Lerevar ships.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub recipe: Option<Recipe>,
    /// What is to be changed, by [`AdminScriptSetting::key`]. What is not named stays, and
    /// `null` takes the version's own value again.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    #[ts(type = "Record<string, unknown>")]
    pub settings: Map<String, Value>,
}

/// What `POST /admin/scripts/back` is sent. The set `to` counts again, as a new one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct AdminScriptsBack {
    pub set: u32,
    pub to: u32,
}

/// `GET /admin/scripts/{name}/settings`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminScriptSettings {
    pub kind: AdminScriptSettingsKind,
    /// In the order of the file.
    pub entries: Vec<AdminScriptSetting>,
    /// What was set for an earlier version and counts no longer, by key.
    pub dropped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminScriptSetting {
    /// The name of a constant, or the way to a value in the file as a JSON pointer.
    pub key: String,
    /// A new value has to have the type that this one has.
    #[ts(type = "unknown")]
    pub value: Value,
    /// What the version itself has.
    #[ts(type = "unknown")]
    pub default: Value,
    /// The comment beside a constant.
    pub explanation: Option<String>,
}

/// `GET /admin/script-sources`: what the owner of the host has approved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminScriptSources {
    pub sources: Vec<AdminScriptSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminScriptSource {
    /// `https://…`, as the owner approved it.
    pub address: String,
    pub state: AdminScriptSourceState,
    /// When the copy was last brought up to date. RFC 3339. `null` if it never was.
    pub fetched_at: Option<String>,
    /// Why the last try failed. The copy from before still serves.
    pub error: Option<String>,
    /// The scripts in it that Lerevar knows.
    pub scripts: Vec<AdminOfferedScript>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum AdminScriptSourceState {
    Ready,
    Fetching,
    /// There is no copy, or the last try to update it failed.
    Failed,
    /// Its history is not the one from before. The owner decides whether to go on.
    Rewritten,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminOfferedScript {
    pub recipe: Recipe,
    /// The version to choose unless the co-admin wants another: the one that was tried, or
    /// the newest. `null` while there is no copy.
    pub version: Option<AdminScriptVersion>,
    /// The scripts that come along, those that they need included.
    pub brings: Vec<String>,
    /// Those of them whose source the owner has not approved. It cannot be chosen then.
    pub lacks: Vec<String>,
}

/// `GET /admin/script-sources/versions?source=…&path=…` has up to 100, the newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminScriptVersion {
    pub commit: String,
    /// RFC 3339.
    pub date: String,
    pub tag: Option<String>,
    /// The first line of what its author wrote about it.
    pub message: String,
    /// Whether this is the commit that Lerevar's list was tried with.
    pub tried: bool,
}

/// `GET /admin/script-sources/changes?source=…&path=…&from=…&to=…`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminScriptChanges {
    /// The versions after `from`, up to `to`, the newest first.
    pub versions: Vec<AdminScriptVersion>,
    /// A diff as text.
    pub difference: String,
    /// Whether it was longer than the host sends.
    pub cut: bool,
}

/// What `POST /admin/script-sources/fetch` is sent. It answers 202 at once with what
/// `GET /admin/script-sources` says then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct AdminScriptSourceFetch {
    /// `null` for all of them.
    pub source: Option<String>,
}

/// `GET /admin/script-sources/found?source=…&commit=…`: the scripts that the host finds in a
/// source at one version, by its own rules.
///
/// With `file=…` it has that script and what comes along with it, made from what the co-admin
/// answered: `line=…`, the line with `require` from its description, and `needs=…`, the names
/// of other scripts with commas between them, or nothing. 409 with a sentence for an answer
/// that cannot be used.
///
/// `commit` is a version of the whole source. A server chooses among the versions of the
/// recipe's own `path`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminFoundScripts {
    /// Those for TES3MP 0.8 come first.
    pub scripts: Vec<AdminFoundScript>,
    /// The other Lua files. A co-admin may say that one of them is the script.
    pub left_out: Vec<AdminLeftOutFile>,
    /// Whether the source has more than the host reads.
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminFoundScript {
    /// Two may have the same one: a script is there for TES3MP 0.7 and for 0.8.
    pub name: String,
    /// The file that is loaded, from the root of the source.
    pub file: String,
    /// `0.8.1`, if its folder or its description names one.
    pub for_version: Option<String>,
    /// How it is loaded. `null` while `question` is open.
    pub recipe: Option<Recipe>,
    pub question: Option<AdminScriptQuestion>,
    /// Whether it does nothing by itself and is there for another one that needs it.
    pub only_for_others: bool,
    /// Sentences for the co-admin about what is not sure. They may quote its description.
    pub notes: Vec<String>,
}

/// What the host cannot work out about a script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
#[ts(export)]
pub enum AdminScriptQuestion {
    /// How is it loaded? Its description may have a line with `require`.
    WhichLine,
    /// Which other scripts does it need?
    WhatItNeeds {
        /// Those that its description names, or its code for what may be off.
        maybe: Vec<String>,
        /// What its code uses and the host does not know: a module or a global name.
        lacks: Vec<String>,
    },
    /// No answer helps.
    CannotBeLoaded { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminLeftOutFile {
    pub file: String,
    /// A sentence that says why it was not taken for a script.
    pub why: String,
}
