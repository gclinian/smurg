//! The plugin's approval of smurg commands (section 7, E1, and the messages tier): the `PreToolUse`
//! hook answers `permissionDecision: allow` for a `Bash` call whose whole command is one plain `smurg`
//! command of one of two tiers, and only when that `smurg` is this smurg. It is decided here from the
//! command text and the hook input, with no daemon call.
//!
//! - **Read-only**, always: `check`, `agents`, `task list`, `task show`, `session me`, `skills`,
//!   `status`, `version`, and the help forms (`smurg help …`, `smurg … --help`).
//! - **Messages**, unless the person turned it off (`smurg settings --approve-messages off`, read from
//!   `config.json`): `send`, `reply`, `task start` and `task done`, with only their own options, and a
//!   `--body-file` or `--spec-file` only from the working folder (when it is not the home folder or
//!   above it) or a temporary folder and never a secret file.
//!
//! Every other call gets no decision, so Claude Code's own rules and prompt apply: `setup`, and every
//! command that changes who is trusted or what runs. The hook never answers `deny` or `ask`.
//!
//! **Not on Windows yet.** The rules below are made for a POSIX shell (bash, zsh) and POSIX paths. On
//! Windows an agent may run its commands in PowerShell or `cmd.exe`, where a quoted word means
//! something else (`cmd.exe` knows no single quotes and expands `%NAME%` and `&` inside them), and a
//! program is found by other rules (`PATHEXT`, the working folder first). Until those rules are
//! written and tested there, [`decide`] approves nothing on Windows: the agent's own permission
//! question applies.

use std::path::{Path, PathBuf};

/// The longest command that is approved, in bytes.
const MAX_COMMAND: usize = 4096;

/// The characters of an unquoted word: nothing the shell treats as syntax. An unquoted word does
/// not start with `=` either: zsh (the default shell on macOS) replaces `=name` with the full path of
/// the command `name`.
fn plain_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._/:@=,+-".contains(c)
}

/// True when `text` is a plain word: not empty, only [`plain_char`] characters, not starting with `=`.
fn plain_word(text: &str) -> bool {
    !text.is_empty() && !text.starts_with('=') && text.chars().all(plain_char)
}

/// What the decision needs to know about where the hook runs.
pub struct Ctx {
    /// This `smurg` executable.
    pub exe: PathBuf,
    /// The plugin's folder (`CLAUDE_PLUGIN_ROOT`), whose `bin/smurg` names this smurg.
    pub plugin_root: Option<PathBuf>,
    /// The hook's `PATH`.
    pub path: String,
    /// The temporary folders a `--body-file` or `--spec-file` may come from (besides the working
    /// folder): `std::env::temp_dir()`, `/tmp`, `$CLAUDE_CODE_TMPDIR` and what they resolve to.
    /// Canonical.
    pub temp_dirs: Vec<PathBuf>,
    /// smurg's state folder: no file in it is approved.
    pub state: Option<PathBuf>,
    /// The home folder: a working folder that is the home folder or holds it approves no file (smurg's
    /// list of secret files is made for project folders, not for a home folder).
    pub home: Option<PathBuf>,
    /// The messages tier is on (`approve_messages` in `config.json`).
    pub approve_messages: bool,
}

impl Ctx {
    /// The context of this process: its executable, `CLAUDE_PLUGIN_ROOT`, `PATH`, the temporary
    /// folders and the setting `approve_messages` of the state folder's `config.json`.
    pub fn from_env() -> Option<Ctx> {
        let state = crate::client::daemon_state_dir().ok();
        Some(Ctx {
            exe: std::env::current_exe().ok()?,
            plugin_root: std::env::var_os("CLAUDE_PLUGIN_ROOT")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            path: std::env::var("PATH").unwrap_or_default(),
            temp_dirs: temp_dirs(std::env::var_os("CLAUDE_CODE_TMPDIR")),
            approve_messages: state.as_deref().is_some_and(approve_messages),
            state: state.map(|s| smurg_daemon::os::canonicalize(&s).unwrap_or(s)),
            home: smurg_daemon::util::home_dir(),
        })
    }

    /// The real paths ([`real_path`]) of the two programs that are this smurg: the executable and the
    /// plugin's `bin/smurg`.
    fn ours(&self) -> Vec<PathBuf> {
        let mut v = Vec::new();
        if let Some(p) = real_path(&self.exe) {
            v.push(p);
        }
        if let Some(p) = self.plugin_bin().as_deref().and_then(real_path) {
            v.push(p);
        }
        v
    }

    fn plugin_bin(&self) -> Option<PathBuf> {
        Some(self.plugin_root.as_ref()?.join("bin").join("smurg"))
    }

    /// True when the program word names this smurg. Its path is resolved by [`real_path`], never
    /// through `/proc` or `/dev`: `/proc/self/exe` is this smurg in the hook's process but the shell
    /// itself in the Bash tool's, which would run the next word as a script.
    fn is_ours(&self, program: &str) -> bool {
        let ours = self.ours();
        if program.starts_with('/') {
            return real_path(Path::new(program)).is_some_and(|p| ours.contains(&p));
        }
        if program != "smurg" {
            return false;
        }
        // A relative or empty entry would find a `smurg` planted in the working folder.
        let dirs: Vec<&str> = self.path.split(':').collect();
        if dirs.iter().any(|d| !d.starts_with('/')) {
            return false;
        }
        match dirs
            .iter()
            .map(|d| Path::new(d).join("smurg"))
            .find(|p| is_executable(p))
        {
            Some(found) => real_path(&found).is_some_and(|p| ours.contains(&p)),
            None => self.plugin_bin().is_some_and(|b| b.is_file()),
        }
    }
}

