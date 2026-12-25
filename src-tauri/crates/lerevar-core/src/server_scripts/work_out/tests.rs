//! Small repositories in the shapes that real ones have.

use std::time::{Duration, Instant};

use super::*;
use serde_json::json;

const HOOKS: &str = "customEventHooks.registerHandler(\"OnServerPostInit\", function() end)\n";

fn repository(files: &[(&str, &str)]) -> (Vec<String>, BTreeMap<String, String>) {
    let sizes: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.to_string(), text.len() as u64))
        .collect();
    let (wanted, _) = wanted(&sizes);
    let read = files
        .iter()
        .filter(|(path, _)| wanted.iter().any(|name| name == path));
    let texts = read.map(|(path, text)| (path.to_string(), text.to_string()));
    (
        sizes.into_iter().map(|file| file.0).collect(),
        texts.collect(),
    )
}

fn shipped() -> Vec<Recipe> {
    let keeper = json!({
        "name": "DataKeeper", "source": "https://example.org/keeper/DataKeeper", "path": "",
        "place": "DataKeeper/", "module": "custom.DataKeeper.main", "global": "DataKeeper",
        "about": "Tried and good."
    });
    vec![serde_json::from_value(keeper).unwrap()]
}

fn found_in(source: &str, files: &[(&str, &str)]) -> AdminFoundScripts {
    let (names, texts) = repository(files);
    let found = work_out(source, &names, &texts, &shipped());
    for script in &found.scripts {
        assert_eq!(
            script.recipe.is_some(),
            script.question.is_none(),
            "{script:?}"
        );
        if let Some(recipe) = &script.recipe {
            assert_eq!(recipe.check(), Ok(()));
        }
    }
    found
}

fn found(files: &[(&str, &str)]) -> AdminFoundScripts {
    found_in("https://example.org/ada/scripts", files)
}

fn script<'a>(found: &'a AdminFoundScripts, name: &str) -> &'a AdminFoundScript {
    let mut all = found.scripts.iter();
    all.find(|script| script.name == name)
        .unwrap_or_else(|| panic!("no {name} in {found:#?}"))
}

fn recipe<'a>(found: &'a AdminFoundScripts, name: &str) -> &'a Recipe {
    let script = script(found, name);
    script
        .recipe
        .as_ref()
        .unwrap_or_else(|| panic!("{script:#?}"))
}

/// The file or folder, its place, the module and the global.
fn loaded(recipe: &Recipe) -> (&str, &str, &str, Option<&str>) {
    let Recipe {
        path,
        place,
        module,
        global,
        ..
    } = recipe;
    (path, place, module, global.as_deref())
}

#[test]
fn a_line_in_a_comment_or_a_readme_says_how_a_script_is_loaded() {
    let readme = "# Bank\n```lua\nbank = require(\"custom.bank\")\n```\n";
    let comment = format!("--[[\n Add [ require('custom/deep/lamp') ]\n]]\n{HOOKS}");
    let found = found(&[
        ("The Bank/README.md", readme),
        (
            "The Bank/bank.lua",
            &format!("local M = {{}}\n{HOOKS}return M"),
        ),
        ("server/scripts/custom/ada/lamp.lua", &comment),
    ]);
    let bank = ("The Bank/bank.lua", "bank.lua", "custom.bank", Some("bank"));
    assert_eq!(loaded(recipe(&found, "bank")), bank);
    // Its author's line counts and not where the repository keeps it.
    let lamp = "server/scripts/custom/ada/lamp.lua";
    let lamp = (lamp, "deep/lamp.lua", "custom.deep.lamp", None);
    assert_eq!(loaded(recipe(&found, "lamp")), lamp);
}

#[test]
fn a_line_about_another_script_is_not_this_ones() {
    let readme = "**Requires [DataKeeper](https://example.org)!**\n\
                  DataKeeper = require(\"custom/DataKeeper/main\")\n\
                  require(\"custom/marks/main\")\n";
    let main = format!("local marks = {{}}\nmarks.x = DataKeeper.load(\"marks\")\n{HOOKS}");
    let files = [("README.md", readme), ("main.lua", main.as_str())];
    let found = found_in("https://example.org/ada/marks", &files);
    let marks = recipe(&found, "marks");
    assert_eq!(loaded(marks), ("", "marks/", "custom.marks.main", None));
    assert_eq!(marks.needs, ["DataKeeper"]);
    assert_eq!(found.scripts.len(), 1);
}

