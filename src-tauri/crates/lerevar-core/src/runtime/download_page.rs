//! The web page where a host says its TES3MP can be downloaded.
//!
//! It is for the player to read and open, and for nothing else: Lerevar does
//! not fetch it, does not install from it and never opens it on its own. The
//! host may be hijacked, so the address is checked again by the client that
//! receives it, and is shown in full before anyone follows it.

use std::path::{Path, PathBuf};

use reqwest::Url;
use serde::{Deserialize, Deserializer, Serialize};

use crate::instance_data::lerevar_dir;

/// Long enough for any page a person would link to, and short enough that the
/// whole address can be shown.
const MAX_LENGTH: usize = 300;

/// The `https` address of a web page, written out in plain ASCII so that the
/// address shown is the address opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DownloadPage(String);

impl DownloadPage {
    /// Refuses anything but the `https` address of a web page, and an address
    /// that carries a user name: `https://github.com@example.org` leads to
    /// `example.org`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let url = Url::parse(text.trim())
            .ok()
            .filter(|url| url.scheme() == "https")
            .ok_or("The download page must be a web address that starts with https://.")?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(
                "The download page's address must not contain a user name or password.".to_string(),
            );
        }
        if url.as_str().len() > MAX_LENGTH {
            return Err(format!(
                "The download page's address is longer than {MAX_LENGTH} characters. Link to a \
                 shorter one."
            ));
        }
        Ok(Self(url.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for DownloadPage {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        Self::parse(&text)
    }
}

impl From<DownloadPage> for String {
    fn from(page: DownloadPage) -> Self {
        page.0
    }
}

impl std::fmt::Display for DownloadPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Beside the instance's other files and not in `config.json`, because the
/// headless host cannot write that one, and a co-admin sets the page too.
const PAGE_FILE: &str = "tes3mp-download-page.json";

#[derive(Serialize, Deserialize)]
struct StoredPage {
    address: DownloadPage,
}

fn page_path(data_dir: &Path) -> PathBuf {
    lerevar_dir(data_dir).join(PAGE_FILE)
}

/// The page the instance's players are pointed to, if one is set.
pub fn load_download_page(data_dir: &Path) -> Result<Option<DownloadPage>, String> {
    let path = page_path(data_dir);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Failed to read {}: {error}", path.display())),
    };
    serde_json::from_str::<StoredPage>(&raw)
        .map(|stored| Some(stored.address))
        .map_err(|error| format!("Invalid {}: {error}", path.display()))
}

/// The page to tell players. One that cannot be read costs them the link,
/// which is no reason to refuse them anything else.
pub fn advertised_download_page(data_dir: &Path) -> Option<DownloadPage> {
    load_download_page(data_dir).unwrap_or_else(|error| {
        log::warn!("Players are told of no download page: {error}");
        None
    })
}

/// Sets the page, or removes it. It is read anew for every player, so they are
/// told from the next request on.
pub fn save_download_page(data_dir: &Path, page: Option<&DownloadPage>) -> Result<(), String> {
    let path = page_path(data_dir);
    let Some(page) = page else {
        return match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("Failed to remove {}: {error}", path.display()))
            }
            _ => Ok(()),
        };
    };

    let dir = lerevar_dir(data_dir);
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("Failed to create {}: {error}", dir.display()))?;
    let stored = StoredPage {
        address: page.clone(),
    };
    let json = serde_json::to_string_pretty(&stored).map_err(|error| error.to_string())?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, json)
        .map_err(|error| format!("Failed to write {}: {error}", temp.display()))?;
    std::fs::rename(&temp, &path)
        .map_err(|error| format!("Failed to finalize {}: {error}", path.display()))
}

/// Reads the page a host sent. Whatever is not one counts as absent, whatever
/// its type, so that a bad value costs the player the link and not the sync.
pub(crate) fn deserialize_received<'de, D>(
    deserializer: D,
) -> Result<Option<DownloadPage>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_str()
        .and_then(|text| DownloadPage::parse(text).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_a_pasted_https_address() {
        let page = DownloadPage::parse("  https://github.com/owner/name/releases\n").unwrap();
        assert_eq!(page.as_str(), "https://github.com/owner/name/releases");
    }

    #[test]
    fn refuses_what_is_not_an_https_page() {
        for text in [
            "",
            "github.com/owner/name",
            "http://example.org/tes3mp",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "steam://run/22320",
            "https://",
        ] {
            assert!(DownloadPage::parse(text).is_err(), "accepted {text:?}");
        }
    }

    #[test]
    fn refuses_an_address_that_hides_where_it_leads() {
        assert!(DownloadPage::parse("https://github.com@example.org/tes3mp").is_err());
        assert!(DownloadPage::parse("https://:secret@example.org/tes3mp").is_err());
    }

    /// Letters that look alike, or that turn the reading direction around,
    /// would show the player another address than the one that opens.
    #[test]
    fn writes_the_address_in_plain_ascii() {
        let page =
            DownloadPage::parse("https://gіthub.com/\u{202e}piz?\u{202e}a#\u{202e}b").unwrap();
        assert!(page.as_str().is_ascii(), "{page}");
        assert!(page.as_str().starts_with("https://xn--"), "{page}");
    }

    #[test]
    fn refuses_an_address_too_long_to_show() {
        let base = "https://example.org/";
        let fits = format!("{base}{}", "a".repeat(MAX_LENGTH - base.len()));
        assert!(DownloadPage::parse(&fits).is_ok());
        assert!(DownloadPage::parse(&format!("{fits}a")).is_err());
        // Escaping makes it longer than what was pasted.
        assert!(DownloadPage::parse(&format!("{base}{}", "å".repeat(100))).is_err());
    }
}
