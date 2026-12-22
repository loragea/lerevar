use crate::openmw_ini_importer::MultiStrMap;

/// The `openmw.cfg` keys an instance's own lines may set: which content the game loads
/// and how it reads it.
///
/// These lines come from the host, and the client merges them into the player's
/// `openmw.cfg`. The keys left out name folders on the player's disk (`data`,
/// `user-data`, which holds the saves, `config`, `resources`), drop the player's own
/// lines (`replace`), or belong to whoever starts the game.
const ALLOWED_KEYS: &[&str] = &[
    "content",
    "encoding",
    "fallback",
    "fallback-archive",
    "groundcover",
];

/// Adds the instance's own `key=value` lines to `cfg`, and leaves out, with a warning,
/// every key that is not one of [`ALLOWED_KEYS`].
pub fn apply_openmw_cfg_override_lines(cfg: &mut MultiStrMap, lines: &[String]) {
    for line in lines {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !ALLOWED_KEYS.contains(&key) {
            log::warn!("Leaving out the instance's openmw.cfg line {line:?}: {key} is not a key an instance may set");
            continue;
        }
        cfg.entry(key.to_string())
            .or_default()
            .push(value.trim().to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_key_value_lines_to_cfg_map() {
        let mut cfg = MultiStrMap::new();
        apply_openmw_cfg_override_lines(
            &mut cfg,
            &[
                "groundcover=Mod.esp".into(),
                "# comment".into(),
                "  content=Extra.esp  ".into(),
            ],
        );
        assert_eq!(
            cfg.get("groundcover").map(|values| values.as_slice()),
            Some(["Mod.esp".to_string()].as_slice())
        );
        assert_eq!(
            cfg.get("content").map(|values| values.as_slice()),
            Some(["Extra.esp".to_string()].as_slice())
        );
    }

    #[test]
    fn a_line_cannot_point_the_game_at_other_folders() {
        let mut cfg = MultiStrMap::new();
        for key in ["user-data", "data", "data-local", "config", "resources", "replace"] {
            apply_openmw_cfg_override_lines(&mut cfg, &[format!("{key} = /somewhere")]);
        }
        assert!(cfg.is_empty(), "{cfg:?}");
    }
}
