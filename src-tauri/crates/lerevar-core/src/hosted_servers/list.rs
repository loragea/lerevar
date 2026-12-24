//! `servers.json`, the list of the servers a host runs beside its first one.
//!
//! It is in the config's `rootPath`, and so are the servers: the one called
//! `friday` is the folder `friday` there, laid out like the first server's. So an
//! entry names no path, and the whole of it can be moved. Its game port is the one
//! in its `tes3mp-server-default.cfg`, as for the first.
//!
//! Later releases read this file too, so what it says keeps its meaning.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use chrono::DateTime;
use serde::Deserialize;

use super::name::check_server_name;
use crate::instance_setup::{instance_tes3mp_dir, read_tes3mp_server_settings, server_home};

/// The only one there is so far.
pub(super) const VERSION: u32 = 1;

#[derive(Debug, Deserialize)]
struct Format {
    version: u32,
}

#[derive(Debug, Deserialize)]
struct ServerList {
    servers: Vec<ServerRecord>,
}

/// One entry of the file.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerRecord {
    /// Its word in the address, and its folder.
    pub name: String,
    pub id: String,
    /// What players' apps call it.
    pub display_name: String,
    pub created_at: Option<String>,
    pub created_by: Option<String>,
    /// Set for one that is not hosted any more. Its folder is still there. A time
    /// as in RFC 3339, or the entry is refused.
    pub removed_at: Option<serde_json::Value>,
    pub removed_by: Option<String>,
    /// What the server's cfg called it, while a co-admin gives it another display name.
    /// It is there after that only if the host was stopped in the middle.
    pub renamed_from: Option<serde_json::Value>,
}

/// The key of [`ServerRecord::renamed_from`].
pub(super) const RENAMED_FROM: &str = "renamedFrom";

/// Where a host with this `rootPath` has its list.
pub fn server_list_path(root_path: &Path) -> PathBuf {
    root_path.join("servers.json")
}

/// The entries of the list at `path`, or `None` where there is no list. Nor is
/// there one in a folder that this user may not even look into: the `rootPath` of
/// a config from a desktop can be such a folder.
pub fn read_server_list(path: &Path) -> Result<Option<Vec<ServerRecord>>, String> {
    Ok(read_contents(path)?.map(|(_, records)| records))
}

/// The text of the list too, for whoever is to write it.
pub(super) fn read_contents(path: &Path) -> Result<Option<(String, Vec<ServerRecord>)>, String> {
    // A link that leads nowhere is a list on a disk that is not there.
    let is_link = || std::fs::symlink_metadata(path).is_ok();
    match std::fs::metadata(path) {
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::PermissionDenied
            ) && !is_link() =>
        {
            return Ok(None)
        }
        _ => {}
    }
    let error = |error: String| format!("Cannot read {}: {error}", path.display());
    let contents = std::fs::read_to_string(path).map_err(|e| error(e.to_string()))?;
    let records = parse_list(&contents).map_err(error)?;
    Ok(Some((contents, records)))
}

fn parse_list(contents: &str) -> Result<Vec<ServerRecord>, String> {
    // By itself, since another version may have other entries.
    let format: Format = serde_json::from_str(contents).map_err(|e| e.to_string())?;
    if format.version != VERSION {
        return Err(format!(
            "it has version {}, and this release knows version {VERSION}",
            format.version
        ));
    }
    let list: ServerList = serde_json::from_str(contents).map_err(|e| e.to_string())?;
    Ok(list.servers)
}

/// An entry of the list and what is to become of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedServer {
    pub name: String,
    pub id: String,
    pub display_name: String,
    pub root: PathBuf,
    pub fate: Fate,
    /// See [`ServerRecord::renamed_from`].
    pub renamed_from: Option<String>,
}

/// What an entry says of its server, before anybody has looked at the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fate {
    /// Unless [`Taken::take`] finds something against it.
    ToHost,
    /// Its address answers as if it had never been.
    Removed,
    /// Its address says that it could not be started, and this is why.
    Refused(String),
    /// An earlier entry has the name, and with it the address. This one counts for
    /// nothing.
    NameTaken,
}

impl ListedServer {
    pub fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    /// The list that it is on, which is beside its folder.
    pub fn listed_in(&self) -> PathBuf {
        server_list_path(self.root.parent().unwrap_or(&self.root))
    }
}

