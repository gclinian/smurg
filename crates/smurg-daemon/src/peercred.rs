//! Who is on the other end of a local API connection (finding V1).
//!
//! An owner-auth request on the Unix socket is refused when the connecting process belongs to one of
//! this daemon's `claude` sessions: its session id or process group is a session's (a session's program
//! is a session leader, so both equal its pid), or (Linux) its chain of parents reaches a session's
//! program. This is defence in depth, not a boundary: a session runs as the owner's OS account, so an
//! agent that may run any shell command can act as the owner, also towards smurg (for example by
//! starting a process outside its session). Claude Code's permission rules are the guard.

use rustix::process::{Pid, getpgid, getsid};

/// The most parents followed.
const MAX_DEPTH: usize = 64;

fn raw(p: Pid) -> u32 {
    p.as_raw_nonzero().get().unsigned_abs()
}

/// True when process `pid` belongs to a session whose program has one of `session_pids`. Fails
/// closed: a process that cannot be looked up counts as a session's.
pub(crate) fn belongs_to_session(pid: i32, session_pids: &[u32]) -> bool {
    if session_pids.is_empty() {
        return false;
    }
    let Some(p) = Pid::from_raw(pid) else {
        return true;
    };
    // The session's program itself (on every system; the walk up the parents below is Linux only).
    if session_pids.contains(&pid.unsigned_abs()) {
        return true;
    }
    match (getsid(Some(p)), getpgid(Some(p))) {
        (Ok(sid), Ok(pgid)) => {
            if session_pids.contains(&raw(sid)) || session_pids.contains(&raw(pgid)) {
                return true;
            }
        }
        _ => return true,
    }
    parent_chain_reaches(pid, session_pids)
}

#[cfg(target_os = "linux")]
fn parent_chain_reaches(pid: i32, session_pids: &[u32]) -> bool {
    let mut cur = pid.unsigned_abs();
    for _ in 0..MAX_DEPTH {
        if session_pids.contains(&cur) {
            return true;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{cur}/stat")) else {
            return false;
        };
        // `pid (comm) state ppid ...`: the command may hold spaces and parentheses, so read after the
        // last `)`.
        let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
            return false;
        };
        let Some(ppid) = rest.split_whitespace().nth(1).and_then(|x| x.parse::<u32>().ok()) else {
            return false;
        };
        if ppid <= 1 {
            return false;
        }
        cur = ppid;
    }
    false
}

#[cfg(not(target_os = "linux"))]
fn parent_chain_reaches(_pid: i32, _session_pids: &[u32]) -> bool {
    // Without /proc only the session id and process group checks apply.
    let _ = MAX_DEPTH;
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process_and_parents() {
        let me = std::process::id();
        assert!(!belongs_to_session(me as i32, &[]));
        assert!(belongs_to_session(me as i32, &[me]));
        assert!(!belongs_to_session(me as i32, &[u32::MAX - 7]));
        #[cfg(target_os = "linux")]
        {
            let parent = std::fs::read_to_string(format!("/proc/{me}/stat"))
                .ok()
                .and_then(|s| s.rsplit_once(')').map(|(_, r)| r.to_string()))
                .and_then(|r| r.split_whitespace().nth(1).and_then(|x| x.parse::<u32>().ok()))
                .unwrap_or(1);
            if parent > 1 {
                assert!(belongs_to_session(me as i32, &[parent]));
            }
        }
    }
}
