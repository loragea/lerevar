//! `lerevar-cli admin scripts …`: the server scripts of one server.
//!
//! `lerevar_core::admin_client::scripts` speaks with the host. What is here puts a change
//! together, since the host takes only a whole choice, and prints ([`super::render_scripts`]).

use std::collections::BTreeSet;
use std::io::Write;

use lerevar_core::admin::{
    AdminFoundScript, AdminFoundScripts, AdminOfferedScript, AdminScriptChoice, AdminScriptSetting,
    AdminScriptSettings, AdminScriptSource, AdminScriptSources, AdminScriptVersion,
    AdminScriptsBack, AdminScriptsChange, AdminServerScript, AdminServerScripts,
};
use lerevar_core::admin_client::scripts::{
    change_scripts, dismiss_problem, read_found, read_script_settings, read_scripts, read_sources,
    read_versions, take_back,
};
use lerevar_core::admin_client::{host_words, AdminClient, AdminProblem, AdminProblemKind};
use lerevar_core::server_scripts::work_out::Answers;
use serde_json::{Map, Value};

use super::{raw, render_scripts as render, token};
use crate::cli::{AdminOptions, ScriptSettingsAction, ScriptsAction};

const TOO_OLD: &str = "This host is older than server scripts, or there is no Lerevar host at \
                       this address. The server's owner can update it.";

