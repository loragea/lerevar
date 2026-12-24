//! Writing `servers.json`, and the lock that lets one daemon at a time do that.
//!
//! An owner edits the file too, also while the daemon runs. So it is read again for
//! each change, what the daemon does not know in it stays, and one that cannot be
//! read is not written over.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use serde_json::{json, Map, Value};

use super::list::{read_contents, server_list_path, ServerRecord, RENAMED_FROM, VERSION};
use crate::instance_data::replace_file;
use crate::lerevar_server::state::log_label;

const LOCK_FILE: &str = ".servers.lock";

pub(super) struct ListFile {
    path: PathBuf,
    lock_path: PathBuf,
    /// Set once there was a file. If it is gone after that, an owner moved it or
    /// its disk is gone, and a new one would lack the servers it had.
    seen: AtomicBool,
    /// Held for as long as this process lives, however that ends.
    lock: Mutex<Option<File>>,
    /// Held from the reading of the file to its writing. The servers of a host that has
    /// just started are made ready beside what co-admins change.
    changing: Mutex<()>,
}

/// Why this process may not write the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoLock {
    /// Another process hosts its servers.
    Another(String),
    /// There can be no lock at all. Whether another process has the list is not
    /// known.
    Impossible(String),
}

impl NoLock {
    pub fn why(&self) -> &str {
        match self {
            Self::Another(why) | Self::Impossible(why) => why,
        }
    }
}

impl ListFile {
    pub fn in_folder(root_path: &Path) -> Self {
        Self {
            path: server_list_path(root_path),
            lock_path: root_path.join(LOCK_FILE),
            seen: AtomicBool::new(false),
            lock: Mutex::new(None),
            changing: Mutex::new(()),
        }
    }

    /// Makes the list this process's own. `true` when it was not before.
    pub fn lock(&self) -> Result<bool, NoLock> {
        let mut lock = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        if lock.is_some() {
            return Ok(false);
        }
        let impossible = |error: std::io::Error| {
            NoLock::Impossible(format!("Cannot lock {}: {error}", self.lock_path.display()))
        };
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
        let file = options.open(&self.lock_path).map_err(impossible)?;
        match file.try_lock() {
            Ok(()) => {
                *lock = Some(file);
                Ok(true)
            }
            Err(TryLockError::WouldBlock) => Err(NoLock::Another(format!(
                "Another lerevar-host has the servers in {}. Only one can host them.",
                self.path.display()
            ))),
            Err(TryLockError::Error(error)) => Err(impossible(error)),
        }
    }

    pub fn exists(&self) -> bool {
        std::fs::symlink_metadata(&self.path).is_ok()
    }

    pub fn is_locked(&self) -> bool {
        let lock = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        lock.is_some()
    }

    /// The entries as they are now. No file is an empty list, if there never was one.
    pub fn records(&self) -> Result<Vec<ServerRecord>, String> {
        Ok(self.read()?.1)
    }

    fn read(&self) -> Result<(Value, Vec<ServerRecord>), String> {
        let Some((contents, records)) = read_contents(&self.path)? else {
            // Not to be looked up is not the same as not there.
            let gone = std::fs::symlink_metadata(&self.path);
            return match gone.map_err(|error| error.kind()) {
                Err(std::io::ErrorKind::NotFound) if !self.seen.load(Ordering::SeqCst) => {
                    Ok((json!({"version": VERSION, "servers": []}), Vec::new()))
                }
                _ => Err(format!(
                    "The list of servers, {}, is gone. Put it back.",
                    self.path.display()
                )),
            };
        };
        self.seen.store(true, Ordering::SeqCst);
        let list = serde_json::from_str(&contents).map_err(|error| error.to_string())?;
        Ok((list, records))
    }

    pub fn add(&self, entry: Value) -> Result<(), String> {
        self.change(|entries, _| {
            entries.push(entry);
            Ok(())
        })
    }

    /// Changes keys of the entry that the name `name` means.
    pub fn edit(
        &self,
        name: &str,
        edit: impl FnOnce(&mut Map<String, Value>),
    ) -> Result<(), String> {
        self.change(|entries, at| {
            let entry = at(name).and_then(|at| entries[at].as_object_mut());
            edit(entry.ok_or_else(|| not_on_the_list(name))?);
            Ok(())
        })
    }

