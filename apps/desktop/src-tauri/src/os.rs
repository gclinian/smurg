//! What Unix and Windows do differently for the shell, in one place (as `smurg_daemon::os` is for the
//! daemon), so that the rest of the shell does not name a system:
//!
//! | | Unix | Windows |
//! |---|---|---|
//! | the home folder | `$HOME` | `%USERPROFILE%` (never a `HOME` that Git Bash sets: the daemon does the same) |
//! | the `smurg` program | `smurg` | `smurg.exe` |
//! | a child of the app | a process group of its own | a process group of its own and no console window (the app has no console, so a console program would open one) |
//! | the daemon the app starts | as above | as above, and out of the app's job when the job allows it |
//! | ending a child and what it started | `SIGKILL` to its process group | `taskkill /T /F` on its tree |
//! | opening a web address | `open` (macOS), `xdg-open` | `rundll32 url.dll,FileProtocolHandler` |
//! | the person's login shell | asked for its environment ([`crate::login_env`]) | none: the app's own environment is the person's |

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

/// The variable that names the home folder.
pub const HOME_VAR: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

/// The file name of the `smurg` program.
pub const SMURG_FILE: &str = if cfg!(windows) { "smurg.exe" } else { "smurg" };

/// The home folder, when its variable is set and not empty.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os(HOME_VAR)
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// Starts the child of `command` in a process group of its own, so that [`stop_tree`] ends it with
/// everything it started; on Windows also without a console window.
pub fn own_group(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
    }
}

/// Starts the daemon: a child that outlives the app ([`own_group`]; on Windows also out of the app's
/// job when the job allows it, so that ending the app's job does not end the daemon).
pub fn spawn_background(command: &mut Command) -> std::io::Result<Child> {
    own_group(command);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);
        if let Ok(child) = command.spawn() {
            return Ok(child);
        }
        // The job does not let a process leave: stay in it.
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    command.spawn()
}

/// Ends our child `child` and everything it started (it was started with [`own_group`]), then reaps it.
pub fn stop_tree(child: &mut Child) {
    let pid = child.id().to_string();
    // The child is not reaped yet, so its id (and on Unix its group's) is no one else's.
    #[cfg(unix)]
    let mut stopper = {
        // The shell's own `kill`, with `--`: procps' kill reads a bare negative id as an option.
        let mut c = Command::new("/bin/sh");
        c.args(["-c", "kill -s KILL -- \"-$1\"", "sh", &pid]);
        c
    };
    #[cfg(windows)]
    let mut stopper = {
        let mut c = Command::new(system_program("taskkill.exe"));
        c.args(["/T", "/F", "/PID", &pid]);
        own_group(&mut c);
        c
    };
    let _ = stopper
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

/// The command that opens `url` in the person's browser.
pub fn browser(url: &str) -> Command {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut c = Command::new("/usr/bin/open");
        c.arg(url);
        c
    };
    #[cfg(windows)]
    let mut command = {
        // What Windows does for a link: the program the person chose for https opens it. The address is
        // printable ASCII without spaces or quotes (`browser_url_ok`), so it stays one argument.
        let mut c = Command::new(system_program("rundll32.exe"));
        c.arg("url.dll,FileProtocolHandler").arg(url);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// True when the app may ask the person's login shell for the environment the daemon gets: on Unix, an
/// app started from the Finder or a desktop launcher lacks what the shell's start-up files export.
/// Windows has no login shell; a program started from the Start menu has the person's environment
/// (the variables of the account and of the computer).
pub const HAS_LOGIN_SHELL: bool = cfg!(unix);

/// A program of the system's own folder (`%SystemRoot%\System32`), else as `PATH` finds it.
#[cfg(windows)]
fn system_program(name: &str) -> std::ffi::OsString {
    std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join(name))
        .filter(|p| p.is_file())
        .map_or_else(|| std::ffi::OsString::from(name), PathBuf::into_os_string)
}

/// `CREATE_NEW_PROCESS_GROUP`: the child gets no Ctrl+C of the app's console.
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
/// `CREATE_NO_WINDOW`: a console program gets a console without a window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// `CREATE_BREAKAWAY_FROM_JOB`: the child leaves the job of the app, when the job allows it.
#[cfg(windows)]
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
