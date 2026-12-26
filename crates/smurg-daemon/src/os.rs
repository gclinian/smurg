//! What Unix and Windows do differently, in one place: is a process there, ending a process or a whole
//! group of them, private files, and the host name. The daemon and the `smurg` command both call these,
//! so that the rest of the code does not name a system.
//!
//! | | Unix | Windows |
//! |---|---|---|
//! | a process exists | `kill(pid, 0)` | the process table |
//! | ending a process | `SIGTERM` or `SIGKILL` | the process is ended at once (there is no polite signal) |
//! | ending a group | a signal to the process group | every process of the tree under the process is ended |
//! | a private file or folder | mode 0600 / 0700 | nothing: the state folder is in the person's profile, whose access list already keeps other accounts out |
//!
//! Windows has no process groups that fit: a "group" there is the process and everything started under
//! it, found by walking the process table. A parent that ended leaves its children with a parent number
//! that the system may give to a new process, so a child counts only when it started no earlier than
//! its parent.

use std::path::Path;

/// A signal for [`signal_group`]. Windows knows only "end it": every variant ends the processes there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// The terminal went away (`SIGHUP`).
    Hup,
    /// Please stop (`SIGTERM`).
    Term,
    /// Stop now (`SIGKILL`).
    Kill,
}

/// This process's parent, when the system tells it.
pub fn parent_id() -> Option<u32> {
    imp::parent_id()
}

/// True while process `pid` exists, whoever it belongs to.
pub fn exists(pid: u32) -> bool {
    imp::exists(pid)
}

/// True while process `pid` exists and this account may signal it. On Unix a process of another
/// account that took the number counts as gone; Windows cannot tell cheaply and answers as [`exists`].
pub fn is_mine(pid: u32) -> bool {
    imp::is_mine(pid)
}

/// Asks process `pid` to stop (`SIGTERM`; on Windows the process is ended). True when it was told.
pub fn terminate(pid: u32) -> bool {
    imp::terminate(pid)
}

/// Ends process `pid` at once. True when it was told.
pub fn kill(pid: u32) -> bool {
    imp::kill(pid)
}

/// Sends `sig` to the process group that `pid` leads. On Windows, ends `pid` and every process
/// started under it. True when at least the system took the request.
pub fn signal_group(pid: u32, sig: Signal) -> bool {
    imp::signal_group(pid, sig)
}

/// Makes this process the leader of a new session, away from the terminal that started it (`setsid`).
/// Nothing on Windows, where a background process is detached when it is started.
pub fn leave_terminal() -> std::io::Result<()> {
    imp::leave_terminal()
}

/// The computer's host name, as the system tells it (empty when it does not).
pub fn host_name() -> String {
    imp::host_name()
}

/// Makes `options` create a file that only this account can read and write (mode 0600).
pub fn private_file(options: &mut std::fs::OpenOptions) -> &mut std::fs::OpenOptions {
    imp::create_mode(options, 0o600)
}

/// Makes `options` create a file with Unix mode `mode`. Nothing on Windows.
pub fn create_mode(options: &mut std::fs::OpenOptions, mode: u32) -> &mut std::fs::OpenOptions {
    imp::create_mode(options, mode)
}

/// Sets the Unix mode of `path`. Nothing on Windows.
pub fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    imp::set_mode(path, mode)
}

/// The Unix mode bits of `path` (`0o777` mask), or none on Windows.
pub fn mode_of(path: &Path) -> Option<u32> {
    imp::mode_of(path)
}

/// Which file it is, whatever its name (the device and the inode).
pub type FileId = (u64, u64);

/// The [`FileId`] of a file. None on Windows, where the folder of a file that is open cannot be deleted.
pub fn file_id(meta: &std::fs::Metadata) -> Option<FileId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// True when `path` is a file this account may run: an executable bit on Unix, any file on Windows.
pub fn is_executable(path: &Path) -> bool {
    imp::is_executable(path)
}

