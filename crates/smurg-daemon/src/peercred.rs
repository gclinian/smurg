//! Who is on the other end of a local API connection (finding V1).
//!
//! A request on the Unix socket is checked against this daemon's live `member` sessions (section 3
//! rule 5): the connecting process belongs to a session when its session id or process group is that
//! session's (a session's program is a session leader, so both equal its pid), or its chain of parents
//! reaches the session's program (Linux reads `/proc`, macOS one `ps -A -o pid=,ppid=` snapshot; Claude
//! Code starts its tool shells with `setsid`, so only the walk finds them; Windows has neither sessions
//! nor process groups and reads the system's process table for the walk). The macOS snapshot is reused
//! for up to a second while it holds the process asked about, so a process whose id was reused within
//! that second is walked with the old parents and can be missed. This is defence in depth,
//! not a boundary: a session runs as the owner's OS account, so an agent that may run any shell command
//! can act as the owner, also towards smurg (for example by starting a process outside its session).
//! Claude Code's permission rules are the guard.

#[cfg(unix)]
use rustix::process::{Pid, getpgid, getsid};

/// The most parents followed.
const MAX_DEPTH: usize = 64;

#[cfg(unix)]
fn raw(p: Pid) -> u32 {
    p.as_raw_nonzero().get().unsigned_abs()
}

/// True when process `pid` belongs to a session whose program has one of `session_pids`. Fails
/// closed: a process that cannot be looked up counts as a session's.
#[cfg(all(test, unix))]
pub(crate) fn belongs_to_session(pid: i32, session_pids: &[u32]) -> bool {
    let sessions: Vec<((), u32)> = session_pids.iter().map(|p| ((), *p)).collect();
    which_session(pid, &sessions).is_some()
}

/// The first of `sessions` (a key and the pid of the session's program) that process `pid` belongs
/// to, or none. The process is looked up once (one `/proc` walk, or one `ps` snapshot on macOS) for
/// all of them. Fails closed: a process that cannot be looked up counts as the first session's.
pub(crate) fn which_session<T: Copy>(pid: i32, sessions: &[(T, u32)]) -> Option<T> {
    let first = sessions.first()?.0;
    let Some(mut mine) = own_groups(pid) else {
        return Some(first);
    };
    let quick = sessions.iter().find(|(_, sp)| mine.contains(sp));
    if let Some((key, _)) = quick {
        return Some(*key);
    }
    let Some(chain) = parent_chain(pid.unsigned_abs()) else {
        return Some(first);
    };
    mine.extend(chain);
    sessions
        .iter()
        .find(|(_, sp)| mine.contains(sp))
        .map(|(key, _)| *key)
}

/// The process itself, its session and its process group (a session's program leads both). None when
/// the process cannot be looked up.
#[cfg(unix)]
fn own_groups(pid: i32) -> Option<Vec<u32>> {
    let p = Pid::from_raw(pid)?;
    match (getsid(Some(p)), getpgid(Some(p))) {
        (Ok(sid), Ok(pgid)) => Some(vec![pid.unsigned_abs(), raw(sid), raw(pgid)]),
        _ => None,
    }
}

/// The process itself: Windows has no sessions and no process groups of this kind.
#[cfg(windows)]
fn own_groups(pid: i32) -> Option<Vec<u32>> {
    u32::try_from(pid).ok().filter(|p| *p != 0).map(|p| vec![p])
}

/// `pid` and its parents, nearest first (at most [`MAX_DEPTH`]), from the process table of Windows.
/// None when the table cannot be read (the caller fails closed); a process that is gone is a chain of
/// itself.
#[cfg(windows)]
fn parent_chain(pid: u32) -> Option<Vec<u32>> {
    let rows = crate::os::table::rows(crate::os::table::Detail::Parents);
    if rows.is_empty() {
        return None;
    }
    let chain = crate::os::chain_above(&rows, pid, MAX_DEPTH);
    Some(if chain.is_empty() { vec![pid] } else { chain })
}

/// `pid` and its parents, nearest first (at most [`MAX_DEPTH`]), read from `/proc`. Never fails: a
/// process that is gone ends the chain.
#[cfg(target_os = "linux")]
fn parent_chain(pid: u32) -> Option<Vec<u32>> {
    let mut chain = Vec::new();
    let mut cur = pid;
    for _ in 0..MAX_DEPTH {
        chain.push(cur);
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{cur}/stat")) else {
            break;
        };
        // `pid (comm) state ppid ...`: the command may hold spaces and parentheses, so read after the
        // last `)`.
        let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
            break;
        };
        let Some(ppid) = rest.split_whitespace().nth(1).and_then(|x| x.parse::<u32>().ok()) else {
            break;
        };
        if ppid <= 1 {
            break;
        }
        cur = ppid;
    }
    Some(chain)
}

/// The parent of every process, from the output of `ps -A -o pid=,ppid=`.
#[cfg(all(unix, any(not(target_os = "linux"), test)))]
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

/// `pid` and its parents in `parents`, nearest first (at most [`MAX_DEPTH`]).
#[cfg(all(unix, any(not(target_os = "linux"), test)))]
fn walk(parents: &std::collections::HashMap<u32, u32>, pid: u32) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut cur = pid;
    for _ in 0..MAX_DEPTH {
        chain.push(cur);
        match parents.get(&cur) {
            Some(&ppid) if ppid > 1 => cur = ppid,
            _ => break,
        }
    }
    chain
}

#[cfg(all(unix, not(target_os = "linux")))]
fn parent_chain(pid: u32) -> Option<Vec<u32>> {
    static CACHE: std::sync::Mutex<PsCache> = std::sync::Mutex::new(PsCache::new());
    let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.chain(pid, std::time::Instant::now(), ps_snapshot)
}

