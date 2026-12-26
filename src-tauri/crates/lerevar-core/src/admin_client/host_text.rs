//! Text that a host sent, on its way to a screen.
//!
//! A host may be hijacked, so its words lose what could hide or reorder them,
//! and end where nobody reads on. A name is also what the page asks for a
//! package by, so [`is_shown_as`] finds the real one again. The names in a mod's archive
//! go the same way, since anybody may have made it.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

/// How much of a host's own words is repeated.
const MAX_WORDS: usize = 600;

/// The longest name a file system takes.
const MAX_NAME: usize = 255;

/// A message, with the cut marked.
pub fn host_words(text: &str) -> String {
    let mut words = cleaned_text(text, MAX_WORDS + 1);
    if words.chars().count() > MAX_WORDS {
        words.pop();
        words.push('…');
    }
    words
}

/// The name of a package, a plugin, a server or a co-admin.
pub fn host_name(text: &str) -> String {
    cleaned_text(text, MAX_NAME)
}

/// Text of several lines, such as a difference between two versions of a program. What would
/// reorder a line on the screen is written out, so that nobody reads another program than the
/// one that runs.
pub fn host_lines(text: &str) -> String {
    let mut lines = String::with_capacity(text.len());
    for c in text.chars() {
        if changes_direction(c) {
            lines.push_str(&format!("[U+{:04X}]", u32::from(c)));
        } else if c == '\n' || c == '\t' || !c.is_control() {
            lines.push(c);
        }
    }
    lines
}

fn cleaned_text(text: &str, length: usize) -> String {
    text.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !changes_direction(*c))
        .take(length)
        .collect()
}

fn changes_direction(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Whether the page shows `name` as `shown`, in any case.
pub fn is_shown_as(name: &str, shown: &str) -> bool {
    name.eq_ignore_ascii_case(shown) || host_name(name).eq_ignore_ascii_case(shown)
}

/// `reply` with every text in it as [`host_name`] leaves it.
pub fn with_clean_names<T: Serialize + DeserializeOwned>(reply: &T) -> Result<T, String> {
    let mut value = serde_json::to_value(reply).map_err(|error| error.to_string())?;
    clean(&mut value);
    serde_json::from_value(value).map_err(|error| error.to_string())
}

fn clean(value: &mut Value) {
    match value {
        Value::String(text) => *text = host_name(text),
        Value::Array(items) => items.iter_mut().for_each(clean),
        Value::Object(fields) => fields.values_mut().for_each(clean),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hosts_words_are_cut_off_and_cannot_rearrange_the_screen() {
        assert_eq!(
            host_words("no\u{1b}[2J\u{202e}pe\nat all"),
            "no[2Jpe at all"
        );
        let long = host_words(&"a".repeat(100_000));
        assert_eq!(long.chars().count(), MAX_WORDS + 1);
    }

    #[test]
    fn a_program_is_shown_in_the_order_in_which_it_is_written() {
        assert_eq!(
            host_lines("+\tif a\r\n-\u{202e}b\u{1b}[2J"),
            "+\tif a\n-[U+202E]b[2J"
        );
    }
}
