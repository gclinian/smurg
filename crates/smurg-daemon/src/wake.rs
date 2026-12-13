//! The wake engine (section 8 c) and the status fallbacks (section 7), checked when mail arrives or a
//! status changes, and every `recheck` (2 s):
//!
//! - an `idle` agent with unread mail it was not yet woken for, whose terminal nobody typed into for
//!   `typing_quiet` (3 s), that has no unsubmitted draft (`draft`: a person typed something; ended by
//!   `UserPromptSubmit`, Ctrl-C, Ctrl-U, a session start right after an Enter, the turn going on after
//!   keys typed into a dialog, or, checked here, a screen that shows Claude Code's empty input box),
//!   whose last hook was not a `PermissionRequest`, and that is not blocked in `check --wait`, gets the
//!   fixed note pasted and Enter; no part of a message is ever typed. Mail a `Stop` answer announced counts as woken for
//!   `stop_grace` (20 s) only: that answer may never have reached Claude Code. Before the Enter the
//!   engine checks again that nobody typed since the paste and that no permission dialog came up;
//!   otherwise it leaves the Enter out;
//! - `working` falls back to `idle` after `silence_idle` (30 s) of terminal silence when the last hook
//!   was not a tool start, and after `stuck_idle` (120 s) when it was; `waiting` falls back to `idle`
//!   after `stuck_idle` too (Esc and a dismissed dialog run no hook);
//! - a session `starting` for longer than `starting_inbox` (10 s) becomes an inbox item.
//!
//! A registered session (a Claude Code its person started, `session.register`) has no terminal: its
//! note is the answer to its `session.wait` ([`tell_registered`]), the time since its last hook or
//! `smurg` command stands in for the terminal's silence, and it ends when its process is gone.
//!
//! The other agents (section 7b): a Codex, registered or started by smurg, gets the note (and a
//! registered one its owner's prompts) through `codex queue --thread <id> --message <note>` under the
//! same rules ([`queue_note`]); when that fails, a started one gets the note typed and a registered one
//! at its next `Stop`, and the queue is tried again a minute later at the earliest. An Antigravity smurg
//! started gets the note typed; a registered one is never woken while it is idle (its `Stop` answer
//! and `smurg check` tell it).

use crate::sessions::{Draft, Session, Woken};
use crate::{Daemon, lock};
use smurg_proto::ids::MailId;
use smurg_proto::local::{HookEvent, wake_note};
use smurg_proto::types::{AgentKind, SessionKind, SessionStatus};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest a `codex queue` may run.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long after a failed `codex queue` the next one is tried.
const QUEUE_RETRY: Duration = Duration::from_secs(60);

pub(crate) async fn run(d: Arc<Daemon>) {
    let mut stop = d.shutdown_rx();
    loop {
        tokio::select! {
            _ = d.wake.notified() => {}
            _ = tokio::time::sleep(d.cfg.timings.recheck) => {}
            _ = stop.changed() => return,
        }
        tick(&d);
    }
}

fn tick(d: &Arc<Daemon>) {
    let t = d.cfg.timings.clone();
    for s in d.all_sessions() {
        if s.kind != SessionKind::Claude || s.pty.has_exited() {
            continue;
        }
        // A registered session ends when its Claude Code process is gone.
        let registered = s.pty.is_detached();
        if registered && !s.pty.detached_process_lives() {
            s.pty.end_detached();
            continue;
        }
        let (status, last_hook, started, has_item, last_active) = {
            let m = lock(&s.meta);
            (
                m.info.status,
                m.last_hook,
                m.started,
                m.status_item.is_some(),
                m.last_active,
            )
        };
        // It has no terminal to be silent: the time since its last hook or `smurg` command stands in.
        let silent = if registered {
            last_active.elapsed()
        } else {
            s.pty.last_output().elapsed()
        };
        match status {
            SessionStatus::Starting if !has_item && started.elapsed() >= t.starting_inbox => {
                d.note_slow_start(&s);
            }
            SessionStatus::Working
                if (last_hook != Some(HookEvent::PreToolUse) && silent >= t.silence_idle)
                    || silent >= t.stuck_idle =>
            {
                d.set_status(&s, SessionStatus::Idle);
                note_if_due(d, &s);
            }
            SessionStatus::Waiting if silent >= t.stuck_idle => {
                d.set_status(&s, SessionStatus::Idle);
            }
            SessionStatus::Idle => note_if_due(d, &s),
            _ => {}
        }
    }
}