/// How long a `ps` snapshot is used for the walk (a hook per tool call must not start `ps` each
/// time).
#[cfg(all(unix, any(not(target_os = "linux"), test)))]
const PS_FRESH: std::time::Duration = std::time::Duration::from_secs(1);

/// The daemon-wide `ps` snapshot of macOS: used for at most [`PS_FRESH`], and taken again at once
/// when the process asked about is not in it.
#[cfg(all(unix, any(not(target_os = "linux"), test)))]
struct PsCache {
    /// When the snapshot was taken, and the parent of every process in it.
    snap: Option<(std::time::Instant, std::collections::HashMap<u32, u32>)>,
}

#[cfg(all(unix, any(not(target_os = "linux"), test)))]
impl PsCache {
    const fn new() -> Self {
        PsCache { snap: None }
    }

    /// `pid` and its parents from the snapshot, taking a new one with `snapshot` when the old one is
    /// older than [`PS_FRESH`] or does not hold `pid`. None when a needed snapshot fails.
    fn chain(
        &mut self,
        pid: u32,
        now: std::time::Instant,
        snapshot: impl FnOnce() -> Option<std::collections::HashMap<u32, u32>>,
    ) -> Option<Vec<u32>> {
        let fresh = self.snap.as_ref().is_some_and(|(at, parents)| {
            now.saturating_duration_since(*at) <= PS_FRESH && parents.contains_key(&pid)
        });
        if !fresh {
            self.snap = Some((now, snapshot()?));
        }
        self.snap.as_ref().map(|(_, parents)| walk(parents, pid))
    }
}

/// The walk of macOS (and every system without `/proc`): one `ps` snapshot. None when `ps` fails or
/// takes longer than 2 s (the caller fails closed).
#[cfg(all(unix, test))]
fn ps_chain(pid: u32) -> Option<Vec<u32>> {
    ps_snapshot().map(|parents| walk(&parents, pid))
}

/// The parent of every process from one `ps -A -o pid=,ppid=`. None when `ps` fails or takes longer
/// than 2 s.
#[cfg(all(unix, any(not(target_os = "linux"), test)))]
fn ps_snapshot() -> Option<std::collections::HashMap<u32, u32>> {
    let child = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let child_pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(Ok(out)) if out.status.success() => Some(parse_ps(&String::from_utf8_lossy(&out.stdout))),
        Ok(_) => None,
        Err(_) => {
            crate::os::kill(child_pid);
            None
        }
    }
}

#[cfg(test)]
#[cfg(unix)]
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
        assert_eq!(walk(&parents, 30), vec![30, 20, 10]);
        assert_eq!(walk(&parents, 5), vec![5]);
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
        let chain = ps_chain(me).unwrap();
        assert_eq!(chain[0], me);
        if parent > 1 {
            assert_eq!(chain.get(1), Some(&parent));
        }
    }

    /// The `ps` snapshot is taken once and used for a second while it holds the process asked about;
    /// a process it does not hold, or an older snapshot, takes a new one; a failed one fails closed.
    #[test]
    fn the_ps_snapshot_is_cached_for_a_second() {
        use std::cell::Cell;
        use std::time::{Duration, Instant};
        let taken = Cell::new(0);
        let snap = |extra: Option<(u32, u32)>| {
            let taken = &taken;
            move || {
                taken.set(taken.get() + 1);
                let mut m = parse_ps("10 1\n20 10\n30 20\n");
                if let Some((p, pp)) = extra {
                    m.insert(p, pp);
                }
                Some(m)
            }
        };
        let mut c = PsCache::new();
        let t0 = Instant::now();
        assert_eq!(c.chain(30, t0, snap(None)), Some(vec![30, 20, 10]));
        assert_eq!(taken.get(), 1);
        // Within the second and in the snapshot: no new `ps`.
        assert_eq!(
            c.chain(20, t0 + Duration::from_millis(900), snap(None)),
            Some(vec![20, 10])
        );
        assert_eq!(taken.get(), 1);
        // A process the snapshot does not hold: a new one at once.
        assert_eq!(
            c.chain(40, t0 + Duration::from_millis(950), snap(Some((40, 30)))),
            Some(vec![40, 30, 20, 10])
        );
        assert_eq!(taken.get(), 2);
        // Older than a second: a new one.
        assert_eq!(
            c.chain(40, t0 + Duration::from_secs(3), snap(Some((40, 30))))
                .map(|v| v.len()),
            Some(4)
        );
        assert_eq!(taken.get(), 3);
        // A failed snapshot fails closed (no chain) and keeps the one before.
        assert_eq!(c.chain(50, t0 + Duration::from_secs(3), || None), None);
        assert_eq!(
            c.chain(30, t0 + Duration::from_secs(3), snap(None)).map(|v| v[0]),
            Some(30)
        );
        assert_eq!(taken.get(), 3);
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
        // Several sessions are matched with one lookup: the one the grandchild belongs to is named.
        let sessions = [(1, u32::MAX - 7), (2, sh), (3, u32::MAX - 9)];
        let which = which_session(grandchild, &sessions);
        let which_me = which_session(std::process::id() as i32, &sessions);
        if let Some(p) = Pid::from_raw(grandchild) {
            let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(found, "the grandchild of the session's program belongs to it");
        assert!(!me, "the test process does not belong to it");
        assert_eq!(which, Some(2), "the grandchild's session is found among several");
        assert_eq!(which_me, None, "the test process belongs to none of them");
    }
}
