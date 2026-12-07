//! The plugin's approval of read-only smurg commands (section 7, E1): the `PreToolUse` hook answers
//! `permissionDecision: allow` for a `Bash` call whose whole command is one plain `smurg` command that
//! only reads, and only when that `smurg` is this smurg. It is decided here from the command text, with
//! no daemon call. Every other call gets no decision, so Claude Code's own rules and prompt apply:
//! `setup`, and the commands that send text off the machine (`send`, `reply`, `task start`, `task
//! done`), keep the person's click.

use std::path::{Path, PathBuf};

/// The longest command that is approved, in bytes.
const MAX_COMMAND: usize = 512;

/// Characters that never appear in an approved command: shell syntax that could run or redirect
/// something else.
const SHELL_CHARS: &str = ";&|<>()$`\\!{}*?[]~#\"";

/// What the decision needs to know about where the hook runs.
pub struct Ctx {
    /// This `smurg` executable.
    pub exe: PathBuf,
    /// The plugin's folder (`CLAUDE_PLUGIN_ROOT`), whose `bin/smurg` names this smurg.
    pub plugin_root: Option<PathBuf>,
    /// The hook's `PATH`.
    pub path: String,
}

impl Ctx {
    /// The context of this process: its executable, `CLAUDE_PLUGIN_ROOT` and `PATH`.
    pub fn from_env() -> Option<Ctx> {
        Some(Ctx {
            exe: std::env::current_exe().ok()?,
            plugin_root: std::env::var_os("CLAUDE_PLUGIN_ROOT")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            path: std::env::var("PATH").unwrap_or_default(),
        })
    }

    /// The canonical forms of the two programs that are this smurg: the executable and the plugin's
    /// `bin/smurg`.
    fn ours(&self) -> Vec<PathBuf> {
        let mut v = Vec::new();
        if let Ok(p) = std::fs::canonicalize(&self.exe) {
            v.push(p);
        }
        if let Some(p) = self.plugin_bin().and_then(|b| std::fs::canonicalize(b).ok()) {
            v.push(p);
        }
        v
    }

    fn plugin_bin(&self) -> Option<PathBuf> {
        Some(self.plugin_root.as_ref()?.join("bin").join("smurg"))
    }

    /// True when the program word names this smurg.
    fn is_ours(&self, program: &str) -> bool {
        let ours = self.ours();
        if program.starts_with('/') {
            return std::fs::canonicalize(program).is_ok_and(|p| ours.contains(&p));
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
            Some(found) => std::fs::canonicalize(found).is_ok_and(|p| ours.contains(&p)),
            None => self.plugin_bin().is_some_and(|b| b.is_file()),
        }
    }
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// True when the hook input `v` is a `Bash` call of one read-only command of this smurg.
pub fn decide(v: &serde_json::Value, ctx: &Ctx) -> bool {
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
    if command.len() > MAX_COMMAND || command.chars().any(|c| c.is_control() || SHELL_CHARS.contains(c)) {
        return false;
    }
    let Some(words) = split_words(command) else {
        return false;
    };
    let Some((program, rest)) = words.split_first() else {
        return false;
    };
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    read_only(&rest) && ctx.is_ours(program)
}

/// The words of a command: separated by spaces, each either `[A-Za-z0-9._/:@=,+-]+` or one
/// single-quoted string without `'` inside (given without its quotes). `None` for anything else.
fn split_words(command: &str) -> Option<Vec<String>> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._/:@=,+-".contains(c);
    let mut words = Vec::new();
    let mut chars = command.chars().peekable();
    loop {
        while chars.peek() == Some(&' ') {
            chars.next();
        }
        let Some(&c) = chars.peek() else {
            return Some(words);
        };
        let mut word = String::new();
        if c == '\'' {
            chars.next();
            loop {
                match chars.next()? {
                    '\'' => break,
                    c => word.push(c),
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
                if !plain(c) {
                    return None;
                }
                word.push(c);
                chars.next();
            }
        }
        words.push(word);
    }
}

/// True when the words after the program are one of the read-only commands: `check [--wait]
/// [--timeout N] [--peek] [--json]`, `agents [--json]`, `task list [--json]`, `task show t_<16 hex>
/// [--json]`, `session me [--json]`, `skills list`, `skills get smurg [--reference
/// references/<[a-z-]+>.md]`, `status [--json]`, `version`. Flags come after the command words, in
/// any order, each at most once.
fn read_only(words: &[&str]) -> bool {
    match words {
        ["check", flags @ ..] => flags_ok(flags, &["--wait", "--peek", "--json"], &[("--timeout", digits)]),
        ["agents", flags @ ..]
        | ["task", "list", flags @ ..]
        | ["session", "me", flags @ ..]
        | ["status", flags @ ..] => flags_ok(flags, &["--json"], &[]),
        ["task", "show", id, flags @ ..] => task_id(id) && flags_ok(flags, &["--json"], &[]),
        ["skills", "list"] | ["version"] => true,
        ["skills", "get", "smurg", flags @ ..] => flags_ok(flags, &[], &[("--reference", reference)]),
        _ => false,
    }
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn bash(command: &str) -> serde_json::Value {
        serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_input": {"command": command}})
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
            exe: exe.clone(),
            plugin_root: None,
            path: format!("/nonexistent:{}:/usr/bin", bin.display()),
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
            let c = Ctx {
                exe: exe.clone(),
                plugin_root: None,
                path,
            };
            assert!(!decide(&bash("smurg check"), &c), "{}", c.path);
            assert!(decide(&bash(&format!("{exe_s} check")), &c), "{}", c.path);
        }
        // The first `smurg` on PATH is another file.
        let other = tmp.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        exe_at(&other);
        let c = Ctx {
            exe: exe.clone(),
            plugin_root: None,
            path: format!("{}:{}", other.display(), bin.display()),
        };
        assert!(!decide(&bash("smurg check"), &c));
        // No `smurg` on PATH: approved only when the plugin's `bin/smurg` exists, and its full path
        // names this smurg when it leads to it.
        let plugin = tmp.path().join("plugin");
        std::fs::create_dir_all(plugin.join("bin")).unwrap();
        let mut c = Ctx {
            exe: exe.clone(),
            plugin_root: Some(plugin.clone()),
            path: "/usr/bin:/bin".into(),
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
}
