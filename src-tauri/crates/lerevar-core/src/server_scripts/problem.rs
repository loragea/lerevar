//! Which script stopped a game, and keeping that until somebody has seen it.
//!
//! Any error in a script ends TES3MP 0.8.1. [`GameOutput`] listens to what the game prints,
//! and when the game has ended unasked it says which script it was:
//!
//! 1. The error that TES3MP ended with stands behind `what():` in its error output. The
//!    loader puts `[Lerevar] script <name> failed` before an error, wherever it can.
//! 2. It cannot where TES3MP calls a script by itself, as in a timer. Then the error begins
//!    with the script's file.
//! 3. A game that ended without an error, as a script can have it, may have been busy with
//!    starting a script.
//!
//! **All of it can be made up.** Scripts print what they like, and what players say in the
//! game is in its output too. So words in the usual output count for the third case only, and
//! no script counts that the server does not have. A script that wants to can still blame
//! another. What comes of that is a wrong name in a message.
//!
//! The answer is kept in `data/.lerevar/scripts/problem.json`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::Recipe;
use crate::admin::AdminScriptProblem;
use crate::instance_data::{lerevar_dir, replace_file};
use crate::sync_client::types::ProcessStream;

/// How much is kept of the error that a game ended with. That of a missing module has about
/// fifty lines.
const MOST_LINES: usize = 200;
const LONGEST_LINE: usize = 2_000;
/// In letters. What a co-admin is told.
const LONGEST_ERROR: usize = 500;

/// Where the game sees the files of the scripts. Lua names them by their path, and of a long
/// one only the end, after three dots.
const SCRIPTS: &str = "/lerevar/scripts/custom/";

/// What the C++ runtime writes when a program ends with an error that nobody has caught.
const ERROR: &str = "  what():  ";
/// What the loader begins its lines with.
const MARK: &str = "[Lerevar] ";

/// What one run of a game printed, as far as it can tell why the game ended.
#[derive(Default)]
pub struct GameOutput {
    /// Nobody is told these.
    passwords: Vec<String>,
    heard: Mutex<Heard>,
    /// A listener is gone.
    ended: Condvar,
}

#[derive(Default)]
struct Heard {
    listeners: usize,
    /// The last error behind `what():`, and what followed.
    error: Vec<String>,
    /// The script that is being started.
    starting: Option<String>,
    last: String,
}

/// Hands on what a game writes to one of its two outputs, until it is dropped.
pub struct Listener {
    output: Arc<GameOutput>,
    stream: ProcessStream,
}

impl GameOutput {
    /// `password` is the one that the game was started with, if it has one.
    pub fn new(password: Option<&str>) -> Arc<Self> {
        let passwords = password.filter(|password| !password.is_empty());
        Arc::new(Self {
            passwords: passwords.map(str::to_string).into_iter().collect(),
            ..Self::default()
        })
    }

    /// For the thread that reads `stream`. Both are to be made before the game can end.
    pub fn listener(self: &Arc<Self>, stream: ProcessStream) -> Listener {
        self.heard().listeners += 1;
        Listener {
            output: self.clone(),
            stream,
        }
    }

    /// Which of `scripts` stopped the game, which has ended without being asked to. `None` if
    /// it was no script, or nobody can tell.
    ///
    /// The last lines of a game may be read after it is gone. This waits for them, and for
    /// `patience` at most: something that a script has left running may hold the output open.
    pub fn what_stopped_it(
        &self,
        scripts: &[&Recipe],
        patience: Duration,
    ) -> Option<AdminScriptProblem> {
        let heard = self
            .ended
            .wait_timeout_while(self.heard(), patience, |heard| heard.listeners > 0);
        let (heard, _) = heard.unwrap_or_else(PoisonError::into_inner);
        let (script, error) = heard.what_stopped_it(scripts)?;
        Some(AdminScriptProblem {
            script,
            error: self.for_co_admins(&error),
            at: chrono::Utc::now().to_rfc3339(),
        })
    }

