//! What a co-admin can set in the Lua of a script: assignments at the top level of a file
//! whose value is one number, one text, `true` or `false`.
//!
//! No Lua is run. What is not understood is not offered: every rule here is about when an
//! assignment is surely a setting.

use std::collections::HashMap;
use std::ops::Range;

use serde_json::{Number, Value};

use super::tokens::{tokens, Kind, Token};

/// No file of a script that people write is as large.
const LARGEST_FILE: usize = 1024 * 1024;
const LONGEST_EXPLANATION: usize = 600;
const LONGEST_NAME: usize = 200;
/// Whole numbers up to here are kept as they are by Lua, which counts in floating point.
pub const LARGEST_WHOLE: f64 = 9_007_199_254_740_992.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Constant {
    /// With its table: `config.price`.
    pub name: String,
    pub value: Value,
    /// What the version itself has.
    pub default: Value,
    pub explanation: Option<String>,
    /// Where the value is in the file, in bytes.
    place: Range<usize>,
}

/// The settings in one file, in its order. None in one that is no Lua. `own` has the version's
/// own values for the names that have another one in this file.
pub fn constants<'v>(lua: &[u8], own: impl Fn(&str) -> Option<&'v Value>) -> Vec<Constant> {
    let mut found = assignments(lua);
    for constant in &mut found {
        if let Some(own) = own(&constant.name) {
            constant.default = own.clone();
        }
    }
    let numbers: Vec<_> = found.iter().map(|c| c.default.as_f64()).collect();
    let mut at = 0;
    found.retain(|constant| {
        let beside = [usize::checked_sub(at, 1), Some(at + 1)];
        let beside = beside.map(|i| i.and_then(|i| *numbers.get(i)?));
        at += 1;
        !is_menu(constant, beside) && (constant.explanation.is_some() || is_configured(constant))
    });
    found
}

fn assignments(lua: &[u8]) -> Vec<Constant> {
    let found = File::read(lua).map(|file| file.assignments());
    found.unwrap_or_default()
}

/// The file with other values for some of its constants, each of the type it had. Nothing else
/// changes by a byte.
pub fn with_values(lua: &[u8], values: &[(&str, &Value)]) -> Result<Vec<u8>, String> {
    let before = assignments(lua);
    let mut changed = lua.to_vec();
    for constant in before.iter().rev() {
        let value = values.iter().find(|(name, _)| *name == constant.name);
        if let Some((_, value)) = value {
            let literal = literal(value, lua[constant.place.start])
                .ok_or_else(|| format!("{} cannot be set to that", constant.name))?;
            changed.splice(constant.place.clone(), literal.into_bytes());
        }
    }
    // A value is a stranger's text in a program. Whatever it holds, the file has to read as
    // it did but for that value.
    let expected = before.iter().map(|constant| {
        let value = values.iter().find(|(name, _)| *name == constant.name);
        (
            &constant.name,
            value.map_or(&constant.value, |(_, value)| *value),
        )
    });
    let after = assignments(&changed);
    let is_as_expected = after.len() == before.len()
        && after.iter().zip(expected).all(|(constant, (name, value))| {
            constant.name == *name && super::json::is_same(&constant.value, value)
        });
    let words = |lua: &[u8]| tokens(lua).map_or(0, |tokens| tokens.len());
    let signs = |constants: &[Constant]| {
        let is_negative = |c: &&Constant| c.value.as_f64().is_some_and(f64::is_sign_negative);
        constants.iter().filter(is_negative).count()
    };
    let is_whole = words(lua) + signs(&after) == words(&changed) + signs(&before);
    match is_as_expected && is_whole {
        true => Ok(changed),
        false => Err("The host could not write these values into the script".to_string()),
    }
}

/// `quote` is what the text had before, so that the file keeps its style.
fn literal(value: &Value, quote: u8) -> Option<String> {
    match value {
        Value::Bool(yes) => Some(yes.to_string()),
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => {
            let quote = if quote == b'\'' { '\'' } else { '"' };
            let mut literal = String::from(quote);
            for letter in text.chars() {
                match letter {
                    '\n' => literal.push_str("\\n"),
                    '\t' => literal.push_str("\\t"),
                    '\\' => literal.push_str("\\\\"),
                    c if c == quote => literal.extend(['\\', c]),
                    c if c.is_ascii_control() => {
                        literal.push_str(&format!("\\{:03}", u32::from(c)));
                    }
                    c => literal.push(c),
                }
            }
            literal.push(quote);
            Some(literal)
        }
        _ => None,
    }
}

