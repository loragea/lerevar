use std::path::{Path, PathBuf};

use super::search::find;
use crate::data::NewInstanceConfig;
use crate::instance_data::{left_beside, replace_file};
use log::info;

const SERVER_DEFAULTS_CFG: &str = "tes3mp-server-default.cfg";
const CLIENT_DEFAULTS_CFG: &str = "tes3mp-client-default.cfg";
pub const INSTANCE_TES3MP_DIR: &str = "tes3mp";

pub fn instance_tes3mp_dir(instance_root: &Path) -> PathBuf {
    instance_root.join(INSTANCE_TES3MP_DIR)
}

pub fn create_instance_data_dir(instance_data_dir: &Path) -> Result<(), String> {
    if instance_data_dir.exists() {
        info!("Instance data directory already exists, skipping creation!");
        return Ok(());
    }
    std::fs::create_dir_all(instance_data_dir).map_err(|e| {
        format!(
            "Failed to create data directory at {}: {e}",
            instance_data_dir.display()
        )
    })?;
    info!(
        "Created instance data directory at {}",
        instance_data_dir.display()
    );
    Ok(())
}

pub fn apply_server_defaults(
    tes3mp_dir: &Path,
    settings: &NewInstanceConfig,
) -> Result<(), String> {
    info!("Applying server defaults in {}", tes3mp_dir.display());
    ServerCfg {
        // TES3MP leaves out the blanks around a value, so they are not written.
        hostname: Some(settings.server_host_name.trim()),
        max_players: Some(settings.max_players),
        port: Some(settings.server_port),
        password: Some(settings.password.trim()),
        listed: Some(settings.master_server_enabled),
    }
    .write(tes3mp_dir)?;

    write_tes3mp_client_connection(
        tes3mp_dir,
        "127.0.0.1",
        settings.server_port,
        &settings.password,
    )?;

    Ok(())
}

pub(crate) fn find_server_defaults_cfg(tes3mp_dir: &Path) -> Result<PathBuf, String> {
    find(tes3mp_dir, SERVER_DEFAULTS_CFG, 4, Path::is_file).ok_or_else(|| {
        format!(
            "Could not find {SERVER_DEFAULTS_CFG} under {}",
            tes3mp_dir.display()
        )
    })
}

/// What a host that was killed while it wrote the cfg in `tes3mp_dir` has left beside it.
/// It may have a password in it.
pub(crate) fn left_beside_server_cfg(tes3mp_dir: &Path) -> Vec<PathBuf> {
    find_server_defaults_cfg(tes3mp_dir).map_or(Vec::new(), |cfg| left_beside(&cfg))
}