pub async fn run(
    client: &AdminClient,
    options: &AdminOptions,
    action: Option<&ScriptsAction>,
    out: &mut dyn Write,
) -> Result<(), String> {
    // As it is written behind --host in the commands that are printed. The sources are not
    // at the address of a server beside the first, so the two stay apart.
    let address = match &options.server {
        None => client.base_url().to_string(),
        Some(name) => {
            let host = host_of(client, options)?;
            let host = host.as_ref().unwrap_or(client).base_url();
            format!("{host} --server {name}")
        }
    };
    let address = address.as_str();
    match action {
        None => {
            let has = scripts_of(client).await?;
            show(options, &has, out, |out| {
                render::scripts(&has, address, out)
            })
        }
        Some(ScriptsAction::Available {
            source: Some(asked),
        }) => {
            let sources = sources_of(client, options).await?;
            let source = find_source(&sources, asked)?;
            let host = host_of(client, options)?;
            let host = host.as_ref().unwrap_or(client);
            let (_, mut found) = found_in(host, &source.address).await?;
            found.scripts.retain(|script| !is_offered(script, source));
            show(options, &found, out, |out| {
                render::found(&found, &source.address, out)
            })
        }
        Some(ScriptsAction::Available { source: None }) => {
            let has = scripts_of(client).await?;
            let sources = sources_of(client, options).await?;
            show(options, &sources, out, |out| {
                render::available(&sources, &has, out)
            })
        }
        Some(ScriptsAction::Add {
            name,
            version,
            source,
            file,
            line,
            needs,
        }) => {
            let has = changeable(client).await?;
            let host = host_of(client, options)?;
            let host = host.as_ref().unwrap_or(client);
            let sources = read_sources(host).await?.ok_or(TOO_OLD)?;
            let told = file.is_some() || line.is_some() || needs.is_some();
            if let Some(asked) = source {
                let source = find_source(&sources, asked)?;
                let mut offers = source.scripts.iter();
                if told || !offers.any(|one| one.recipe.name == *name) {
                    let needs = needs.as_deref().map(|needs| {
                        let names = needs.split(',').map(str::trim);
                        let names = names.filter(|name| !name.is_empty());
                        names.map(str::to_string).collect()
                    });
                    let said = Answers {
                        file: file.clone().unwrap_or_default(),
                        line: line.clone(),
                        needs,
                    };
                    let (chosen, new) =
                        worked_out(host, source, name, version.as_deref(), said, &has).await?;
                    let mut wanted = choices(&has.scripts);
                    wanted.retain(|one| one.name != *name);
                    wanted.extend(new);
                    let now = change(client, &has, wanted).await?;
                    return show(options, &now, out, |out| {
                        render::added(name, &chosen, &has, &now, address, out)
                    });
                }
            }
            let (offered, source) = find_offered(&sources, name, source.as_deref())?;
            if !offered.lacks.is_empty() {
                return Err(format!(
                    "{name} needs {}, and the owner of this host has not allowed the source of \
                     that. Ask them to.",
                    host_words(&offered.lacks.join(" and "))
                ));
            }
            let chosen = match version {
                None => offered.version.clone().ok_or_else(|| {
                    format!(
                        "The host has no copy of {} yet. Try again in a few minutes.",
                        host_words(&source.address)
                    )
                })?,
                Some(asked) => {
                    let versions = read_versions(host, &source.address, &offered.recipe.path);
                    find_version(versions.await?, asked, name)?
                }
            };
            let is_there = has.scripts.iter().find(|one| one.name == *name);
            if is_there
                .is_some_and(|one| one.commit == chosen.commit && one.source == source.address)
            {
                return Err(format!(
                    "The server has {name} in this version already. Nothing was changed."
                ));
            }
            let mut wanted = choices(&has.scripts);
            wanted.retain(|one| one.name != *name);
            wanted.push(AdminScriptChoice {
                name: name.clone(),
                source: source.address.clone(),
                commit: chosen.commit.clone(),
                recipe: None,
                settings: Map::new(),
            });
            let now = change(client, &has, wanted).await?;
            show(options, &now, out, |out| {
                render::added(name, &chosen, &has, &now, address, out)
            })
        }
        // Without a name it is all of them, which the host takes also where nothing else can
        // be changed.
        Some(ScriptsAction::Remove { name: None, .. }) => {
            let has = scripts_of(client).await?;
            if has.scripts.is_empty() {
                return Err("The server has no scripts. Nothing was changed.".to_string());
            }
            let now = change(client, &has, Vec::new()).await?;
            show(options, &now, out, |out| {
                render::all_removed(&has, &now, address, out)
            })
        }
        Some(ScriptsAction::Remove {
            name: Some(name), ..
        }) => {
            let has = changeable(client).await?;
            of_the_server(&has, name)?;
            let leaving = leaving_with(&has.scripts, name);
            let mut wanted = choices(&has.scripts);
            wanted.retain(|one| !leaving.contains(one.name.as_str()));
            let now = change(client, &has, wanted).await?;
            show(options, &now, out, |out| {
                render::removed(name, &leaving, &has, &now, address, out)
            })
        }
        Some(ScriptsAction::Back { set }) => {
            // The host may take this where nothing can be added: it needs no source, and to go
            // back to no scripts no fence either.
            let has = scripts_of(client).await?;
            let to = match set {
                Some(set) => *set,
                None => match has.to_go_back_to() {
                    Some(earlier) => earlier.set,
                    None if has.earlier.is_empty() => {
                        return Err(
                            "There is no earlier choice of scripts to go back to. Nothing \
                                    was changed."
                                .to_string(),
                        )
                    }
                    None => {
                        return Err("With each of the earlier choices a script has stopped the \
                                    game, or the owner no longer allows a source. `scripts` \
                                    lists them, and `scripts back <number>` goes back to one \
                                    that stopped the game all the same. Nothing was changed."
                            .to_string())
                    }
                },
            };
            let back = AdminScriptsBack { set: has.set, to };
            let now = take_back(client, &back).await.map_err(in_words)?;
            show(options, &now, out, |out| {
                render::taken_back(to, &now, address, out)
            })
        }
        Some(ScriptsAction::Settings { name, action: None }) => {
            let settings = read_script_settings(client, name).await?;
            show(options, &settings, out, |out| {
                render::settings(name, &settings, address, out)
            })
        }
        Some(ScriptsAction::Settings {
            name,
            action: Some(ScriptSettingsAction::Set { values }),
        }) => {
            let has = changeable(client).await?;
            of_the_server(&has, name)?;
            let settings = read_script_settings(client, name).await?;
            let values = new_values(name, &settings, values)?;
            let mut wanted = choices(&has.scripts);
            for one in &mut wanted {
                if one.name == *name {
                    one.settings = values.clone();
                }
            }
            let now = change(client, &has, wanted).await?;
            show(options, &now, out, |out| {
                render::set(name, &values, &now, address, out)
            })
        }
        Some(ScriptsAction::Dismiss) => {
            let now = dismiss_problem(client).await?;
            show(options, &now, out, render::dismissed)
        }
    }
}