    /// Gives a server another display name, here and with `write_cfg` in its cfg, which has
    /// `hostname` until then. That is noted here first, so that a host that is stopped
    /// before the cfg is written can finish it. An error of `write_cfg` is the inner one,
    /// and the server then keeps its name.
    pub fn rename(
        &self,
        name: &str,
        display_name: &str,
        hostname: &str,
        write_cfg: impl FnOnce() -> Result<(), String>,
    ) -> Result<Result<(), String>, String> {
        let mut before = None;
        self.edit(name, |entry| {
            before = entry.insert("displayName".to_string(), display_name.into());
            entry.insert(RENAMED_FROM.to_string(), hostname.into());
        })?;
        let written = write_cfg();
        let edited = self.edit(name, |entry| {
            if let (Err(_), Some(before)) = (&written, before) {
                entry.insert("displayName".to_string(), before);
            }
            entry.shift_remove(RENAMED_FROM);
        });
        if let Err(error) = edited {
            log::error!("{}{error}", log_label(name));
        }
        Ok(written)
    }

    /// Takes the entry off the list that the name `name` means.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        self.change(|entries, at| {
            entries.remove(at(name).ok_or_else(|| not_on_the_list(name))?);
            Ok(())
        })
    }

    /// `change` gets the entries, and where the first of a name is.
    fn change(
        &self,
        change: impl FnOnce(&mut Vec<Value>, &dyn Fn(&str) -> Option<usize>) -> Result<(), String>,
    ) -> Result<(), String> {
        if !self.is_locked() {
            return Err(format!("{} is not locked", self.path.display()));
        }
        let _alone = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut list, records) = self.read()?;
        let entries = list.get_mut("servers").and_then(Value::as_array_mut);
        let entries = entries.ok_or("The list of servers has no servers")?;
        change(entries, &|name| {
            records.iter().position(|record| record.name == name)
        })?;
        let mut contents = serde_json::to_vec_pretty(&list).map_err(|error| error.to_string())?;
        contents.push(b'\n');
        replace_file(&self.path, &contents)
            .map_err(|error| format!("Cannot write {}: {error}", self.path.display()))?;
        self.seen.store(true, Ordering::SeqCst);
        Ok(())
    }
}