    fn heard(&self) -> MutexGuard<'_, Heard> {
        self.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `text` on one line, cut to a length, and without a password.
    fn for_co_admins(&self, text: &str) -> String {
        let on_one_line = |text: &str| -> String {
            text.chars()
                .map(|c| if c.is_whitespace() { ' ' } else { c })
                .filter(|c| !c.is_control())
                .collect()
        };
        let mut text = on_one_line(text);
        for password in &self.passwords {
            // Its blanks are changed like those in the text, or it would not be found there.
            let password = &on_one_line(password);
            text = text.replace(password, "(not shown)");
            // Of one at the end of a line that was cut there is only a part.
            let mut begins = password.char_indices().rev().map(|(at, _)| at);
            let part = begins.find(|at| text.ends_with(&password[..*at]));
            text.truncate(text.len() - part.unwrap_or(0));
        }
        if text.chars().count() > LONGEST_ERROR {
            text = text.chars().take(LONGEST_ERROR).collect();
            text.push('…');
        }
        text
    }
}

impl Listener {
    /// A line without its end.
    pub fn hear(&self, line: &str) {
        let mut end = line.len().min(LONGEST_LINE);
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        self.output.heard().hear(&self.stream, &line[..end]);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.output.heard().listeners -= 1;
        self.output.ended.notify_all();
    }
}

impl Heard {
    fn hear(&mut self, stream: &ProcessStream, line: &str) {
        if !line.trim().is_empty() {
            self.last = line.to_string();
        }
        if matches!(stream, ProcessStream::Stderr) {
            if let Some(error) = line.strip_prefix(ERROR) {
                self.error = vec![error.to_string()];
            } else if (1..MOST_LINES).contains(&self.error.len()) {
                self.error.push(line.to_string());
            }
            return;
        }
        let Some(said) = line.strip_prefix(MARK) else {
            return;
        };
        if let Some(script) = said.strip_prefix("loading ") {
            self.starting = Some(script.to_string());
        } else if let Some(running) = said.strip_prefix("running ") {
            self.starting = running.split(' ').next().map(str::to_string);
        } else if matches!(said, "all scripts loaded" | "all scripts started") {
            self.starting = None;
        }
    }

