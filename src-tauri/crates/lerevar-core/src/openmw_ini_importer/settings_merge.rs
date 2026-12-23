//! `settings.cfg` overlay merging, used by `global_cfg`'s launch/restore flow.
//!
//! Relocated here (from the app crate's `instance_settings::openmw_settings`)
//! in the leaf-layer split (step 5): `global_cfg` calls these during launch
//! and restore, but `instance_settings` doesn't move to `lerevar-core` until
//! a later step. The functions are pure `&str -> String` transforms with no
//! dependency on `InstanceSettings` (unlike `format_settings_overlay`, which
//! stays in the app crate), so they move independently to break the
//! otherwise-circular dependency.

use std::collections::BTreeMap;

type Sections = BTreeMap<String, BTreeMap<String, String>>;

/// The settings by which a host could reach a player's files: the two prefixes are
/// folders the game writes debug files to, and OpenMW before 0.49 loads a library by the
/// name of the screenshot format. Every other setting, up to OpenMW 0.52, is a number, a
/// switch, a name within the game, or the name of a sound device.
const PLAYERS_OWN_SETTINGS: &[(&str, &str)] = &[
    ("General", "screenshot format"),
    ("Navigator", "nav mesh path prefix"),
    ("Navigator", "recast mesh path prefix"),
];

pub fn merge_settings_overlay(base: &str, overlay: &str) -> String {
    let mut base_sections = parse_settings_cfg(base);
    let overlay_sections = parse_host_settings(overlay);

    for (section, entries) in overlay_sections {
        let target = base_sections.entry(section).or_default();
        for (key, value) in entries {
            target.insert(key, value);
        }
    }

    render_settings_cfg(&base_sections)
}

/// The player's settings after a session: their own from before it, with what they changed
/// in the game, and without the overlay's.
///
/// With `keep_later_changes`, some time may have passed since. Only what still has the
/// overlay's value is then undone, and a setting with any other value is the player's.
pub fn merge_user_session_changes(
    before_launch: &str,
    after_session: &str,
    overlay: &str,
    keep_later_changes: bool,
) -> String {
    let mut restored = parse_settings_cfg(before_launch);
    let session = parse_settings_cfg(after_session);
    let managed = parse_host_settings(overlay);

    for (section, entries) in session {
        let target = restored.entry(section.clone()).or_default();
        let managed_section = managed.get(&section);
        for (key, value) in entries {
            if let Some(managed_value) = managed_section.and_then(|keys| keys.get(&key)) {
                if !keep_later_changes || *managed_value == value {
                    continue;
                }
            }
            target.insert(key, value);
        }
    }

    render_settings_cfg(&restored)
}

/// The overlay's settings without the ones in [`PLAYERS_OWN_SETTINGS`]. Those with a
/// control character go too: on Windows a Ctrl-Z ends the file, and the player's own
/// settings after it.
fn parse_host_settings(overlay: &str) -> Sections {
    let mut sections = parse_settings_cfg(overlay);
    sections.retain(|section, _| !section.contains(char::is_control));
    for (section, entries) in &mut sections {
        entries.retain(|key, value| {
            let players_own = PLAYERS_OWN_SETTINGS
                .iter()
                .any(|(s, k)| s.eq_ignore_ascii_case(section) && k.eq_ignore_ascii_case(key));
            let keep = !players_own
                && !key.contains(char::is_control)
                && !value.contains(char::is_control);
            if !keep {
                log::warn!("Leaving out the instance's settings.cfg entry {key:?} in [{section}]");
            }
            keep
        });
    }
    sections
}