/// The real path of an absolute `path` (symbolic links resolved, as `std::fs::canonicalize` does),
/// or `None` when it does not exist, is not absolute, takes too many links, or passes through `/proc`
/// or `/dev` on the way. What a path there names depends on the process that opens it
/// (`/proc/self/…`, `/proc/thread-self/…`, `/dev/fd/…`, `/dev/stdin`): the hook would judge one file and
/// the Bash tool's shell use another.
fn real_path(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    if !path.is_absolute() {
        return None;
    }
    let mut todo: Vec<std::ffi::OsString> = Vec::new();
    let push = |todo: &mut Vec<std::ffi::OsString>, p: &Path| {
        for c in p.components().rev() {
            match c {
                Component::Normal(n) => todo.push(n.to_os_string()),
                Component::ParentDir => todo.push("..".into()),
                Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
            }
        }
    };
    push(&mut todo, path);
    let mut out = PathBuf::from("/");
    let mut links = 0;
    while let Some(c) = todo.pop() {
        if c == ".." {
            out.pop();
            continue;
        }
        out.push(&c);
        if out.starts_with("/proc") || out.starts_with("/dev") {
            return None;
        }
        let meta = std::fs::symlink_metadata(&out).ok()?;
        if meta.file_type().is_symlink() {
            links += 1;
            if links > 40 {
                return None;
            }
            let target = std::fs::read_link(&out).ok()?;
            out.pop();
            if target.is_absolute() {
                out = PathBuf::from("/");
            }
            push(&mut todo, &target);
        }
    }
    Some(out)
}

/// The canonical temporary folders: `std::env::temp_dir()` (`$TMPDIR`), `/tmp` (on macOS both
/// resolve to folders under `/private`) and `claude_code_tmpdir` (`$CLAUDE_CODE_TMPDIR`) when it is
/// set: the folders the CLI reads a `--body-file` from inside a session. The ones that do not exist
/// are left out.
fn temp_dirs(claude_code_tmpdir: Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let named = claude_code_tmpdir.filter(|d| !d.is_empty()).map(PathBuf::from);
    let mut v: Vec<PathBuf> = Vec::new();
    for d in [std::env::temp_dir(), PathBuf::from("/tmp")]
        .into_iter()
        .chain(named)
    {
        if let Ok(d) = smurg_daemon::os::canonicalize(d)
            && !v.contains(&d)
        {
            v.push(d);
        }
    }
    v
}

/// The setting `approve_messages` of `<state>/config.json`: on when the file is missing or does not
/// name it, or names it `null` (as the daemon reads it); off when the file cannot be read or parsed,
/// or the value is another non-boolean (fail closed).
pub fn approve_messages(state: &Path) -> bool {
    let path = smurg_daemon::StatePaths::new(state.to_path_buf()).config();
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
        Err(_) => return false,
    };
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(serde_json::Value::Object(m)) => match m.get("approve_messages") {
            None | Some(serde_json::Value::Null) => true,
            Some(serde_json::Value::Bool(on)) => *on,
            Some(_) => false,
        },
        _ => false,
    }
}

fn is_executable(p: &Path) -> bool {
    smurg_daemon::os::is_executable(p)
}

/// True when the hook input `v` is a `Bash` call of one command of this smurg that one of the two
/// tiers approves.
pub fn decide(v: &serde_json::Value, ctx: &Ctx) -> bool {
    if cfg!(windows) {
        return false;
    }
    if v.get("tool_name").and_then(|t| t.as_str()) != Some("Bash") {
        return false;
    }
    let Some(command) = v
        .get("tool_input")
        .and_then(|i| i.get("command"))
        .and_then(|c| c.as_str())
    else {
        return false;
    };
    if command.len() > MAX_COMMAND || command.chars().any(char::is_control) {
        return false;
    }
    let Some(words) = split_words(command) else {
        return false;
    };
    let Some((program, rest)) = words.split_first() else {
        return false;
    };
    let approved = read_only(rest)
        || (ctx.approve_messages && {
            let cwd = v
                .get("cwd")
                .and_then(|c| c.as_str())
                .and_then(|c| real_path(Path::new(c)));
            message(rest, &Files { ctx, cwd })
        });
    approved && ctx.is_ours(&program.text)
}

/// One word of a command, with its quotes taken off.
#[derive(Debug)]
struct Word {
    /// The text the program gets.
    text: String,
    /// True when the text is a plain word ([`plain_word`]), also when it was written in quotes.
    plain: bool,
    /// True when the word was written in quotes.
    quoted: bool,
}

impl Word {
    /// True when this word is `s` written plainly.
    fn is(&self, s: &str) -> bool {
        self.plain && self.text == s
    }
}

/// The words of a command, separated by spaces. A word is unquoted (only [`plain_char`]
/// characters and not starting with `=`: no shell syntax in bash or zsh), single-quoted (anything but `'`) or double-quoted (anything but
/// `"`, `$`, `` ` ``, `\` and `!`: nothing the shell would expand); a quoted word ends at a space or
/// the end of the command. `None` for anything else, an unclosed quote among it. Control characters
/// are refused before.
fn split_words(command: &str) -> Option<Vec<Word>> {
    let mut words = Vec::new();
    let mut chars = command.chars().peekable();
    loop {
        while chars.peek() == Some(&' ') {
            chars.next();
        }
        let Some(&c) = chars.peek() else {
            return Some(words);
        };
        let mut text = String::new();
        let quoted = c == '\'' || c == '"';
        if quoted {
            chars.next();
            loop {
                match chars.next()? {
                    q if q == c => break,
                    '$' | '`' | '\\' | '!' if c == '"' => return None,
                    x => text.push(x),
                }
            }
            // A quoted string is a whole word.
            if chars.peek().is_some_and(|c| *c != ' ') {
                return None;
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ' ' {
                    break;
                }
                if !plain_char(c) || (text.is_empty() && c == '=') {
                    return None;
                }
                text.push(c);
                chars.next();
            }
        }
        let plain = plain_word(&text);
        words.push(Word { text, plain, quoted });
    }
}