/// Its author left out the line of the script itself.
#[test]
fn the_only_line_in_a_readme_may_be_that_of_a_needed_script() {
    let readme =
        "DataKeeper needs to be before it:\nDataKeeper = require(\"custom.DataKeeper.main\")";
    let main = format!("DataKeeper.load(\"motd\")\n{HOOKS}");
    let files = [("README.md", readme), ("main.lua", main.as_str())];
    let motd = found_in("https://example.org/ada/motd", &files);
    let expected = ("", "motd/", "custom.motd.main", None);
    assert_eq!(loaded(recipe(&motd, "motd")), expected);
}

#[test]
fn a_repository_with_one_main_is_the_folder_of_its_name() {
    let main =
        format!("local Doors = {{}}\nDoors.config = require(\"custom.Doors.config\")\n{HOOKS}");
    let files = [
        ("main.lua", main.as_str()),
        ("config.lua", "return {}"),
        ("LICENSE", ""),
    ];
    let found = found_in("https://example.org/ada/Doors", &files);
    let doors = script(&found, "Doors");
    let expected = ("", "Doors/", "custom.Doors.main", None);
    assert_eq!(loaded(doors.recipe.as_ref().unwrap()), expected);
    assert!(
        doors.notes[0].contains("does not say how it is loaded"),
        "{doors:?}"
    );
    assert_eq!(found.left_out[0].file, "config.lua");
}

/// What the code itself loads tells the folder's name on a server.
#[test]
fn a_folder_is_named_as_its_own_code_names_it() {
    let start = format!("local part = require(\"custom.horses.part\")\n{HOOKS}");
    let files = [("start.lua", start.as_str()), ("part.lua", "return {}")];
    let found = found_in("https://example.org/ada/tes3mp-mounts", &files);
    let expected = ("", "horses/", "custom.horses.start", None);
    assert_eq!(loaded(recipe(&found, "start")), expected);
}

#[test]
fn one_script_for_two_versions_is_shown_twice_the_newer_first() {
    let own = format!("-- bank = require(\"custom.bank\")\n{HOOKS}return {{}}");
    let readme = "Add require(\"custom.wake.main\")";
    let found = found(&[
        ("0.7/bank/bank.lua", &own),
        ("0.8/bank/bank.lua", &own),
        ("wake/README.md", readme),
        ("wake/0.7/main.lua", HOOKS),
        ("wake/0.8.1/main.lua", HOOKS),
    ]);
    let shown: Vec<_> = found
        .scripts
        .iter()
        .map(|script| {
            (
                &*script.name,
                &*script.file,
                script.for_version.as_deref().unwrap(),
            )
        })
        .collect();
    let expected = [
        ("bank", "0.8/bank/bank.lua", "0.8"),
        ("wake", "wake/0.8.1/main.lua", "0.8.1"),
        ("bank", "0.7/bank/bank.lua", "0.7"),
        ("wake", "wake/0.7/main.lua", "0.7"),
    ];
    assert_eq!(shown, expected);
    let wake = found.scripts[1].recipe.as_ref().unwrap();
    assert_eq!(
        loaded(wake),
        ("wake/0.8.1", "wake/", "custom.wake.main", None)
    );
    assert!(found.scripts[2].notes[0].contains("TES3MP 0.7"));
}