/// True when the note must not be typed now (a person is at the terminal, or a dialog is open).
fn blocked(m: &crate::sessions::Meta, quiet: std::time::Duration) -> bool {
    m.draft.is_set() || blocked_but_for_a_draft(m, quiet)
}

/// [`blocked`] without the draft.
fn blocked_but_for_a_draft(m: &crate::sessions::Meta, quiet: std::time::Duration) -> bool {
    let typed_recently = m.last_input.is_some_and(|t: Instant| t.elapsed() < quiet);
    m.info.status != SessionStatus::Idle
        || m.last_hook == Some(HookEvent::PermissionRequest)
        || m.waiters > 0
        || m.noting
        || typed_recently
}

/// True when some unread mail was not announced yet: never by the idle note, and not by a `Stop`
/// answer within `grace`.
fn due(
    woken: &std::collections::BTreeMap<MailId, Woken>,
    unread: &[MailId],
    grace: std::time::Duration,
) -> bool {
    unread.iter().any(|id| match woken.get(id) {
        Some(Woken::Note) => false,
        Some(Woken::Stop(at)) => at.elapsed() >= grace,
        None => true,
    })
}

/// The wake of a registered session (a Claude Code its person started): there is no terminal to type
/// the note into, so the `session.wait` its `asyncRewake` hook holds open is answered with the number
/// of unread messages and with the prompts its owner wrote for it (`session.prompt`), and the hook
/// wakes Claude Code with the fixed note and the prompts. Without such a call (the plugin's hooks are
/// not installed, or the hook ran out of time) the mail waits for the session's next `Stop` or `smurg
/// check`, and a prompt for its next `Stop`.
///
/// A `session.wait` from before the prompts (the hook of a smurg that was updated while its Claude
/// Code ran) cannot print one: it is told that there is a message, its Claude Code runs `smurg check`,
/// and the prompt is in the answer to the `Stop` that ends that turn.
fn tell_registered(d: &Arc<Daemon>, s: &Arc<Session>) {
    match s.agent {
        AgentKind::Claude => {}
        AgentKind::Codex => {
            if queue_ready(&lock(&s.meta)) {
                queue_note(d, s);
            }
            return;
        }
        // No hook waits and no command reaches it from outside: its `Stop` answer tells it.
        AgentKind::Antigravity => return,
    }
    let quiet = d.cfg.timings.typing_quiet;
    let grace = d.cfg.timings.stop_grace;
    let handed = {
        let st = d.state();
        let Some(ws) = st.workspaces.get(&s.workspace) else {
            return;
        };
        let unread: Vec<MailId> = ws.unread(&s.id).iter().map(|m| m.mail.id).collect();
        let mut m = lock(&s.meta);
        let all = m.waiting_prompts(|u| d.may_prompt(ws, u));
        // A hook from before 0.9.3 prints every prompt under the sentence of the owner's: it is handed
        // only the owner's; another member's waits for the `Stop` answer, which the daemon writes.
        let note_hook = m.waker.as_ref().is_some_and(|w| w.note);
        let prompts: Vec<smurg_proto::local::AppPrompt> = if note_hook {
            all
        } else {
            all.into_iter().filter(|p| p.from.is_none()).collect()
        };
        let mail_due = !unread.is_empty() && due(&m.woken_for, &unread, grace);
        if blocked(&m, quiet) || (!mail_due && prompts.is_empty()) {
            return;
        }
        let Some(w) = m.waker.take() else {
            return;
        };
        let n = u32::try_from(unread.len()).unwrap_or(u32::MAX);
        let unread_told = if mail_due { n } else { 0 };
        let answer = if w.note {
            smurg_proto::local::SessionWaitResult {
                unread: unread_told,
                prompts: Vec::new(),
                note: (!prompts.is_empty()).then(|| crate::sessions::note_of(&prompts, unread_told as usize)),
            }
        } else if w.prompts {
            smurg_proto::local::SessionWaitResult {
                unread: unread_told,
                prompts: prompts.iter().map(|p| p.text.clone()).collect(),
                note: None,
            }
        } else {
            smurg_proto::local::SessionWaitResult {
                unread: n.max(1),
                prompts: Vec::new(),
                note: None,
            }
        };
        let handed = (w.prompts || w.note) && !prompts.is_empty();
        // A caller that went away was told nothing: the mail and the prompts stay due for the next one.
        if w.tx.send(answer).is_err() {
            return;
        }
        if mail_due || !w.prompts {
            for id in &unread {
                m.woken_for.insert(*id, Woken::Note);
            }
        }
        if handed {
            m.hand_over(&crate::sessions::ids_of(&prompts));
        }
        handed
    };
    if handed {
        // Its turn starts with the prompt.
        d.set_status(s, SessionStatus::Working);
    }
}

