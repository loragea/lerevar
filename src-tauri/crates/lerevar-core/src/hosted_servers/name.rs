//! The word a server has in the host's address.

const MAX_LENGTH: usize = 32;

/// What the host itself answers to. A new route beside these could take a server
/// its address, so new ones go under `/admin`.
const ROUTES: [&str; 6] = [
    "admin", "health", "ping", "manifest", "download", "packages",
];

/// Whether `word` is one of the host's own routes and so never a server.
pub fn is_route(word: &str) -> bool {
    ROUTES.contains(&word)
}

/// Whether a server may be called `name`. It is a folder on the host too.
pub fn check_server_name(name: &str) -> Result<(), String> {
    let fits = (1..=MAX_LENGTH).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'));
    if !fits {
        return Err(format!(
            "{name:?} cannot be the name of a server. A name has 1 to {MAX_LENGTH} characters of \
             a-z, 0-9 and -, and begins with a letter or a digit."
        ));
    }
    if is_route(name) {
        return Err(format!(
            "{name:?} cannot be the name of a server, since the host answers there itself."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_a_plain_word_that_no_route_has() {
        let longest = "a".repeat(32);
        for name in ["friday", "2", "co-op-2", "x-", longest.as_str()] {
            assert_eq!(check_server_name(name), Ok(()), "{name}");
        }
        let too_long = "a".repeat(33);
        for name in [
            "", "-friday", "Friday", "fri day", "fri/day", "..", ".making", "fri.day", "frøya",
            "fri%64ay", "friday\n", &too_long,
        ] {
            let refused = check_server_name(name).unwrap_err();
            assert!(refused.contains("a-z"), "{refused}");
        }
        for name in [
            "admin", "health", "ping", "manifest", "download", "packages",
        ] {
            assert!(check_server_name(name).is_err(), "{name}");
        }
    }
}
