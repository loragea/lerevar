use super::*;
use serde_json::json;

fn recipe(place: &str, module: &str) -> Recipe {
    serde_json::from_value(json!({
        "name": "shop", "source": "https://example.org/shop", "path": "",
        "place": place, "module": module,
    }))
    .unwrap()
}

fn file(path: &str, contents: &str) -> ScriptFile {
    ScriptFile {
        path: path.to_string(),
        contents: contents.into(),
    }
}

fn one_file() -> Recipe {
    recipe("shop.lua", "custom.shop")
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn begin(lua: &str, before: &KeptSettings, changes: Value) -> Result<SettingsChange, String> {
    let files = [file("shop.lua", lua)];
    SettingsChange::begin(&one_file(), &files, before, false, &map(changes))
}

fn running(change: &SettingsChange, lua: &str) -> Vec<ScriptFile> {
    files_to_run(&one_file(), &[file("shop.lua", lua)], change.kept()).unwrap()
}

fn lua_of(change: &SettingsChange, lua: &str) -> String {
    String::from_utf8(running(change, lua).remove(0).contents).unwrap()
}

fn shown_of(change: &SettingsChange, lua: &str) -> AdminScriptSettings {
    shown(
        &one_file(),
        &running(change, lua),
        change.kept(),
        None,
        None,
    )
}

const SHOP: &str = "local config = {}\r\nconfig.price = 0x10 -- What it costs\r\n\
     config.greeting = 'hello' -- Said first\r\nconfig.open = true\r\n";

#[test]
fn a_constant_is_changed_and_shown_with_what_the_version_has() {
    let changes = json!({"config.price": 20.0, "config.greeting": "it's \"open\"\n"});
    let change = begin(SHOP, &KeptSettings::default(), changes).unwrap();
    let expected = SHOP
        .replace("0x10", "20")
        .replace("'hello'", r#"'it\'s "open"\n'"#);
    assert_eq!(lua_of(&change, SHOP), expected);
    let settings = shown_of(&change, SHOP);
    assert_eq!(settings.kind, AdminScriptSettingsKind::Constants);
    let entry = |at: usize| serde_json::to_value(&settings.entries[at]).unwrap();
    assert_eq!(
        entry(0),
        json!({"key": "config.price", "value": 20, "default": 16, "explanation": "What it costs"})
    );
    assert_eq!(entry(1)["default"], json!("hello"));
    assert_eq!(settings.entries.len(), 3);
}

#[test]
fn what_was_set_goes_along_to_a_version_that_has_it() {
    let changes = json!({"config.price": 20, "config.greeting": "hi", "config.open": false});
    let first = begin(SHOP, &KeptSettings::default(), changes).unwrap();
    let next = "config.price = 5 -- What it costs\nconfig.greeting = 3 -- Which one\n";
    let second = begin(next, first.kept(), json!({})).unwrap();
    assert_eq!(lua_of(&second, next), next.replace("= 5", "= 20"));
    let settings = shown_of(&second, next);
    assert_eq!(settings.dropped, ["config.greeting", "config.open"]);
    assert_eq!(settings.entries[0].default, json!(5));
    // The version's own value again.
    let third = begin(next, second.kept(), json!({"config.price": null})).unwrap();
    assert_eq!(lua_of(&third, next), next);
    assert!(third.kept().constants.is_empty() && third.kept().dropped.is_empty());
}

#[test]
fn a_change_of_another_type_or_of_nothing_is_refused() {
    for changes in [
        json!({"config.price": "20"}),
        json!({"config.price": true}),
        json!({"config.price": [20]}),
        json!({"config.price": {}}),
        json!({"config.price": 1e300}),
        json!({"config.greeting": 1}),
        json!({"config.greeting": "\u{0}"}),
        json!({"config.greeting": "a".repeat(5000)}),
        json!({"config.open": "true"}),
        json!({"config.nothing": 1}),
        json!({"config": 1}),
    ] {
        let refused = begin(SHOP, &KeptSettings::default(), changes.clone());
        assert!(refused.is_err(), "{changes}");
    }
    // One for a file, of a script that turns out to have none.
    let mut change = begin(SHOP, &KeptSettings::default(), json!({"/price": 1})).unwrap();
    assert!(change.after_first_run(None, None, None, None).is_err());
}

#[test]
fn constants_of_other_files_have_the_file_in_their_key() {
    let recipe = recipe("shop/", "custom.shop.main");
    let files = [
        file("shop/goods.lua", "config.price = 1 -- Each"),
        file("shop/main.lua", "config.price = 2 -- Each"),
        file("shop/price.json", "{}"),
    ];
    let changes = map(json!({"goods.lua:config.price": 3}));
    let change = SettingsChange::begin(&recipe, &files, &KeptSettings::default(), false, &changes);
    let change = change.unwrap();
    let files = files_to_run(&recipe, &files, change.kept()).unwrap();
    let settings = shown(&recipe, &files, change.kept(), None, None);
    let keys: Vec<_> = settings
        .entries
        .iter()
        .map(|e| (&*e.key, &e.value))
        .collect();
    assert_eq!(
        keys,
        [
            ("config.price", &json!(2)),
            ("goods.lua:config.price", &json!(3))
        ]
    );
}

const MADE: &[u8] = br#"{"price":5,"names":["a"],"new":true}"#;

fn after_run(change: &mut SettingsChange, server: &str) -> Result<(), String> {
    let before = br#"{"price":4,"names":[],"gone":1}"#;
    change.after_first_run(
        Some("Shop"),
        Some(MADE),
        Some(server.as_bytes()),
        Some(before),
    )
}

#[test]
fn a_file_gets_the_new_defaults_the_servers_values_and_the_change() {
    let mut change = begin("", &KeptSettings::default(), json!({"/names": ["x", "y"]})).unwrap();
    after_run(&mut change, r#"{"gone":2,"names":[],"price":9}"#).unwrap();
    let (name, contents) = change.file().unwrap();
    assert_eq!(name, "__config_Shop.json");
    let text = String::from_utf8(contents.clone()).unwrap();
    assert_eq!(
        text,
        "{\n  \"names\":[\"x\",\"y\"],\n  \"price\":9,\n  \"new\":true\n}"
    );
    let settings = shown(&one_file(), &[], change.kept(), Some(MADE), Some(&contents));
    assert_eq!(settings.kind, AdminScriptSettingsKind::File);
    assert_eq!(settings.dropped, ["/gone"]);
    let price = settings.entries.last().unwrap();
    assert_eq!((&*price.key, &price.default), ("/price", &json!(5)));
}

#[test]
fn a_change_of_a_file_has_to_fit_it() {
    for changes in [
        json!({"/price": "1"}),
        json!({"/names": "a"}),
        json!({"/names": [1]}),
        json!({"/names": [["a"]]}),
        json!({"/nothing": 1}),
        json!({"/names/0": "b"}),
        json!({"price": 1}),
    ] {
        let change = begin("", &KeptSettings::default(), changes.clone());
        let refused = change.and_then(|mut change| after_run(&mut change, r#"{"price":9}"#));
        assert!(refused.is_err(), "{changes}");
    }
}

/// The page shows the file then, and nobody would see that a constant still counts.
#[test]
fn a_script_that_now_has_a_file_loses_its_constants() {
    let changes = json!({"config.price": 20});
    let first = begin(SHOP, &KeptSettings::default(), changes).unwrap();
    let mut second = begin(SHOP, first.kept(), json!({})).unwrap();
    after_run(&mut second, "{").unwrap();
    assert_eq!(lua_of(&second, SHOP), SHOP);
    assert!(second.kept().constants.is_empty() && second.kept().own.is_empty());
    // And the server's file was none that TES3MP can read.
    let dropped = ["config.price", "__config_Shop.json"];
    assert_eq!(second.kept().dropped, dropped);
}

#[test]
fn what_was_set_in_the_game_before_the_restart_is_not_lost() {
    let chosen = br#"{"price":9,"new":true,"rank":1}"#;
    let before = br#"{"price":4,"rank":1}"#;
    let at_start = |before: Option<&[u8]>, now: &[u8]| {
        let file = at_the_first_start(chosen, before, Some(now));
        serde_json::from_slice::<Value>(&file).unwrap()
    };
    let later = at_start(Some(before), br#"{"price":4,"rank":3}"#);
    assert_eq!(later, json!({"price": 9, "rank": 3, "new": true}));
    // An earlier set brings back its own.
    assert_eq!(at_start(None, br#"{"rank":3}"#)["rank"], json!(1));
}

#[test]
fn a_name_that_leads_elsewhere_is_no_settings_file() {
    assert_eq!(
        noted_name("settings of shop: The Shop"),
        Some(("shop", "The Shop"))
    );
    assert_eq!(file_name("The Shop").unwrap(), "__config_The Shop.json");
    for name in ["../../x", "a/b", "a\nb", "", "é"] {
        let is_none = file_name(name).is_none() || name.is_empty();
        assert!(is_none, "{name}");
    }
    assert_eq!(noted_name("loading shop"), None);
}

/// Lua writes the file in another order at every start.
#[test]
fn a_file_is_shown_in_an_order_of_its_own() {
    let kept = KeptSettings {
        file: Some("__config_Shop.json".to_string()),
        ..KeptSettings::default()
    };
    let keys = |file: &str| {
        let file = Some(file.as_bytes());
        let settings = shown(&one_file(), &[], &kept, file, file);
        let keys = settings.entries.into_iter().map(|entry| entry.key);
        keys.collect::<Vec<_>>()
    };
    let expected = ["/a/2", "/a/10", "/a/x", "/b"];
    assert_eq!(keys(r#"{"b":1,"a":{"10":1,"x":1,"2":1}}"#), expected);
    assert_eq!(keys(r#"{"a":{"x":1,"2":1,"10":1},"b":1}"#), expected);
}
