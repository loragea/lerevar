//! What a Lua file shows of itself without being run: its comments, what it loads, and which
//! global names it uses and makes.
//!
//! One pass from the first byte to the last. Nothing goes back, so no file is slow.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token<'a> {
    Word(&'a str),
    Text(&'a str),
    /// `==`, `~=` and `..` are one, everything else is one character.
    Sign(&'a str),
}

/// How a file uses a global name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Use {
    /// It first looks whether there is such a thing.
    pub is_asked: bool,
    /// It does so while it is loaded, and not only when something calls it later.
    pub at_once: bool,
}

#[derive(Debug, Default)]
pub struct LuaFile {
    /// The comments, each line of them one line here.
    pub comments: String,
    /// Those before the first word of code.
    pub header: String,
    /// The modules that the code loads with `require`.
    pub loads: BTreeSet<String>,
    /// All texts in the code that are not longer than a path.
    pub texts: BTreeSet<String>,
    /// The global names whose parts are used.
    pub uses: BTreeMap<String, Use>,
    /// The global names that it gives a value.
    pub makes: BTreeSet<String>,
    /// Whether it ends with a `return`, and the name behind that.
    pub returns: Option<Option<String>>,
    /// Whether it asks TES3MP to be called, as scripts for 0.7 and later do.
    pub has_hooks: bool,
}

const LONGEST_TEXT: usize = 200;
/// How many names one `local`, `for` or `function` may list. Lua's own limit is 200.
const MOST_NAMES: usize = 200;

/// The length of `[==[` at the start of `code`, if it is one.
fn long_bracket(code: &[u8]) -> Option<usize> {
    let behind = code.strip_prefix(b"[")?;
    let signs = behind.iter().take_while(|b| **b == b'=').count();
    (behind.get(signs) == Some(&b'[')).then_some(signs + 2)
}

/// Where the text behind a long bracket ends, and where the code goes on.
fn long_end(code: &str, from: usize, bracket: usize) -> (usize, usize) {
    let close = format!("]{}]", "=".repeat(bracket - 2));
    match code[from..].find(&close) {
        Some(at) => (from + at, from + at + bracket),
        None => (code.len(), code.len()),
    }
}

/// The code without its comments, those, and how many letters of them come before any code.
fn tokens(code: &str) -> (Vec<Token<'_>>, String, usize) {
    let bytes = code.as_bytes();
    let (mut found, mut comments, mut header) = (Vec::new(), String::new(), 0);
    let mut at = code.len() - code.trim_start_matches('\u{feff}').len();
    while at < bytes.len() {
        let byte = bytes[at];
        let start = at;
        if bytes[at..].starts_with(b"--") {
            at += 2;
            let (text, end) = match bytes
                .get(at..)
                .filter(|c| !c.is_empty())
                .and_then(long_bracket)
            {
                Some(bracket) => {
                    let (end, next) = long_end(code, at + bracket, bracket);
                    (&code[at + bracket..end], next)
                }
                None => {
                    let end = code[at..].find('\n').map_or(code.len(), |n| at + n);
                    (&code[at..end], end)
                }
            };
            comments.push_str(text);
            comments.push('\n');
            if found.is_empty() {
                header = comments.len();
            }
            at = end;
        } else if byte.is_ascii_alphabetic() || byte == b'_' {
            while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
                at += 1;
            }
            found.push(Token::Word(&code[start..at]));
        } else if byte.is_ascii_digit() {
            while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'.') {
                at += 1;
            }
            found.push(Token::Sign("0"));
        } else if byte == b'"' || byte == b'\'' {
            at += 1;
            while at < bytes.len() && bytes[at] != byte && bytes[at] != b'\n' {
                at += match bytes[at..] {
                    // A text may go on in the next line.
                    [b'\\', b'\r', b'\n', ..] => 3,
                    [b'\\', ..] => 2,
                    _ => 1,
                };
            }
            let end = at.min(bytes.len());
            found.push(Token::Text(code.get(start + 1..end).unwrap_or_default()));
            at = end + 1;
        } else if let Some(bracket) = long_bracket(&bytes[at..]) {
            let (end, next) = long_end(code, at + bracket, bracket);
            found.push(Token::Text(&code[at + bracket..end]));
            at = next;
        } else if byte.is_ascii_whitespace() {
            at += 1;
        } else {
            let two = code.get(at..at + 2);
            let sign = two.filter(|two| ["==", "~=", "..", "<=", ">=", "::"].contains(two));
            // Not ASCII: no sign of Lua's.
            let sign = sign.or_else(|| code.get(at..at + 1)).unwrap_or("?");
            found.push(Token::Sign(sign));
            at += if sign == "?" { 1 } else { sign.len() };
        }
        // A backslash before a letter of several bytes can end inside of it.
        while at < bytes.len() && !code.is_char_boundary(at) {
            at += 1;
        }
    }
    (found, comments, header)
}

