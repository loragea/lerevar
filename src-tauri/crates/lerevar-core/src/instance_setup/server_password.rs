//! Whether a server may do without a password: not unless its owner says so.

use std::path::Path;

use super::{instance_tes3mp_dir, read_tes3mp_server_settings};
use crate::data::LerevarConfig;

/// Refuses an empty password, unless this installation allows open servers.
/// Blanks count as empty, since TES3MP trims the value it reads.
pub fn require_server_password(config: &LerevarConfig, password: &str) -> Result<(), String> {
    if password.trim().is_empty() && !config.allow_servers_without_password {
        return Err(
            "This server needs a password. Without one, anyone who finds it can join.".to_string(),
        );
    }
    Ok(())
}

/// The password an owned instance is hosted with: the game server's own, which
/// is also what the sync port asks for.
///
/// An open server is an error here unless the owner allows it, and so is a
/// `tes3mp-server-default.cfg` that cannot be read, since nobody can tell then.
pub fn password_to_host_with(
    config: &LerevarConfig,
    instance_root: &Path,
) -> Result<String, String> {
    let settings = read_tes3mp_server_settings(&instance_tes3mp_dir(instance_root));
    if config.allow_servers_without_password {
        return Ok(settings.map(|s| s.password).unwrap_or_default());
    }
    let password = settings?.password;
    require_server_password(config, &password)
        .map_err(|error| format!("{error} Set one in its settings."))?;
    Ok(password)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowing(open: bool) -> LerevarConfig {
        LerevarConfig {
            allow_servers_without_password: open,
            ..Default::default()
        }
    }

    #[test]
    fn a_password_is_needed_unless_the_owner_allows_open_servers() {
        assert!(require_server_password(&allowing(false), "").is_err());
        assert!(require_server_password(&allowing(false), "  ").is_err());
        assert!(require_server_password(&allowing(false), "secret").is_ok());
        assert!(require_server_password(&allowing(true), "").is_ok());
    }

    #[test]
    fn a_config_from_before_the_setting_needs_a_password() {
        let config: LerevarConfig = serde_json::from_str(
            r#"{"onboardingComplete": true, "ownedInstances": null, "syncedInstances": null,
                "rootPath": null, "syncPort": 25567}"#,
        )
        .unwrap();
        assert!(require_server_password(&config, "").is_err());
    }

    #[test]
    fn an_open_server_is_hosted_only_when_allowed() {
        let root =
            std::env::temp_dir().join(format!("lerevar-server-password-{}", std::process::id()));
        let tes3mp = instance_tes3mp_dir(&root);
        std::fs::create_dir_all(&tes3mp).unwrap();
        let cfg = tes3mp.join("tes3mp-server-default.cfg");
        let host = |open| password_to_host_with(&allowing(open), &root);

        let unreadable = (host(false), host(true));
        std::fs::write(&cfg, "[General]\nport = 25565\npassword =\n").unwrap();
        let open = (host(false), host(true));
        std::fs::write(&cfg, "[General]\nport = 25565\npassword = secret\n").unwrap();
        let locked = (host(false), host(true));
        std::fs::remove_dir_all(&root).unwrap();

        assert!(unreadable.0.is_err() && unreadable.1 == Ok(String::new()));
        assert!(open.0.is_err() && open.1 == Ok(String::new()));
        assert_eq!(locked, (Ok("secret".into()), Ok("secret".into())));
    }
}
