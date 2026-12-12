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

use crate::sessions::{Draft, Session, Woken};
use crate::{Daemon, lock};
use smurg_proto::ids::MailId;
use smurg_proto::local::{HookEvent, wake_note};
use smurg_proto::types::{SessionKind, SessionStatus};
use std::sync::Arc;
use std::time::Instant;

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
    let quiet = d.cfg.timings.typing_quiet;
    let grace = d.cfg.timings.stop_grace;
    let handed = {
        let st = d.state();
        let Some(ws) = st.workspaces.get(&s.workspace) else {
            return;
        };
        let unread: Vec<MailId> = ws.unread(&s.id).iter().map(|m| m.mail.id).collect();
        let mut m = lock(&s.meta);
        let prompts = m.waiting_prompts();
        let mail_due = !unread.is_empty() && due(&m.woken_for, &unread, grace);
        if blocked(&m, quiet) || (!mail_due && prompts.is_empty()) {
            return;
        }
        let Some(w) = m.waker.take() else {
            return;
        };
        let n = u32::try_from(unread.len()).unwrap_or(u32::MAX);
        let answer = if w.prompts {
            smurg_proto::local::SessionWaitResult {
                unread: if mail_due { n } else { 0 },
                prompts: prompts.clone(),
            }
        } else {
            smurg_proto::local::SessionWaitResult {
                unread: n.max(1),
                prompts: Vec::new(),
            }
        };
        let handed = w.prompts && !prompts.is_empty();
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
            m.prompts_handed_over();
        }
        handed
    };
    if handed {
        // Its turn starts with the prompt.
        d.set_status(s, SessionStatus::Working);
    }
}

fn note_if_due(d: &Arc<Daemon>, s: &Arc<Session>) {
    if s.pty.is_detached() {
        tell_registered(d, s);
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
            if blocked_but_for_a_draft(&m, quiet) || !s.pty.prompt_is_empty() {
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
    use std::time::Duration;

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
}
