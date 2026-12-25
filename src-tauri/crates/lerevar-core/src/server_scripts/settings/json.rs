//! The settings file that a script keeps through DataManager,
//! `server/data/custom/__config_<name>.json`.
//!
//! A script takes the file as it finds it and adds nothing that is missing. So a new version
//! gets its own defaults with what differs here from those of the version before.

use std::collections::HashSet;

use serde_json::{Map, Number, Value};

use super::constants::json_number;

pub const LARGEST_FILE: usize = 1024 * 1024;
const DEEPEST: usize = 32;
/// Numbers, texts and switches in one file, those in lists included.
const MOST_VALUES: usize = 20_000;

/// What such a file says, as TES3MP reads it. `None` for what the script would not get
/// anything from either, and for what is larger than any settings are.
pub fn read(file: &[u8]) -> Option<Value> {
    if file.len() > LARGEST_FILE {
        return None;
    }
    let mut text = std::str::from_utf8(file).ok()?;
    // TES3MP allows for lines of comment above.
    if text.starts_with("//") {
        text = &text[text.find("\n{").or_else(|| text.find("\n["))?..];
    }
    let mut value = serde_json::from_str(text).ok()?;
    let mut values = 0;
    let is_bounded = drop_nulls(&mut value, 0, &mut values) && values <= MOST_VALUES;
    (is_bounded && is_table(&value)).then_some(value)
}

/// Lua has no `null` in a table: what is that is not there.
fn drop_nulls(value: &mut Value, depth: usize, values: &mut usize) -> bool {
    *values += 1;
    match value {
        Value::Object(map) => {
            map.retain(|_, value| !value.is_null());
            depth < DEEPEST && map.values_mut().all(|v| drop_nulls(v, depth + 1, values))
        }
        Value::Array(list) => {
            list.retain(|value| !value.is_null());
            depth < DEEPEST && list.iter_mut().all(|v| drop_nulls(v, depth + 1, values))
        }
        _ => true,
    }
}

/// As DataManager writes it. It writes the file at every start, in an order that Lua makes up.
pub fn write(value: &Value) -> Vec<u8> {
    let mut text = String::new();
    write_value(value, 0, &mut text);
    text.into_bytes()
}

fn write_value(value: &Value, level: usize, text: &mut String) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            text.push('{');
            for (at, (key, value)) in map.iter().enumerate() {
                text.push_str(if at == 0 { "\n" } else { ",\n" });
                text.push_str(&"  ".repeat(level + 1));
                write_text(key, text);
                text.push(':');
                write_value(value, level + 1, text);
            }
            text.push('\n');
            text.push_str(&"  ".repeat(level));
            text.push('}');
        }
        // A table with nothing in it is a list to DataManager.
        Value::Object(_) => text.push_str("[]"),
        Value::Array(list) => {
            text.push('[');
            for (at, value) in list.iter().enumerate() {
                if at > 0 {
                    text.push(',');
                }
                write_value(value, level + 1, text);
            }
            text.push(']');
        }
        Value::String(said) => write_text(said, text),
        Value::Number(number) => text.push_str(&as_lua_writes(number)),
        Value::Bool(_) | Value::Null => text.push_str(&value.to_string()),
    }
}