/// Only what lies in one folder on the server can be one recipe.
#[test]
fn a_part_that_goes_elsewhere_comes_along_as_its_own_script() {
    let spears = format!("-- spears = require(\"custom.spears\")\nrequire(\"custom.spearsList\")\nspearsList.a()\n{HOOKS}return {{}}");
    let list = "spearsList = {}\nreturn spearsList";
    let found = found(&[
        ("Spears/spears.lua", &spears),
        ("Spears/spearsList.lua", list),
    ]);
    assert_eq!(recipe(&found, "spears").needs, ["spearsList"]);
    let part = script(&found, "spearsList");
    assert!(part.only_for_others);
    let expected = (
        "Spears/spearsList.lua",
        "spearsList.lua",
        "custom.spearsList",
        None,
    );
    assert_eq!(loaded(part.recipe.as_ref().unwrap()), expected);
}

/// Two recipes cannot both have the same folder.
#[test]
fn two_scripts_of_one_folder_do_not_both_take_it() {
    let readme = "Add `require(\"custom.Levels.more\")` after main.lua.";
    let main = format!(
        "Levels = {{}}\nLevels.config = require(\"custom.Levels.config\")\n{HOOKS}return Levels"
    );
    let more = format!("Levels.set(1)\n{HOOKS}");
    let files = [
        ("README.md", readme),
        ("main.lua", main.as_str()),
        ("config.lua", "return {}"),
        ("more.lua", more.as_str()),
    ];
    let found = found_in("https://example.org/ada/Levels", &files);
    let places: Vec<_> = found
        .scripts
        .iter()
        .map(|script| (&*script.name, &*script.recipe.as_ref().unwrap().place))
        .collect();
    let expected = [
        ("Levels", "Levels/main.lua"),
        ("Levels-more", "Levels/more.lua"),
        ("Levels-config", "Levels/config.lua"),
    ];
    assert_eq!(places, expected);
    assert_eq!(recipe(&found, "Levels").needs, ["Levels-config"]);
    assert_eq!(recipe(&found, "Levels-more").needs, ["Levels"]);
}

/// Scripts hand each other what they have by global names.
#[test]
fn a_global_name_leads_to_the_script_that_makes_it() {
    let modifiers =
        format!("local x = classes.get(1)\nif pets ~= nil then pets.feed() end\n{HOOKS}");
    let pets = format!("local M = {{}}\n{HOOKS}pets.count()\nreturn M");
    let found = found(&[
        ("modifiers.lua", &modifiers),
        ("classes.lua", "local M = {}\nreturn M"),
        ("pets.lua", &pets),
    ]);
    let modifiers = script(&found, "modifiers");
    assert_eq!(modifiers.recipe.as_ref().unwrap().needs, ["classes"]);
    assert!(modifiers
        .notes
        .iter()
        .any(|note| note.contains("together with pets")));
    assert_eq!(recipe(&found, "classes").global.as_deref(), Some("classes"));
    assert_eq!(recipe(&found, "pets").global.as_deref(), Some("pets"));
}

/// It would put itself in the place of TES3MP's own, and no server would take it.
#[test]
fn a_script_that_is_called_like_a_part_of_tes3mp_gets_no_global_name() {
    let color = format!("local color = {{}}\n{HOOKS}return color");
    let found = found(&[("color.lua", &color)]);
    let expected = ("color.lua", "color.lua", "custom.color", None);
    assert_eq!(loaded(recipe(&found, "color")), expected);
}

#[test]
fn a_long_row_of_scripts_that_need_each_other_is_found_whole() {
    let name = |at: usize| {
        (
            format!("m{at}.lua"),
            format!("require(\"custom.m{}\")", at + 1),
        )
    };
    let mut files: Vec<_> = (0..20).map(name).collect();
    files[0].1 += &format!("\n{HOOKS}");
    files.push(("m20.lua".to_string(), "x = 1".to_string()));
    let files: Vec<_> = files
        .iter()
        .map(|(path, text)| (&**path, &**text))
        .collect();
    let found = found(&files);
    assert_eq!(found.scripts.len(), 21, "{found:#?}");
    assert_eq!(recipe(&found, "m9").needs, ["m10"]);
}

#[test]
fn what_nobody_knows_is_asked() {
    let tents =
        format!("local c = tentSettings.load()\nlocal s = require(\"custom.struct\")\n{HOOKS}");
    let found = found(&[("tents.lua", &tents)]);
    let lacks = vec!["custom.struct".to_string(), "tentSettings".to_string()];
    let maybe = Vec::new();
    let question = AdminScriptQuestion::WhatItNeeds { maybe, lacks };
    assert_eq!(script(&found, "tents").question, Some(question));
}