/// With `--json` the host's answer, and else what `summary` prints.
fn show(
    options: &AdminOptions,
    answer: &impl serde::Serialize,
    out: &mut dyn Write,
    summary: impl FnOnce(&mut dyn Write) -> Result<(), String>,
) -> Result<(), String> {
    if !options.json {
        return summary(out);
    }
    let answer = serde_json::to_string_pretty(answer).map_err(|error| error.to_string())?;
    raw(&answer, out)
}

async fn scripts_of(client: &AdminClient) -> Result<AdminServerScripts, String> {
    Ok(read_scripts(client).await?.ok_or(TOO_OLD)?)
}

/// For a change, which is based on what the server has.
async fn changeable(client: &AdminClient) -> Result<AdminServerScripts, String> {
    let has = scripts_of(client).await?;
    if has.can_change {
        return Ok(has);
    }
    let why = has.cannot_change_because.as_deref();
    let all = match has.scripts.is_empty() {
        true => "",
        false => " All of them together can be taken out, with `scripts remove --all`.",
    };
    Err(format!(
        "The scripts of this server cannot be changed. {}{all}",
        why.unwrap_or("The host does not say why.")
    ))
}

/// The client for the host's own address, where its sources are. `None` when that is where
/// `client` goes.
fn host_of(client: &AdminClient, options: &AdminOptions) -> Result<Option<AdminClient>, String> {
    let Some(name) = &options.server else {
        return Ok(None);
    };
    // As `connect` has put it there.
    let host = client.base_url().strip_suffix(&format!("/{name}"));
    let host = host.ok_or("The address of the host itself is not known.")?;
    let token = token::resolve_token(
        options.token.as_deref(),
        options.token_file.as_deref(),
        token::token_from_environment().as_deref(),
    )?;
    AdminClient::new(host, options.port, token).map(Some)
}

async fn sources_of(
    client: &AdminClient,
    options: &AdminOptions,
) -> Result<AdminScriptSources, String> {
    let host = host_of(client, options)?;
    let sources = read_sources(host.as_ref().unwrap_or(client)).await?;
    Ok(sources.ok_or(TOO_OLD)?)
}

async fn change(
    client: &AdminClient,
    has: &AdminServerScripts,
    scripts: Vec<AdminScriptChoice>,
) -> Result<AdminServerScripts, String> {
    if !scripts.is_empty() {
        eprintln!(
            "The host tries the scripts in a server of their own first. That takes up to a \
             minute, and those who play notice nothing."
        );
    }
    let change = AdminScriptsChange {
        set: has.set,
        scripts,
    };
    change_scripts(client, &change).await.map_err(in_words)
}

fn in_words(problem: AdminProblem) -> String {
    match problem.kind {
        AdminProblemKind::Changed => "Somebody else has changed the scripts of this server in the \
             meantime, so nothing was done. Look at them with `scripts`, then try again."
            .to_string(),
        AdminProblemKind::NoAnswer => format!(
            "{} The change may have been made all the same: `scripts` shows it.",
            problem.message
        ),
        AdminProblemKind::Conflict => format!(
            "{}\nThe server keeps the scripts that it has.",
            problem.message
        ),
        _ => problem.into(),
    }
}

/// What the server has, as a choice that changes nothing.
fn choices(scripts: &[AdminServerScript]) -> Vec<AdminScriptChoice> {
    let choice = |script: &AdminServerScript| AdminScriptChoice {
        name: script.name.clone(),
        source: script.source.clone(),
        commit: script.commit.clone(),
        recipe: None,
        settings: Map::new(),
    };
    scripts.iter().map(choice).collect()
}