fn write_text(said: &str, text: &mut String) {
    text.push('"');
    for letter in said.chars() {
        match letter {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\u{8}' => text.push_str("\\b"),
            '\u{c}' => text.push_str("\\f"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            '\0'..='\u{1f}'
            | '\u{7f}'..='\u{9f}'
            | '\u{ad}'
            | '\u{600}'..='\u{604}'
            | '\u{70f}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{200c}'..='\u{200f}'
            | '\u{2028}'..='\u{202f}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff0}'..='\u{ffff}' => {
                text.push_str(&format!("\\u{:04x}", u32::from(letter)));
            }
            _ => text.push(letter),
        }
    }
    text.push('"');
}

/// `%.14g` in C.
fn as_lua_writes(number: &Number) -> String {
    let number = number.as_f64().unwrap_or_default();
    let in_powers = format!("{number:.13e}");
    let (digits, power) = in_powers.split_once('e').unwrap_or((&in_powers, "0"));
    let power: i32 = power.parse().unwrap_or(0);
    let without_zeros = |digits: &str| match digits.contains('.') {
        true => digits
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string(),
        false => digits.to_string(),
    };
    if (-4..14).contains(&power) {
        let behind_the_point = usize::try_from(13 - power).unwrap_or(0);
        without_zeros(&format!("{number:.behind_the_point$}"))
    } else {
        let sign = if power < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", without_zeros(digits), power.abs())
    }
}

fn is_table(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

/// Lua has one kind of table, and an empty one is written as a list.
fn as_map(value: &Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(map) => Some(map.clone()),
        Value::Array(list) if list.is_empty() => Some(Map::new()),
        _ => None,
    }
}

fn as_list(value: &Value) -> Option<&[Value]> {
    match value {
        Value::Array(list) => Some(list),
        Value::Object(map) if map.is_empty() => Some(&[]),
        _ => None,
    }
}

/// Whether Lua has the same in both. The order of a table is no difference.
pub fn is_same(one: &Value, other: &Value) -> bool {
    match (one, other) {
        (Value::Number(one), Value::Number(other)) => as_lua_writes(one) == as_lua_writes(other),
        (Value::Array(one), Value::Array(other)) => {
            one.len() == other.len() && one.iter().zip(other).all(|(a, b)| is_same(a, b))
        }
        (Value::Object(one), Value::Object(other)) => {
            one.len() == other.len()
                && one
                    .iter()
                    .all(|(key, a)| other.get(key).is_some_and(|b| is_same(a, b)))
        }
        _ if is_table(one) && is_table(other) => is_empty(one) && is_empty(other),
        _ => one == other,
    }
}

fn is_empty(table: &Value) -> bool {
    as_list(table).is_some_and(<[Value]>::is_empty)
}

/// Whether a script that reads `model` finds in `value` all that it looks for.
fn has_shape_of(value: &Value, model: &Value) -> bool {
    match (value, model) {
        (Value::Object(value), Value::Object(model)) => model.iter().all(|(key, model)| {
            let value = value.get(key);
            value.is_some_and(|value| has_shape_of(value, model))
        }),
        _ if is_table(value) && is_table(model) => {
            as_list(value).is_some() == as_list(model).is_some()
        }
        _ => is_same_type(value, model),
    }
}

pub fn is_same_type(one: &Value, other: &Value) -> bool {
    matches!(
        (one, other),
        (Value::Bool(_), Value::Bool(_))
            | (Value::Number(_), Value::Number(_))
            | (Value::String(_), Value::String(_))
    )
}

/// `new`, the defaults of a version, with what differs in the server's file from the defaults
/// of the version that it was made by. Those are `None` if nobody knows them; then every
/// difference counts. What could not be kept is named by its JSON pointer.
///
/// What the server's file has comes in its order, and what is new behind that.
pub fn merged(new: &Value, before: Option<&Value>, server: &Value) -> (Value, Vec<String>) {
    let mut dropped = Vec::new();
    let merged = merge(new, before, server, "", &mut dropped);
    (merged, dropped)
}

fn merge(
    new: &Value,
    before: Option<&Value>,
    server: &Value,
    way: &str,
    dropped: &mut Vec<String>,
) -> Value {
    let is_untouched = before.is_some_and(|before| is_same(before, server));
    if let (Value::Object(_), Some(there)) | (Value::Array(_), Some(there)) = (new, as_map(server))
    {
        if let Some(new) = as_map(new) {
            return merge_maps(new, before.and_then(as_map), there, way, dropped);
        }
    }
    if is_untouched {
        return new.clone();
    }
    if let (Some(ours), Some(theirs)) = (as_list(new), as_list(server)) {
        // A list whose items stayed where they were is changed item by item.
        let old = before
            .and_then(as_list)
            .filter(|old| old.len() == theirs.len());
        if let Some(old) = old.filter(|old| old.len() == ours.len() && ours.iter().any(is_table)) {
            let items = ours.iter().zip(old).zip(theirs).enumerate();
            let items = items.map(|(at, ((new, old), server))| {
                merge(new, Some(old), server, &format!("{way}/{at}"), dropped)
            });
            return Value::Array(items.collect());
        }
        let fits = |item: &Value| ours.is_empty() || ours.iter().any(|new| has_shape_of(item, new));
        if theirs.iter().all(fits) {
            return server.clone();
        }
    } else if is_same_type(new, server) {
        return server.clone();
    }
    dropped.push(way.to_string());
    new.clone()
}

fn merge_maps(
    new: Map<String, Value>,
    before: Option<Map<String, Value>>,
    server: Map<String, Value>,
    way: &str,
    dropped: &mut Vec<String>,
) -> Value {
    let mut merged = Map::new();
    for (key, value) in &server {
        let way = format!("{way}/{}", escaped(key));
        let old = before.as_ref().and_then(|before| before.get(key));
        match (new.get(key), old) {
            (Some(new), old) => {
                merged.insert(key.clone(), merge(new, old, value, &way, dropped));
            }
            // Nobody misses what was never changed.
            (None, Some(old)) if is_same(old, value) => {}
            (None, Some(_)) => dropped.push(way),
            // Somebody has added it here, as a plant to a list of plants.
            (None, None) => {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    for (key, value) in new {
        if merged.contains_key(&key) {
            continue;
        }
        // Somebody has taken it out here. A script may fail without it.
        if before
            .as_ref()
            .is_some_and(|before| before.contains_key(&key))
        {
            dropped.push(format!("{way}/{}", escaped(&key)));
        }
        merged.insert(key, value);
    }
    Value::Object(merged)
}

fn escaped(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// All that a co-admin can set in such a file, each by its JSON pointer: the numbers, texts
/// and switches, and the lists that have nothing but those.
pub fn entries(value: &Value) -> Vec<(String, &Value)> {
    let mut found = Vec::new();
    collect(value, String::new(), &mut found);
    found
}

fn collect<'v>(value: &'v Value, way: String, found: &mut Vec<(String, &'v Value)>) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, value) in map {
                collect(value, format!("{way}/{}", escaped(key)), found);
            }
        }
        Value::Array(list) if list.iter().any(is_table) => {
            for (at, value) in list.iter().enumerate() {
                collect(value, format!("{way}/{at}"), found);
            }
        }
        // The file itself, with nothing in it.
        _ if way.is_empty() => {}
        _ => found.push((way, value)),
    }
}

/// By the names on the way there, numbers as numbers. So what is in one table stays together.
pub fn place_in_order(way: &str) -> Vec<(u64, String)> {
    let place = |name: &str| (name.parse().unwrap_or(u64::MAX), name.to_string());
    way.split('/').map(place).collect()
}

/// The one of [`entries`] that is called `way`.
pub fn entry<'v>(value: &'v Value, way: &str) -> Option<&'v Value> {
    let has_tables = |list: &Value| {
        let list = list.as_array();
        list.is_none_or(|list| list.iter().any(is_table))
    };
    let (table, _) = way.rsplit_once('/')?;
    let is_entry = |v: &&Value| !is_table(v) || is_empty(v) || !has_tables(v);
    value.pointer(table).filter(|table| has_tables(table))?;
    value.pointer(way).filter(is_entry)
}