/// The code does not show it, so nobody can be sure.
#[test]
fn a_need_that_only_the_description_names_is_asked() {
    let own = format!("-- Requires DataKeeper.\n-- Requires a lot of patience.\n{HOOKS}");
    let found = found(&[("own.lua", &own)]);
    let maybe = vec!["DataKeeper".to_string()];
    let question = AdminScriptQuestion::WhatItNeeds {
        maybe,
        lacks: vec![],
    };
    let own = script(&found, "own");
    assert_eq!(own.question, Some(question));
    let quoted = "Its description says: \"Requires a lot of patience.\"";
    assert!(own.notes.iter().any(|note| note == quoted), "{own:?}");
}

#[test]
fn a_data_file_goes_where_the_code_or_the_description_says() {
    let start = format!("local places = jsonInterface.load(\"custom/places.json\")\n{HOOKS}");
    let deep = format!("local fish = jsonInterface.load(\"custom/sea/fish.json\")\n{HOOKS}");
    let found = found(&[
        ("Start/start.lua", &start),
        (
            "Start/README.md",
            "Put texts.json into your server\\data\\custom folder",
        ),
        ("Start/places.json", "{}"),
        ("Start/texts.json", "{}"),
        ("Sea/deep.lua", &deep),
        ("Sea/fish.json", "{}"),
    ]);
    assert_eq!(
        recipe(&found, "start").data,
        ["Start/places.json", "Start/texts.json"]
    );
    // A recipe has no folders for data.
    let question = &script(&found, "deep").question;
    let is_told = matches!(question, Some(AdminScriptQuestion::CannotBeLoaded { why }) if why.contains("custom/sea"));
    assert!(is_told, "{question:?}");
}

/// One of the two has to be loaded first.
#[test]
fn of_two_that_use_each_other_later_only_one_needs_the_other() {
    let of = |name: &str, other: &str| {
        let line = format!("-- {name} = require(\"custom.{name}\")\n-- Requires {other}.\n");
        format!("{line}local M = {{}}\nfunction M.a() {other}.a() end\n{HOOKS}return M")
    };
    let (chair, table) = (of("chair", "tables"), of("tables", "chair"));
    let found = found(&[("chair.lua", &chair), ("tables.lua", &table)]);
    let needs = ["chair", "tables"].map(|name| recipe(&found, name).needs.clone());
    assert_eq!(needs, [vec![], vec!["chair".to_string()]]);
    let notes = &script(&found, "chair").notes;
    assert!(
        notes
            .iter()
            .any(|note| note.contains("together with tables")),
        "{notes:?}"
    );
}

/// A setting may be off, and then the other script is not needed.
#[test]
fn a_name_that_is_only_used_later_is_asked() {
    let spawns =
        format!("local function a(first, buffs) end\nlocal function b() pets.feed() end\n{HOOKS}");
    let pets = format!("pets = {{}}\n{HOOKS}");
    let found = found(&[("spawns.lua", &spawns), ("pets.lua", &pets)]);
    let maybe = vec!["pets".to_string()];
    let question = AdminScriptQuestion::WhatItNeeds {
        maybe,
        lacks: vec![],
    };
    assert_eq!(script(&found, "spawns").question, Some(question));
}

/// A name after the parentheses is no parameter.
#[test]
fn what_a_function_does_first_is_not_taken_for_its_parameter() {
    let rain = format!("function start(id)\n  DataKeeper.load(id)\nend\nDataKeeper.x()\n{HOOKS}");
    let found = found(&[("rain.lua", &rain)]);
    assert_eq!(recipe(&found, "rain").needs, ["DataKeeper"]);
}