fn of_the_server<'a>(
    has: &'a AdminServerScripts,
    name: &str,
) -> Result<&'a AdminServerScript, String> {
    let found = has.scripts.iter().find(|script| script.name == name);
    found.ok_or_else(|| {
        let names: Vec<_> = has.scripts.iter().map(|one| one.name.as_str()).collect();
        match names.is_empty() {
            true => format!("The server has no script {name:?}, and no other either."),
            false => format!(
                "The server has no script {name:?}. It has {}.",
                host_words(&names.join(", "))
            ),
        }
    })
}

/// `name` and all that does not work without it.
fn leaving_with<'a>(scripts: &'a [AdminServerScript], name: &'a str) -> BTreeSet<&'a str> {
    let mut leaving = BTreeSet::from([name]);
    loop {
        let before = leaving.len();
        for script in scripts {
            if leaving.contains(script.name.as_str()) {
                leaving.extend(script.needed_by.iter().map(String::as_str));
            }
        }
        if leaving.len() == before {
            return leaving;
        }
    }
}

fn is_address(source: &AdminScriptSource, asked: &str) -> bool {
    let plain = |address: &str| address.trim_end_matches('/').to_ascii_lowercase();
    plain(&source.address) == plain(asked)
}

fn find_source<'a>(
    sources: &'a AdminScriptSources,
    asked: &str,
) -> Result<&'a AdminScriptSource, String> {
    if sources.sources.is_empty() {
        return Err(render::NO_SOURCES.to_string());
    }
    let mut all = sources.sources.iter();
    all.find(|source| is_address(source, asked)).ok_or_else(|| {
        format!(
            "The owner of this host has not allowed {asked}. They can do that in a shell on the \
             host, with `lerevar-host scripts approve`."
        )
    })
}

/// Whether Lerevar knows a script that was found.
fn is_offered(script: &AdminFoundScript, source: &AdminScriptSource) -> bool {
    let path = script.recipe.as_ref().map(|recipe| &recipe.path);
    let mut offers = source.scripts.iter();
    offers.any(|one| one.recipe.name == script.name && Some(&one.recipe.path) == path)
}

/// What is in the newest version of a source, and which one that is.
async fn found_in(host: &AdminClient, source: &str) -> Result<(String, AdminFoundScripts), String> {
    eprintln!("The host reads through all that is there. That takes some seconds.");
    let newest = newest(host, source, "", source).await?;
    let found = read_found(host, source, &newest.commit, None).await?;
    Ok((newest.commit, found))
}

async fn newest(
    host: &AdminClient,
    source: &str,
    path: &str,
    of: &str,
) -> Result<AdminScriptVersion, String> {
    let versions = read_versions(host, source, path).await?;
    let newest = versions.into_iter().next();
    newest.ok_or_else(|| format!("The host knows no version of {}.", host_words(of)))
}

/// A script that Lerevar does not know with what it needs from the same source, each with its
/// recipe, and the version of the script itself. `said.file` may be empty.
async fn worked_out(
    host: &AdminClient,
    source: &AdminScriptSource,
    name: &str,
    version: Option<&str>,
    mut said: Answers,
    has: &AdminServerScripts,
) -> Result<(AdminScriptVersion, Vec<AdminScriptChoice>), String> {
    let address = &source.address;
    let (commit, found) = found_in(host, address).await?;
    let by_name = found.scripts.iter().find(|script| script.name == name);
    let is_told = !said.file.is_empty() || said.line.is_some() || said.needs.is_some();
    if said.file.is_empty() {
        let script = by_name.ok_or_else(|| {
            format!(
                "The host finds no script {name:?} there. `scripts available --source {address}` \
                 lists what it finds, and --file says which file it is."
            )
        })?;
        said.file = script.file.clone();
    }
    let answered = match is_told {
        true => {
            read_found(host, address, &commit, Some(&said))
                .await?
                .scripts
        }
        false => Vec::new(),
    };
    let script = answered
        .first()
        .or(by_name)
        .ok_or("The host has no answer.")?;
    if script.name != name {
        return Err(format!(
            "The host calls this script {}. Add it by that name.",
            host_words(&script.name)
        ));
    }

    let mut chosen = None;
    let mut choices = Vec::new();
    let mut wanted = vec![script];
    let mut at = 0;
    while let Some(script) = wanted.get(at).copied() {
        at += 1;
        let recipe = script
            .recipe
            .as_ref()
            .ok_or_else(|| render::question(script, address))?;
        let of_it = match version.filter(|_| at == 1) {
            Some(asked) => {
                let versions = read_versions(host, address, &recipe.path).await?;
                find_version(versions, asked, name)?
            }
            None => newest(host, address, &recipe.path, &recipe.name).await?,
        };
        choices.push(AdminScriptChoice {
            name: recipe.name.clone(),
            source: address.clone(),
            commit: of_it.commit.clone(),
            recipe: Some(recipe.clone()),
            settings: Map::new(),
        });
        chosen.get_or_insert(of_it);
        for need in &recipe.needs {
            let is_there = has.scripts.iter().any(|one| one.name == *need)
                || wanted.iter().any(|one| one.name == *need);
            // The host brings along what Lerevar knows, and says what nobody does.
            let beside = found.scripts.iter().find(|one| one.name == *need);
            wanted.extend(beside.filter(|one| !is_there && !is_offered(one, source)));
        }
    }
    let chosen = chosen.ok_or("The host has no answer.")?;
    Ok((chosen, choices))
}