/// Deletes that. Only for a server that is not hosted yet, whose cfg nobody writes.
pub fn clear_beside_server_cfg(tes3mp_dir: &Path) {
    for path in left_beside_server_cfg(tes3mp_dir) {
        match std::fs::remove_file(&path) {
            Ok(()) => info!("Deleted {}, left behind", path.display()),
            Err(error) => log::error!("Cannot delete {}: {error}", path.display()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CfgSection {
    None,
    General,
    Plugins,
    MasterServer,
}

impl CfgSection {
    fn header(self) -> &'static str {
        match self {
            Self::None => "",
            Self::General => "[General]",
            Self::Plugins => "[Plugins]",
            Self::MasterServer => "[MasterServer]",
        }
    }
}

fn parse_cfg_section(line: &str) -> Option<CfgSection> {
    match line.trim() {
        "[General]" => Some(CfgSection::General),
        "[Plugins]" => Some(CfgSection::Plugins),
        "[MasterServer]" => Some(CfgSection::MasterServer),
        // One that nothing here knows ends the one before it all the same.
        other if other.starts_with('[') && other.ends_with(']') => Some(CfgSection::None),
        _ => None,
    }
}

fn setting_key(line: &str) -> Option<&str> {
    let line = line.split('#').next()?.trim();
    if line.starts_with('[') {
        return None;
    }
    let (key, _) = line.split_once('=')?;
    let key = key.trim();
    if key.is_empty() {
        None
    } else {
        Some(key)
    }
}

/// What TES3MP takes as the value: all of the line after the `=`. To its
/// settings parser a `#` starts a comment only at the start of a line, so one in
/// a password is part of the password.
fn setting_value(line: &str) -> &str {
    line.split_once('=').map_or("", |(_, value)| value.trim())
}

/// A number followed by a comment still reads as the number, in TES3MP too.
fn without_comment(value: &str) -> &str {
    value.split('#').next().unwrap_or("").trim()
}

/// What makes one server's cfg another's than the next one's. What is `None` stays
/// as the cfg has it.
#[derive(Clone, Copy, Default)]
pub(crate) struct ServerCfg<'a> {
    pub hostname: Option<&'a str>,
    pub max_players: Option<u32>,
    pub port: Option<u16>,
    pub password: Option<&'a str>,
    /// Whether TES3MP's public list has it.
    pub listed: Option<bool>,
}

impl ServerCfg<'_> {
    /// `contents` with these settings and otherwise as it was. A key that is missing
    /// is added, and one that is there twice stays once: TES3MP starts with neither.
    fn written_into(&self, contents: &str) -> String {
        let (general, master_server) = (CfgSection::General, CfgSection::MasterServer);
        let number = |number: u32| number.to_string();
        let wanted = [
            (general, "hostname", self.hostname.map(str::to_string)),
            (general, "port", self.port.map(u32::from).map(number)),
            (general, "password", self.password.map(str::to_string)),
            (
                master_server,
                "enabled",
                self.listed.map(|listed| listed.to_string()),
            ),
            (general, "maximumPlayers", self.max_players.map(number)),
        ];
        let wanted = wanted
            .into_iter()
            .filter_map(|(section, name, value)| Some((section, name, value?)));
        let wanted: Vec<_> = wanted.collect();

        // Of a file from Windows each line ends in one more character.
        let line_end = if contents.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let mut lines: Vec<String> = Vec::new();
        let mut written: Vec<(CfgSection, &str)> = Vec::new();
        let mut section = CfgSection::None;
        for line in contents.lines() {
            if let Some(next) = parse_cfg_section(line) {
                section = next;
            }
            let key = match setting_key(line) {
                Some("players") if section == general && self.max_players.is_some() => {
                    Some("maximumPlayers")
                }
                key => key,
            };
            let setting = wanted
                .iter()
                .find(|(of, name, _)| *of == section && Some(*name) == key);
            match setting {
                None => lines.push(line.to_string()),
                Some((_, name, _)) if written.contains(&(section, *name)) => {}
                Some((_, name, value)) => {
                    lines.push(format!("{name} = {value}{}", comment_of(name, line)));
                    written.push((section, *name));
                }
            }
        }
        for (section, name, value) in &wanted {
            if written.contains(&(*section, *name)) {
                continue;
            }
            let line = format!("{name} = {value}");
            let header = lines
                .iter()
                .position(|line| parse_cfg_section(line) == Some(*section));
            match header {
                Some(header) => lines.insert(header + 1, line),
                None => lines.extend([section.header().to_string(), line]),
            }
        }
        lines.join(line_end) + line_end
    }

    /// Writes these settings into the cfg in `tes3mp_dir`, if they are read from it
    /// again as they were given. It has all of them or none, also when the host is
    /// stopped meanwhile.
    pub fn write(&self, tes3mp_dir: &Path) -> Result<(), String> {
        let path = find_server_defaults_cfg(tes3mp_dir)?;
        let shown = path.display();
        let contents = std::fs::read_to_string(&path)
            .map_err(|error| format!("Cannot read {shown}: {error}"))?;
        let contents = self.written_into(&contents);
        if !self.is_read_from(&contents) {
            return Err(format!("{shown} does not take the settings of the server"));
        }
        replace_file(&path, contents.as_bytes())
            .map_err(|error| format!("Cannot write {shown}: {error}"))
    }

    fn is_read_from(&self, contents: &str) -> bool {
        let Ok(settings) = parse_server_general_settings(contents) else {
            return false;
        };
        self.port.is_none_or(|port| settings.port == port)
            && self.password.is_none_or(|own| settings.password == own)
            && self.hostname.is_none_or(|own| settings.hostname == own)
            && (self.max_players.is_none() || settings.max_players == self.max_players)
            && self.listed.is_none_or(|own| settings.listed == own)
    }
}

/// Whether the server in `tes3mp_dir` reports to TES3MP's public list.
#[cfg(target_os = "linux")]
pub(crate) fn is_listed_publicly(tes3mp_dir: &Path) -> bool {
    let cfg = find_server_defaults_cfg(tes3mp_dir).ok();
    let contents = cfg.and_then(|cfg| std::fs::read_to_string(cfg).ok());
    listed_in(&contents.unwrap_or_default())
}

/// To TES3MP every other word than this one means no, also this one with a comment behind it.
fn listed_in(contents: &str) -> bool {
    let listed = cfg_value(contents, CfgSection::MasterServer, "enabled");
    listed.is_some_and(|listed| listed.eq_ignore_ascii_case("true"))
}

/// What stands behind the number in `line`, which stays. To TES3MP a `#` behind any
/// other value is part of it.
fn comment_of<'a>(name: &str, line: &'a str) -> &'a str {
    let is_number = matches!(name, "port" | "maximumPlayers");
    let Some(at) = line.find('#').filter(|_| is_number) else {
        return "";
    };
    &line[line[..at].trim_end().len()..]
}