/// The host makes no folders, and a script that writes to one that is not there fails.
#[test]
fn a_script_that_wants_a_folder_made_cannot_be_loaded() {
    let mail = format!("local at = \"custom/letters/\"\n{HOOKS}");
    let readme = "Create a folder called skins in server/data/custom.";
    let found = found(&[
        ("mail.lua", &mail),
        ("skins/skins.lua", HOOKS),
        ("skins/README.md", readme),
    ]);
    for name in ["mail", "skins"] {
        let question = &script(&found, name).question;
        assert!(
            matches!(question, Some(AdminScriptQuestion::CannotBeLoaded { .. })),
            "{name}"
        );
    }
}

/// It works on its author's Windows, and the host runs Linux.
#[test]
fn a_file_that_the_code_writes_in_other_letters_is_not_found() {
    let lists = format!("Lists = jsonInterface.load(\"custom/LISTS.json\")\n{HOOKS}");
    let shop = format!("require(\"custom.lists\")\n{HOOKS}");
    let found = found(&[
        ("lists.lua", &lists),
        ("shop.lua", &shop),
        ("Lists.json", "{}"),
    ]);
    let question = &script(&found, "lists").question;
    let is_told = matches!(question, Some(AdminScriptQuestion::CannotBeLoaded { why }) if why.contains("called Lists.json"));
    assert!(is_told, "{question:?}");
    let shop = script(&found, "shop");
    assert_eq!(shop.recipe.as_ref().unwrap().needs, ["lists"]);
    assert!(shop.notes[0].contains("needs lists, which"), "{shop:?}");
}

/// `config.lua` of one script is not that of another.
#[test]
fn a_file_of_the_folder_that_is_named_goes_before_one_of_the_same_name() {
    let chat = format!("local c = require(\"custom.chat.config\")\n{HOOKS}");
    let relay = format!("local c = require(\"custom.relay.config\")\n{HOOKS}");
    let found = found(&[
        ("custom/chat/main.lua", &chat),
        ("custom/chat/config.lua", "return {}"),
        ("custom/relay/main.lua", &relay),
        ("custom/relay/config.lua", "return {}"),
    ]);
    assert_eq!(loaded(recipe(&found, "chat")).1, "chat/");
    assert_eq!(loaded(recipe(&found, "relay")).1, "relay/");
}

#[test]
fn a_script_that_is_loaded_from_elsewhere_than_custom_is_asked_for_its_line() {
    let own = format!("-- Add perks = require(\"suite/perks\")\n{HOOKS}");
    let found = found(&[("suite/perks.lua", &own)]);
    assert_eq!(
        script(&found, "perks").question,
        Some(AdminScriptQuestion::WhichLine)
    );
}

#[test]
fn scripts_for_the_oldest_tes3mp_and_examples_are_left_out() {
    let old = "-- Add [ old = require(\"old\") ] to serverCore.lua\nlocal M = {}\nreturn M";
    let found = found(&[
        ("old.lua", old),
        ("doors_example.lua", HOOKS),
        ("notes.lua", "x = 1"),
    ]);
    assert_eq!(found.scripts, []);
    let why: Vec<_> = found
        .left_out
        .iter()
        .map(|file| (&*file.file, &*file.why))
        .collect();
    assert!(why
        .iter()
        .any(|(file, why)| *file == "old.lua" && why.contains("before 0.7")));
    assert_eq!(why.len(), 3);
}

#[test]
fn a_description_is_shown_as_one_plain_sentence() {
    let readme =
        "# Doors\n![](https://example.org/x.png)\nCopy doors.lua to server/scripts/custom.\n\
                  Opens **all** [doors](https://example.org) for <pid>.<br";
    let found = found(&[("doors.lua", HOOKS), ("README.md", readme)]);
    assert_eq!(recipe(&found, "doors").about, "Opens all doors for <pid>.");
    let long = format!("Opens {}", "doors ".repeat(300));
    assert_eq!(prose::quoted(&long).chars().count(), 201);
}

#[test]
fn a_shipped_recipe_goes_before_a_worked_out_one() {
    let files = [("main.lua", HOOKS)];
    let found = found_in("https://example.org/keeper/DataKeeper", &files);
    assert_eq!(found.scripts[0].recipe, Some(shipped().remove(0)));
}