fn find_offered<'a>(
    sources: &'a AdminScriptSources,
    name: &str,
    source: Option<&str>,
) -> Result<(&'a AdminOfferedScript, &'a AdminScriptSource), String> {
    if sources.sources.is_empty() {
        return Err(render::NO_SOURCES.to_string());
    }
    let from = |one: &&AdminScriptSource| source.is_none_or(|source| is_address(one, source));
    let found: Vec<_> = sources
        .sources
        .iter()
        .filter(from)
        .flat_map(|source| source.scripts.iter().map(move |script| (script, source)))
        .filter(|(script, _)| script.recipe.name.eq_ignore_ascii_case(name))
        .collect();
    match found[..] {
        [one] if one.0.recipe.name == name => Ok(one),
        [(script, _)] => Err(format!(
            "There is no script {name:?}, but there is {}.",
            host_words(&script.recipe.name)
        )),
        [] => Err(format!(
            "There is no script {name:?} in what the owner of this host has allowed. `scripts \
             available` lists those that Lerevar knows, and `scripts available --source \
             <address>` has the host look for others."
        )),
        _ => Err(format!(
            "There is more than one {name}. Say which with --source: {}",
            found
                .iter()
                .map(|(_, source)| host_words(&source.address))
                .collect::<Vec<_>>()
                .join(" or ")
        )),
    }
}

fn find_version(
    versions: Vec<AdminScriptVersion>,
    asked: &str,
    name: &str,
) -> Result<AdminScriptVersion, String> {
    /// So many letters of a commit are what `git` shows.
    const FEWEST: usize = 7;
    let is_hash = asked.len() >= FEWEST && asked.bytes().all(|b| b.is_ascii_hexdigit());
    let hash = asked.to_ascii_lowercase();
    let by_tag = |one: &AdminScriptVersion| one.tag.as_deref() == Some(asked);
    let by_hash = |one: &AdminScriptVersion| is_hash && one.commit.starts_with(&hash);
    let tagged = versions.iter().find(|one| by_tag(one));
    if let Some(found) = tagged.or_else(|| versions.iter().find(|one| by_hash(one))) {
        return Ok(found.clone());
    }
    let mut known: Vec<_> = versions.iter().take(5).map(render::version).collect();
    known.insert(0, String::new());
    Err(format!(
        "The host knows no version {asked:?} of {name}. A version is a tag, or at least \
         {FEWEST} letters of a commit. The newest are:{}",
        known.join("\n    ")
    ))
}

/// The settings that `values` name, each with the type that it has.
fn new_values(
    script: &str,
    settings: &AdminScriptSettings,
    values: &[String],
) -> Result<Map<String, Value>, String> {
    let mut new = Map::new();
    for text in values {
        // A key may have a "=" in it too.
        let of_text = |entry: &AdminScriptSetting| {
            Some(
                text.strip_prefix(&entry.key)?
                    .strip_prefix('=')?
                    .to_string(),
            )
        };
        let entries = settings.entries.iter();
        let found = entries.filter_map(|entry| Some((entry, of_text(entry)?)));
        let (entry, value) = found
            .max_by_key(|(entry, _)| entry.key.len())
            .ok_or_else(|| {
                format!(
                    "{script} has no setting for {text:?}. Write <key>=<value>, with a key that \
                 `scripts settings {script}` shows."
                )
            })?;
        new.insert(entry.key.clone(), of_the_type(entry, value)?);
    }
    Ok(new)
}