/// True when a Codex can be handed a note by `codex queue` now: its thread id is known and the last
/// `codex queue` did not fail within [`QUEUE_RETRY`].
fn queue_ready(m: &crate::sessions::Meta) -> bool {
    m.agent == AgentKind::Codex
        && m.agent_session.is_some()
        && m.queue_failed.is_none_or(|t| t.elapsed() >= QUEUE_RETRY)
}

/// The wake of a Codex (section 7b): under the rules of the typed note (idle, quiet, no dialog, no
/// draft, not twice for the same mail, the grace of a `Stop` answer), `codex queue --thread <id>
/// --message <note>` puts the note into the open Codex as its next prompt; for a registered one the
/// note also hands over its owner's prompts ([`prompt_note`]). When the command fails (it cannot be
/// started, exits with an error or runs out of [`QUEUE_TIMEOUT`]), the mail and the prompts count as
/// not told, and [`Meta::queue_failed`](crate::sessions::Meta::queue_failed) holds the next try back.
fn queue_note(d: &Arc<Daemon>, s: &Arc<Session>) {
    let quiet = d.cfg.timings.typing_quiet;
    let grace = d.cfg.timings.stop_grace;
    let registered = s.pty.is_detached();
    let (thread, note, before, handed) = {
        let st = d.state();
        let Some(ws) = st.workspaces.get(&s.workspace) else {
            return;
        };
        let unread: Vec<MailId> = ws.unread(&s.id).iter().map(|m| m.mail.id).collect();
        let mut m = lock(&s.meta);
        let Some(thread) = m.agent_session.clone() else {
            return;
        };
        let prompts = if registered {
            m.waiting_prompts(|u| d.may_prompt(ws, u))
        } else {
            Vec::new()
        };
        let mail_due = !unread.is_empty() && due(&m.woken_for, &unread, grace);
        // A draft in its input box does not matter here: the note is not typed into it.
        if blocked_but_for_a_draft(&m, quiet) || (!mail_due && prompts.is_empty()) {
            return;
        }
        let n = unread.len();
        let note = if prompts.is_empty() {
            wake_note(n)
        } else {
            crate::sessions::note_of(&prompts, if mail_due { n } else { 0 })
        };
        // What was marked before, to undo it when the command fails.
        let mut before: Vec<(MailId, Option<Woken>)> = Vec::new();
        if mail_due {
            for id in &unread {
                before.push((*id, m.woken_for.insert(*id, Woken::Note)));
            }
        }
        let handed: Vec<u64> = crate::sessions::ids_of(&prompts);
        if registered && !handed.is_empty() {
            m.hand_over(&handed);
        }
        m.noting = true;
        (thread, note, before, if registered { handed } else { Vec::new() })
    };
    let d = d.clone();
    let s = s.clone();
    tokio::spawn(async move {
        let ok = codex_queue(&d, &thread, &note).await;
        {
            let mut m = lock(&s.meta);
            m.noting = false;
            if ok {
                m.queue_failed = None;
            } else {
                m.queue_failed = Some(Instant::now());
                for (id, was) in &before {
                    match was {
                        Some(w) => {
                            m.woken_for.insert(*id, *w);
                        }
                        None => {
                            m.woken_for.remove(id);
                        }
                    }
                }
                for p in m.prompts.iter_mut().filter(|p| handed.contains(&p.id)) {
                    p.delivered_ms = None;
                }
            }
        }
        if ok && !handed.is_empty() {
            // Its turn starts with the prompt.
            d.set_status(&s, SessionStatus::Working);
        }
        if !ok {
            eprintln!("smurg daemon: `codex queue` did not hand {} its note", s.name());
            // A session smurg started gets the note typed now.
            d.poke_wake();
        }
    });
}