/// Starts the child of `command` in a process group of its own, so that [`signal_group`] ends it with
/// everything it started. On Windows the child also gets no console window of its own (a background
/// daemon has no console, and a console program started without this flag opens one on the screen).
pub fn own_group(command: &mut std::process::Command) -> &mut std::process::Command {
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

/// [`own_group`] for a tokio command.
pub fn own_group_async(command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    #[cfg(unix)]
    {
        command.process_group(0)
    }
    #[cfg(windows)]
    {
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
    }
}

/// Keeps the child of `command` from opening a console window on Windows. Nothing on Unix.
pub fn no_window(command: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// [`no_window`] for a tokio command.
pub fn no_window_async(command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// The real path of `path`, as `std::fs::canonicalize` gives it, in the spelling programs expect. On
/// Windows the standard function answers in the "verbatim" spelling (`\\?\C:\Users\ada`), which
/// `cmd.exe` does not take as a working folder and which many tools do not read; [`plain_path`] gives
/// the usual spelling back.
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<std::path::PathBuf> {
    std::fs::canonicalize(path).map(plain_path)
}

/// [`canonicalize`] for async code.
pub async fn canonicalize_async(path: impl AsRef<Path>) -> std::io::Result<std::path::PathBuf> {
    tokio::fs::canonicalize(path).await.map(plain_path)
}

/// A path without the verbatim prefix of Windows: `\\?\C:\a` becomes `C:\a`, and
/// `\\?\UNC\host\share\a` becomes `\\host\share\a`. Every other path stays as it is (on Unix
/// every path).
pub fn plain_path(path: std::path::PathBuf) -> std::path::PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let Some(text) = path.to_str() else {
        return path;
    };
    match plain_text(text) {
        Some(plain) => std::path::PathBuf::from(plain),
        None => path,
    }
}

/// [`plain_path`] on the text of a path: the text without the verbatim prefix, or none when it has
/// none (or has one of a kind that has no usual spelling).
fn plain_text(text: &str) -> Option<String> {
    let rest = text.strip_prefix(r"\\?\")?;
    if let Some(unc) = rest.strip_prefix(r"UNC\") {
        return Some(format!(r"\\{unc}"));
    }
    let mut chars = rest.chars();
    let drive = chars.next()?;
    (drive.is_ascii_alphabetic() && chars.next() == Some(':') && chars.next() == Some('\\'))
        .then(|| rest.to_string())
}

/// What parts the folders of `PATH`.
pub const PATH_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// True when `a` and `b` name the same environment variable: Windows does not tell letter case apart
/// (its `PATH` is usually written `Path`).
pub fn same_variable(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// A command that runs `program`. On Windows the program is looked up first ([`find_program_here`] on
/// this process's `PATH`), because the system itself finds only `.exe` files by a bare name and many
/// tools there are `.cmd` files; a name that is not found is left as it is.
pub fn command(program: &str) -> std::process::Command {
    std::process::Command::new(resolved(program))
}

/// [`command`] for tokio.
pub fn command_async(program: &str) -> tokio::process::Command {
    tokio::process::Command::new(resolved(program))
}

fn resolved(program: &str) -> std::ffi::OsString {
    if cfg!(windows) {
        let path = std::env::var("PATH").unwrap_or_default();
        if let Some(found) = find_program_here(program, &path) {
            return found.into_os_string();
        }
    }
    program.into()
}

/// What to tell the person about the state folder `state` on Windows when it is not inside their
/// profile folder; nothing elsewhere. On Unix smurg gives its files a mode that keeps other accounts
/// out. On Windows it sets no access list (that needs `unsafe` code): the profile folder's own list
/// keeps others out, and a folder that `SMURG_HOME` names elsewhere has whatever access it was given.
pub fn open_state_note(state: &Path) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    // As the system names them (a short name like `ALEXAN~1` or a link in either would not compare).
    let whole = |p: &Path| canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let home = crate::util::home_dir().map(|h| whole(&h));
    is_outside(&whole(state), home.as_deref()).then(|| {
        format!(
            "note: the state folder {} is not inside your profile folder. Windows may let other accounts of this computer read it (the key of the local connection is in it); smurg sets no access list of its own",
            state.display()
        )
    })
}

/// True when `folder` is not `home` and not inside it, as Windows compares paths: without regard to
/// letter case or to which of the two separators is written.
fn is_outside(folder: &Path, home: Option<&Path>) -> bool {
    let plain = |p: &Path| {
        let text = p.to_string_lossy().replace('/', "\\");
        let text = plain_text(&text).unwrap_or(text);
        text.trim_end_matches('\\').to_lowercase()
    };
    let Some(home) = home else {
        return true;
    };
    let (folder, home) = (plain(folder), plain(home));
    !(folder == home || folder.starts_with(&format!("{home}\\")))
}

/// A command that runs Windows PowerShell, the one every Windows has, by its full path in the
/// system's folder (else as `PATH` finds it), without a console window.
#[cfg(windows)]
pub fn powershell() -> std::process::Command {
    let own = std::env::var_os("SystemRoot")
        .map(|root| std::path::PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .filter(|p| p.is_file());
    let mut shell = match own {
        Some(path) => std::process::Command::new(path),
        None => command("powershell"),
    };
    shell.args(["-NoLogo", "-NoProfile", "-NonInteractive"]);
    no_window(&mut shell);
    shell
}

/// Starts the child of `command` so that it outlives this process and its terminal: a daemon in the
/// background. On Unix the child leaves the terminal itself ([`leave_terminal`]). On Windows it gets a
/// console of its own that shows no window (what it starts shares that console, so nothing opens on
/// the screen), a process group of its own, and it leaves the job of this process when that job allows
/// it (a tool that ends its job would end the daemon with it); and it inherits none of the standard
/// handles this process was started with (see `keep_standard_handles`), only those `command` names.
pub fn spawn_background(command: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        keep_standard_handles();
        let flags = CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
        command.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
        if let Ok(child) = command.spawn() {
            return Ok(child);
        }
        // The job does not let a process leave: stay in it.
        command.creation_flags(flags);
    }
    command.spawn()
}

/// Replaces the standard input, output and error of this process by copies that no child inherits.
///
/// Windows hands a new process every inheritable handle of its parent, not only the three it is told to
/// use, and the standard handles a program was started with are inheritable. A daemon started in the
/// background would so hold the pipe on which a caller reads this command's output (an agent's tool, a
/// script's `$(...)`, a test), and that caller would wait for the end of the pipe for as long as the
/// daemon runs. A copy of a handle is not inheritable, and a child that is to use this process's
/// output still gets it: the standard library makes an inheritable copy for each such child.
///
/// The copies are all made before the first handle is closed, and a handle that serves two of the
/// three (`2>&1`) is closed once.
#[cfg(windows)]
fn keep_standard_handles() {
    use filedescriptor::{FileDescriptor, StdioDescriptor};
    use std::os::windows::io::{AsRawHandle, IntoRawHandle, RawHandle};

    fn copy_of<T: AsRawHandle>(stream: &T) -> Option<(RawHandle, FileDescriptor)> {
        let raw = stream.as_raw_handle();
        // No handle (a program without a console) or the value of an invalid one.
        if raw.is_null() || raw as isize == -1 {
            return None;
        }
        FileDescriptor::dup(stream).ok().map(|copy| (raw, copy))
    }

    let copies = [
        (StdioDescriptor::Stdin, copy_of(&std::io::stdin())),
        (StdioDescriptor::Stdout, copy_of(&std::io::stdout())),
        (StdioDescriptor::Stderr, copy_of(&std::io::stderr())),
    ];
    let mut firsts: Vec<(RawHandle, FileDescriptor)> = Vec::new();
    for (which, copy) in copies {
        let Some((raw, copy)) = copy else { continue };
        // Makes a second copy the standard handle and gives the first handle back.
        if let Ok(first) = FileDescriptor::redirect_stdio(&copy, which) {
            firsts.push((raw, first));
        }
    }
    let mut closed: Vec<RawHandle> = Vec::new();
    for (raw, first) in firsts {
        if closed.contains(&raw) {
            // Closed with the stream that shared it.
            let _ = first.into_raw_handle();
        } else {
            closed.push(raw);
            drop(first);
        }
    }
}

/// The program and the arguments of a shell session: on Unix the person's `$SHELL` (an absolute path,
/// else `/bin/sh`) as a login shell; on Windows `%COMSPEC%`, else `cmd.exe`.
pub fn login_shell() -> (String, Vec<String>) {
    if cfg!(windows) {
        let shell = std::env::var("COMSPEC")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "cmd.exe".to_string());
        (shell, Vec::new())
    } else {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| s.starts_with('/'))
            .unwrap_or_else(|| "/bin/sh".to_string());
        (shell, vec!["-l".to_string()])
    }
}

/// The Windows process creation flag "leave the job of the parent".
#[cfg(windows)]
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
/// The Windows process creation flag "a new process group".
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
/// The Windows process creation flag "no console window".
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The endings a program file may have on Windows when a command names it without one, from the
/// `PATHEXT` text (`.COM;.EXE;.BAT;.CMD`), lower case, the usual four when the text is empty.
pub fn program_endings(pathext: &str) -> Vec<String> {
    let listed: Vec<String> = pathext
        .split(';')
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| e.starts_with('.') && e.len() > 1)
        .collect();
    if listed.is_empty() {
        [".com", ".exe", ".bat", ".cmd"].map(String::from).to_vec()
    } else {
        listed
    }
}

