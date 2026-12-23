//! What to tell a player when another program holds one of their files.
//!
//! Windows does not replace or remove a file that a program has open, under
//! whatever name that program opened it. Two servers' folders may share a mod
//! file (`sync_client::shared_files`), so the game played on one of them can
//! stand in the way of a sync of the other.

/// What to add to the message for `error`: nothing, unless closing the game
/// may help.
pub fn held_open_hint(error: &std::io::Error) -> &'static str {
    // Access denied, sharing violation, lock violation.
    if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
        " The game may have it open: close the game and try again."
    } else {
        ""
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn a_file_the_game_has_open_for_another_server_is_explained() {
        let dir = std::env::temp_dir().join(format!("lerevar-held-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (ones, twos, new) = (dir.join("one"), dir.join("two"), dir.join("new"));
        std::fs::write(&ones, "a mod").unwrap();
        std::fs::write(&new, "its next version").unwrap();
        std::fs::hard_link(&ones, &twos).unwrap();

        // As C and C++ programs open a file: others may read and write it.
        let game = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .open(&ones)
            .unwrap();
        for refused in [std::fs::rename(&new, &twos), std::fs::remove_file(&twos)] {
            let refused = refused.unwrap_err();
            assert_ne!(held_open_hint(&refused), "", "{refused:?}");
        }
        drop(game);
        std::fs::rename(&new, &twos).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
