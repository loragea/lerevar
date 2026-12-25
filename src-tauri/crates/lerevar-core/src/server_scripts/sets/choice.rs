//! What a co-admin asks for, made into the scripts of a set, or refused.

use std::path::Path;

use super::change::{NotChanged, Reason};
use super::{loader, Files, Set, SetScript, Sets};
use crate::admin::{AdminScriptChoice, AdminScriptVersion};
use crate::instance_setup::{instance_tes3mp_dir, server_home};
use crate::server_scripts::recipe::{is_commit, is_script_name};
use crate::server_scripts::{ApprovedScripts, Recipe, ScriptFile, SourceProblem};

/// Far more than anybody wants, and a bound for what one request has the host do.
const MOST_SCRIPTS: usize = 100;

/// What a choice is made from.
pub(super) struct Given<'a> {
    pub sets: &'a Sets,
    /// The set that counts until then.
    pub current: Option<&'a Set>,
    pub sources: &'a dyn ApprovedScripts,
    pub instance_root: &'a Path,
}

/// One script before its files are read.
struct Picked {
    script: SetScript,
    /// The set that counts has exactly this, and so its files.
    is_kept: bool,
}

impl From<SourceProblem> for NotChanged {
    fn from(problem: SourceProblem) -> Self {
        let reason = match problem {
            SourceProblem::NotApproved(_) | SourceProblem::NoSuchVersion(_) => Reason::NotThere,
            SourceProblem::Refused(_) => Reason::BadRequest,
            SourceProblem::Failed(_) => Reason::Failed,
        };
        Self::new(reason, problem.to_string())
    }
}

fn bad(message: impl Into<String>) -> NotChanged {
    NotChanged::new(Reason::BadRequest, message)
}

fn collide(message: impl Into<String>) -> NotChanged {
    NotChanged::new(Reason::NotNow, message)
}