/// Runs `codex queue --thread <thread> --message <note>`: no shell, stdin closed, the environment of
/// [`Daemon::agent_command_env`], in a process group of its own that is killed after
/// [`QUEUE_TIMEOUT`]. True when it exits with 0 in time.
async fn codex_queue(d: &Daemon, thread: &str, note: &str) -> bool {
    // A thread id is letters, digits and `-`, and no option.
    if thread.is_empty()
        || thread.starts_with('-')
        || !thread.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return false;
    }
    let mut c = tokio::process::Command::new(&d.cfg.codex_bin);
    c.arg("queue")
        .arg("--thread")
        .arg(thread)
        .arg("--message")
        .arg(note)
        .env_clear()
        .envs(d.agent_command_env())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    crate::os::own_group_async(&mut c);
    let Ok(mut child) = c.spawn() else {
        return false;
    };
    match tokio::time::timeout(QUEUE_TIMEOUT, child.wait()).await {
        Ok(Ok(status)) => status.success(),
        _ => {
            if let Some(pid) = child.id() {
                crate::os::signal_group(pid, crate::os::Signal::Kill);
            }
            let _ = child.kill().await;
            false
        }
    }
}

/// How long `codex --help` may take ([`codex_start_options`]).
const HELP_TIMEOUT: Duration = Duration::from_secs(5);

/// The options smurg starts a Codex with, each only when this machine's Codex knows it (its
/// `--help` names it; an option it does not know would end it at once):
///
/// - `--no-daemon`: without it a Codex joins Codex's shared background server when one runs, and
///   that server, not the Codex in smurg's terminal, runs the conversation's hooks and commands. They
///   would lack the session's variables (`SMURG_SESSION`, the socket), so the agent could not act as
///   its session.
/// - `-c check_for_update_on_startup=false`: no "Update available" menu, which would wait for a key
///   before the first prompt is read, in a terminal nobody may be watching.
pub(crate) async fn codex_start_options(d: &Daemon) -> Vec<String> {
    let mut c = tokio::process::Command::new(&d.cfg.codex_bin);
    c.arg("--help")
        .env_clear()
        .envs(d.agent_command_env())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    crate::os::own_group_async(&mut c);
    let help = match tokio::time::timeout(HELP_TIMEOUT, c.output()).await {
        Ok(Ok(o)) => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => String::new(),
    };
    codex_options_of(&help)
}

/// [`codex_start_options`] from the text of `codex --help`.
fn codex_options_of(help: &str) -> Vec<String> {
    let names = |option: &str| {
        help.lines().any(|l| {
            l.trim_start()
                .split(|c: char| c.is_whitespace() || c == ',')
                .take_while(|w| w.is_empty() || w.starts_with('-'))
                .any(|w| w == option)
        })
    };
    let mut out = Vec::new();
    if names("--no-daemon") {
        out.push("--no-daemon".to_string());
    }
    if names("--config") {
        out.push("-c".to_string());
        out.push("check_for_update_on_startup=false".to_string());
    }
    out
}