fn of_the_type(entry: &AdminScriptSetting, text: String) -> Result<Value, String> {
    let parsed: Option<Value> = serde_json::from_str(text.trim()).ok();
    let (value, wanted) = match &entry.value {
        Value::String(_) => (Some(Value::String(text.clone())), "a text"),
        Value::Bool(_) => (parsed.filter(Value::is_boolean), "true or false"),
        Value::Number(_) => (
            parsed.filter(Value::is_number),
            "a number, such as 12 or 0.5",
        ),
        Value::Array(_) => (
            parsed.filter(Value::is_array),
            "a list, such as [1, 2] or [\"a\", \"b\"]",
        ),
        Value::Object(_) => (
            parsed.filter(Value::is_object),
            "a table, such as {\"a\": 1}",
        ),
        Value::Null => (parsed, "a value as JSON"),
    };
    let key = host_words(&entry.key);
    value.ok_or_else(|| format!("{key} has to be {wanted}, not {text:?}."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(entries: Value) -> AdminScriptSettings {
        let entries: Vec<_> = entries
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| json!({"key": key, "value": value, "default": value}))
            .collect();
        serde_json::from_value(json!({"kind": "file", "entries": entries, "dropped": []})).unwrap()
    }

    #[test]
    fn a_value_has_the_type_of_the_one_before() {
        let has = settings(json!({
            "on": true, "days": 3, "text": "1", "list": [1], "/a": "x", "/a=b": 1}));
        let new = |text: &str| new_values("bank", &has, &[text.to_string()]);
        for (text, key, value) in [
            ("on=false", "on", json!(false)),
            ("days=7", "days", json!(7)),
            ("days=0.5", "days", json!(0.5)),
            ("text=7", "text", json!("7")),
            ("text=", "text", json!("")),
            ("text= a = b ", "text", json!(" a = b ")),
            ("list=[2, 3]", "list", json!([2, 3])),
            ("/a=c", "/a", json!("c")),
            ("/a=b=2", "/a=b", json!(2)),
        ] {
            assert_eq!(
                new(text).unwrap(),
                Map::from_iter([(key.to_string(), value)])
            );
        }
        for (text, says) in [
            ("on=yes", "true or false"),
            ("on=1", "true or false"),
            ("days=many", "a number"),
            ("days=\"7\"", "a number"),
            ("list=1", "a list"),
            ("off=1", "scripts settings bank"),
            ("on", "scripts settings bank"),
        ] {
            let error = new(text).unwrap_err();
            assert!(error.contains(says), "{text}: {error}");
        }
    }

    #[test]
    fn a_version_is_a_tag_or_the_beginning_of_a_commit() {
        let version = |commit: &str, tag: Option<&str>| AdminScriptVersion {
            commit: commit.repeat(4),
            date: "2022-04-02T10:00:00Z".to_string(),
            tag: tag.map(str::to_string),
            message: "Fix it".to_string(),
            tried: false,
        };
        let all = vec![
            version("0123456789", None),
            version("abcdef0123", Some("1.2")),
            version("9876543210", Some("0123456")),
        ];
        let found = |asked: &str| find_version(all.clone(), asked, "bank");
        assert_eq!(found("1.2").unwrap().commit, all[1].commit);
        assert_eq!(found("ABCDEF0").unwrap().commit, all[1].commit);
        assert_eq!(found("0123456").unwrap().commit, all[2].commit);
        assert_eq!(found("01234567").unwrap().commit, all[0].commit);
        for asked in ["", "012345", "1.3", "main"] {
            let error = found(asked).unwrap_err();
            assert!(error.contains("1.2"), "{error}");
        }
    }
}