    /// The name of a script, and what is known of its error.
    fn what_stopped_it(&self, scripts: &[&Recipe]) -> Option<(String, String)> {
        let is_one = |name: &str| scripts.iter().any(|script| script.name == name);
        if self.error.is_empty() {
            let script = self.starting.clone().filter(|name| is_one(name))?;
            let error = format!(
                "The game ended while this script was starting. The last that it said: {}",
                self.last
            );
            return Some((script, error));
        }

        let first = &self.error[0];
        // An error at loading is within one of TES3MP's own.
        let first = match first.starts_with("Lua script ") {
            true => first.split_once(": \"").map_or("", |(_, error)| error),
            false => first,
        };
        let named = first.strip_prefix(MARK).and_then(|said| {
            let (name, error) = said.strip_prefix("script ")?.split_once(" failed: ")?;
            is_one(name).then(|| (name.to_string(), error))
        });
        let (script, first) = match named {
            Some(named) => named,
            None => {
                let mut lines = self.error.iter();
                (lines.find_map(|line| script_in(line, scripts))?, first)
            }
        };
        // Then comes the way through the code, or what the shell round the game says.
        let is_error = |line: &&String| {
            !line.starts_with("stack traceback:")
                && !line.starts_with('\t')
                && !line.contains("tes3mp-server: line ")
        };
        let more = self.error[1..].iter().take_while(is_error);
        let error = [first]
            .into_iter()
            .chain(more.map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        Some((script, error.replace(SCRIPTS, "")))
    }
}

/// The script that the first file in `line` with a line number belongs to.
fn script_in(line: &str, scripts: &[&Recipe]) -> Option<String> {
    let mut rest = line;
    while let Some(end) = rest.find(".lua:") {
        let path = &rest[..end + ".lua".len()];
        let whole = path.rfind(SCRIPTS).map(|at| &path[at + SCRIPTS.len()..]);
        let cut = path.rfind("...").map(|at| &path[at + "...".len()..]);
        let is_in = |script: &&&Recipe| match (whole, cut) {
            (Some(file), _) if script.place.ends_with('/') => file.starts_with(&script.place),
            (Some(file), _) => file == script.place,
            (None, Some(end)) => is_end_in(end, &script.place),
            (None, None) => false,
        };
        if let Some(script) = scripts.iter().find(is_in) {
            return Some(script.name.clone());
        }
        rest = &rest[path.len()..];
    }
    None
}

/// Whether `end` is that of the path of a file in `place`. Of a folder at least its own name
/// has to be there.
fn is_end_in(end: &str, place: &str) -> bool {
    let whole = format!("{SCRIPTS}{place}");
    let Some(folder) = whole.strip_suffix('/') else {
        return whole.ends_with(end);
    };
    let name = folder.rfind('/').map_or(0, |at| at + 1);
    let mut ends = whole.char_indices().take_while(|(at, _)| *at <= name);
    ends.any(|(at, _)| end.starts_with(&whole[at..]))
}

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Kept {
    version: u32,
    /// The set that the game was started with.
    set: u32,
    problem: AdminScriptProblem,
}

fn problem_path(data_dir: &Path) -> PathBuf {
    lerevar_dir(data_dir).join("scripts").join("problem.json")
}

/// Keeps why the game stopped that was started with `set`, in the place of an older problem.
pub fn keep_problem(data_dir: &Path, set: u32, problem: AdminScriptProblem) -> Result<(), String> {
    let path = problem_path(data_dir);
    let kept = Kept {
        version: VERSION,
        set,
        problem,
    };
    let kept = serde_json::to_vec_pretty(&kept).map_err(|error| error.to_string())?;
    path.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .map_err(|error| error.to_string())
        .and_then(|()| replace_file(&path, &kept))
        .map_err(|error| format!("Cannot write {}: {error}", path.display()))
}

/// Why the game last stopped, while `set` is the one that counts. The problem of another set
/// is over with the next start.
pub fn problem(data_dir: &Path, set: u32) -> Option<AdminScriptProblem> {
    let path = problem_path(data_dir);
    let kept = std::fs::read(&path).ok()?;
    let kept: Kept = serde_json::from_slice(&kept)
        .inspect_err(|error| log::warn!("Cannot read {}: {error}", path.display()))
        .ok()?;
    (kept.version == VERSION && kept.set == set).then_some(kept.problem)
}

pub fn forget_problem(data_dir: &Path) -> Result<(), String> {
    let path = problem_path(data_dir);
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("Cannot delete {}: {error}", path.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProcessStream::{Stderr, Stdout};

    /// What TES3MP 0.8.1 for Linux writes to its error output for an error in an event, one
    /// in a timer and one at loading, with scripts of ours.
    const IN_AN_EVENT: &str = "\
terminate called after throwing an instance of 'luabridge::LuaException'
  what():  [Lerevar] script event failed: /lerevar/scripts/custom/event.lua:1: attempt to index local 't' (a nil value)
stack traceback:
	/lerevar/scripts/custom/event.lua:1: in function </lerevar/scripts/custom/event.lua:1>
	[C]: in function 'xpcall'
	/lerevar/scripts/lerevarScripts.lua:20: in function 'callback'
	./server/scripts/customEventHooks.lua:60: in function 'triggerHandlers'
	./server/scripts/serverCore.lua:280: in function <./server/scripts/serverCore.lua:211>
./tes3mp-server: line 7:    10 Aborted                 LD_LIBRARY_PATH=\"./lib\" ./tes3mp-server.x86_64 \"$@\"";
    const IN_A_TIMER: &str = "\
terminate called after throwing an instance of 'luabridge::LuaException'
  what():  /lerevar/scripts/custom/folder/main.lua:1: attempt to index field 'x' (a nil value)
./tes3mp-server: line 7:    10 Aborted                 LD_LIBRARY_PATH=\"./lib\" ./tes3mp-server.x86_64 \"$@\"";
    const AT_LOADING: &str = "\
terminate called after throwing an instance of 'std::runtime_error'
  what():  Lua script ./server/scripts/serverCore.lua error (2): \"[Lerevar] script event failed: /lerevar/scripts/custom/event.lua:1: module 'custom.DataManager.main' not found:
	no field package.preload['custom.DataManager.main']
	no file '/lerevar/scripts/custom/DataManager/main.lua'
stack traceback:
	[C]: in function 'require'
	./server/scripts/serverCore.lua:28: in main chunk\"
./tes3mp-server: line 7:    10 Aborted                 LD_LIBRARY_PATH=\"./lib\" ./tes3mp-server.x86_64 \"$@\"";
    const LONG_PATH: &str = "  what():  ...rather-long-name/and-another-one-in-it/the-main-file.lua:1: attempt to index field 'x' (a nil value)";

    fn recipe(name: &str, place: &str) -> Recipe {
        serde_json::from_value(serde_json::json!({
            "name": name, "source": "", "path": "", "place": place, "module": ""}))
        .unwrap()
    }

    /// The name and the error, of a server with the scripts `event`, `other` and some in
    /// folders.
    fn stopped(stdout: &str, stderr: &str, password: &str) -> Option<(String, String)> {
        let output = GameOutput::new(Some(password));
        for (stream, lines) in [(Stdout, stdout), (Stderr, stderr)] {
            let listener = output.listener(stream);
            lines.lines().for_each(|line| listener.hear(line));
        }
        let scripts = [
            recipe("event", "event.lua"),
            recipe("other", "other.lua"),
            recipe("in-a-folder", "folder/"),
            recipe(
                "file",
                "a-rather-long-name/and-another-one-in-it/the-main-file.lua",
            ),
            recipe("deep", "a-folder-with-a-name/that-is-long/"),
        ];
        let scripts: Vec<_> = scripts.iter().collect();
        let problem = output.what_stopped_it(&scripts, Duration::ZERO)?;
        Some((problem.script, problem.error))
    }

    fn is(script: &str, error: &str) -> Option<(String, String)> {
        Some((script.to_string(), error.to_string()))
    }

    #[test]
    fn the_script_is_named_by_the_loader_or_else_by_its_file() {
        let error = "event.lua:1: attempt to index local 't' (a nil value)";
        assert_eq!(stopped("", IN_AN_EVENT, ""), is("event", error));
        let error = "folder/main.lua:1: attempt to index field 'x' (a nil value)";
        assert_eq!(stopped("", IN_A_TIMER, ""), is("in-a-folder", error));
        let error = "event.lua:1: module 'custom.DataManager.main' not found:";
        assert_eq!(stopped("", AT_LOADING, ""), is("event", error));
        assert_eq!(stopped("", LONG_PATH, "").unwrap().0, "file");
        let deep = "  what():  ...-a-name/that-is-long/lib/of-it.lua:7: no";
        assert_eq!(stopped("", deep, "").unwrap().0, "deep");
        for nobody in [
            "  what():  std::bad_alloc",
            "  what():  ./server/scripts/custom/event.lua:1: no",
            "  what():  .../else/lib/of-it.lua:7: no",
            "  what():  [Lerevar] script gone failed: no",
        ] {
            assert_eq!(stopped("", nobody, ""), None, "{nobody}");
        }
        let two = "  what():  [Lerevar] script event failed: one\ntwo\n\nthree\nstack traceback:";
        assert_eq!(stopped("", two, ""), is("event", "one two  three"));
    }

    /// As a script does that calls `os.exit`.
    #[test]
    fn a_script_that_did_not_finish_starting_is_named() {
        let loading = "[Lerevar] loading event\n[Lerevar] loading other\nbye\n";
        let said = "The game ended while this script was starting. The last that it said: bye";
        assert_eq!(stopped(loading, "", ""), is("other", said));
        let loaded = format!("{loading}[Lerevar] all scripts loaded\n");
        assert_eq!(stopped(&loaded, "", ""), None);
        let running = format!("{loaded}[Lerevar] running event in OnServerInit\n");
        assert_eq!(stopped(&running, "", "").unwrap().0, "event");
        let started = format!("{running}[Lerevar] all scripts started\n");
        assert_eq!(stopped(&started, "", ""), None);
        assert_eq!(stopped("[Lerevar] loading unknown", "", ""), None);
    }

    /// What a player says is in the usual output.
    #[test]
    fn words_in_the_usual_output_blame_nobody() {
        let chat = "[2026-12-25 06:43:44] [INFO]: [Script]: ada (0): look
[Lerevar] script other failed: other.lua:1: no
  what():  [Lerevar] script other failed: other.lua:1: no";
        assert_eq!(stopped(chat, "", ""), None);
        assert_eq!(stopped(chat, IN_A_TIMER, "").unwrap().0, "in-a-folder");
        // And of two errors the last one counts.
        let earlier = format!("  what():  [Lerevar] script other failed: no\n{IN_AN_EVENT}");
        assert_eq!(stopped("", &earlier, "").unwrap().0, "event");
    }

    #[test]
    fn no_password_and_no_endless_text_is_passed_on() {
        let thrown = |text: &str| format!("  what():  [Lerevar] script event failed: {text}");
        let error = |text: &str, password| stopped("", &thrown(text), password).unwrap().1;
        assert_eq!(error("a b, a b", "a b"), "(not shown), (not shown)");
        assert_eq!(error("\u{1b}[31mred\tone", ""), "[31mred one");
        // With blanks that a line does not keep as they are.
        assert_eq!(error("a\u{a0}b", "a\u{a0}b"), "(not shown)");
        // The name of the script is one, too.
        assert_eq!(error("event.lua", "event"), "(not shown).lua");
        let long = error(&"é".repeat(9_000), "");
        assert_eq!(long.chars().count(), LONGEST_ERROR + 1);
        // One that is cut in the middle where the line is.
        let password = format!("{}sword", "fish".repeat(20));
        let error = error(&password.repeat(100), &password);
        assert!(!error.contains("fi"), "{error}");
        let printed = "[Lerevar] loading event\nswordfish";
        let (_, error) = stopped(printed, "", "swordfish").unwrap();
        assert!(error.ends_with("said: (not shown)"), "{error}");
    }

    #[test]
    fn what_is_kept_of_an_output_has_bounds() {
        let output = GameOutput::new(None);
        let listener = output.listener(Stderr);
        listener.hear(&format!("{ERROR}{}", "é".repeat(LONGEST_LINE)));
        for _ in 0..MOST_LINES + 5 {
            listener.hear("more");
        }
        let heard = output.heard();
        assert_eq!(heard.error.len(), MOST_LINES);
        assert!(heard.error[0].len() <= LONGEST_LINE);
    }

    #[test]
    fn the_last_lines_are_waited_for() {
        let output = GameOutput::new(None);
        let listener = output.listener(Stderr);
        let reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            IN_AN_EVENT.lines().for_each(|line| listener.hear(line));
        });
        let event = recipe("event", "event.lua");
        let problem = output.what_stopped_it(&[&event], Duration::from_secs(60));
        assert_eq!(problem.unwrap().script, "event");
        reader.join().unwrap();

        // Whoever holds the output open holds up nobody.
        let _open = output.listener(Stdout);
        let problem = output.what_stopped_it(&[&event], Duration::from_millis(1));
        assert_eq!(problem.unwrap().script, "event");
    }

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_problem_stays_until_it_is_dismissed_or_the_scripts_change() {
        let name = format!("lerevar-problem-{}", uuid::Uuid::new_v4());
        let folder = Folder(std::env::temp_dir().join(name));
        let data = &folder.0;
        let of = |script: &str| AdminScriptProblem {
            script: script.to_string(),
            error: "no".to_string(),
            at: "2026-12-24T21:04:00Z".to_string(),
        };
        forget_problem(data).unwrap();
        keep_problem(data, 7, of("one")).unwrap();
        keep_problem(data, 7, of("two")).unwrap();
        assert_eq!(problem(data, 7), Some(of("two")));
        assert_eq!(problem(data, 8), None);
        forget_problem(data).unwrap();
        assert_eq!(problem(data, 7), None);
        std::fs::write(problem_path(data), "{").unwrap();
        assert_eq!(problem(data, 7), None);
    }
}