/// The value of `key` in `section`, if the cfg has one.
fn cfg_value<'a>(contents: &'a str, section: CfgSection, key: &str) -> Option<&'a str> {
    let mut at = CfgSection::None;
    let mut value = None;
    for line in contents.lines() {
        if let Some(next) = parse_cfg_section(line) {
            at = next;
        } else if at == section && setting_key(line) == Some(key) {
            value = Some(setting_value(line));
        }
    }
    value
}

#[derive(Clone, PartialEq, Eq)]
pub struct Tes3mpServerSettings {
    pub hostname: String,
    /// The address the server listens on, empty when the cfg names none.
    pub local_address: String,
    pub port: u16,
    pub password: String,
    /// `None` when the cfg has no number there.
    pub max_players: Option<u32>,
    /// Whether it reports to TES3MP's public list.
    pub listed: bool,
}

/// Without the password, since this may end up in a log.
impl std::fmt::Debug for Tes3mpServerSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tes3mpServerSettings")
            .field("hostname", &self.hostname)
            .field("local_address", &self.local_address)
            .field("port", &self.port)
            .field("max_players", &self.max_players)
            .field("listed", &self.listed)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tes3mpClientSettings {
    pub destination_address: String,
    pub port: u16,
    pub password: String,
}

pub fn read_tes3mp_server_settings(tes3mp_dir: &Path) -> Result<Tes3mpServerSettings, String> {
    let cfg_path = find_server_defaults_cfg(tes3mp_dir)?;
    let contents = std::fs::read_to_string(&cfg_path)
        .map_err(|e| format!("Failed to read {}: {e}", cfg_path.display()))?;
    parse_server_general_settings(&contents)
}

/// The folder that a server keeps its world and its scripts in, `home` under
/// `[Plugins]` in its cfg, if the cfg says.
pub(crate) fn server_home(tes3mp_dir: &Path) -> Option<PathBuf> {
    // The server runs in the folder of its program, where its cfg is too.
    let cfg_path = find_server_defaults_cfg(tes3mp_dir).ok()?;
    Some(cfg_path.parent()?.join(written_server_home(tes3mp_dir)?))
}

/// The same as the cfg has it, which may be from the folder of the cfg on.
pub(crate) fn written_server_home(tes3mp_dir: &Path) -> Option<PathBuf> {
    let cfg_path = find_server_defaults_cfg(tes3mp_dir).ok()?;
    let contents = std::fs::read_to_string(&cfg_path).ok()?;
    cfg_value(&contents, CfgSection::Plugins, "home").map(PathBuf::from)
}

/// Where the server in `tes3mp_dir` may keep its world and its scripts: what its cfg
/// says, and then what the scripts of a release expect.
pub(crate) fn server_homes(tes3mp_dir: &Path) -> Vec<PathBuf> {
    let cfg = find_server_defaults_cfg(tes3mp_dir).ok();
    let beside = cfg.as_deref().and_then(Path::parent).unwrap_or(tes3mp_dir);
    let usual = beside.join("server");
    let mut homes: Vec<_> = server_home(tes3mp_dir).into_iter().chain([usual]).collect();
    homes.dedup();
    homes
}