impl Given<'_> {
    /// The scripts of the next set with their files, in the order in which they are loaded:
    /// what a script needs before it, and otherwise as they were asked for.
    pub fn choose(
        &self,
        asked: &[AdminScriptChoice],
    ) -> Result<Vec<(SetScript, Files)>, NotChanged> {
        if asked.len() > MOST_SCRIPTS {
            return Err(bad(format!("A server has at most {MOST_SCRIPTS} scripts.")));
        }
        let mut picked: Vec<Picked> = Vec::new();
        for choice in asked {
            let pick = self.pick(choice)?;
            refuse_second(&picked, &pick.script.recipe.name)?;
            picked.push(pick);
        }
        self.add_what_is_needed(&mut picked)?;
        let picked = in_order(picked)?;
        let recipes: Vec<_> = picked.iter().map(|pick| &pick.script.recipe).collect();
        refuse_collisions(&recipes)?;
        self.refuse_the_owners_own(&recipes)?;

        let with_files = |pick: Picked| {
            let files = match self.current.filter(|_| pick.is_kept) {
                Some(set) => {
                    let files = self.sets.files(set.number, &pick.script.recipe.name);
                    files.map_err(|error| NotChanged::new(Reason::Failed, error))?
                }
                None => self.fetch(&pick.script)?,
            };
            let mut script = pick.script;
            let choice = asked
                .iter()
                .find(|choice| choice.name == script.recipe.name);
            if let Some(choice) = choice {
                change_settings(&mut script, &files, choice)?;
            }
            Ok((script, files))
        };
        picked.into_iter().map(with_files).collect()
    }

    fn in_the_current_set(&self, name: &str) -> Option<&SetScript> {
        let scripts = self.current.map(|set| set.scripts.iter());
        scripts?
            .into_iter()
            .find(|script| script.recipe.name == name)
    }

    fn pick(&self, choice: &AdminScriptChoice) -> Result<Picked, NotChanged> {
        let AdminScriptChoice {
            name,
            source,
            commit,
            ..
        } = choice;
        if !is_script_name(name) {
            return Err(bad("One of the scripts has no name."));
        }
        if !is_commit(commit) {
            return Err(bad(format!(
                "The version of {name} is not the full hash of a commit."
            )));
        }
        let has = self.in_the_current_set(name);
        let has = has.filter(|script| script.recipe.source == *source);
        let approved = self.sources.approved().contains(source);
        let recipe = match (&choice.recipe, has) {
            (Some(recipe), _) => {
                recipe.check().map_err(bad)?;
                if recipe.name != *name || recipe.source != *source {
                    return Err(bad(format!(
                        "The recipe of {name} is that of another script."
                    )));
                }
                recipe.clone()
            }
            (None, Some(script)) => script.recipe.clone(),
            (None, None) if !approved => return Err(not_approved(name, source)),
            (None, None) => self.sources.suggested(source, name).ok_or_else(|| {
                bad(format!(
                    "Lerevar does not know a script {name} in {source}, so it needs to be told how \
                     to load it."
                ))
            })?,
        };
        recipe.check().map_err(bad)?;
        // What the host reads for itself can be used by nobody else, and so can this.
        if let Some(script) = has.filter(|has| has.commit == *commit && has.recipe == recipe) {
            return Ok(Picked {
                script: script.clone(),
                is_kept: true,
            });
        }
        if !approved {
            return Err(not_approved(name, source));
        }
        let version = self.sources.version(source, commit, &recipe.path)?;
        let mut script = new_script(recipe, version);
        if let Some(before) = has {
            script.added_unasked = before.added_unasked;
            script.settings = before.settings.clone();
        }
        Ok(Picked {
            script,
            is_kept: false,
        })
    }

    /// Adds what the scripts need, and takes out what was added like that and is needed no
    /// more.
    fn add_what_is_needed(&self, picked: &mut Vec<Picked>) -> Result<(), NotChanged> {
        let needs = |picked: &[Picked], name: &str| {
            let mut all = picked.iter();
            all.any(|pick| pick.script.recipe.needs.iter().any(|need| need == name))
        };
        loop {
            let before = picked.len();
            let needed: Vec<_> = picked
                .iter()
                .map(|pick| {
                    let name = &pick.script.recipe.name;
                    !pick.script.added_unasked || needs(picked, name)
                })
                .collect();
            let mut needed = needed.into_iter();
            picked.retain(|_| needed.next().unwrap_or(true));
            if picked.len() == before {
                break;
            }
        }

        let mut at = 0;
        while at < picked.len() {
            let Recipe { name, needs, .. } = picked[at].script.recipe.clone();
            for need in needs {
                if picked.iter().any(|pick| pick.script.recipe.name == need) {
                    continue;
                }
                let has = self.in_the_current_set(&need).cloned();
                let (mut script, is_kept) = match has {
                    Some(script) => (script, true),
                    None => (self.bring(&name, &need)?, false),
                };
                script.added_unasked = true;
                refuse_second(picked, &need)?;
                picked.push(Picked { script, is_kept });
                if picked.len() > MOST_SCRIPTS {
                    return Err(bad(format!(
                        "With what they need these are more than {MOST_SCRIPTS} scripts."
                    )));
                }
            }
            at += 1;
        }
        Ok(())
    }

    fn bring(&self, name: &str, need: &str) -> Result<SetScript, NotChanged> {
        let Some(brought) = self.sources.to_bring(need) else {
            return Err(collide(format!(
                "{name} needs the script {need}, which Lerevar does not know. Add {need} first."
            )));
        };
        let (recipe, version) = brought.map_err(|problem| {
            let message = format!("{name} needs the script {need}. {problem}");
            NotChanged {
                message,
                ..problem.into()
            }
        })?;
        recipe.check().map_err(bad)?;
        Ok(new_script(recipe, version))
    }

    /// Reads the files of a script out of the host's copies.
    fn fetch(&self, script: &SetScript) -> Result<Files, NotChanged> {
        let SetScript { recipe, commit, .. } = script;
        let Recipe { name, source, .. } = recipe;
        let read = |path: &str| self.sources.files(source, commit, path);
        let found = read(&recipe.path)?;
        let lua = match recipe.place.strip_suffix('/') {
            None => {
                let [file]: [ScriptFile; 1] = found.try_into().map_err(|_| {
                    bad(format!(
                        "The recipe of {name} names one file, and there is none or a folder."
                    ))
                })?;
                vec![ScriptFile {
                    path: recipe.place.clone(),
                    ..file
                }]
            }
            Some(folder) => {
                let into = |file: ScriptFile| ScriptFile {
                    path: format!("{folder}/{}", file.path),
                    ..file
                };
                found.into_iter().map(into).collect()
            }
        };
        let of_the_module = recipe.module.replacen("custom.", "", 1).replace('.', "/") + ".lua";
        if !lua.iter().any(|file| file.path == of_the_module) {
            return Err(bad(format!(
                "This version of {name} has no file for {}, which its recipe loads.",
                recipe.module
            )));
        }

        let mut data = Vec::new();
        for path in &recipe.data {
            let found = read(path)?;
            let [file]: [ScriptFile; 1] = found
                .try_into()
                .map_err(|_| bad(format!("This version of {name} has no file {path}.")))?;
            let own = path.rsplit('/').next().unwrap_or(path);
            data.push(ScriptFile {
                path: own.to_string(),
                ..file
            });
        }
        let files = Files { lua, data };
        // They become paths on the host. The copies give no others.
        let is_plain = |file: &ScriptFile| {
            let mut parts = file.path.split('/');
            parts.all(|part| !matches!(part, "" | "." | "..") && !part.contains(['\\', '\0']))
        };
        if !files.lua.iter().chain(&files.data).all(is_plain) {
            return Err(bad(format!("{name} has a file whose name is not plain.")));
        }
        Ok(files)
    }

    /// Both would be loaded, and register everything twice.
    fn refuse_the_owners_own(&self, recipes: &[&Recipe]) -> Result<(), NotChanged> {
        let Some(home) = server_home(&instance_tes3mp_dir(self.instance_root)) else {
            return Ok(());
        };
        let custom = home.join("scripts/custom");
        for recipe in recipes {
            let place = recipe.place.trim_end_matches('/');
            if std::fs::symlink_metadata(custom.join(place)).is_ok() {
                return Err(collide(format!(
                    "The owner of this host has put {} into server/scripts/custom by hand, where \
                     {} would go. Only one of the two can be there.",
                    recipe.place, recipe.name
                )));
            }
        }
        Ok(())
    }
}

