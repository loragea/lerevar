//! Whether a server may do without a password: not unless its owner says so.

use std::path::Path;

use super::{instance_tes3mp_dir, read_tes3mp_server_settings};

/// `TES3MP_DEFAULT_PASSW`: the word TES3MP's own code uses for "no password". A
/// server that has it as its password lets everyone in.
const TES3MP_WORD_FOR_NONE: &str = "blankpassword";

/// Refuses a password that leaves the server open, unless `allow_open`, which is
/// [`allow_servers_without_password`](crate::data::LerevarConfig::allow_servers_without_password).
/// Blanks count as nothing, since TES3MP trims the value it reads.
pub fn require_server_password(allow_open: bool, password: &str) -> Result<(), String> {
    let password = password.trim();
    if !allow_open && (password.is_empty() || password == TES3MP_WORD_FOR_NONE) {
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
pub fn password_to_host_with(allow_open: bool, instance_root: &Path) -> Result<String, String> {
    let settings = read_tes3mp_server_settings(&instance_tes3mp_dir(instance_root));
    if allow_open {
        return Ok(settings.map(|s| s.password).unwrap_or_default());
    }
    let password = settings?.password;
    require_server_password(allow_open, &password)
        .map_err(|error| format!("{error} Set one in its settings."))?;
    Ok(password)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::LerevarConfig;

    #[test]
    fn a_password_is_needed_unless_the_owner_allows_open_servers() {
        for open in ["", "  ", "blankpassword"] {
            assert!(require_server_password(false, open).is_err(), "{open:?}");
            assert!(require_server_password(true, open).is_ok(), "{open:?}");
        }
        assert!(require_server_password(false, "secret").is_ok());
    }

    /// The key is what the host guide tells an owner to write.
    #[test]
    fn only_a_config_that_says_so_allows_open_servers() {
        let allows = |extra: &str| {
            let config = format!(
                r#"{{"onboardingComplete": true, "ownedInstances": null, "syncedInstances": null,
                    "rootPath": null, "syncPort": 25567{extra}}}"#
            );
            serde_json::from_str::<LerevarConfig>(&config)
                .unwrap()
                .allow_servers_without_password
        };
        assert!(!allows(""));
        assert!(allows(r#", "allowServersWithoutPassword": true"#));
    }

    #[test]
    fn an_open_server_is_hosted_only_when_allowed() {
        let root =
            std::env::temp_dir().join(format!("lerevar-server-password-{}", std::process::id()));
        let tes3mp = instance_tes3mp_dir(&root);
        std::fs::create_dir_all(&tes3mp).unwrap();
        let cfg = tes3mp.join("tes3mp-server-default.cfg");
        let host = |open| password_to_host_with(open, &root);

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