pub fn read(code: &str) -> LuaFile {
    let (tokens, comments, header) = tokens(code);
    let mut file = LuaFile {
        header: comments[..header].to_string(),
        comments,
        ..LuaFile::default()
    };
    let word = |at: usize| match tokens.get(at) {
        Some(Token::Word(word)) => Some(*word),
        _ => None,
    };
    let sign = |at: usize| match tokens.get(at) {
        Some(Token::Sign(sign)) => *sign,
        _ => "",
    };
    let mut locals: BTreeSet<&str> = BTreeSet::new();
    let mut makes: BTreeSet<&str> = BTreeSet::new();
    // The brackets and blocks that are open: `{`, `(`, `[`, and for what `end` closes `f`, a
    // function, and `e`.
    let mut open: Vec<char> = Vec::new();
    let mut functions = 0;
    for (at, token) in tokens.iter().enumerate() {
        let before = at.checked_sub(1);
        let sign_before = before.map_or("", sign);
        match token {
            Token::Text(text) if text.len() <= LONGEST_TEXT => {
                file.texts.insert(text.to_string());
                let behind_bracket = sign_before == "(" && at >= 2;
                let caller = if behind_bracket {
                    at.checked_sub(2)
                } else {
                    before
                };
                let is_member = caller
                    .and_then(|c| c.checked_sub(1))
                    .is_some_and(|c| [".", ":"].contains(&sign(c)));
                if caller.and_then(word) == Some("require") && !is_member && sign(at + 1) != ".." {
                    file.loads.insert(text.to_string());
                }
            }
            Token::Text(_) => {}
            Token::Sign(bracket @ ("{" | "(" | "[")) => open.extend(bracket.chars()),
            Token::Sign("}" | ")" | "]") | Token::Word("end") => {
                functions -= usize::from(open.pop() == Some('f'));
            }
            Token::Sign("=") if open.last() != Some(&'{') => {
                let mut name = before;
                while let Some(at) = name {
                    let member = at.checked_sub(1).map_or("", sign);
                    match word(at) {
                        Some(made) if ![".", ":"].contains(&member) => makes.insert(made),
                        _ => break,
                    };
                    name = if member == "," {
                        at.checked_sub(2)
                    } else {
                        None
                    };
                }
            }
            Token::Sign(_) => {}
            Token::Word("do" | "if") => open.push('e'),
            Token::Word("function") => {
                open.push('f');
                functions += 1;
                let mut next = at + 1;
                if let Some(name) = word(next) {
                    if sign(next + 1) == "(" {
                        match before.and_then(word) {
                            Some("local") => locals.insert(name),
                            _ => makes.insert(name),
                        };
                    }
                    next += 1;
                    let parts = (0..MOST_NAMES)
                        .take_while(|part| [".", ":"].contains(&sign(next + 2 * part)));
                    next += 2 * parts.count();
                }
                for _ in 0..MOST_NAMES {
                    let Some(name) = word(next + 1) else { break };
                    locals.insert(name);
                    next += 2;
                    if sign(next) != "," {
                        break;
                    }
                }
            }
            Token::Word("local" | "for") => {
                for next in (at + 1..).step_by(2).take(MOST_NAMES) {
                    let Some(name) = word(next).filter(|name| *name != "function") else {
                        break;
                    };
                    locals.insert(name);
                    if sign(next + 1) != "," {
                        break;
                    }
                }
            }
            Token::Word("return") if open.is_empty() => {
                let name = word(at + 1)
                    .filter(|_| matches!(tokens.get(at + 2), None | Some(Token::Sign(";"))));
                file.returns = Some(name.map(str::to_string));
            }
            Token::Word(name) if ![".", ":"].contains(&sign_before) => {
                let next = sign(at + 1);
                let is_asked = ["and", "or", "then"].contains(&word(at + 1).unwrap_or_default())
                    || (["==", "~="].contains(&next) && word(at + 2) == Some("nil"));
                let is_word_of_lua = ["self", "nil", "true", "false", "return"].contains(name);
                if (is_asked || [".", ":", "["].contains(&next)) && !is_word_of_lua {
                    let used = file.uses.entry(name.to_string()).or_default();
                    used.is_asked |= is_asked;
                    used.at_once |= functions == 0;
                }
            }
            Token::Word(_) => {}
        }
    }
    file.uses.retain(|name, _| !locals.contains(name.as_str()));
    file.has_hooks = ["customEventHooks", "customCommandHooks"]
        .iter()
        .any(|hooks| tokens.contains(&Token::Word(hooks)));
    let made = makes.difference(&locals).map(|name| name.to_string());
    file.makes = made.collect();
    file
}