/// The number that a menu or a dialog of a script has in TES3MP. Nothing gets better by
/// another one, and two of the same are taken for each other. Scripts number their menus one
/// after the other.
fn is_menu(constant: &Constant, beside: [Option<f64>; 2]) -> bool {
    let whole = constant
        .default
        .as_f64()
        .filter(|n| n.fract() == 0.0 && *n >= 1000.0);
    let Some(number) = whole else {
        return false;
    };
    let name = constant.name.rsplit('.').next().unwrap_or_default();
    let in_small = name.to_ascii_lowercase();
    let is_named_so = in_small.contains("gui") || in_small.contains("menu");
    let is_number_of_something = ["Id", "ID", "_id"].iter().any(|end| name.ends_with(end));
    let is_in_a_row = beside
        .iter()
        .flatten()
        .any(|other| (other - number).abs() == 1.0);
    is_named_so || is_number_of_something || is_in_a_row
}

/// Whether it lies in a table that is called a configuration. Without a comment, only that
/// tells a setting from what a script keeps for itself.
fn is_configured(constant: &Constant) -> bool {
    let tables = constant.name.rsplit_once('.').map(|(tables, _)| tables);
    let tables = tables.unwrap_or_default().to_ascii_lowercase();
    ["config", "setting", "option"]
        .iter()
        .any(|word| tables.contains(word))
}

struct File<'a> {
    lua: &'a [u8],
    /// Without the comments.
    words: Vec<Token>,
    comments: Vec<Token>,
    /// For each word: how many blocks and brackets are open before it.
    depth: Vec<usize>,
    /// For each closing bracket, its opening one.
    opened_at: Vec<usize>,
    /// Every name that the file gives a value, with how often, and the word where that begins
    /// for the last time.
    assigned: HashMap<String, (usize, usize)>,
}

impl<'a> File<'a> {
    fn read(lua: &'a [u8]) -> Option<Self> {
        if lua.len() > LARGEST_FILE {
            return None;
        }
        let is_comment = |t: &Token| matches!(t.kind, Kind::Comment | Kind::LongComment);
        let (comments, words): (Vec<_>, Vec<_>) = tokens(lua)?.into_iter().partition(is_comment);
        let mut file = File {
            lua,
            depth: Vec::with_capacity(words.len()),
            opened_at: vec![0; words.len()],
            words,
            comments,
            assigned: HashMap::new(),
        };
        // `b` for a block that ends with `end` or `until`.
        let mut open: Vec<(u8, usize)> = Vec::new();
        for at in 0..file.words.len() {
            file.depth.push(open.len());
            let closes = match file.word(at) {
                b"function" | b"if" | b"do" | b"repeat" => {
                    open.push((b'b', at));
                    None
                }
                [bracket @ (b'(' | b'[' | b'{')] => {
                    open.push((*bracket, at));
                    None
                }
                b"end" | b"until" => Some(b'b'),
                b")" => Some(b'('),
                b"]" => Some(b'['),
                b"}" => Some(b'{'),
                b"=" if open.last().is_none_or(|(kind, _)| *kind == b'b') => {
                    file.note_assigned(at);
                    None
                }
                _ => None,
            };
            if let Some(kind) = closes {
                let (_, opened_at) = open.pop().filter(|(opened, _)| *opened == kind)?;
                file.opened_at[at] = opened_at;
            }
            if file.word(at) == b"function" {
                file.note_function(at + 1);
            }
        }
        open.is_empty().then_some(file)
    }