/// The file a program name stands for. A name with a path separator is that path; another name is the
/// first file of that name that may be run in the folders of `path` (the `PATH` text). `endings` is
/// empty on Unix; on Windows it holds [`program_endings`], and a name without one of them is tried with
/// each (`codex` finds `codex.exe` or `codex.cmd`), in each folder before the next folder.
pub fn find_program(program: &str, path: &str, endings: &[String]) -> Option<std::path::PathBuf> {
    let candidates = |base: std::path::PathBuf| -> Vec<std::path::PathBuf> {
        let lower = program.to_ascii_lowercase();
        if endings.is_empty() || endings.iter().any(|e| lower.ends_with(e.as_str())) {
            return vec![base];
        }
        let mut list: Vec<std::path::PathBuf> = endings
            .iter()
            .map(|e| {
                let mut name = base.clone().into_os_string();
                name.push(e);
                std::path::PathBuf::from(name)
            })
            .collect();
        // A file named exactly so is tried last: Windows runs `codex` only as one of the endings.
        list.push(base);
        list
    };
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    if program.contains(separators) {
        return candidates(std::path::PathBuf::from(program))
            .into_iter()
            .find(|p| is_executable(p));
    }
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .flat_map(|dir| candidates(dir.join(program)))
        .find(|candidate| is_executable(candidate))
}