/// True when the words after the program are one of the read-only commands: `check [--wait]
/// [--timeout N] [--peek] [--json]`, `agents [--json]`, `task list [--json]`, `task show t_<16 hex>
/// [--json]`, `session me [--json]`, `skills list`, `skills get smurg [--reference
/// references/<[a-z-]+>.md]`, `status [--json]`, `version`, or a help form ([`help`]). Flags come
/// after the command words, in any order, each at most once. Every word must be plain.
fn read_only(words: &[Word]) -> bool {
    if !words.iter().all(|w| w.plain) {
        return false;
    }
    let words: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
    match words.as_slice() {
        ["check", flags @ ..] => flags_ok(flags, &["--wait", "--peek", "--json"], &[("--timeout", digits)]),
        ["agents", flags @ ..]
        | ["task", "list", flags @ ..]
        | ["session", "me", flags @ ..]
        | ["status", flags @ ..] => flags_ok(flags, &["--json"], &[]),
        ["task", "show", id, flags @ ..] => task_id(id) && flags_ok(flags, &["--json"], &[]),
        ["skills", "list"] | ["version"] => true,
        ["skills", "get", "smurg", flags @ ..] => flags_ok(flags, &[], &[("--reference", reference)]),
        _ => help(&words),
    }
}

/// The help forms: `help`, `help <words>`, `--help`, `-h`, and `<words> --help` / `<words> -h`,
/// where `<words>` is one to three words of `[a-z-]+` that do not start with `-` (the help flag is the
/// last word and the only flag). Not `hook`: `smurg hook …` runs before the argument parser.
fn help(words: &[&str]) -> bool {
    let word = |w: &&str| {
        !w.is_empty() && !w.starts_with('-') && w.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    };
    let names = match words {
        ["help", names @ ..] => names,
        [names @ .., "--help" | "-h"] => names,
        _ => return false,
    };
    names.len() <= 3 && names.iter().all(word) && names.first() != Some(&"hook")
}