    /// Empty behind the last one. A text is what it is in the file, with its quotes.
    fn word(&self, at: usize) -> &'a [u8] {
        let token = self.words.get(at);
        token.map_or(b"", |token| &self.lua[token.start..token.end])
    }

    fn is_name(&self, at: usize) -> bool {
        self.words.get(at).is_some_and(|t| t.kind == Kind::Name)
    }

    /// The names joined by dots that begin at a word, and the first word behind them.
    fn name_from(&self, mut at: usize) -> Option<(String, usize)> {
        let mut name = String::new();
        loop {
            let part = std::str::from_utf8(self.word(at)).ok()?;
            let is_long = name.len() + part.len() > LONGEST_NAME;
            if !self.is_name(at) || !part.is_ascii() || is_keyword(part) || is_long {
                return None;
            }
            name.push_str(part);
            at += 1;
            if self.word(at) != b"." {
                return Some((name, at));
            }
            name.push('.');
            at += 1;
        }
    }

    fn note(&mut self, name: String, at: usize) {
        let (times, last) = self.assigned.entry(name).or_default();
        *times += 1;
        *last = at.max(*last);
    }

    fn note_function(&mut self, at: usize) {
        // With a colon it is a function in the table of that name.
        let name = self.name_from(at);
        if let Some((name, _)) = name.filter(|(_, behind)| self.word(*behind) != b":") {
            self.note(name, at);
        }
    }

    /// Goes back from a `=` over all that gets a value there: `a, b.c, d[1].e = …`.
    fn note_assigned(&mut self, sign: usize) {
        let mut at = sign;
        loop {
            // Behind each `at` is one variable. This finds where it begins.
            let mut is_plain = true;
            loop {
                let Some(before) = at.checked_sub(1) else {
                    return;
                };
                match self.word(before) {
                    b"]" | b")" | b"}" => {
                        is_plain = false;
                        at = self.opened_at[before];
                        let goes_on = at.checked_sub(1).is_some_and(|i| {
                            self.is_name(i) || matches!(self.word(i), b"]" | b")")
                        });
                        if !goes_on {
                            break;
                        }
                    }
                    _ if self.is_name(before) => {
                        at = before;
                        match at.checked_sub(1).map(|i| self.word(i)) {
                            Some(b"." | b":") => at -= 1,
                            _ => break,
                        }
                    }
                    _ => return,
                }
            }
            if let (true, Some((name, _))) = (is_plain, self.name_from(at)) {
                self.note(name, at);
            }
            match at.checked_sub(1).map(|i| self.word(i)) {
                Some(b",") => at -= 1,
                _ => return,
            }
        }
    }

    fn assignments(&self) -> Vec<Constant> {
        let mut found = Vec::new();
        for at in 0..self.words.len() {
            if self.depth[at] == 0 {
                found.extend(self.constant_from(at));
            }
        }
        found
    }

    fn constant_from(&self, at: usize) -> Option<Constant> {
        let before = at.checked_sub(1);
        let is_local = before.is_some_and(|i| self.word(i) == b"local");
        if !is_local && before.is_some_and(|i| !self.can_end_a_statement(i)) {
            return None;
        }
        let (name, sign) = self.name_from(at)?;
        if self.word(sign) != b"=" || (is_local && name.contains('.')) {
            return None;
        }
        // What gets a value elsewhere too is no constant, and neither is what lies in a table
        // that is made anew.
        if self.assigned.get(&name).is_none_or(|(times, _)| *times > 1) {
            return None;
        }
        let mut tables = name.match_indices('.').map(|(end, _)| &name[..end]);
        if tables.any(|table| self.assigned.get(table).is_some_and(|(_, last)| *last > at)) {
            return None;
        }
        let (value, last) = self.value_from(sign + 1)?;
        let mut behind = last + 1;
        let next = self.word(behind);
        let goes_on = matches!(next, b"and" | b"or");
        if !(next.is_empty() || next == b";" || (self.is_name(behind) && !goes_on)) {
            return None;
        }
        if next == b";" {
            behind += 1;
        }
        let first = if is_local { at - 1 } else { at };
        Some(Constant {
            name,
            default: value.clone(),
            value,
            explanation: self.explanation(first, last, behind),
            place: self.words[sign + 1].start..self.words[last].end,
        })
    }

    /// Whether a new statement can begin behind this word.
    fn can_end_a_statement(&self, at: usize) -> bool {
        let word = self.word(at);
        match self.words[at].kind {
            Kind::Number | Kind::Text | Kind::LongText => true,
            Kind::Name => {
                let ends = matches!(word, b"end" | b"nil" | b"true" | b"false" | b"break");
                ends || !std::str::from_utf8(word).is_ok_and(is_keyword)
            }
            _ => matches!(word, b";" | b")" | b"]" | b"}" | b"..."),
        }
    }

    /// The one value that begins at a word, and its last word.
    fn value_from(&self, at: usize) -> Option<(Value, usize)> {
        let token = self.words.get(at)?;
        let word = self.word(at);
        match (token.kind, word) {
            (Kind::Name, b"true") => Some((Value::Bool(true), at)),
            (Kind::Name, b"false") => Some((Value::Bool(false), at)),
            (Kind::Number, _) => Some((number(word, false)?, at)),
            (Kind::Symbol, b"-") => {
                let next = self.words.get(at + 1)?;
                let is_number = next.kind == Kind::Number && next.start == token.end;
                let value = is_number.then(|| number(self.word(at + 1), true))??;
                Some((value, at + 1))
            }
            (Kind::Text, _) => Some((Value::String(text(word)?), at)),
            _ => None,
        }
    }

    /// The comment right above the statement, then the one behind it on its line.
    fn explanation(&self, first: usize, last: usize, behind: usize) -> Option<String> {
        let mut lines: Vec<&[u8]> = Vec::new();
        let line = self.words[first].first_line;
        let begins_line = |at: usize| {
            at.checked_sub(1)
                .is_none_or(|i| self.words[i].last_line < self.words[at].first_line)
        };
        let until = self
            .comments
            .partition_point(|c| c.start < self.words[first].start);
        if begins_line(first) {
            let mut above = line;
            for at in (0..until).rev() {
                let comment = self.comments[at];
                let word = self.words.partition_point(|w| w.start < comment.start);
                let is_alone = word
                    .checked_sub(1)
                    .is_none_or(|i| self.words[i].last_line < comment.first_line);
                if comment.last_line + 1 != above || !is_alone {
                    break;
                }
                above = comment.first_line;
                lines.push(&self.lua[comment.start..comment.end]);
            }
        }
        lines.reverse();
        let end = self.words[last].end;
        let next = self.comments.partition_point(|c| c.start < end);
        if let Some(comment) = self.comments.get(next) {
            let is_first = self
                .words
                .get(behind)
                .is_none_or(|word| word.start > comment.start);
            if comment.first_line == self.words[last].last_line && is_first {
                lines.push(&self.lua[comment.start..comment.end]);
            }
        }
        let words: Vec<_> = lines.into_iter().map(comment_words).collect();
        let whole = words.join(" ").trim().to_string();
        let short = match whole.char_indices().nth(LONGEST_EXPLANATION) {
            Some((end, _)) => format!("{}…", whole[..end].trim_end()),
            None => whole,
        };
        (!short.is_empty()).then_some(short)
    }
}