/// True when `path` names a batch file of Windows (`.cmd`, `.bat`), which `cmd.exe` runs.
pub fn is_batch_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

/// [`find_program`] with this system's endings (`PATHEXT` on Windows, none on Unix).
pub fn find_program_here(program: &str, path: &str) -> Option<std::path::PathBuf> {
    let endings = if cfg!(windows) {
        program_endings(&std::env::var("PATHEXT").unwrap_or_default())
    } else {
        Vec::new()
    };
    find_program(program, path, &endings)
}

#[cfg(unix)]
mod imp {
    use super::Signal;
    use rustix::process::Pid;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    fn pid_of(pid: u32) -> Option<Pid> {
        i32::try_from(pid).ok().and_then(Pid::from_raw)
    }

    pub(super) fn parent_id() -> Option<u32> {
        Some(std::os::unix::process::parent_id())
    }

    pub(super) fn exists(pid: u32) -> bool {
        pid_of(pid).is_some_and(|p| match rustix::process::test_kill_process(p) {
            Ok(()) => true,
            Err(e) => e == rustix::io::Errno::PERM,
        })
    }

    pub(super) fn is_mine(pid: u32) -> bool {
        pid_of(pid).is_some_and(|p| rustix::process::test_kill_process(p).is_ok())
    }

    pub(super) fn terminate(pid: u32) -> bool {
        pid_of(pid).is_some_and(|p| rustix::process::kill_process(p, rustix::process::Signal::TERM).is_ok())
    }

