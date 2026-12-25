//! What `gameServerFence` in the config says: how far the owner of a host opens the fence.

use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

/// The folder in which Lerevar keeps what no game server may see: tokens, and what
/// co-admins have changed and not yet applied.
const OWN_FOLDER: &str = ".lerevar";

/// How far below a folder that is to be opened such a folder is looked for. That of a
/// server is three below the folder with all servers.
const DEPTH: u32 = 5;
const MOST_FOLDERS: usize = 20_000;

/// For which a game server has no use, and in which the kernel shows and changes the host.
const OF_THE_SYSTEM: [&str; 3] = ["/proc", "/sys", "/dev"];

/// What a game server may do beyond what TES3MP needs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FenceSettings {
    /// Folders that it sees and writes, besides its own world.
    #[serde(default)]
    pub write: Vec<PathBuf>,
    /// Whether it may make TCP connections, and be reached by them.
    #[serde(default)]
    pub tcp: bool,
}

/// Reads the value of `gameServerFence`: `None` when the owner wants no fence. `kept` is
/// what no server may see wherever it lies, as the config itself or the key of the
/// certificate.
pub fn parse_game_server_fence(
    value: Option<&serde_json::Value>,
    kept: &[PathBuf],
) -> Result<Option<FenceSettings>, String> {
    let settings = match value {
        None => return Ok(Some(FenceSettings::default())),
        Some(serde_json::Value::Bool(false)) => return Ok(None),
        Some(value) => FenceSettings::deserialize(value).map_err(|error| {
            format!(
                "\"gameServerFence\" in the config cannot be used: {error}. It is false, or what \
                 game servers may do besides, as in {{\"write\": [\"/srv/shared\"], \"tcp\": true}}."
            )
        })?,
    };
    for folder in &settings.write {
        may_be_opened(folder, kept).map_err(|why| {
            format!(
                "\"gameServerFence\" in the config cannot open {} to game servers: {why}.",
                folder.display()
            )
        })?;
    }
    Ok(Some(settings))
}

fn may_be_opened(folder: &Path, kept: &[PathBuf]) -> Result<(), String> {
    if !folder.is_absolute() {
        return Err("it has to be a full path, which begins with /".to_string());
    }
    let real = std::fs::canonicalize(folder).map_err(|error| error.to_string())?;
    if !real.is_dir() {
        return Err("it is not a folder".to_string());
    }
    if real.parent().is_none() {
        return Err("that is the whole host".to_string());
    }
    if OF_THE_SYSTEM.iter().any(|system| real.starts_with(system)) {
        return Err("it belongs to the system".to_string());
    }
    let own = |part: Component| part.as_os_str() == OWN_FOLDER;
    if real.components().any(own) {
        return Err("Lerevar keeps what no game server may see there".to_string());
    }
    let kept = kept.iter().filter_map(|kept| kept.canonicalize().ok());
    if let Some(kept) = kept.into_iter().find(|kept| kept.starts_with(&real)) {
        return Err(format!("{} is in it", kept.display()));
    }
    if let Some(found) = own_folder_in(&real) {
        return Err(format!(
            "{} is in it, which no game server may see",
            found.display()
        ));
    }
    Ok(())
}

/// Looks into so many folders at most. What Lerevar knows of is in `kept` as well; this is
/// for a server that another daemon has, or one that is no longer on a list.
fn own_folder_in(folder: &Path) -> Option<PathBuf> {
    let mut level = vec![folder.to_path_buf()];
    let mut seen = 0;
    for _ in 0..DEPTH {
        let mut below = Vec::new();
        for folder in level {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                // Of a link this says that it is one, and it is not followed.
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                if entry.file_name() == OWN_FOLDER {
                    return Some(entry.path());
                }
                seen += 1;
                if seen > MOST_FOLDERS {
                    return None;
                }
                below.push(entry.path());
            }
        }
        level = below;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(label: &str) -> Scratch {
        let name = format!("lerevar-fence-{label}-{}", std::process::id());
        let dir = std::env::temp_dir().canonicalize().unwrap().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn parsed(value: Value) -> Result<Option<FenceSettings>, String> {
        parse_game_server_fence(Some(&value), &[])
    }

    #[test]
    fn a_fence_is_closed_unless_the_config_opens_it() {
        let closed = Some(FenceSettings::default());
        assert_eq!(parse_game_server_fence(None, &[]), Ok(closed.clone()));
        assert_eq!(parsed(json!({})), Ok(closed));
        assert_eq!(parsed(json!(false)), Ok(None));
        let tcp = parsed(json!({"tcp": true})).unwrap().unwrap();
        assert!(tcp.tcp && tcp.write.is_empty());
    }

    /// A word that is spelt wrong would leave the owner believing something else.
    #[test]
    fn a_value_that_says_nothing_known_is_refused() {
        for value in [
            json!(true),
            json!("false"),
            json!({"tpc": true}),
            json!({"tcp": "yes"}),
            json!({"write": "/srv"}),
            json!(["/srv"]),
        ] {
            let why = parsed(value.clone()).unwrap_err();
            assert!(why.contains("\"gameServerFence\""), "{value}: {why}");
        }
    }

    #[test]
    fn no_folder_is_opened_that_holds_what_servers_may_not_see() {
        let dir = scratch("open");
        let at = |path: &str| dir.0.join(path);
        for folder in [
            "shared/notes",
            "servers/friday/data/.lerevar/pending",
            "host",
        ] {
            std::fs::create_dir_all(at(folder)).unwrap();
        }
        std::fs::write(at("host/config.json"), "{}").unwrap();
        let kept = [at("host/config.json"), at("not/there")];
        let open = |folder: PathBuf| {
            let value = json!({"write": [folder]});
            parse_game_server_fence(Some(&value), &kept)
        };
        let shared = open(at("shared")).unwrap().unwrap();
        assert_eq!(shared.write, [at("shared")]);

        for folder in [
            "/".into(),
            "/proc/self".into(),
            // There is such a folder, wherever the daemon was started.
            ".".into(),
            at("nowhere"),
            at("host/config.json"),
            at("host"),
            at("servers"),
            at("servers/friday/data/.lerevar"),
            at("servers/friday/data/.lerevar/pending"),
            at("shared/../servers"),
        ] {
            assert!(open(folder.clone()).is_err(), "{}", folder.display());
        }
        // On Windows, where there is no fence, that is no full path.
        #[cfg(unix)]
        {
            let why = parsed(json!({"write": ["/"]})).unwrap_err();
            assert!(why.contains("whole host"), "{why}");
            std::os::unix::fs::symlink(at("servers"), at("link")).unwrap();
            assert!(open(at("link")).is_err());
        }
    }
}