/// What a comment says, on one line and without its frame of `-`, `[` and `=`.
fn comment_words(comment: &[u8]) -> String {
    let comment = String::from_utf8_lossy(comment);
    let is_frame = |c: char| matches!(c, '-' | '[' | ']' | '=') || c.is_whitespace();
    let is_long = comment.starts_with("--[[") || comment.starts_with("--[=");
    let text = match is_long {
        true => comment.trim_matches(is_frame),
        false => comment.trim_start_matches(is_frame),
    };
    let is_line = |c: char| matches!(c, '-' | '=' | '*' | '#');
    let words = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty() && !(word.len() > 2 && word.chars().all(is_line)));
    words.collect::<Vec<_>>().join(" ")
}

fn is_keyword(word: &str) -> bool {
    const WORDS: [&str; 22] = [
        "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if",
        "in", "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
    ];
    WORDS.contains(&word)
}

/// `None` for the numbers that only LuaJIT has, and for what is none.
fn number(word: &[u8], is_negative: bool) -> Option<Value> {
    let word = std::str::from_utf8(word).ok()?;
    let hex = word
        .strip_prefix("0x")
        .or_else(|| word.strip_prefix("0X"))
        .filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()));
    let number = match hex {
        Some(digits) => u64::from_str_radix(digits, 16).ok()? as f64,
        // Rust also reads "inf" and "nan" as numbers, which begin with a letter.
        None => word.parse::<f64>().ok()?,
    };
    json_number(if is_negative { -number } else { number }).map(Value::Number)
}

/// Whole where it is whole, so that 5 is not shown as 5.0.
pub fn json_number(number: f64) -> Option<Number> {
    match number.fract() == 0.0 && number.abs() <= LARGEST_WHOLE {
        true => Some(Number::from(number as i64)),
        false => Number::from_f64(number),
    }
}

