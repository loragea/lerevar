//! The program `git`, which reads what strangers wrote. It runs in a fence that shows it one
//! repository and nothing else of the host, with limits of time, size and memory, and with
//! the network only to fetch.
//!
//! No setting of the machine or of a user counts, and nothing in a repository is run: there
//! is never a checkout, and hooks are off. What is asked for by path is taken literally, so
//! that `-`, `*` and `:` in it mean nothing.

use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::process_manager::{Fence, FenceSettings, Tool};

/// For whatever only reads the host's own copy.
pub(super) const TIME_TO_READ: Duration = Duration::from_secs(20);
pub(super) const TIME_TO_FETCH: Duration = Duration::from_secs(120);

/// What is kept of the errors that it writes.
const MOST_ERRORS: usize = 16 * 1024;

const SETTINGS: &[&str] = &[
    "core.hooksPath=/dev/null",
    "core.attributesFile=/dev/null",
    "core.quotePath=false",
    // Larger ones are not taken into memory, to compare them for one.
    "core.bigFileThreshold=5m",
    "protocol.allow=never",
    "http.followRedirects=false",
    "transfer.fsckObjects=true",
    // One file for each fetch, however little it brings, so that one limit holds it.
    "fetch.unpackLimit=1",
    // In a bare repository that is a file of the author's, however large.
    "log.mailmap=false",
    "gc.auto=0",
    "maintenance.auto=false",
    "pack.threads=1",
];

/// How a proxy is named to programs, when the host needs one.
const PROXIES: &[&str] = &[
    "https_proxy",
    "HTTPS_PROXY",
    "all_proxy",
    "ALL_PROXY",
    "no_proxy",
    "NO_PROXY",
];

#[derive(Debug, Clone)]
pub struct Git {
    program: PathBuf,
    /// `None` on a machine of its owner that is no host.
    fence: Option<Fence>,
}

/// One call.
pub(super) struct Call<'a> {
    /// The bare repository.
    pub repository: &'a Path,
    pub arguments: Vec<String>,
    pub input: Vec<u8>,
    /// Whether it changes the repository.
    pub writes: bool,
    /// A file that it reads besides.
    pub reads: Option<&'a Path>,
    pub network: bool,
    pub time: Duration,
    /// How many bytes it may answer.
    pub most_output: usize,
    /// How large the repository may become.
    pub most_on_disk: Option<u64>,
}

impl<'a> Call<'a> {
    pub fn reading<S: Into<String>>(
        repository: &'a Path,
        arguments: impl IntoIterator<Item = S>,
    ) -> Self {
        Self {
            repository,
            arguments: arguments.into_iter().map(Into::into).collect(),
            input: Vec::new(),
            writes: false,
            reads: None,
            network: false,
            time: TIME_TO_READ,
            most_output: 4 * 1024 * 1024,
            most_on_disk: None,
        }
    }

    pub fn writing<S: Into<String>>(
        repository: &'a Path,
        arguments: impl IntoIterator<Item = S>,
    ) -> Self {
        Self {
            writes: true,
            ..Self::reading(repository, arguments)
        }
    }
}

/// Why there is no answer.
#[derive(Debug)]
pub(super) enum Trouble {
    /// There is no program, no fence, or it does not start.
    CannotRun(String),
    TookTooLong,
    /// The repository would become larger than allowed.
    TooLarge,
    /// The answer is longer than allowed. This is its beginning.
    TooMuch(Vec<u8>),
    /// It ended with an error, and said this.
    Failed(String),
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CannotRun(why) => f.write_str(why),
            Self::TookTooLong => f.write_str("git did not finish in time"),
            Self::TooLarge => f.write_str("The repository is larger than allowed"),
            Self::TooMuch(_) => f.write_str("There is more in the repository than allowed"),
            Self::Failed(said) => write!(f, "git failed: {}", last_words(said)),
        }
    }
}

