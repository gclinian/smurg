//! The wake engine (section 8 c) and the status fallbacks (section 7), checked when mail arrives or a
//! status changes, and every `recheck` (2 s):
//!
//! - an `idle` agent with unread mail it was not yet woken for, whose terminal nobody typed into for
//!   `typing_quiet` (3 s), that has no unsubmitted draft (`draft`: a person typed text, cleared by
//!   `UserPromptSubmit`, Ctrl-C, Ctrl-U or the session becoming `working`), and that is not blocked in
//!   `check --wait`, gets the fixed note pasted and Enter; no part of a message is ever typed;
//! - `working` falls back to `idle` after `silence_idle` (30 s) of terminal silence when the last hook
//!   was not a tool start;
//! - a session `starting` for longer than `starting_inbox` (10 s) becomes an inbox item.

use crate::sessions::Session;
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
        let (status, last_hook, started, has_item) = {
            let m = lock(&s.meta);
            (m.info.status, m.last_hook, m.started, m.status_item.is_some())
        };
        match status {
            SessionStatus::Starting if !has_item && started.elapsed() >= t.starting_inbox => {
                d.note_slow_start(&s);
            }
            SessionStatus::Working
                if last_hook != Some(HookEvent::PreToolUse)
                    && s.pty.last_output().elapsed() >= t.silence_idle =>
            {
                d.set_status(&s, SessionStatus::Idle);
                note_if_due(d, &s);
            }
            SessionStatus::Idle => note_if_due(d, &s),
            _ => {}
        }
    }
}

fn note_if_due(d: &Arc<Daemon>, s: &Arc<Session>) {
    let quiet = d.cfg.timings.typing_quiet;
    let n = {
        let st = d.state();
        let Some(ws) = st.workspaces.get(&s.workspace) else {
            return;
        };
        let unread: Vec<MailId> = ws.unread(&s.id).iter().map(|m| m.mail.id).collect();
        let mut m = lock(&s.meta);
        let typed_recently = m.last_input.is_some_and(|t: Instant| t.elapsed() < quiet);
        if m.info.status != SessionStatus::Idle
            || m.draft
            || m.waiters > 0
            || m.noting
            || typed_recently
            || unread.is_empty()
            || unread.iter().all(|id| m.woken_for.contains(id))
        {
            return;
        }
        m.woken_for.extend(unread.iter().copied());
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
        s.pty.write(bytes);
        tokio::time::sleep(delay).await;
        s.pty.write(b"\r".to_vec());
        lock(&s.meta).noting = false;
    });
}
