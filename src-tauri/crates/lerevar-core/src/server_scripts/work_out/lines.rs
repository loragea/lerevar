//! The line with `require` that a script's description tells the host to add.

/// `kanaBank = require("custom.kanaBank")`, taken apart.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Line {
    pub global: Option<String>,
    /// What follows `custom` in the module: `["kanaBank"]`, `["DataManager", "main"]`.
    pub module: Vec<String>,
}

/// How many of them are read from one text.
const MOST_LINES: usize = 100;
const LONGEST_MODULE: usize = 200;

/// `custom.a.b`, `custom/a/b` or `custom/a/b.lua` without the `custom`. `None` for a module
/// that is not in the folder for scripts.
pub fn module(text: &str) -> Option<Vec<String>> {
    let below = text.strip_prefix("custom")?.strip_prefix(['.', '/'])?;
    let below = below.strip_suffix(".lua").unwrap_or(below);
    let parts: Vec<String> = below.split(['.', '/']).map(str::to_string).collect();
    (text.len() <= LONGEST_MODULE && !parts.contains(&String::new())).then_some(parts)
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The name before the `=` at the end of `before`, unless it is a local one or a member.
fn global(before: &str) -> Option<String> {
    let before = before.trim_end().strip_suffix('=')?.trim_end();
    let name = before.trim_end_matches(is_name);
    let (before, name) = (name, &before[name.len()..]);
    let is_other = before.ends_with(['.', ':']) || before.trim_end().ends_with("local");
    let is_lua = !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit());
    (is_lua && !is_other).then(|| name.to_string())
}

/// What is given to each `require` in one line of prose or Lua, with what is before it.
fn requires(line: &str) -> impl Iterator<Item = (&str, &str)> {
    line.match_indices("require").filter_map(|(at, word)| {
        let (before, after) = (&line[..at], line[at + word.len()..].trim_start());
        let after = after.strip_prefix('(').unwrap_or(after).trim_start();
        let quote = after.chars().next().filter(|c| ['"', '\''].contains(c))?;
        let inside: &str = &after[1..];
        let inside = match inside.char_indices().nth(LONGEST_MODULE + 1) {
            Some((end, _)) => &inside[..end],
            None => inside,
        };
        let (given, _) = inside.split_once(quote)?;
        (!before.ends_with(is_name)).then_some((before, given))
    })
}

/// The lines in a text, each once.
pub fn find(text: &str) -> Vec<Line> {
    let mut found: Vec<Line> = Vec::new();
    for line in text.lines().filter(|line| line.contains("custom")) {
        for (before, given) in requires(line) {
            if let Some(module) = module(given) {
                let line = Line {
                    global: global(before),
                    module,
                };
                if !found.contains(&line) {
                    found.push(line);
                }
            }
            if found.len() == MOST_LINES {
                return found;
            }
        }
    }
    found
}

/// Whether a text tells the host to load the file `name` from elsewhere than `custom`, as
/// scripts for versions before 0.7 were.
pub fn is_loaded_from_elsewhere(text: &str, name: &str) -> bool {
    let mut given = text
        .lines()
        .filter(|line| line.contains(name))
        .flat_map(requires);
    given.any(|(_, given)| module(given).is_none() && given.rsplit(['.', '/']).next() == Some(name))
}