/// An option with a value, and the check of its value.
type ValueFlag = (&'static str, fn(&str) -> bool);

/// True when `flags` holds only the given switches and options (an option with a value that passes
/// its check), each at most once.
fn flags_ok(flags: &[&str], switches: &[&str], options: &[ValueFlag]) -> bool {
    let mut seen: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < flags.len() {
        let f = flags[i];
        if seen.contains(&f) {
            return false;
        }
        seen.push(f);
        if switches.contains(&f) {
            i += 1;
        } else if let Some((_, check)) = options.iter().find(|(name, _)| *name == f) {
            match flags.get(i + 1) {
                Some(v) if check(v) => i += 2,
                _ => return false,
            }
        } else {
            return false;
        }
    }
    true
}

fn digits(v: &str) -> bool {
    !v.is_empty() && v.len() <= 9 && v.bytes().all(|b| b.is_ascii_digit())
}

fn task_id(v: &str) -> bool {
    v.strip_prefix("t_").is_some_and(|h| {
        h.len() == 16
            && h.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn reference(v: &str) -> bool {
    v.strip_prefix("references/")
        .and_then(|r| r.strip_suffix(".md"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'))
}

/// What an option of a message command takes.
#[derive(Clone, Copy)]
enum Value {
    /// A switch: no value.
    None,
    /// An address, an id, a kind, an outcome, a workspace or a worktree choice: a plain word.
    Plain,
    /// The address of `--to`: a plain word, or a quoted word that starts with `@` (a person's address
    /// may hold a space: `"@Ann Lee"`). An agent's address is a plain word.
    To,
    /// Free text (a subject, a body, a title, a spec): any word.
    Text,
    /// A file smurg reads and sends ([`Files::ok`]).
    File,
}

/// The options every message command takes besides its own: `--json` and `--workspace <ID>`.
const GLOBAL: [(&str, Value); 2] = [("--json", Value::None), ("--workspace", Value::Plain)];

/// The options of `smurg send` (`SendArgs`).
const SEND: [(&str, Value); 7] = [
    ("--to", Value::To),
    ("--kind", Value::Plain),
    ("--subject", Value::Text),
    ("--body", Value::Text),
    ("--body-file", Value::File),
    ("--task", Value::Plain),
    ("--request-id", Value::Plain),
];

/// The options of `smurg reply` (`ReplyArgs`).
const REPLY: [(&str, Value); 4] = [
    ("--id", Value::Plain),
    ("--body", Value::Text),
    ("--body-file", Value::File),
    ("--request-id", Value::Plain),
];

/// The options of `smurg task start` (`TaskCmd::Start`).
const TASK_START: [(&str, Value); 6] = [
    ("--to", Value::To),
    ("--spec", Value::Text),
    ("--spec-file", Value::File),
    ("--title", Value::Text),
    ("--worktree", Value::Plain),
    ("--request-id", Value::Plain),
];

/// The options of `smurg task done` (`TaskCmd::Done`).
const TASK_DONE: [(&str, Value); 4] = [
    ("--id", Value::Plain),
    ("--outcome", Value::Plain),
    ("--body", Value::Text),
    ("--body-file", Value::File),
];

/// True when the words after the program are one of the message commands (`send`, `reply`, `task
/// start`, `task done`) with only its own options, each at most once, and values that pass their
/// rule. No value starts with `-` (so `-` for standard input is refused, and no value can be taken
/// for an option).
fn message(words: &[Word], files: &Files) -> bool {
    let (options, flags): (&[(&str, Value)], &[Word]) = match words {
        [a, flags @ ..] if a.is("send") => (&SEND, flags),
        [a, flags @ ..] if a.is("reply") => (&REPLY, flags),
        [a, b, flags @ ..] if a.is("task") && b.is("start") => (&TASK_START, flags),
        [a, b, flags @ ..] if a.is("task") && b.is("done") => (&TASK_DONE, flags),
        _ => return false,
    };
    let mut seen: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < flags.len() {
        let f = &flags[i];
        let Some((name, kind)) = options.iter().chain(GLOBAL.iter()).find(|(name, _)| f.is(name)) else {
            return false;
        };
        if seen.contains(name) {
            return false;
        }
        seen.push(name);
        if let Value::None = kind {
            i += 1;
            continue;
        }
        let Some(v) = flags.get(i + 1) else {
            return false;
        };
        if v.text.starts_with('-') {
            return false;
        }
        let ok = match kind {
            Value::None | Value::Text => true,
            Value::Plain => v.plain,
            Value::To => v.plain || (v.quoted && v.text.starts_with('@')),
            Value::File => files.ok(&v.text),
        };
        if !ok {
            return false;
        }
        i += 2;
    }
    true
}

/// Where a file named in a message command may come from.
struct Files<'a> {
    ctx: &'a Ctx,
    /// The canonical working folder of the hook input; `None`: no file is approved.
    cwd: Option<PathBuf>,
}

impl Files<'_> {
    /// True when `named` (absolute, or relative to the working folder) is a regular file whose real
    /// path (links resolved) lies in the working folder (when that is not the home folder or above
    /// it) or a temporary folder, not in smurg's state
    /// folder, and that `files read` would serve to other machines: not a secret file by smurg's own
    /// rule and not in a `.git` folder (named or real).
    fn ok(&self, named: &str) -> bool {
        let Some(cwd) = &self.cwd else {
            return false;
        };
        if named.is_empty() || smurg_files::is_secret_path(named) || in_git(Path::new(named)) {
            return false;
        }
        // Resolved here as the shell resolves it there: never through `/proc` or `/dev`, whose
        // `self` is another process for the shell (`/proc/self/cwd/…` is the hook's working folder).
        let Some(real) = real_path(&cwd.join(named)) else {
            return false;
        };
        let Some(real_s) = real.to_str() else {
            return false;
        };
        // The working folder counts only when it is not the home folder and does not hold it: the
        // secret list knows project folders, not every tool's credential file in a home folder.
        let cwd_ok = !self
            .ctx
            .home
            .as_deref()
            .is_some_and(|h| smurg_daemon::util::holds_home(cwd, h));
        let Some(rel) = std::iter::once(cwd)
            .filter(|_| cwd_ok)
            .chain(self.ctx.temp_dirs.iter())
            .find_map(|root| real.strip_prefix(root).ok())
        else {
            return false;
        };
        !self.ctx.state.as_ref().is_some_and(|s| real.starts_with(s))
            && !smurg_files::is_secret_path(real_s)
            && !in_git(rel)
            && std::fs::metadata(&real).is_ok_and(|m| m.is_file())
    }
}

/// True when a component of `path` is `.git` or a name a file system may take for it (the folder
/// `files read` never serves to anyone).
fn in_git(path: &Path) -> bool {
    path.components().any(|c| smurg_files::is_git_name(c.as_os_str()))
}

// The rules are those of a POSIX shell and POSIX paths (see the top of this file).
#[cfg(test)]
#[cfg(unix)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn bash(command: &str) -> serde_json::Value {
        serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_input": {"command": command}})
    }

    /// A context for `exe` with nothing else: no plugin, an empty `PATH`, no temporary folders and the
    /// messages tier off.
    fn bare(exe: &Path) -> Ctx {
        Ctx {
            exe: exe.to_path_buf(),
            plugin_root: None,
            path: String::new(),
            temp_dirs: Vec::new(),
            state: None,
            home: None,
            approve_messages: false,
        }
    }

    fn exe_at(dir: &Path) -> PathBuf {
        let p = dir.join("smurg");
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn approves_only_read_only_smurg() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = exe_at(&bin);
        let ctx = Ctx {
            path: format!("/nonexistent:{}:/usr/bin", bin.display()),
            ..bare(&exe)
        };
        let exe_s = exe.display().to_string();
        for ok in [
            "smurg check".to_string(),
            "smurg check --wait --timeout 60".to_string(),
            format!("{exe_s} check"),
            format!("'{exe_s}' check --json"),
            "smurg agents --json".to_string(),
            "smurg task show t_0123456789abcdef".to_string(),
            "smurg task list".to_string(),
            "smurg session me".to_string(),
            "smurg skills list".to_string(),
            "smurg skills get smurg --reference references/setup.md".to_string(),
            "smurg skills get smurg".to_string(),
            "smurg status".to_string(),
            "smurg status --json".to_string(),
            "smurg version".to_string(),
            "  smurg   check  --peek ".to_string(),
        ] {
            assert!(decide(&bash(&ok), &ctx), "{ok}");
        }
        for no in [
            "smurg setup",
            "smurg setup --wait 90",
            "smurg setup --name x",
            "smurg check; id",
            "smurg check && x",
            "smurg check | x",
            "smurg check $(x)",
            "`x`",
            "smurg check `x`",
            "smurg check > f",
            "FOO=1 smurg check",
            "env smurg check",
            "smurg send --to a/b --subject x --body-file f",
            "smurg reply --id m_0123456789abcdef --body-file f",
            "smurg task start --to box --spec-file f --title t",
            "smurg task done --id t_0123456789abcdef --outcome succeeded --body-file f",
            "smurg grant ann --mail allow",
            "smurg inbox answer i_0123456789abcdef allow",
            "smurg check\nid",
            "/tmp/smurg check",
            "smurg check --json --json",
            "smurg check --timeout",
            "smurg check --timeout x",
            "smurg task show t_0123",
            "smurg skills get smurg --reference ../x.md",
            "smurg skills get smurg --reference references/x.md --reference references/y.md",
            "smurg check 'a",
            "smurg check 'a'b",
            "smurg",
            "",
            "smurg version extra",
        ] {
            assert!(!decide(&bash(no), &ctx), "{no:?}");
        }
        // Not the Bash tool.
        let mut v = bash("smurg check");
        v["tool_name"] = "Read".into();
        assert!(!decide(&v, &ctx));
        assert!(!decide(&serde_json::json!({"tool_name": "Bash"}), &ctx));
        let long = format!("smurg check{}", " ".repeat(MAX_COMMAND));
        assert!(!decide(&bash(&long), &ctx));

        // A relative or empty entry in PATH: `smurg` is never approved by name (the full path still is).
        for path in [
            format!(".:{}", bin.display()),
            format!("{}::/usr/bin", bin.display()),
            format!("{}:", bin.display()),
        ] {
            let c = Ctx { path, ..bare(&exe) };
            assert!(!decide(&bash("smurg check"), &c), "{}", c.path);
            assert!(decide(&bash(&format!("{exe_s} check")), &c), "{}", c.path);
        }
        // The first `smurg` on PATH is another file.
        let other = tmp.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        exe_at(&other);
        let c = Ctx {
            path: format!("{}:{}", other.display(), bin.display()),
            ..bare(&exe)
        };
        assert!(!decide(&bash("smurg check"), &c));
        // No `smurg` on PATH: approved only when the plugin's `bin/smurg` exists, and its full path
        // names this smurg when it leads to it.
        let plugin = tmp.path().join("plugin");
        std::fs::create_dir_all(plugin.join("bin")).unwrap();
        let mut c = Ctx {
            plugin_root: Some(plugin.clone()),
            path: "/usr/bin:/bin".into(),
            ..bare(&exe)
        };
        assert!(!decide(&bash("smurg check"), &c));
        exe_at(&plugin.join("bin"));
        assert!(decide(&bash("smurg check"), &c));
        assert!(decide(
            &bash(&format!("{}/bin/smurg check", plugin.display())),
            &c
        ));
        c.plugin_root = None;
        assert!(!decide(&bash("smurg check"), &c));
    }

    /// A path through `/proc` or `/dev` names one file in the hook's process and another in the
    /// shell's: `/proc/self/exe` is this smurg for the hook, but the shell itself in the Bash tool,
    /// which then runs a file named `check` in the working folder as a script. Never approved, nor a
    /// link that leads there, nor a file named that way.
    #[test]
    fn paths_through_proc_and_dev_are_never_approved() {
        let exe = std::env::current_exe().unwrap();
        let mut m = Msg::new();
        m.ctx.exe = exe.clone();
        // The test's own working folder as a temporary folder: `/proc/self/cwd/…` would lead there.
        let here = smurg_daemon::os::canonicalize(std::env::current_dir().unwrap()).unwrap();
        m.ctx.temp_dirs.push(here.clone());
        let in_here = std::fs::read_dir(&here)
            .unwrap()
            .filter_map(Result::ok)
            .find(|f| f.file_type().is_ok_and(|t| t.is_file()))
            .unwrap()
            .file_name()
            .into_string()
            .unwrap();
        assert!(m.ok(&format!("{} check", exe.display())));
        let e = exe.display();
        assert!(m.ok(&format!(
            "{e} reply --id m_1 --body-file {}/{in_here}",
            here.display()
        )));
        let link = m.cwd.join("self-exe");
        std::os::unix::fs::symlink("/proc/self/exe", &link).unwrap();
        std::os::unix::fs::symlink("/proc/self/cwd", m.cwd.join("self-cwd")).unwrap();
        std::os::unix::fs::symlink("/dev/stdin", m.cwd.join("stdin.txt")).unwrap();
        for no in [
            "/proc/self/exe check".to_string(),
            "/proc/self/exe version".to_string(),
            "/proc/thread-self/exe status".to_string(),
            "/proc/thread-self/exe send --to a/b --body x".to_string(),
            format!("/proc/{}/exe check", std::process::id()),
            "'/proc/self/exe' check".to_string(),
            format!("{} check", link.display()),
            format!("/proc/self/cwd/{in_here} check"),
            format!("{e} reply --id m_1 --body-file /proc/self/cwd/{in_here}"),
            format!("{e} reply --id m_1 --body-file self-cwd/{in_here}"),
            format!("{e} reply --id m_1 --body-file /dev/stdin"),
            format!("{e} reply --id m_1 --body-file /dev/fd/0"),
            format!("{e} reply --id m_1 --body-file stdin.txt"),
        ] {
            assert!(!m.ok(&no), "{no:?}");
        }
        // A `smurg` on PATH that leads to `/proc/self/exe`.
        let bin = m.outside.join("procbin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink("/proc/self/exe", bin.join("smurg")).unwrap();
        m.ctx.path = format!("{}:/usr/bin", bin.display());
        assert!(!m.ok("smurg check"));
        // A cwd in the input that is a path through `/proc`: no file is approved.
        let mut v = m.input(&format!("{e} reply --id m_1 --body-file {in_here}"));
        v["cwd"] = here.display().to_string().into();
        assert!(decide(&v, &m.ctx));
        v["cwd"] = "/proc/self/cwd".into();
        assert!(!decide(&v, &m.ctx));
    }

    #[test]
    fn real_paths_follow_links_like_canonicalize() {
        let tmp = tempfile::tempdir().unwrap();
        let root = smurg_daemon::os::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/b/f"), "x").unwrap();
        std::os::unix::fs::symlink(root.join("a/b"), root.join("abs")).unwrap();
        std::os::unix::fs::symlink("a/b/f", root.join("rel")).unwrap();
        std::os::unix::fs::symlink("../a/b/f", root.join("a/up")).unwrap();
        std::os::unix::fs::symlink("loop", root.join("loop")).unwrap();
        for p in [
            "a/b/f",
            "abs/f",
            "rel",
            "a/up",
            "a/b/../b/f",
            "abs/../b/f",
            "./a/b/f",
        ] {
            let p = root.join(p);
            assert_eq!(
                real_path(&p),
                smurg_daemon::os::canonicalize(&p).ok(),
                "{}",
                p.display()
            );
        }
        assert_eq!(real_path(&root.join("missing")), None);
        assert_eq!(real_path(&root.join("loop")), None);
        assert_eq!(real_path(Path::new("a/b/f")), None);
    }

    #[test]
    fn help_is_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = exe_at(tmp.path());
        let c = Ctx {
            path: tmp.path().display().to_string(),
            ..bare(&exe)
        };
        for ok in [
            "smurg invite --help",
            "smurg task start -h",
            "smurg help task",
            "smurg help",
            "smurg --help",
            "smurg -h",
            "smurg help task start",
            "smurg member remove --help",
        ] {
            assert!(decide(&bash(ok), &c), "{ok}");
        }
        for no in [
            "smurg invite --help --uses 1",
            "smurg invite --uses 1 --help",
            "smurg invite --uses --help",
            "smurg --help; x",
            "smurg a b c d --help",
            "smurg help a b c d",
            "smurg Invite --help",
            "smurg hook wait --help",
            "smurg hook --help",
            "smurg --help --help",
            "smurg 'invite --help'",
        ] {
            assert!(!decide(&bash(no), &c), "{no:?}");
        }
    }

    /// A temporary layout for the messages tier: this smurg on `PATH`, a working folder, a temporary
    /// folder passed as one, and a second folder that is neither.
    struct Msg {
        _tmp: tempfile::TempDir,
        ctx: Ctx,
        exe: String,
        cwd: PathBuf,
        temp: PathBuf,
        outside: PathBuf,
    }

    impl Msg {
        fn new() -> Msg {
            let tmp = tempfile::tempdir().unwrap();
            let root = smurg_daemon::os::canonicalize(tmp.path()).unwrap();
            let bin = root.join("bin");
            let cwd = root.join("work");
            let temp = root.join("temp");
            let outside = root.join("outside");
            for d in [&bin, &cwd, &temp, &outside] {
                std::fs::create_dir_all(d).unwrap();
            }
            let exe = exe_at(&bin);
            let ctx = Ctx {
                path: format!("{}:/usr/bin", bin.display()),
                temp_dirs: vec![temp.clone()],
                state: Some(root.join("state")),
                approve_messages: true,
                ..bare(&exe)
            };
            Msg {
                _tmp: tmp,
                ctx,
                exe: exe.display().to_string(),
                cwd,
                temp,
                outside,
            }
        }

        fn input(&self, command: &str) -> serde_json::Value {
            let mut v = bash(command);
            v["cwd"] = self.cwd.display().to_string().into();
            v
        }

        fn ok(&self, command: &str) -> bool {
            decide(&self.input(command), &self.ctx)
        }
    }

    fn file(at: &Path) -> String {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, "text\n").unwrap();
        at.display().to_string()
    }

    #[test]
    fn approves_an_agents_own_messages() {
        let mut m = Msg::new();
        let exe = m.exe.clone();
        let reply_file = file(&m.temp.join("s/168715722052/scratchpad/reply.txt"));
        let spec = file(&m.cwd.join("task-hello.md"));
        let result = file(&m.temp.join("task-result.txt"));
        let send = format!(
            "{exe} send --to bo-box/claude-1 --kind question --subject \"notes.txt 的內容\" --body \"請問你那邊資料夾裡的 notes.txt 寫了什麼？麻煩把內容回覆給我，謝謝。\""
        );
        let reply = format!("smurg reply --id m_bf8abdbfbccc66af --body-file {reply_file}");
        let start = format!(
            "{exe} task start --to bo-box/claude-1 --spec-file {spec} --title \"Create hello.txt with 'hi from Ann'\""
        );
        let done =
            format!("smurg task done --id t_a30d70a23a22617f --outcome succeeded --body-file {result}");
        let real = [send.clone(), reply.clone(), start.clone(), done.clone()];
        for ok in real.iter().cloned().chain([
            "smurg send --to @bo --subject 'a $HOME `x` \"q\"' --body 'b; c && d | e > f'".to_string(),
            "smurg send --to bo-box/claude-1 --body hi --task t_a30d70a23a22617f --request-id cli-1 --json"
                .to_string(),
            "smurg reply --id m_bf8abdbfbccc66af --body-file task-hello.md".to_string(),
            "smurg reply --id m_bf8abdbfbccc66af --body-file ./task-hello.md --workspace w_1".to_string(),
            "smurg task start --to bo-box --spec 'do it' --worktree new:x --title t".to_string(),
            "smurg task done --id t_a30d70a23a22617f --outcome failed --body \"could not\"".to_string(),
            format!("smurg reply --id m_1 --body-file '{reply_file}'"),
        ]) {
            assert!(m.ok(&ok), "{ok}");
        }

        // The setting off: none of them.
        m.ctx.approve_messages = false;
        for c in &real {
            assert!(!m.ok(c), "{c}");
        }
        m.ctx.approve_messages = true;

        // No working folder in the input: no file is approved (text still is).
        assert!(!decide(&bash(&reply), &m.ctx));
        assert!(decide(&bash(&send), &m.ctx));

        // Shell syntax, outside or inside double quotes.
        for no in [
            format!("{reply} && id"),
            format!("{reply}; id"),
            format!("{reply} | cat"),
            format!("{reply} > out"),
            "smurg send --to a/b --body $(id)".to_string(),
            "smurg send --to a/b --body \"$(id)\"".to_string(),
            "smurg send --to a/b --body `id`".to_string(),
            "smurg send --to a/b --body \"`id`\"".to_string(),
            "smurg send --to a/b --body $HOME".to_string(),
            "smurg send --to a/b --body \"$HOME\"".to_string(),
            "smurg send --to a/b --body \"a\\\"b\"".to_string(),
            "smurg send --to a/b --body \"hi!\"".to_string(),
            "smurg send --to a/b --body \"unclosed".to_string(),
            "smurg send --to a/b --body 'unclosed".to_string(),
            "smurg send --to a/b --body \"a\"b".to_string(),
            "smurg send --to a/b --body 'a'\"b\"".to_string(),
            "smurg send --to a/b --body \"line\nnext\"".to_string(),
            "smurg send --to a/b --body \"tab\there\"".to_string(),
            "smurg send --to a/b --body ~".to_string(),
            "smurg send --to a/b --body *".to_string(),
            // zsh replaces `=name` with the path of the command `name`.
            "smurg send --to =smurg --body x".to_string(),
            "smurg send --to a/b --body =x".to_string(),
            "smurg send --to a/b --subject =python3 --body x".to_string(),
        ] {
            assert!(!m.ok(&no), "{no:?}");
        }

        // A file named `=python3` in the working folder, unquoted: zsh would pass `/usr/bin/python3`.
        // Quoted, or after `./`, the name is taken as written.
        file(&m.cwd.join("=python3"));
        assert!(!m.ok("smurg reply --id m_1 --body-file =python3"));
        assert!(!m.ok("smurg task done --id t_a30d70a23a22617f --outcome succeeded --body-file =python3"));
        assert!(m.ok("smurg reply --id m_1 --body-file '=python3'"));
        assert!(m.ok("smurg reply --id m_1 --body-file ./=python3"));
        // A quoted `=` word is text, but not a plain word.
        assert!(m.ok("smurg send --to a/b --body '=x'"));
        assert!(!m.ok("smurg send --to '=smurg' --body x"));

        // Files: outside the two places, through a link, a secret, standard input, missing, a folder,
        // smurg's state folder.
        let outside = file(&m.outside.join("notes.txt"));
        std::os::unix::fs::symlink(&outside, m.cwd.join("link.txt")).unwrap();
        file(&m.cwd.join(".env"));
        file(&m.cwd.join("deploy.pem"));
        file(&m.cwd.join(".ssh/config"));
        file(&m.cwd.join(".git/config"));
        std::os::unix::fs::symlink(m.cwd.join(".git/config"), m.cwd.join("git-config.txt")).unwrap();
        file(&m.temp.join("repo/.GIT/HEAD"));
        let state_file = file(&m.ctx.state.clone().unwrap().join("config.json"));
        for f in [
            outside.as_str(),
            "link.txt",
            ".env",
            &format!("{}/.env", m.cwd.display()),
            "deploy.pem",
            ".ssh/config",
            ".git/config",
            "./.git/config",
            &format!("{}/.git/config", m.cwd.display()),
            "git-config.txt",
            &format!("{}/repo/.GIT/HEAD", m.temp.display()),
            "-",
            "missing.txt",
            ".",
            &m.temp.display().to_string(),
            "../outside/notes.txt",
            &state_file,
            "''",
        ] {
            for c in [
                format!("smurg reply --id m_1 --body-file {f}"),
                format!("smurg send --to a/b --body-file {f}"),
                format!("smurg task start --to box --spec-file {f}"),
                format!("smurg task done --id t_a30d70a23a22617f --outcome succeeded --body-file {f}"),
            ] {
                assert!(!m.ok(&c), "{c:?}");
            }
        }

        // Options: unknown, twice, the `=` form, a plain value that is not plain, a value that looks
        // like an option, a missing value, a word that is not an option.
        for no in [
            "smurg send --to a/b --body x --cc c/d",
            "smurg send --to a/b --to c/d --body x",
            "smurg send --to a/b --body x --body y",
            "smurg send --to=a/b --body x",
            "smurg send --to 'a b' --body x",
            "smurg send --to \"a;b\" --body x",
            "smurg send --to a/b --kind 'question now' --body x",
            "smurg send --to a/b --body --json",
            "smurg send --to a/b --subject -x --body y",
            "smurg send --to a/b --body",
            "smurg send --to a/b --body x extra",
            "smurg send --to a/b --spec-file task-hello.md",
            "smurg reply --id m_1 --title t --body x",
            "smurg reply --id m_1 --body x --json --json",
            "smurg task start --to box --spec x --outcome succeeded",
            "smurg task done --id t_1 --outcome 'succeeded now' --body x",
            "smurg task done --id t_1 --outcome succeeded --body x --to a/b",
            "smurg --json send --to a/b --body x",
            "smurg Send --to a/b --body x",
            "smurg 'send ' --to a/b --body x",
            "FOO=1 smurg send --to a/b --body x",
        ] {
            assert!(!m.ok(no), "{no:?}");
        }

        // Another program called smurg.
        let other = m.outside.join("bin");
        std::fs::create_dir_all(&other).unwrap();
        exe_at(&other);
        let c = Ctx {
            path: format!("{}:{}", other.display(), m.ctx.path),
            temp_dirs: m.ctx.temp_dirs.clone(),
            approve_messages: true,
            ..bare(&m.ctx.exe)
        };
        assert!(!decide(&m.input("smurg send --to a/b --body x"), &c));
        assert!(!decide(
            &m.input(&format!("{}/smurg send --to a/b --body x", other.display())),
            &c
        ));

        // The commands that are never approved, with the setting on and off.
        for on in [true, false] {
            m.ctx.approve_messages = on;
            for no in [
                "smurg grant ann --mail allow",
                "smurg grant --default --mail allow",
                "smurg inbox answer i_0123456789abcdef allow",
                "smurg invite",
                "smurg code",
                "smurg code --new",
                "smurg invite --uses 1",
                "smurg join smurg://x /w",
                "smurg setup",
                "smurg setup --wait 90",
                "smurg settings --approve-messages on",
                "smurg settings --own-computers allow",
                "smurg settings",
                "smurg computers",
                "smurg computers allow laptop",
                "smurg computers block laptop",
                "smurg stop",
                "smurg uninstall",
                "smurg uninstall --yes",
                "smurg update",
                "smurg update --check",
                "smurg login",
                "smurg logout",
                "smurg session leave",
                "smurg session start",
                "smurg task cancel --id t_a30d70a23a22617f",
                "smurg member remove ann",
                "smurg plugin install",
                "smurg files read x",
                "smurg workspace create /w",
                "smurg workspace remove team",
                "smurg workspace remove team --yes",
                "smurg session close a-box/a1",
                "smurg daemon",
            ] {
                assert!(!m.ok(no), "{no:?} ({on})");
            }
        }
    }

    /// A working folder that is the home folder, or holds it, approves no file: smurg's secret list is
    /// made for project folders and does not know every tool's credential file there. A project folder
    /// in the home folder and the temporary folders still do.
    #[test]
    fn the_home_folder_is_not_a_working_folder_for_files() {
        let mut m = Msg::new();
        let home = m.outside.join("home");
        let project = home.join("project");
        m.ctx.home = Some(home.clone());
        let creds = file(&home.join(".config/gcloud/application_default_credentials.json"));
        file(&home.join(".cargo/credentials.toml"));
        file(&home.join(".bash_history"));
        file(&home.join("notes.txt"));
        let in_project = file(&project.join("notes.txt"));
        let in_temp = file(&m.temp.join("reply.txt"));
        let at_with = |ctx: &Ctx, cwd: &Path, f: &str| {
            let mut v = bash(&format!("smurg reply --id m_1 --body-file {f}"));
            v["cwd"] = cwd.display().to_string().into();
            decide(&v, ctx)
        };
        let at = |cwd: &Path, f: &str| at_with(&m.ctx, cwd, f);
        for f in [
            ".config/gcloud/application_default_credentials.json",
            ".cargo/credentials.toml",
            ".bash_history",
            "notes.txt",
            creds.as_str(),
            in_project.as_str(),
            "project/notes.txt",
        ] {
            assert!(!at(&home, f), "{f}");
            // A folder above the home folder: the same.
            assert!(!at(&m.outside, &format!("home/{f}")), "{f}");
        }
        assert!(at(&project, "notes.txt"));
        assert!(at(&project, &in_project));
        assert!(at(&home, &in_temp));
        // Text is still approved in the home folder.
        let mut v = bash("smurg send --to a/b --body hi");
        v["cwd"] = home.display().to_string().into();
        assert!(decide(&v, &m.ctx));
        // Through a link to the home folder: the same rule.
        let link = m.temp.join("home-link");
        std::os::unix::fs::symlink(&home, &link).unwrap();
        assert!(!at(&link, "notes.txt"));
        m.ctx.home = None;
        assert!(at_with(&m.ctx, &home, "notes.txt"));
    }

    /// A person's address may hold a space and is written in quotes; an agent's address is a plain
    /// word.
    #[test]
    fn a_persons_address_may_be_quoted() {
        let m = Msg::new();
        for ok in [
            "smurg send --to \"@Ann Lee\" --body hi",
            "smurg send --to '@Ann Lee' --body hi",
            "smurg send --to @ann --body hi",
            "smurg send --to '@ann' --body hi",
        ] {
            assert!(m.ok(ok), "{ok}");
        }
        for no in [
            "smurg send --to \"bo-box/claude 1\" --body hi",
            "smurg send --to 'bo-box/claude 1' --body hi",
            "smurg send --to \"@Ann $HOME\" --body hi",
            "smurg send --to \"@Ann\tLee\" --body hi",
            "smurg send --to \" @Ann\" --body hi",
            "smurg send --to \"@Ann\"Lee --body hi",
            "smurg send --to @Ann Lee --body hi",
        ] {
            assert!(!m.ok(no), "{no:?}");
        }
    }

    #[test]
    fn claude_codes_temporary_folder_is_a_temporary_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let ctmp = tmp.path().join("ctmp");
        std::fs::create_dir_all(&ctmp).unwrap();
        let real = smurg_daemon::os::canonicalize(&ctmp).unwrap();
        let with = temp_dirs(Some(ctmp.clone().into_os_string()));
        assert!(with.contains(&real), "{with:?}");
        assert!(with.contains(&smurg_daemon::os::canonicalize("/tmp").unwrap()));
        let without = temp_dirs(None);
        assert!(!without.contains(&real), "{without:?}");
        assert_eq!(temp_dirs(Some("".into())), without);
        // A folder that does not exist is left out.
        assert_eq!(
            temp_dirs(Some(tmp.path().join("missing").into_os_string())),
            without
        );
        // `/tmp` named again: listed once.
        assert_eq!(temp_dirs(Some("/tmp".into())), without);

        // The guide's case: a reply written to `$CLAUDE_CODE_TMPDIR` is approved.
        let mut m = Msg::new();
        let reply = file(&real.join("reply.txt"));
        let c = format!("smurg reply --id m_bf8abdbfbccc66af --body-file {reply}");
        assert!(!m.ok(&c), "not a temporary folder yet");
        m.ctx.temp_dirs = temp_dirs(Some(ctmp.into_os_string()));
        assert!(m.ok(&c));
    }

    #[test]
    fn the_setting_is_read_from_config_and_fails_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path();
        let config = smurg_daemon::StatePaths::new(state.to_path_buf()).config();
        assert!(approve_messages(state), "missing file");
        for (text, on) in [
            ("{}", true),
            (r#"{"machine_name":"box"}"#, true),
            (r#"{"approve_messages":true}"#, true),
            (r#"{"approve_messages":false}"#, false),
            (r#"{"approve_messages":"yes"}"#, false),
            (r#"{"approve_messages":null}"#, true),
            (r#"{"approve_messages":1}"#, false),
            ("not json", false),
            ("[]", false),
            ("", false),
        ] {
            std::fs::write(&config, text).unwrap();
            assert_eq!(approve_messages(state), on, "{text:?}");
        }
        // A file that cannot be read.
        std::fs::remove_file(&config).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        assert!(!approve_messages(state));
    }
}