/// Reads a `settings.cfg` as the game does, which takes a setting that follows its
/// `[Section]` on the same line. What this misread would reach the game unchecked.
fn parse_settings_cfg(contents: &str) -> Sections {
    let mut sections = Sections::new();
    let mut current = String::from("default");

    for line in contents.lines() {
        let mut rest = line.trim();
        if rest.starts_with(['#', ';']) {
            continue;
        }
        if let Some(header) = rest.strip_prefix('[') {
            let Some((section, after)) = header.split_once(']') else {
                continue;
            };
            current = section.trim().to_string();
            sections.entry(current.clone()).or_default();
            rest = after.trim();
        }
        let Some((key, value)) = rest.split_once('=') else {
            continue;
        };
        let key = key.trim();
        // Written back on a line of its own, this would start another section.
        if key.starts_with('[') {
            continue;
        }
        sections
            .entry(current.clone())
            .or_default()
            .insert(key.to_string(), value.trim().to_string());
    }

    sections
}

fn render_settings_cfg(sections: &Sections) -> String {
    let mut out = String::from("# Lerevar active OpenMW settings (managed during TES3MP launch)\n");
    for (section, entries) in sections {
        if entries.is_empty() {
            continue;
        }
        out.push('\n');
        out.push_str(&format!("[{section}]\n"));
        for (key, value) in entries {
            out.push_str(&format!("{key} = {value}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_replaces_section_keys() {
        let base = "[Shaders]\nauto use object normal maps = false\nforce shaders = false\n";
        let overlay = "[Shaders]\nauto use object normal maps = true\n";
        let merged = merge_settings_overlay(base, overlay);
        assert!(merged.contains("auto use object normal maps = true"));
        assert!(merged.contains("force shaders = false"));
    }

    /// The game accepts the first three ways of writing it, and would accept the last once
    /// we had written its setting back on a line of its own.
    #[test]
    fn a_host_cannot_choose_where_the_game_writes() {
        let base = "[Navigator]\nnav mesh path prefix = mine\n";
        for overlay in [
            "[Navigator]\nnav mesh path prefix = theirs\n",
            "[Navigator] nav mesh path prefix = theirs\n",
            "[ Navigator ]nav mesh path prefix=theirs\n",
            "[Other][Navigator] nav mesh path prefix = theirs\n",
        ] {
            let merged = merge_settings_overlay(base, overlay);
            assert!(!merged.contains("theirs"), "{overlay:?} gave {merged}");
            assert!(merged.contains("nav mesh path prefix = mine"), "{merged}");
        }
    }

    #[test]
    fn a_host_cannot_set_what_reaches_a_players_files() {
        for (section, key) in PLAYERS_OWN_SETTINGS {
            let overlay = format!("[{section}]\n{key} = theirs\n");
            let shouted = overlay.to_uppercase();
            for overlay in [overlay, shouted] {
                let merged = merge_settings_overlay("", &overlay).to_lowercase();
                assert!(!merged.contains("theirs"), "{overlay:?} gave {merged}");
            }
        }
        assert_eq!(PLAYERS_OWN_SETTINGS.len(), 3);

        // A Ctrl-Z, where Windows ends the file.
        let merged = merge_settings_overlay("", "[GUI]\nsubtitles = true\u{1a}\n");
        assert!(!merged.contains("subtitles"), "{merged}");
    }

    #[test]
    fn a_setting_on_its_section_line_is_put_back_after_the_session() {
        let before = "[Shaders]\nforce shaders = false\n";
        let overlay = "[Shaders] force shaders = true\n";
        let session = merge_settings_overlay(before, overlay);
        assert!(session.contains("force shaders = true"));
        let restored = merge_user_session_changes(before, &session, overlay, false);
        assert!(restored.contains("force shaders = false"), "{restored}");
        assert!(!restored.contains("true"), "{restored}");
    }

    #[test]
    fn merge_user_session_changes_keeps_unmanaged_and_skips_managed() {
        let before = "[GUI]\nsubtitles = false\n\n[Shaders]\nforce shaders = false\n";
        let after = "[GUI]\nsubtitles = true\n\n[Shaders]\nforce shaders = true\n";
        let overlay = "[Shaders]\nforce shaders = true\n";
        let merged = merge_user_session_changes(before, after, overlay, false);
        assert!(merged.contains("subtitles = true"));
        assert!(merged.contains("force shaders = false"));
    }
}