fn note_if_due(d: &Arc<Daemon>, s: &Arc<Session>) {
    if s.pty.is_detached() {
        tell_registered(d, s);
        return;
    }
    // A Codex smurg started is woken through `codex queue`; it gets the note typed only while that
    // fails (section 7b).
    if queue_ready(&lock(&s.meta)) {
        queue_note(d, s);
        return;
    }
    let quiet = d.cfg.timings.typing_quiet;
    let grace = d.cfg.timings.stop_grace;
    let n = {
        let st = d.state();
        let Some(ws) = st.workspaces.get(&s.workspace) else {
            return;
        };
        let unread: Vec<MailId> = ws.unread(&s.id).iter().map(|m| m.mail.id).collect();
        if unread.is_empty() {
            return;
        }
        let mut m = lock(&s.meta);
        // A draft that nothing ended (a menu was used and closed, a dialog was answered by a key) ends
        // when the screen proves that the input box is there and empty. The screen never does more:
        // a look it does not know leaves the draft, and the note waits for the next turn's `Stop`.
        if m.draft.is_set() {
            if blocked_but_for_a_draft(&m, quiet) || !s.pty.prompt_is_empty(s.agent) {
                return;
            }
            m.draft = Draft::None;
        }
        if blocked(&m, quiet) || !due(&m.woken_for, &unread, grace) {
            return;
        }
        for id in &unread {
            m.woken_for.insert(*id, Woken::Note);
        }
        m.noting = true;
        unread.len()
    };
    let s = s.clone();
    let delay = d.cfg.timings.paste_enter_delay;
    tokio::spawn(async move {
        let note = wake_note(n);
        let bytes = if s.pty.bracketed_paste() {
            format!("\x1b[200~{note}\x1b[201~").into_bytes()
        } else {
            note.into_bytes()
        };
        let pasted = Instant::now();
        s.pty.write(bytes);
        tokio::time::sleep(delay).await;
        let ok = {
            let m = lock(&s.meta);
            let typed_since = m.last_input.is_some_and(|t| t >= pasted);
            !typed_since
                && m.last_hook != Some(HookEvent::PermissionRequest)
                && m.info.status != SessionStatus::Waiting
        };
        if ok {
            s.pty.write(b"\r".to_vec());
        }
        lock(&s.meta).noting = false;
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn a_stop_answer_does_not_suppress_the_note_for_good() {
        let id = MailId::derive("a", "b");
        let mut w = BTreeMap::new();
        assert!(due(&w, &[id], Duration::from_secs(20)));
        w.insert(id, Woken::Stop(Instant::now()));
        assert!(!due(&w, &[id], Duration::from_secs(20)), "told at Stop just now");
        w.insert(id, Woken::Stop(Instant::now() - Duration::from_secs(21)));
        assert!(
            due(&w, &[id], Duration::from_secs(20)),
            "still unread 20 s after the Stop answer"
        );
        w.insert(id, Woken::Note);
        assert!(!due(&w, &[id], Duration::from_secs(20)));
        assert!(!due(&w, &[], Duration::from_secs(20)));
    }

    #[test]
    fn never_typed_into_a_permission_dialog() {
        use smurg_proto::ids::{MachineId, SessionId};
        use smurg_proto::types::SessionInfo;
        let mut m = crate::sessions::Meta {
            info: SessionInfo {
                id: SessionId::from_random_bytes([1; 8]),
                name: "a".into(),
                machine: MachineId::from_bytes([2; 16]),
                kind: SessionKind::Claude,
                status: SessionStatus::Idle,
                title: None,
                folder: "f".into(),
                branch: None,
                created_at: 0,
                cols: 80,
                rows: 24,
                external: false,
                agent: None,
            },
            last_hook: Some(HookEvent::Stop),
            started: Instant::now(),
            last_input: None,
            woken_for: BTreeMap::new(),
            waiters: 0,
            noting: false,
            status_item: None,
            draft: Draft::None,
            enter_last: false,
            last_active: Instant::now(),
            waker: None,
            waited: false,
            transcript: None,
            prompts: Vec::new(),
            last_prompt: 0,
            agent: AgentKind::Claude,
            agent_session: None,
            queue_failed: None,
        };
        let q = Duration::from_secs(3);
        assert!(!blocked(&m, q));
        m.last_hook = Some(HookEvent::PermissionRequest);
        assert!(blocked(&m, q), "the last hook was a permission request");
        m.last_hook = Some(HookEvent::Stop);
        m.info.status = SessionStatus::Waiting;
        assert!(blocked(&m, q));
        m.info.status = SessionStatus::Idle;
        m.last_input = Some(Instant::now());
        assert!(blocked(&m, q), "a person typed");
    }

    #[test]
    fn the_options_a_codex_is_started_with_are_those_its_help_names() {
        let help = "Usage: codex [OPTIONS] [PROMPT]\n\nOptions:\n  -c, --config <key=value>\n          Override a value\n\
                    \n      --no-daemon\n          Run without the shared background server\n  -h, --help\n";
        assert_eq!(
            codex_options_of(help),
            ["--no-daemon", "-c", "check_for_update_on_startup=false"]
        );
        // An older Codex: neither is passed. A word in a description names no option.
        assert_eq!(codex_options_of(""), Vec::<String>::new());
        assert_eq!(
            codex_options_of("Options:\n  -m, --model <MODEL>\n          See --config and --no-daemon\n"),
            Vec::<String>::new()
        );
        assert_eq!(codex_options_of("      --no-daemon\n"), ["--no-daemon"]);
    }
}