fn answers(file: &str, line: Option<&str>, needs: Option<&[&str]>) -> Answers {
    Answers {
        file: file.to_string(),
        line: line.map(str::to_string),
        needs: needs.map(|needs| needs.iter().map(|need| need.to_string()).collect()),
    }
}

#[test]
fn the_answers_of_a_co_admin_become_a_recipe() {
    let files = [
        ("a/start.lua", "local x = helper.y()"),
        ("a/other.lua", HOOKS),
    ];
    let (names, texts) = repository(&files);
    let ask = |answers| answered("https://example.org/a/b", &names, &texts, &[], &answers);
    let line = "  * `start = require(\"custom.tents.start\")` --";
    let found = ask(answers("a/start.lua", Some(line), Some(&["helper"]))).unwrap();
    let start = recipe(&found, "start");
    let expected = (
        "a/start.lua",
        "tents/start.lua",
        "custom.tents.start",
        Some("start"),
    );
    assert_eq!(loaded(start), expected);
    assert_eq!(start.needs, ["helper"]);
    // What is still open is asked.
    let found = ask(answers("a/start.lua", None, None)).unwrap();
    assert!(matches!(
        found.scripts[0].question,
        Some(AdminScriptQuestion::WhatItNeeds { .. })
    ));
}

#[test]
fn an_answer_about_needs_leaves_those_that_are_sure() {
    // What is called later may be off, so they are asked about pets.
    let start = format!("require(\"custom.other\")\nlocal function b() pets.feed() end\n{HOOKS}");
    let pets = format!("pets = {{}}\n{HOOKS}");
    let files = [
        ("start.lua", &*start),
        ("other.lua", HOOKS),
        ("pets.lua", &pets),
    ];
    let (names, texts) = repository(&files);
    let ask = |needs| {
        let answers = answers("start.lua", None, needs);
        answered("https://example.org/a/b", &names, &texts, &[], &answers).unwrap()
    };
    let asked = AdminScriptQuestion::WhatItNeeds {
        maybe: vec!["pets".to_string()],
        lacks: vec![],
    };
    assert_eq!(ask(None).scripts[0].question, Some(asked));
    for (given, needs) in [
        (&["pets"][..], &["other", "pets"][..]),
        (&["helper"], &["helper", "other"]),
        (&[], &["other"]),
    ] {
        assert_eq!(recipe(&ask(Some(given)), "start").needs, needs);
    }
}

/// Whatever is pasted, only names come out of it, and those are checked.
#[test]
fn an_answer_is_no_way_to_write_lua() {
    let (names, texts) = repository(&[("start.lua", HOOKS)]);
    let ask = |answers| answered("https://example.org/a/b", &names, &texts, &[], &answers);
    for line in [
        "os.execute(\"id\")",
        "require(\"config\")",
        "a = require(\"custom.a\") b = require(\"custom.b\")",
        "require(\"custom.start\\\"..os.exit()..\\\"\")",
        "require(\"custom...start\")",
        "require(\"custom.start;os\")",
        "end = require(\"custom.start\")",
        "",
    ] {
        let answer = ask(answers("start.lua", Some(line), None));
        assert!(answer.is_err(), "{line}: {answer:?}");
    }
    let taken = ask(answers(
        "start.lua",
        Some("tes3mp = require(\"custom.start\")"),
        None,
    ));
    assert!(taken.unwrap().scripts[0].recipe.is_none());
    let run = "os.exit() start = require(\"custom.start\") os.exit()";
    let found = ask(answers("start.lua", Some(run), None)).unwrap();
    let expected = ("start.lua", "start.lua", "custom.start", Some("start"));
    assert_eq!(loaded(recipe(&found, "start")), expected);
    assert!(ask(answers("other.lua", None, None)).is_err());
    let refused = ask(answers("start.lua", None, Some(&["../a"]))).unwrap_err();
    assert!(refused.contains("not the name of a script"), "{refused}");
}

