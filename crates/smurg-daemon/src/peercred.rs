//! Who is on the other end of a local API connection (finding V1).
//!
//! A request on the Unix socket is checked against this daemon's live `member` sessions (section 3
//! rule 5): the connecting process belongs to a session when its session id or process group is that
//! session's (a session's program is a session leader, so both equal its pid), or its chain of parents
//! reaches the session's program (Linux reads `/proc`, macOS one `ps -A -o pid=,ppid=` snapshot; Claude
//! Code starts its tool shells with `setsid`, so only the walk finds them). This is defence in depth,
//! not a boundary: a session runs as the owner's OS account, so an agent that may run any shell command
//! can act as the owner, also towards smurg (for example by starting a process outside its session).
//! Claude Code's permission rules are the guard.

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
    // The session's program itself.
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

/// The parent of every process, from the output of `ps -A -o pid=,ppid=`.
#[cfg(any(not(target_os = "linux"), test))]
fn parse_ps(out: &str) -> std::collections::HashMap<u32, u32> {
    out.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let pid = w.next()?.parse().ok()?;
            let ppid = w.next()?.parse().ok()?;
            Some((pid, ppid))
        })
        .collect()
}

/// True when the chain of parents of `pid` in `parents` reaches one of `session_pids`.
#[cfg(any(not(target_os = "linux"), test))]
fn walk(parents: &std::collections::HashMap<u32, u32>, pid: u32, session_pids: &[u32]) -> bool {
    let mut cur = pid;
    for _ in 0..MAX_DEPTH {
        if session_pids.contains(&cur) {
            return true;
        }
        match parents.get(&cur) {
            Some(&ppid) if ppid > 1 => cur = ppid,
            _ => return false,
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
fn parent_chain_reaches(pid: i32, session_pids: &[u32]) -> bool {
    ps_chain_reaches(pid, session_pids)
}

/// The walk of macOS (and every system without `/proc`): one `ps` snapshot.
#[cfg(any(not(target_os = "linux"), test))]
fn ps_chain_reaches(pid: i32, session_pids: &[u32]) -> bool {
    // One snapshot of every process and its parent. A `ps` that fails or takes longer than 2 s counts
    // as reaching (fails closed).
    let child = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(child) = child else {
        return true;
    };
    let child_pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(Ok(out)) if out.status.success() => {
            let parents = parse_ps(&String::from_utf8_lossy(&out.stdout));
            walk(&parents, pid.unsigned_abs(), session_pids)
        }
        Ok(_) => true,
        Err(_) => {
            if let Some(p) = Pid::from_raw(child_pid as i32) {
                let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
            }
            true
        }
    }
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

    #[test]
    fn ps_output_is_walked() {
        let parents = parse_ps("  10     1\n  20    10\n 30 20\nbad line\n");
        assert_eq!(parents.get(&30), Some(&20));
        assert!(walk(&parents, 30, &[10]));
        assert!(walk(&parents, 30, &[30]));
        assert!(!walk(&parents, 30, &[99]));
        assert!(!walk(&parents, 5, &[10]));
        // The real `ps` (the walk macOS uses).
        let me = std::process::id();
        let parent = parse_ps(&String::from_utf8_lossy(
            &std::process::Command::new("ps")
                .args(["-A", "-o", "pid=,ppid="])
                .output()
                .unwrap()
                .stdout,
        ))
        .get(&me)
        .copied()
        .unwrap_or(1);
        if parent > 1 {
            assert!(ps_chain_reaches(me as i32, &[parent]));
        }
        assert!(!ps_chain_reaches(me as i32, &[u32::MAX - 7]));
    }

    #[test]
    fn parent_walk_finds_a_grandchild_in_its_own_group() {
        use std::io::BufRead;
        // Job control gives the grandchild its own process group; only the walk up the parents finds it.
        let mut child = std::process::Command::new("sh")
            .args(["-c", "set -m; sleep 30 & echo $!; wait"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let grandchild: i32 = line.trim().parse().unwrap();
        let sh = child.id();
        let found = belongs_to_session(grandchild, &[sh]);
        let me = belongs_to_session(std::process::id() as i32, &[sh]);
        if let Some(p) = Pid::from_raw(grandchild) {
            let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(found, "the grandchild of the session's program belongs to it");
        assert!(!me, "the test process does not belong to it");
    }
}