fn not_approved(name: &str, source: &str) -> NotChanged {
    NotChanged::new(
        Reason::NotThere,
        format!(
            "The owner of this host does not allow {source}, where {name} is from. They can allow \
             it on the host with: lerevar-host scripts approve {source}"
        ),
    )
}

fn new_script(recipe: Recipe, version: AdminScriptVersion) -> SetScript {
    SetScript {
        recipe,
        commit: version.commit,
        date: version.date,
        tag: version.tag,
        added_unasked: false,
        settings: Default::default(),
    }
}

/// Where the settings of scripts come in. Without them nothing can be set, and nothing is
/// taken in silence.
fn change_settings(
    script: &mut SetScript,
    _files: &Files,
    choice: &AdminScriptChoice,
) -> Result<(), NotChanged> {
    match choice.settings.is_empty() {
        true => Ok(()),
        false => Err(bad(format!(
            "This host cannot change the settings of {}.",
            script.recipe.name
        ))),
    }
}

fn refuse_second(picked: &[Picked], name: &str) -> Result<(), NotChanged> {
    let mut others = picked.iter().map(|pick| &pick.script.recipe.name);
    match others.find(|other| other.eq_ignore_ascii_case(name)) {
        None => Ok(()),
        Some(other) => Err(collide(format!(
            "There are two scripts of the name {other}, and a server can have only one of them."
        ))),
    }
}

/// Each behind those that it needs, and otherwise in the order that they have.
fn in_order(picked: Vec<Picked>) -> Result<Vec<Picked>, NotChanged> {
    let mut left = picked;
    let mut ordered: Vec<Picked> = Vec::new();
    while !left.is_empty() {
        let is_ready = |pick: &Picked| {
            let is_there = |need: &String| {
                let mut before = ordered.iter();
                before.any(|before| before.script.recipe.name == *need)
            };
            pick.script.recipe.needs.iter().all(is_there)
        };
        let Some(at) = left.iter().position(is_ready) else {
            let names: Vec<_> = left.iter().map(|pick| &*pick.script.recipe.name).collect();
            return Err(bad(format!(
                "These scripts need each other in a circle: {}.",
                names.join(", ")
            )));
        };
        ordered.push(left.remove(at));
    }
    Ok(ordered)
}

