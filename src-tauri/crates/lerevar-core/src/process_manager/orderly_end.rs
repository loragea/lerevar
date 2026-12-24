//! How a TES3MP server is asked to end by itself.
//!
//! It does so when it reads a line break: `OnServerExit` runs, in which server scripts
//! write down what they have only in memory, and the exit code is 0. A server that is
//! killed gets no chance to.

use std::io;
use std::process::Child;

/// Asks the server that `child` runs, or that a wrapper script runs for it. It reads its
/// input between two rounds of its main loop, so it answers late or never while a script
/// keeps it busy.
#[cfg(not(windows))]
pub(super) fn ask_to_end(child: &mut Child) -> io::Result<()> {
    use std::io::Write;
    let input = child.stdin.as_mut();
    let input = input.ok_or_else(|| io::Error::other("nobody can write to its input"))?;
    input.write_all(b"\n")?;
    input.flush()
}

/// On Windows, TES3MP reads the keyboard of its console and not its input. It has a console
/// of its own, which nobody sees, and this types the line break into that.
///
/// Fails when this process has a console itself, as one that was started in a terminal
/// has: there can be only one at a time.
#[cfg(windows)]
pub(super) fn ask_to_end(child: &mut Child) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use std::sync::{Mutex, PoisonError};
    use windows_sys::Win32::System::Console::{
        AttachConsole, FreeConsole, GetStdHandle, SetStdHandle, WriteConsoleInputW, INPUT_RECORD,
        INPUT_RECORD_0, KEY_EVENT, KEY_EVENT_RECORD, KEY_EVENT_RECORD_0, STD_ERROR_HANDLE,
        STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _attached = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);

    // The Enter key gives a carriage return, which TES3MP does not take. These events
    // are Ctrl+Enter, going down and up.
    let key = |down: i32| INPUT_RECORD {
        EventType: KEY_EVENT as u16,
        Event: INPUT_RECORD_0 {
            KeyEvent: KEY_EVENT_RECORD {
                bKeyDown: down,
                wRepeatCount: 1,
                wVirtualKeyCode: 0x0d,
                wVirtualScanCode: 0x1c,
                uChar: KEY_EVENT_RECORD_0 {
                    UnicodeChar: u16::from(b'\n'),
                },
                dwControlKeyState: 0,
            },
        },
    };
    let events = [key(1), key(0)];

    // Attaching may put the handles of that console in place of ours.
    let handles = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    // SAFETY: plain calls that take and return numbers.
    let ours = handles.map(|which| (which, unsafe { GetStdHandle(which) }));
    // SAFETY: as above.
    if unsafe { AttachConsole(child.id()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let console = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("CONIN$");
    let typed = console.and_then(|console| {
        let mut written = 0;
        // SAFETY: the handle is open, and `events` has as many records as are named.
        let done = unsafe {
            WriteConsoleInputW(
                console.as_raw_handle(),
                events.as_ptr(),
                events.len() as u32,
                &mut written,
            )
        };
        match done {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    });
    // SAFETY: as above.
    unsafe {
        FreeConsole();
        for (which, handle) in ours {
            SetStdHandle(which, handle);
        }
    }
    typed
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const PART: &str = "LEREVAR_TEST_PART";
    const READ_IT: i32 = 42;

    extern "C" {
        fn _kbhit() -> i32;
        fn _getch() -> i32;
    }

    fn this_test_as(part: &str, flags: u32) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "--nocapture"])
            .arg("process_manager::orderly_end::tests::a_server_without_a_window_is_asked")
            .env(PART, part)
            .stdin(Stdio::null())
            .creation_flags(flags);
        command
    }

    fn ended(child: &mut Child) -> Option<i32> {
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(60) {
            if let Some(status) = child.try_wait().unwrap() {
                return status.code();
            }
            sleep(Duration::from_millis(10));
        }
        let _ = child.kill();
        None
    }

    /// The app has no console, and the tests have one. So this starts itself as the app,
    /// which starts itself as a game that reads its keyboard as TES3MP does.
    #[test]
    fn a_server_without_a_window_is_asked() {
        match std::env::var(PART).as_deref() {
            Ok("game") => {
                let begun = Instant::now();
                std::io::stdout().write_all(b"ready\n").unwrap();
                while begun.elapsed() < Duration::from_secs(60) {
                    // SAFETY: two functions of the C runtime without arguments.
                    if unsafe { _kbhit() != 0 && _getch() == i32::from(b'\n') } {
                        std::process::exit(READ_IT);
                    }
                    sleep(Duration::from_millis(1));
                }
            }
            Ok(_) => {
                let mut game = this_test_as("game", CREATE_NO_WINDOW);
                let mut game = game.stdout(Stdio::piped()).spawn().unwrap();
                let output = std::io::BufReader::new(game.stdout.take().unwrap());
                let mut lines = std::io::BufRead::lines(output).map_while(Result::ok);
                assert!(lines.any(|line| line.contains("ready")));
                let asked = ask_to_end(&mut game);
                let code = ended(&mut game);
                if asked.is_err() || code != Some(READ_IT) {
                    panic!("asked: {asked:?}, the game ended with {code:?}");
                }
            }
            Err(_) => {
                let mut app = this_test_as("app", DETACHED_PROCESS);
                let mut app = app.stderr(Stdio::piped()).spawn().unwrap();
                let mut said = app.stderr.take().unwrap();
                let code = ended(&mut app);
                let mut why = String::new();
                let _ = std::io::Read::read_to_string(&mut said, &mut why);
                assert_eq!(code, Some(0), "{why}");
            }
        }
    }
}
