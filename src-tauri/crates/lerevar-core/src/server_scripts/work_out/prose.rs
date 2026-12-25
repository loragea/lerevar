//! What a description says in words. It is a stranger's text: read line by line, and what is
//! quoted from it is cut.

use std::collections::BTreeSet;

const LONGEST_QUOTE: usize = 200;
/// Of one description. What comes later is seldom about how it is installed.
const MOST_LINES: usize = 400;

pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    let line = |line: &'_ str| -> usize {
        // Far more than a sentence has.
        line.char_indices()
            .nth(2000)
            .map_or(line.len(), |(end, _)| end)
    };
    let all = text.trim_start_matches('\u{feff}').lines().take(MOST_LINES);
    all.map(move |one| one[..line(one)].trim())
}

/// The marks of HTML that people write in a README. `<pid>` is none.
const TAGS: &[&str] = &[
    "<br", "<i>", "</i>", "<b>", "</b>", "<p>", "</p>", "<a ", "</a>",
];

/// A line as it is quoted: without the marks of Markdown and HTML and of a box round a
/// comment, on one line, and not longer than a sentence.
pub fn quoted(line: &str) -> String {
    let mut words = String::new();
    let pieces = line.split_inclusive('>').map(|piece| {
        let tag = piece
            .rfind('<')
            .filter(|at| TAGS.iter().any(|tag| piece[*at..].starts_with(tag)));
        &piece[..tag.unwrap_or(piece.len())]
    });
    let line: String = pieces.collect();
    let mut letters = line.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '*' | '`' | '|' | '[' => {}
            // The address of a link, whose words stay.
            ']' if letters.peek() == Some(&'(') => {
                letters.by_ref().find(|letter| *letter == ')');
            }
            ']' => {}
            letter if letter.is_whitespace() || letter.is_control() => {
                if !words.ends_with(' ') {
                    words.push(' ');
                }
            }
            letter => words.push(letter),
        }
    }
    let words = words.trim_matches(|c: char| c.is_whitespace() || "#-=>".contains(c));
    match words.char_indices().nth(LONGEST_QUOTE) {
        Some((end, _)) => format!("{}…", words[..end].trim_end()),
        None => words.to_string(),
    }
}

/// The words of a line that may be the name of a script or a file.
pub fn words(line: &str) -> impl Iterator<Item = &str> {
    let split = line.split(|c: char| !(c.is_alphanumeric() || "_-.".contains(c)));
    split
        .map(|word| word.trim_matches(['.', '-']))
        .filter(|word| !word.is_empty())
}

const VERBS: &[&str] = &[
    "requires",
    "requirements",
    "needs",
    "depends",
    "dependency",
    "dependencies",
];

pub fn tells_how_to_load(line: &str) -> bool {
    let how = [
        "require(",
        "require (",
        "require\"",
        "require '",
        "require statement",
        "customScripts",
    ];
    how.iter().any(|how| line.contains(how))
}

/// Whether a line is about nothing but what is needed: "Requires a lot of patience."
pub fn begins_with_a_need(line: &str) -> bool {
    let mut first = words(line).take(4);
    first.any(|word| VERBS[..3].contains(&word.to_ascii_lowercase().as_str()))
}

/// What a line says that a script needs: the words behind "requires", and those behind
/// "optionally" apart. `None` for a line that says no such thing.
pub fn needs(line: &str) -> Option<(BTreeSet<String>, BTreeSet<String>)> {
    // "Add `require("custom.a")`" says how to load, and not what is needed.
    if tells_how_to_load(line) {
        return None;
    }
    let mut all = words(line);
    all.find(|word| VERBS.contains(&word.to_ascii_lowercase().as_str()))?;
    let (mut needed, mut welcome, mut is_optional) = (BTreeSet::new(), BTreeSet::new(), false);
    for word in all.take(60) {
        is_optional |= word.to_ascii_lowercase().starts_with("optional");
        let into = if is_optional {
            &mut welcome
        } else {
            &mut needed
        };
        into.insert(word.to_string());
    }
    Some((needed, welcome))
}

/// The part of a description that is about `name`: from the heading that has it to the next
/// one of the same kind.
pub fn section(text: &str, name: &str) -> Option<String> {
    let bare = |text: &str| -> String {
        let letters = text.chars().filter(|c| c.is_alphanumeric());
        letters.flat_map(char::to_lowercase).collect()
    };
    let depth = |line: &str| line.bytes().take_while(|b| *b == b'#').count();
    let name = bare(name);
    let mut all = lines(text).skip_while(|line| depth(line) == 0 || bare(line) != name);
    let heading = depth(all.next()?);
    let own = all.take_while(|line| depth(line) == 0 || depth(line) > heading);
    Some(own.collect::<Vec<_>>().join("\n"))
}

/// The first sentence of a description that says what the script is.
pub fn about(text: &str) -> Option<String> {
    let mut is_code = false;
    let prose = lines(text).find(|line| {
        is_code ^= line.starts_with("```");
        let is_prose = line.starts_with(|c: char| c.is_uppercase() || c == '*');
        let is_item = line.starts_with("* ");
        let is_prose = is_prose && !is_item && !is_code && line.len() > 30;
        let is_step = line.starts_with("Copy ") || line.starts_with("Put ");
        is_prose && !is_step && !tells_how_to_load(line) && needs(line).is_none()
    })?;
    Some(quoted(prose))
}