/// What only one script of a server can have.
fn refuse_collisions(recipes: &[&Recipe]) -> Result<(), NotChanged> {
    for (at, recipe) in recipes.iter().enumerate() {
        let name = &recipe.name;
        if let Some(global) = recipe
            .global
            .as_deref()
            .filter(|&g| loader::is_taken_global(g))
        {
            return Err(bad(format!(
                "{name} would take the name {global}, which TES3MP itself uses."
            )));
        }
        for other in &recipes[..at] {
            let both = |what: String| {
                Err(collide(format!(
                    "{} and {name} cannot both be there: {what}",
                    other.name
                )))
            };
            if is_in_the_same_place(&other.place, &recipe.place) {
                return both(format!("each has {} for itself.", recipe.place));
            }
            if recipe.global.is_some() && recipe.global == other.global {
                let global = recipe.global.as_deref().unwrap_or_default();
                return both(format!("each takes the name {global}."));
            }
            let sets = recipe.config.iter();
            let differs = |(switch, value): &(&String, _)| {
                other.config.get(*switch).is_some_and(|own| own != *value)
            };
            if let Some((switch, _)) = sets.into_iter().find(differs) {
                return both(format!("each sets {switch} of TES3MP to something else."));
            }
            let own_name = |path: &String| path.rsplit('/').next().map(str::to_lowercase);
            let mut data = recipe.data.iter();
            let twice = data.find(|path| {
                let mut others = other.data.iter();
                others.any(|other| own_name(other) == own_name(path))
            });
            if let Some(path) = twice {
                return both(format!("each brings a file {path}."));
            }
        }
    }
    Ok(())
}