/// What becomes of each of `records`, as far as the list alone says. Of two that
/// want the same name or id the earlier has it.
///
/// Reads nothing from the disk, so that a server whose folder does not answer
/// holds up nobody.
pub fn sort_out(records: Vec<ServerRecord>, root_path: &Path, first_id: &str) -> Vec<ListedServer> {
    let mut names = HashSet::new();
    let mut ids = HashMap::from([(first_id.to_string(), THE_FIRST.to_string())]);
    let sorted = records.into_iter().map(|record| {
        let same_id = ids.get(&record.id).cloned();
        ids.entry(record.id.clone())
            .or_insert(format!("\"{}\"", record.name));
        let fate = if names.insert(record.name.clone()) {
            fate_of(&record, same_id).unwrap_or_else(Fate::Refused)
        } else {
            Fate::NameTaken
        };
        ListedServer {
            root: root_path.join(&record.name),
            name: record.name,
            id: record.id,
            display_name: record.display_name,
            fate,
            renamed_from: record
                .renamed_from
                .and_then(|from| from.as_str().map(str::to_string)),
        }
    });
    sorted.collect()
}

const THE_FIRST: &str = "the first server";

fn fate_of(record: &ServerRecord, same_id: Option<String>) -> Result<Fate, String> {
    // Also of a removed one, since its folder is what a co-admin may delete.
    check_server_name(&record.name)?;
    if let Some(removed_at) = &record.removed_at {
        let time = removed_at.as_str().map(DateTime::parse_from_rfc3339);
        if !matches!(time, Some(Ok(_))) {
            return Err(format!(
                "Its \"removedAt\" is {removed_at}, and that is not a time. Write it like \
                 \"2026-05-31T18:00:00Z\", or take it out if the server is to run."
            ));
        }
        return Ok(Fate::Removed);
    }
    if record.id.trim().is_empty() {
        return Err("Its entry has an empty id.".to_string());
    }
    if let Some(other) = same_id {
        return Err(format!("It has the same id as {other}."));
    }
    Ok(Fate::ToHost)
}

/// The game ports and folders that servers of this host have for themselves.
pub struct Taken {
    claims: Vec<Claim>,
}

/// What a server has for itself.
pub struct Claim {
    /// The first server has none.
    name: Option<String>,
    port: Option<u16>,
    folders: Vec<PathBuf>,
}

impl Claim {
    /// Looks at the folder of `server`, which can take as long as its disk does.
    pub fn of(server: &ListedServer) -> Result<Self, String> {
        let root = &server.root;
        if !root.is_dir() {
            return Err(format!("There is no folder {}.", root.display()));
        }
        Ok(Self {
            name: Some(server.name.clone()),
            port: Some(read_tes3mp_server_settings(&instance_tes3mp_dir(root))?.port),
            folders: own_folders(root, &server.data_dir()),
        })
    }

    fn whose(&self) -> String {
        match &self.name {
            Some(name) => format!("\"{name}\""),
            None => THE_FIRST.to_string(),
        }
    }
}

impl Taken {
    /// By the first server. Its port is the one that its next start reads,
    /// whatever an older manifest says.
    pub fn by_the_first(root: &Path, data_dir: &Path) -> Self {
        let settings = read_tes3mp_server_settings(&instance_tes3mp_dir(root));
        let the_first = Claim {
            name: None,
            port: settings.ok().map(|settings| settings.port),
            folders: own_folders(root, data_dir),
        };
        Self {
            claims: vec![the_first],
        }
    }

    /// Looks at the folder of `server` and gives it its game port, if both are no
    /// other server's. Of two that want the same the one that asks first has it.
    pub fn take(&mut self, server: &ListedServer) -> Result<u16, String> {
        self.add(Claim::of(server)?)
    }

    /// Gives a server what it claims, and its game port, if nobody else has any of
    /// it. An earlier claim of the same server is forgotten.
    pub fn add(&mut self, claim: Claim) -> Result<u16, String> {
        let others = || self.claims.iter().filter(|other| other.name != claim.name);
        // A link would have two servers write the same world or the same mods.
        if let Some(other) = others().find(|other| overlap(&claim.folders, &other.folders)) {
            return Err(format!(
                "It shares a folder with {}. Everything in its folder has to be its own, and so \
                 has the `home` in its tes3mp-server-default.cfg.",
                other.whose()
            ));
        }
        let port = claim.port.ok_or("Its game port is not known.")?;
        if let Some(other) = others().find(|other| other.port == Some(port)) {
            return Err(format!(
                "It has the same game port as {}, UDP {port}. Give it one of its own in its \
                 tes3mp-server-default.cfg.",
                other.whose()
            ));
        }
        self.claims.retain(|other| other.name != claim.name);
        self.claims.push(claim);
        Ok(port)
    }