/// The line of git's errors that says most, as plain text.
pub(super) fn last_words(said: &str) -> String {
    let lines = || said.lines().map(str::trim).filter(|line| !line.is_empty());
    let error = lines().find(|line| line.starts_with("fatal:") || line.starts_with("error:"));
    let line = error
        .or_else(|| lines().next_back())
        .unwrap_or("it said nothing");
    let plain = |c: char| if c.is_control() { ' ' } else { c };
    line.chars().map(plain).take(300).collect()
}

pub(super) fn find_git() -> Result<PathBuf, String> {
    // Where the fence shows programs.
    let folders = ["/usr/local/bin", "/usr/bin", "/bin"];
    let mut programs = folders.iter().map(|folder| Path::new(folder).join("git"));
    programs.find(|program| program.is_file()).ok_or_else(|| {
        "git is not installed on this host, and server scripts are fetched with it. Install the \
         package `git`."
            .to_string()
    })
}

impl Git {
    /// The program in its fence, or a sentence for the owner of the host that says what is
    /// missing. What was found once is kept.
    pub fn of_the_host() -> Result<Self, String> {
        static FOUND: OnceLock<Git> = OnceLock::new();
        if let Some(found) = FOUND.get() {
            return Ok(found.clone());
        }
        let program = find_git()?;
        let fence = Fence::try_out(Some(FenceSettings::default()));
        if let Some(why) = fence.why_not() {
            return Err(format!(
                "Server scripts are taken only where there is a fence for them. {why}"
            ));
        }
        let git = Self {
            program,
            fence: Some(fence),
        };
        Ok(FOUND.get_or_init(|| git).clone())
    }

    /// For a machine that hosts nothing, and has the fence only if it can: a clone by hand
    /// has none either.
    pub fn of_any_machine() -> Result<Self, String> {
        Self::of_the_host().or_else(|_| {
            Ok(Self {
                program: find_git()?,
                fence: None,
            })
        })
    }

    pub fn is_fenced(&self) -> bool {
        self.fence.is_some()
    }

    pub(super) fn command(&self, call: &Call) -> Result<Command, String> {
        let mut command = match &self.fence {
            Some(fence) => {
                let reads: Vec<_> = call.reads.into_iter().collect();
                let tool = Tool {
                    folder: call.repository,
                    writes: call.writes,
                    reads: &reads,
                    network: call.network,
                };
                fence.around_a_tool(&self.program, &tool)?
            }
            None => {
                let mut command = Command::new(&self.program);
                command
                    .env_clear()
                    .env("PATH", "/usr/local/bin:/usr/bin:/bin");
                command.current_dir(call.repository);
                #[cfg(unix)]
                std::os::unix::process::CommandExt::process_group(&mut command, 0);
                command
            }
        };
        command
            .args(["--no-pager", "--literal-pathspecs"])
            .args(SETTINGS.iter().flat_map(|setting| ["-c", setting]))
            .env("GIT_DIR", call.repository)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C");
        if call.network {
            command.args(["-c", "protocol.https.allow=always"]);
            let set = PROXIES
                .iter()
                .filter_map(|name| Some((name, std::env::var_os(name)?)));
            command.envs(set);
        }
        if call.reads.is_some() {
            command.args(["-c", "protocol.file.allow=always"]);
        }
        command.args(&call.arguments);
        limit(&mut command, call);
        Ok(command)
    }

    pub(super) fn run(&self, call: Call) -> Result<Vec<u8>, Trouble> {
        let mut command = self.command(&call).map_err(Trouble::CannotRun)?;
        let begun = Instant::now();
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| Trouble::CannotRun(format!("git does not start: {error}")))?;
        let mut running = Running(child);
        let child = &mut running.0;
        let (tell, told) = mpsc::channel();
        let (Some(mut input), Some(output), Some(errors)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(Trouble::CannotRun("git has no input or output".into()));
        };
        // Each ends when git does, or when it has been killed.
        let to_write = call.input;
        std::thread::spawn(move || input.write_all(&to_write));
        let most = call.most_output;
        std::thread::spawn(move || tell.send(read_up_to(output, most)));
        let errors = std::thread::spawn(move || last_of(errors));