/// Or the one in the other.
fn is_in_the_same_place(one: &str, other: &str) -> bool {
    let whole = |place: &str| place.trim_end_matches('/').to_lowercase() + "/";
    let (one, other) = (whole(one), whole(other));
    one.starts_with(&other) || other.starts_with(&one)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::path::PathBuf;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const SOURCE: &str = "https://example.org/scripts";

    /// Knows no recipe but these, and has every file in every version.
    struct Copies(Vec<Recipe>);

    impl ApprovedScripts for Copies {
        fn approved(&self) -> Vec<String> {
            vec![SOURCE.to_string()]
        }

        fn suggested(&self, _: &str, name: &str) -> Option<Recipe> {
            self.0.iter().find(|recipe| recipe.name == name).cloned()
        }

        fn to_bring(
            &self,
            name: &str,
        ) -> Option<Result<(Recipe, AdminScriptVersion), SourceProblem>> {
            let recipe = self.suggested(SOURCE, name)?;
            let version = self.version(SOURCE, &commit(), "");
            Some(version.map(|version| (recipe, version)))
        }

        fn files(&self, _: &str, _: &str, path: &str) -> Result<Vec<ScriptFile>, SourceProblem> {
            let path = path.rsplit('/').next().unwrap_or(path).to_string();
            let contents = Vec::new();
            Ok(vec![ScriptFile { path, contents }])
        }

        fn version(
            &self,
            _: &str,
            commit: &str,
            _: &str,
        ) -> Result<AdminScriptVersion, SourceProblem> {
            Ok(AdminScriptVersion {
                commit: commit.to_string(),
                date: String::new(),
                tag: None,
                message: String::new(),
                tried: false,
            })
        }

        fn newer(&self, _: &str, _: &str, _: &str) -> u32 {
            0
        }
    }

    fn commit() -> String {
        "0".repeat(40)
    }

    fn recipe(name: &str, more: Value) -> Recipe {
        let mut recipe = json!({
            "name": name, "source": SOURCE, "path": format!("{name}.lua"),
            "place": format!("{name}.lua"), "module": format!("custom.{name}"),
        });
        let more = more.as_object().unwrap().clone();
        recipe.as_object_mut().unwrap().extend(more);
        serde_json::from_value(recipe).unwrap()
    }

    /// What comes of asking for all of `asked`, with what may be needed in `known`.
    fn chosen(asked: &[Recipe], known: &[Recipe]) -> Result<Vec<String>, NotChanged> {
        let name = format!("lerevar-choice-{}", uuid::Uuid::new_v4());
        let scratch = Scratch(std::env::temp_dir().join(name));
        let tes3mp = scratch.0.join("tes3mp");
        std::fs::create_dir_all(tes3mp.join("server/scripts/custom/byHand")).unwrap();
        let cfg = "[Plugins]\nhome = ./server\n";
        std::fs::write(tes3mp.join("tes3mp-server-default.cfg"), cfg).unwrap();
        let own = tes3mp.join("server/scripts/custom/owners.lua");
        std::fs::write(own, "").unwrap();
        let choices: Vec<_> = asked
            .iter()
            .map(|recipe| AdminScriptChoice {
                name: recipe.name.clone(),
                source: SOURCE.to_string(),
                commit: commit(),
                recipe: Some(recipe.clone()),
                settings: Default::default(),
            })
            .collect();
        let given = Given {
            sets: &Sets::of(&scratch.0.join("data")),
            current: None,
            sources: &Copies(known.to_vec()),
            instance_root: &scratch.0,
        };
        let scripts = given.choose(&choices)?;
        Ok(scripts
            .into_iter()
            .map(|(script, _)| script.recipe.name)
            .collect())
    }

    #[test]
    fn what_a_script_needs_comes_before_it() {
        let needing = |name: &str, needs: &[&str]| recipe(name, json!({ "needs": needs }));
        let (a, b) = (needing("a", &["b"]), needing("b", &["c"]));
        let (c, d) = (needing("c", &[]), needing("d", &[]));
        let known = [b.clone(), c.clone()];
        assert_eq!(
            chosen(&[a.clone(), d.clone()], &known).unwrap(),
            ["d", "c", "b", "a"]
        );
        assert_eq!(chosen(&[d, c.clone()], &known).unwrap(), ["d", "c"]);

        let refused = chosen(std::slice::from_ref(&a), &[b]).unwrap_err();
        assert!(
            refused.message.contains("b needs the script c"),
            "{refused:?}"
        );
        let circle = needing("c", &["a"]);
        let refused = chosen(&[a, circle], &known).unwrap_err();
        assert!(refused.message.contains("in a circle"), "{refused:?}");
    }

    #[test]
    fn scripts_that_cannot_both_be_there_are_refused() {
        let folder = |name: &str, place: &str, module: &str| {
            recipe(
                name,
                json!({"place": place, "module": module, "path": "main.lua"}),
            )
        };
        let first = recipe(
            "first",
            json!({"global": "Shared", "config": {"on": true}, "data": ["a/b.json"]}),
        );
        for (other, named) in [
            (recipe("FIRST", json!({})), "two scripts of the name"),
            (
                recipe("x", json!({"place": "First.lua", "module": "custom.First"})),
                "First.lua for itself",
            ),
            (recipe("x", json!({"global": "Shared"})), "the name Shared"),
            (
                recipe("x", json!({"config": {"on": false}})),
                "each sets on",
            ),
            (recipe("x", json!({"data": ["B.json"]})), "a file B.json"),
        ] {
            let refused = chosen(&[first.clone(), other], &[]).unwrap_err();
            assert_eq!(refused.reason, Reason::NotNow, "{refused:?}");
            assert!(refused.message.contains(named), "{refused:?}");
        }
        let both = [
            folder("outer", "outer/", "custom.outer.main"),
            folder("inner", "outer/inner/", "custom.outer.inner.main"),
        ];
        assert!(chosen(&both, &[]).is_err());
        let agreeing = recipe("x", json!({"config": {"on": true}, "data": ["c.json"]}));
        assert!(chosen(&[first, agreeing], &[]).is_ok());
    }

    #[test]
    fn what_the_owner_has_put_there_is_not_loaded_twice() {
        for place in ["owners.lua", "byHand/"] {
            let module = match place {
                "byHand/" => "custom.byHand.main",
                _ => "custom.owners",
            };
            let script = recipe(
                "x",
                json!({"place": place, "module": module, "path": "main.lua"}),
            );
            let refused = chosen(&[script], &[]).unwrap_err();
            assert!(refused.message.contains(place), "{refused:?}");
        }
    }

    #[test]
    fn a_recipe_that_a_co_admin_sent_is_checked() {
        for wrong in [
            json!({"global": "tes3mp"}),
            json!({"module": "custom.x\" .. os.exit() .. \""}),
            json!({"place": "../x.lua"}),
            json!({"place": "x/", "module": "custom.x.other"}),
            json!({"source": "https://example.org/another"}),
        ] {
            let refused = chosen(&[recipe("x", wrong.clone())], &[]).unwrap_err();
            assert_eq!(refused.reason, Reason::BadRequest, "{wrong}: {refused:?}");
        }
    }
}
