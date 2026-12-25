//! The address of a repository, in the one form in which the host keeps it.

use sha2::{Digest, Sha256};

use crate::instance_data::checksum::hex_encode;

const MOST_LETTERS: usize = 300;

/// `address` as it is kept: `https://`, a host and a path, without a user, a question, a
/// `.git` or a `/` at the end. An error says what to write instead.
pub fn normalize_address(address: &str) -> Result<String, String> {
    let address = address.trim();
    let shown: String = address.chars().take(MOST_LETTERS).collect();
    let refuse = |why: &str| Err(format!("{shown:?} cannot be approved: {why}"));
    if address.len() > MOST_LETTERS {
        return refuse("it is too long.");
    }
    let Some(rest) = strip_scheme(address) else {
        return match address.split_once("://") {
            Some(("http", rest)) => refuse(&format!(
                "scripts are fetched over https only. Try https://{rest}"
            )),
            None if address.starts_with("git@") => {
                let rest = address.trim_start_matches("git@").replacen(':', "/", 1);
                refuse(&format!(
                    "that is an address for its own developers. Try https://{rest}"
                ))
            }
            None if address.contains('.') && address.contains('/') => {
                refuse(&format!("write it as https://{address}"))
            }
            _ => refuse("the address of a repository begins with https://"),
        };
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host.contains('@') {
        return refuse("leave out the name or password before the \"@\".");
    }
    if path.contains(['?', '#']) {
        return refuse("leave out everything from the \"?\" or \"#\" on.");
    }
    if !is_host(host) {
        return refuse("there is no host's name after https://");
    }
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if path.is_empty() {
        return refuse("it names a host and no repository there.");
    }
    let is_part = |part: &str| {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~+".contains(&b);
        !matches!(part, "" | "." | "..") && part.bytes().all(plain)
    };
    if !path.split('/').all(is_part) {
        return refuse("its path has something else than letters, digits and - _ . ~ + in it.");
    }
    let host = host.to_ascii_lowercase();
    let parts: Vec<_> = path.split('/').collect();
    if host == "github.com" && parts.len() != 2 {
        return match parts[..] {
            [owner, repository, ..] => refuse(&format!(
                "that is a page of a repository. Its address is \
                 https://github.com/{owner}/{repository}"
            )),
            _ => refuse("an address on GitHub has an owner and a repository."),
        };
    }
    Ok(format!("https://{host}/{path}"))
}

fn strip_scheme(address: &str) -> Option<&str> {
    let (scheme, rest) = address.split_at_checked("https://".len())?;
    scheme.eq_ignore_ascii_case("https://").then_some(rest)
}

fn is_host(host: &str) -> bool {
    let (name, port) = host.split_once(':').unwrap_or((host, "443"));
    let is_label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    name.split('.').all(is_label) && port.parse::<u16>().is_ok_and(|port| port != 0)
}

/// Whether two addresses in the form that is kept mean the same repository. GitHub does not
/// tell capital letters apart.
pub fn is_same_address(one: &str, other: &str) -> bool {
    one.eq_ignore_ascii_case(other)
}

/// What the copy of a repository is called on disk, the same on every machine.
pub fn name_on_disk(address: &str) -> String {
    let address = address.to_ascii_lowercase();
    let hash = hex_encode(Sha256::digest(address.as_bytes()));
    let words = address.trim_start_matches("https://");
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    let words: String = words.chars().map(plain).take(80).collect();
    format!("{words}-{}", &hash[..8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_repository_has_one_address() {
        for written in [
            "https://github.com/Ada/scripts",
            " https://github.com/Ada/scripts.git ",
            "https://GitHub.com/Ada/scripts/",
            "HTTPS://github.com/Ada/scripts.git/",
        ] {
            let kept = normalize_address(written);
            assert_eq!(kept.as_deref(), Ok("https://github.com/Ada/scripts"));
        }
        let (one, other) = ("https://github.com/Ada/s", "https://github.com/ada/S");
        assert!(is_same_address(one, other));
        assert_eq!(name_on_disk(one), name_on_disk(other));
        assert_ne!(name_on_disk("https://a/b-c"), name_on_disk("https://a/b/c"));
    }

    /// Whatever is no address of that form, with what to do about it.
    #[test]
    fn what_is_no_address_is_refused_with_a_sentence() {
        for (written, said) in [
            ("http://github.com/a/b", "https://github.com/a/b"),
            ("git@github.com:a/b.git", "https://github.com/a/b"),
            ("github.com/a/b", "https://github.com/a/b"),
            ("a/b", "begins with https://"),
            ("", "begins with https://"),
            ("--upload-pack=x", "begins with https://"),
            ("ext::sh -c id", "begins with https://"),
            ("file:///etc", "begins with https://"),
            ("https://ada:pw@github.com/a/b", "before the \"@\""),
            ("https://github.com/a/b?x=1", "\"?\""),
            ("https://github.com/a", "an owner"),
            (
                "https://github.com/a/b/tree/main/x",
                "https://github.com/a/b",
            ),
            ("https://github.com", "no repository"),
            ("https:///a/b", "no host"),
            ("https://-x/a/b", "no host"),
            ("https://git.example.org/a/../b", "its path"),
            ("https://git.example.org/a%2fb", "its path"),
            ("https://git.example.org/a b", "its path"),
        ] {
            let why = normalize_address(written).unwrap_err();
            assert!(why.contains(said), "{written}: {why}");
        }
    }
}