/// What a text in quotes says. `None` for one that is not UTF-8 or that LuaJIT refuses.
fn text(word: &[u8]) -> Option<String> {
    let inside = &word[1..word.len() - 1];
    let mut said = Vec::with_capacity(inside.len());
    let mut at = 0;
    while let Some(&byte) = inside.get(at) {
        at += 1;
        if byte != b'\\' {
            said.push(byte);
            continue;
        }
        let escaped = *inside.get(at)?;
        at += 1;
        said.push(match escaped {
            b'a' => 0x07,
            b'b' => 0x08,
            b'f' => 0x0c,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 0x0b,
            b'\\' | b'"' | b'\'' => escaped,
            b'0'..=b'9' => {
                let digits = inside[at - 1..].iter().take(3);
                let digits = digits.take_while(|b| b.is_ascii_digit()).count();
                let code = std::str::from_utf8(&inside[at - 1..at - 1 + digits]).ok()?;
                at += digits - 1;
                code.parse().ok()?
            }
            b'x' => {
                let code = std::str::from_utf8(inside.get(at..at + 2)?).ok()?;
                at += 2;
                let is_hex = code.bytes().all(|b| b.is_ascii_hexdigit());
                is_hex.then(|| u8::from_str_radix(code, 16).ok())??
            }
            // `\z`, `\u{…}` and a line break are offered to nobody.
            _ => return None,
        });
    }
    String::from_utf8(said).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn offered(lua: &str) -> Vec<(String, Value)> {
        let found = constants(lua.as_bytes(), |_| None);
        found.into_iter().map(|c| (c.name, c.value)).collect()
    }

    fn names(lua: &str) -> Vec<String> {
        offered(lua).into_iter().map(|(name, _)| name).collect()
    }

    fn explanation(lua: &str) -> Option<String> {
        constants(lua.as_bytes(), |_| None).remove(0).explanation
    }

    #[test]
    fn numbers_texts_and_switches_at_the_top_level_are_found() {
        let lua = r#"#!/usr/bin/lua
            local shop, config = {}, {}
            local seconds = 300 -- a
            shop.near = -0.5; -- b
            shop.hex = 0xFF -- c
            shop.on = true --[[ d ]] shop.off = false -- e
            shop.said = "a\"b\\\65\n" -- f
            config.silent = 'é'
            function shop.go() local inner = 5 -- g
            end
            return shop"#;
        assert_eq!(
            offered(lua),
            [
                ("seconds".into(), json!(300)),
                ("shop.near".into(), json!(-0.5)),
                ("shop.hex".into(), json!(255)),
                ("shop.on".into(), json!(true)),
                ("shop.off".into(), json!(false)),
                ("shop.said".into(), json!("a\"b\\A\n")),
                ("config.silent".into(), json!("é")),
            ]
        );
    }

    /// Each is a value that is more, less or something else than it looks like.
    #[test]
    fn what_is_no_single_value_is_not_offered() {
        for lua in [
            "x = 5 + 1 -- a",
            "x = 5 or 6 -- a",
            "x = 5\n + y -- a",
            "x = 'a' .. 'b' -- a",
            "x = 'a':rep(3) -- a",
            "x = - 5 -- a",
            "x = not true -- a",
            "x = {5} -- a",
            "x = 5, 6 -- a",
            "x, y = 5, 6 -- a",
            "y, x = 5 -- a",
            "x = 5LL -- a",
            "x = [[a]] -- a",
            "x = '\\q' -- a",
            "x = '\\255' -- a",
            "x[1] = 5 -- a",
            "f().x = 5 -- a",
            "t[1].x = 5 -- a",
            "t = {x = 5 -- a\n}",
            "t = {f = function() x = 5 -- a\n end}",
            "if y then x = 5 -- a\n end",
            "for x = 5, 6 do end -- a",
            "repeat x = 5 -- a\n until y",
            "do x = 5 -- a\n end",
            "--[[ x = 5 -- a\n]]",
            "--[==[ ]] x = 5 -- a\n]==]",
            "y = [=[ ]]\n x = 5 -- a\n]=]",
            "y = '\\\nx = 5 -- a\\\n'",
            // No Lua, so that nobody knows what it is.
            "x = 5 -- a\n end",
            "x = 5 -- a\n if y then",
            "x = 5 -- a\n y = 'b",
            "x = 5 -- a\n y = 'b\nz = c'",
            "x = 5 -- a\n --[[ b",
            "x = 5 -- a\n y = (1]",
        ] {
            assert_eq!(names(lua), [""; 0], "{lua}");
            // One that needs no comment to be offered.
            let lua = lua.replace('x', "config.x");
            assert_eq!(names(&lua), [""; 0], "{lua}");
        }
    }

    #[test]
    fn what_gets_a_value_elsewhere_too_is_no_constant() {
        for elsewhere in [
            "x.y = 6",
            "function f() x.y = 6 end",
            "x = {}",
            "a, x.y = 1, 2",
            "a[f(1)].b, x.y, c = 1, 2, 3",
            "function x.y() end",
            "function f() x = nil end",
        ] {
            let lua = format!("x.y = 5 -- a\n{elsewhere}");
            assert_eq!(names(&lua), [""; 0], "{elsewhere}");
        }
        for elsewhere in [
            "z.x.y = 6",
            "t = {x = 6}",
            "function x:z() end",
            "y = 1",
            "a = x.y == 6",
        ] {
            let lua = format!("x = {{}}\nx.y = 5 -- a\n{elsewhere}");
            assert_eq!(names(&lua), ["x.y"], "{elsewhere}");
        }
    }

    #[test]
    fn without_a_comment_only_a_configuration_is_offered() {
        let lua =
            "local hasRun = false\nshop.count = 1\nscriptConfig.price = 5\nshop.config.on = true";
        assert_eq!(names(lua), ["scriptConfig.price", "shop.config.on"]);
    }

    /// Neither with a comment nor without.
    #[test]
    fn numbers_of_menus_are_not_offered() {
        let lua = "config.MainGUI = 5500 -- a\nconfig.other = 5501\nconfig.warpId = 31360\n\
                   config.seconds = 7200\nconfig.useMenu = true";
        assert_eq!(names(lua), ["config.seconds", "config.useMenu"]);
        // The version's own values tell, not those that a co-admin has set.
        let own = json!(5);
        let of = |own| constants(b"config.guiRows = 1000\nconfig.b = 1001", move |_| own);
        assert_eq!(of(None).len(), 0);
        assert_eq!(of(Some(&own)).len(), 2);
    }

    #[test]
    fn the_comment_above_and_the_one_behind_explain_it() {
        assert_eq!(explanation("x = 5 -- Seconds.").unwrap(), "Seconds.");
        let block = "x = 1\n\n-- ------\n-- How long\n--\twait. --\nlocal x2 = 5 --[[ Seconds. ]]";
        assert_eq!(explanation(block).unwrap(), "How long wait. -- Seconds.");
        let long = "--[==[\n  How\n  long\n--]==]\nx = 5";
        assert_eq!(explanation(long).unwrap(), "How long");
        // Neither of these is about it.
        for lua in [
            "config.x = 5\n-- a",
            "-- a\n\nconfig.x = 5",
            "y() -- a\nconfig.x = 5",
            "config.x = 5 y = 6 -- a",
        ] {
            assert_eq!(explanation(lua), None, "{lua}");
        }
    }

    /// The text of a co-admin who wants to write Lua.
    #[test]
    fn a_value_stays_one_literal_and_the_rest_as_it_was() {
        let before = b"-- a\r\nx = 'b' -- c\r\n\tlocal\ty=5--d\r\nz = \"\" -- \xe9";
        for text in [
            "' os.exit() --",
            "\\' .. os.exit() .. \\'",
            "\\",
            "\\\\'",
            "]]",
            "--[[",
            "\n",
            "\r\n",
            "\0",
            "\u{1b}7",
            "\\065",
            "\u{2028}é",
            "$(x) %s \"",
        ] {
            let value = json!(text);
            let values = [("x", &value), ("z", &value), ("y", &json!(-1.5e-9))];
            let after = with_values(before, &values).unwrap();
            let read = constants(&after, |_| None);
            assert_eq!([&read[0].value, &read[2].value], [&value, &value]);
            assert_eq!(read[1].value, json!(-1.5e-9));
            // With the old values in their places it is the old file.
            let mut undone = after.clone();
            for (constant, old) in read.iter().zip(["'b'", "5", "\"\""]).rev() {
                undone.splice(constant.place.clone(), old.bytes());
            }
            assert_eq!(undone, before, "{text}");
        }
    }

    #[test]
    fn long_nonsense_ends() {
        for part in ["(", "x.", "x,", "[=", "\"\\", "--[[", "x=", "a[1].", "end "] {
            let lua = part.repeat(100_000);
            assert_eq!(names(&lua), [""; 0], "{part}");
        }
        assert_eq!(
            names(&format!("{}x = 1 -- a", "x.".repeat(400_000))),
            [""; 0]
        );
        assert_eq!(names(&"x = 1 -- a\n".repeat(20_000)), [""; 0]);
    }
}
