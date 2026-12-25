//! The TES3MP runtime an instance runs on: where it comes from, how it is
//! installed, and what an installed one contains.
//!
//! Lerevar never ships a TES3MP build; every instance pulls its own. This
//! module owns that acquisition end to end — `RuntimeSource` says where from
//! (a GitHub release, a directory the user already has, an archive on disk),
//! `acquire` puts it on disk, and `inspect` reports what actually landed.
//!
//! `health` answers the question `inspect` cannot: a Linux tarball whose
//! files are all present still cannot start if the machine is missing a
//! shared library it links against, so every install ends by running the
//! client once and naming what the loader could not find.
//!
//! `build_hash` reads which build an install is, which is what TES3MP itself
//! admits a player by.
//!
//! Two of those pieces answer to the version lock: `trust` decides which
//! GitHub repositories may be downloaded from at all (the client's list, never
//! a server's), and `version_lock` decides what a host's advertised runtime may
//! do — preselect a picker, or require an `update` before the client launches.
//! `download_page` is the one thing a host may say outside that list: a web
//! page for the player to open by hand, which Lerevar itself never fetches.

pub mod acquire;
pub mod build_hash;
pub mod download_page;
pub mod github;
pub mod health;
pub mod inspect;
pub mod source;
pub mod trust;
pub mod update;
pub mod version_lock;

pub use acquire::acquire;
pub use build_hash::{client_build, server_build, BuildHash};
pub use download_page::{
    advertised_download_page, load_download_page, save_download_page, DownloadPage,
};
pub use github::{find_asset_by_name, select_release_asset, select_tes3mp_asset};
pub use health::{
    check_runtime_health, server_cannot_start, MissingLibrary, RuntimeHealth, RuntimeHealthStatus,
};
pub use inspect::{inspect, inspect_archive, inspect_source, RuntimeInfo, RuntimeInspection};
pub use source::{
    normalize_repo, normalize_runtime_hint, PlatformAssets, RuntimeHint, RuntimeSource,
    TargetPlatform, DEFAULT_TES3MP_REPO,
};
pub use trust::{
    add_trusted_repo, is_trusted_repo, normalize_trusted_repo, remove_trusted_repo, trusted_repos,
    untrusted_repo_message, TrustedRepo, TrustedRuntimeRepos, BUILTIN_TRUSTED_RUNTIME_REPOS,
};
pub use update::{find_required_release, stage_runtime, StagedRuntime};
pub use version_lock::{
    resolve_runtime_hint, runtime_mismatch, untrusted_hint_message, Builds, RuntimeHintResolution,
    RuntimeMismatch,
};