/// Whether the entry `now` may become `to`: the same type, or a list of what is in it.
pub fn may_become(now: &Value, default: Option<&Value>, to: &Value) -> bool {
    let (Some(now), Value::Array(to)) = (as_list(now), to) else {
        return is_same_type(now, to);
    };
    let default = default.and_then(as_list).unwrap_or_default();
    let models: Vec<_> = now.iter().chain(default).collect();
    to.iter().all(|item| match models.is_empty() {
        // Nobody can tell of what a list with nothing in it is. Most are names.
        true => item.is_string(),
        false => models.iter().any(|model| is_same_type(model, item)),
    })
}

/// Sets an entry, or takes one out that the version itself does not have.
pub fn set(value: &mut Value, way: &str, to: Option<Value>) {
    if let Some(to) = to {
        if let Some(entry) = value.pointer_mut(way) {
            *entry = to;
        }
        return;
    }
    let Some((table, key)) = way.rsplit_once('/') else {
        return;
    };
    if let Some(Value::Object(map)) = value.pointer_mut(table) {
        // `remove` would put the last one in its place.
        map.shift_remove(&key.replace("~1", "/").replace("~0", "~"));
    }
}

/// Numbers as a script would get them, so that 5.0 is written as 5.
pub fn tidied(value: &Value) -> Value {
    match value {
        Value::Number(number) => number
            .as_f64()
            .and_then(json_number)
            .map_or_else(|| value.clone(), Value::Number),
        Value::Array(list) => Value::Array(list.iter().map(tidied).collect()),
        _ => value.clone(),
    }
}