fn parse_server_general_settings(contents: &str) -> Result<Tes3mpServerSettings, String> {
    let mut section = CfgSection::None;
    let mut hostname = String::new();
    let mut local_address = String::new();
    let mut port: Option<u16> = None;
    let mut password = String::new();
    let mut max_players = None;

    for line in contents.lines() {
        if let Some(next) = parse_cfg_section(line) {
            section = next;
            continue;
        }
        let Some(key) = setting_key(line) else {
            continue;
        };
        if section != CfgSection::General {
            continue;
        }
        let value = setting_value(line);

        match key {
            "hostname" => hostname = value.to_string(),
            "localAddress" => local_address = without_comment(value).to_string(),
            "port" => {
                port = Some(
                    without_comment(value)
                        .parse()
                        .map_err(|_| format!("Invalid TES3MP server port: {value}"))?,
                );
            }
            "password" => password = value.to_string(),
            "maximumPlayers" => max_players = without_comment(value).parse().ok(),
            _ => {}
        }
    }

    Ok(Tes3mpServerSettings {
        hostname,
        local_address,
        port: port.ok_or_else(|| {
            "Could not find General/port in tes3mp-server-default.cfg".to_string()
        })?,
        password,
        max_players,
        listed: listed_in(contents),
    })
}

pub fn read_tes3mp_client_settings(tes3mp_dir: &Path) -> Result<Tes3mpClientSettings, String> {
    let cfg_path = find_client_defaults_cfg(tes3mp_dir)?;
    let contents = std::fs::read_to_string(&cfg_path)
        .map_err(|e| format!("Failed to read {}: {e}", cfg_path.display()))?;
    parse_client_general_settings(&contents)
}

fn parse_client_general_settings(contents: &str) -> Result<Tes3mpClientSettings, String> {
    let mut section = CfgSection::None;
    let mut destination_address = String::new();
    let mut port: Option<u16> = None;
    let mut password = String::new();

    for line in contents.lines() {
        if let Some(next) = parse_cfg_section(line) {
            section = next;
            continue;
        }
        let Some(key) = setting_key(line) else {
            continue;
        };
        if section != CfgSection::General {
            continue;
        }
        let value = setting_value(line);

        match key {
            "destinationAddress" => destination_address = value.to_string(),
            "port" => {
                port = Some(
                    without_comment(value)
                        .parse()
                        .map_err(|_| format!("Invalid TES3MP client port: {value}"))?,
                );
            }
            "password" => password = value.to_string(),
            _ => {}
        }
    }

    Ok(Tes3mpClientSettings {
        destination_address,
        port: port.ok_or_else(|| {
            "Could not find General/port in tes3mp-client-default.cfg".to_string()
        })?,
        password,
    })
}

pub fn update_server_connection_settings(
    tes3mp_dir: &Path,
    hostname: &str,
    port: u16,
    password: &str,
) -> Result<(), String> {
    let cfg_path = find_server_defaults_cfg(tes3mp_dir)?;
    let contents = std::fs::read_to_string(&cfg_path)
        .map_err(|e| format!("Failed to read {}: {e}", cfg_path.display()))?;
    let updated = patch_server_connection_settings(&contents, hostname, port, password);
    std::fs::write(&cfg_path, updated)
        .map_err(|e| format!("Failed to write {}: {e}", cfg_path.display()))?;
    Ok(())
}

fn patch_server_connection_settings(
    contents: &str,
    hostname: &str,
    port: u16,
    password: &str,
) -> String {
    let mut section = CfgSection::None;
    let mut lines: Vec<String> = Vec::new();

    for line in contents.lines() {
        if let Some(next) = parse_cfg_section(line) {
            section = next;
            lines.push(line.to_string());
            continue;
        }

        let Some(key) = setting_key(line) else {
            lines.push(line.to_string());
            continue;
        };

        let patched = if section == CfgSection::General {
            match key {
                "hostname" => Some(format!("hostname = {hostname}")),
                "port" => Some(format!("port = {port}")),
                "password" => Some(format!("password = {password}")),
                _ => None,
            }
        } else {
            None
        };

        lines.push(patched.unwrap_or_else(|| line.to_string()));
    }

    lines.join("\n")
}

pub fn write_tes3mp_client_connection(
    tes3mp_dir: &Path,
    destination_address: &str,
    port: u16,
    password: &str,
) -> Result<PathBuf, String> {
    let cfg_path = find_client_defaults_cfg(tes3mp_dir)?;
    let contents = std::fs::read_to_string(&cfg_path)
        .map_err(|e| format!("Failed to read {}: {e}", cfg_path.display()))?;

    let updated = patch_client_connection_cfg(&contents, destination_address, port, password);
    std::fs::write(&cfg_path, updated)
        .map_err(|e| format!("Failed to write {}: {e}", cfg_path.display()))?;
    Ok(cfg_path)
}

pub(crate) fn find_client_defaults_cfg(tes3mp_dir: &Path) -> Result<PathBuf, String> {
    find(tes3mp_dir, CLIENT_DEFAULTS_CFG, 4, Path::is_file).ok_or_else(|| {
        format!(
            "Could not find {CLIENT_DEFAULTS_CFG} under {}",
            tes3mp_dir.display()
        )
    })
}