#[test]
fn only_what_has_a_good_size_is_read() {
    let mut files = vec![
        ("big.lua".to_string(), 2_000_000),
        ("a/b.lua".to_string(), 10),
    ];
    files.push(("map.png".to_string(), 10));
    assert_eq!(wanted(&files), (vec!["a/b.lua".to_string()], true));
    let many: Vec<_> = (0..5000).map(|n| (format!("{n}.lua"), 100)).collect();
    assert_eq!(wanted(&many).0.len(), 400);
    let deep = format!("{}x.lua", "a/".repeat(400));
    assert_eq!(wanted(&[(deep, 10)]), (vec![], true));
}

/// Each text is as long as the host reads one. What takes a square of that would take hours,
/// so the limit is far from what a slow machine needs.
#[test]
fn a_hostile_text_does_not_take_long() {
    let start = Instant::now();
    for piece in [
        "require",
        "require(\"custom.a\") ",
        "require ( ",
        "=",
        "a,",
        "local a,",
        "local ",
        "function ",
        "function.",
        "function a(",
        "[",
        "[=",
        "[[",
        "--[[",
        "--[=",
        "\"\\",
        "'",
        "{",
        "]",
        "[a](",
        "# a\n",
        "requires a ",
        "\u{feff}é",
        "custom",
        "a.lua ",
        " ",
        "tes3mp 0.8 ",
        "if a then ",
        "\"custom.a\" ",
        "customEventHooks a = b ",
    ] {
        let text = piece.repeat(1_000_000 / piece.len());
        let line = text.replace('\n', " ");
        let files = [
            ("README.md", &*text),
            ("a.lua", &*text),
            ("b/a.lua", &*line),
            ("a.json", ""),
        ];
        found(&files);
        assert!(start.elapsed() < Duration::from_secs(300), "{piece:?}");
    }
}

/// As many files as the host reads, each naming all the others.
#[test]
fn many_files_that_name_each_other_do_not_take_long() {
    let start = Instant::now();
    let names: Vec<_> = (0..400).map(|n| format!("d{n}/a/main.lua")).collect();
    let text: String = (0..400)
        .map(|n| format!("require(\"custom.d{n}.a.main\") g{n}.x() "))
        .collect();
    let files: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), text.as_str()))
        .collect();
    found(&files);
    assert!(start.elapsed() < Duration::from_secs(300));
}

/// Few bytes, and more to look up than there is time for, if each is looked up by itself. It
/// takes seconds, and the limit is far from what a slow machine needs.
#[test]
fn many_files_that_are_looked_up_often_do_not_take_long() {
    let many = |count: usize, of: &dyn Fn(usize) -> String| (0..count).map(of).collect::<String>();
    // Each script needs all the others, and only later.
    let uses = many(200, &|n| format!("g{n}.x() "));
    let later = (0..400).map(|n| {
        let code = format!("g{n} = {{}} {HOOKS} function f{n}() {uses} end");
        (format!("s{n}.lua"), code)
    });
    // Each description is about each file.
    let line = "require(\"custom.a\") ".repeat(90);
    let told = (0..200).map(|n| (format!("x{n}/a.lua"), String::new()));
    let told = told.chain((0..195).map(|n| (format!("README{n}.md"), line.clone())));
    // None of the files that the code asks for is there, and thousands of others are.
    let asks = many(200, &|n| format!("\"custom/q{n}.x\" "));
    let asking = (0..390).map(|n| (format!("s{n}.lua"), format!("{HOOKS}{asks}")));
    let asking = asking.chain((0..8_000).map(|n| (format!("j{n}.json"), String::new())));

    let shapes: [Vec<(String, String)>; 3] = [later.collect(), told.collect(), asking.collect()];
    for (at, files) in shapes.into_iter().enumerate() {
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let files: Vec<_> = files
                .iter()
                .map(|(path, text)| (&**path, &**text))
                .collect();
            tell.send(found(&files).scripts.len())
        });
        // The thread ends with the tests.
        let scripts = told.recv_timeout(Duration::from_secs(300));
        assert!(scripts.is_ok_and(|scripts| scripts >= 200), "shape {at}");
    }
}