/// The ways that are named, each once.
pub fn without_doubles(ways: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ways.into_iter()
        .filter(|way| seen.insert(way.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(new: Value, before: Option<Value>, server: Value, expected: Value, lost: &[&str]) {
        let (merged, dropped) = merged(&new, before.as_ref(), &server);
        assert!(is_same(&merged, &expected), "{merged} is not {expected}");
        assert_eq!(dropped, lost);
    }

    #[test]
    fn what_differs_from_the_old_defaults_stays_and_the_rest_is_new() {
        check(
            json!({"a": 10, "b": 20, "new": {"x": 1}, "deep": {"c": 3, "d": 5}}),
            Some(json!({"a": 1, "b": 2, "old": 3, "deep": {"c": 3, "d": 4}})),
            json!({"a": 1.0, "b": 7, "old": 3, "deep": {"d": 4, "c": 9}}),
            json!({"a": 10, "b": 7, "new": {"x": 1}, "deep": {"c": 9, "d": 5}}),
            &[],
        );
    }

    #[test]
    fn what_has_no_place_any_more_is_named() {
        check(
            json!({"a": "text", "b": {"c": 1}, "d/e": {"f": 1}, "back": 1}),
            Some(json!({"a": 1, "b": 1, "gone": 1, "d/e": {"g": 1}, "back": 1})),
            json!({"a": 2, "b": 2, "gone": 2, "d/e": {"g": 2}}),
            json!({"a": "text", "b": {"c": 1}, "d/e": {"f": 1}, "back": 1}),
            &["/a", "/b", "/gone", "/d~1e/g", "/back"],
        );
    }

    #[test]
    fn without_the_old_defaults_all_that_fits_stays() {
        check(
            json!({"a": 1, "b": 2, "c": true}),
            None,
            json!({"a": 5, "c": 0, "mine": 1}),
            json!({"a": 5, "mine": 1, "b": 2, "c": true}),
            &["/c"],
        );
    }

    /// Lua has no two kinds of empty tables, and DataManager writes `[]`.
    #[test]
    fn a_table_that_was_empty_can_be_filled() {
        let empty = json!({"plants": []});
        let filled = json!({"plants": {"rose": {"amount": 3}}});
        check(
            empty.clone(),
            Some(empty.clone()),
            filled.clone(),
            filled.clone(),
            &[],
        );
        check(
            filled.clone(),
            Some(empty.clone()),
            empty.clone(),
            filled,
            &[],
        );
        let names = json!({"plants": ["rose"]});
        check(empty.clone(), Some(empty), names.clone(), names, &[]);
    }

    #[test]
    fn a_list_stays_if_the_script_finds_in_it_what_it_looks_for() {
        let of = |list: Value| json!({ "l": list });
        check(
            of(json!(["a", "b"])),
            Some(of(json!(["a"]))),
            of(json!(["c"])),
            of(json!(["c"])),
            &[],
        );
        check(
            of(json!(["a"])),
            Some(of(json!([1]))),
            of(json!([1, 2])),
            of(json!(["a"])),
            &["/l"],
        );
        // Item by item, or the second would lack `rank`.
        check(
            of(json!([{"n": 1, "rank": 0}, {"n": 2, "rank": 0}])),
            Some(of(json!([{"n": 1}, {"n": 2}]))),
            of(json!([{"n": 1}, {"n": 5}])),
            of(json!([{"n": 1, "rank": 0}, {"n": 5, "rank": 0}])),
            &[],
        );
        check(
            of(json!([{"n": 1, "rank": 0}])),
            Some(of(json!([{"n": 1}]))),
            of(json!([{"n": 1}, {"n": 5}])),
            of(json!([{"n": 1, "rank": 0}])),
            &["/l"],
        );
    }

    /// The text is what dkjson 2.5 made of the same table.
    #[test]
    fn a_file_is_written_as_datamanager_writes_it() {
        let value = json!({
            "text": "é \"a\\b\" /\n\t\u{1}\u{7f}\u{ad}\u{200c}\u{feff}",
            "numbers": [1, -2.5, 0.1, 1e15, 1.5e-7, 123456789012.0, 0.30000000000000004, 0.0001],
            "empty": {},
            "deep": {"list": [{"on": true}, {"on": false}]}
        });
        let expected = r#"{
  "text":"é \"a\\b\" /\n\t\u0001\u007f\u00ad\u200c\ufeff",
  "numbers":[1,-2.5,0.1,1e+15,1.5e-07,123456789012,0.3,0.0001],
  "empty":[],
  "deep":{
    "list":[{
        "on":true
      },{
        "on":false
      }]
  }
}"#;
        let written = write(&value);
        assert_eq!(String::from_utf8(written.clone()).unwrap(), expected);
        assert!(is_same(&read(&written).unwrap(), &value));
    }

    #[test]
    fn only_a_table_of_a_bounded_size_is_read() {
        assert_eq!(read(b"// a\n{\"b\":1,\"c\":null}"), Some(json!({"b": 1})));
        let deep = format!("{}{}", "[".repeat(40), "]".repeat(40));
        let many = format!("[{}1]", "1,".repeat(MOST_VALUES));
        let large = format!("[\"{}\"]", "a".repeat(LARGEST_FILE));
        for file in ["", "5", "{", "[\"\\ud800\"]", &deep, &many, &large] {
            assert_eq!(read(file.as_bytes()), None);
        }
    }

    #[test]
    fn an_entry_is_a_value_or_a_list_of_values() {
        let value = json!({"a/b": 1, "l": ["x"], "e": {}, "t": [{"~": true}]});
        let keys: Vec<_> = entries(&value).into_iter().map(|(key, _)| key).collect();
        assert_eq!(keys, ["/a~1b", "/l", "/e", "/t/0/~0"]);
        for key in keys {
            assert!(entry(&value, &key).is_some(), "{key}");
        }
        for key in ["", "/", "/l/0", "/t", "/t/0", "/t/00/~0", "/a", "l"] {
            assert!(entry(&value, key).is_none(), "{key}");
        }
    }

    #[test]
    fn an_entry_that_somebody_added_can_be_taken_out() {
        let mut value = json!({"a": 1, "b/c": 2, "d": 3, "e": 4});
        set(&mut value, "/b~1c", None);
        assert_eq!(value.to_string(), r#"{"a":1,"d":3,"e":4}"#);
    }
}