    pub(super) fn kill(pid: u32) -> bool {
        pid_of(pid).is_some_and(|p| rustix::process::kill_process(p, rustix::process::Signal::KILL).is_ok())
    }

    pub(super) fn signal_group(pid: u32, sig: Signal) -> bool {
        let sig = match sig {
            Signal::Hup => rustix::process::Signal::HUP,
            Signal::Term => rustix::process::Signal::TERM,
            Signal::Kill => rustix::process::Signal::KILL,
        };
        pid_of(pid).is_some_and(|p| rustix::process::kill_process_group(p, sig).is_ok())
    }

    pub(super) fn leave_terminal() -> std::io::Result<()> {
        rustix::process::setsid()
            .map(|_| ())
            .map_err(std::io::Error::from)
    }

    pub(super) fn host_name() -> String {
        rustix::system::uname().nodename().to_string_lossy().into_owned()
    }

    pub(super) fn create_mode(options: &mut std::fs::OpenOptions, mode: u32) -> &mut std::fs::OpenOptions {
        options.mode(mode)
    }

    pub(super) fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }

    pub(super) fn mode_of(path: &Path) -> Option<u32> {
        std::fs::metadata(path)
            .ok()
            .map(|m| m.permissions().mode() & 0o777)
    }

    pub(super) fn is_executable(path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
}

#[cfg(windows)]
mod imp {
    use super::Signal;
    use std::path::Path;

    pub(super) fn parent_id() -> Option<u32> {
        let me = std::process::id();
        super::table::rows(super::table::Detail::Parents)
            .into_iter()
            .find(|r| r.pid == me)
            .and_then(|r| r.parent)
    }

    pub(super) fn exists(pid: u32) -> bool {
        super::table::one(pid).is_some()
    }

    pub(super) fn is_mine(pid: u32) -> bool {
        exists(pid)
    }

    pub(super) fn terminate(pid: u32) -> bool {
        kill(pid)
    }

    pub(super) fn kill(pid: u32) -> bool {
        super::table::end(&[pid]) > 0
    }

    pub(super) fn signal_group(pid: u32, _sig: Signal) -> bool {
        let rows = super::table::rows(super::table::Detail::Parents);
        let tree = super::tree_under(&rows, pid);
        if tree.is_empty() {
            return false;
        }
        super::table::end(&tree) > 0
    }

    pub(super) fn leave_terminal() -> std::io::Result<()> {
        Ok(())
    }

    pub(super) fn host_name() -> String {
        sysinfo::System::host_name()
            .ok()
            .or_else(|| std::env::var("COMPUTERNAME").ok())
            .unwrap_or_default()
    }

    pub(super) fn create_mode(options: &mut std::fs::OpenOptions, _mode: u32) -> &mut std::fs::OpenOptions {
        options
    }

    pub(super) fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
        Ok(())
    }

    pub(super) fn mode_of(_path: &Path) -> Option<u32> {
        None
    }

    pub(super) fn is_executable(path: &Path) -> bool {
        path.is_file()
    }
}

/// One row of the process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRow {
    /// The process.
    pub pid: u32,
    /// The process that started it, as the system recorded it (that process may be gone).
    pub parent: Option<u32>,
    /// The program's file name (`codex.exe`).
    pub name: String,
    /// The command line, program first. Empty when it was not asked for or cannot be read.
    pub args: Vec<String>,
    /// The working folder, when asked for and readable.
    pub cwd: Option<std::path::PathBuf>,
    /// When it started, in seconds since 1970.
    pub started: u64,
}

/// `pid` and every process started under it, read from `rows`: `pid` first. A row counts as a child
/// only when it started no earlier than its parent (a parent number can be given out again). Empty
/// when `pid` is not in `rows`.
pub fn tree_under(rows: &[ProcessRow], pid: u32) -> Vec<u32> {
    let Some(root) = rows.iter().find(|r| r.pid == pid) else {
        return Vec::new();
    };
    let mut tree = vec![(root.pid, root.started)];
    let mut at = 0;
    while at < tree.len() {
        let (parent, parent_started) = tree[at];
        at += 1;
        for r in rows {
            if r.parent == Some(parent)
                && r.started >= parent_started
                && !tree.iter().any(|(p, _)| *p == r.pid)
            {
                tree.push((r.pid, r.started));
            }
        }
    }
    tree.into_iter().map(|(p, _)| p).collect()
}

