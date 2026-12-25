//! A Lua file cut into its words, without running any of it.

/// What a file holds between its white space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Keywords are names too.
    Name,
    Number,
    /// In quotes.
    Text,
    /// In `[[` and `]]`, or with `=` between those.
    LongText,
    Symbol,
    Comment,
    LongComment,
}

#[derive(Debug, Clone, Copy)]
pub struct Token {
    pub kind: Kind,
    /// Bytes of the file.
    pub start: usize,
    pub end: usize,
    /// The lines on which it begins and ends.
    pub first_line: usize,
    pub last_line: usize,
}

/// The words of the file, or `None` if it is no Lua: a text or a comment has no end.
pub fn tokens(lua: &[u8]) -> Option<Vec<Token>> {
    let mut found = Vec::new();
    let mut line = 1;
    let mut at = if lua.starts_with(b"\xef\xbb\xbf") {
        3
    } else {
        0
    };
    // As Lua does, for files that can be run by themselves.
    if lua.get(at) == Some(&b'#') {
        at = end_of_line(lua, at);
    }
    while let Some(&byte) = lua.get(at) {
        if byte.is_ascii_whitespace() || byte == 0x0b {
            line += usize::from(byte == b'\n');
            at += 1;
            continue;
        }
        let (kind, end) = next(lua, at)?;
        let first_line = line;
        line += lua[at..end].iter().filter(|b| **b == b'\n').count();
        found.push(Token {
            kind,
            start: at,
            end,
            first_line,
            last_line: line,
        });
        at = end;
    }
    Some(found)
}

fn next(lua: &[u8], at: usize) -> Option<(Kind, usize)> {
    let rest = &lua[at..];
    let is_digit = |i: usize| rest.get(i).is_some_and(u8::is_ascii_digit);
    Some(match rest[0] {
        b'-' if rest.starts_with(b"--") => match long_opening(&rest[2..]) {
            Some(signs) => (Kind::LongComment, end_of_long(lua, at + 2, signs)?),
            None => (Kind::Comment, end_of_line(lua, at)),
        },
        b'[' => match long_opening(rest) {
            Some(signs) => (Kind::LongText, end_of_long(lua, at, signs)?),
            None if rest.get(1) == Some(&b'=') => return None,
            None => (Kind::Symbol, at + 1),
        },
        quote @ (b'"' | b'\'') => (Kind::Text, end_of_text(lua, at + 1, quote)?),
        b'.' if !is_digit(1) => {
            let dots = rest.iter().take(3).take_while(|b| **b == b'.').count();
            (Kind::Symbol, at + dots)
        }
        b'0'..=b'9' | b'.' => (Kind::Number, at + length_of_number(rest)),
        byte if is_in_name(byte) => {
            let length = rest.iter().take_while(|b| is_in_name(**b)).count();
            (Kind::Name, at + length)
        }
        _ => {
            const PAIRS: [&[u8]; 5] = [b"==", b"~=", b"<=", b">=", b"::"];
            let is_pair = PAIRS.iter().any(|pair| rest.starts_with(pair));
            (Kind::Symbol, at + 1 + usize::from(is_pair))
        }
    })
}

/// LuaJIT takes every byte above ASCII as a letter.
fn is_in_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// Takes in whatever Lua takes in, so that a number it would refuse is one word here too.
fn length_of_number(rest: &[u8]) -> usize {
    let is_hex = matches!(rest, [b'0', b'x' | b'X', ..]);
    let exponent = if is_hex { b'p' } else { b'e' };
    let mut length = 1;
    while let Some(&byte) = rest.get(length) {
        let is_sign =
            matches!(byte, b'+' | b'-') && rest[length - 1].to_ascii_lowercase() == exponent;
        if !(is_in_name(byte) || byte == b'.' || is_sign) {
            break;
        }
        length += 1;
    }
    length
}

fn end_of_line(lua: &[u8], at: usize) -> usize {
    let length = lua[at..].iter().position(|b| matches!(b, b'\n' | b'\r'));
    length.map_or(lua.len(), |length| at + length)
}

/// How many `=` are between the brackets that open a long text here, if any do.
fn long_opening(rest: &[u8]) -> Option<usize> {
    let after = rest.strip_prefix(b"[")?;
    let signs = after.iter().take_while(|b| **b == b'=').count();
    (after.get(signs) == Some(&b'[')).then_some(signs)
}

fn end_of_long(lua: &[u8], at: usize, signs: usize) -> Option<usize> {
    let mut closing = vec![b'='; signs + 2];
    closing[0] = b']';
    closing[signs + 1] = b']';
    let inside = at + signs + 2;
    let found = lua[inside..]
        .windows(closing.len())
        .position(|part| part == closing)?;
    Some(inside + found + closing.len())
}

fn end_of_text(lua: &[u8], mut at: usize, quote: u8) -> Option<usize> {
    loop {
        match *lua.get(at)? {
            byte if byte == quote => return Some(at + 1),
            b'\n' | b'\r' => return None,
            b'\\' => {
                // `\z` leaves out the white space after it, lines included.
                if lua.get(at + 1) == Some(&b'z') {
                    let skipped = lua[at + 2..].iter();
                    at += 2 + skipped.take_while(|b| b.is_ascii_whitespace()).count();
                    continue;
                }
                // A line break of two bytes is one.
                at += if lua[at..].starts_with(b"\\\r\n") || lua[at..].starts_with(b"\\\n\r") {
                    3
                } else {
                    2
                };
            }
            _ => at += 1,
        }
    }
}