    /// What the server `name` had is free for others.
    pub fn release(&mut self, name: &str) {
        self.claims
            .retain(|claim| claim.name.as_deref() != Some(name));
    }
}

/// Whether anything in one of `ours` is also in one of `theirs`.
pub(super) fn overlap(ours: &[PathBuf], theirs: &[PathBuf]) -> bool {
    let mut pairs = ours.iter().flat_map(|a| theirs.iter().map(move |b| (a, b)));
    pairs.any(|(a, b)| a.starts_with(b) || b.starts_with(a))
}

/// The folders a server writes to, whatever links lead there.
pub(super) fn own_folders(root: &Path, data_dir: &Path) -> Vec<PathBuf> {
    let real = |path: &Path| path.canonicalize().ok();
    let root = real(root).unwrap_or_else(|| root.to_path_buf());
    let tes3mp = instance_tes3mp_dir(&root);
    // The world and the scripts, either of which may be on another disk.
    let home = server_home(&tes3mp).into_iter();
    let home = home.flat_map(|home| [home.join("data"), home.join("scripts"), home]);
    let home: Vec<_> = home.collect();
    [tes3mp, root.join("profile"), data_dir.to_path_buf()]
        .into_iter()
        .chain(home)
        .map(|folder| real(&folder).unwrap_or(folder))
        .collect()
}