fn not_on_the_list(name: &str) -> String {
    format!("There is no server \"{name}\" on the list any more.")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn folder() -> Folder {
        let name = format!("lerevar-list-file-{}", uuid::Uuid::new_v4());
        let folder = Folder(std::env::temp_dir().join(name));
        std::fs::create_dir_all(&folder.0).unwrap();
        folder
    }

    fn locked(folder: &Folder) -> ListFile {
        let list = ListFile::in_folder(&folder.0);
        list.lock().unwrap();
        list
    }

    fn write(folder: &Folder, contents: &str) {
        std::fs::write(folder.0.join("servers.json"), contents).unwrap();
    }

    fn contents(folder: &Folder) -> Value {
        serde_json::from_slice(&std::fs::read(folder.0.join("servers.json")).unwrap()).unwrap()
    }

    /// An owner adds entries and notes, and a later release its own keys.
    #[test]
    fn a_change_keeps_what_the_daemon_does_not_know_and_the_order_of_it() {
        let folder = folder();
        let list = locked(&folder);
        write(
            &folder,
            r#"{"note": "mine", "version": 1, "servers": [
                {"zeta": [1], "name": "friday", "id": "1", "displayName": "A", "colour": "red"},
                {"name": "../../etc", "id": "2", "displayName": "B", "removedAt": 7},
                {"name": "friday", "id": "3", "displayName": "C"}], "after": {"b": 1, "a": 2}}"#,
        );
        list.edit("friday", |entry| {
            entry.insert("removedAt".to_string(), "now".into());
        })
        .unwrap();
        list.add(json!({"name": "sunday", "id": "4", "displayName": "D"}))
            .unwrap();

        let now = contents(&folder);
        let expected = json!({"note": "mine", "version": 1, "servers": [
            {"zeta": [1], "name": "friday", "id": "1", "displayName": "A", "colour": "red",
             "removedAt": "now"},
            {"name": "../../etc", "id": "2", "displayName": "B", "removedAt": 7},
            {"name": "friday", "id": "3", "displayName": "C"},
            {"name": "sunday", "id": "4", "displayName": "D"}], "after": {"b": 1, "a": 2}});
        // As text, since two objects are equal in any order.
        assert_eq!(now.to_string(), expected.to_string());

        // The first of the name, and after it the one that then is the first.
        list.remove("friday").unwrap();
        let left = contents(&folder);
        assert_eq!(left["servers"][0]["name"], "../../etc");
        assert_eq!(left["servers"][1]["id"], "3");
        assert!(list.remove("monday").is_err());
    }

    /// Whoever finds the list as it is while the cfg is written can finish the renaming.
    #[test]
    fn a_renaming_is_noted_on_the_list_before_the_cfg_is_written() {
        let folder = folder();
        let list = locked(&folder);
        let entry = json!({"name": "friday", "id": "1", "displayName": "A"});
        list.add(entry.clone()).unwrap();
        let noted = json!({"name": "friday", "id": "1", "displayName": "B", "renamedFrom": "a"});
        for (written, after) in [
            (Err("no room".to_string()), entry),
            (
                Ok(()),
                json!({"name": "friday", "id": "1", "displayName": "B"}),
            ),
        ] {
            let mut meanwhile = Value::Null;
            let renamed = list.rename("friday", "B", "a", || {
                meanwhile = contents(&folder)["servers"][0].clone();
                written.clone()
            });
            assert_eq!(renamed, Ok(written));
            assert_eq!(meanwhile, noted);
            assert_eq!(contents(&folder)["servers"][0], after);
        }

        // Nor is the cfg written if that cannot be noted.
        let renamed = list.rename("monday", "B", "a", || panic!("written"));
        assert!(renamed.is_err());
    }

    #[test]
    fn a_list_that_cannot_be_read_is_not_written_over() {
        let folder = folder();
        let list = locked(&folder);
        for unreadable in [
            "{\"version\": 1, \"servers\": [",
            "{\"version\": 2, \"servers\": []}",
            "{\"version\": 1, \"servers\": [{\"name\": \"friday\"}]}",
        ] {
            write(&folder, unreadable);
            let refused = list.add(json!({"name": "a", "id": "1", "displayName": "A"}));
            assert!(refused.unwrap_err().contains("servers.json"));
            let left = std::fs::read_to_string(folder.0.join("servers.json")).unwrap();
            assert_eq!(left, unreadable);
        }
    }

    #[test]
    fn a_list_that_was_there_and_is_gone_is_not_begun_anew() {
        let folder = folder();
        let list = locked(&folder);
        assert_eq!(list.records().unwrap().len(), 0);
        list.add(json!({"name": "a", "id": "1", "displayName": "A"}))
            .unwrap();
        std::fs::remove_file(folder.0.join("servers.json")).unwrap();
        assert!(list.records().unwrap_err().contains("is gone"));
        assert!(list.remove("a").is_err());
        assert!(!folder.0.join("servers.json").exists());
    }

    /// As when the disk that the list is on was not mounted.
    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_nowhere_is_a_list_that_cannot_be_read() {
        let folder = folder();
        let path = folder.0.join("servers.json");
        std::os::unix::fs::symlink(folder.0.join("disk/servers.json"), &path).unwrap();
        assert!(super::super::read_server_list(&path).is_err());
        assert!(locked(&folder).records().is_err());
    }

    #[test]
    fn a_list_is_one_process_s_own() {
        let folder = folder();
        let list = locked(&folder);
        assert_eq!(list.lock(), Ok(false));
        let second = ListFile::in_folder(&folder.0);
        assert!(matches!(second.lock(), Err(NoLock::Another(_))));
        assert!(second
            .add(json!({"name": "a", "id": "1", "displayName": "A"}))
            .is_err());
        drop(list);
        assert_eq!(second.lock(), Ok(true));
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_is_not_a_file_somewhere_else() {
        let folder = folder();
        let elsewhere = folder.0.join("elsewhere");
        std::os::unix::fs::symlink(&elsewhere, folder.0.join(LOCK_FILE)).unwrap();
        let list = ListFile::in_folder(&folder.0);
        assert!(matches!(list.lock(), Err(NoLock::Impossible(_))));
        assert!(!elsewhere.exists());
    }
}