/// `pid` and its parents, nearest first, read from `rows` (at most `max`). A parent that started later
/// than its child is not its parent (the number was given out again): the chain ends there.
pub fn chain_above(rows: &[ProcessRow], pid: u32, max: usize) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut cur = rows.iter().find(|r| r.pid == pid);
    while let Some(row) = cur {
        if chain.len() >= max || chain.contains(&row.pid) {
            break;
        }
        chain.push(row.pid);
        cur = row
            .parent
            .and_then(|pp| rows.iter().find(|r| r.pid == pp))
            .filter(|p| p.started <= row.started);
    }
    chain
}

/// The process table of Windows.
#[cfg(windows)]
pub mod table {
    use super::ProcessRow;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    /// How much of each row to read.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Detail {
        /// Process, parent, name and start time.
        Parents,
        /// Also the command line and the working folder (slower: each process is opened).
        Everything,
    }

    fn kind(detail: Detail) -> ProcessRefreshKind {
        match detail {
            Detail::Parents => ProcessRefreshKind::nothing(),
            Detail::Everything => ProcessRefreshKind::nothing()
                .with_cmd(UpdateKind::Always)
                .with_cwd(UpdateKind::Always),
        }
    }

    fn row(p: &sysinfo::Process) -> ProcessRow {
        ProcessRow {
            pid: p.pid().as_u32(),
            parent: p.parent().map(Pid::as_u32),
            name: p.name().to_string_lossy().into_owned(),
            args: p.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect(),
            cwd: p.cwd().map(std::path::Path::to_path_buf),
            started: p.start_time(),
        }
    }

    /// Every process the system shows this account. Empty when the table cannot be read.
    pub fn rows(detail: Detail) -> Vec<ProcessRow> {
        let Ok(mut sys) = System::new() else {
            return Vec::new();
        };
        sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind(detail));
        sys.processes().values().map(row).collect()
    }

    /// The row of one process, with everything, or none when it does not exist.
    pub fn one(pid: u32) -> Option<ProcessRow> {
        let mut sys = System::new().ok()?;
        let pid = Pid::from_u32(pid);
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, kind(Detail::Everything));
        sys.process(pid).map(row)
    }

    /// Ends each of `pids`. Returns how many the system agreed to end.
    pub fn end(pids: &[u32]) -> usize {
        let Ok(mut sys) = System::new() else {
            return 0;
        };
        let list: Vec<Pid> = pids.iter().map(|p| Pid::from_u32(*p)).collect();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&list),
            true,
            ProcessRefreshKind::nothing(),
        );
        list.iter()
            .filter(|p| sys.process(**p).is_some_and(sysinfo::Process::kill))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, parent: Option<u32>, started: u64) -> ProcessRow {
        ProcessRow {
            pid,
            parent,
            name: String::new(),
            args: Vec::new(),
            cwd: None,
            started,
        }
    }

    #[test]
    fn the_tree_under_a_process_and_the_chain_above_one() {
        let rows = vec![
            row(10, Some(1), 100),
            row(20, Some(10), 110),
            row(30, Some(20), 120),
            row(40, Some(10), 105),
            // Its parent number 20 was given out again: this one started before the process 20 of now.
            row(50, Some(20), 90),
            row(60, Some(7), 100),
        ];
        let mut tree = tree_under(&rows, 10);
        tree.sort_unstable();
        assert_eq!(tree, [10, 20, 30, 40]);
        assert_eq!(tree_under(&rows, 99), Vec::<u32>::new());
        assert_eq!(chain_above(&rows, 30, 64), [30, 20, 10]);
        assert_eq!(chain_above(&rows, 30, 2), [30, 20]);
        assert_eq!(chain_above(&rows, 50, 64), [50]);
        assert_eq!(chain_above(&rows, 99, 64), Vec::<u32>::new());
    }

    #[test]
    fn a_program_is_found_with_the_endings_of_windows() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        let b = d.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        for f in [
            a.join("codex.cmd"),
            b.join("codex.exe"),
            b.join("agy"),
            b.join("tool.exe"),
        ] {
            std::fs::write(&f, "").unwrap();
            set_mode(&f, 0o755).unwrap();
        }
        let path = std::env::join_paths([&a, &b])
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let endings = program_endings(".COM;.EXE;.BAT;.CMD");
        assert_eq!(endings, [".com", ".exe", ".bat", ".cmd"]);
        assert_eq!(program_endings(""), endings);
        // The first folder wins, with whichever ending it has there.
        assert_eq!(find_program("codex", &path, &endings), Some(a.join("codex.cmd")));
        assert_eq!(
            find_program("codex.exe", &path, &endings),
            Some(b.join("codex.exe"))
        );
        assert_eq!(find_program("tool", &path, &endings), Some(b.join("tool.exe")));
        // A file without an ending is found last.
        assert_eq!(find_program("agy", &path, &endings), Some(b.join("agy")));
        assert_eq!(find_program("nothing", &path, &endings), None);
        // Without endings (Unix) only the exact name counts.
        assert_eq!(find_program("codex", &path, &[]), None);
        assert_eq!(find_program("agy", &path, &[]), Some(b.join("agy")));
        // A name with a separator is that path.
        let full = b.join("tool").to_string_lossy().into_owned();
        assert_eq!(find_program(&full, "", &endings), Some(b.join("tool.exe")));
        assert_eq!(find_program(&full, "", &[]), None);
    }

    #[test]
    fn a_folder_outside_the_profile_is_told_apart() {
        let home = Path::new(r"C:\Users\ada");
        for inside in [
            r"C:\Users\ada",
            r"C:\Users\ada\.smurg\node",
            r"c:\users\ADA\.smurg\node\",
            r"C:/Users/ada/AppData/Local/Temp/x",
            r"\\?\C:\Users\ada\.smurg",
        ] {
            assert!(!is_outside(Path::new(inside), Some(home)), "{inside}");
        }
        for outside in [r"C:\smurg", r"C:\Users\adam\.smurg", r"D:\Users\ada", r"C:\Users"] {
            assert!(is_outside(Path::new(outside), Some(home)), "{outside}");
        }
        assert!(is_outside(Path::new(r"C:\Users\ada"), None));
    }

    #[test]
    fn a_verbatim_path_of_windows_gets_its_usual_spelling() {
        assert_eq!(plain_text(r"\\?\C:\Users\ada").as_deref(), Some(r"C:\Users\ada"));
        assert_eq!(
            plain_text(r"\\?\UNC\host\share\a").as_deref(),
            Some(r"\\host\share\a")
        );
        assert_eq!(plain_text(r"C:\Users\ada"), None);
        assert_eq!(plain_text(r"\\?\Volume{1b3c}\a"), None);
        assert_eq!(plain_text("/home/ada"), None);
        // On this system: a real folder keeps a spelling that names the same folder.
        let d = tempfile::tempdir().unwrap();
        let real = canonicalize(d.path()).unwrap();
        assert!(real.is_dir());
        assert!(!real.to_string_lossy().starts_with(r"\\?\"));
    }

    #[test]
    fn this_process_exists_and_a_file_made_private_is() {
        assert!(exists(std::process::id()));
        assert!(is_mine(std::process::id()));
        assert!(parent_id().is_some());
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        private_file(std::fs::OpenOptions::new().write(true).create_new(true))
            .open(&p)
            .unwrap();
        if cfg!(unix) {
            assert_eq!(mode_of(&p), Some(0o600));
            assert!(!is_executable(&p));
            set_mode(&p, 0o700).unwrap();
            assert!(is_executable(&p));
        } else {
            assert_eq!(mode_of(&p), None);
            assert!(is_executable(&p));
        }
    }
}