/// Reads the config's `gamePorts`, the UDP ports the owner has opened for more
/// servers: `25566-25570`, or a single one.
pub fn parse_game_ports(text: &str) -> Result<RangeInclusive<u16>, String> {
    let port = |text: &str| text.trim().parse::<u16>().ok().filter(|port| *port > 0);
    let (from, to) = text.split_once('-').unwrap_or((text, text));
    match (port(from), port(to)) {
        (Some(from), Some(to)) if from <= to => Ok(from..=to),
        _ => Err(format!(
            "\"gamePorts\": {text:?} in the config is not a range of ports. Write it like \
             \"25566-25570\"."
        )),
    }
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

    impl Folder {
        fn new() -> Self {
            let name = format!("lerevar-server-list-{}", uuid::Uuid::new_v4());
            let folder = Self(std::env::temp_dir().join(name));
            folder.server("first", 25565);
            folder
        }

        fn server(&self, name: &str, port: u16) {
            let root = self.0.join(name);
            std::fs::create_dir_all(root.join("data")).unwrap();
            std::fs::create_dir_all(root.join("tes3mp")).unwrap();
            let cfg = format!("[General]\nport = {port}\n");
            std::fs::write(root.join("tes3mp/tes3mp-server-default.cfg"), cfg).unwrap();
        }

        fn read(&self, contents: &str) -> Result<Option<Vec<ServerRecord>>, String> {
            let path = server_list_path(&self.0);
            std::fs::write(&path, contents).unwrap();
            read_server_list(&path)
        }

        /// What becomes of entries `(name, id)`.
        fn fates(&self, entries: &[(&str, &str)]) -> Vec<Result<u16, Fate>> {
            let entries = entries.iter().map(|(name, id)| entry(name, id)).collect();
            self.look(entries)
        }

        /// The game port of each that can be hosted, and what becomes of the rest.
        fn look(&self, records: Vec<ServerRecord>) -> Vec<Result<u16, Fate>> {
            let root = self.0.join("first");
            let mut taken = Taken::by_the_first(&root, &root.join("data"));
            let sorted = sort_out(records, &self.0, "first-id").into_iter();
            let look = |server: ListedServer| match server.fate {
                Fate::ToHost => taken.take(&server).map_err(Fate::Refused),
                fate => Err(fate),
            };
            sorted.map(look).collect()
        }
    }

    fn entry(name: &str, id: &str) -> ServerRecord {
        let entry = serde_json::json!({"name": name, "id": id, "displayName": name});
        serde_json::from_value(entry).unwrap()
    }

    fn refused(fate: &Result<u16, Fate>, why: &str) -> bool {
        matches!(fate, Err(Fate::Refused(reason)) if reason.contains(why))
    }

    #[test]
    fn a_list_of_another_kind_is_not_guessed_at() {
        let folder = Folder::new();
        let missing = read_server_list(&folder.0.join("none/servers.json"));
        assert!(missing.unwrap().is_none());

        let entry = r#"{"name": "friday", "id": "1", "displayName": "Friday", "newer": 1}"#;
        let read = folder.read(&format!(r#"{{"version": 1, "servers": [{entry}]}}"#));
        assert_eq!(read.unwrap().unwrap()[0].display_name, "Friday");

        for unreadable in [
            "",
            "{}",
            r#"{"version": 1}"#,
            r#"{"servers": []}"#,
            r#"{"version": 1, "servers": [{"name": "friday"}]}"#,
        ] {
            assert!(folder.read(unreadable).is_err(), "{unreadable}");
        }
        let newer = folder.read(r#"{"version": 2, "servers": {}}"#).unwrap_err();
        assert!(newer.contains("version 2"), "{newer}");
    }

    #[test]
    fn of_two_servers_that_want_the_same_the_later_is_not_hosted() {
        let folder = Folder::new();
        for (name, port) in [("friday", 1), ("sunday", 2), ("late", 1), ("low", 25565)] {
            folder.server(name, port);
        }
        let fates = folder.fates(&[
            ("friday", "1"),
            ("friday", "2"),
            ("sunday", "1"),
            ("late", "4"),
            ("low", "5"),
            ("sunday", "6"),
        ]);
        assert_eq!(fates[0], Ok(1));
        assert_eq!(fates[1], Err(Fate::NameTaken));
        assert!(refused(&fates[2], "same id as \"friday\""), "{fates:?}");
        assert!(refused(&fates[3], "same game port as \"friday\""));
        assert!(refused(&fates[4], "same game port as the first server"));
        assert_eq!(fates[5], Err(Fate::NameTaken));
        assert!(refused(
            &folder.fates(&[("sunday", "first-id")])[0],
            "same id as the first server"
        ));
    }

    /// Its port is free for another, since it is not hosted.
    #[test]
    fn a_removed_server_keeps_its_name_and_not_its_port() {
        let folder = Folder::new();
        folder.server("friday", 1);
        folder.server("sunday", 1);
        let mut removed = entry("friday", "1");
        removed.removed_at = Some("2026-01-01T00:00:00Z".into());
        let fates = folder.look(vec![removed, entry("sunday", "2"), entry("friday", "3")]);
        assert_eq!(fates[0], Err(Fate::Removed));
        assert_eq!(fates[1], Ok(1));
        assert_eq!(fates[2], Err(Fate::NameTaken));
    }

    /// Days are counted from it, and whoever wrote something else there may have
    /// meant the server to go or to stay.
    #[test]
    fn a_server_is_removed_at_a_time_or_refused() {
        let folder = Folder::new();
        folder.server("friday", 1);
        let look = |removed_at: serde_json::Value| {
            let mut friday = entry("friday", "1");
            friday.removed_at = serde_json::from_value(removed_at).unwrap();
            folder.look(vec![friday]).remove(0)
        };
        assert_eq!(look(serde_json::Value::Null), Ok(1));
        for time in ["2026-05-31T18:00:00Z", "2026-05-31T18:00:00.5+02:00"] {
            assert_eq!(look(time.into()), Err(Fate::Removed), "{time}");
        }
        for other in ["", "yesterday", "2026-05-31", "2026-05-31T18:00:00"] {
            assert!(refused(&look(other.into()), "removedAt"), "{other}");
        }
        assert!(refused(&look(true.into()), "removedAt"));
        assert!(refused(&look(1780250400.into()), "removedAt"));
    }

    /// As with the `rootPath` of a desktop's config, below a home that the
    /// daemon's user may not enter.
    #[cfg(unix)]
    #[test]
    fn a_list_that_cannot_be_looked_up_is_none_and_one_that_cannot_be_read_an_error() {
        use std::os::unix::fs::PermissionsExt as _;

        let folder = Folder::new();
        let allow = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let home = folder.0.join("home");
        std::fs::create_dir(&home).unwrap();
        let list = server_list_path(&home);
        std::fs::write(&list, r#"{"version": 1, "servers": []}"#).unwrap();
        allow(&list, 0o000);
        let unreadable = read_server_list(&list);
        allow(&home, 0o000);
        let closed = read_server_list(&list);
        allow(&home, 0o700);
        assert!(unreadable.is_err());
        assert!(closed.unwrap().is_none());
    }

    #[test]
    fn an_entry_that_cannot_be_a_server_is_refused() {
        let folder = Folder::new();
        folder.server("friday", 1);
        folder.server("Friday", 2);
        folder.server("admin", 3);
        std::fs::create_dir_all(folder.0.join("bare")).unwrap();
        let fates = folder.fates(&[
            ("Friday", "1"),
            ("admin", "2"),
            ("../friday", "3"),
            ("missing", "4"),
            ("bare", "5"),
            ("friday", " "),
        ]);
        for (fate, why) in fates.iter().zip([
            "a-z",
            "answers there itself",
            "a-z",
            "There is no folder",
            "tes3mp-server-default.cfg",
            "empty id",
        ]) {
            assert!(refused(fate, why), "{why}: {fate:?}");
        }
    }

    /// Two servers that write one world would destroy it.
    #[cfg(unix)]
    #[test]
    fn no_server_shares_a_folder_with_another() {
        use std::os::unix::fs::symlink;

        let folder = Folder::new();
        symlink(folder.0.join("first"), folder.0.join("whole")).unwrap();
        folder.server("mods", 2);
        std::fs::remove_dir(folder.0.join("mods/data")).unwrap();
        symlink(folder.0.join("first/data"), folder.0.join("mods/data")).unwrap();
        folder.server("friday", 3);
        symlink(folder.0.join("friday"), folder.0.join("again")).unwrap();

        // A copy whose cfg names the folder of the first server's world.
        folder.server("world", 4);
        let home = folder.0.join("first/tes3mp/server");
        std::fs::create_dir_all(&home).unwrap();
        let cfg = format!(
            "[General]\nport = 4\n[Plugins]\nhome = {}\n",
            home.display()
        );
        std::fs::write(folder.0.join("world/tes3mp/tes3mp-server-default.cfg"), cfg).unwrap();

        // Copies of a first server with links to another disk.
        let with_home = |server: &str, port: u16| {
            folder.server(server, port);
            let tes3mp = folder.0.join(server).join("tes3mp");
            std::fs::create_dir_all(tes3mp.join("server")).unwrap();
            let cfg = format!("[General]\nport = {port}\n[Plugins]\nhome = ./server\n");
            std::fs::write(tes3mp.join("tes3mp-server-default.cfg"), cfg).unwrap();
        };
        let link = |server: &str, own: &str, to: &str| {
            let disk = folder.0.join("disk").join(to);
            std::fs::create_dir_all(&disk).unwrap();
            symlink(disk, folder.0.join(server).join(own)).unwrap();
        };
        with_home("first", 25565);
        for (server, own) in [
            ("saves", "tes3mp/server/data"),
            ("scripts", "tes3mp/server/scripts"),
            ("profile", "profile"),
        ] {
            with_home(server, 5);
            link("first", own, server);
            link(server, own, server);
        }
        with_home("friday", 3);
        link("friday", "tes3mp/server/data", "friday");

        let entries = [
            ("first", "1"),
            ("whole", "2"),
            ("mods", "3"),
            ("world", "4"),
            ("saves", "5"),
            ("scripts", "6"),
            ("profile", "7"),
        ];
        for (fate, (name, _)) in folder.fates(&entries).iter().zip(entries) {
            assert!(refused(fate, "with the first server"), "{name}: {fate:?}");
        }
        let fates = folder.fates(&[("friday", "1"), ("again", "2")]);
        assert_eq!(fates[0], Ok(3));
        assert!(refused(&fates[1], "with \"friday\""), "{fates:?}");
    }

    /// Its folder would be deleted if that is what the co-admins ask for.
    #[test]
    fn a_removed_server_with_no_name_for_a_server_is_refused_too() {
        let folder = Folder::new();
        for name in ["../friday", "..", "", ".making", "/etc", "admin"] {
            let mut removed = entry(name, "1");
            removed.removed_at = Some("2026-01-01T00:00:00Z".into());
            let fate = folder.look(vec![removed]).remove(0);
            assert!(matches!(fate, Err(Fate::Refused(_))), "{name}: {fate:?}");
        }
    }

    #[test]
    fn a_range_of_ports_is_two_numbers_in_order() {
        assert_eq!(parse_game_ports("25566-25570"), Ok(25566..=25570));
        assert_eq!(parse_game_ports("25566 - 25570"), Ok(25566..=25570));
        assert_eq!(parse_game_ports("25566"), Ok(25566..=25566));
        for wrong in [
            "",
            "-",
            "25570-25566",
            "0-5",
            "1-65536",
            "1-2-3",
            "a",
            "1,2",
        ] {
            assert!(parse_game_ports(wrong).is_err(), "{wrong}");
        }
    }
}