        let output = loop {
            match told.recv_timeout(Duration::from_millis(100)) {
                Ok(output) => break output,
                Err(mpsc::RecvTimeoutError::Disconnected) => break Vec::new(),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if begun.elapsed() > call.time {
                return Err(Trouble::TookTooLong);
            }
            if is_too_large(call.repository, call.most_on_disk) {
                return Err(Trouble::TooLarge);
            }
        };
        if output.len() > most {
            return Err(Trouble::TooMuch(output));
        }
        // It has closed its output, and may still be at work.
        let status = loop {
            match running.0.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if begun.elapsed() <= call.time => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Ok(None) => return Err(Trouble::TookTooLong),
                Err(error) => return Err(Trouble::CannotRun(error.to_string())),
            }
        };
        if is_too_large(call.repository, call.most_on_disk) {
            return Err(Trouble::TooLarge);
        }
        if status.success() {
            return Ok(output);
        }
        let said = errors.join().unwrap_or_default();
        Err(Trouble::Failed(String::from_utf8_lossy(&said).into_owned()))
    }

    /// [`Git::run`] for an answer that is text.
    pub(super) fn ask(&self, call: Call) -> Result<String, Trouble> {
        let answer = self.run(call)?;
        Ok(String::from_utf8_lossy(&answer).into_owned())
    }
}

/// Killed with all that it has started when it goes.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            #[cfg(unix)]
            if let Ok(group) = i32::try_from(self.0.id()) {
                // SAFETY: a system call on a number. The child leads a group of its own and
                // has not been waited for, so the number is still its.
                unsafe { libc::kill(-group, libc::SIGKILL) };
            }
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

#[cfg(unix)]
fn limit(command: &mut Command, call: &Call) {
    use std::os::unix::process::CommandExt as _;

    const GIB: u64 = 1 << 30;
    let on_disk = call.most_on_disk.unwrap_or(256 << 20);
    let limits = [
        (libc::RLIMIT_FSIZE, on_disk),
        // It maps the files of the repository.
        (libc::RLIMIT_AS, 2 * GIB + 2 * on_disk),
        (libc::RLIMIT_CPU, (call.time.as_secs() + 1) * 2),
    ];
    // SAFETY: only calls that are allowed between fork and exec, on numbers.
    unsafe {
        command.pre_exec(move || {
            for (what, most) in limits {
                let mut now = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                let failed = || Err(std::io::Error::last_os_error());
                if libc::getrlimit(what, &mut now) == -1 {
                    return failed();
                }
                // Whoever started the daemon may have set a lower one.
                now.rlim_max = now.rlim_max.min(most as libc::rlim_t);
                now.rlim_cur = now.rlim_max;
                if libc::setrlimit(what, &now) == -1 {
                    return failed();
                }
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn limit(_: &mut Command, _: &Call) {}

/// One byte more than allowed shows that there is more.
fn read_up_to(output: impl Read, most: usize) -> Vec<u8> {
    let mut read = Vec::new();
    let _ = output.take(most as u64 + 1).read_to_end(&mut read);
    read
}

/// Reads all, since git waits for that, and keeps the end.
fn last_of(mut errors: impl Read) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut piece = [0; 4096];
    while let Ok(read @ 1..) = errors.read(&mut piece) {
        kept.extend_from_slice(&piece[..read]);
        if kept.len() > 2 * MOST_ERRORS {
            kept.drain(..kept.len() - MOST_ERRORS);
        }
    }
    kept
}

fn is_too_large(repository: &Path, most: Option<u64>) -> bool {
    most.is_some_and(|most| size_on_disk(repository, most) > most)
}

/// The bytes of all files below `folder`, small ones counted as the disk has them: a
/// million empty ones are not nothing. Stops once it is more than `enough`.
pub(super) fn size_on_disk(folder: &Path, enough: u64) -> u64 {
    const BLOCK: u64 = 4096;
    let mut size = 0;
    let mut ahead = vec![folder.to_path_buf()];
    while let Some(folder) = ahead.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            size += meta.len().div_ceil(BLOCK).max(1) * BLOCK;
            if size > enough {
                return size;
            }
            if meta.is_dir() {
                ahead.push(entry.path());
            }
        }
    }
    size
}
