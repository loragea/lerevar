//! What is to be seen of a server in its folder, which may be on a disk of its own.
//! One that does not answer must not hold up whoever asks about the others, so
//! nobody waits longer than [`LIMIT`].

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

use super::deletion::last_written;
use super::list::own_folders;
use crate::instance_data::manifest_path;
use crate::instance_setup::{
    find_server_defaults_cfg, instance_tes3mp_dir, read_tes3mp_server_settings, server_home,
};

const LIMIT: Duration = Duration::from_secs(10);

/// A look at a dead disk never ends, and neither does its thread. With this many of
/// those there are no new ones.
const MOST_LOOKS: usize = 8;

static LOOKS: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Folder {
    Missing,
    There,
    /// A link, wherever that leads.
    Link,
}

#[derive(Debug, Clone)]
pub(super) struct Facts {
    pub folder: Folder,
    /// The one in its `tes3mp-server-default.cfg`.
    pub game_port: Option<u16>,
    pub last_used: Option<DateTime<Utc>>,
    /// The folders it writes to, wherever links lead.
    pub own: Vec<PathBuf>,
}

impl Facts {
    fn of(root: &Path) -> Self {
        let folder = match std::fs::symlink_metadata(root) {
            Ok(about) if about.file_type().is_symlink() => Folder::Link,
            Err(error) if error.kind() == ErrorKind::NotFound => Folder::Missing,
            _ => Folder::There,
        };
        let tes3mp = instance_tes3mp_dir(root);
        let data = root.join("data");
        let mut written = vec![manifest_path(&data)];
        let program = find_server_defaults_cfg(&tes3mp).ok();
        let usual = program.and_then(|cfg| Some(cfg.parent()?.join("server")));
        let homes = server_home(&tes3mp).into_iter().chain(usual);
        written.extend(homes.map(|home| home.join("data")));
        Self {
            folder,
            game_port: read_tes3mp_server_settings(&tes3mp)
                .ok()
                .map(|settings| settings.port),
            last_used: last_written(&written),
            own: own_folders(root, &data),
        }
    }
}

/// Looks at `servers`, given as names and folders. One that has not answered in time
/// is not in what is returned, and nor are those after it.
pub(super) fn look_at(servers: Vec<(String, PathBuf)>) -> BTreeMap<String, Facts> {
    let deadline = Instant::now() + LIMIT;
    let left = || deadline.saturating_duration_since(Instant::now());
    look_with(servers, left, Facts::of)
}

fn look_with(
    servers: Vec<(String, PathBuf)>,
    mut left: impl FnMut() -> Duration,
    look: impl Fn(&Path) -> Facts + Send + 'static,
) -> BTreeMap<String, Facts> {
    if LOOKS.fetch_add(1, Ordering::SeqCst) >= MOST_LOOKS {
        LOOKS.fetch_sub(1, Ordering::SeqCst);
        return BTreeMap::new();
    }
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        for (name, root) in servers {
            if tell.send((name, look(&root))).is_err() {
                break;
            }
        }
        LOOKS.fetch_sub(1, Ordering::SeqCst);
    });
    std::iter::from_fn(|| told.recv_timeout(left()).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_does_not_answer_hides_none_before_it() {
        let (_end, ended) = mpsc::channel::<()>();
        let servers = ["friday", "dead", "sunday"].map(|name| (name.to_string(), name.into()));
        let mut waits = [Duration::from_secs(60), Duration::ZERO].into_iter();
        let left = move || waits.next().unwrap();
        let looked = look_with(servers.into(), left, move |root| {
            if root == Path::new("dead") {
                let _ = ended.recv();
            }
            Facts {
                folder: Folder::There,
                game_port: Some(1),
                last_used: None,
                own: Vec::new(),
            }
        });
        assert_eq!(looked.keys().collect::<Vec<_>>(), ["friday"]);
    }
}