fn patch_client_connection_cfg(
    contents: &str,
    destination_address: &str,
    port: u16,
    password: &str,
) -> String {
    let mut section = CfgSection::None;
    let mut lines: Vec<String> = Vec::new();

    for line in contents.lines() {
        if let Some(next) = parse_cfg_section(line) {
            section = next;
            lines.push(line.to_string());
            continue;
        }

        let Some(key) = setting_key(line) else {
            lines.push(line.to_string());
            continue;
        };

        let patched = if section == CfgSection::General {
            match key {
                "destinationAddress" => Some(format!("destinationAddress = {destination_address}")),
                "port" => Some(format!("port = {port}")),
                "password" => Some(format!("password = {password}")),
                _ => None,
            }
        } else {
            None
        };

        lines.push(patched.unwrap_or_else(|| line.to_string()));
    }

    lines.join("\n")
}

/// Align `tes3mp-client-default.cfg` with this instance's local server settings.
pub fn write_owned_client_connection(tes3mp_dir: &Path) -> Result<(), String> {
    let server = read_tes3mp_server_settings(tes3mp_dir)?;
    write_tes3mp_client_connection(tes3mp_dir, "127.0.0.1", server.port, &server.password)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TES3MP compares what a player sends with the whole value. Cut short here,
    /// the sync port would want another password than the game, or none at all.
    #[test]
    fn a_hash_belongs_to_the_password_and_not_to_a_comment() {
        for password in ["#abc", "abc#1", "abc # 1"] {
            let cfg =
                format!("[General]\n# password = old\nport = 25565 # UDP\npassword = {password}\n");
            let server = parse_server_general_settings(&cfg).unwrap();
            assert_eq!((server.password.as_str(), server.port), (password, 25565));
            let client = parse_client_general_settings(&cfg).unwrap();
            assert_eq!((client.password.as_str(), client.port), (password, 25565));
        }
    }

    fn cfg_of(settings: &NewInstanceConfig) -> ServerCfg<'_> {
        ServerCfg {
            hostname: Some(&settings.server_host_name),
            max_players: Some(settings.max_players),
            port: Some(settings.server_port),
            password: Some(&settings.password),
            listed: Some(settings.master_server_enabled),
        }
    }

    #[test]
    fn what_a_cfg_does_not_have_is_added_and_what_it_has_twice_stays_once() {
        let settings = ServerCfg {
            hostname: Some("Friday"),
            max_players: None,
            port: Some(25566),
            password: Some("#1"),
            listed: Some(false),
        };
        let odd = "[General]\nport = 1\nplayers = 5\nport = 2\n[Other]\nport = 3\npassword = a\n";
        assert_eq!(
            settings.written_into(odd),
            "[General]\npassword = #1\nhostname = Friday\nport = 25566\nplayers = 5\n[Other]\n\
             port = 3\npassword = a\n[MasterServer]\nenabled = false\n"
        );
        let four = ServerCfg {
            max_players: Some(4),
            ..settings
        };
        assert!(four.written_into(odd).contains("\nmaximumPlayers = 4\n"));
        assert!(!four.written_into(odd).contains("\nplayers"));
        let bare = four.written_into("");
        let read = parse_server_general_settings(&bare).unwrap();
        assert_eq!((read.port, read.password.as_str()), (25566, "#1"));
        assert_eq!(
            cfg_value(&bare, CfgSection::MasterServer, "enabled"),
            Some("false")
        );
    }

    /// What an owner has written stays, to the ends of the lines.
    #[test]
    fn only_what_is_given_is_changed() {
        let cfg = "# mine\r\n[General]\r\nhostname = A # b\r\n\r\nport = 1 # UDP\r\n\
                   maximumPlayers = 4  # for now\r\npassword = #1\r\n[Plugins]\r\n\
                   password = x\r\n[MasterServer]\r\nenabled = true\r\n";
        assert_eq!(ServerCfg::default().written_into(cfg), cfg);
        let given = ServerCfg {
            max_players: Some(9),
            password: Some("#2"),
            ..ServerCfg::default()
        };
        let expected = cfg.replace("= 4 ", "= 9 ").replace("#1", "#2");
        assert_eq!(given.written_into(cfg), expected);
        let named = ServerCfg {
            hostname: Some("B"),
            ..ServerCfg::default()
        };
        assert_eq!(named.written_into(cfg), cfg.replace("A # b", "B"));
    }

    /// A game that starts meanwhile, or a host that is stopped, finds the old one or the
    /// new one and never the half of it.
    #[test]
    fn a_cfg_is_replaced_and_not_overwritten() {
        let name = format!("lerevar-server-cfg-{}", uuid::Uuid::new_v4());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, old) = (dir.join("tes3mp-server-default.cfg"), dir.join("old"));
        let before = "[General]\nport = 1\npassword = a\n";
        std::fs::write(&path, before).unwrap();
        std::fs::hard_link(&path, &old).unwrap();
        let changed = ServerCfg {
            password: Some("b"),
            ..ServerCfg::default()
        };
        let written = changed.write(&dir);
        let read = |path: &Path| std::fs::read_to_string(path).unwrap();
        let (now, linked) = (read(&path), read(&old));
        let files = std::fs::read_dir(&dir).unwrap().count();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(written, Ok(()));
        assert_eq!(now, before.replace("= a", "= b"));
        assert_eq!((linked.as_str(), files), (before, 2));
    }

    #[test]
    fn settings_shown_in_a_log_have_no_password() {
        let cfg = "[General]\nport = 1\npassword = s3cret\n";
        let settings = parse_server_general_settings(cfg).unwrap();
        assert!(!format!("{settings:?}").contains("s3cret"));
    }

    #[test]
    fn a_server_is_listed_only_with_the_word_that_tes3mp_takes_for_yes() {
        for (enabled, listed) in [
            ("[MasterServer]\nenabled = True", true),
            ("[MasterServer]\nenabled = true # for now", false),
            ("[MasterServer]\nenabled = yes", false),
            ("enabled = true", false),
        ] {
            let contents = format!("[General]\nport = 1\n{enabled}\n");
            let settings = parse_server_general_settings(&contents).unwrap();
            assert_eq!(settings.listed, listed, "{enabled}");
        }
    }

    #[test]
    fn patch_general_and_master_server_sections() {
        let input = r#"[General]
hostname = Old Name
maximumPlayers = 10
port = 25565
password = old

[MasterServer]
enabled = false
"#;

        let settings = NewInstanceConfig {
            runtime: crate::runtime::RuntimeSource::from_legacy_release_id("1"),
            instance_name: "test".to_string(),
            instance_description: String::new(),
            instance_root_path: String::new(),
            instance_data_dir: String::new(),
            server_host_name: "Lerevar Server".to_string(),
            max_players: 64,
            server_port: 25570,
            password: "secret".to_string(),
            master_server_enabled: true,
        };

        let output = cfg_of(&settings).written_into(input);
        assert!(output.contains("hostname = Lerevar Server"));
        assert!(output.contains("maximumPlayers = 64"));
        assert!(output.contains("port = 25570"));
        assert!(output.contains("password = secret"));
        assert!(output.contains("enabled = true"));
    }

    #[test]
    fn patch_default_layout_keeps_master_server_port() {
        let input = r#"[General]
localAddress = 0.0.0.0
port = 25565
maximumPlayers = 64
hostname = TES3MP server
logLevel = 1
password =

[Plugins]
home = ./server
plugins = serverCore.lua

[MasterServer]
enabled = true
address = master.tes3mp.com
port = 25561
rate = 10000
"#;

        let settings = NewInstanceConfig {
            runtime: crate::runtime::RuntimeSource::from_legacy_release_id("1"),
            instance_name: "test".to_string(),
            instance_description: String::new(),
            instance_root_path: String::new(),
            instance_data_dir: String::new(),
            server_host_name: "My Server".to_string(),
            max_players: 32,
            server_port: 25570,
            password: String::new(),
            master_server_enabled: false,
        };

        let output = cfg_of(&settings).written_into(input);

        let general_port = output
            .lines()
            .skip_while(|l| l.trim() != "[General]")
            .skip(1)
            .take_while(|l| !l.trim().starts_with('['))
            .find(|l| setting_key(l) == Some("port"))
            .expect("general port");
        assert_eq!(general_port.trim(), "port = 25570");

        let master_port = output
            .lines()
            .skip_while(|l| l.trim() != "[MasterServer]")
            .skip(1)
            .find(|l| setting_key(l) == Some("port"))
            .expect("master port");
        assert_eq!(master_port.trim(), "port = 25561");
        assert!(output.contains("enabled = false"));
    }
}
