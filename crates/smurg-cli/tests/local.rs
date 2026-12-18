//! Integration tests of one machine: a real daemon (in this process, so tests can call its internal
//! entry points) in a temporary `SMURG_HOME`, the real `smurg` executable for hooks and agent
//! commands, and `smurg-test-claude` as the stand-in for Claude Code. No real `claude`, no account.

// These tests type into terminals, start shell scripts as stand-in programs and signal processes: they
// run on Unix. What runs on every system is in `smoke.rs`.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use smurg_daemon::{Config, Daemon, DaemonHandle, Timings};
use smurg_proto::ids::{MachineId, MailId, SessionId, UserId, WorkspaceId};
use smurg_proto::local::*;
use smurg_proto::roster::{Machine, Member, MemberRole};
use smurg_proto::types::*;
use smurg_proto::{Base64Bytes, ErrorCode};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const SMURG: &str = env!("CARGO_BIN_EXE_smurg");
const FAKE: &str = env!("CARGO_BIN_EXE_smurg-test-claude");
const MACHINE: &str = "testbox";

/// Removes every variable a smurg session or a Claude Code gives the processes it starts
/// (`config::CHILD_ENV`, its prefixes and `GIT_EDITOR=true`), so a `smurg` a test runs acts as no
/// session and in no workspace of its own, also when `cargo test` runs inside a smurg session.
fn without_session_env(c: &mut std::process::Command) {
    for k in smurg_daemon::config::CHILD_ENV {
        c.env_remove(k);
    }
    for (k, v) in std::env::vars_os() {
        if let (Some(k), Some(v)) = (k.to_str(), v.to_str())
            && smurg_daemon::config::is_child_env(k, v)
        {
            c.env_remove(k);
        }
    }
    // Never a real Codex or Antigravity (their commands may be on this computer's PATH): a test
    // that wants one sets a stand-in after this.
    c.env("SMURG_CODEX_BIN", "smurg-test-no-such-codex");
    c.env("SMURG_AGY_BIN", "smurg-test-no-such-agy");
}

struct Env {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    proj: PathBuf,
    handle: Option<DaemonHandle>,
    d: Arc<Daemon>,
    ws: WorkspaceId,
}

fn config(home: &Path, timings: Timings, bridge: Option<u16>) -> Config {
    let mut cfg = Config::new(home, SMURG);
    cfg.claude_bin = FAKE.to_string();
    // Never a real Codex or Antigravity: a test that needs one sets a stand-in.
    cfg.codex_bin = "smurg-test-no-such-codex".to_string();
    cfg.agy_bin = "smurg-test-no-such-agy".to_string();
    cfg.machine_name = Some(MACHINE.to_string());
    cfg.skill_stub = include_str!("../skill/SKILL.md").to_string();
    cfg.timings = timings;
    cfg.ui_bridge = bridge;
    cfg
}

async fn env_with(git: bool, timings: Timings, bridge: Option<u16>) -> Env {
    env_custom(git, timings, bridge, |_| {}).await
}

/// [`env_with`], with a change to the daemon's configuration.
async fn env_custom(
    git: bool,
    timings: Timings,
    bridge: Option<u16>,
    change: impl FnOnce(&mut Config),
) -> Env {
    // Short paths: a Unix socket path is limited to about 100 bytes.
    let tmp = tempfile::Builder::new().prefix("sm").tempdir_in("/tmp").unwrap();
    let root = tmp.path().to_path_buf();
    let home = root.join("h");
    let proj = root.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    if git {
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.email=t@example.com",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        ] {
            let st = std::process::Command::new("git")
                .arg("-C")
                .arg(&proj)
                .args(&args)
                .status()
                .unwrap();
            assert!(st.success());
        }
    }
    let mut cfg = config(&home, timings, bridge);
    change(&mut cfg);
    let handle = Daemon::start(cfg).await.unwrap();
    let d = handle.daemon().clone();
    let mut e = Env {
        _tmp: tmp,
        root,
        home,
        proj,
        handle: Some(handle),
        d,
        ws: WorkspaceId::from_random_bytes([0; 16]),
    };
    let out = e.cli(&["workspace", "create", e.proj.to_str().unwrap()]).await;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    e.ws = e.d.workspace_ids()[0];
    e
}

async fn env() -> Env {
    env_with(false, Timings::default(), None).await
}

impl Env {
    async fn cli(&self, args: &[&str]) -> Output {
        let mut c = tokio::process::Command::new(SMURG);
        without_session_env(c.as_std_mut());
        c.args(args).env("SMURG_HOME", &self.home).output().await.unwrap()
    }

    fn owner(&self) -> Auth {
        Auth::Owner {
            owner: self.d.owner_token().to_string(),
        }
    }

    async fn conn(&self) -> Client {
        Client::connect(&self.home.join("run/daemon.sock")).await
    }

    async fn api<P: LocalOp>(&self, p: P) -> Result<P::Result, ErrorBody> {
        self.conn().await.call(p, self.owner()).await
    }

    async fn start(&self, name: &str, prompt: Option<&str>) -> SessionInfo {
        self.api(SessionStartParams {
            workspace: None,
            machine: None,
            kind: SessionKind::Claude,
            agent: None,
            name: Some(name.into()),
            worktree: None,
            title: None,
            prompt: prompt.map(str::to_string),
            cols: Some(200),
            rows: Some(50),
        })
        .await
        .unwrap()
        .session
    }

    fn info(&self, id: &SessionId) -> SessionInfo {
        self.d
            .local_sessions(&self.ws)
            .into_iter()
            .find(|s| &s.id == id)
            .unwrap()
    }

    /// Everything the session printed (the raw tail from offset 0).
    fn output(&self, id: &SessionId) -> String {
        match self.d.attach_local(id, Some(0)).unwrap().1 {
            smurg_daemon::pty::AttachData::Tail { data, .. } => String::from_utf8_lossy(&data).into_owned(),
            smurg_daemon::pty::AttachData::Snapshot { .. } => panic!("the tail was dropped"),
        }
    }

    async fn wait_status(&self, id: &SessionId, want: SessionStatus) {
        wait_for(&format!("{id} {want:?}"), 20, || self.info(id).status == want).await;
    }

    async fn wait_output(&self, id: &SessionId, text: &str) {
        let what = format!("{text:?} in the output of {id}");
        wait_for(&what, 30, || self.output(id).contains(text)).await;
    }

    /// Like [`wait_for`]; when the time runs out the panic also shows every task and every session
    /// with the end of its terminal output, so that a failure on a CI runner can be read.
    async fn wait_or_show(&self, what: &str, secs: u64, mut f: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let mut shown = String::new();
        for t in self.tasks().await {
            shown.push_str(&format!("task {} {:?} session {:?}\n", t.id, t.state, t.session));
        }
        for s in self.d.local_sessions(&self.ws) {
            let out = self.output(&s.id);
            let tail: String = out
                .chars()
                .rev()
                .take(1500)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            shown.push_str(&format!("--- session {} {:?}\n{tail}\n", s.name, s.status));
        }
        panic!("timed out waiting for {what}\n{shown}");
    }

    async fn mail(&self) -> Vec<MailView> {
        self.api(MailListParams::default()).await.unwrap().messages
    }

    async fn tasks(&self) -> Vec<Task> {
        self.api(TaskListParams::default()).await.unwrap().tasks
    }

    fn addr(name: &str) -> String {
        format!("{MACHINE}/{name}")
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // End the sessions this test started (the daemon signals only the process groups it spawned),
        // wait until they have exited, then stop the daemon and flush its writes, so the temporary
        // directory is removed whole.
        self.d.close_sessions();
        let d = self.d.clone();
        let ws = self.ws;
        let h = self.handle.take();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline
                    && d.local_sessions(&ws)
                        .iter()
                        .any(|s| s.status != SessionStatus::Exited)
                {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
                if let Some(h) = h {
                    h.shutdown().await;
                }
            })
        });
    }
}

/// A daemon started by another program may not have the `PATH` of the person's terminal (macOS, from the Finder):
/// it says that Claude Code was not found, with a code of its own, before it makes a worktree or a record.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claude_that_is_not_found_is_said_before_anything_is_made() {
    let e = env_custom(true, Timings::default(), None, |cfg| {
        cfg.claude_bin = "smurg-test-no-such-claude".to_string();
    })
    .await;
    let start = |kind: SessionKind, name: &str, worktree: Option<&str>| SessionStartParams {
        workspace: None,
        machine: None,
        kind,
        agent: None,
        name: Some(name.into()),
        worktree: worktree.map(str::to_string),
        title: None,
        prompt: None,
        cols: Some(80),
        rows: Some(24),
    };
    let err = e
        .api(start(SessionKind::Claude, "web", Some("fix")))
        .await
        .unwrap_err();
    assert_eq!(err.code, smurg_proto::ErrorCode::NotFound, "{err:?}");
    assert!(
        err.message.contains("smurg-test-no-such-claude") && err.message.contains("PATH"),
        "{err:?}"
    );
    assert!(!err.message.contains('\n'), "one line: {err:?}");
    let listed = e.api(SessionListParams::default()).await.unwrap();
    assert!(listed.sessions.is_empty(), "{listed:?}");
    assert!(
        !git_out(&e.proj, &["branch", "--list"]).contains("fix"),
        "no worktree was made"
    );
    let out = e.cli(&["session", "start", "--name", "web"]).await;
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(
        text.contains("not_found") && text.contains("SMURG_CLAUDE_BIN"),
        "{text}"
    );

    // A shell session does not need Claude Code.
    let shell = e.api(start(SessionKind::Shell, "sh", None)).await.unwrap();
    assert_eq!(shell.session.kind, SessionKind::Shell);
}

async fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

/// A raw local API connection.
struct Client {
    r: BufReader<tokio::net::unix::OwnedReadHalf>,
    w: tokio::net::unix::OwnedWriteHalf,
    next: u64,
    /// Events that came while a response was awaited.
    events: std::collections::VecDeque<Event>,
}

impl Client {
    async fn connect(path: &Path) -> Client {
        let s = UnixStream::connect(path).await.unwrap();
        let (r, w) = s.into_split();
        Client {
            r: BufReader::new(r),
            w,
            next: 1,
            events: std::collections::VecDeque::new(),
        }
    }

    async fn send<P: LocalOp>(&mut self, p: P, auth: Auth) -> RequestId {
        let id = RequestId::Num(self.next);
        self.next += 1;
        self.send_id(id.clone(), p, auth).await;
        id
    }

    async fn send_id<P: LocalOp>(&mut self, id: RequestId, p: P, auth: Auth) {
        let line = Request::new(id, p, auth).to_line().unwrap();
        self.w.write_all(line.as_bytes()).await.unwrap();
    }

    async fn next_msg(&mut self, secs: u64) -> ServerMessage {
        self.try_next_msg(secs).await.expect("no message in time")
    }

    async fn try_next_msg(&mut self, secs: u64) -> Option<ServerMessage> {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(secs), self.r.read_line(&mut line))
            .await
            .ok()?
            .ok()?;
        ServerMessage::from_line(&line).ok()
    }

    async fn response(&mut self, id: &RequestId) -> Response {
        loop {
            match self.next_msg(30).await {
                ServerMessage::Response(r) if &r.id == id => return r,
                ServerMessage::Event(e) => self.events.push_back(e),
                _ => {}
            }
        }
    }

    /// The next event that `f` takes (kept ones first), within `secs`.
    async fn event<T>(&mut self, secs: u64, mut f: impl FnMut(&Event) -> Option<T>) -> T {
        while let Some(e) = self.events.pop_front() {
            if let Some(t) = f(&e) {
                return t;
            }
        }
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no such event in time");
            if let Some(ServerMessage::Event(e)) = self.try_next_msg(left.as_secs().max(1)).await
                && let Some(t) = f(&e)
            {
                return t;
            }
        }
    }

    async fn call<P: LocalOp>(&mut self, p: P, auth: Auth) -> Result<P::Result, ErrorBody> {
        let id = self.send(p, auth).await;
        self.response(&id).await.into_result()
    }
}

// ---------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plugin_dir_and_skill_stub() {
    let e = env().await;
    let plugin = e.home.join("plugin");
    let hooks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(plugin.join("hooks/hooks.json")).unwrap()).unwrap();
    let stop = &hooks["hooks"]["Stop"][0]["hooks"][0];
    assert_eq!(stop["command"], SMURG);
    assert_eq!(stop["args"], serde_json::json!(["hook", "Stop"]));
    assert!(plugin.join(".claude-plugin/plugin.json").is_file());
    let stub = std::fs::read_to_string(plugin.join("skills/smurg/SKILL.md")).unwrap();
    assert!(stub.contains("smurg skills get smurg"));
    // the guide and its references print from the executable
    let g = e.cli(&["skills", "get", "smurg"]).await;
    assert!(String::from_utf8_lossy(&g.stdout).contains("smurg task done --id"));
    let r = e
        .cli(&["skills", "get", "smurg", "--reference", "references/tasks.md"])
        .await;
    assert!(r.status.success());
    let bad = e.cli(&["skills", "get", "smurg", "--reference", "nope"]).await;
    assert_eq!(bad.status.code(), Some(1));
    // state files are private
    use std::os::unix::fs::PermissionsExt;
    for f in ["run/owner.token", "run/daemon.sock", "node.key"] {
        let mode = std::fs::metadata(e.home.join(f)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{f}");
    }
    let ws_dir = e.home.join("workspaces").join(e.ws.to_string());
    for f in [
        "workspace.json",
        "workspace.key",
        "roster.bin",
        "grants.json",
        "invites.json",
    ] {
        let mode = std::fs::metadata(ws_dir.join(f)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{f}");
    }
    // the commands that need the relay say what is missing (no relay is contacted here)
    for (args, code) in [
        (vec!["invite", "--uses", "2"], "not_logged_in"),
        (
            vec!["join", "https://relay.example/join/ws_x#k=a&s=b", "/tmp/x"],
            "invalid_invite",
        ),
        (vec!["login", "--relay", "http://relay.example"], "bad_request"),
    ] {
        let o = e.cli(&args).await;
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(err.starts_with(&format!("error: {code}: ")), "{args:?}: {err}");
    }
    let m = e.api(MembersParams::default()).await.unwrap();
    assert_eq!(m.roster_version, 1);
    assert_eq!(m.members.len(), 1);
    assert!(m.members[0].you);
    assert_eq!(m.members[0].machines[0].name, MACHINE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_status_attach_and_input() {
    let e = env().await;
    let mut events = e.conn().await;
    let sub = events
        .send(
            SubscribeParams {
                workspace: None,
                topics: vec![Topic::Sessions],
            },
            e.owner(),
        )
        .await;
    assert!(events.response(&sub).await.ok);

    let a = e.start("a", None).await;
    assert_eq!(a.status, SessionStatus::Starting);
    e.wait_status(&a.id, SessionStatus::Idle).await;
    // hooks and terminal bytes travel separately: wait for the banner itself
    e.wait_output(&a.id, "fake-claude ready").await;

    // attach: a snapshot of the screen, then output events
    let mut c = e.conn().await;
    let id = c
        .send(
            SessionAttachParams {
                workspace: None,
                machine: None,
                session: a.id,
                have_offset: None,
            },
            e.owner(),
        )
        .await;
    let r: SessionAttachResult = c.response(&id).await.into_result().unwrap();
    let AttachView::Snapshot {
        screen, next_offset, ..
    } = r.data
    else {
        panic!("expected a snapshot");
    };
    // escape sequences: a blank run may be a cursor move, so look for the words
    let shown = String::from_utf8_lossy(screen.as_slice()).into_owned();
    assert!(
        shown.contains("fake-claude") && shown.contains("ready"),
        "{shown:?}"
    );

    // typed input: the stand-in runs the turn with hooks around the tool
    e.api(SessionInputParams {
        workspace: None,
        machine: None,
        session: a.id,
        data: Base64Bytes::new(b"run: echo marker-$((40+2))\r".to_vec()),
    })
    .await
    .unwrap();
    let mut seen = String::new();
    let mut offset = next_offset;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !seen.contains("marker-42") {
        assert!(Instant::now() < deadline, "no output: {seen}");
        if let ServerMessage::Event(Event::Output(o)) = c.next_msg(20).await {
            assert_eq!(o.offset, offset, "output offsets are contiguous");
            offset += o.data.as_slice().len() as u64;
            seen.push_str(&String::from_utf8_lossy(o.data.as_slice()));
        }
    }
    e.wait_status(&a.id, SessionStatus::Idle).await;

    // the status events went starting → idle → working → idle
    let mut statuses = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !(statuses.ends_with(&[SessionStatus::Working, SessionStatus::Idle])) {
        if let Some(ServerMessage::Event(Event::Sessions(s))) = events.try_next_msg(1).await
            && let Some(i) = s.sessions.iter().find(|i| i.id == a.id)
            && statuses.last() != Some(&i.status)
        {
            statuses.push(i.status);
        }
    }
    assert!(statuses.contains(&SessionStatus::Idle), "{statuses:?}");
    assert!(
        statuses.ends_with(&[SessionStatus::Working, SessionStatus::Idle]),
        "{statuses:?}"
    );

    // attach again with the offset already held: the tail since then
    let (_, data, _) = e.d.attach_local(&a.id, Some(offset)).unwrap();
    assert!(matches!(data, smurg_daemon::pty::AttachData::Tail { from_offset, .. } if from_offset == offset));

    // the CLI lists it; close ends it
    let list = e.cli(&["session", "list"]).await;
    assert!(String::from_utf8_lossy(&list.stdout).contains("idle"));
    e.api(SessionCloseParams::of(a.id)).await.unwrap();
    e.wait_status(&a.id, SessionStatus::Exited).await;
    assert!(
        e.api(SessionInputParams {
            workspace: None,
            machine: None,
            session: a.id,
            data: Base64Bytes::new(b"x".to_vec()),
        })
        .await
        .is_err()
    );
}

/// A computer with two workspaces: a terminal of this computer is shown and typed into without the
/// workspace's name (the interface before 0.9.4 sent none), and a request that could mean either workspace
/// is still refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_needs_no_workspace_name_on_a_computer_with_two() {
    let e = env().await;
    let a = e.start("a", None).await;
    e.wait_status(&a.id, SessionStatus::Idle).await;
    e.wait_output(&a.id, "fake-claude ready").await;

    let other = e.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let out = e.cli(&["workspace", "create", other.to_str().unwrap()]).await;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(e.d.workspace_ids().len(), 2);

    let mut c = e.conn().await;
    let id = c
        .send(
            SessionAttachParams {
                workspace: None,
                machine: None,
                session: a.id,
                have_offset: None,
            },
            e.owner(),
        )
        .await;
    let r: SessionAttachResult = c.response(&id).await.into_result().unwrap();
    assert_eq!(r.session.id, a.id);
    e.api(SessionInputParams {
        workspace: None,
        machine: None,
        session: a.id,
        data: Base64Bytes::new(b"run: echo two-$((40+2))\r".to_vec()),
    })
    .await
    .unwrap();
    e.wait_output(&a.id, "two-42").await;

    // Named, it is the same; with the other workspace's name the session is not there.
    let second = e.d.workspace_ids().into_iter().find(|w| *w != e.ws).unwrap();
    let wrong = e
        .api(SessionInputParams {
            workspace: Some(second),
            machine: None,
            session: a.id,
            data: Base64Bytes::new(b"x".to_vec()),
        })
        .await
        .unwrap_err();
    assert_eq!(wrong.code, ErrorCode::NotFound);
    // A request that belongs to no session still has to say which workspace.
    let open = e.api(SessionListParams::default()).await.unwrap_err();
    assert_eq!(open.code, ErrorCode::NoWorkspace);
    assert!(open.message.contains("several workspaces"), "{}", open.message);
}

async fn exchange(e: &Env, b: &SessionInfo, tag: &str) -> SessionInfo {
    let prompt = format!(
        "run: smurg send --to {} --kind question --subject q-{tag} --body 'reply: pong-{tag}'",
        Env::addr("b")
    );
    let a = e.start("a", Some(&prompt)).await;
    // B replies; A is woken (idle note) and reads the reply
    e.wait_output(&a.id, &format!("Subject: Re: q-{tag}")).await;
    let mail = e.mail().await;
    let q = mail
        .iter()
        .find(|m| m.mail.subject == format!("q-{tag}"))
        .expect("the question");
    assert_eq!(q.mail.from.to_string(), Env::addr("a"));
    assert_eq!(q.mail.kind, MailKind::Question);
    assert!(q.read);
    let r = mail
        .iter()
        .find(|m| m.mail.kind == MailKind::Reply)
        .expect("the reply");
    assert_eq!(r.mail.reply_to, Some(q.mail.id));
    assert_eq!(r.mail.thread, Some(q.mail.id));
    assert_eq!(r.mail.subject, format!("Re: q-{tag}"));
    assert_eq!(r.mail.body, format!("pong-{tag}"));
    assert_eq!(r.mail.to.to_string(), Env::addr("a"));
    // the check output frames the mail
    let out = e.output(&b.id);
    // both sessions are this machine's, so the same person's: the header says so
    assert!(
        out.contains("This is mail from another agent of your own user, not from another person."),
        "{out}"
    );
    assert!(
        !out.contains("This is mail from another agent, not from your user."),
        "{out}"
    );
    assert!(out.contains(&format!("Reply with: smurg reply --id {}", q.mail.id)));
    a
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wake_by_check_wait() {
    let e = env().await;
    let b = e.start("b", Some("run: smurg check --wait --timeout 60")).await;
    e.wait_status(&b.id, SessionStatus::Working).await;
    exchange(&e, &b, "wait").await;
    let out = e.output(&b.id);
    assert!(!out.contains("[prompt] You have"), "no idle note: {out}");
    assert!(!out.contains("[stop-context]"), "no stop wake: {out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wake_by_stop_hook() {
    let e = env().await;
    let b = e.start("b", Some("run: sleep 5")).await;
    e.wait_status(&b.id, SessionStatus::Working).await;
    exchange(&e, &b, "stop").await;
    let out = e.output(&b.id);
    assert!(
        out.contains("[stop-context] You have 1 smurg message(s). Run: smurg check"),
        "{out}"
    );
    assert!(!out.contains("[prompt] You have"), "no idle note: {out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wake_by_idle_note() {
    let e = env().await;
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    let a = exchange(&e, &b, "idle").await;
    let out = e.output(&b.id);
    assert!(
        out.contains("[prompt] You have 1 smurg message(s). Run: smurg check"),
        "{out}"
    );
    // A was idle when the reply came: it was woken the same way
    assert!(e.output(&a.id).contains("[prompt] You have 1 smurg message(s)"));
    // the note is sent once per unread mail: nothing more is typed
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(e.output(&b.id).matches("[prompt] You have").count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_note_waits_for_typing_to_stop_and_for_a_draft() {
    let e = env().await;
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    let input = |bytes: &[u8]| SessionInputParams {
        workspace: None,
        machine: None,
        session: b.id,
        data: Base64Bytes::new(bytes.to_vec()),
    };
    // a person is typing (no Enter): a draft
    e.api(input(b"abc")).await.unwrap();
    assert_eq!(e.d.session_draft(&b.id), Some(true));
    let r = e
        .api(MailSendParams {
            workspace: None,
            to: Env::addr("b").parse().unwrap(),
            kind: MailKind::Status,
            subject: "s".into(),
            body: "hello".into(),
            task: None,
        })
        .await
        .unwrap();
    assert!(!r.queued);
    // what a terminal answers by itself (focus, cursor reports) is not typing; the draft stays
    e.api(input(b"\x1b[I\x1b[3;4R")).await.unwrap();
    assert_eq!(e.d.session_draft(&b.id), Some(true));
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(
        !e.output(&b.id).contains("smurg message(s)"),
        "no note while a draft is in the prompt"
    );
    // Ctrl-U clears it: the note follows once nobody typed for 3 s
    e.api(input(b"\x15")).await.unwrap();
    assert_eq!(e.d.session_draft(&b.id), Some(false));
    let cleared = Instant::now();
    e.wait_output(&b.id, "smurg message(s). Run: smurg check").await;
    assert!(
        cleared.elapsed() >= Duration::from_millis(2900),
        "{:?}",
        cleared.elapsed()
    );
    e.wait_status(&b.id, SessionStatus::Idle).await;
    // a submitted prompt clears the draft (UserPromptSubmit), a bare Enter changes nothing
    e.api(input(b"x")).await.unwrap();
    assert_eq!(e.d.session_draft(&b.id), Some(true));
    e.api(input(b"\x03")).await.unwrap();
    assert_eq!(e.d.session_draft(&b.id), Some(false));
    e.api(input(b"\r")).await.unwrap();
    assert_eq!(e.d.session_draft(&b.id), Some(false));
    e.api(input(b"run: echo typed-$((1+1))\r")).await.unwrap();
    e.wait_output(&b.id, "typed-2").await;
    wait_for("the draft cleared by the submit", 10, || {
        e.d.session_draft(&b.id) == Some(false)
    })
    .await;
}

/// Claude Code asks whether the folder is trusted before a session starts, and the answer takes an arrow
/// key and Enter. Those keys are not a draft: the agent is woken for mail without a prompt from its person.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_answer_to_a_question_before_the_start_is_not_a_draft() {
    let e = env().await;
    let b = e.start("b", Some("trust-first")).await;
    e.wait_output(&b.id, "Yes, I trust this folder").await;
    let input = |bytes: &[u8]| SessionInputParams {
        workspace: None,
        machine: None,
        session: b.id,
        data: Base64Bytes::new(bytes.to_vec()),
    };
    e.api(input(b"\x1b[B")).await.unwrap();
    assert_eq!(
        e.d.session_draft(&b.id),
        Some(true),
        "an arrow key may be a draft"
    );
    assert_eq!(e.info(&b.id).status, SessionStatus::Starting);
    e.api(input(b"\r")).await.unwrap();
    e.wait_status(&b.id, SessionStatus::Idle).await;
    assert_eq!(
        e.d.session_draft(&b.id),
        Some(false),
        "the session started right after the Enter"
    );
    e.api(MailSendParams {
        workspace: None,
        to: Env::addr("b").parse().unwrap(),
        kind: MailKind::Status,
        subject: "s".into(),
        body: "hello".into(),
        task: None,
    })
    .await
    .unwrap();
    e.wait_output(&b.id, "smurg message(s). Run: smurg check").await;
}

/// A menu of Claude Code's own (`/status`, `/model`) runs no hook. While it is open nothing is pasted; once
/// the screen shows the empty input box again the agent is woken. Text in the box keeps the note away.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_menu_used_while_idle_delays_the_note_only_while_it_is_open() {
    let e = env().await;
    let b = e.start("b", Some("boxed")).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    let input = |bytes: &[u8]| SessionInputParams {
        workspace: None,
        machine: None,
        session: b.id,
        data: Base64Bytes::new(bytes.to_vec()),
    };
    let mail = |body: &str| MailSendParams {
        workspace: None,
        to: Env::addr("b").parse().unwrap(),
        kind: MailKind::Status,
        subject: "s".into(),
        body: body.into(),
        task: None,
    };
    let notes = |e: &Env| e.output(&b.id).matches("[prompt] You have").count();

    e.api(input(b"/menu\r")).await.unwrap();
    e.wait_output(&b.id, "Esc to close").await;
    assert_eq!(e.d.session_draft(&b.id), Some(true));
    // one connection for both: a mail's id comes from its request's id, and a new connection counts from 1
    let mut owner = e.conn().await;
    owner.call(mail("first-mail"), e.owner()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(notes(&e), 0, "nothing is typed into an open menu");
    assert_eq!(e.d.session_draft(&b.id), Some(true));
    // Escape closes the menu: the empty box is back, and the note follows once nobody typed for 3 s
    e.api(input(b"\x1b")).await.unwrap();
    let closed = Instant::now();
    e.wait_output(&b.id, "[prompt] You have 1 smurg message(s)").await;
    assert!(
        closed.elapsed() >= Duration::from_millis(2900),
        "{:?}",
        closed.elapsed()
    );
    // the turn the note started reads the mail and ends (mail that comes during it is told at its Stop)
    e.wait_output(&b.id, "first-mail").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;

    // text in the box: the screen shows it, the draft stays, nothing is pasted
    e.api(input(b"half a sentence")).await.unwrap();
    owner.call(mail("second-mail"), e.owner()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(notes(&e), 1, "no note into a draft");
    assert_eq!(e.d.session_draft(&b.id), Some(true));
    e.api(input(b"\x15")).await.unwrap();
    wait_for("the second note", 15, || notes(&e) == 2).await;
}

/// A person types ahead while the agent works. The tool hooks of that turn do not end the draft (they did:
/// the note was then pasted into the person's text and sent with it). Keys typed into a permission dialog
/// are not a draft once the turn goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn text_typed_while_the_agent_works_stays_a_draft() {
    let e = env().await;
    let b = e
        .start("b", Some("hold: 2\nrun: echo step-$((1+1))\nhold: 1"))
        .await;
    let input = |bytes: &[u8]| SessionInputParams {
        workspace: None,
        machine: None,
        session: b.id,
        data: Base64Bytes::new(bytes.to_vec()),
    };
    e.wait_status(&b.id, SessionStatus::Working).await;
    e.api(input(b"half a sentence")).await.unwrap();
    e.wait_output(&b.id, "step-2").await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    assert_eq!(
        e.d.session_draft(&b.id),
        Some(true),
        "the tool hooks left the draft"
    );
    e.api(MailSendParams {
        workspace: None,
        to: Env::addr("b").parse().unwrap(),
        kind: MailKind::Status,
        subject: "s".into(),
        body: "hello".into(),
        task: None,
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(
        !e.output(&b.id).contains("smurg message(s)"),
        "no note into what the person typed"
    );
    e.api(input(b"\x15")).await.unwrap();
    e.wait_output(&b.id, "smurg message(s). Run: smurg check").await;
    e.wait_status(&b.id, SessionStatus::Idle).await;

    // a key typed into a permission dialog
    e.api(input(
        b"\x1b[200~hook: PermissionRequest\nhold: 3\nrun: echo granted-$((2+2))\x1b[201~\r",
    ))
    .await
    .unwrap();
    e.wait_status(&b.id, SessionStatus::Waiting).await;
    assert_eq!(e.d.session_draft(&b.id), Some(false), "the prompt was submitted");
    e.api(input(b"1")).await.unwrap();
    assert_eq!(e.d.session_draft(&b.id), Some(true));
    e.wait_output(&b.id, "granted-4").await;
    assert_eq!(
        e.d.session_draft(&b.id),
        Some(false),
        "the turn went on: the dialog was answered"
    );
}

/// The first window test (2026-11-30): an idle agent read a teammate's question, asked its person in
/// its terminal and stopped. Its status was `idle`, the inbox was empty and the sender heard nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_read_and_not_answered_is_shown_to_the_owner_and_the_sender() {
    let e = env().await;
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    let unanswered = |e: &Env| -> Vec<(SessionId, String)> {
        futures_block(e.api(InboxListParams::default()))
            .unwrap()
            .items
            .into_iter()
            .filter_map(|i| match i.item {
                InboxItemKind::UnansweredQuestion { session, mail, .. } => Some((session.id, mail.subject)),
                _ => None,
            })
            .collect()
    };
    let notices = |e: &Env, subject: &str| -> Vec<MailView> {
        futures_block(e.mail())
            .into_iter()
            .filter(|m| m.mail.kind == MailKind::Escalation && m.mail.subject == subject)
            .collect()
    };
    // the body has no "reply:" line: the stand-in reads the question and ends its turn
    let a = e
        .start(
            "a",
            Some(&format!(
                "run: smurg send --to {} --kind question --subject q1 --body 'what is 17 times 3'",
                Env::addr("b")
            )),
        )
        .await;
    e.wait_output(&b.id, "Subject: q1").await;
    wait_for("the inbox item and the sender's notice", 20, || {
        unanswered(&e) == vec![(b.id, "q1".to_string())] && notices(&e, "Not answered yet: q1").len() == 1
    })
    .await;
    let note = notices(&e, "Not answered yet: q1").remove(0);
    assert_eq!(note.mail.to, Address::Session(a.id));
    assert!(
        note.mail.body.contains("ended its turn without a reply"),
        "{}",
        note.mail.body
    );
    // the sender's agent is woken with it
    e.wait_output(&a.id, "Subject: Not answered yet: q1").await;
    e.wait_output(&a.id, "This is a notice that smurg wrote.").await;
    let text = e.cli(&["inbox"]).await;
    let text = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(text.contains("the agent b read a question from"), "{text}");
    assert!(text.contains("smurg attach b"), "{text}");

    // more turns without an answer say nothing again
    let q1 = e
        .mail()
        .await
        .into_iter()
        .find(|m| m.mail.subject == "q1")
        .unwrap()
        .mail
        .id;
    let input = |bytes: Vec<u8>| SessionInputParams {
        workspace: None,
        machine: None,
        session: b.id,
        data: Base64Bytes::new(bytes),
    };
    e.api(input(b"run: echo thinking-$((1+1))\r".to_vec()))
        .await
        .unwrap();
    e.wait_output(&b.id, "thinking-2").await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    assert_eq!(notices(&e, "Not answered yet: q1").len(), 1);
    assert_eq!(unanswered(&e).len(), 1);

    // the person answers in the terminal, the agent replies: the item is gone
    e.api(input(
        format!("run: smurg reply --id {q1} --body 51\r").into_bytes(),
    ))
    .await
    .unwrap();
    wait_for("the reply and no inbox item", 20, || {
        unanswered(&e).is_empty()
            && futures_block(e.mail())
                .iter()
                .any(|m| m.mail.kind == MailKind::Reply && m.mail.body == "51")
    })
    .await;

    // a question the agent read and never answered before it exited: the sender is told that too
    e.api(MailSendParams {
        workspace: None,
        to: Env::addr("b").parse().unwrap(),
        kind: MailKind::Question,
        subject: "q2".into(),
        body: "and 18 times 3".into(),
        task: None,
    })
    .await
    .unwrap();
    wait_for("the second item", 20, || {
        unanswered(&e) == vec![(b.id, "q2".to_string())]
    })
    .await;
    // the owner asked this one: no agent is told, and the item can be dismissed
    assert!(notices(&e, "Not answered yet: q2").is_empty());
    let item = e.api(InboxListParams::default()).await.unwrap().items[0].id;
    e.api(InboxAnswerParams {
        workspace: None,
        item,
        answer: InboxAnswer::Dismiss,
    })
    .await
    .unwrap();
    assert!(unanswered(&e).is_empty());
    let c = e
        .start(
            "c",
            Some(&format!(
                "run: smurg send --to {} --kind question --subject q3 --body 'and 19 times 3'",
                Env::addr("b")
            )),
        )
        .await;
    wait_for("the third item", 20, || {
        unanswered(&e) == vec![(b.id, "q3".to_string())]
    })
    .await;
    e.api(SessionCloseParams::of(b.id)).await.unwrap();
    e.wait_status(&b.id, SessionStatus::Exited).await;
    wait_for("the item gone and the sender told", 20, || {
        unanswered(&e).is_empty()
            && notices(&e, "Not answered: q3").iter().any(|m| {
                m.mail.to == Address::Session(c.id) && m.mail.body.contains("exited without a reply")
            })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_queries_are_always_answered_by_the_daemon() {
    let e = env().await;
    // a program that asks for the device attributes before anything else does not hang
    let a = e.start("a", Some("da-at-start")).await;
    e.wait_output(&a.id, "[da] ESC[?1;2c").await;
    e.wait_status(&a.id, SessionStatus::Idle).await;
    let input = |bytes: &[u8]| SessionInputParams {
        workspace: None,
        machine: None,
        session: a.id,
        data: Base64Bytes::new(bytes.to_vec()),
    };
    // nobody watches: the daemon answers the cursor position report from its screen
    e.api(input(b"cpr\r")).await.unwrap();
    e.wait_output(&a.id, "[cpr] ESC[").await;
    assert!(e.output(&a.id).contains("R\r\n"), "{}", e.output(&a.id));
    e.wait_status(&a.id, SessionStatus::Idle).await;
    // with a viewer of this machine's interface attached (the interface swallows these queries on purpose) the
    // daemon still answers
    let mut viewer = e.conn().await;
    let id = viewer
        .send(
            SessionAttachParams {
                workspace: None,
                machine: None,
                session: a.id,
                have_offset: None,
            },
            e.owner(),
        )
        .await;
    assert!(viewer.response(&id).await.ok);
    e.api(input(b"cpr\r")).await.unwrap();
    wait_for("the daemon's answer with a viewer attached", 20, || {
        e.output(&a.id).matches("[cpr]").count() == 2
    })
    .await;
    e.wait_status(&a.id, SessionStatus::Idle).await;
    drop(viewer);
    tokio::time::sleep(Duration::from_millis(300)).await;
    e.api(input(b"cpr\r")).await.unwrap();
    wait_for("a third answer", 20, || {
        e.output(&a.id).matches("[cpr]").count() == 3
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mail_idempotent_on_request_id() {
    let e = env().await;
    let b = e.start("b", Some("run: sleep 30")).await;
    e.wait_status(&b.id, SessionStatus::Working).await;
    let params = || MailSendParams {
        workspace: None,
        to: Env::addr("b").parse().unwrap(),
        kind: MailKind::Status,
        subject: "once".into(),
        body: "only once".into(),
        task: None,
    };
    let mut c = e.conn().await;
    let id = RequestId::Str("retry-1".into());
    c.send_id(id.clone(), params(), e.owner()).await;
    let first: MailSendResult = c.response(&id).await.into_result().unwrap();
    c.send_id(id.clone(), params(), e.owner()).await;
    let second: MailSendResult = c.response(&id).await.into_result().unwrap();
    assert_eq!(first.mail.id, second.mail.id);
    assert_eq!(
        first.mail.id,
        MailId::derive(&e.d.machine_id().to_string(), "retry-1")
    );
    let n = e.mail().await.iter().filter(|m| m.mail.subject == "once").count();
    assert_eq!(n, 1);
    // the same from an agent with --request-id
    let a = e
        .start(
            "a",
            Some(&format!(
                "run: smurg send --to {0} --request-id r7 --subject twice --body x\nrun: smurg send --to {0} --request-id r7 --subject twice --body x",
                Env::addr("b")
            )),
        )
        .await;
    e.wait_output(&a.id, "[idle]").await;
    wait_for("two sends", 10, || {
        e.output(&a.id).matches("sent m_").count() == 2
    })
    .await;
    let n = e
        .mail()
        .await
        .iter()
        .filter(|m| m.mail.subject == "twice")
        .count();
    assert_eq!(n, 1);
    // limits and kinds
    let big = e
        .api(MailSendParams {
            body: "x".repeat(MAX_MAIL_BODY + 1),
            ..params()
        })
        .await
        .unwrap_err();
    assert_eq!(big.code, smurg_proto::ErrorCode::TooLarge);
    let kind = e
        .api(MailSendParams {
            kind: MailKind::Result,
            ..params()
        })
        .await
        .unwrap_err();
    assert_eq!(kind.code, smurg_proto::ErrorCode::BadRequest);
    let nobody = e
        .api(MailSendParams {
            to: Env::addr("nobody").parse().unwrap(),
            ..params()
        })
        .await
        .unwrap_err();
    assert_eq!(nobody.code, smurg_proto::ErrorCode::NotFound);
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn task_with_new_worktree_done() {
    let e = env_with(true, Timings::default(), None).await;
    let spec = e.root.join("spec.txt");
    std::fs::write(
        &spec,
        "Look at the worktree.\nrun: git branch --show-current\ntask-done: succeeded all good",
    )
    .unwrap();
    let a = e
        .start(
            "a",
            Some(&format!(
                "run: smurg task start --to {MACHINE} --spec-file {} --title fix --worktree new:fix1",
                spec.display()
            )),
        )
        .await;
    wait_for("the task to be done", 30, || {
        futures_block(e.tasks())
            .iter()
            .any(|t| t.state == TaskState::Done)
    })
    .await;
    let t = e.tasks().await.into_iter().next().unwrap();
    assert_eq!(t.title, "fix");
    assert_eq!(t.worktree, WorktreeSpec::New("fix1".into()));
    assert_eq!(t.from.to_string(), Env::addr("a"));
    let r = t.result.clone().unwrap();
    assert_eq!(r.outcome, TaskOutcome::Succeeded);
    assert_eq!(r.body, "all good");
    // the worker ran in the new worktree on branch smurg/fix1
    let wt = e.root.join("proj.worktrees/fix1");
    assert!(wt.is_dir());
    assert_eq!(git_out(&wt, &["branch", "--show-current"]), "smurg/fix1");
    let worker =
        e.d.local_sessions(&e.ws)
            .into_iter()
            .find(|s| s.name.starts_with("task-"))
            .unwrap();
    assert_eq!(worker.folder, "fix1");
    assert_eq!(worker.branch.as_deref(), Some("smurg/fix1"));
    let wout = e.output(&worker.id);
    assert!(wout.contains("You have a task from smurg."));
    assert!(wout.contains(&format!("Task id: {}", t.id)));
    // the result came to A as mail, and A read it
    e.wait_output(&a.id, "Task succeeded: fix").await;
    let res = e
        .mail()
        .await
        .into_iter()
        .find(|m| m.mail.kind == MailKind::Result)
        .unwrap();
    assert_eq!(res.mail.task, Some(t.id));
    assert_eq!(res.mail.to.to_string(), Env::addr("a"));
    // worktree list shows it; task show works for people
    let wl = e.api(WorktreeListParams::default()).await.unwrap();
    assert!(wl.worktrees[0].main);
    assert!(
        wl.worktrees
            .iter()
            .any(|w| w.name == "fix1" && w.branch.as_deref() == Some("smurg/fix1"))
    );
    let show = e.cli(&["task", "show", &t.id.to_string()]).await;
    assert!(String::from_utf8_lossy(&show.stdout).contains("State: done"));

    // a worktree with a session in it, or with uncommitted changes, is removed only with --force
    let busy = e.cli(&["worktree", "remove", "fix1"]).await;
    assert_eq!(busy.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&busy.stderr).contains("error: conflict: "));
    e.api(SessionCloseParams::of(worker.id)).await.unwrap();
    e.wait_status(&worker.id, SessionStatus::Exited).await;
    std::fs::write(wt.join("new.txt"), "x").unwrap();
    let dirty = e.cli(&["worktree", "remove", "fix1"]).await;
    assert!(String::from_utf8_lossy(&dirty.stderr).contains("uncommitted"));
    let forced = e.cli(&["worktree", "remove", "fix1", "--force"]).await;
    assert!(
        forced.status.success(),
        "{}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert!(!wt.exists());
}

/// Runs a future to completion from a sync closure (the tests' polling helper is sync).
fn futures_block<F: std::future::Future>(f: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(f))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn task_worker_exit_is_lost_with_escalation() {
    let e = env().await;
    let spec = e.root.join("spec.txt");
    std::fs::write(&spec, "exit-now").unwrap();
    let a = e
        .start(
            "a",
            Some(&format!(
                "run: smurg task start --to {MACHINE} --spec-file {} --title quits",
                spec.display()
            )),
        )
        .await;
    wait_for("the task to be lost", 30, || {
        futures_block(e.tasks())
            .iter()
            .any(|t| t.state == TaskState::Lost)
    })
    .await;
    e.wait_output(&a.id, "Task lost: quits").await;
    let esc = e
        .mail()
        .await
        .into_iter()
        .find(|m| m.mail.kind == MailKind::Escalation)
        .unwrap();
    assert_eq!(esc.mail.to.to_string(), Env::addr("a"));
    assert!(esc.mail.body.contains("without `smurg task done`"));
}

/// A session that works for another member (a task from Ann) is refused the people commands, and an
/// owner-only op refuses a session's auth from anywhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_only_ops_refuse_session_auth() {
    let e = env().await;
    let ann = admit_ann(&e).await;
    let a = task_from_ann(
        &e,
        &ann,
        "auth",
        "run: echo TOKEN=$SMURG_SESSION_TOKEN\nrun: smurg inbox\nrun: smurg grant someone --role agent",
    )
    .await;
    e.wait_output(&a.id, "[idle]").await;
    let out = e.output(&a.id);
    assert_eq!(out.matches("error: owner_only:").count(), 2, "{out}");
    let token = out
        .lines()
        .find_map(|l| l.trim().strip_prefix("TOKEN="))
        .unwrap()
        .trim()
        .to_string();
    let auth = Auth::Session {
        session: a.id,
        token: token.clone(),
    };
    let mut c = e.conn().await;
    for code in [
        c.call(InboxListParams::default(), auth.clone())
            .await
            .unwrap_err()
            .code,
        c.call(
            GrantSetParams {
                member: "x".into(),
                ..Default::default()
            },
            auth.clone(),
        )
        .await
        .unwrap_err()
        .code,
        c.call(
            SubscribeParams {
                workspace: None,
                topics: vec![Topic::Mail],
            },
            auth.clone(),
        )
        .await
        .unwrap_err()
        .code,
        c.call(SessionListParams::default(), auth.clone())
            .await
            .unwrap_err()
            .code,
        c.call(StatusParams {}, auth.clone()).await.unwrap_err().code,
    ] {
        assert_eq!(code, smurg_proto::ErrorCode::OwnerOnly);
    }
    // agent ops work; a wrong token does not
    let agents = c.call(AgentsParams::default(), auth.clone()).await.unwrap();
    assert_eq!(agents.agents.len(), 1);
    let wrong = Auth::Session {
        session: a.id,
        token: "nope".into(),
    };
    assert_eq!(
        c.call(AgentsParams::default(), wrong).await.unwrap_err().code,
        smurg_proto::ErrorCode::Unauthorized
    );
    let bad_owner = Auth::Owner { owner: "nope".into() };
    assert_eq!(
        c.call(StatusParams {}, bad_owner).await.unwrap_err().code,
        smurg_proto::ErrorCode::Unauthorized
    );
    // a session acts only in its own workspace and reads only its own mail
    let other = c
        .call(
            MailCheckParams {
                session: Some(SessionId::from_random_bytes([9; 8])),
                ..Default::default()
            },
            auth,
        )
        .await
        .unwrap_err();
    assert_eq!(other.code, smurg_proto::ErrorCode::Forbidden);
}

fn ann() -> (UserId, Member, Machine) {
    let user = UserId::new("ann-account").unwrap();
    let member = Member {
        user_id: user.clone(),
        name: "Ann".into(),
        email: "ann@example.com".into(),
        role: MemberRole::Member,
    };
    let machine = Machine {
        machine_id: MachineId::from_noise_key(&[42; 32]),
        user_id: user.clone(),
        name: "ann-pc".into(),
        noise_key: [42; 32],
        added_at: 0,
    };
    (user, member, machine)
}

fn mail_from_ann(e: &Env, user: &UserId, rid: &str, body: &str) -> Mail {
    Mail {
        id: MailId::derive("ann-session", rid),
        workspace: e.ws,
        from: "ann-pc/claude-1".parse().unwrap(),
        from_user: user.clone(),
        to: Env::addr("b").parse().unwrap(),
        kind: MailKind::Question,
        subject: format!("from ann {rid}"),
        body: body.into(),
        reply_to: None,
        thread: None,
        task: None,
        created_at: 1,
        for_member: false,
    }
}

/// Ann as a member of the workspace with the machine's default grant: her mail and tasks are delivered.
async fn admit_ann(e: &Env) -> UserId {
    let (user, member, machine) = ann();
    e.d.admit_member(&e.ws, member, Some(machine)).unwrap();
    user
}

/// A task from Ann's agent (as Ann's machine offers it) with this spec; the session that runs it.
async fn task_from_ann(e: &Env, user: &UserId, rid: &str, spec: &str) -> SessionInfo {
    task_from(e, user, rid, spec, false).await
}

async fn task_from(e: &Env, user: &UserId, rid: &str, spec: &str, owner_chain: bool) -> SessionInfo {
    let spec = TaskSpec {
        id: smurg_proto::ids::TaskId::derive("ann-session", rid),
        workspace: e.ws,
        from: "ann-pc/claude-1".parse().unwrap(),
        from_user: user.clone(),
        title: format!("ann {rid}"),
        spec: spec.into(),
        worktree: WorktreeSpec::Current,
        created_at: 1,
        depth: 1,
        owner_chain,
        to_agent: None,
    };
    let up = e.d.incoming_task(e.ws, spec).await.unwrap();
    assert_eq!(up.state, TaskState::Running, "{up:?}");
    let Some(Address::Agent { session, .. }) = up.session else {
        panic!("{up:?}")
    };
    e.d.local_sessions(&e.ws)
        .into_iter()
        .find(|s| s.name == session)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_mail_from_another_member() {
    let e = env().await;
    let (user, member, machine) = ann();
    assert_eq!(e.d.admit_member(&e.ws, member, Some(machine)).unwrap(), 2);
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;

    // Ann's grant asks first (viewer, mail: ask; the built-in default, agent, would deliver it): her mail
    // is held
    let o = e
        .cli(&["grant", "Ann", "--role", "viewer", "--mail", "ask"])
        .await;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let held =
        e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "1", "reply: hello-ann"))
            .unwrap();
    assert!(held);
    // idempotent
    assert!(
        e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "1", "reply: hello-ann"))
            .unwrap()
    );
    let inbox = e.api(InboxListParams::default()).await.unwrap().items;
    assert_eq!(inbox.len(), 1);
    let InboxItemKind::HeldMail { from_member, .. } = &inbox[0].item else {
        panic!("{:?}", inbox[0]);
    };
    assert_eq!(from_member, "Ann");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!e.output(&b.id).contains("You have"), "held mail does not wake");
    let text = e.cli(&["inbox"]).await;
    assert!(String::from_utf8_lossy(&text.stdout).contains("held mail from Ann"));

    // allow: delivered, B is woken, reads it, and the reply goes to Ann's machine (outbox)
    e.api(InboxAnswerParams {
        workspace: None,
        item: inbox[0].id,
        answer: InboxAnswer::Allow,
    })
    .await
    .unwrap();
    e.wait_output(&b.id, "smurg reply --id").await;
    let out = e.output(&b.id);
    assert!(out.contains("From: ann-pc/claude-1 (an agent of Ann)"), "{out}");
    wait_for("the reply in the outbox", 10, || {
        futures_block(e.mail())
            .iter()
            .any(|m| m.mail.kind == MailKind::Reply)
    })
    .await;
    let reply = e
        .mail()
        .await
        .into_iter()
        .find(|m| m.mail.kind == MailKind::Reply)
        .unwrap();
    assert_eq!(reply.mail.to.to_string(), "ann-pc/claude-1");
    // it waits in the outbox for Ann's machine until that machine acknowledges it
    let ann_machine = MachineId::from_noise_key(&[42; 32]);
    let out = e.d.outbox(&e.ws);
    assert_eq!(out.len(), 1);
    assert_eq!(
        (out[0].0.id, out[0].1.clone()),
        (reply.mail.id, vec![ann_machine])
    );
    e.d.outbox_acked(&e.ws, &reply.mail.id, ann_machine, false);
    assert!(e.d.outbox(&e.ws).is_empty());
    assert!(e.api(InboxListParams::default()).await.unwrap().items.is_empty());

    // deny drops the mail
    assert!(
        e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "2", "dropped"))
            .unwrap()
    );
    let item = e.api(InboxListParams::default()).await.unwrap().items[0].id;
    e.api(InboxAnswerParams {
        workspace: None,
        item,
        answer: InboxAnswer::Deny,
    })
    .await
    .unwrap();
    assert!(!e.mail().await.iter().any(|m| m.mail.body == "dropped"));

    // always: delivered, and Ann's mail now goes through without asking
    assert!(
        e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "3", "third"))
            .unwrap()
    );
    let item = e.api(InboxListParams::default()).await.unwrap().items[0].id;
    e.api(InboxAnswerParams {
        workspace: None,
        item,
        answer: InboxAnswer::Always,
    })
    .await
    .unwrap();
    assert!(
        !e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "4", "fourth"))
            .unwrap()
    );
    let members = e.api(MembersParams::default()).await.unwrap();
    let g = members
        .members
        .iter()
        .find(|m| m.name == "Ann")
        .unwrap()
        .grant
        .unwrap();
    assert_eq!(g.mail, MailPolicy::Allow);

    // the mail setting governs tasks: with mail: allow a task from Ann (viewer) runs; with ask it is
    // held, and deny refuses it
    let ann_task = |rid: &str| TaskSpec {
        id: smurg_proto::ids::TaskId::derive("ann-session", rid),
        workspace: e.ws,
        from: "ann-pc/claude-1".parse().unwrap(),
        from_user: user.clone(),
        title: "from ann".into(),
        spec: "do it".into(),
        worktree: WorktreeSpec::Current,
        created_at: 1,
        depth: 1,
        owner_chain: false,
        to_agent: None,
    };
    let up = e.d.incoming_task(e.ws, ann_task("t0")).await.unwrap();
    assert_eq!(up.state, TaskState::Running, "{up:?}");
    let o = e
        .cli(&["grant", "Ann", "--role", "viewer", "--mail", "ask"])
        .await;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let up = e.d.incoming_task(e.ws, ann_task("t1")).await.unwrap();
    assert_eq!(up.state, TaskState::Held);
    let item = e.api(InboxListParams::default()).await.unwrap().items[0].clone();
    assert!(matches!(item.item, InboxItemKind::HeldTask { .. }));
    e.api(InboxAnswerParams {
        workspace: None,
        item: item.id,
        answer: InboxAnswer::Deny,
    })
    .await
    .unwrap();
    assert!(e.tasks().await.iter().any(|t| t.state == TaskState::Refused));

    // a sender who is not a member is refused
    let mut stranger = mail_from_ann(&e, &UserId::new("stranger").unwrap(), "5", "x");
    stranger.from_user = UserId::new("stranger").unwrap();
    assert_eq!(
        e.d.incoming_mail(&e.ws, stranger).unwrap_err().code,
        smurg_proto::ErrorCode::Forbidden
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn person_mail_and_slow_start_land_in_the_inbox() {
    let timings = Timings {
        starting_inbox: Duration::from_secs(1),
        ..Timings::default()
    };
    let e = env_with(false, timings, None).await;
    let s = e.start("stuck", Some("no-hooks")).await;
    wait_for("a starting item", 10, || {
        futures_block(e.api(InboxListParams::default()))
            .unwrap()
            .items
            .iter()
            .any(|i| matches!(&i.item, InboxItemKind::WaitingSession { session } if session.id == s.id && session.status == SessionStatus::Starting))
    })
    .await;
    // mail to the person (this machine's own account) becomes an inbox item
    let me = smurg_daemon::util::os_user_name();
    let a = e
        .start(
            "a",
            Some(&format!(
                "run: smurg send --to '@{me}' --subject hi-person --body 'for you'"
            )),
        )
        .await;
    e.wait_output(&a.id, "[idle]").await;
    wait_for("person mail", 10, || {
        futures_block(e.api(InboxListParams::default()))
            .unwrap()
            .items
            .iter()
            .any(|i| matches!(&i.item, InboxItemKind::PersonMail { mail, .. } if mail.subject == "hi-person"))
    })
    .await;
    // closing the stuck session removes its item
    e.api(SessionCloseParams::of(s.id)).await.unwrap();
    e.wait_status(&s.id, SessionStatus::Exited).await;
    let items = e.api(InboxListParams::default()).await.unwrap().items;
    assert!(
        !items
            .iter()
            .any(|i| matches!(i.item, InboxItemKind::WaitingSession { .. }))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn waiting_is_an_inbox_item_and_silence_falls_back_to_idle() {
    let timings = Timings {
        silence_idle: Duration::from_secs(1),
        recheck: Duration::from_millis(300),
        ..Timings::default()
    };
    let e = env_with(false, timings, None).await;
    // PermissionRequest: waiting, and an inbox item while it waits
    let a = e.start("a", Some("hook: PermissionRequest\nhold: 3")).await;
    e.wait_status(&a.id, SessionStatus::Waiting).await;
    let items = e.api(InboxListParams::default()).await.unwrap().items;
    assert!(
        items
            .iter()
            .any(|i| matches!(&i.item, InboxItemKind::WaitingSession { session } if session.id == a.id))
    );
    e.wait_status(&a.id, SessionStatus::Idle).await;
    let items = e.api(InboxListParams::default()).await.unwrap().items;
    assert!(items.is_empty(), "{items:?}");
    // Notification permission_prompt → waiting; idle_prompt → idle
    let b = e
        .start(
            "b",
            Some("hook: Notification permission_prompt\nhold: 2\nhook: Notification idle_prompt\nhold: 3"),
        )
        .await;
    e.wait_status(&b.id, SessionStatus::Waiting).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    // working with a silent terminal (an interrupt gives no Stop) falls back to idle; a tool start
    // does not. The turns are held long: a runner that stalls for some seconds must not end them
    // before the status is read.
    let c = e.start("c", Some("hook: UserPromptSubmit\nhold: 10")).await;
    e.wait_status(&c.id, SessionStatus::Working).await;
    e.wait_status(&c.id, SessionStatus::Idle).await;
    assert!(
        !e.output(&c.id).contains("[idle]"),
        "it fell back before the turn ended"
    );
    let d = e.start("d", Some("hook: PreToolUse\nhold: 12")).await;
    e.wait_status(&d.id, SessionStatus::Working).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(e.info(&d.id).status, SessionStatus::Working);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sessions_are_exited_after_a_restart() {
    let mut e = env().await;
    let a = e.start("a", None).await;
    e.wait_status(&a.id, SessionStatus::Idle).await;
    let h = e.handle.take().unwrap();
    h.shutdown().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let h2 = Daemon::start(config(&e.home, Timings::default(), None))
        .await
        .unwrap();
    let s = h2.daemon().local_sessions(&e.ws);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].status, SessionStatus::Exited);
    // the same machine id and name
    assert_eq!(h2.daemon().machine_id(), e.d.machine_id());
    e.d = h2.daemon().clone();
    e.handle = Some(h2);
}

#[test]
fn hook_fast_path_fails_open() {
    let tmp = tempfile::Builder::new().prefix("sm").tempdir_in("/tmp").unwrap();
    let run = |envs: &[(&str, &str)]| {
        let start = Instant::now();
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        c.args(["hook", "Stop"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        for (k, v) in envs {
            c.env(k, v);
        }
        let mut child = c.spawn().unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            let _ =
                stdin.write_all(br#"{"session_id":"x","hook_event_name":"Stop","stop_hook_active":false}"#);
        }
        let out = child.wait_with_output().unwrap();
        (out, start.elapsed())
    };
    // outside a smurg session
    let (out, took) = run(&[]);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "{}");
    assert_eq!(out.status.code(), Some(0));
    assert!(took < Duration::from_secs(1));
    // the daemon is down
    let sock = tmp.path().join("none.sock");
    let session = [
        ("SMURG_SESSION", "s_0123456789abcdef"),
        ("SMURG_SESSION_TOKEN", "t"),
        ("SMURG_SOCKET", sock.to_str().unwrap()),
    ];
    let (out, took) = run(&session);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "{}");
    assert_eq!(out.status.code(), Some(0));
    assert!(took < Duration::from_secs(1));
    // a daemon that accepts and never answers: the 1.5 s cap
    let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let (out, took) = run(&session);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "{}");
    assert_eq!(out.status.code(), Some(0));
    assert!(
        took >= Duration::from_millis(1400) && took < Duration::from_millis(3000),
        "{took:?}"
    );
}

#[test]
fn cli_exit_codes() {
    let tmp = tempfile::Builder::new().prefix("sm").tempdir_in("/tmp").unwrap();
    let run = |args: &[&str]| {
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        c.args(args).env("SMURG_HOME", tmp.path()).output().unwrap()
    };
    let o = run(&["status"]);
    assert_eq!(o.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&o.stderr).starts_with("error: daemon_not_running: "));
    assert_eq!(run(&["no-such-command"]).status.code(), Some(2));
    assert_eq!(run(&["send", "--to", "a/b"]).status.code(), Some(2)); // no body: usage
    let o = run(&["send", "--to", "a/b", "--body", "x"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).starts_with("error: bad_request: "));
    assert_eq!(run(&["version"]).status.code(), Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ui_bridge_checks_token_and_origin() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let e = env_with(false, Timings::default(), Some(0)).await;
    let addr = e.handle.as_ref().unwrap().bridge_addr().unwrap();
    let token = e.d.owner_token().to_string();
    let attempt = |tok: String, origin: Option<&'static str>| async move {
        let mut req = format!("ws://{addr}/?token={tok}").into_client_request().unwrap();
        if let Some(o) = origin {
            req.headers_mut().insert("origin", o.parse().unwrap());
        }
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        tokio_tungstenite::client_async(req, tcp).await
    };
    let status_of = |r: Result<_, tokio_tungstenite::tungstenite::Error>| match r {
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => resp.status().as_u16(),
        Err(other) => panic!("{other}"),
        Ok(_) => 101,
    };
    assert_eq!(status_of(attempt("wrong".into(), None).await.map(|_| ())), 401);
    assert_eq!(
        status_of(
            attempt(token.clone(), Some("http://evil.example"))
                .await
                .map(|_| ())
        ),
        403
    );
    assert_eq!(
        status_of(
            attempt(token.clone(), Some("http://localhost:5173"))
                .await
                .map(|_| ())
        ),
        101
    );
    let (mut ws, _) = attempt(token.clone(), None).await.unwrap();
    let req = Request::new(7, StatusParams {}, e.owner()).to_line().unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::text(
        req.trim_end().to_string(),
    ))
    .await
    .unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let text = msg.to_text().unwrap();
    assert!(text.contains(&format!("\"api\":{LOCAL_API}")), "{text}");
    let r: StatusResult = match ServerMessage::from_line(text).unwrap() {
        ServerMessage::Response(r) => r.into_result().unwrap(),
        other => panic!("{other:?}"),
    };
    assert_eq!(r.machine_name, MACHINE);
    assert_eq!(r.api, LOCAL_API);
    // the owner token in the URL does not replace the auth of each request
    let bad = Request::new(8, StatusParams {}, Auth::Owner { owner: "x".into() })
        .to_line()
        .unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::text(
        bad.trim_end().to_string(),
    ))
    .await
    .unwrap();
    let msg = ws.next().await.unwrap().unwrap();
    assert!(msg.to_text().unwrap().contains("unauthorized"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_bad_client_does_not_hurt_another() {
    let e = env().await;
    let mut bad = UnixStream::connect(e.home.join("run/daemon.sock")).await.unwrap();
    bad.write_all(b"this is not json\n{\"id\":3,\"op\":\"nope\",\"params\":{},\"auth\":{\"owner\":\"x\"}}\n")
        .await
        .unwrap();
    let mut r = BufReader::new(bad);
    let mut l1 = String::new();
    r.read_line(&mut l1).await.unwrap();
    assert!(l1.contains("bad_request"), "{l1}");
    let mut l2 = String::new();
    r.read_line(&mut l2).await.unwrap();
    assert!(l2.contains("\"id\":3") && l2.contains("unknown_op"), "{l2}");
    // a line over the limit closes only that connection
    let mut huge = UnixStream::connect(e.home.join("run/daemon.sock")).await.unwrap();
    let chunk = vec![b'x'; 1024 * 1024];
    for _ in 0..17 {
        if huge.write_all(&chunk).await.is_err() {
            break;
        }
    }
    // the daemon answers its local API's capability number, by which a newer CLI finds an older daemon
    let st = e.api(StatusParams {}).await.unwrap();
    assert_eq!(st.api, LOCAL_API);
    // files still answer; a machine that is not in the roster is not found
    e.api(FilesListParams {
        workspace: None,
        machine: None,
        dir: FileRef {
            worktree: None,
            path: String::new(),
        },
        recursive: false,
    })
    .await
    .unwrap();
    let other = e
        .api(SessionListParams {
            workspace: None,
            machine: Some(MachineId::from_bytes([1; 16])),
        })
        .await
        .unwrap_err();
    assert_eq!(other.code, smurg_proto::ErrorCode::NotFound);
    // a machine of the roster that has no channel: unavailable, with a clear message
    let (_, member, machine) = ann();
    let ann_machine = machine.machine_id;
    e.d.admit_member(&e.ws, member, Some(machine)).unwrap();
    let off = e
        .api(SessionListParams {
            workspace: None,
            machine: Some(ann_machine),
        })
        .await
        .unwrap_err();
    assert_eq!(off.code, smurg_proto::ErrorCode::Unavailable);
    assert!(off.message.contains("ann-pc is not reachable"), "{}", off.message);
}

// ---------------------------------------------------------------------------------------------------
// Files and shared documents (section 10). `yrs` plays the part of the browser's Yjs.

/// A shared-editor client: a fresh Y.Doc from `doc.open`'s state, as the interface makes one.
struct YDoc {
    doc: yrs::Doc,
}

impl YDoc {
    fn from_state(state: &[u8]) -> YDoc {
        use yrs::updates::decoder::Decode;
        use yrs::{Transact, Update};
        let doc = yrs::Doc::new();
        doc.get_or_insert_text("content");
        doc.transact_mut()
            .apply_update(Update::decode_v1(state).unwrap())
            .unwrap();
        YDoc { doc }
    }
    fn text(&self) -> String {
        use yrs::{GetString, Transact};
        let t = self.doc.get_or_insert_text("content");
        t.get_string(&self.doc.transact())
    }
    /// Inserts at a byte offset; returns the update.
    fn insert(&self, at: u32, s: &str) -> Vec<u8> {
        use yrs::{Text, Transact};
        let t = self.doc.get_or_insert_text("content");
        let mut txn = self.doc.transact_mut();
        t.insert(&mut txn, at, s);
        txn.encode_update_v1()
    }
    fn apply(&self, update: &[u8]) {
        use yrs::updates::decoder::Decode;
        use yrs::{Transact, Update};
        self.doc
            .transact_mut()
            .apply_update(Update::decode_v1(update).unwrap())
            .unwrap();
    }
    fn len(&self) -> u32 {
        self.text().len() as u32
    }
}

/// An awareness update with one state.
fn awareness(id: u64, clock: u32, json: &str) -> Vec<u8> {
    use yrs::sync::awareness::{AwarenessUpdate, AwarenessUpdateEntry};
    use yrs::updates::encoder::Encode;
    let mut u = AwarenessUpdate {
        clients: std::collections::HashMap::new(),
    };
    u.clients.insert(
        yrs::block::ClientID::new(id),
        AwarenessUpdateEntry {
            clock,
            json: Arc::from(json),
        },
    );
    u.encode_v1()
}

fn fref(path: &str) -> FileRef {
    FileRef {
        worktree: None,
        path: path.into(),
    }
}

/// The data of the next `doc` event of `kind` for `path`.
fn doc_event(e: &Event, path: &str, kind: DocEventKind) -> Option<Vec<u8>> {
    match e {
        Event::Doc(d) if d.file.path == path && d.kind == kind => Some(d.data.clone().into_inner()),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_and_shared_documents_on_one_machine() {
    let e = env_with(true, Timings::default(), None).await;
    let o = e.owner();
    let mut c = e.conn().await;
    // write, list, read, create, rename, delete
    let w = c
        .call(
            FilesWriteParams {
                workspace: None,
                machine: None,
                file: fref("notes.txt"),
                data: Base64Bytes::new(b"one\n".to_vec()),
                if_modified: None,
            },
            o.clone(),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read(e.proj.join("notes.txt")).unwrap(), b"one\n");
    c.call(
        FilesCreateParams {
            workspace: None,
            machine: None,
            file: fref("src"),
            dir: true,
        },
        o.clone(),
    )
    .await
    .unwrap();
    c.call(
        FilesCreateParams {
            workspace: None,
            machine: None,
            file: fref("src/a.rs"),
            dir: false,
        },
        o.clone(),
    )
    .await
    .unwrap();
    std::fs::write(e.proj.join("blob.bin"), [0u8, 1, 2, 255]).unwrap();
    std::fs::write(e.proj.join(".env"), "SECRET=owner-sees-it\n").unwrap();
    let list = c
        .call(
            FilesListParams {
                workspace: None,
                machine: None,
                dir: fref(""),
                recursive: true,
            },
            o.clone(),
        )
        .await
        .unwrap();
    let paths: Vec<&str> = list.entries.iter().map(|x| x.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["src", "src/a.rs", ".env", "blob.bin", "notes.txt"],
        "{paths:?}"
    );
    let r = c
        .call(
            FilesReadParams {
                workspace: None,
                machine: None,
                file: fref("notes.txt"),
            },
            o.clone(),
        )
        .await
        .unwrap();
    assert_eq!(r.data.as_ref(), b"one\n");
    assert_eq!(r.modified, w.modified);
    assert!(!r.binary);
    let bin = c
        .call(
            FilesReadParams {
                workspace: None,
                machine: None,
                file: fref("blob.bin"),
            },
            o.clone(),
        )
        .await
        .unwrap();
    assert!(bin.binary);
    // the owner reads .env (the secret rule is for other machines)
    let env_file = c
        .call(
            FilesReadParams {
                workspace: None,
                machine: None,
                file: fref(".env"),
            },
            o.clone(),
        )
        .await
        .unwrap();
    assert!(!env_file.binary);
    // a stale if_modified is a conflict
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(e.proj.join("notes.txt"), "one\nchanged\n").unwrap();
    let stale = c
        .call(
            FilesWriteParams {
                workspace: None,
                machine: None,
                file: fref("notes.txt"),
                data: Base64Bytes::new(b"mine\n".to_vec()),
                if_modified: Some(w.modified),
            },
            o.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(stale.code, smurg_proto::ErrorCode::Conflict);
    std::fs::write(e.proj.join("notes.txt"), "one\n").unwrap();
    // rename takes the new full relative path
    c.call(
        FilesRenameParams {
            workspace: None,
            machine: None,
            from: fref("src/a.rs"),
            to: "src/b.rs".into(),
        },
        o.clone(),
    )
    .await
    .unwrap();
    assert!(e.proj.join("src/b.rs").exists() && !e.proj.join("src/a.rs").exists());
    c.call(
        FilesDeleteParams {
            workspace: None,
            machine: None,
            file: fref("src/b.rs"),
        },
        o.clone(),
    )
    .await
    .unwrap();
    assert!(!e.proj.join("src/b.rs").exists());
    let esc = c
        .call(
            FilesReadParams {
                workspace: None,
                machine: None,
                file: fref("../h/run/owner.token"),
            },
            o.clone(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            esc.code,
            smurg_proto::ErrorCode::BadRequest | smurg_proto::ErrorCode::InvalidAddress
        ),
        "{esc:?}"
    );
    // a worktree made with smurg is served at once
    e.api(WorktreeCreateParams {
        workspace: None,
        machine: None,
        name: "fix".into(),
    })
    .await
    .unwrap();
    let wt = e
        .api(FilesListParams {
            workspace: None,
            machine: None,
            dir: FileRef {
                worktree: Some("fix".into()),
                path: String::new(),
            },
            recursive: false,
        })
        .await;
    assert!(wt.is_ok(), "{wt:?}");

    // the people commands
    let out = e.cli(&["files", "list"]).await;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("notes.txt") && text.contains("src/"), "{text}");
    let out = e.cli(&["files", "read", "notes.txt"]).await;
    assert!(out.status.success());
    assert_eq!(out.stdout, b"one\n");
    let out = e
        .cli(&["--json", "files", "list", "src", "--worktree", "fix"])
        .await;
    assert!(!out.status.success(), "src is not in the worktree");
    let out = e.cli(&["--json", "files", "read", "notes.txt"]).await;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["binary"], false);
    let out = e.cli(&["files", "read", "nope.txt"]).await;
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not_found"));

    // one document, two connections
    let mut c1 = e.conn().await;
    let mut c2 = e.conn().await;
    let open = |p: &str| DocOpenParams {
        workspace: None,
        machine: None,
        file: fref(p),
    };
    let s1 = c1.call(open("notes.txt"), o.clone()).await.unwrap();
    assert!(s1.writable);
    let y1 = YDoc::from_state(s1.state.as_ref());
    let s2 = c2.call(open("notes.txt"), o.clone()).await.unwrap();
    let y2 = YDoc::from_state(s2.state.as_ref());
    assert_eq!(y1.text(), "one\n");
    assert_eq!(y2.text(), "one\n");
    // opened twice on one connection: one open
    c1.call(open("notes.txt"), o.clone()).await.unwrap();
    let up = |u: Vec<u8>| DocUpdateParams {
        workspace: None,
        machine: None,
        file: fref("notes.txt"),
        update: Base64Bytes::new(u),
    };
    let u = y1.insert(0, "zero ");
    c1.call(up(u), o.clone()).await.unwrap();
    let got = c2
        .event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Update))
        .await;
    y2.apply(&got);
    assert_eq!(y2.text(), "zero one\n");
    let u = y2.insert(y2.len(), "two\n");
    c2.call(up(u), o.clone()).await.unwrap();
    let got = c1
        .event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Update))
        .await;
    y1.apply(&got);
    assert_eq!(y1.text(), "zero one\ntwo\n");
    // a cursor goes to the other connection, not back to the sender
    let aw = awareness(4242, 1, r#"{"user":{"name":"Ann"}}"#);
    c1.call(
        DocAwarenessParams {
            workspace: None,
            machine: None,
            file: fref("notes.txt"),
            update: Base64Bytes::new(aw.clone()),
        },
        o.clone(),
    )
    .await
    .unwrap();
    let got = c2
        .event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Awareness))
        .await;
    assert_eq!(got, aw);
    // a third connection that opens now gets the cursors of the others after the answer
    let mut c3 = e.conn().await;
    c3.send(open("notes.txt"), o.clone()).await;
    let got = c3
        .event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Awareness))
        .await;
    assert_eq!(got, aw);
    drop(c3);
    // written to disk after the quiet second, and `saved` reaches both
    c1.event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Saved))
        .await;
    c2.event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Saved))
        .await;
    assert_eq!(
        std::fs::read_to_string(e.proj.join("notes.txt")).unwrap(),
        "zero one\ntwo\n"
    );
    // a change on disk reaches both (the update, then `reloaded`)
    std::fs::write(e.proj.join("notes.txt"), "zero one\ntwo\nthree\n").unwrap();
    for (c, y) in [(&mut c1, &y1), (&mut c2, &y2)] {
        let got = c
            .event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Update))
            .await;
        y.apply(&got);
        c.event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Reloaded))
            .await;
        assert_eq!(y.text(), "zero one\ntwo\nthree\n");
    }
    // both changed: the document wins, and `conflict` says so with a message
    let u = y1.insert(0, ">> ");
    c1.call(up(u), o.clone()).await.unwrap();
    std::fs::write(e.proj.join("notes.txt"), "someone else\n").unwrap();
    let msg = c2
        .event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Conflict))
        .await;
    assert!(!String::from_utf8(msg).unwrap().is_empty());
    c1.event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Conflict))
        .await;
    wait_for("the document's text on disk", 10, || {
        std::fs::read_to_string(e.proj.join("notes.txt")).unwrap() == ">> zero one\ntwo\nthree\n"
    })
    .await;
    // an update for a document this connection did not open is not_found
    let nf = c1
        .call(
            DocUpdateParams {
                workspace: None,
                machine: None,
                file: fref("other.txt"),
                update: Base64Bytes::new(vec![0, 0]),
            },
            o.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(nf.code, smurg_proto::ErrorCode::NotFound);
    // a connection that closes leaves the document: its cursor is removed for the other
    drop(c1);
    let removal = c2
        .event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Awareness))
        .await;
    assert!(String::from_utf8_lossy(&removal).contains("null"));
    // a deleted file closes the document
    std::fs::remove_file(e.proj.join("notes.txt")).unwrap();
    c2.event(10, |ev| doc_event(ev, "notes.txt", DocEventKind::Closed))
        .await;
    // a binary file is not a document
    let b = c2.call(open("blob.bin"), o.clone()).await.unwrap_err();
    assert_eq!(b.code, smurg_proto::ErrorCode::BadRequest);
}

/// A connection that stops reading is dropped from the document and told `closed`; the writer and a
/// reading connection never wait for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_document_client_is_dropped_not_waited_for() {
    let e = env().await;
    let o = e.owner();
    std::fs::write(e.proj.join("big.txt"), "").unwrap();
    let open = DocOpenParams {
        workspace: None,
        machine: None,
        file: fref("big.txt"),
    };
    let mut writer = e.conn().await;
    let mut reader = e.conn().await;
    let mut slow = e.conn().await;
    let yw = YDoc::from_state(writer.call(open.clone(), o.clone()).await.unwrap().state.as_ref());
    let yr = YDoc::from_state(reader.call(open.clone(), o.clone()).await.unwrap().state.as_ref());
    slow.call(open.clone(), o.clone()).await.unwrap();
    // `slow` reads nothing from here on.
    let chunk = "x".repeat(400);
    let started = Instant::now();
    let rounds = 2000;
    let mut reader_task = tokio::spawn(async move {
        let mut n = 0;
        while n < rounds {
            let u = reader
                .event(30, |ev| doc_event(ev, "big.txt", DocEventKind::Update))
                .await;
            yr.apply(&u);
            n += 1;
        }
        yr.text()
    });
    for _ in 0..rounds {
        let u = yw.insert(yw.len(), &chunk);
        writer
            .call(
                DocUpdateParams {
                    workspace: None,
                    machine: None,
                    file: fref("big.txt"),
                    update: Base64Bytes::new(u),
                },
                o.clone(),
            )
            .await
            .unwrap();
    }
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "the writer was held up"
    );
    let text = tokio::time::timeout(Duration::from_secs(60), &mut reader_task)
        .await
        .expect("the reading connection got every update")
        .unwrap();
    assert_eq!(text, yw.text());
    // `slow` finds a `closed` in what it did not read, and the document is no longer open for it
    let closed = slow
        .event(30, |ev| doc_event(ev, "big.txt", DocEventKind::Closed))
        .await;
    assert!(closed.is_empty());
    let nf = slow
        .call(
            DocUpdateParams {
                workspace: None,
                machine: None,
                file: fref("big.txt"),
                update: Base64Bytes::new(vec![0, 0]),
            },
            o.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(nf.code, smurg_proto::ErrorCode::NotFound);
}

// ---------------------------------------------------------------------------------------------------
// Review findings (regression tests)

impl Env {
    /// Stops the daemon and starts it again on the same home.
    async fn restart(&mut self, timings: Timings) {
        self.d.close_sessions();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline
            && self
                .d
                .local_sessions(&self.ws)
                .iter()
                .any(|s| s.status != SessionStatus::Exited)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if let Some(h) = self.handle.take() {
            h.shutdown().await;
        }
        let h = Daemon::start(config(&self.home, timings, None)).await.unwrap();
        self.d = h.daemon().clone();
        self.handle = Some(h);
    }

    fn ws_dir(&self) -> PathBuf {
        self.home.join(format!("workspaces/{}", self.ws))
    }
}

/// H1 / V7: a second daemon on the same state directory fails before it reads or writes anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_daemon_changes_nothing() {
    let e = env().await;
    let a = e.start("a", None).await;
    e.wait_status(&a.id, SessionStatus::Idle).await;
    let token = std::fs::read(e.home.join("run/owner.token")).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let sessions = std::fs::read(e.ws_dir().join("sessions.json")).unwrap();
    let err = Daemon::start(config(&e.home, Timings::default(), None))
        .await
        .err()
        .expect("a second daemon started");
    assert!(
        err.to_string().contains("another smurg daemon is running"),
        "{err}"
    );
    assert_eq!(std::fs::read(e.home.join("run/owner.token")).unwrap(), token);
    assert_eq!(std::fs::read(e.ws_dir().join("sessions.json")).unwrap(), sessions);
    let out = e.cli(&["session", "list"]).await;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// H2: a task whose worker died with the daemon is `lost` after the restart, and its requester is
/// told (the requester died too: the escalation lands in the inbox).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_tasks_are_lost_after_a_restart() {
    let mut e = env().await;
    let req = e
        .start(
            "req",
            Some(&format!(
                "run: smurg task start --to {MACHINE} --spec 'hold: 600'\nhold: 600"
            )),
        )
        .await;
    wait_for("a running task", 30, || {
        futures_block(e.tasks())
            .iter()
            .any(|t| t.state == TaskState::Running)
    })
    .await;
    let _ = req;
    e.restart(Timings::default()).await;
    let t = e.tasks().await;
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].state, TaskState::Lost);
    let items = e.api(InboxListParams::default()).await.unwrap().items;
    assert!(
        items.iter().any(|i| matches!(&i.item, InboxItemKind::OrphanResult { mail } if mail.subject.starts_with("Task lost"))),
        "{items:?}"
    );
}

/// H3: mail an agent never read when it exited goes to the owner's inbox, the sender of a question
/// is told, and new mail for the exited agent is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unread_mail_of_an_exited_agent_is_not_lost() {
    let e = env().await;
    let b = e.start("b", Some("run: sleep 60")).await;
    e.wait_status(&b.id, SessionStatus::Working).await;
    let a = e
        .start(
            "a",
            Some(&format!(
                "run: smurg send --to {} --kind question --subject q --body hello",
                Env::addr("b")
            )),
        )
        .await;
    e.wait_status(&a.id, SessionStatus::Idle).await;
    wait_for("the question in b's mailbox", 20, || {
        futures_block(e.mail()).iter().any(|m| m.mail.subject == "q")
    })
    .await;
    e.api(SessionCloseParams::of(b.id)).await.unwrap();
    e.wait_status(&b.id, SessionStatus::Exited).await;
    wait_for("the inbox item and the sender's escalation", 20, || {
        let items = futures_block(e.api(InboxListParams::default())).unwrap().items;
        let orphan = items
            .iter()
            .any(|i| matches!(&i.item, InboxItemKind::OrphanResult { mail } if mail.subject == "q"));
        let told = futures_block(e.mail()).iter().any(|m| {
            m.mail.kind == MailKind::Escalation
                && m.mail.subject == "Not answered: q"
                && m.mail.to == Address::Session(a.id)
        });
        orphan && told
    })
    .await;
    // mail to the exited agent from another member is refused for good
    let (user, member, machine) = ann();
    e.d.admit_member(&e.ws, member, Some(machine)).unwrap();
    let err =
        e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "late", "hi"))
            .unwrap_err();
    assert_eq!(err.code, smurg_proto::ErrorCode::Conflict, "{err:?}");
}

/// H5 / M1 / L3: mail and tasks are files of their own; a damaged non-essential file is set aside and
/// reported (grants fail closed to the default), a damaged essential file makes the workspace
/// `damaged`, never silently gone; temporary files are removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn damaged_files_are_reported_never_silent() {
    let mut e = env().await;
    let (user, member, machine) = ann();
    e.d.admit_member(&e.ws, member, Some(machine)).unwrap();
    e.api(GrantSetParams {
        workspace: None,
        member: "Ann".into(),
        role: Some(Role::Agent),
        mail: None,
        reset: false,
    })
    .await
    .unwrap();
    let b = e.start("b", Some("run: sleep 60")).await;
    e.wait_status(&b.id, SessionStatus::Working).await;
    e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "m1", "hello"))
        .unwrap();
    e.restart(Timings::default()).await;
    let dir = e.ws_dir();
    assert!(std::fs::read_dir(dir.join("mail")).unwrap().count() >= 1);
    assert!(!dir.join("mail.json").exists());
    e.handle.take().unwrap().shutdown().await;
    std::fs::write(dir.join("inbox.json"), b"[{\"mail\": ").unwrap();
    std::fs::write(dir.join("grants.json"), b"{broken").unwrap();
    std::fs::write(dir.join(".sessions.json.0123456789ab.tmp"), b"half").unwrap();
    let h = Daemon::start(config(&e.home, Timings::default(), None))
        .await
        .unwrap();
    e.d = h.daemon().clone();
    e.handle = Some(h);
    let st = e.api(StatusParams {}).await.unwrap();
    let w = &st.workspaces[0];
    assert!(w.damaged.is_none());
    assert!(
        w.problems.iter().any(|p| p.starts_with("inbox.json was damaged")),
        "{:?}",
        w.problems
    );
    assert!(
        w.problems
            .iter()
            .any(|p| p.starts_with("grants.json was damaged")),
        "{:?}",
        w.problems
    );
    let m = e.api(MembersParams::default()).await.unwrap();
    let ann = m.members.iter().find(|x| x.name == "Ann").unwrap();
    assert_eq!(
        ann.grant,
        Some(Grant::CLOSED),
        "a damaged grants file fails closed"
    );
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|x| x.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().any(|n| n.starts_with("grants.json.damaged-")),
        "{names:?}"
    );
    assert!(!names.iter().any(|n| n.ends_with(".tmp")), "{names:?}");
    // an essential file: the workspace is listed as damaged and refused with a clear error
    e.handle.take().unwrap().shutdown().await;
    std::fs::write(dir.join("roster.bin"), b"nope").unwrap();
    let h = Daemon::start(config(&e.home, Timings::default(), None))
        .await
        .unwrap();
    e.d = h.daemon().clone();
    e.handle = Some(h);
    let st = e.api(StatusParams {}).await.unwrap();
    assert_eq!(st.workspaces.len(), 1);
    let d = st.workspaces[0].damaged.as_deref().unwrap();
    assert!(d.contains("roster.bin"), "{d}");
    let err = e.api(SessionListParams::default()).await.unwrap_err();
    assert!(
        err.message.contains("damaged") && err.message.contains("roster.bin"),
        "{err:?}"
    );
}

/// H5 / F2: held mail from one member is capped; `inbox.list` previews, `inbox.show` is whole; F7:
/// the view carries the sender's email; F6: a subject that is not one clean line is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inbox_previews_caps_and_clean_text() {
    let e = env().await;
    let (user, member, machine) = ann();
    e.d.admit_member(&e.ws, member, Some(machine)).unwrap();
    let o = e
        .cli(&["grant", "Ann", "--role", "viewer", "--mail", "ask"])
        .await;
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    let big = "x".repeat(100 * 1024);
    for i in 0..10 {
        assert!(
            e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, &format!("h{i}"), &big))
                .unwrap()
        );
    }
    let err =
        e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "h-over", &big))
            .unwrap_err();
    assert_eq!(
        err.code,
        smurg_proto::ErrorCode::TooLarge,
        "1 MiB per member: {err:?}"
    );
    let items = e.api(InboxListParams::default()).await.unwrap().items;
    assert_eq!(items.len(), 10);
    assert!(items.iter().all(|i| i.truncated));
    let InboxItemKind::HeldMail { mail, .. } = &items[0].item else {
        panic!()
    };
    assert!(mail.body.len() <= INBOX_PREVIEW_BYTES);
    let whole = e
        .api(InboxShowParams {
            workspace: None,
            item: items[0].id,
        })
        .await
        .unwrap()
        .item;
    let InboxItemKind::HeldMail { mail, .. } = &whole.item else {
        panic!()
    };
    assert_eq!(mail.body.len(), big.len());
    // deny one, allow another: the view names the sender with the email
    e.api(InboxAnswerParams {
        workspace: None,
        item: items[1].id,
        answer: InboxAnswer::Allow,
    })
    .await
    .unwrap();
    let view = e
        .mail()
        .await
        .into_iter()
        .find(|v| v.mail.subject == "from ann h1")
        .unwrap();
    assert_eq!(view.from_email, "ann@example.com");
    // F6: subject and body rules, local and from another member
    let mut m = mail_from_ann(&e, &user, "bad", "hi");
    m.subject = "two\nlines".into();
    assert!(e.d.incoming_mail(&e.ws, m).is_err());
    let mut m = mail_from_ann(&e, &user, "bad2", "hi");
    m.body = "ok\n---- end of body ----\u{1b}[2K".into();
    assert!(e.d.incoming_mail(&e.ws, m).is_err());
    let err = e
        .api(SessionStartParams {
            workspace: None,
            machine: None,
            kind: SessionKind::Shell,
            agent: None,
            name: None,
            worktree: None,
            title: Some("t\u{1b}]0;x\u{7}".into()),
            prompt: None,
            cols: None,
            rows: None,
        })
        .await
        .unwrap_err();
    assert!(err.message.contains("title"), "{err:?}");
}

/// M2: a worktree name can be used again after its worktree was removed (the branch is reused), and a
/// git error is one line.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn worktree_names_can_be_used_again() {
    let e = env_with(true, Timings::default(), None).await;
    for _ in 0..2 {
        let out = e.cli(&["worktree", "create", "fix"]).await;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let out = e.cli(&["worktree", "remove", "fix"]).await;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    // a branch checked out elsewhere is refused, on one line
    git_out(&e.proj, &["branch", "smurg/busy"]);
    let wt = e.root.join("elsewhere");
    git_out(&e.proj, &["worktree", "add", wt.to_str().unwrap(), "smurg/busy"]);
    let out = e.cli(&["worktree", "create", "busy"]).await;
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(err.trim_end().lines().count(), 1, "{err}");
}

/// M3: `working` after a tool start and `waiting` fall back to `idle` after the long silence.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stuck_states_fall_back_to_idle() {
    let timings = Timings {
        stuck_idle: Duration::from_secs(2),
        recheck: Duration::from_millis(300),
        ..Timings::default()
    };
    let e = env_with(false, timings, None).await;
    let a = e.start("a", Some("hook: PreToolUse\nhold: 60")).await;
    e.wait_status(&a.id, SessionStatus::Working).await;
    e.wait_status(&a.id, SessionStatus::Idle).await;
    let b = e.start("b", Some("hook: PermissionRequest\nhold: 60")).await;
    e.wait_status(&b.id, SessionStatus::Waiting).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
}

/// A Python stand-in for a process that talks to the daemon itself with the owner token: `python3
/// <script> <out file or -> <step>…`, where a step is an op name (`grant.set` sets Ann's role), `wait:<file>`
/// (waits until the file exists) or `detach` (its own process group, so the end of its session's
/// process group does not end it). Every answer is one line `ANSWER <op> <response>`.
fn owner_script(e: &Env) -> PathBuf {
    let script = e.root.join("owner.py");
    std::fs::write(
        &script,
        format!(
            r#"import socket,sys,os,time,signal
tok=open('{tok}').read().strip()
out=sys.stdout if sys.argv[1]=='-' else open(sys.argv[1],'a')
s=None
for i,op in enumerate(sys.argv[2:]):
    if op=='detach':
        os.setpgid(0,0)
        signal.signal(signal.SIGHUP,signal.SIG_IGN)
        continue
    if op.startswith('wait:'):
        end=time.time()+60
        while not os.path.exists(op[5:]):
            if time.time()>end:
                sys.exit('owner.py: %s did not appear in 60 s'%op[5:])
            time.sleep(0.1)
        continue
    if s is None:
        s=socket.socket(socket.AF_UNIX)
        s.connect('{sock}')
        f=s.makefile()
    params='{{"member":"Ann","role":"agent"}}' if op=='grant.set' else '{{}}'
    s.sendall(('{{"id":%d,"op":"%s","params":%s,"auth":{{"owner":"%s"}}}}\n'%(i,op,params,tok)).encode())
    print('ANSWER',op,f.readline().strip(),file=out,flush=True)
"#,
            tok = e.home.join("run/owner.token").display(),
            sock = e.home.join("run/daemon.sock").display()
        ),
    )
    .unwrap();
    script
}

/// The lines `ANSWER <op> …` of an [`owner_script`] output file, once there are `n`.
async fn answers(file: &Path, n: usize) -> Vec<String> {
    let read = || {
        std::fs::read_to_string(file)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with("ANSWER"))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    wait_for(&format!("{n} answers in {}", file.display()), 30, || {
        read().len() >= n
    })
    .await;
    read()
}

/// V1 (daemon side): an owner-auth request from a process of a session that works for another member
/// is refused, even with the right owner token and without the session's variables; from an owner
/// session's process and from outside it works. The connection remembers what it matched, not the
/// decision: the list of member sessions is matched again when it changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_token_from_inside_a_session_is_refused() {
    let e = env().await;
    let ann = admit_ann(&e).await;
    let script = owner_script(&e);
    let outside = std::process::Command::new("python3")
        .arg(&script)
        .args(["-", "inbox.list"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&outside.stdout).contains("\"ok\":true"),
        "{outside:?}"
    );
    // An owner session's process, on one connection: allowed while no member session runs, and still
    // allowed after Ann's task session started (the owner's process is not in it).
    let owner_out = e.root.join("owner.out");
    let flag = e.root.join("flag1");
    let o = e
        .start(
            "o",
            Some(&format!(
                "run: env -u SMURG_SESSION -u SMURG_SESSION_TOKEN python3 {} {} status wait:{} grant.set >/dev/null 2>&1 &",
                script.display(),
                owner_out.display(),
                flag.display()
            )),
        )
        .await;
    let first = answers(&owner_out, 1).await;
    assert!(first[0].contains("\"ok\":true"), "{first:?}");
    let a = task_from_ann(&e, &ann, "busy", "hold: 60").await;
    std::fs::write(&flag, "").unwrap();
    let both = answers(&owner_out, 2).await;
    assert!(
        both[1].starts_with("ANSWER grant.set") && both[1].contains("\"ok\":true"),
        "{both:?}"
    );
    e.wait_status(&o.id, SessionStatus::Idle).await;

    // Ann's task session: refused, also with the session variables unset.
    let b = task_from_ann(
        &e,
        &ann,
        "steal",
        &format!(
            "run: env -u SMURG_SESSION -u SMURG_SESSION_TOKEN python3 {} - inbox.list",
            script.display()
        ),
    )
    .await;
    e.wait_output(&b.id, "ANSWER").await;
    assert!(e.output(&b.id).contains("owner_only"), "{}", e.output(&b.id));
    // On one connection from Ann's task session's process: refused while that session runs, allowed
    // once it has exited (and the other member session too).
    let member_out = e.root.join("member.out");
    let flag = e.root.join("flag2");
    let c = task_from_ann(
        &e,
        &ann,
        "linger",
        &format!(
            "run: env -u SMURG_SESSION -u SMURG_SESSION_TOKEN python3 {} {} detach status wait:{} status >/dev/null 2>&1 &\nhold: 60",
            script.display(),
            member_out.display(),
            flag.display()
        ),
    )
    .await;
    let first = answers(&member_out, 1).await;
    assert!(first[0].contains("owner_only"), "{first:?}");
    for s in [&a, &b, &c] {
        e.api(SessionCloseParams::of(s.id)).await.unwrap();
    }
    for s in [&a, &b, &c] {
        e.wait_status(&s.id, SessionStatus::Exited).await;
    }
    std::fs::write(&flag, "").unwrap();
    let both = answers(&member_out, 2).await;
    assert!(both[1].contains("\"ok\":true"), "{both:?}");
}

/// V1 rest / V8: an agent sees only its own tasks and names only those in `--task`; a task's worker
/// cannot start tasks deeper than 2 levels.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_see_only_their_tasks_and_chains_are_bounded() {
    let e = env().await;
    // depth: the owner gives T1; its worker gives T2; T2's worker may not give T3
    std::fs::write(e.proj.join("t3.txt"), "hold: 1\n").unwrap();
    std::fs::write(
        e.proj.join("t2.txt"),
        format!("run: smurg task start --to {MACHINE} --spec-file t3.txt\nhold: 60\n"),
    )
    .unwrap();
    let t1 = e
        .api(TaskStartParams {
            workspace: None,
            to: MACHINE.parse().unwrap(),
            spec: format!("run: smurg task start --to {MACHINE} --spec-file t2.txt\nhold: 60"),
            title: Some("t1".into()),
            worktree: WorktreeSpec::Current,
        })
        .await
        .unwrap()
        .task;
    e.wait_or_show("T2 running", 30, || futures_block(e.tasks()).len() >= 2)
        .await;
    let t2_worker = loop {
        let t = e.tasks().await;
        if let Some(t2) = t.iter().find(|t| t.id != t1.id && t.state == TaskState::Running)
            && let Some(Address::Agent { session, .. }) = &t2.session
        {
            break session.clone();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let s2 =
        e.d.local_sessions(&e.ws)
            .into_iter()
            .find(|s| s.name == t2_worker)
            .unwrap();
    e.wait_output(&s2.id, "levels").await;
    assert_eq!(e.tasks().await.len(), 2, "no third task");
    // another agent cannot see T1 or name it
    let c = e
        .start(
            "c",
            Some(&format!(
                "run: smurg task show {id}; smurg send --to {MACHINE}/c --kind status --task {id} --body x",
                id = t1.id
            )),
        )
        .await;
    e.wait_status(&c.id, SessionStatus::Idle).await;
    e.wait_output(&c.id, "neither gave nor work on").await;
    assert!(e.output(&c.id).contains("not_found"), "{}", e.output(&c.id));
}

/// `smurg check` fetches with `ack: false` and sends `mail.ack` only after its output was written: a
/// failed write (stdout is `/dev/full`) leaves the mail unread, `--peek` acknowledges nothing, `--wait`
/// follows the same rule. (`/dev/full` makes the write fail; it is a Linux device.)
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn check_acknowledges_only_after_the_output_was_written() {
    let e = env().await;
    let b = e
        .start(
            "b",
            Some(
                "run: smurg check --wait --timeout 60 >/dev/full; echo rc-wait=$?\n\
                 run: smurg check --json >/dev/full; echo rc-plain=$?\n\
                 run: smurg check --peek; echo rc-peek=$?\n\
                 run: smurg check; echo rc-check=$?\n\
                 run: smurg check; echo rc-again=$?",
            ),
        )
        .await;
    e.wait_status(&b.id, SessionStatus::Working).await;
    let a = e
        .start(
            "a",
            Some(&format!(
                "run: smurg send --to {} --kind status --subject ack-test --body hello",
                Env::addr("b")
            )),
        )
        .await;
    e.wait_status(&a.id, SessionStatus::Idle).await;
    // "rc-again=" alone is already in the echoed prompt: wait for the code the last command printed
    wait_for("the last check of b to end", 30, || {
        let out = e.output(&b.id);
        (0..10).any(|rc| out.contains(&format!("rc-again={rc}")))
    })
    .await;
    let out = e.output(&b.id);
    assert!(out.contains("rc-wait=1"), "{out}");
    assert!(out.contains("rc-plain=1"), "{out}");
    assert!(out.contains("it stays unread"), "{out}");
    assert!(out.contains("rc-peek=0") && out.contains("rc-check=0"), "{out}");
    // shown by --peek and by the plain check, then acknowledged: the last check finds nothing
    assert_eq!(out.matches("Subject: ack-test").count(), 2, "{out}");
    assert!(out.contains("No unread smurg mail."), "{out}");
    let m = e.mail().await;
    let mail = m.iter().find(|m| m.mail.subject == "ack-test").expect("the mail");
    assert!(mail.read);
}

/// The daemon starts `claude --name=<title>`; the stand-in takes it as the title, not as a prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_title_reaches_claude_as_one_name_argument() {
    let e = env().await;
    let s = e
        .api(SessionStartParams {
            workspace: None,
            machine: None,
            kind: SessionKind::Claude,
            agent: None,
            name: Some("t".into()),
            worktree: None,
            title: Some("Fix the login page".into()),
            prompt: None,
            cols: Some(200),
            rows: Some(50),
        })
        .await
        .unwrap()
        .session;
    e.wait_output(&s.id, "fake-claude ready (Fix the login page)")
        .await;
    e.wait_status(&s.id, SessionStatus::Idle).await;
    let out = e.output(&s.id);
    assert!(
        !out.contains("[prompt]"),
        "the title was taken as a prompt: {out}"
    );
}

// ---- Registered sessions: a Claude Code its person started, which `smurg session register` makes an
// ---- agent. The stand-in here is a `sleep` process (its pid is `CLAUDE_PID`) and the `smurg` commands
// ---- and hooks a Claude Code would run for it.

/// A stand-in for a Claude Code that a person started: a process, and the environment Claude Code
/// gives its tool commands and hooks.
struct OwnClaude {
    child: std::process::Child,
}

impl OwnClaude {
    fn start() -> Self {
        OwnClaude {
            child: std::process::Command::new("sleep").arg("600").spawn().unwrap(),
        }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn command(&self, e: &Env, args: &[&str]) -> tokio::process::Command {
        self.command_in(e, &e.proj, args)
    }

    /// [`OwnClaude::command`] in another working folder.
    fn command_in(&self, e: &Env, dir: &Path, args: &[&str]) -> tokio::process::Command {
        let mut c = tokio::process::Command::new(SMURG);
        without_session_env(c.as_std_mut());
        c.args(args)
            .current_dir(dir)
            .env("SMURG_HOME", &e.home)
            .env("CLAUDECODE", "1")
            .env("CLAUDE_PID", self.pid().to_string())
            .kill_on_drop(true);
        c
    }

    /// A `smurg` command as that Claude Code's Bash tool runs it.
    async fn cli(&self, e: &Env, args: &[&str]) -> Output {
        self.command(e, args).output().await.unwrap()
    }

    /// A hook of the plugin (`smurg hook <event>`) with its input.
    async fn hook(&self, e: &Env, event: &str, input: serde_json::Value) -> serde_json::Value {
        let mut c = self.command(e, &["hook", event]);
        c.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = c.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // A hook with no session to speak for answers at once and may be gone before its input is written.
        let _ = stdin.write_all(input.to_string().as_bytes()).await;
        drop(stdin);
        let out = child.wait_with_output().await.unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// The `asyncRewake` hook, left running.
    fn waiter(&self, e: &Env) -> tokio::process::Child {
        self.waiter_in(e, &e.proj)
    }

    /// [`OwnClaude::waiter`] in another working folder.
    fn waiter_in(&self, e: &Env, dir: &Path) -> tokio::process::Child {
        self.command_in(e, dir, &["hook", "wait"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    }

    async fn register(&self, e: &Env, name: &str) -> SessionInfo {
        let out = self.cli(e, &["session", "register", "--name", name]).await;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains(&format!("registered as {MACHINE}/{name}")),
            "{text}"
        );
        e.d.local_sessions(&e.ws)
            .into_iter()
            .find(|s| s.name == name && s.status != SessionStatus::Exited)
            .unwrap()
    }
}

impl Drop for OwnClaude {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A session smurg started (the stand-in for Claude Code), idle, and its session token.
async fn start_with_token(e: &Env, name: &str) -> (SessionInfo, String) {
    let s = e.start(name, Some("run: echo TOKEN=$SMURG_SESSION_TOKEN")).await;
    e.wait_output(&s.id, "[idle]").await;
    let token = e
        .output(&s.id)
        .lines()
        .find_map(|l| l.trim().strip_prefix("TOKEN=").map(str::to_string))
        .unwrap();
    (s, token)
}

fn err_of(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn out_of(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// The exit code of a waiter that ends within `secs`, and what it wrote on stderr.
async fn waiter_ends(mut w: tokio::process::Child, secs: u64) -> (Option<i32>, String) {
    let mut err = w.stderr.take().unwrap();
    let status = tokio::time::timeout(Duration::from_secs(secs), w.wait())
        .await
        .expect("the waiter did not end")
        .unwrap();
    let mut text = String::new();
    tokio::io::AsyncReadExt::read_to_string(&mut err, &mut text)
        .await
        .unwrap();
    (status.code(), text)
}

/// A Claude Code that its person started registers itself, is an agent with its own address, is
/// refused the people commands, has no terminal for smurg to show, and leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claude_code_registers_itself_and_leaves() {
    let e = env().await;
    let c = OwnClaude::start();
    let link = e.home.join(format!("run/external/{}.json", c.pid()));

    // not an agent yet: the agent commands say how to become one, `agents` answers as the owner, the
    // hooks answer at once (outside the workspace folder the plugin does not register it by itself)
    let o = c.cli(&e, &["agents"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let o = c.cli(&e, &["check"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert!(err_of(&o).contains("smurg setup"), "{}", err_of(&o));
    assert_eq!(
        c.hook(&e, "Stop", serde_json::json!({"cwd": e.root})).await,
        serde_json::json!({})
    );
    let (code, said) = waiter_ends(c.waiter_in(&e, &e.root), 5).await;
    assert_eq!((code, said.as_str()), (Some(0), ""));
    // and a person's terminal cannot register anything
    let o = e.cli(&["session", "register"]).await;
    assert!(err_of(&o).contains("CLAUDE_PID"), "{}", err_of(&o));

    let s = c.register(&e, "own").await;
    assert!(s.external);
    assert_eq!(s.kind, SessionKind::Claude);
    assert_eq!(s.status, SessionStatus::Working);
    assert_eq!(s.folder, "proj");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&link).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(link.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    // it is in the list of agents, and of sessions
    let o = c.cli(&e, &["agents"]).await;
    assert!(
        out_of(&o).contains(&Env::addr("own")),
        "{}{}",
        out_of(&o),
        err_of(&o)
    );
    let o = e.cli(&["session", "list"]).await;
    assert!(out_of(&o).contains("claude (registered)"), "{}", out_of(&o));
    let o = c.cli(&e, &["session", "me"]).await;
    assert!(
        out_of(&o).contains(&format!("address: {}", Env::addr("own"))),
        "{}",
        out_of(&o)
    );
    assert!(out_of(&o).contains("hooks: not seen yet"), "{}", out_of(&o));

    // again: the same session; another name: refused
    let o = c.cli(&e, &["session", "register"]).await;
    assert!(
        out_of(&o).contains("already registered as"),
        "{}{}",
        out_of(&o),
        err_of(&o)
    );
    let o = c.cli(&e, &["session", "register", "--name", "other"]).await;
    assert!(err_of(&o).starts_with("error: conflict: "), "{}", err_of(&o));
    assert_eq!(
        e.d.local_sessions(&e.ws)
            .iter()
            .filter(|x| x.status != SessionStatus::Exited)
            .count(),
        1
    );
    // a name that is taken
    let c2 = OwnClaude::start();
    let o = c2.cli(&e, &["session", "register", "--name", "own"]).await;
    assert!(err_of(&o).starts_with("error: conflict: "), "{}", err_of(&o));
    // without a name it gets the next automatic one
    let o = c2.cli(&e, &["session", "register"]).await;
    assert!(
        out_of(&o).contains(&format!("registered as {}", Env::addr("claude-1"))),
        "{}",
        out_of(&o)
    );

    // the people commands work for it: it is its person's own
    for args in [vec!["inbox"], vec!["session", "list"], vec!["plugin", "path"]] {
        let o = c.cli(&e, &args).await;
        assert!(o.status.success(), "{args:?}: {}", err_of(&o));
    }
    // smurg has no terminal of it
    for err in [
        e.api(SessionAttachParams {
            workspace: None,
            machine: None,
            session: s.id,
            have_offset: None,
        })
        .await
        .map(|_| ())
        .unwrap_err(),
        e.api(SessionInputParams {
            workspace: None,
            machine: None,
            session: s.id,
            data: Base64Bytes::new(b"x".to_vec()),
        })
        .await
        .map(|_| ())
        .unwrap_err(),
        e.api(SessionResizeParams {
            session: s.id,
            cols: 100,
            rows: 30,
        })
        .await
        .map(|_| ())
        .unwrap_err(),
    ] {
        assert_eq!(err.code, smurg_proto::ErrorCode::Conflict, "{err:?}");
        assert!(err.message.contains("no terminal"), "{err:?}");
    }

    // a hook reaches the daemon now
    assert_eq!(
        c.hook(&e, "Stop", serde_json::json!({"hook_event_name": "Stop"}))
            .await,
        serde_json::json!({})
    );
    e.wait_status(&s.id, SessionStatus::Idle).await;
    let o = c.cli(&e, &["session", "me"]).await;
    assert!(out_of(&o).contains("hooks: seen"), "{}", out_of(&o));
    // a command means a turn (`session me` does not: the plugin's hook asks it between turns)
    assert_eq!(e.info(&s.id).status, SessionStatus::Idle);
    let o = c.cli(&e, &["agents"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    e.wait_status(&s.id, SessionStatus::Working).await;

    let o = c.cli(&e, &["session", "leave"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    e.wait_status(&s.id, SessionStatus::Exited).await;
    wait_for("the link file to go", 5, || !link.exists()).await;
    let o = c.cli(&e, &["agents"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let o = c.cli(&e, &["check"]).await;
    assert!(err_of(&o).contains("smurg setup"), "{}", err_of(&o));
    // a session smurg started cannot leave
    let (own, token) = start_with_token(&e, "started").await;
    let err = Client::connect(&e.home.join("run/daemon.sock"))
        .await
        .call(
            SessionLeaveParams {},
            Auth::Session {
                session: own.id,
                token,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, smurg_proto::ErrorCode::Forbidden);
}

/// Two registered sessions exchange a question and its reply. An idle one is told by its `asyncRewake`
/// hook (exit code 2 and the fixed note); one in a turn is told in the answer to its `Stop` hook.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn registered_sessions_are_woken_by_their_hooks() {
    let timings = Timings {
        recheck: Duration::from_millis(200),
        ..Timings::default()
    };
    let e = env_with(false, timings, None).await;
    let (a, b) = (OwnClaude::start(), OwnClaude::start());
    let sa = a.register(&e, "a").await;
    let sb = b.register(&e, "b").await;
    let stop = serde_json::json!({"hook_event_name": "Stop", "stop_hook_active": false});

    // b ends its turn: idle, and its hook waits
    assert_eq!(b.hook(&e, "Stop", stop.clone()).await, serde_json::json!({}));
    e.wait_status(&sb.id, SessionStatus::Idle).await;
    // in a run nobody attends (`claude -p`) the hook does not wait: the run could not end
    let unattended = b
        .command(&e, &["hook", "wait"])
        .env("CLAUDE_CODE_SESSION_ATTENDED", "0")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let (code, said) = waiter_ends(unattended, 5).await;
    assert_eq!((code, said.as_str()), (Some(0), ""));
    let first = b.waiter(&e);
    e.hook_waits(&sb.id).await;
    // a newer hook of the same session takes over: the older one ends and says nothing
    let second = b.waiter(&e);
    let (code, said) = waiter_ends(first, 5).await;
    assert_eq!((code, said.as_str()), (Some(0), ""));

    // a asks b
    let o = a
        .cli(
            &e,
            &[
                "send",
                "--to",
                &Env::addr("b"),
                "--kind",
                "question",
                "--subject",
                "port",
                "--body",
                "which port?",
            ],
        )
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    let (code, said) = waiter_ends(second, 10).await;
    assert_eq!(code, Some(2));
    assert_eq!(
        said.trim(),
        "You have 1 smurg message(s). Run: smurg check (alone, with nothing added to the command)"
    );

    // b reads it and replies; a is still in its turn, so it is told when the turn ends
    let o = b.cli(&e, &["check"]).await;
    let text = out_of(&o);
    assert!(text.contains("| which port?"), "{text}");
    assert!(text.contains(&format!("From: {}", Env::addr("a"))), "{text}");
    let id = text
        .lines()
        .find_map(|l| l.strip_prefix("Id: "))
        .unwrap()
        .to_string();
    let hold = a.waiter(&e);
    let o = b.cli(&e, &["reply", "--id", &id, "--body", "8080"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert_eq!(e.info(&sa.id).status, SessionStatus::Working);
    let told = a.hook(&e, "Stop", stop.clone()).await;
    assert_eq!(
        told["hookSpecificOutput"]["additionalContext"],
        "You have 1 smurg message(s). Run: smurg check (alone, with nothing added to the command)"
    );
    let o = a.cli(&e, &["check"]).await;
    assert!(out_of(&o).contains("| 8080"), "{}", out_of(&o));
    // the mail was announced in the Stop answer and read: a's waiting hook was never needed
    let mut hold = hold;
    assert!(
        tokio::time::timeout(Duration::from_secs(1), hold.wait())
            .await
            .is_err(),
        "a's hook fired for mail a was already told about"
    );
    drop(hold);

    // mail for a session with no hook waiting stays unread; a hook that starts later is answered
    assert_eq!(a.hook(&e, "Stop", stop.clone()).await, serde_json::json!({}));
    e.wait_status(&sa.id, SessionStatus::Idle).await;
    let o = b
        .cli(
            &e,
            &[
                "send",
                "--to",
                &Env::addr("a"),
                "--subject",
                "fyi",
                "--body",
                "done",
            ],
        )
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    tokio::time::sleep(Duration::from_millis(700)).await;
    let (code, said) = waiter_ends(a.waiter(&e), 10).await;
    assert_eq!(code, Some(2), "{said}");
    // told once: the next hook waits
    let mut again = a.waiter(&e);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), again.wait())
            .await
            .is_err()
    );
}

/// The owner reads what a registered session said and did from the conversation file its hooks name,
/// and writes prompts to it: handed over in the answer to its `Stop` while it works, through its
/// waiting hook while it is idle, never twice, and taken back while they wait. Only the owner, and
/// only for a session that has no terminal.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_owner_reads_and_prompts_a_registered_session() {
    let timings = Timings {
        recheck: Duration::from_millis(200),
        ..Timings::default()
    };
    let e = env_with(false, timings, None).await;
    let (a, b) = (OwnClaude::start(), OwnClaude::start());
    let sa = a.register(&e, "a").await;
    b.register(&e, "b").await;
    let transcript = || {
        e.api(SessionTranscriptParams {
            workspace: None,
            machine: None,
            session: sa.id,
            after: None,
        })
    };
    let prompt = |text: &str| {
        e.api(SessionPromptParams {
            workspace: None,
            machine: None,
            session: sa.id,
            text: text.to_string(),
        })
    };
    let context = |answer: &serde_json::Value| {
        answer["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };

    // no hook came yet: smurg does not know the conversation file
    let t = transcript().await.unwrap();
    assert!(t.cursor.is_none() && t.items.is_empty() && t.prompts.is_empty() && !t.listens);

    // a hook names it
    let conv = e.root.join("conv");
    std::fs::create_dir_all(&conv).unwrap();
    let file = conv.join("11111111-2222-3333-4444-555555555555.jsonl");
    let line = |ty: &str, content: serde_json::Value| {
        serde_json::json!({"type": ty, "timestamp": "2026-01-02T03:04:05.000Z", "message": {"content": content}})
            .to_string()
    };
    std::fs::write(
        &file,
        format!(
            "{}\n{}\n",
            line("user", serde_json::json!("fix the login page")),
            line(
                "assistant",
                serde_json::json!([{"type": "text", "text": "I look at it."},
                    {"type": "tool_use", "name": "Bash", "input": {"command": "cargo test"}}])
            ),
        ),
    )
    .unwrap();
    let input = |event: &str| {
        serde_json::json!({"hook_event_name": event, "stop_hook_active": false,
            "transcript_path": file.to_string_lossy()})
    };
    assert_eq!(
        a.hook(&e, "UserPromptSubmit", input("UserPromptSubmit")).await,
        serde_json::json!({})
    );
    e.wait_status(&sa.id, SessionStatus::Working).await;
    let t = transcript().await.unwrap();
    assert!(t.reset && !t.earlier);
    let said: Vec<(TranscriptKind, &str)> = t.items.iter().map(|i| (i.kind, i.text.as_str())).collect();
    assert_eq!(
        said,
        [
            (TranscriptKind::User, "fix the login page"),
            (TranscriptKind::Assistant, "I look at it."),
            (TranscriptKind::ToolUse, "cargo test"),
        ]
    );
    // the next read goes on from the cursor
    let mut f = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
    std::io::Write::write_all(
        &mut f,
        format!(
            "{}\n",
            line(
                "assistant",
                serde_json::json!([{"type": "text", "text": "Fixed."}])
            )
        )
        .as_bytes(),
    )
    .unwrap();
    let next = e
        .api(SessionTranscriptParams {
            workspace: None,
            machine: None,
            session: sa.id,
            after: t.cursor.clone(),
        })
        .await
        .unwrap();
    assert!(!next.reset);
    assert_eq!(next.items.len(), 1);
    assert_eq!(next.items[0].text, "Fixed.");

    // a prompt while it works waits, with the mail that came meanwhile, for the end of the turn
    let r = prompt("  run the tests\r\nand tell me\u{1b}[0m  ").await.unwrap();
    assert_eq!(r.prompts.len(), 1);
    assert_eq!(r.prompts[0].id, 1);
    assert_eq!(r.prompts[0].text, "run the tests\nand tell me[0m");
    assert!(r.prompts[0].delivered_ms.is_none());
    let o = b
        .cli(
            &e,
            &[
                "send",
                "--to",
                &Env::addr("a"),
                "--subject",
                "fyi",
                "--body",
                "done",
            ],
        )
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    let told = context(&a.hook(&e, "Stop", input("Stop")).await);
    assert_eq!(
        told,
        prompt_note(&owner_prompts(&["run the tests\nand tell me[0m".to_string()]), 1)
    );
    assert!(
        told.starts_with("smurg relays what your user wrote to you in the smurg app"),
        "{told}"
    );
    assert!(told.ends_with(
        "Also: You have 1 smurg message(s). Run: smurg check (alone, with nothing added to the command)"
    ));
    // the turn goes on with it
    assert_eq!(e.info(&sa.id).status, SessionStatus::Working);
    let t = transcript().await.unwrap();
    assert!(t.prompts[0].delivered_ms.is_some());
    // handed over once: the next Stop says nothing of it (the mail was told and is read now)
    let o = a.cli(&e, &["check"]).await;
    assert!(out_of(&o).contains("| done"), "{}", out_of(&o));
    assert_eq!(a.hook(&e, "Stop", input("Stop")).await, serde_json::json!({}));
    e.wait_status(&sa.id, SessionStatus::Idle).await;

    // idle, its hook waits: a prompt reaches it at once
    let waiter = a.waiter(&e);
    e.hook_waits(&sa.id).await;
    assert!(transcript().await.unwrap().listens);
    prompt("what is the status?").await.unwrap();
    let (code, said) = waiter_ends(waiter, 10).await;
    assert_eq!(code, Some(2));
    assert_eq!(
        said.trim(),
        prompt_note(&owner_prompts(&["what is the status?".to_string()]), 0)
    );
    e.wait_status(&sa.id, SessionStatus::Working).await;
    let t = transcript().await.unwrap();
    assert!(!t.listens && t.prompts.iter().all(|p| p.delivered_ms.is_some()));
    assert_eq!(a.hook(&e, "Stop", input("Stop")).await, serde_json::json!({}));
    e.wait_status(&sa.id, SessionStatus::Idle).await;

    // a hook from before the prompts (a smurg updated while its Claude Code ran) cannot print one: it
    // is told that there is a message, and the prompt is in the answer to the Stop of that turn
    let link: ExternalLink = serde_json::from_slice(
        &std::fs::read(e.home.join(format!("run/external/{}.json", a.pid()))).unwrap(),
    )
    .unwrap();
    let auth = Auth::Session {
        session: link.session,
        token: link.token.clone(),
    };
    let mut old = e.conn().await;
    let rid = old.send(SessionWaitParams::default(), auth.clone()).await;
    e.hook_waits(&sa.id).await;
    prompt("third").await.unwrap();
    let w: SessionWaitResult = old.response(&rid).await.into_result().unwrap();
    assert_eq!((w.unread, w.prompts.len()), (1, 0));
    let t = transcript().await.unwrap();
    assert!(t.prompts.last().unwrap().delivered_ms.is_none());
    assert_eq!(
        context(&a.hook(&e, "Stop", input("Stop")).await),
        prompt_note(&owner_prompts(&["third".to_string()]), 0)
    );

    // taken back while it waits; not after it was handed over
    let r = prompt("never mind").await.unwrap();
    let id = r.prompts.last().unwrap().id;
    let r = e
        .api(SessionPromptDropParams {
            workspace: None,
            machine: None,
            session: sa.id,
            id,
        })
        .await
        .unwrap();
    assert!(r.prompts.iter().all(|p| p.id != id));
    let again = e
        .api(SessionPromptDropParams {
            workspace: None,
            machine: None,
            session: sa.id,
            id,
        })
        .await;
    assert_eq!(again.unwrap_err().code, ErrorCode::NotFound);
    let late = e
        .api(SessionPromptDropParams {
            workspace: None,
            machine: None,
            session: sa.id,
            id: 1,
        })
        .await;
    assert_eq!(late.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(a.hook(&e, "Stop", input("Stop")).await, serde_json::json!({}));

    // the limits
    assert_eq!(prompt(" \n ").await.unwrap_err().code, ErrorCode::BadRequest);
    let long = "x".repeat(PROMPT_MAX_BYTES + 1);
    assert_eq!(prompt(&long).await.unwrap_err().code, ErrorCode::BadRequest);
    assert_eq!(
        a.hook(&e, "UserPromptSubmit", input("UserPromptSubmit")).await,
        serde_json::json!({})
    );
    for i in 0..PROMPT_QUEUE_MAX {
        prompt(&format!("p{i}")).await.unwrap();
    }
    let full = prompt("one too many").await.unwrap_err();
    assert_eq!(full.code, ErrorCode::Conflict);
    assert!(full.message.contains("8 prompts wait"), "{}", full.message);
    let all = context(&a.hook(&e, "Stop", input("Stop")).await);
    assert!(all.contains("\n\np0\n\np1\n\n") && all.ends_with("p7"), "{all}");
    let t = transcript().await.unwrap();
    assert!(t.prompts.len() <= PROMPT_KEEP && t.prompts.iter().all(|p| p.delivered_ms.is_some()));

    // only the owner: a session's auth is refused, also the session's own
    let mut c = e.conn().await;
    let refused = c
        .call(
            SessionPromptParams {
                workspace: None,
                machine: None,
                session: sa.id,
                text: "from an agent".into(),
            },
            auth.clone(),
        )
        .await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::OwnerOnly);
    let refused = c
        .call(
            SessionTranscriptParams {
                workspace: None,
                machine: None,
                session: sa.id,
                after: None,
            },
            auth,
        )
        .await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::OwnerOnly);

    // a session smurg started has its terminal for both
    let s = e.start("t", None).await;
    let r = e
        .api(SessionPromptParams {
            workspace: None,
            machine: None,
            session: s.id,
            text: "hello".into(),
        })
        .await;
    assert_eq!(r.unwrap_err().code, ErrorCode::Conflict);
    let r = e
        .api(SessionTranscriptParams {
            workspace: None,
            machine: None,
            session: s.id,
            after: None,
        })
        .await;
    assert_eq!(r.unwrap_err().code, ErrorCode::Conflict);

    // a path that is no conversation file is not taken; a file that is not there (yet) says nothing
    let odd = serde_json::json!({"hook_event_name": "PostToolUse", "transcript_path": "/etc/passwd"});
    assert_eq!(a.hook(&e, "PostToolUse", odd).await, serde_json::json!({}));
    assert_eq!(transcript().await.unwrap().items.len(), 4);
    std::fs::remove_file(&file).unwrap();
    let t = transcript().await.unwrap();
    assert!(t.reset && t.items.is_empty());
    assert_eq!(t.cursor.unwrap().offset, 0);
}

/// A registered session ends when its Claude Code process ends; closing it (or stopping the daemon)
/// only takes it off the list and never signals the process. Closed by hand it may be registered
/// again by hand (only the plugin's own registering is kept off by the `left` marker).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_registered_session_ends_with_its_process_and_is_never_signalled() {
    let timings = Timings {
        recheck: Duration::from_millis(200),
        ..Timings::default()
    };
    let e = env_with(false, timings, None).await;
    let mut gone = OwnClaude::start();
    let s = gone.register(&e, "gone").await;
    let gone_id = s.id;
    let link = e.home.join(format!("run/external/{}.json", gone.pid()));
    let waiting = gone.waiter(&e);
    gone.child.kill().unwrap();
    gone.child.wait().unwrap();
    e.wait_status(&s.id, SessionStatus::Exited).await;
    wait_for("the link file to go", 5, || !link.exists()).await;
    let (code, said) = waiter_ends(waiting, 5).await;
    assert_eq!((code, said.as_str()), (Some(0), ""));

    let mut kept = OwnClaude::start();
    let s = kept.register(&e, "kept").await;
    let o = e.cli(&["session", "close", "kept"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("it keeps running in its own terminal"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    // Closed, a registered session leaves the list (its agent keeps running).
    wait_for("kept to leave the list", 10, || {
        !e.d.local_sessions(&e.ws).iter().any(|x| x.id == s.id)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        kept.child.try_wait().unwrap().is_none(),
        "the process was signalled"
    );
    // it may register again
    let first_kept = s.id;
    let s = kept.register(&e, "kept").await;
    e.d.close_sessions();
    e.wait_status(&s.id, SessionStatus::Exited).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        kept.child.try_wait().unwrap().is_none(),
        "the process was signalled"
    );
    // D6: only the session that ended because the daemon stops ended by a restart; a Claude Code that
    // ended or was closed while the daemon ran gives its name to nobody who reuses its pid.
    let by_restart = |id: SessionId| {
        let path = e.ws_dir().join("sessions.json");
        let recs: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(path).unwrap_or_default()).unwrap_or_default();
        recs.iter()
            .find(|r| r["info"]["id"] == id.to_string())
            .map(|r| r["ended_by_restart"] == true)
    };
    wait_for("the records to be written", 5, || by_restart(s.id) == Some(true)).await;
    assert_eq!(by_restart(gone_id), Some(false));
    assert_eq!(by_restart(first_kept), None, "closed, it left the list");
}

/// The plugin is written to two places with one content: the folder for the sessions smurg starts and
/// a marketplace for a person's own Claude Code. In a session smurg started its `wait` hook ends at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_plugin_for_a_persons_own_claude_code() {
    let e = env().await;
    let market = e.home.join("marketplace");
    let m: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(market.join(".claude-plugin/marketplace.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(m["name"], "smurg");
    assert_eq!(m["plugins"][0]["source"], "./smurg");
    let plugin = market.join("smurg");
    for f in [
        ".claude-plugin/plugin.json",
        "skills/smurg/SKILL.md",
        "hooks/hooks.json",
    ] {
        assert_eq!(
            std::fs::read(plugin.join(f)).unwrap(),
            std::fs::read(e.home.join("plugin").join(f)).unwrap(),
            "{f}"
        );
    }
    let hooks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(plugin.join("hooks/hooks.json")).unwrap()).unwrap();
    let stop = hooks["hooks"]["Stop"][0]["hooks"].as_array().unwrap();
    assert_eq!(stop[0]["command"], SMURG);
    assert_eq!(stop[0]["args"], serde_json::json!(["hook", "Stop"]));
    assert_eq!(stop[1]["args"], serde_json::json!(["hook", "wait"]));
    assert_eq!(stop[1]["asyncRewake"], true);
    // `smurg plugin path` writes and names the same folder
    let o = e.cli(&["plugin", "path"]).await;
    assert_eq!(out_of(&o).trim(), plugin.to_str().unwrap());

    // in a session smurg started the `wait` hook ends at once and says nothing: the note is typed there
    let (s, token) = start_with_token(&e, "s").await;
    e.wait_status(&s.id, SessionStatus::Idle).await;
    let mut c = tokio::process::Command::new(SMURG);
    without_session_env(c.as_std_mut());
    let o = c
        .args(["hook", "wait"])
        .env("SMURG_HOME", &e.home)
        .env("SMURG_SOCKET", e.home.join("run/daemon.sock"))
        .env("SMURG_SESSION", s.id.to_string())
        .env("SMURG_SESSION_TOKEN", &token)
        .env("CLAUDECODE", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    assert!(o.stderr.is_empty() && o.stdout.is_empty());
}

/// Section 3 rule 5: the people commands work in the owner's own Claude Code, registered or not; a
/// registered one's people commands act on its own workspace when there are several.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_owners_own_claude_code_runs_people_commands() {
    let e = env().await;
    let (_, member, machine) = ann();
    e.d.admit_member(&e.ws, member, Some(machine)).unwrap();
    let c = OwnClaude::start();
    for args in [
        vec!["status"],
        vec!["members"],
        vec!["inbox"],
        vec!["plugin", "path"],
        vec!["agents"],
    ] {
        let o = c.cli(&e, &args).await;
        assert!(o.status.success(), "unregistered {args:?}: {}", err_of(&o));
    }
    c.register(&e, "own").await;
    for args in [
        vec!["inbox"],
        vec!["session", "list"],
        vec!["grant", "Ann", "--mail", "ask"],
        vec!["grant", "--default", "--mail", "ask"],
    ] {
        let o = c.cli(&e, &args).await;
        assert!(o.status.success(), "registered {args:?}: {}", err_of(&o));
    }
    let o = c.cli(&e, &["session", "me"]).await;
    assert!(
        out_of(&o).contains("people commands: yes (your user's own agent)"),
        "{}",
        out_of(&o)
    );
    let o = c.cli(&e, &["--json", "session", "me"]).await;
    assert!(out_of(&o).contains("\"standing\": \"owner\""), "{}", out_of(&o));

    // A second workspace, with a member of its own; a Claude Code registered in its folder.
    let second = e.root.join("second");
    std::fs::create_dir_all(&second).unwrap();
    let o = e.cli(&["workspace", "create", second.to_str().unwrap()]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let ws2 = *e.d.workspace_ids().iter().find(|w| **w != e.ws).unwrap();
    let zed = UserId::new("zed-account").unwrap();
    e.d.admit_member(
        &ws2,
        Member {
            user_id: zed.clone(),
            name: "Zed".into(),
            email: "zed@example.com".into(),
            role: MemberRole::Member,
        },
        None,
    )
    .unwrap();
    let c2 = OwnClaude::start();
    let o = c2
        .command(&e, &["session", "register", "--name", "two"])
        .current_dir(&second)
        .output()
        .await
        .unwrap();
    assert!(o.status.success(), "{}", err_of(&o));
    let o = c2.cli(&e, &["members"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(
        out_of(&o).contains("Zed") && !out_of(&o).contains("Ann"),
        "{}",
        out_of(&o)
    );
    // Without a session the owner names the workspace.
    let o = e.cli(&["members"]).await;
    assert!(err_of(&o).contains("no_workspace"), "{}", err_of(&o));
}

/// Section 3 rule 5: a session smurg started for a task that began with another member works for
/// that member (`member`): no people commands, with the owner token or without; a task it gives runs
/// as `member` too. A chain that claims to be the owner's from another account changes nothing. An
/// owner-started session keeps the people commands.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_from_another_member_runs_as_member() {
    let e = env().await;
    let ann = admit_ann(&e).await;
    let script = owner_script(&e);
    std::fs::write(e.proj.join("sub.txt"), "run: smurg session me\nhold: 30\n").unwrap();
    // `smurg setup` runs with a made-up `HOME` and no `claude`, so a wrong turn never reaches the real
    // ones.
    let fake_home = e.root.join("fakehome");
    std::fs::create_dir_all(&fake_home).unwrap();
    let a = task_from_ann(
        &e,
        &ann,
        "member",
        &format!(
            "run: smurg inbox\n\
             run: env -u SMURG_SESSION -u SMURG_SESSION_TOKEN python3 {} - inbox.list\n\
             run: env HOME={} SMURG_CODEX_BIN=smurg-test-no-such-codex SMURG_AGY_BIN=smurg-test-no-such-agy SMURG_CLAUDE_BIN={} smurg setup; echo setup-exit=$?\n\
             run: smurg session me\n\
             run: smurg task start --to {MACHINE} --spec-file sub.txt --title sub\n\
             hold: 30",
            script.display(),
            fake_home.display(),
            e.root.join("no-claude").display()
        ),
    )
    .await;
    assert!(a.name.starts_with("task-"), "{a:?}");
    e.wait_or_show("the sub-task to run", 30, || {
        futures_block(e.tasks())
            .iter()
            .any(|t| t.title == "sub" && t.state == TaskState::Running)
    })
    .await;
    e.wait_output(&a.id, "people commands:").await;
    let out = e.output(&a.id);
    assert!(out.contains("error: owner_only:"), "{out}");
    assert!(out.contains("this session works for another member"), "{out}");
    assert!(
        out.lines()
            .any(|l| l.contains("ANSWER inbox.list") && l.contains("owner_only")),
        "{out}"
    );
    assert!(out.contains("people commands: no"), "{out}");
    // `smurg setup` in a session that works for another member: refused, exit 1, nothing set up.
    assert!(
        out.contains("error: owner_only: `setup` is for the machine's owner"),
        "{out}"
    );
    assert!(out.contains("setup-exit=1"), "{out}");
    assert!(!out.contains("ready:"), "{out}");
    let sub = e.tasks().await.into_iter().find(|t| t.title == "sub").unwrap();
    let Some(Address::Agent { session, .. }) = &sub.session else {
        panic!("{sub:?}")
    };
    let s =
        e.d.local_sessions(&e.ws)
            .into_iter()
            .find(|s| &s.name == session)
            .unwrap();
    e.wait_output(&s.id, "people commands:").await;
    assert!(
        e.output(&s.id).contains("people commands: no"),
        "{}",
        e.output(&s.id)
    );

    // A forged owner chain from Ann's account: still Ann's.
    let f = task_from(&e, &ann, "forged", "run: smurg session me\nhold: 30", true).await;
    e.wait_output(&f.id, "people commands:").await;
    assert!(
        e.output(&f.id).contains("people commands: no"),
        "{}",
        e.output(&f.id)
    );

    // An owner-started session keeps them.
    let o = e
        .start(
            "o",
            Some(&format!(
                "run: smurg inbox\nrun: smurg session me\nrun: env -u SMURG_SESSION -u SMURG_SESSION_TOKEN python3 {} - inbox.list",
                script.display()
            )),
        )
        .await;
    e.wait_output(&o.id, "ANSWER").await;
    let out = e.output(&o.id);
    assert!(!out.contains("error:"), "{out}");
    assert!(out.contains("people commands: yes"), "{out}");
    assert!(
        out.lines()
            .any(|l| l.contains("ANSWER inbox.list") && l.contains("\"ok\":true")),
        "{out}"
    );
}

/// `smurg plugin` inside a session works on the state folder of the daemon the session belongs to
/// (sessions get no `SMURG_HOME`), and `plugin install` is refused in a process of a session that
/// works for another member, also with its session variables unset (the daemon's process check).
/// Every command here runs with a made-up `HOME` and a stand-in `claude`, so a wrong path never
/// reaches the real state folder or the real `claude`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plugin_commands_inside_a_session_use_the_daemons_state() {
    let e = env().await;
    let ann = admit_ann(&e).await;
    let fake_home = e.root.join("fakehome");
    std::fs::create_dir_all(&fake_home).unwrap();
    let calls = e.root.join("claude-calls");
    let stand_in = e.root.join("claude-stand-in");
    std::fs::write(
        &stand_in,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", calls.display()),
    )
    .unwrap();
    std::fs::set_permissions(&stand_in, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let vars = format!(
        "HOME={} SMURG_CODEX_BIN=smurg-test-no-such-codex SMURG_AGY_BIN=smurg-test-no-such-agy SMURG_CLAUDE_BIN={}",
        fake_home.display(),
        stand_in.display()
    );
    let plugin = e.home.join("marketplace/smurg");

    // An owner session: `path` names the daemon's folder, `install` installs from there.
    let o = e
        .start(
            "o",
            Some(&format!(
                "run: env {vars} smurg plugin path\nrun: env {vars} smurg plugin install; echo install-$((1+1))"
            )),
        )
        .await;
    // The prompt echoes the command line, so the wait looks for what only the shell prints.
    e.wait_output(&o.id, "install-2").await;
    let out = e.output(&o.id);
    assert!(out.contains(plugin.to_str().unwrap()), "{out}");
    assert!(!out.contains("error:"), "{out}");
    let called = std::fs::read_to_string(&calls).unwrap_or_default();
    assert!(
        called.contains(&format!(
            "plugin marketplace add {}",
            e.home.join("marketplace").display()
        )) && called.contains("plugin install smurg@"),
        "{called}\n{out}"
    );

    // Ann's task session: refused with and without its session variables; `claude` is not run.
    std::fs::remove_file(&calls).unwrap();
    let a = task_from_ann(
        &e,
        &ann,
        "plugin",
        &format!(
            "run: env {vars} smurg plugin install; echo one-done\n\
             run: env -u SMURG_SESSION -u SMURG_SESSION_TOKEN {vars} smurg plugin uninstall; printf 'two-%s\\n' done\n\
             run: env -u SMURG_SESSION -u SMURG_SESSION_TOKEN {vars} smurg uninstall --yes --keep-command; printf 'three-%s\\n' done\n\
             run: env {vars} smurg uninstall --yes --keep-command; printf 'four-%s\\n' done\n\
             hold: 30"
        ),
    )
    .await;
    // The command line is shown before it runs; `two-done` is only in what the last one prints.
    e.wait_output(&a.id, "four-done").await;
    let out = e.output(&a.id);
    assert!(
        out.contains("error: owner_only: `plugin install` is for the machine's owner"),
        "{out}"
    );
    // `smurg uninstall` too: `owner_only` without the session variables (the daemon's process
    // check), and with them it does not run in a session smurg started at all. The daemon still
    // runs and its folder is whole.
    assert_eq!(out.matches("error: owner_only:").count(), 3, "{out}");
    assert!(
        out.contains("error: bad_request: `smurg uninstall` does not run in a session smurg started"),
        "{out}"
    );
    assert!(!calls.exists(), "claude was run");
    assert!(!fake_home.join(".smurg").exists());
    assert!(e.home.join("node.key").exists());
    e.info(&a.id);
}

/// Runs a command whose file this test just copied. Another test's thread may fork while the copy
/// is still open for writing and so hold it open for a moment: the kernel then refuses to run the
/// file ("text file busy"), and the run is tried again.
fn output_of_a_copy(c: &mut std::process::Command) -> Output {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match c.output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(20));
            }
            r => return r.unwrap(),
        }
    }
}

/// A stand-in `claude` that records each call in `calls`.
fn recording_claude(dir: &Path) -> (PathBuf, PathBuf) {
    let calls = dir.join("claude-calls");
    let stand_in = dir.join("claude-stand-in");
    std::fs::write(
        &stand_in,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", calls.display()),
    )
    .unwrap();
    std::fs::set_permissions(&stand_in, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    (stand_in, calls)
}

/// `smurg uninstall` without `--yes` changes nothing and says what it would do; with `--yes` it
/// removes the plugin from Claude Code, the state folder and its own file. It leaves a folder that
/// is not smurg's, removes `~/.smurg` only when empty, and goes on without a `claude`. Every command
/// runs with a made-up `HOME` and a stand-in `claude`, and on a copy of the command or with
/// `--keep-command`.
#[test]
fn uninstall_removes_smurg_from_the_computer() {
    let tmp = tempfile::Builder::new().prefix("su").tempdir_in("/tmp").unwrap();
    let fake_home = tmp.path().join("fh");
    std::fs::create_dir_all(&fake_home).unwrap();
    let (stand_in, calls) = recording_claude(tmp.path());
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let copy = bin.join("smurg");
    std::fs::copy(SMURG, &copy).unwrap();
    let run = |exe: &Path, args: &[&str], home: Option<&Path>, claude: &Path| -> Output {
        let mut c = std::process::Command::new(exe);
        without_session_env(&mut c);
        c.args(args)
            .env_remove("SMURG_HOME")
            // As under a program that runs from an AppImage: the command is not inside it.
            .env("APPIMAGE", "/somewhere/Other.AppImage")
            .env("APPDIR", "/tmp/.mount_Other")
            .env("HOME", &fake_home)
            .env("SMURG_CLAUDE_BIN", claude);
        if let Some(h) = home {
            c.env("SMURG_HOME", h);
        }
        output_of_a_copy(&mut c)
    };
    let state = |dir: &Path| {
        std::fs::create_dir_all(dir.join("run")).unwrap();
        std::fs::create_dir_all(dir.join("workspaces/w")).unwrap();
        std::fs::write(dir.join("node.key"), "k").unwrap();
        std::fs::write(dir.join("workspaces/w/x"), "x").unwrap();
    };

    // Without --yes: the plan, and nothing changed.
    let home = tmp.path().join("h");
    state(&home);
    let o = run(&copy, &["uninstall"], Some(&home), &stand_in);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let out = out_of(&o);
    assert!(out.contains("stop no daemon (none runs)"), "{out}");
    assert!(out.contains(&format!("delete {}:", home.display())), "{out}");
    assert!(out.contains("delete the command "), "{out}");
    assert!(
        out.contains("Nothing was changed. To do it: smurg uninstall --yes"),
        "{out}"
    );
    assert!(home.join("node.key").exists() && copy.exists() && !calls.exists());
    let o = run(&copy, &["uninstall", "--json"], Some(&home), &stand_in);
    let v: serde_json::Value = serde_json::from_str(&out_of(&o)).unwrap();
    assert_eq!(v["done"], false, "{v}");
    assert_eq!(v["state"], "to_remove", "{v}");
    assert_eq!(v["command_state"], "to_remove", "{v}");
    assert!(home.join("node.key").exists() && copy.exists() && !calls.exists());

    // A session smurg started: refused, nothing changed.
    let mut c = std::process::Command::new(&copy);
    without_session_env(&mut c);
    c.args(["uninstall", "--yes"])
        .env("HOME", &fake_home)
        .env("SMURG_HOME", &home)
        .env("SMURG_CLAUDE_BIN", &stand_in)
        .env("SMURG_SESSION", SessionId::generate().unwrap().to_string())
        .env("SMURG_SESSION_TOKEN", "made-up");
    let o = output_of_a_copy(&mut c);
    assert_eq!(o.status.code(), Some(1), "{}", out_of(&o));
    assert!(err_of(&o).contains("error: bad_request:"), "{}", err_of(&o));
    assert!(home.join("node.key").exists() && copy.exists() && !calls.exists());

    // With --yes: the plugin, the folder and the command are gone.
    let o = run(&copy, &["uninstall", "--yes"], Some(&home), &stand_in);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let out = out_of(&o);
    assert!(out.contains("smurg is uninstalled from this computer:"), "{out}");
    assert!(out.contains("no daemon ran"), "{out}");
    assert!(
        out.contains("the plugin smurg@smurg is removed from Claude Code"),
        "{out}"
    );
    assert!(out.contains("/reload-plugins"), "{out}");
    assert!(!home.exists(), "the state folder is still there");
    assert!(!copy.exists(), "the command is still there");
    let called = std::fs::read_to_string(&calls).unwrap();
    assert_eq!(
        called.lines().collect::<Vec<_>>(),
        ["plugin uninstall smurg@smurg", "plugin marketplace remove smurg"],
        "{called}"
    );
    // The real folders of this test's own state were never named.
    assert!(!out.contains("/.smurg"), "{out}");

    // A folder that is not smurg's is left; --keep-command keeps the command.
    let other = tmp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("notes.txt"), "mine").unwrap();
    let o = run(
        Path::new(SMURG),
        &["uninstall", "--yes", "--keep-command", "--json"],
        Some(&other),
        &stand_in,
    );
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let v: serde_json::Value = serde_json::from_str(&out_of(&o)).unwrap();
    assert_eq!(v["done"], true, "{v}");
    assert_eq!(v["state"], "not_smurgs", "{v}");
    assert_eq!(v["command_state"], "kept", "{v}");
    assert_eq!(std::fs::read_to_string(other.join("notes.txt")).unwrap(), "mine");
    assert!(Path::new(SMURG).exists());

    // The default folder `~/.smurg/node`, without a `claude`: `~/.smurg` goes when it is empty and
    // stays when it holds something else; the output says how to remove the plugin by hand.
    let no_claude = tmp.path().join("no-claude");
    state(&fake_home.join(".smurg/node"));
    std::fs::write(fake_home.join(".smurg/old-notes"), "0.7").unwrap();
    let o = run(
        Path::new(SMURG),
        &["uninstall", "--yes", "--keep-command"],
        None,
        &no_claude,
    );
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let out = out_of(&o);
    assert!(out.contains("was not found"), "{out}");
    assert!(out.contains("claude plugin uninstall smurg@smurg"), "{out}");
    assert!(out.contains("is kept (--keep-command)"), "{out}");
    assert!(!fake_home.join(".smurg/node").exists());
    assert!(fake_home.join(".smurg/old-notes").exists());
    std::fs::remove_file(fake_home.join(".smurg/old-notes")).unwrap();
    state(&fake_home.join(".smurg/node"));
    let o = run(
        Path::new(SMURG),
        &["uninstall", "--yes", "--keep-command"],
        None,
        &no_claude,
    );
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    assert!(!fake_home.join(".smurg").exists());

    // Nothing to remove at all is no error.
    let o = run(
        Path::new(SMURG),
        &["uninstall", "--yes", "--keep-command", "--json"],
        None,
        &stand_in,
    );
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let v: serde_json::Value = serde_json::from_str(&out_of(&o)).unwrap();
    assert_eq!(v["state"], "absent", "{v}");
    assert!(Path::new(SMURG).exists());
}

/// `smurg uninstall --yes` stops a running daemon first and waits until it ended, then removes the
/// state folder.
#[cfg(target_os = "linux")]
#[test]
fn uninstall_stops_the_daemon_first() {
    let tmp = tempfile::Builder::new().prefix("sv").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    let fake_home = tmp.path().join("fh");
    std::fs::create_dir_all(&fake_home).unwrap();
    let (stand_in, calls) = recording_claude(tmp.path());
    let _guard = StopGuard {
        home: home.clone(),
        fake_home: fake_home.clone(),
    };
    let smurg = |args: &[&str]| -> Output {
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        c.args(args)
            .env("SMURG_HOME", &home)
            .env("SMURG_CLAUDE_BIN", &stand_in)
            .env("HOME", &fake_home);
        output_of_a_copy(&mut c)
    };
    let o = smurg(&["daemon", "--background"]);
    assert!(o.status.success(), "{}{}", out_of(&o), err_of(&o));
    let (pid, _) = read_marker(&home).expect("run/daemon.started");
    assert!(!proc_gone(pid));

    let o = smurg(&["uninstall"]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    assert!(
        out_of(&o).contains(&format!(
            "stop the daemon (pid {pid}): every session smurg started ends"
        )),
        "{}",
        out_of(&o)
    );
    assert!(!proc_gone(pid) && home.join("node.key").exists());

    let o = smurg(&["uninstall", "--yes", "--keep-command", "--json"]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let v: serde_json::Value = serde_json::from_str(&out_of(&o)).unwrap();
    assert_eq!(v["daemon"], "stopped", "{v}");
    assert_eq!(v["plugin"], "removed", "{v}");
    assert_eq!(v["state"], "removed", "{v}");
    // The command returned only after the daemon ended.
    assert!(proc_gone(pid), "the daemon still runs");
    assert!(!home.exists());
    assert!(
        std::fs::read_to_string(&calls)
            .unwrap()
            .contains("plugin uninstall smurg@smurg")
    );
    assert!(Path::new(SMURG).exists());
}

/// A session's token used from a process of a session that works for another member is refused
/// (`unauthorized`): a registered Claude Code's (its link file, found by `CLAUDE_PID`) and a started
/// owner session's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stolen_session_token_is_refused() {
    let e = env().await;
    let ann = admit_ann(&e).await;
    let c = OwnClaude::start();
    c.register(&e, "own").await;
    let (owner, token) = start_with_token(&e, "started").await;
    std::fs::write(e.proj.join("t.txt"), "hold: 1\n").unwrap();
    // `smurg setup` with that link runs with a made-up `HOME` and a stand-in `claude` that records
    // each call, so a wrong turn never reaches the real ones.
    let fake_home = e.root.join("fakehome");
    std::fs::create_dir_all(&fake_home).unwrap();
    let calls = e.root.join("claude-calls");
    let stand_in = e.root.join("claude");
    std::fs::write(
        &stand_in,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", calls.display()),
    )
    .unwrap();
    std::fs::set_permissions(&stand_in, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let a = task_from_ann(
        &e,
        &ann,
        "steal",
        &format!(
            "run: env -u SMURG_SESSION -u SMURG_SESSION_TOKEN CLAUDE_PID={pid} smurg task start --to {MACHINE} --spec-file t.txt; echo one-done\n\
             run: SMURG_SESSION={sid} SMURG_SESSION_TOKEN={token} smurg task start --to {MACHINE} --spec-file t.txt; echo two-done\n\
             run: env -u SMURG_SESSION -u SMURG_SESSION_TOKEN CLAUDE_PID={pid} HOME={home} SMURG_CODEX_BIN=smurg-test-no-such-codex SMURG_AGY_BIN=smurg-test-no-such-agy SMURG_CLAUDE_BIN={claude} smurg setup; echo setup-exit=$?; printf 'all-%s\\n' done",
            pid = c.pid(),
            sid = owner.id,
            home = fake_home.display(),
            claude = stand_in.display(),
        ),
    )
    .await;
    // The command line is shown before it runs; `all-done` is only in what the last one prints.
    e.wait_output(&a.id, "all-done").await;
    let out = e.output(&a.id);
    assert_eq!(
        out.matches("error: unauthorized: this session's token was used from a process of another session")
            .count(),
        2,
        "{out}"
    );
    assert!(
        !e.tasks().await.iter().any(|t| t.title.starts_with("hold")),
        "no task was given"
    );
    // `smurg setup` with that link: `session.me` answers `unauthorized` (no session) and `status`
    // `owner_only`, which ends setup; no sign of an older daemon, and no `claude` is run.
    assert!(out.contains("setup-exit=1"), "{out}");
    assert!(out.contains("error: owner_only:"), "{out}");
    assert!(!out.contains("an older"), "{out}");
    assert!(!out.contains("ready:"), "{out}");
    assert!(!calls.exists(), "claude was run from a member session's process");
}

/// Registers of one Claude Code at the same time give one session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_registers_give_one_session() {
    let e = env().await;
    // By `smurg setup` (or `smurg session register`), and by the plugin's hook (`auto`).
    for auto in [false, true] {
        concurrent_registers(&e, auto).await;
    }
}

/// A register of a Claude Code that waits too long for another register of the same Claude Code is
/// refused (`unavailable`), never done without the guard: the hook tries again at the next turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_register_that_cannot_get_the_guard_is_refused() {
    let timings = Timings {
        register_wait: Duration::from_millis(300),
        register_hold: Duration::from_secs(2),
        ..Timings::default()
    };
    let e = env_with(false, timings, None).await;
    let c = OwnClaude::start();
    let register = || {
        let sock = e.home.join("run/daemon.sock");
        let auth = e.owner();
        let cwd = e.proj.to_string_lossy().into_owned();
        let pid = c.pid();
        async move {
            Client::connect(&sock)
                .await
                .call(
                    SessionRegisterParams {
                        workspace: None,
                        cwd,
                        name: None,
                        title: None,
                        claude_pid: pid,
                        agent: None,
                        agent_session: None,
                        auto: false,
                    },
                    auth,
                )
                .await
        }
    };
    let first = tokio::spawn(register());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let second = register().await.unwrap_err();
    assert_eq!(second.code, smurg_proto::ErrorCode::Unavailable, "{second:?}");
    assert_eq!(
        second.message,
        "this Claude Code is being registered right now: try again"
    );
    let first = first.await.unwrap().unwrap();
    assert!(first.created);
    // Once the first is done, the next register finds its session.
    let again = register().await.unwrap();
    assert!(!again.created);
    assert_eq!(again.session.id, first.session.id);
}

async fn concurrent_registers(e: &Env, auto: bool) {
    let c = OwnClaude::start();
    let pid = c.pid();
    let mut calls = Vec::new();
    for _ in 0..10 {
        let sock = e.home.join("run/daemon.sock");
        let auth = e.owner();
        let cwd = e.proj.to_string_lossy().into_owned();
        calls.push(tokio::spawn(async move {
            Client::connect(&sock)
                .await
                .call(
                    SessionRegisterParams {
                        workspace: None,
                        cwd,
                        name: None,
                        title: None,
                        claude_pid: pid,
                        agent: None,
                        agent_session: None,
                        auto,
                    },
                    auth,
                )
                .await
                .unwrap()
        }));
    }
    let mut results = Vec::new();
    for c in calls {
        results.push(c.await.unwrap());
    }
    assert_eq!(results.iter().filter(|r| r.created).count(), 1, "{results:?}");
    let id = results[0].session.id;
    assert!(results.iter().all(|r| r.session.id == id), "{results:?}");
    let live: Vec<SessionInfo> =
        e.d.local_sessions(&e.ws)
            .into_iter()
            .filter(|s| s.status != SessionStatus::Exited)
            .collect();
    assert_eq!(live.len(), 1, "{live:?}");
    let links = std::fs::read_dir(e.home.join("run/external")).unwrap().count();
    assert_eq!(links, 1);
    // End it before the next round.
    let o = c.cli(e, &["session", "leave"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    e.wait_status(&id, SessionStatus::Exited).await;
    wait_for("the link file to go", 5, || {
        std::fs::read_dir(e.home.join("run/external")).unwrap().count() == 0
    })
    .await;
}

impl Env {
    /// Stops the daemon as `smurg stop` does (the stop is announced before the sessions end) and
    /// starts it again on the same home, with the home folder of [`self_registering_env`].
    async fn stop_and_start(&mut self) {
        if let Some(h) = self.handle.take() {
            h.shutdown().await;
        }
        let mut cfg = config(&self.home, Timings::default(), None);
        cfg.home_dir = Some(self.root.join("hm"));
        let h = Daemon::start(cfg).await.unwrap();
        self.d = h.daemon().clone();
        self.handle = Some(h);
    }

    /// Waits until the plugin's hook of a registered session waits at the daemon (its `session.wait`
    /// is pending): only from then on does a stop of the daemon reach that hook.
    async fn hook_waits(&self, id: &SessionId) {
        let d = self.d.clone();
        wait_for("its hook to wait", 10, || d.session_waits(id) == Some(true)).await;
    }

    /// The live session of that name, when there is one.
    fn live(&self, name: &str) -> Option<SessionInfo> {
        self.d
            .local_sessions(&self.ws)
            .into_iter()
            .find(|s| s.name == name && s.status != SessionStatus::Exited)
    }
}

/// An [`env`] whose daemon takes `<root>/hm` for the person's home folder.
async fn self_registering_env() -> Env {
    env_custom(false, Timings::default(), None, |cfg| {
        cfg.home_dir = cfg.state_dir.parent().map(|r| r.join("hm"));
    })
    .await
}

/// The hook input of a Claude Code that starts in a folder.
fn session_start(dir: &Path) -> serde_json::Value {
    serde_json::json!({"hook_event_name": "SessionStart", "source": "startup",
        "cwd": dir.to_string_lossy()})
}

/// The plugin's `PreToolUse` hook approves an agent's own plain `smurg reply` (its body file in the
/// working folder), reading the setting from `config.json` itself, and gives no decision after `smurg
/// settings --approve-messages off`; `smurg settings` says which.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_plugin_approves_an_agents_own_messages() {
    let e = self_registering_env().await;
    let c = OwnClaude::start();
    let body = e.proj.join("reply.txt");
    std::fs::write(&body, "the answer\n").unwrap();
    let reply = serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
        "cwd": e.proj.to_string_lossy(),
        "tool_input": {"command": format!(
            "{SMURG} reply --id m_bf8abdbfbccc66af --body-file {}", body.display())}});
    let allow = serde_json::json!({"hookSpecificOutput":
        {"hookEventName": "PreToolUse", "permissionDecision": "allow"}});
    assert_eq!(c.hook(&e, "PreToolUse", reply.clone()).await, allow);
    let o = e.cli(&["settings"]).await;
    assert!(
        out_of(&o).contains("approve messages: on (an agent does not ask before this smurg's send, reply, task start and task done; off: smurg settings --approve-messages off)"),
        "{}",
        out_of(&o)
    );

    let o = e.cli(&["settings", "--approve-messages", "off"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(
        out_of(&o).contains("approve messages: off (an agent asks before each send, reply, task start and task done; on: smurg settings --approve-messages on)"),
        "{}",
        out_of(&o)
    );
    assert_eq!(
        c.hook(&e, "PreToolUse", reply.clone()).await,
        serde_json::json!({})
    );
    // Read-only commands stay approved.
    let check = serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
        "tool_input": {"command": format!("{SMURG} check --peek")}});
    assert_eq!(c.hook(&e, "PreToolUse", check).await, allow);
    let o = e.cli(&["--json", "settings"]).await;
    let r: SettingsResult = serde_json::from_slice(&o.stdout).unwrap();
    assert!(!r.approve_messages);
    assert!(!e.api(StatusParams {}).await.unwrap().approve_messages);

    // A damaged config.json is off too (the hook fails closed).
    let o = e.cli(&["settings", "--approve-messages", "on"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert_eq!(c.hook(&e, "PreToolUse", reply.clone()).await, allow);
    std::fs::write(e.home.join("config.json"), "{").unwrap();
    assert_eq!(c.hook(&e, "PreToolUse", reply).await, serde_json::json!({}));
}

/// A Claude Code opened in a workspace folder becomes an agent by itself through the plugin's `hook
/// wait` (idle, with a notice at `SessionStart`), not outside a workspace folder, not in a workspace
/// whose folder is the home folder, not while auto-register is off, and not again after it left (no
/// notice then either, also after a daemon restart). After
/// a clean stop and a new daemon, the waiting hook registers it again under the same name, also one
/// that was registered by hand from a folder outside the workspace. The plugin's `PreToolUse` hook
/// approves read-only smurg commands, also for a Claude Code that is not an agent. The same after a
/// `kill -9` of the daemon is tested in [`the_plugin_starts_the_daemon_again`], which runs the daemon
/// as a process of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claude_code_registers_by_itself() {
    let mut e = self_registering_env().await;
    let hm = e.root.join("hm");
    let outside = e.root.join("out");
    std::fs::create_dir_all(&hm).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let ws_name = e.api(StatusParams {}).await.unwrap().workspaces[0].name.clone();

    // The approval needs no session: read-only commands of this smurg, nothing else.
    let c = OwnClaude::start();
    let bash = |command: String| {
        serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_input": {"command": command}})
    };
    let allow = serde_json::json!({"hookSpecificOutput":
        {"hookEventName": "PreToolUse", "permissionDecision": "allow"}});
    assert_eq!(
        c.hook(&e, "PreToolUse", bash(format!("{SMURG} check --peek")))
            .await,
        allow
    );
    for no in [
        format!("{SMURG} setup"),
        format!("{SMURG} grant x --mail allow"),
        format!("{SMURG} check; id"),
    ] {
        assert_eq!(
            c.hook(&e, "PreToolUse", bash(no.clone())).await,
            serde_json::json!({}),
            "{no}"
        );
    }

    // The notice at the start, then `hook wait` registers it: idle, in the list.
    let said = c.hook(&e, "SessionStart", session_start(&e.proj)).await;
    assert_eq!(
        said,
        serde_json::json!({"systemMessage": format!(
            "smurg: this Claude Code becomes an agent of the workspace {ws_name}; other members' mail and tasks can wake it (smurg session leave to stop)"
        )})
    );
    let home = e.home.clone();
    let link = |c: &OwnClaude| home.join(format!("run/external/{}.json", c.pid()));
    let mut waiting = c.waiter(&e);
    // The link file is on disk a moment before the daemon lists the session.
    let d = e.d.clone();
    let ws = e.ws;
    let registered = move || {
        d.local_sessions(&ws)
            .into_iter()
            .find(|s| s.status != SessionStatus::Exited)
    };
    wait_for("the plugin to register it", 10, || {
        link(&c).exists() && registered().is_some()
    })
    .await;
    let s = registered().unwrap();
    assert!(s.external);
    assert_eq!(s.status, SessionStatus::Idle);
    let me = c.cli(&e, &["--json", "session", "me"]).await;
    let me: SessionMeResult = serde_json::from_slice(&me.stdout).unwrap();
    assert_eq!(me.session.id, s.id);
    assert_eq!(me.standing, Some(Standing::Owner));
    let o = e.cli(&["session", "list"]).await;
    assert!(out_of(&o).contains(&me.session.name), "{}", out_of(&o));
    // the hook waits for mail
    assert!(
        tokio::time::timeout(Duration::from_millis(500), waiting.wait())
            .await
            .is_err()
    );
    // an agent's `PreToolUse` is approved too (after the status hook)
    assert_eq!(
        c.hook(&e, "PreToolUse", bash(format!("{SMURG} agents"))).await,
        allow
    );

    // Outside every workspace folder (one workspace): no notice, no register.
    let c2 = OwnClaude::start();
    assert_eq!(
        c2.hook(&e, "SessionStart", session_start(&outside)).await,
        serde_json::json!({})
    );
    let (code, said) = waiter_ends(c2.waiter_in(&e, &outside), 5).await;
    assert_eq!((code, said.as_str()), (Some(0), ""));
    assert!(!link(&c2).exists());

    // `hook wait` registers at every `SessionStart` and at `Stop`, also in a Claude Code that started
    // before the plugin was loaded or the workspace made: the person is told at each of them.
    let notice = serde_json::json!({"systemMessage": format!(
        "smurg: this Claude Code becomes an agent of the workspace {ws_name}; other members' mail and tasks can wake it (smurg session leave to stop)"
    )});
    let c5 = OwnClaude::start();
    for source in ["compact", "fork", "resume"] {
        let mut v = session_start(&e.proj);
        v["source"] = source.into();
        assert_eq!(c5.hook(&e, "SessionStart", v).await, notice, "{source}");
    }
    let stop = |dir: &Path| serde_json::json!({"hook_event_name": "Stop", "cwd": dir.to_string_lossy()});
    assert_eq!(c5.hook(&e, "Stop", stop(&e.proj)).await, notice);
    assert_eq!(c2.hook(&e, "Stop", stop(&outside)).await, serde_json::json!({}));
    drop(c5);

    // Registered by hand from a folder outside the workspace while there is only one workspace: the
    // only-workspace fallback (the waiting hook registers it again after a restart, below).
    let c4 = OwnClaude::start();
    let o = c4
        .command_in(&e, &outside, &["session", "register", "--name", "by-hand"])
        .output()
        .await
        .unwrap();
    assert!(o.status.success(), "{}", err_of(&o));

    // A workspace whose folder is the home folder: no notice, no register.
    let o = e.cli(&["workspace", "create", hm.to_str().unwrap()]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let mut notice = c2.command_in(&e, &hm, &["hook", "SessionStart"]);
    notice
        .env("HOME", &hm)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    let mut child = notice.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(session_start(&hm).to_string().as_bytes())
        .await
        .unwrap();
    drop(stdin);
    let out = child.wait_with_output().await.unwrap();
    assert_eq!(out_of(&out).trim(), "{}");
    let (code, _) = waiter_ends(c2.waiter_in(&e, &hm), 5).await;
    assert_eq!(code, Some(0));
    assert!(!link(&c2).exists());

    // Auto-register off: no notice, no register; on again: it registers.
    let o = e.cli(&["settings", "--auto-register", "off"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert_eq!(
        c2.hook(&e, "SessionStart", session_start(&e.proj)).await,
        serde_json::json!({})
    );
    let (code, _) = waiter_ends(c2.waiter(&e), 5).await;
    assert_eq!(code, Some(0));
    assert!(!link(&c2).exists());
    let o = e.cli(&["settings", "--auto-register", "on"]).await;
    assert!(o.status.success(), "{}", err_of(&o));

    // After `smurg session leave` it is not registered by itself again (by hand it may).
    let o = c.cli(&e, &["session", "leave"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let (code, _) = waiter_ends(waiting, 5).await;
    assert_eq!(code, Some(0));
    wait_for("the link file to go", 5, || !link(&c).exists()).await;
    let (code, _) = waiter_ends(c.waiter(&e), 5).await;
    assert_eq!(code, Some(0));
    assert!(!link(&c).exists());
    // Its next `SessionStart` (`/clear`, a resume) says nothing about becoming an agent.
    let mut clear = session_start(&e.proj);
    clear["source"] = "clear".into();
    assert_eq!(
        c.hook(&e, "SessionStart", clear.clone()).await,
        serde_json::json!({})
    );
    let o = c.cli(&e, &["session", "register"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let o = c.cli(&e, &["session", "leave"]).await;
    assert!(o.status.success(), "{}", err_of(&o));

    // A clean stop and a new daemon: the waiting hooks register their Claude Codes again under the
    // same names, the one the plugin registered and one registered by hand outside the workspace.
    let c3 = OwnClaude::start();
    let w3 = c3.waiter(&e);
    let d = e.d.clone();
    let third = move || {
        d.local_sessions(&ws)
            .into_iter()
            .find(|s| s.status != SessionStatus::Exited && s.external && s.name != "by-hand")
    };
    wait_for("the plugin to register it", 10, || {
        link(&c3).exists() && third().is_some()
    })
    .await;
    let name3 = third().unwrap().name;
    let w4 = c4.waiter_in(&e, &outside);
    e.hook_waits(&e.live(&name3).unwrap().id).await;
    e.hook_waits(&e.live("by-hand").unwrap().id).await;
    e.stop_and_start().await;
    let t0 = Instant::now();
    let d = e.d.clone();
    let ws = e.ws;
    let live = |name: &str| {
        d.local_sessions(&ws)
            .into_iter()
            .any(|s| s.name == name && s.status != SessionStatus::Exited)
    };
    wait_for("both to be registered again", 10, || {
        live(&name3) && live("by-hand")
    })
    .await;
    assert!(t0.elapsed() < Duration::from_secs(10));
    assert_eq!(e.live(&name3).unwrap().status, SessionStatus::Idle);
    assert!(e.live("by-hand").unwrap().external);
    drop((w3, w4));
    assert!(link(&c3).exists() && link(&c4).exists());
    // The Claude Code that left still gets no notice and is not registered by itself.
    assert_eq!(c.hook(&e, "SessionStart", clear).await, serde_json::json!({}));
    let (code, _) = waiter_ends(c.waiter(&e), 5).await;
    assert_eq!(code, Some(0));
    assert!(!link(&c).exists());
}

/// Mail an agent of this account writes while it works for another member is marked as that member's
/// text (`for_member`), also the result of a task such an agent gave.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mail_from_a_member_session_is_not_your_own() {
    let e = env().await;
    let ann = admit_ann(&e).await;
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    std::fs::write(e.proj.join("sub.txt"), "task-done: succeeded all done\n").unwrap();
    let a = task_from_ann(
        &e,
        &ann,
        "mail",
        &format!(
            "run: smurg send --to {} --kind status --subject from-ann-task --body hello\n\
             run: smurg task start --to {MACHINE} --spec-file sub.txt --title sub",
            Env::addr("b")
        ),
    )
    .await;
    e.wait_output(&b.id, "Subject: from-ann-task").await;
    let out = e.output(&b.id);
    assert!(
        out.contains("an agent of your user that works for another member"),
        "{out}"
    );
    let m = e
        .mail()
        .await
        .into_iter()
        .find(|m| m.mail.subject == "from-ann-task")
        .unwrap();
    assert!(m.mail.for_member && !m.from_own, "{m:?}");

    // The sub-task's worker works for Ann too; its result is marked the same way.
    e.wait_or_show("the result", 30, || {
        futures_block(e.mail())
            .iter()
            .any(|m| m.mail.kind == MailKind::Result && m.mail.to.to_string() == Env::addr(&a.name))
    })
    .await;
    let r = e
        .mail()
        .await
        .into_iter()
        .find(|m| m.mail.kind == MailKind::Result)
        .unwrap();
    assert!(r.mail.for_member && !r.from_own, "{r:?}");
    e.wait_output(&a.id, "Kind: result").await;
    let out = e.output(&a.id);
    assert!(
        out.contains("an agent of your user that works for another member"),
        "{out}"
    );
    let sub = e.tasks().await.into_iter().find(|t| t.title == "sub").unwrap();
    assert_eq!(sub.state, TaskState::Done);
}

impl Env {
    /// `smurg <args>` as the session `s` (its variables, as smurg sets them in the session).
    async fn cli_as(&self, s: &SessionInfo, token: &str, args: &[&str]) -> Output {
        let mut c = tokio::process::Command::new(SMURG);
        without_session_env(c.as_std_mut());
        c.args(args)
            .current_dir(&self.proj)
            .env("SMURG_HOME", &self.home)
            .env("SMURG_SESSION", s.id.to_string())
            .env("SMURG_SESSION_TOKEN", token)
            .output()
            .await
            .unwrap()
    }

    /// `task.start` with the owner token and a request id of its own.
    async fn owner_task(&self, rid: &str, to: &str, title: &str) -> Result<Task, ErrorBody> {
        let mut c = self.conn().await;
        let id = RequestId::Str(rid.into());
        c.send_id(
            id.clone(),
            TaskStartParams {
                workspace: None,
                to: to.parse().unwrap(),
                spec: "hold: 1".into(),
                title: Some(title.into()),
                worktree: WorktreeSpec::Current,
            },
            self.owner(),
        )
        .await;
        c.response(&id).await.into_result().map(|r: TaskOneResult| r.task)
    }
}

/// A task from Ann's agent for the running agent `agent` of this machine (as Ann's machine offers it).
async fn ann_task_for(e: &Env, user: &UserId, rid: &str, agent: &SessionInfo, depth: u8) -> TaskUpdate {
    let spec = TaskSpec {
        id: smurg_proto::ids::TaskId::derive("ann-session", rid),
        workspace: e.ws,
        from: "ann-pc/claude-1".parse().unwrap(),
        from_user: user.clone(),
        title: format!("ann {rid}"),
        spec: format!("hold: 1\nann says {rid}"),
        worktree: WorktreeSpec::Current,
        created_at: 1,
        depth,
        owner_chain: false,
        to_agent: Some(TaskAgent {
            name: agent.name.clone(),
            session: agent.id,
        }),
    };
    e.d.incoming_task(e.ws, spec).await.unwrap()
}

/// The task id in the first line of `smurg task start`.
fn task_id_of(o: &Output) -> String {
    out_of(o)
        .split_whitespace()
        .nth(1)
        .unwrap_or_else(|| panic!("{}{}", out_of(o), err_of(o)))
        .to_string()
}

/// A task or mail for a registered Claude Code that has not loaded the plugin (no hook of it came): it
/// is given or delivered, and the sender is told that smurg cannot wake it. Once a hook came, or for
/// an agent smurg started, nothing is said.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_sender_is_told_when_smurg_cannot_wake_the_agent() {
    let e = env().await;
    let (a2, t2) = start_with_token(&e, "a2").await;
    let (a1, _) = start_with_token(&e, "a1").await;
    let c = OwnClaude::start();
    c.register(&e, "quiet").await;
    let to = Env::addr("quiet");
    let note = "smurg cannot wake it (it has not loaded smurg's plugin, or it is an Antigravity its user started): it sees the";
    let o = e
        .cli_as(
            &a2,
            &t2,
            &[
                "task",
                "start",
                "--to",
                &to,
                "--spec",
                "when you can",
                "--title",
                "q",
            ],
        )
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    let t = task_id_of(&o);
    assert_eq!(
        out_of(&o).lines().next().unwrap(),
        format!(
            "task {t} was given to {to}. smurg cannot wake it (it has not loaded smurg's plugin, or it is an Antigravity its user started): it sees the task when its user next writes to it."
        )
    );
    let o = e
        .cli_as(
            &a2,
            &t2,
            &[
                "--json", "task", "start", "--to", &to, "--spec", "again", "--title", "q2",
            ],
        )
        .await;
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["cannot_wake"], true, "{v}");
    let o = e.cli_as(&a2, &t2, &["send", "--to", &to, "--body", "hi"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(
        out_of(&o).contains(&format!("{note} mail when its user next writes to it.")),
        "{}",
        out_of(&o)
    );
    // An agent smurg started: nothing to say.
    let o = e
        .cli_as(&a2, &t2, &["send", "--to", &Env::addr("a1"), "--body", "hi"])
        .await;
    assert!(!out_of(&o).contains("cannot wake"), "{}", out_of(&o));
    e.wait_status(&a1.id, SessionStatus::Idle).await;
    // Once a hook of the Claude Code came, the plugin is loaded.
    c.hook(
        &e,
        "PreToolUse",
        serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Read",
            "cwd": e.proj.to_string_lossy()}),
    )
    .await;
    let o = e
        .cli_as(&a2, &t2, &["send", "--to", &to, "--body", "hi again"])
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(!out_of(&o).contains("cannot wake"), "{}", out_of(&o));
}

/// A Claude Code the plugin's `hook wait` registered has sent no other hook yet, but its hook waits:
/// mail and a task for it say nothing about waking, and the hook is woken. The same after a daemon
/// restart, when the waiting hook registered it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claude_code_the_plugin_registered_can_be_woken() {
    let mut e = self_registering_env().await;
    let c = OwnClaude::start();
    let home = e.home.clone();
    let link = home.join(format!("run/external/{}.json", c.pid()));
    let w = c.waiter(&e);
    wait_for("the plugin to register it", 10, || link.exists()).await;
    let name =
        e.d.local_sessions(&e.ws)
            .into_iter()
            .find(|s| s.status != SessionStatus::Exited && s.external)
            .unwrap()
            .name;
    let to = Env::addr(&name);
    let (a2, t2) = start_with_token(&e, "a2").await;
    let o = e.cli_as(&a2, &t2, &["send", "--to", &to, "--body", "hi"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(!out_of(&o).contains("cannot wake"), "{}", out_of(&o));
    let (code, said) = waiter_ends(w, 20).await;
    assert_eq!(code, Some(2), "{said}");
    assert!(said.contains("smurg message"), "{said}");

    // Its hook waits again; a task for it says nothing about waking either, and wakes it. (A hook
    // that did not wait yet would leave the task's note to the next one.)
    let id = e.live(&name).unwrap().id;
    let w = c.waiter(&e);
    e.hook_waits(&id).await;
    let o = e
        .cli_as(
            &a2,
            &t2,
            &[
                "--json", "task", "start", "--to", &to, "--spec", "hold: 1", "--title", "q",
            ],
        )
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(v.get("cannot_wake").is_none(), "{v}");
    let (code, said) = waiter_ends(w, 20).await;
    assert_eq!(code, Some(2), "{said}");

    // Registered again by its waiting hook after a restart: still nothing about waking.
    let w = c.waiter(&e);
    e.hook_waits(&id).await;
    e.stop_and_start().await;
    let d = e.d.clone();
    let ws = e.ws;
    wait_for("it to be registered again", 10, || {
        d.local_sessions(&ws)
            .into_iter()
            .any(|s| s.name == name && s.status != SessionStatus::Exited)
    })
    .await;
    let (b2, tb) = start_with_token(&e, "b2").await;
    let o = e
        .cli_as(&b2, &tb, &["send", "--to", &to, "--body", "hi again"])
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(!out_of(&o).contains("cannot wake"), "{}", out_of(&o));
    let (code, said) = waiter_ends(w, 20).await;
    assert_eq!(code, Some(2), "{said}");
}

/// A registered Claude Code that gave a task keeps it after the daemon restarted: registered again
/// under the same name (also without naming it), it is the requester (its stored session has ended),
/// sees the task in `task list` and `task show` and may send about it. Another name may not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_requester_registered_again_after_a_restart_keeps_its_tasks() {
    let mut e = env().await;
    let c = OwnClaude::start();
    c.register(&e, "asker").await;
    let (b1, _) = start_with_token(&e, "b1").await;
    e.wait_status(&b1.id, SessionStatus::Idle).await;
    let o = c
        .cli(
            &e,
            &[
                "task",
                "start",
                "--to",
                &Env::addr("b1"),
                "--spec",
                "look",
                "--title",
                "kept",
            ],
        )
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    let t = task_id_of(&o);
    e.restart(Timings::default()).await;
    // Registered again without a name: the name it had.
    let o = c.cli(&e, &["session", "register"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(
        out_of(&o).contains(&format!("registered as {}", Env::addr("asker"))),
        "{}",
        out_of(&o)
    );
    let o = c.cli(&e, &["task", "list"]).await;
    assert!(out_of(&o).contains(&t), "{}{}", out_of(&o), err_of(&o));
    let o = c.cli(&e, &["task", "show", &t]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let (b2, _) = start_with_token(&e, "b2").await;
    e.wait_status(&b2.id, SessionStatus::Idle).await;
    let o = c
        .cli(
            &e,
            &[
                "send",
                "--to",
                &Env::addr("b2"),
                "--task",
                &t,
                "--body",
                "about it",
            ],
        )
        .await;
    assert!(o.status.success(), "{}", err_of(&o));

    // Under another name it is not the requester.
    let o = c.cli(&e, &["session", "leave"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let o = c.cli(&e, &["session", "register", "--name", "other"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let o = c.cli(&e, &["task", "list"]).await;
    assert!(!out_of(&o).contains(&t), "{}", out_of(&o));
    let o = c
        .cli(
            &e,
            &[
                "send",
                "--to",
                &Env::addr("b2"),
                "--task",
                &t,
                "--body",
                "about it",
            ],
        )
        .await;
    assert!(err_of(&o).contains("error: forbidden:"), "{}", err_of(&o));
}

/// A task that was never held, for a running agent that exits after the checks of the offer and
/// before the task is given: the caller gets `conflict` "has exited" (what the checks answer) and no
/// record of it is left (it is no failed task that someone must be told about), and the interface was
/// never shown it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_for_an_agent_that_exits_before_it_is_given() {
    let timings = Timings {
        give_task_delay: Duration::from_secs(5),
        ..Timings::default()
    };
    let e = env_with(false, timings, None).await;
    let (a1, _) = start_with_token(&e, "a1").await;
    e.wait_status(&a1.id, SessionStatus::Idle).await;
    let mut events = e.conn().await;
    let sub = events
        .send(
            SubscribeParams {
                workspace: None,
                topics: vec![Topic::Tasks],
            },
            e.owner(),
        )
        .await;
    assert!(events.response(&sub).await.ok);
    let to_a1 = Env::addr("a1");
    let give = e.api(TaskStartParams {
        workspace: None,
        to: to_a1.parse().unwrap(),
        spec: "look at it".into(),
        title: Some("gone".into()),
        worktree: WorktreeSpec::Current,
    });
    let close = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        e.api(SessionCloseParams::of(a1.id)).await.unwrap();
        e.wait_status(&a1.id, SessionStatus::Exited).await;
    };
    let (given, ()) = tokio::join!(give, close);
    let err = given.unwrap_err();
    assert_eq!(err.code, smurg_proto::ErrorCode::Conflict, "{err:?}");
    assert_eq!(err.message, format!("the agent {to_a1} has exited"));
    assert!(e.tasks().await.is_empty(), "{:?}", e.tasks().await);
    let mut shown = Vec::new();
    while let Some(m) = events.try_next_msg(1).await {
        if let ServerMessage::Event(Event::Tasks(t)) = m {
            shown.push(t.task);
        }
    }
    assert!(shown.is_empty(), "{shown:?}");
}

/// Section 8: `smurg task start --to <machine>/<session>` gives the task to that running agent as mail
/// of kind `task`, which wakes it; the agent finishes it with `task done`, keeps its standing, and
/// loses every task it works on when it ends. The target is checked (exited, a shell, the requester,
/// a new worktree, at most eight tasks, also at once), the grant applies (held, then given; a target
/// gone before the allow fails it), and an agent's depth is that of its deepest task.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn task_to_a_running_agent() {
    let e = env().await;
    let (a1, t1) = start_with_token(&e, "a1").await;
    let (a2, t2) = start_with_token(&e, "a2").await;
    e.wait_status(&a1.id, SessionStatus::Idle).await;
    let to_a1 = Env::addr("a1");

    // a2 gives a1 a task: a1 is woken and sees it in `smurg check`; a reply is refused.
    let o = e
        .cli_as(
            &a2,
            &t2,
            &[
                "task",
                "start",
                "--to",
                &to_a1,
                "--spec",
                "reply: try\nlook at it",
                "--title",
                "one",
            ],
        )
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(
        out_of(&o).contains(&format!("was given to {to_a1}, which works on it now")),
        "{}",
        out_of(&o)
    );
    let one = task_id_of(&o);
    e.wait_output(&a1.id, "[prompt] You have 1 smurg message(s). Run: smurg check")
        .await;
    e.wait_output(&a1.id, &format!("this mail is task {one}")).await;
    let out = e.output(&a1.id);
    assert!(out.contains("Kind: task"), "{out}");
    assert!(out.contains("Subject: Task: one"), "{out}");
    assert!(out.contains("smurg gave you this task."), "{out}");
    assert!(
        out.contains("It was written by another agent of your own user."),
        "{out}"
    );
    assert!(out.contains("| look at it"), "{out}");
    assert!(
        out.contains(&format!("Finish with: smurg task done --id {one}")),
        "{out}"
    );
    assert!(
        out.contains(&format!(
            "error: bad_request: this mail is task {one}: finish it with smurg task done --id {one}"
        )),
        "{out}"
    );
    let given = e
        .mail()
        .await
        .into_iter()
        .find(|m| m.mail.kind == MailKind::Task)
        .unwrap();
    assert_eq!(given.mail.to.to_string(), to_a1);
    assert!(given.from_own && !given.mail.for_member, "{given:?}");
    assert!(
        given.reply_command.starts_with("smurg task done --id"),
        "{given:?}"
    );
    let o = e
        .cli_as(
            &a1,
            &t1,
            &[
                "task",
                "done",
                "--id",
                &one,
                "--outcome",
                "succeeded",
                "--body",
                "did one",
            ],
        )
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    e.wait_or_show("a2's result", 20, || {
        futures_block(e.mail())
            .iter()
            .any(|m| m.mail.kind == MailKind::Result && m.mail.to.to_string() == Env::addr("a2"))
    })
    .await;
    let o = e.cli_as(&a1, &t1, &["session", "me"]).await;
    assert!(out_of(&o).contains("people commands: yes"), "{}", out_of(&o));

    // An agent that ends loses every task it works on; the unread task mail makes no inbox item.
    let a3 = e.start("a3", Some("hold: 60")).await;
    e.wait_status(&a3.id, SessionStatus::Working).await;
    let mut lost = Vec::new();
    for t in ["two", "three"] {
        let o = e
            .cli_as(
                &a2,
                &t2,
                &[
                    "task",
                    "start",
                    "--to",
                    &Env::addr("a3"),
                    "--spec",
                    "hold: 1",
                    "--title",
                    t,
                ],
            )
            .await;
        assert!(o.status.success(), "{}", err_of(&o));
        lost.push(task_id_of(&o));
    }
    e.api(SessionCloseParams::of(a3.id)).await.unwrap();
    e.wait_or_show("both tasks lost", 30, || {
        let tasks = futures_block(e.tasks());
        lost.iter().all(|id| {
            tasks
                .iter()
                .any(|t| &t.id.to_string() == id && t.state == TaskState::Lost)
        })
    })
    .await;
    e.wait_or_show("two escalations", 20, || {
        futures_block(e.mail())
            .iter()
            .filter(|m| m.mail.kind == MailKind::Escalation && m.mail.subject.starts_with("Task lost"))
            .count()
            == 2
    })
    .await;
    let mail = e.mail().await;
    let task_mail: Vec<&MailView> = mail
        .iter()
        .filter(|m| m.mail.kind == MailKind::Task && m.mail.to.to_string() == Env::addr("a3"))
        .collect();
    assert_eq!(task_mail.len(), 2);
    assert!(task_mail.iter().all(|m| m.read), "{task_mail:?}");
    let items = e.api(InboxListParams::default()).await.unwrap().items;
    assert!(
        !items.iter().any(
            |i| matches!(&i.item, InboxItemKind::OrphanResult { mail, .. } if mail.kind == MailKind::Task)
        ),
        "{items:?}"
    );

    // The checks of the target.
    let o = e
        .cli_as(
            &a2,
            &t2,
            &["task", "start", "--to", &Env::addr("a3"), "--spec", "x"],
        )
        .await;
    assert!(
        err_of(&o).contains("error: conflict: the agent"),
        "{}",
        err_of(&o)
    );
    assert!(err_of(&o).contains("has exited"), "{}", err_of(&o));
    let o = e
        .cli_as(
            &a2,
            &t2,
            &[
                "task",
                "start",
                "--to",
                &to_a1,
                "--spec",
                "x",
                "--worktree",
                "new:x",
            ],
        )
        .await;
    assert!(
        err_of(&o).contains("error: bad_request: a running agent works where it is"),
        "{}",
        err_of(&o)
    );
    let o = e
        .cli_as(&a1, &t1, &["task", "start", "--to", &to_a1, "--spec", "x"])
        .await;
    assert!(
        err_of(&o).contains("error: bad_request: you cannot give a task to yourself"),
        "{}",
        err_of(&o)
    );
    e.api(SessionStartParams {
        workspace: None,
        machine: None,
        kind: SessionKind::Shell,
        agent: None,
        name: Some("sh".into()),
        worktree: None,
        title: None,
        prompt: None,
        cols: None,
        rows: None,
    })
    .await
    .unwrap();
    let o = e
        .cli_as(
            &a2,
            &t2,
            &["task", "start", "--to", &Env::addr("sh"), "--spec", "x"],
        )
        .await;
    assert!(
        err_of(&o).contains("is not an agent (it is a shell)"),
        "{}",
        err_of(&o)
    );
    let o = e
        .cli_as(
            &a2,
            &t2,
            &["task", "start", "--to", &Env::addr("nobody"), "--spec", "x"],
        )
        .await;
    assert!(
        err_of(&o).contains("error: not_found: no running agent"),
        "{}",
        err_of(&o)
    );

    // At most eight tasks on one agent, one after another and at once.
    let cap = e.start("cap", Some("hold: 60")).await;
    for i in 0..8 {
        let t = e
            .owner_task(&format!("cap-{i}"), &Env::addr("cap"), "c")
            .await
            .unwrap();
        assert_eq!(t.state, TaskState::Running);
    }
    let err = e.owner_task("cap-8", &Env::addr("cap"), "c").await.unwrap_err();
    assert_eq!(err.code, smurg_proto::ErrorCode::Conflict, "{err:?}");
    assert!(err.message.contains("already works on 8 tasks"), "{err:?}");
    let _ = cap;
    let _burst = e.start("burst", Some("hold: 60")).await;
    let mut calls = Vec::new();
    for i in 0..9 {
        let sock = e.home.join("run/daemon.sock");
        let auth = e.owner();
        let to = Env::addr("burst");
        calls.push(tokio::spawn(async move {
            let mut c = Client::connect(&sock).await;
            let id = RequestId::Str(format!("burst-{i}"));
            c.send_id(
                id.clone(),
                TaskStartParams {
                    workspace: None,
                    to: to.parse().unwrap(),
                    spec: "hold: 1".into(),
                    title: Some("b".into()),
                    worktree: WorktreeSpec::Current,
                },
                auth,
            )
            .await;
            c.response(&id).await.into_result::<TaskOneResult>()
        }));
    }
    let mut ok = 0;
    for c in calls {
        match c.await.unwrap() {
            Ok(r) => {
                assert_eq!(r.task.state, TaskState::Running);
                ok += 1;
            }
            Err(e) => assert_eq!(e.code, smurg_proto::ErrorCode::Conflict, "{e:?}"),
        }
    }
    assert_eq!(ok, 8);

    // A registered Claude Code of the owner takes tasks too, also Ann's, and keeps its standing.
    let ann = admit_ann(&e).await;
    let c = OwnClaude::start();
    let own = c.register(&e, "own").await;
    let o = e
        .cli_as(
            &a2,
            &t2,
            &["task", "start", "--to", &Env::addr("own"), "--spec", "hold: 1"],
        )
        .await;
    // It has sent no hook yet (no plugin loaded), so smurg says that it cannot wake it.
    assert!(
        out_of(&o).contains("smurg cannot wake it (it has not loaded smurg's plugin, or it is an Antigravity its user started)"),
        "{}{}",
        out_of(&o),
        err_of(&o)
    );
    let up = ann_task_for(&e, &ann, "to-own", &own, 1).await;
    assert_eq!(up.state, TaskState::Running, "{up:?}");
    assert_eq!(up.session.map(|a| a.to_string()), Some(Env::addr("own")));
    let m = e
        .mail()
        .await
        .into_iter()
        .find(|m| m.mail.kind == MailKind::Task && m.mail.from_user == ann)
        .unwrap();
    assert!(!m.from_own && !m.mail.for_member, "{m:?}");
    let o = c.cli(&e, &["session", "me"]).await;
    assert!(
        out_of(&o).contains("people commands: yes (your user's own agent)"),
        "{}",
        out_of(&o)
    );
    let o = c
        .cli(&e, &["grant", "Ann", "--role", "viewer", "--mail", "ask"])
        .await;
    assert!(o.status.success(), "{}", err_of(&o));

    // Ann asks first now: her task waits, then the allow gives it.
    let up = ann_task_for(&e, &ann, "held", &a1, 1).await;
    assert_eq!(up.state, TaskState::Held, "{up:?}");
    let o = e.cli(&["inbox"]).await;
    assert!(
        out_of(&o).contains("held task from Ann (ann-pc/claude-1) for your agent a1"),
        "{}",
        out_of(&o)
    );
    let item = e.api(InboxListParams::default()).await.unwrap().items;
    let item = item
        .iter()
        .find(|i| matches!(i.item, InboxItemKind::HeldTask { .. }))
        .unwrap()
        .id;
    e.api(InboxAnswerParams {
        workspace: None,
        item,
        answer: InboxAnswer::Allow,
    })
    .await
    .unwrap();
    let held = e
        .tasks()
        .await
        .into_iter()
        .find(|t| t.title == "ann held")
        .unwrap();
    assert_eq!(held.state, TaskState::Running, "{held:?}");
    assert_eq!(held.session.map(|a| a.to_string()), Some(to_a1.clone()));

    // A target gone before the allow fails the task.
    let a5 = e.start("a5", Some("hold: 60")).await;
    let up = ann_task_for(&e, &ann, "gone", &a5, 1).await;
    assert_eq!(up.state, TaskState::Held, "{up:?}");
    e.api(SessionCloseParams::of(a5.id)).await.unwrap();
    e.wait_status(&a5.id, SessionStatus::Exited).await;
    let item = e
        .api(InboxListParams::default())
        .await
        .unwrap()
        .items
        .into_iter()
        .find(|i| matches!(&i.item, InboxItemKind::HeldTask { task, .. } if task.title == "ann gone"))
        .unwrap()
        .id;
    e.api(InboxAnswerParams {
        workspace: None,
        item,
        answer: InboxAnswer::Allow,
    })
    .await
    .unwrap();
    let gone = e
        .tasks()
        .await
        .into_iter()
        .find(|t| t.title == "ann gone")
        .unwrap();
    assert_eq!(gone.state, TaskState::Failed, "{gone:?}");
    assert!(
        gone.result
            .as_ref()
            .is_some_and(|r| r.body.contains("exited before the task was allowed")),
        "{gone:?}"
    );

    // Depth: a1 works on a task of depth 1 and is given one of depth 2: a task it starts would be 3.
    let o = e.cli(&["grant", "Ann", "--mail", "allow"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let up = ann_task_for(&e, &ann, "deep", &a1, 2).await;
    assert_eq!(up.state, TaskState::Running, "{up:?}");
    let o = e
        .cli_as(&a1, &t1, &["task", "start", "--to", MACHINE, "--spec", "x"])
        .await;
    assert!(err_of(&o).contains("error: forbidden:"), "{}", err_of(&o));
    assert!(err_of(&o).contains("2 levels deep"), "{}", err_of(&o));
}

impl Env {
    /// Stops the daemon, runs `between` (on the state folder), and starts the daemon again.
    async fn restart_with(&mut self, between: impl FnOnce(&Path)) {
        self.d.close_sessions();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline
            && self
                .d
                .local_sessions(&self.ws)
                .iter()
                .any(|s| s.status != SessionStatus::Exited)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if let Some(h) = self.handle.take() {
            h.shutdown().await;
        }
        between(&self.home);
        let h = Daemon::start(config(&self.home, Timings::default(), None))
            .await
            .unwrap();
        self.d = h.daemon().clone();
        self.handle = Some(h);
    }
}

/// A task from Ann to this machine (as Ann's machine offers it); its state.
async fn ann_task_state(e: &Env, user: &UserId, rid: &str) -> TaskState {
    let spec = TaskSpec {
        id: smurg_proto::ids::TaskId::derive("ann-session", rid),
        workspace: e.ws,
        from: "ann-pc/claude-1".parse().unwrap(),
        from_user: user.clone(),
        title: format!("ann {rid}"),
        spec: "hold: 30".into(),
        worktree: WorktreeSpec::Current,
        created_at: 1,
        depth: 1,
        owner_chain: false,
        to_agent: None,
    };
    e.d.incoming_task(e.ws, spec).await.unwrap().state
}

/// What `config.json` says about the machine's default grant.
fn config_default(home: &Path) -> Option<Grant> {
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join("config.json")).unwrap()).unwrap();
    v.get("grant_default")
        .map(|g| serde_json::from_value(g.clone()).unwrap())
}

/// Section 3 rule 2: the machine's default grant (built in since 0.9.3: agent, mail: allow) lets mail and
/// tasks from a member without a grant of their own through; `grant --default --role viewer` closes
/// typing and `--mail ask` with it holds both; `--role agent` opens it again;
/// partial grants fill from the effective grant; `--reset` follows the default again; `always` on a
/// held task opens the member's mail setting and runs it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_grant() {
    let mut e = env().await;
    let user = admit_ann(&e).await;
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;

    // built in: Ann's mail is delivered and wakes B; her task to this machine runs
    assert!(
        !e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "d1", "reply: hi"))
            .unwrap(),
        "delivered"
    );
    e.wait_output(&b.id, "You have").await;
    assert_eq!(ann_task_state(&e, &user, "d1").await, TaskState::Running);
    assert!(
        e.d.local_sessions(&e.ws)
            .iter()
            .any(|s| s.name.starts_with("task-")),
        "a session started for the task"
    );
    let o = e.cli(&["members"]).await;
    let out = out_of(&o);
    assert!(
        out.starts_with("default for members without a grant of their own: agent, mail allow\n  members of your workspaces can watch and type into the sessions on this computer and send its agents prompts (to close it: smurg grant --default --role viewer)"),
        "{out}"
    );
    assert!(out.contains("agent, mail allow (default)"), "{out}");
    let st = e.api(StatusParams {}).await.unwrap();
    assert_eq!(
        (st.default_grant, st.auto_register),
        (Grant::MEMBER_DEFAULT, true)
    );

    // a partial grant takes the other field from the effective grant (mail: allow)
    let o = e.cli(&["grant", "Ann", "--role", "editor"]).await;
    assert!(
        out_of(&o).contains("now has role editor and mail allow on this machine"),
        "{}{}",
        out_of(&o),
        err_of(&o)
    );
    let grants = e.ws_dir().join("grants.json");
    wait_for("the stored grant", 10, || {
        std::fs::read(&grants)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|v| v[user.to_string()] == serde_json::json!({"role": "editor", "mail": "allow"}))
    })
    .await;
    let m = e.api(MembersParams::default()).await.unwrap();
    let ann = m.members.iter().find(|x| x.name == "Ann").unwrap();
    assert!(!ann.grant_is_default);
    assert!(!out_of(&e.cli(&["members"]).await).contains("(default)"));

    // --reset: Ann follows the default again; --reset with --role or --default is a usage error
    let o = e.cli(&["grant", "Ann", "--reset"]).await;
    assert!(
        out_of(&o).contains("follows this machine's default again (role agent, mail allow)"),
        "{}{}",
        out_of(&o),
        err_of(&o)
    );
    let o = e.cli(&["grant", "Ann", "--reset", "--role", "viewer"]).await;
    assert_eq!(o.status.code(), Some(2), "{}", err_of(&o));
    // --reset with --default is a usage error too, not a silent read of the default
    let o = e.cli(&["grant", "--default", "--reset"]).await;
    assert_eq!(o.status.code(), Some(2), "{}", err_of(&o));
    let m = e.api(MembersParams::default()).await.unwrap();
    assert!(
        m.members
            .iter()
            .find(|x| x.name == "Ann")
            .unwrap()
            .grant_is_default
    );

    // typing is closed with one command, and opened again with one
    let o = e.cli(&["grant", "--default", "--role", "viewer"]).await;
    assert!(
        out_of(&o).contains(
            "members without a grant of their own now have role viewer and mail allow on this machine (every workspace)"
        ),
        "{}{}",
        out_of(&o),
        err_of(&o)
    );
    assert_eq!(config_default(&e.home), Some(Grant::OLD_MEMBER_DEFAULT));
    let o = e.cli(&["status"]).await;
    assert!(
        out_of(&o).contains("they can watch the sessions on this computer but not type into them; to open it: smurg grant --default --role agent"),
        "{}",
        out_of(&o)
    );
    let o = e.cli(&["grant", "--default", "--role", "agent"]).await;
    assert!(
        out_of(&o).contains("now have role agent and mail allow"),
        "{}{}",
        out_of(&o),
        err_of(&o)
    );
    assert_eq!(config_default(&e.home), Some(Grant::MEMBER_DEFAULT));
    let o = e
        .cli(&["grant", "--default", "--role", "viewer", "--mail", "ask"])
        .await;
    assert!(
        out_of(&o).contains(
            "members without a grant of their own now have role viewer and mail ask on this machine (every workspace)"
        ),
        "{}{}",
        out_of(&o),
        err_of(&o)
    );
    assert_eq!(config_default(&e.home), Some(Grant::CLOSED));
    let o = e.cli(&["grant", "--default"]).await;
    assert!(out_of(&o).contains("role viewer and mail ask"), "{}", out_of(&o));
    let o = e.cli(&["settings"]).await;
    assert!(
        out_of(&o).contains("default grant: viewer, mail ask"),
        "{}",
        out_of(&o)
    );
    assert!(out_of(&o).contains("auto-register: on"), "{}", out_of(&o));
    let o = e.cli(&["status"]).await;
    assert!(
        out_of(&o).contains("default grant: viewer, mail ask"),
        "{}",
        out_of(&o)
    );
    assert!(
        e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "d2", "held"))
            .unwrap(),
        "held"
    );
    assert_eq!(ann_task_state(&e, &user, "d2").await, TaskState::Held);
    assert!(out_of(&e.cli(&["members"]).await).contains("viewer, mail ask (default)"));

    // always on the held task: Ann gets mail: allow (keeping her role), and the task runs
    let items = e.api(InboxListParams::default()).await.unwrap().items;
    let item = items
        .iter()
        .find(|i| matches!(i.item, InboxItemKind::HeldTask { .. }))
        .unwrap();
    let o = e.cli(&["inbox"]).await;
    assert!(
        out_of(&o).contains(&format!(
            "answer: smurg inbox answer {} allow|always|deny",
            item.id
        )),
        "{}",
        out_of(&o)
    );
    let o = e.cli(&["inbox", "answer", &item.id.to_string(), "always"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    wait_for("the task runs", 10, || {
        futures_block(e.tasks())
            .iter()
            .any(|t| t.title == "ann d2" && t.state == TaskState::Running)
    })
    .await;
    let m = e.api(MembersParams::default()).await.unwrap();
    let ann = m.members.iter().find(|x| x.name == "Ann").unwrap();
    assert_eq!(
        (ann.grant, ann.grant_is_default),
        (
            Some(Grant {
                role: Role::Viewer,
                mail: MailPolicy::Allow
            }),
            false
        )
    );
    assert_eq!(ann_task_state(&e, &user, "d3").await, TaskState::Running);

    // a grant stored with mail: ask (as smurg 0.8.3 wrote it) keeps holding under an open default
    let o = e
        .cli(&["grant", "--default", "--role", "agent", "--mail", "allow"])
        .await;
    assert!(o.status.success(), "{}", err_of(&o));
    let ws_dir = e.ws_dir();
    let u = user.to_string();
    e.restart_with(|_| {
        std::fs::write(
            ws_dir.join("grants.json"),
            format!(r#"{{"{u}": {{"role": "viewer", "mail": "ask"}}}}"#),
        )
        .unwrap();
    })
    .await;
    assert_eq!(config_default(&e.home), Some(Grant::MEMBER_DEFAULT));
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    assert!(
        e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "d4", "held"))
            .unwrap()
    );
    assert_eq!(ann_task_state(&e, &user, "d4").await, TaskState::Held);
}

/// 0.9.3: a machine that already ran smurg follows the new built-in default (`agent`) only where its owner
/// never set the default: `config.json` keeps no default until `smurg grant --default` writes one, so a
/// default the owner set (`viewer`, or any other) is kept as it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_earlier_default_is_kept_and_none_follows_the_new_one() {
    let mut e = env().await;
    let user = admit_ann(&e).await;
    // A first start writes no default.
    assert_eq!(config_default(&e.home), None);
    let st = e.api(StatusParams {}).await.unwrap();
    assert_eq!(st.default_grant, Grant::MEMBER_DEFAULT);
    assert_eq!(st.default_grant.role, Role::Agent);
    // A config.json of an earlier smurg whose owner set `viewer`: kept after the update.
    let viewer = serde_json::json!({"grant_default": {"role": "viewer", "mail": "allow"}});
    e.restart_with(|home| std::fs::write(home.join("config.json"), viewer.to_string()).unwrap())
        .await;
    let st = e.api(StatusParams {}).await.unwrap();
    assert_eq!(st.default_grant, Grant::OLD_MEMBER_DEFAULT);
    let m = e.api(MembersParams::default()).await.unwrap();
    let ann = m.members.iter().find(|x| x.user_id == user).unwrap();
    assert_eq!(
        (ann.grant.map(|g| g.role), ann.grant_is_default),
        (Some(Role::Viewer), true)
    );
    // One without a default: the new one.
    e.restart_with(|home| std::fs::write(home.join("config.json"), "{}").unwrap())
        .await;
    let st = e.api(StatusParams {}).await.unwrap();
    assert_eq!(st.default_grant, Grant::MEMBER_DEFAULT);
    // A member's own grant is never touched.
    let o = e.cli(&["grant", "Ann", "--role", "editor"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    e.restart_with(|_| {}).await;
    let m = e.api(MembersParams::default()).await.unwrap();
    let ann = m.members.iter().find(|x| x.user_id == user).unwrap();
    assert_eq!(
        (ann.grant.map(|g| g.role), ann.grant_is_default),
        (Some(Role::Editor), false)
    );
}

/// Section 11: a damaged `grants.json` closes the machine's default grant (viewer, mail: ask), written
/// to `config.json`, so it stays closed after a restart; `grant --default --mail allow` opens it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn damaged_grants_close_the_machine_default() {
    let mut e = env().await;
    let user = admit_ann(&e).await;
    let ws_dir = e.ws_dir();
    e.restart_with(|_| std::fs::write(ws_dir.join("grants.json"), b"{broken").unwrap())
        .await;
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    assert_eq!(config_default(&e.home), Some(Grant::CLOSED));
    let st = e.api(StatusParams {}).await.unwrap();
    assert_eq!(st.default_grant, Grant::CLOSED);
    assert!(
        st.workspaces[0]
            .problems
            .iter()
            .any(|p| p.contains("smurg grant --default --mail allow")),
        "{:?}",
        st.workspaces[0].problems
    );
    assert!(
        e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "g1", "held"))
            .unwrap(),
        "held"
    );
    // still closed after a restart (the set-aside file reads as missing now)
    e.restart_with(|_| {}).await;
    assert_eq!(config_default(&e.home), Some(Grant::CLOSED));
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;
    assert!(
        e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "g2", "held"))
            .unwrap(),
        "held after a restart"
    );
    // Opening the mail keeps the role the closed default has (viewer): a deliberate `viewer` is never
    // opened behind the owner's back.
    let o = e.cli(&["grant", "--default", "--mail", "allow"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert_eq!(config_default(&e.home), Some(Grant::OLD_MEMBER_DEFAULT));
    assert!(
        !e.d.incoming_mail(&e.ws, mail_from_ann(&e, &user, "g3", "delivered"))
            .unwrap(),
        "delivered once opened"
    );
}

// ---------------------------------------------------------------------------------------------------
// The background daemon and `smurg setup` against an older daemon

/// Runs `smurg stop` for a state folder when dropped: a daemon started in the background is re-parented
/// after `setsid`, so nothing else would end it.
#[cfg(target_os = "linux")]
struct StopGuard {
    home: PathBuf,
    fake_home: PathBuf,
}

#[cfg(target_os = "linux")]
impl Drop for StopGuard {
    fn drop(&mut self) {
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        let _ = c
            .arg("stop")
            .env("SMURG_HOME", &self.home)
            .env("HOME", &self.fake_home)
            .output();
        let sock = self.home.join("run/daemon.sock");
        let deadline = Instant::now() + Duration::from_secs(10);
        while sock.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The session id and the process group of a process (`/proc/<pid>/stat`), and whether it is gone
/// (or a zombie).
#[cfg(target_os = "linux")]
fn proc_session(pid: u32) -> Option<(u32, char)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    Some((f.get(3)?.parse().ok()?, f.first()?.chars().next()?))
}

#[cfg(target_os = "linux")]
fn proc_gone(pid: u32) -> bool {
    proc_session(pid).is_none_or(|(_, state)| state == 'Z' || state == 'X')
}

/// The variables of a process (`/proc/<pid>/environ`).
#[cfg(target_os = "linux")]
fn proc_env(pid: u32) -> std::collections::HashMap<String, String> {
    std::fs::read(format!("/proc/{pid}/environ"))
        .unwrap()
        .split(|b| *b == 0)
        .filter_map(|kv| {
            let kv = String::from_utf8_lossy(kv);
            let (k, v) = kv.split_once('=')?;
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

/// The pid and the start time in `run/daemon.started`.
#[cfg(target_os = "linux")]
fn read_marker(home: &Path) -> Option<(u32, u64)> {
    let t = std::fs::read_to_string(home.join("run/daemon.started")).ok()?;
    let mut l = t.lines();
    Some((l.next()?.parse().ok()?, l.next()?.parse().ok()?))
}

/// The time in unix seconds.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Two `smurg daemon --background` at the same time with one state folder (several hooks may start
/// the daemon at once): one daemon runs, both commands succeed, and `run/daemon.started` names the
/// pid of the daemon that runs. A daemon that ends at its start is not taken for a running one
/// because of an older "another smurg daemon is running" line in the log.
#[cfg(target_os = "linux")]
#[test]
fn concurrent_background_starts_give_one_daemon() {
    let tmp = tempfile::Builder::new().prefix("sc").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    let fake_home = tmp.path().join("fh");
    std::fs::create_dir_all(home.join("run")).unwrap();
    std::fs::create_dir_all(&fake_home).unwrap();
    let smurg = |args: &[&str]| -> std::process::Child {
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        c.args(args)
            .env("SMURG_HOME", &home)
            .env("SMURG_CLAUDE_BIN", FAKE)
            .env("HOME", &fake_home)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };

    // An older lock refusal in the log, and a daemon that cannot start (a bad machine name).
    std::fs::write(
        home.join("run/daemon.log"),
        "smurg daemon: another smurg daemon is running (old)\n",
    )
    .unwrap();
    std::fs::write(home.join("config.json"), r#"{"machine_name": "bad name!"}"#).unwrap();
    let o = smurg(&["daemon", "--background"]).wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(1), "{}", out_of(&o));
    assert!(
        err_of(&o).contains("the daemon ended at its start"),
        "{}",
        err_of(&o)
    );
    assert!(read_marker(&home).is_none());
    std::fs::remove_file(home.join("config.json")).unwrap();

    let _guard = StopGuard {
        home: home.clone(),
        fake_home: fake_home.clone(),
    };
    let both = [
        smurg(&["daemon", "--background"]),
        smurg(&["daemon", "--background"]),
    ];
    let outs: Vec<Output> = both.into_iter().map(|c| c.wait_with_output().unwrap()).collect();
    for o in &outs {
        assert_eq!(o.status.code(), Some(0), "{}{}", out_of(o), err_of(o));
    }
    let st = {
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        let o = c
            .args(["--json", "status"])
            .env("SMURG_HOME", &home)
            .env("HOME", &fake_home)
            .output()
            .unwrap();
        serde_json::from_slice::<StatusResult>(&o.stdout).unwrap()
    };
    let (pid, _) = read_marker(&home).expect("run/daemon.started");
    assert_eq!(pid, st.pid, "the marker names the daemon that runs");
    assert!(!proc_gone(pid));
    // One of them started it; the other found it running.
    let said: Vec<String> = outs.iter().map(out_of).collect();
    assert_eq!(
        said.iter()
            .filter(|s| s.contains(&format!("started in the background (pid {pid})")))
            .count()
            + said
                .iter()
                .filter(|s| s.contains(&format!("is running already (pid {pid})")))
                .count(),
        2,
        "{said:?}"
    );
    // Exactly one daemon of this state folder (the losing child ends at once).
    let daemons = || {
        std::fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
            .filter(|p| {
                std::fs::read_link(format!("/proc/{p}/exe")).is_ok_and(|x| x == Path::new(SMURG))
                    && !proc_gone(*p)
            })
            .filter(|p| {
                let env = std::fs::read(format!("/proc/{p}/environ")).unwrap_or_default();
                let cmd = std::fs::read(format!("/proc/{p}/cmdline")).unwrap_or_default();
                env.split(|b| *b == 0)
                    .any(|kv| kv == format!("SMURG_HOME={}", home.display()).as_bytes())
                    && String::from_utf8_lossy(&cmd).contains("--detached-child")
            })
            .count()
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while daemons() != 1 {
        assert!(Instant::now() < deadline, "{} daemons run", daemons());
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `smurg daemon --background`: the daemon leaves the command's session, gets the command's
/// environment minus Claude Code's and smurg's session variables (its sessions lose `SMURG_HOME` and
/// `SMURG_CLAUDE_BIN` too), logs to `run/daemon.log`, and is named by `run/daemon.started` until a
/// `smurg stop` (not a SIGTERM) removes it.
#[cfg(target_os = "linux")]
#[test]
fn background_daemon_detaches_with_a_clean_environment() {
    let tmp = tempfile::Builder::new().prefix("sb").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    let fake_home = tmp.path().join("fh");
    let proj = tmp.path().join("p");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&proj).unwrap();
    let _guard = StopGuard {
        home: home.clone(),
        fake_home: fake_home.clone(),
    };
    let sock = home.join("run/daemon.sock");
    let session = SessionId::generate().unwrap().to_string();
    let smurg = |args: &[&str], dirty: bool| -> Output {
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        c.args(args)
            .env("SMURG_HOME", &home)
            .env("SMURG_CLAUDE_BIN", FAKE)
            .env("HOME", &fake_home)
            .env("ORCA_X", "kept")
            .env("CLAUDE_CODE_USE_BEDROCK", "1");
        if dirty {
            for k in smurg_daemon::config::CHILD_ENV {
                c.env(k, "made-up");
            }
            c.env("SMURG_SOCKET", &sock)
                .env("SMURG_SESSION", &session)
                .env("SMURG_SESSION_TOKEN", "made-up")
                .env("CLAUDE_PID", "999999")
                .env("CLAUDE_CODE_MESSAGING_TOKEN", "secret-ish")
                .env("GIT_EDITOR", "true");
        }
        c.output().unwrap()
    };

    let t0 = Instant::now();
    let o = smurg(&["daemon", "--background"], true);
    assert!(t0.elapsed() < Duration::from_secs(16));
    assert!(o.status.success(), "{}{}", out_of(&o), err_of(&o));
    assert!(
        out_of(&o).contains("started in the background (pid "),
        "{}",
        out_of(&o)
    );
    let (pid, at) = read_marker(&home).expect("run/daemon.started");
    assert!(now_secs().abs_diff(at) < 60, "{at}");
    assert!(out_of(&o).contains(&format!("(pid {pid})")), "{}", out_of(&o));
    assert_eq!(
        std::fs::read_link(format!("/proc/{pid}/exe")).unwrap(),
        Path::new(SMURG)
    );
    let env = proc_env(pid);
    for k in smurg_daemon::config::CHILD_ENV {
        assert!(!env.contains_key(*k), "{k} reached the daemon");
    }
    for k in ["CLAUDE_CODE_MESSAGING_TOKEN", "GIT_EDITOR"] {
        assert!(!env.contains_key(k), "{k} reached the daemon");
    }
    for k in [
        "ORCA_X",
        "SMURG_HOME",
        "SMURG_CLAUDE_BIN",
        "CLAUDE_CODE_USE_BEDROCK",
        "PATH",
        "HOME",
    ] {
        assert!(env.contains_key(k), "{k} did not reach the daemon");
    }
    let (mine, _) = proc_session(std::process::id()).unwrap();
    let (its, _) = proc_session(pid).unwrap();
    assert_ne!(mine, its, "the daemon left the command's session");
    let mode = std::fs::metadata(home.join("run/daemon.log"))
        .unwrap()
        .permissions();
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777, 0o600);

    // Running already; the bridge is not for a background start.
    let o = smurg(&["daemon", "--background"], true);
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(
        out_of(&o).contains(&format!("is running already (pid {pid})")),
        "{}",
        out_of(&o)
    );
    let o = smurg(&["daemon", "--background", "--ui-bridge", "0"], false);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        err_of(&o).contains("error: bad_request: --background and --ui-bridge"),
        "{}",
        err_of(&o)
    );

    // An owner session gets the daemon's environment minus smurg's own variables.
    assert!(
        smurg(&["workspace", "create", proj.to_str().unwrap()], false)
            .status
            .success()
    );
    let envfile = tmp.path().join("session.env");
    let prompt = tmp.path().join("prompt.txt");
    std::fs::write(&prompt, format!("run: env > {}\nhold: 30\n", envfile.display())).unwrap();
    let o = smurg(
        &[
            "session",
            "start",
            "--name",
            "o",
            "--prompt-file",
            prompt.to_str().unwrap(),
        ],
        false,
    );
    assert!(o.status.success(), "{}", err_of(&o));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !std::fs::read_to_string(&envfile).is_ok_and(|t| t.contains("ORCA_X")) {
        assert!(
            Instant::now() < deadline,
            "the session did not write its environment"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let senv = std::fs::read_to_string(&envfile).unwrap();
    for want in ["ORCA_X=kept", "CLAUDE_CODE_USE_BEDROCK=1"] {
        assert!(senv.lines().any(|l| l == want), "{want} is missing:\n{senv}");
    }
    for k in ["CLAUDE_CODE_MESSAGING_TOKEN", "SMURG_HOME", "SMURG_CLAUDE_BIN"] {
        assert!(
            !senv.lines().any(|l| l.starts_with(&format!("{k}="))),
            "{k} reached the session:\n{senv}"
        );
    }

    // A SIGTERM (a restart of the computer) leaves the marker; a background start starts it again.
    let st = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
    assert!(st.success());
    let deadline = Instant::now() + Duration::from_secs(15);
    while !proc_gone(pid) {
        assert!(Instant::now() < deadline, "the daemon did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(read_marker(&home).is_some(), "a SIGTERM removed the marker");
    let log = std::fs::read_to_string(home.join("run/daemon.log")).unwrap();
    assert!(log.trim_end().ends_with("stopped"), "{log}");
    let o = smurg(&["daemon", "--background"], false);
    assert!(o.status.success(), "{}{}", out_of(&o), err_of(&o));
    let (pid2, _) = read_marker(&home).unwrap();
    assert_ne!(pid2, pid);
    let o = smurg(&["stop"], false);
    assert!(o.status.success(), "{}", err_of(&o));
    let deadline = Instant::now() + Duration::from_secs(15);
    while !proc_gone(pid2) {
        assert!(Instant::now() < deadline, "the daemon did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(read_marker(&home).is_none(), "smurg stop left the marker");
}

/// A child process that is killed when dropped.
struct Killed(std::process::Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A daemon that ends may close the connection before its answer to `stop` is out (seen on a slow
/// runner, where `smurg stop` then failed although the daemon stopped). `smurg stop` takes a
/// connection that closes after its request for the stop it is. A socket that reads the request and
/// closes stands for that daemon.
#[test]
fn stop_succeeds_when_the_daemon_ends_before_its_answer() {
    let tmp = tempfile::Builder::new().prefix("st").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    std::fs::create_dir_all(home.join("run")).unwrap();
    // `stop` is the owner's: the command reads the owner's token from the state folder.
    std::fs::write(
        home.join("run").join(smurg_proto::local::OWNER_TOKEN_NAME),
        "made-up\n",
    )
    .unwrap();
    let ending = std::os::unix::net::UnixListener::bind(home.join("run/daemon.sock")).unwrap();
    let asked = std::thread::spawn(move || {
        use std::io::BufRead;
        let (conn, _) = ending.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut line = String::new();
        let _ = std::io::BufReader::new(conn).read_line(&mut line);
        line
    });
    let mut c = std::process::Command::new(SMURG);
    without_session_env(&mut c);
    let o = c.arg("stop").env("SMURG_HOME", &home).output().unwrap();
    let request = asked.join().unwrap();
    assert!(request.contains("\"stop\""), "{request}");
    assert!(o.status.success(), "{}", err_of(&o));
    assert_eq!(out_of(&o).trim(), "the daemon is stopping");
}

/// The plugin starts a daemon that was started in the background again when it is gone (a restart of
/// the computer), then registers its Claude Code; not without the marker (`smurg stop` removes it),
/// not while auto-register is off, not in a run nobody attends and not in a session smurg started. A
/// waiting hook registers its Claude Code again under the same name after a `kill -9` of the daemon
/// and a new start, and a hook that starts while the killed daemon still ends starts it again too. A
/// daemon started in a terminal removes the marker, so its Ctrl-C keeps it stopped.
#[cfg(target_os = "linux")]
#[test]
fn the_plugin_starts_the_daemon_again() {
    let tmp = tempfile::Builder::new().prefix("sp").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    let fake_home = tmp.path().join("fh");
    let proj = tmp.path().join("p");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&proj).unwrap();
    let _guard = StopGuard {
        home: home.clone(),
        fake_home: fake_home.clone(),
    };
    let base = |args: &[&str]| -> std::process::Command {
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        c.args(args)
            .current_dir(&proj)
            .env("SMURG_HOME", &home)
            .env("SMURG_CLAUDE_BIN", FAKE)
            .env("HOME", &fake_home);
        c
    };
    let smurg = |args: &[&str]| -> Output { base(args).output().unwrap() };
    let sock = home.join("run/daemon.sock");
    let running = || std::os::unix::net::UnixStream::connect(&sock).is_ok();
    let wait_until = |what: &str, secs: u64, f: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while !f() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let stop_by = |pid: u32, signal: &str| {
        let st = std::process::Command::new("kill")
            .args([signal, &pid.to_string()])
            .status()
            .unwrap();
        assert!(st.success());
        wait_until("the daemon to end", 15, &|| proc_gone(pid));
    };
    // A Claude Code (a `sleep`) and its `hook wait`, started in the workspace folder.
    let claude = || Killed(std::process::Command::new("sleep").arg("600").spawn().unwrap());
    let hook_wait = |c: &Killed, extra: &[(&str, &str)]| -> Killed {
        let mut cmd = base(&["hook", "wait"]);
        cmd.env("CLAUDECODE", "1")
            .env("CLAUDE_PID", c.0.id().to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        for (k, v) in extra {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            let _ = stdin.write_all(session_start(&proj).to_string().as_bytes());
        }
        Killed(child)
    };
    // The plugin's `SessionStart` hook of that Claude Code: what it prints.
    let notice = |c: &Killed| -> String {
        let mut cmd = base(&["hook", "SessionStart"]);
        cmd.env("CLAUDECODE", "1")
            .env("CLAUDE_PID", c.0.id().to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = cmd.spawn().unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            let _ = stdin.write_all(session_start(&proj).to_string().as_bytes());
        }
        out_of(&child.wait_with_output().unwrap()).trim().to_string()
    };
    let link = |c: &Killed| home.join(format!("run/external/{}.json", c.0.id()));
    let ends_with_0 = |mut w: Killed| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(st) = w.0.try_wait().unwrap() {
                assert_eq!(st.code(), Some(0));
                return;
            }
            assert!(Instant::now() < deadline, "the hook did not end");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let names = || out_of(&smurg(&["session", "list"]));

    // A state folder with a workspace, a marker whose daemon is gone, no daemon.
    let o = smurg(&["daemon", "--background"]);
    assert!(o.status.success(), "{}", err_of(&o));
    let o = smurg(&["workspace", "create", proj.to_str().unwrap()]);
    assert!(o.status.success(), "{}", err_of(&o));
    let (pid, _) = read_marker(&home).unwrap();
    stop_by(pid, "-TERM");
    assert!(read_marker(&home).is_some());
    assert!(!running());

    // Not in a run nobody attends, not in a session smurg started.
    let c0 = claude();
    ends_with_0(hook_wait(&c0, &[("CLAUDE_CODE_SESSION_ATTENDED", "0")]));
    ends_with_0(hook_wait(
        &c0,
        &[
            ("SMURG_SESSION", "s_0123456789abcdef"),
            ("SMURG_SESSION_TOKEN", "made-up"),
        ],
    ));
    assert!(!running());

    // Not while auto-register is off in config.json.
    let config = home.join("config.json");
    let mut cfg: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config).unwrap_or_else(|_| b"{}".to_vec())).unwrap();
    cfg["auto_register"] = false.into();
    std::fs::write(&config, cfg.to_string()).unwrap();
    ends_with_0(hook_wait(&c0, &[]));
    assert!(!running());
    cfg.as_object_mut().unwrap().remove("auto_register");
    std::fs::write(&config, cfg.to_string()).unwrap();

    // The plugin starts it again and registers its Claude Code; the person is told so at the start,
    // while no daemon runs yet (the workspaces are read from the state folder).
    let c1 = claude();
    let ws_name = proj.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(
        notice(&c1),
        serde_json::json!({"systemMessage": format!(
            "smurg: this Claude Code becomes an agent of the workspace {ws_name}; other members' mail and tasks can wake it (smurg session leave to stop)"
        )})
        .to_string()
    );
    assert!(!running());
    let _w1 = hook_wait(&c1, &[]);
    // The link file is on disk a moment before the daemon lists the session.
    wait_until("the daemon and the register", 30, &|| {
        running() && link(&c1).exists() && names().contains("claude (registered)")
    });
    let (pid, _) = read_marker(&home).unwrap();
    assert!(!proc_gone(pid));
    // The hook started it through a short-lived `smurg daemon --background`: the daemon is no child
    // of the hook, which runs on inside Claude Code's process tree.
    let ppid: u32 = std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("PPid:"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_ne!(ppid, _w1.0.id(), "the daemon is a child of the hook");
    let listed = names();
    assert!(listed.contains("claude (registered)"), "{listed}");
    // The live session of a Claude Code, as its own `smurg session me` sees it.
    let me = |c: &Killed| -> Option<SessionInfo> {
        let o = base(&["--json", "session", "me"])
            .env("CLAUDECODE", "1")
            .env("CLAUDE_PID", c.0.id().to_string())
            .output()
            .unwrap();
        serde_json::from_slice::<SessionMeResult>(&o.stdout)
            .ok()
            .map(|m| m.session)
    };
    let first = me(&c1).expect("its session");
    // A daemon the hook started has gone entirely (no process is left that holds its pid).
    let reaped = |pid: u32| !Path::new(&format!("/proc/{pid}")).exists();

    // A `kill -9` of the daemon and a new start: the waiting hook registers it again within 10 s,
    // a new live session under the same name.
    stop_by(pid, "-KILL");
    wait_until("the daemon to be gone", 5, &|| reaped(pid));
    let o = smurg(&["daemon", "--background"]);
    assert!(o.status.success(), "{}", err_of(&o));
    wait_until("the register again", 10, &|| {
        me(&c1).is_some_and(|s| s.id != first.id)
    });
    let again = me(&c1).unwrap();
    assert_eq!(again.name, first.name);
    assert_ne!(again.status, SessionStatus::Exited);

    // A `kill -9` leaves the link files. The next `hook wait` of a Claude Code that has one (its next
    // `Stop`) does not take the stale link for a session: it starts the daemon again and registers it.
    let (pid, _) = read_marker(&home).unwrap();
    stop_by(pid, "-KILL");
    assert!(link(&c1).exists());
    let _w1b = hook_wait(&c1, &[]);
    wait_until("the daemon and the register after a crash", 30, &|| {
        running() && me(&c1).is_some_and(|s| s.id != again.id)
    });

    // A daemon that is ending after a `kill -9` still takes connections until its last thread has
    // ended, and closes them without an answer. A `hook wait` that starts at that moment waits until
    // nothing listens any more, then starts the daemon again and registers its Claude Code. A socket
    // that takes connections and closes them stands for the ending daemon here, until that hook has
    // asked it.
    let third = me(&c1).unwrap();
    let (pid, _) = read_marker(&home).unwrap();
    stop_by(pid, "-KILL");
    wait_until("its socket to close", 15, &|| !running());
    std::fs::remove_file(&sock).unwrap();
    let ending = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let asked = std::thread::spawn(move || {
        use std::io::BufRead;
        // The earlier hooks of this Claude Code ask `status` every 2 s (they register it again); the
        // new one asks `session.me` with its stale link first.
        loop {
            let (conn, _) = ending.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut line = String::new();
            let _ = std::io::BufReader::new(conn).read_line(&mut line);
            if line.contains("\"session.me\"") {
                return;
            }
        }
    });
    let _w1c = hook_wait(&c1, &[]);
    asked.join().unwrap();
    wait_until("the daemon and the register after an ending daemon", 30, &|| {
        running() && me(&c1).is_some_and(|s| s.id != third.id)
    });

    // A SIGTERM leaves the marker, and a new `hook wait` starts the daemon again.
    let (pid, _) = read_marker(&home).unwrap();
    stop_by(pid, "-TERM");
    assert!(read_marker(&home).is_some());
    let c2 = claude();
    let _w2 = hook_wait(&c2, &[]);
    wait_until("the daemon and the register", 30, &|| {
        running() && link(&c2).exists()
    });

    // `smurg stop` removes the marker; then the plugin starts nothing. The daemon the hook started
    // is gone while the hook still runs.
    let (pid, _) = read_marker(&home).unwrap();
    let o = smurg(&["stop"]);
    assert!(o.status.success(), "{}", err_of(&o));
    wait_until("the daemon to stop", 15, &|| !running() && !sock.exists());
    assert!(read_marker(&home).is_none());
    wait_until("the daemon to be gone", 15, &|| reaped(pid));
    let c3 = claude();
    assert_eq!(notice(&c3), "{}");
    ends_with_0(hook_wait(&c3, &[]));
    assert!(!running());

    // A daemon started in a terminal removes a marker an earlier background start left (a restart of
    // the computer, then `smurg daemon` by hand); after its Ctrl-C the plugin starts nothing.
    std::fs::write(
        home.join("run/daemon.started"),
        format!("{pid}\n{}\n", now_secs()),
    )
    .unwrap();
    let fg = Killed(
        base(&["daemon"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_until("the daemon in the terminal", 15, &|| running());
    wait_until("the marker to go", 5, &|| read_marker(&home).is_none());
    stop_by(fg.0.id(), "-INT");
    drop(fg);
    ends_with_0(hook_wait(&c3, &[]));
    assert!(!running());
    assert!(read_marker(&home).is_none());
}

/// How the stand-in of [`old_daemon`] answers `status` and `session.me`.
#[derive(Clone, Copy, PartialEq)]
enum OldDaemon {
    /// `status` answers the 0.8.3 shape; `session.me` answers without `standing`.
    Status,
    /// `status` answers `owner_only` (a 0.8.3 daemon and a registered Claude Code); `session.me`
    /// answers without `standing`.
    StatusRefused,
    /// `status` answers `owner_only` and `session.me` `unauthorized`: what any daemon answers for a
    /// stale or stolen link from a process it refuses the owner token. No sign of an older smurg.
    LinkRefused,
    /// Takes the connection and never answers (a daemon that hangs).
    Silent,
}

/// A stand-in for a daemon of smurg 0.8.3 on a socket (see [`OldDaemon`]); every other op is
/// unknown. The ops it was asked are recorded.
fn old_daemon(run: &Path, mode: OldDaemon) -> Arc<std::sync::Mutex<Vec<String>>> {
    use std::io::{BufRead, Write};
    std::fs::create_dir_all(run).unwrap();
    std::fs::write(run.join("owner.token"), "old-token\n").unwrap();
    let listener = std::os::unix::net::UnixListener::bind(run.join("daemon.sock")).unwrap();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { return };
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut w = conn.try_clone().unwrap();
                for line in std::io::BufReader::new(conn).lines() {
                    let Ok(line) = line else { return };
                    let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let op = req["op"].as_str().unwrap_or_default().to_string();
                    seen.lock().unwrap().push(op.clone());
                    if mode == OldDaemon::Silent {
                        continue;
                    }
                    let id = req["id"].clone();
                    let answer = match op.as_str() {
                        "status" if mode != OldDaemon::Status => serde_json::json!({"id": id, "ok": false,
                            "error": {"code": "owner_only", "message": "status needs the owner token"}}),
                        // A 0.8.3 daemon refuses every owner op to a process of a Claude Code it
                        // counts as an agent's.
                        "stop" if mode != OldDaemon::Status => serde_json::json!({"id": id, "ok": false,
                            "error": {"code": "owner_only",
                            "message": "stop is for the machine's owner only, not for an agent"}}),
                        "session.me" if mode == OldDaemon::LinkRefused => serde_json::json!({"id": id,
                            "ok": false, "error": {"code": "unauthorized",
                            "message": "this session's token was used from a process of another session"}}),
                        "status" => serde_json::json!({"id": id, "ok": true, "result": {
                            "version": "0.8.3", "protocol": 8,
                            "machine_id": "0123456789abcdef0123456789abcdef",
                            "machine_name": "old-box", "workspaces": [], "pid": 4242}}),
                        "session.me" => serde_json::json!({"id": id, "ok": true, "result": {
                            "session": {"id": SessionId::from_random_bytes([7; 8]).to_string(),
                                "name": "claude-1",
                                "machine": "0123456789abcdef0123456789abcdef", "kind": "claude",
                                "status": "working", "folder": "/tmp", "created_at": 1, "external": true},
                            "workspace": WorkspaceId::from_random_bytes([1; 16]).to_string(),
                            "address": "old-box/claude-1", "hooks": true}}),
                        "members" if mode == OldDaemon::Status => serde_json::json!({"id": id,
                            "ok": true, "result": {"roster_version": 1, "members": [],
                            "removed_machines": []}}),
                        _ => serde_json::json!({"id": id, "ok": false,
                            "error": {"code": "bad_request", "message": "unknown op"}}),
                    };
                    let mut text = answer.to_string();
                    text.push('\n');
                    if w.write_all(text.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    asked
}

/// The plugin's hooks do not make a Claude Code an agent by itself through a daemon of an older smurg
/// (one still running after an update): that daemon does not know `auto` and would register it
/// without its checks. `hook wait` asks `status` and stops there; `SessionStart` gives no notice.
#[cfg(target_os = "linux")]
#[test]
fn the_plugin_registers_nothing_with_an_older_daemon() {
    let tmp = tempfile::Builder::new().prefix("on").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    let fake_home = tmp.path().join("fh");
    let proj = tmp.path().join("p");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&proj).unwrap();
    let asked = old_daemon(&home.join("run"), OldDaemon::Status);
    let claude = Killed(std::process::Command::new("sleep").arg("600").spawn().unwrap());
    let hook = |event: &str| -> Output {
        use std::io::Write;
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        c.args(["hook", event])
            .current_dir(&proj)
            .env("SMURG_HOME", &home)
            .env("SMURG_CLAUDE_BIN", tmp.path().join("no-claude"))
            .env("HOME", &fake_home)
            .env("CLAUDECODE", "1")
            .env("CLAUDE_PID", claude.0.id().to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = c.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(session_start(&proj).to_string().as_bytes());
        drop(stdin);
        child.wait_with_output().unwrap()
    };
    let o = hook("wait");
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    assert_eq!(err_of(&o), "");
    let o = hook("SessionStart");
    assert_eq!(out_of(&o).trim(), "{}");
    let asked = asked.lock().unwrap().clone();
    assert!(asked.contains(&"status".to_string()), "{asked:?}");
    assert!(!asked.contains(&"session.register".to_string()), "{asked:?}");
}

/// A daemon that takes the connection and then does not answer (a stopped one) is reported as one
/// that runs and did not answer, in time: `smurg setup` prints its report well within Claude Code's
/// two-minute tool timeout, names the daemon's pid from `run/daemon.started`, and its `Next:` line
/// asks before that daemon is stopped (`smurg daemon` would only say that another daemon runs).
/// `smurg daemon --background` says the same after as long.
#[test]
fn setup_reports_a_daemon_that_does_not_answer() {
    let tmp = tempfile::Builder::new().prefix("sh").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    let fake_home = tmp.path().join("fh");
    std::fs::create_dir_all(&fake_home).unwrap();
    let asked = old_daemon(&home.join("run"), OldDaemon::Silent);
    // The marker names a process that runs: the stand-in's pid as far as the report goes.
    let daemon = Killed(std::process::Command::new("sleep").arg("600").spawn().unwrap());
    let pid = daemon.0.id();
    std::fs::write(
        home.join("run/daemon.started"),
        format!("{pid}\n{}\n", now_secs()),
    )
    .unwrap();
    let smurg = |args: &[&str], vars: &[(&str, &str)]| -> (Output, Duration) {
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        c.args(args)
            .env("SMURG_HOME", &home)
            .env("SMURG_CLAUDE_BIN", tmp.path().join("no-claude"))
            .env("HOME", &fake_home);
        for (k, v) in vars {
            c.env(k, v);
        }
        let t0 = Instant::now();
        let o = c.output().unwrap();
        (o, t0.elapsed())
    };
    // A person in a terminal of their own.
    let (o, took) = smurg(&["setup"], &[]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let text = out_of(&o);
    assert!(
        text.contains(&format!(
            "fail daemon: a smurg daemon runs (pid {pid}) but did not answer in 20 s; the last log lines: "
        )),
        "{text}"
    );
    // The fail line says a daemon runs: the later steps name why they were not checked.
    for s in ["login", "workspace", "agent", "wake", "default"] {
        assert!(
            text.contains(&format!("skip {s}: not checked (the daemon did not answer)")),
            "{text}"
        );
    }
    assert!(!text.contains("(no daemon)"), "{text}");
    assert!(text.contains("ready: no"), "{text}");
    assert!(
        text.contains(&format!(
            "Next: a smurg daemon runs but does not answer. To stop it (its sessions end): kill {pid}, then run: "
        )),
        "{text}"
    );
    assert!(!text.contains("could not start its daemon"), "{text}");
    assert!(took < Duration::from_secs(40), "{took:?}");
    assert_eq!(*asked.lock().unwrap(), vec!["status".to_string()]);

    // An agent (the JSON carries both texts); without a marker no pid is known.
    std::fs::remove_file(home.join("run/daemon.started")).unwrap();
    let (o, _) = smurg(&["--json", "setup"], &[("CLAUDECODE", "1")]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(
        v["next"]["text"],
        format!(
            "ask your user whether to stop that daemon (its sessions end). Only if they say yes: they stop it in a terminal of their own, then run: {} setup",
            std::fs::canonicalize(SMURG).unwrap().display()
        ),
        "{v}"
    );
    assert!(
        v["next"]["person"].as_str().unwrap().starts_with(
            "a smurg daemon runs but does not answer. To stop it (its sessions end), stop it where it runs"
        ),
        "{v}"
    );

    // `smurg daemon --background`: the same words, after the same 20 s.
    let (o, took) = smurg(&["daemon", "--background"], &[]);
    assert_eq!(o.status.code(), Some(1), "{}", out_of(&o));
    assert!(
        err_of(&o).starts_with(
            "error: unavailable: a smurg daemon runs but did not answer in 20 s; the last log lines: "
        ),
        "{}",
        err_of(&o)
    );
    assert!(took < Duration::from_secs(30), "{took:?}");
}

/// `smurg setup` against a daemon of an older smurg (`status` without `api`): it says so right after
/// the daemon line, calls no new op and no `login.start`, and asks before a restart. With a session
/// whose daemon refuses it the owner token and answers `session.me` without a standing, the same.
/// A link that `session.me` refuses (`unauthorized`) with `status` refused ends setup with
/// `owner_only` before the plugin step.
#[test]
fn setup_against_an_older_daemon() {
    let tmp = tempfile::Builder::new().prefix("so").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    let fake_home = tmp.path().join("fh");
    std::fs::create_dir_all(&fake_home).unwrap();
    let asked = old_daemon(&home.join("run"), OldDaemon::Status);
    let smurg = |args: &[&str], extra: &[(&str, String)]| -> Output {
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        c.args(args)
            .env("SMURG_HOME", &home)
            .env("SMURG_CLAUDE_BIN", tmp.path().join("no-claude"))
            .env("HOME", &fake_home);
        for (k, v) in extra {
            c.env(k, v);
        }
        c.output().unwrap()
    };
    let o = smurg(&["setup"], &[]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let text = out_of(&o);
    let lines: Vec<&str> = text.lines().collect();
    let i = lines
        .iter()
        .position(|l| *l == "ok daemon: running (smurg 0.8.3, pid 4242)")
        .unwrap_or_else(|| panic!("{text}"));
    assert!(
        lines[i + 1].starts_with(&format!(
            "warn daemon: runs smurg 0.8.3, this command is {}: the new steps need the new daemon",
            env!("CARGO_PKG_VERSION")
        )),
        "{text}"
    );
    assert!(text.contains("fail agents: none of the commands"), "{text}");
    assert!(text.contains("skip plugin:"), "{text}");
    for s in ["login", "workspace", "agent", "wake"] {
        assert!(
            text.contains(&format!("skip {s}: not checked (the daemon runs an older smurg)")),
            "{text}"
        );
    }
    assert!(text.contains("ready: no"), "{text}");
    assert!(
        text.contains(
            "Next: smurg's daemon runs an older smurg. To restart it (the sessions smurg started end), run: "
        ),
        "{text}"
    );
    assert!(
        !asked.lock().unwrap().iter().any(|o| o != "status"),
        "{:?}",
        asked.lock().unwrap()
    );

    let o = smurg(&["login", "--no-wait"], &[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        err_of(&o).contains("error: bad_request: the running daemon is smurg 0.8.3"),
        "{}",
        err_of(&o)
    );
    assert!(!asked.lock().unwrap().iter().any(|o| o.starts_with("login")));

    // `smurg members` does not claim the default of a daemon that knows none.
    let o = smurg(&["members"], &[]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    assert!(
        out_of(&o).starts_with(
            "default for members without a grant of their own: unknown (the daemon runs an older smurg)\n"
        ),
        "{}",
        out_of(&o)
    );

    // A stand-in `claude` that records each call.
    let calls = tmp.path().join("claude-calls");
    let stand_in = tmp.path().join("claude");
    std::fs::write(
        &stand_in,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", calls.display()),
    )
    .unwrap();
    std::fs::set_permissions(&stand_in, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let session_vars = |run: &Path, home: &Path| -> Vec<(&'static str, String)> {
        vec![
            ("SMURG_HOME", home.to_string_lossy().into_owned()),
            (
                "SMURG_SOCKET",
                run.join("daemon.sock").to_string_lossy().into_owned(),
            ),
            ("SMURG_SESSION", SessionId::from_random_bytes([7; 8]).to_string()),
            ("SMURG_SESSION_TOKEN", "made-up".to_string()),
            ("SMURG_CLAUDE_BIN", stand_in.to_string_lossy().into_owned()),
        ]
    };

    // A registered Claude Code (made-up session variables) of a 0.8.3 daemon, which refuses it the
    // owner token. The plugin step is not a daemon op: it installs the plugin of this smurg.
    let run2 = tmp.path().join("h2/run");
    let asked2 = old_daemon(&run2, OldDaemon::StatusRefused);
    let o = smurg(&["setup"], &session_vars(&run2, &tmp.path().join("h2")));
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let text = out_of(&o);
    let lines: Vec<&str> = text.lines().collect();
    let i = lines
        .iter()
        .position(|l| *l == "ok daemon: running (an older smurg)")
        .unwrap_or_else(|| panic!("{text}"));
    assert!(
        lines[i + 1].starts_with("warn daemon: runs smurg an older version, this command is"),
        "{text}"
    );
    assert!(text.contains("ok claude: "), "{text}");
    // An agent's run: its wake step and `Next:` row say /reload-plugins, not the plugin's line.
    assert!(
        lines.contains(&"done plugin: installed for Claude Code (user scope)"),
        "{text}"
    );
    for s in ["login", "workspace", "agent", "wake"] {
        assert!(
            text.contains(&format!("skip {s}: not checked (the daemon runs an older smurg)")),
            "{text}"
        );
    }
    // In a session that daemon started, `smurg stop` is refused as well: the user runs it.
    assert!(
        text.contains("Next: tell your user: smurg's daemon runs an older smurg, which refuses"),
        "{text}"
    );
    assert!(text.contains("stop\" in a terminal of their own"), "{text}");
    let ops = asked2.lock().unwrap().clone();
    assert!(ops.iter().all(|o| o == "status" || o == "session.me"), "{ops:?}");
    let o = smurg(&["stop"], &session_vars(&run2, &tmp.path().join("h2")));
    assert!(err_of(&o).contains("error: owner_only:"), "{}", err_of(&o));
    let ran = std::fs::read_to_string(&calls).unwrap();
    assert!(
        ran.lines().any(|l| l.starts_with("plugin install smurg@")),
        "{ran}"
    );
    std::fs::remove_file(&calls).unwrap();

    // A Claude Code registered with that daemon (its link file): `smurg stop` is refused to it, so the
    // `Next:` line has it leave first (the daemon then no longer counts it as an agent).
    let run4 = tmp.path().join("h4/run");
    let _asked4 = old_daemon(&run4, OldDaemon::StatusRefused);
    std::fs::create_dir_all(run4.join("external")).unwrap();
    std::fs::write(
        run4.join("external/4321.json"),
        serde_json::json!({"session": SessionId::from_random_bytes([7; 8]).to_string(),
            "token": "made-up", "workspace": WorkspaceId::from_random_bytes([1; 16]).to_string()})
        .to_string(),
    )
    .unwrap();
    let registered = vec![
        ("SMURG_HOME", tmp.path().join("h4").to_string_lossy().into_owned()),
        ("CLAUDE_PID", "4321".to_string()),
        ("CLAUDECODE", "1".to_string()),
    ];
    let o = smurg(&["setup"], &registered);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let text = out_of(&o);
    assert!(text.contains("ok daemon: running (an older smurg)"), "{text}");
    let next = text.lines().find(|l| l.starts_with("Next: ")).unwrap();
    assert!(
        next.starts_with("Next: ask your user whether to restart smurg's daemon (the sessions smurg started end). Only if they say yes, run: ")
            && next.contains(" session leave, then ")
            && next.contains(" stop, then "),
        "{text}"
    );
    let o = smurg(&["stop"], &registered);
    assert!(err_of(&o).contains("error: owner_only:"), "{}", err_of(&o));

    // A link the daemon refuses (`session.me` answers `unauthorized`: a stale or stolen one) with
    // `status` refused is no older daemon: setup ends with `owner_only`, and no `claude` runs.
    let run3 = tmp.path().join("h3/run");
    let asked3 = old_daemon(&run3, OldDaemon::LinkRefused);
    let o = smurg(&["setup"], &session_vars(&run3, &tmp.path().join("h3")));
    assert_eq!(o.status.code(), Some(1), "{}", out_of(&o));
    assert!(err_of(&o).contains("error: owner_only:"), "{}", err_of(&o));
    assert!(!out_of(&o).contains("an older"), "{}", out_of(&o));
    assert!(!calls.exists(), "{:?}", std::fs::read_to_string(&calls));
    assert!(!tmp.path().join("h3/plugin.installed").exists());
    let ops = asked3.lock().unwrap().clone();
    assert!(ops.iter().all(|o| o == "status" || o == "session.me"), "{ops:?}");

    // `smurg daemon --background` and `smurg plugin install|uninstall` call such a refusal an older
    // smurg only when `session.me` answers without a standing; a refused link gets the error.
    let o = smurg(
        &["daemon", "--background"],
        &session_vars(&run2, &tmp.path().join("h2")),
    );
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    assert!(
        out_of(&o).contains("smurg daemon is running already (an older smurg)"),
        "{}",
        out_of(&o)
    );
    let o = smurg(
        &["daemon", "--background"],
        &session_vars(&run3, &tmp.path().join("h3")),
    );
    assert_eq!(o.status.code(), Some(1), "{}", out_of(&o));
    assert!(err_of(&o).contains("error: owner_only:"), "{}", err_of(&o));
    assert!(!out_of(&o).contains("an older"), "{}", out_of(&o));
    let o = smurg(
        &["plugin", "uninstall"],
        &session_vars(&run2, &tmp.path().join("h2")),
    );
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    assert!(!tmp.path().join("h2/plugin.installed").exists());
    let o = smurg(
        &["plugin", "install"],
        &session_vars(&run3, &tmp.path().join("h3")),
    );
    assert_eq!(o.status.code(), Some(1), "{}", out_of(&o));
    assert!(err_of(&o).contains("error: owner_only:"), "{}", err_of(&o));
    assert!(!tmp.path().join("h3/plugin.installed").exists());
}

/// A background start that fails before the daemon runs (here `run/` cannot be made) says why, in
/// `smurg setup` and in `smurg daemon --background`, instead of claiming the daemon did not answer.
#[test]
fn setup_says_why_the_daemon_could_not_start() {
    let tmp = tempfile::Builder::new().prefix("sf").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    let fake_home = tmp.path().join("fh");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::write(home.join("run"), "not a folder\n").unwrap();
    let smurg = |args: &[&str]| -> Output {
        let mut c = std::process::Command::new(SMURG);
        without_session_env(&mut c);
        c.args(args)
            .env("SMURG_HOME", &home)
            .env("SMURG_CLAUDE_BIN", tmp.path().join("no-claude"))
            .env("HOME", &fake_home)
            .output()
            .unwrap()
    };
    let t0 = Instant::now();
    let o = smurg(&["setup"]);
    assert!(t0.elapsed() < Duration::from_secs(10));
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let text = out_of(&o);
    let line = text
        .lines()
        .find(|l| l.starts_with("fail daemon: "))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("cannot make the folder "), "{text}");
    assert!(line.contains("run"), "{text}");
    assert!(!line.contains("did not answer"), "{text}");
    assert!(
        text.contains("Next: smurg could not start its daemon (see the log above). Run \""),
        "{text}"
    );

    let o = smurg(&["daemon", "--background"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(err_of(&o).contains("cannot make the folder "), "{}", err_of(&o));
}

// ---------------------------------------------------------------------------------------------------
// `smurg update`

/// The releases, served on 127.0.0.1 the way GitHub serves them: `latest` redirects to the newest
/// tag, `download/v<version>/<file>` is a file. The released `smurg` is a shell script that answers
/// `version` and writes every other call into `calls` beside it.
struct Releases {
    port: u16,
    newest: Arc<std::sync::Mutex<String>>,
    asked: Arc<std::sync::Mutex<Vec<String>>>,
    files: Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>,
}

impl Releases {
    fn start(newest: &str) -> Self {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let me = Releases {
            port,
            newest: Arc::new(std::sync::Mutex::new(newest.to_string())),
            asked: Arc::default(),
            files: Arc::default(),
        };
        let (newest, asked, files) = (me.newest.clone(), me.asked.clone(), me.files.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut lines = std::io::BufReader::new(stream.try_clone().unwrap()).lines();
                let Some(Ok(first)) = lines.next() else { continue };
                for line in lines {
                    if line.map(|l| l.is_empty()).unwrap_or(true) {
                        break;
                    }
                }
                let mut parts = first.split(' ');
                let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                asked.lock().unwrap().push(format!("{method} {path}"));
                let answer: Vec<u8> = if path == "/releases/latest" {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: /releases/tag/v{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        newest.lock().unwrap()
                    )
                    .into_bytes()
                } else if path.starts_with("/releases/tag/") {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                } else if let Some(body) = files.lock().unwrap().get(path) {
                    let mut out = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    if method != "HEAD" {
                        out.extend_from_slice(body);
                    }
                    out
                } else {
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                };
                let _ = stream.write_all(&answer);
            }
        });
        me
    }

    fn address(&self) -> String {
        format!("http://127.0.0.1:{}/releases", self.port)
    }

    /// Publishes `version`; with `good` false its `SHA256SUMS` lists another sum.
    fn publish(&self, version: &str, good: bool) {
        let os = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let name = format!("smurg-{version}-{os}-{arch}");
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(&name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("smurg"),
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  version) echo 'smurg {version} (protocol 1)' ;;\n  *) echo \"$@\" >> \"$(dirname \"$0\")/calls\" ;;\nesac\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(
            dir.join("smurg"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let file = tmp.path().join("a.tar.gz");
        let o = std::process::Command::new("tar")
            .arg("-C")
            .arg(tmp.path())
            .arg("-czf")
            .arg(&file)
            .arg(&name)
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        let mut sum = String::new();
        for (tool, args) in [("sha256sum", vec![]), ("shasum", vec!["-a", "256"])] {
            if let Ok(o) = std::process::Command::new(tool).args(&args).arg(&file).output()
                && o.status.success()
            {
                sum = String::from_utf8_lossy(&o.stdout)
                    .split_whitespace()
                    .next()
                    .unwrap()
                    .to_owned();
                break;
            }
        }
        assert!(!sum.is_empty(), "no sha256sum and no shasum on this computer");
        if !good {
            sum = "0".repeat(64);
        }
        let mut files = self.files.lock().unwrap();
        files.insert(
            format!("/releases/download/v{version}/{name}.tar.gz"),
            std::fs::read(&file).unwrap(),
        );
        files.insert(
            format!("/releases/download/v{version}/SHA256SUMS"),
            format!("{sum}  {name}.tar.gz\n").into_bytes(),
        );
    }
}

/// A copy of the built command in a folder of its own under `dir`.
fn command_copy(dir: &Path, folder: &str) -> PathBuf {
    let bin = dir.join(folder);
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(SMURG, bin.join("smurg")).unwrap();
    bin.join("smurg")
}

/// `smurg update` replaces the command with the newest release, after the installer's checks:
/// `--check` only tells, a release that is not newer changes nothing, and a download whose checksum
/// is not the listed one leaves the command as it was. Every run uses a copy of the command, a
/// made-up `HOME` and releases served from this computer.
#[test]
fn update_replaces_the_command_with_the_newest_release() {
    let tmp = tempfile::Builder::new().prefix("sp").tempdir_in("/tmp").unwrap();
    let fake_home = tmp.path().join("fh");
    let home = tmp.path().join("h");
    std::fs::create_dir_all(&fake_home).unwrap();
    let releases = Releases::start("9.9.9");
    releases.publish("9.9.9", true);
    let copy = command_copy(tmp.path(), "bin");
    let real = std::fs::metadata(SMURG).unwrap().len();
    let run = |exe: &Path, args: &[&str]| -> Output {
        let mut c = std::process::Command::new(exe);
        without_session_env(&mut c);
        c.args(args)
            .env("SMURG_HOME", &home)
            .env("HOME", &fake_home)
            .env("SMURG_RELEASES", releases.address())
            // A version named for the installer does not reach the update.
            .env("SMURG_VERSION", "0.8.0");
        output_of_a_copy(&mut c)
    };
    let this = env!("CARGO_PKG_VERSION");

    // --check: says so, downloads nothing.
    let o = run(&copy, &["update", "--check"]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    assert!(
        out_of(&o).contains(&format!(
            "Available: smurg 9.9.9 (this is {this}). To install it: smurg update"
        )),
        "{}",
        out_of(&o)
    );
    assert_eq!(std::fs::metadata(&copy).unwrap().len(), real);
    assert!(
        releases
            .asked
            .lock()
            .unwrap()
            .iter()
            .all(|a| !a.contains("/download/")),
        "{:?}",
        releases.asked.lock().unwrap()
    );

    // A wrong checksum: an error, and the command is as it was.
    let bad = Releases::start("9.9.8");
    bad.publish("9.9.8", false);
    let mut c = std::process::Command::new(&copy);
    without_session_env(&mut c);
    c.arg("update")
        .env("SMURG_HOME", &home)
        .env("HOME", &fake_home)
        .env("SMURG_RELEASES", bad.address());
    let o = output_of_a_copy(&mut c);
    assert_eq!(o.status.code(), Some(1), "{}", out_of(&o));
    assert!(err_of(&o).contains("nothing was installed"), "{}", err_of(&o));
    assert!(
        err_of(&o).contains("the command was not replaced"),
        "{}",
        err_of(&o)
    );
    assert_eq!(std::fs::metadata(&copy).unwrap().len(), real);

    // The update: the file is the released one; no daemon ran, so none is started.
    let o = run(&copy, &["update", "--json"]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let v: serde_json::Value = serde_json::from_str(&out_of(&o)).unwrap();
    assert_eq!(v["from"], this, "{v}");
    assert_eq!(v["to"], "9.9.9", "{v}");
    assert_eq!(v["updated"], true, "{v}");
    assert_eq!(v["daemon"], "not_running", "{v}");
    let now = std::fs::read_to_string(&copy).unwrap();
    assert!(now.contains("smurg 9.9.9 (protocol 1)"), "{now}");
    assert!(!copy.with_file_name("calls").exists());
    assert!(!home.join("run/daemon.sock").exists());
    assert!(!fake_home.join(".local").exists() && !fake_home.join(".smurg").exists());

    // The newest release is this version, or an older one: nothing is downloaded or changed.
    for newest in [this, "0.8.0"] {
        let same = Releases::start(newest);
        let copy = command_copy(tmp.path(), &format!("bin-{newest}"));
        let mut c = std::process::Command::new(&copy);
        without_session_env(&mut c);
        c.arg("update")
            .env("SMURG_HOME", &home)
            .env("HOME", &fake_home)
            .env("SMURG_RELEASES", same.address());
        let o = output_of_a_copy(&mut c);
        assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
        assert!(
            out_of(&o).contains(&format!(
                "Up to date: smurg {this} (the newest release is {newest})"
            )),
            "{}",
            out_of(&o)
        );
        assert_eq!(std::fs::metadata(&copy).unwrap().len(), real);
        assert_eq!(
            same.asked.lock().unwrap().len(),
            2,
            "{:?}",
            same.asked.lock().unwrap()
        );
    }

    // A command that is not named smurg is not one the installer put there: it is not replaced.
    let odd = tmp.path().join("odd");
    std::fs::create_dir_all(&odd).unwrap();
    std::fs::copy(SMURG, odd.join("smurg-dev")).unwrap();
    let o = run(&odd.join("smurg-dev"), &["update"]);
    assert_eq!(o.status.code(), Some(1), "{}", out_of(&o));
    assert!(err_of(&o).contains("error: bad_request:"), "{}", err_of(&o));
    assert_eq!(std::fs::metadata(odd.join("smurg-dev")).unwrap().len(), real);
}

/// `smurg update --check` replaces nothing, so it also answers for a command that `smurg update`
/// would not replace (the desktop app, up to 0.10.0, asked the one it carried): `--json` names the newest release,
/// the text points to https://smurg.ai instead of `smurg update`, and without `--check` the command
/// is still refused.
#[test]
fn update_check_answers_for_a_command_it_would_not_replace() {
    let tmp = tempfile::Builder::new().prefix("sc").tempdir_in("/tmp").unwrap();
    let fake_home = tmp.path().join("fh");
    let home = tmp.path().join("h");
    std::fs::create_dir_all(&fake_home).unwrap();
    let releases = Releases::start("9.9.9");
    releases.publish("9.9.9", true);
    let odd = tmp.path().join("odd");
    std::fs::create_dir_all(&odd).unwrap();
    std::fs::copy(SMURG, odd.join("smurg-dev")).unwrap();
    let odd = odd.join("smurg-dev");
    let real = std::fs::metadata(SMURG).unwrap().len();
    let run = |exe: &Path, releases: &Releases, args: &[&str]| -> Output {
        let mut c = std::process::Command::new(exe);
        without_session_env(&mut c);
        c.args(args)
            .env("SMURG_HOME", &home)
            .env("HOME", &fake_home)
            .env("SMURG_RELEASES", releases.address());
        output_of_a_copy(&mut c)
    };
    let this = env!("CARGO_PKG_VERSION");

    let o = run(&odd, &releases, &["update", "--check", "--json"]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let v: serde_json::Value = serde_json::from_str(&out_of(&o)).unwrap();
    assert_eq!(v["from"], this, "{v}");
    assert_eq!(v["newest"], "9.9.9", "{v}");
    assert_eq!(v["to"], "9.9.9", "{v}");
    assert_eq!(v["updated"], false, "{v}");
    assert_eq!(v["daemon"], "unchanged", "{v}");

    let o = run(&odd, &releases, &["update", "--check"]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    assert!(
        out_of(&o).contains(&format!(
            "Available: smurg 9.9.9 (this is {this}). Get the newest version from https://smurg.ai"
        )),
        "{}",
        out_of(&o)
    );
    assert!(!out_of(&o).contains("smurg update"), "{}", out_of(&o));

    // Up to date: `newest` is still said, `to` is not.
    let same = Releases::start(this);
    let o = run(&odd, &same, &["update", "--check", "--json"]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let v: serde_json::Value = serde_json::from_str(&out_of(&o)).unwrap();
    assert_eq!(v["newest"], this, "{v}");
    assert!(v.get("to").is_none(), "{v}");

    // Without --check it is still refused, and nothing was downloaded or changed.
    let o = run(&odd, &releases, &["update", "--json"]);
    assert_eq!(o.status.code(), Some(1), "{}", out_of(&o));
    assert!(err_of(&o).contains("error: bad_request:"), "{}", err_of(&o));
    assert_eq!(std::fs::metadata(&odd).unwrap().len(), real);
    assert!(
        releases
            .asked
            .lock()
            .unwrap()
            .iter()
            .all(|a| !a.contains("/download/")),
        "{:?}",
        releases.asked.lock().unwrap()
    );
    assert!(!home.join("run/daemon.sock").exists());
    assert!(!fake_home.join(".local").exists() && !fake_home.join(".smurg").exists());
}

/// After an update the daemon is started again with the new command when it was started in the
/// background and runs no session smurg started; a daemon without `run/daemon.started` (one in a
/// terminal of its own) is left and named.
#[cfg(target_os = "linux")]
#[test]
fn update_starts_the_daemon_again() {
    let tmp = tempfile::Builder::new().prefix("sq").tempdir_in("/tmp").unwrap();
    let fake_home = tmp.path().join("fh");
    std::fs::create_dir_all(&fake_home).unwrap();
    let releases = Releases::start("9.9.9");
    releases.publish("9.9.9", true);
    let run = |exe: &Path, home: &Path, args: &[&str]| -> Output {
        let mut c = std::process::Command::new(exe);
        without_session_env(&mut c);
        c.args(args)
            .env("SMURG_HOME", home)
            .env("SMURG_CLAUDE_BIN", FAKE)
            .env("HOME", &fake_home)
            .env("SMURG_RELEASES", releases.address());
        output_of_a_copy(&mut c)
    };

    // Started in the background: stopped, and the new command is asked to start it.
    let home = tmp.path().join("h1");
    let _guard = StopGuard {
        home: home.clone(),
        fake_home: fake_home.clone(),
    };
    let copy = command_copy(tmp.path(), "bin1");
    let o = run(&copy, &home, &["daemon", "--background"]);
    assert!(o.status.success(), "{}{}", out_of(&o), err_of(&o));
    let (pid, _) = read_marker(&home).expect("run/daemon.started");
    let o = run(&copy, &home, &["update", "--json"]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let v: serde_json::Value = serde_json::from_str(&out_of(&o)).unwrap();
    assert_eq!(v["updated"], true, "{v}");
    assert_eq!(v["daemon"], "restarted", "{v}");
    assert!(proc_gone(pid), "the old daemon still runs");
    assert_eq!(
        std::fs::read_to_string(copy.with_file_name("calls")).unwrap(),
        "daemon --background\n"
    );

    // Not started in the background: left running, and the output says what to do.
    let home = tmp.path().join("h2");
    let _guard2 = StopGuard {
        home: home.clone(),
        fake_home: fake_home.clone(),
    };
    let copy = command_copy(tmp.path(), "bin2");
    let o = run(&copy, &home, &["daemon", "--background"]);
    assert!(o.status.success(), "{}{}", out_of(&o), err_of(&o));
    let (pid, _) = read_marker(&home).expect("run/daemon.started");
    std::fs::remove_file(home.join("run/daemon.started")).unwrap();
    let o = run(&copy, &home, &["update"]);
    assert_eq!(o.status.code(), Some(0), "{}", err_of(&o));
    let out = out_of(&o);
    assert!(out.contains("Installed: "), "{out}");
    assert!(
        out.contains(&format!(
            "The daemon still runs smurg {}: it runs in a terminal of its own",
            env!("CARGO_PKG_VERSION")
        )),
        "{out}"
    );
    assert!(!proc_gone(pid), "the daemon was stopped");
    assert!(!copy.with_file_name("calls").exists());
}

// --- Codex and Antigravity (section 7b) ------------------------------------------------------------

/// A stand-in for a Codex or an Antigravity that its person started: a process (named nothing like
/// `codex` or `agy`, so its hooks are told its process id by `SMURG_AGENT_PID`), its own session id,
/// and the hooks and commands it runs.
struct OwnAgent {
    child: std::process::Child,
    agent: &'static str,
    id: String,
}

impl OwnAgent {
    fn start(agent: &'static str, id: &str) -> Self {
        OwnAgent {
            child: std::process::Command::new("sleep").arg("600").spawn().unwrap(),
            agent,
            id: id.to_string(),
        }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The variable the agent gives the commands it runs.
    fn id_var(&self) -> &'static str {
        match self.agent {
            "codex" => "CODEX_THREAD_ID",
            _ => "ANTIGRAVITY_CONVERSATION_ID",
        }
    }

    fn base(&self, e: &Env, args: &[&str]) -> tokio::process::Command {
        let mut c = tokio::process::Command::new(SMURG);
        without_session_env(c.as_std_mut());
        c.args(args)
            .current_dir(&e.proj)
            .env("SMURG_HOME", &e.home)
            .kill_on_drop(true);
        c
    }

    /// `smurg hook <event> --agent <agent>` with its input, as the agent's plugin runs it: a Codex
    /// hook has no variable of Codex, an Antigravity hook has the conversation id.
    async fn hook(&self, e: &Env, event: &str, input: serde_json::Value) -> serde_json::Value {
        let mut c = self.base(e, &["hook", event, "--agent", self.agent]);
        c.env("SMURG_AGENT_PID", self.pid().to_string());
        if self.agent == "antigravity" {
            c.env("ANTIGRAVITY_CONVERSATION_ID", &self.id);
        }
        c.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = c.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(input.to_string().as_bytes()).await;
        drop(stdin);
        let out = child.wait_with_output().await.unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|_| panic!("not JSON: {:?}", String::from_utf8_lossy(&out.stdout)))
    }

    /// A `smurg` command as the agent's shell tool runs it.
    async fn cli(&self, e: &Env, args: &[&str]) -> Output {
        let mut c = self.base(e, args);
        c.env(self.id_var(), &self.id);
        c.output().await.unwrap()
    }
}

impl Drop for OwnAgent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A stand-in `codex` for the daemon: it writes each call's arguments (one per line, then `--`) to
/// `codex.calls` beside it and exits with the number in `codex.code` (0 when there is none).
fn codex_stand_in(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let script = dir.join("codex");
    let calls = dir.join("codex.calls");
    let code = dir.join("codex.code");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" -- >> '{}'\nexit \"$(cat '{}' 2>/dev/null || echo 0)\"\n",
            calls.display(),
            code.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

/// The calls the stand-in `codex` got, each as its arguments.
fn codex_calls(dir: &Path) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(dir.join("codex.calls")).unwrap_or_default();
    let mut calls = Vec::new();
    let mut one = Vec::new();
    for l in text.lines() {
        if l == "--" {
            calls.push(std::mem::take(&mut one));
        } else {
            one.push(l.to_string());
        }
    }
    calls
}

/// The arguments of `codex queue` for a note.
fn queue_call(thread: &str, note: &str) -> Vec<String> {
    let mut v: Vec<String> = ["queue", "--thread", thread, "--message"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    v.extend(note.lines().map(str::to_string));
    v
}

/// An env whose daemon takes `<root>/hm` for the home folder and `<root>/bin/codex` for Codex.
async fn agents_env() -> (Env, PathBuf) {
    let e = env_custom(
        false,
        Timings {
            recheck: Duration::from_millis(200),
            ..Timings::default()
        },
        None,
        |cfg| {
            let root = cfg.state_dir.parent().unwrap().to_path_buf();
            cfg.home_dir = Some(root.join("hm"));
            cfg.codex_bin = codex_stand_in(&root.join("bin")).to_string_lossy().into_owned();
        },
    )
    .await;
    let bin = e.root.join("bin");
    (e, bin)
}

/// The mail-send answer of a `smurg send --json`.
fn sent_of(o: &Output) -> MailSendResult {
    assert!(o.status.success(), "{}", err_of(o));
    serde_json::from_slice(&o.stdout).unwrap()
}

/// A Codex its person started registers itself in its `SessionStart` hook (found by its thread id and
/// its process), says so in one line, is woken by `codex queue` with the fixed note and with its
/// owner's prompts, gets `{"decision":"block",…}` at `Stop`, and when `codex queue` fails gets the
/// mail at its next `Stop` without a new try every tick. Its approval comes at `PermissionRequest`,
/// its conversation is read from its rollout file, and it leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_registered_codex_is_woken_by_codex_queue() {
    let (e, bin) = agents_env().await;
    let ws_name = e.api(StatusParams {}).await.unwrap().workspaces[0].name.clone();
    let thread = "019b2c3d-aaaa-7bbb-8ccc-0123456789ab";
    let x = OwnAgent::start("codex", thread);
    let rollout = e.root.join("rollout-2026-12-13T05-00-00-019b2c3d.jsonl");
    std::fs::write(
        &rollout,
        format!(
            "{}\n{}\n",
            serde_json::json!({"timestamp": "2026-12-13T05:00:00Z", "type": "response_item",
                "payload": {"type": "message", "role": "user",
                    "content": [{"type": "input_text", "text": "run the tests"}]}}),
            serde_json::json!({"timestamp": "2026-12-13T05:00:01Z", "type": "response_item",
                "payload": {"type": "message", "role": "assistant",
                    "content": [{"type": "output_text", "text": "All green."}]}}),
        ),
    )
    .unwrap();
    let input = |event: &str| {
        serde_json::json!({"session_id": thread, "hook_event_name": event, "cwd": e.proj.to_string_lossy(),
            "transcript_path": rollout.to_string_lossy(), "stop_hook_active": false, "source": "startup"})
    };

    // It registers at its start and says so; Codex's own form, valid JSON.
    let said = x.hook(&e, "SessionStart", input("SessionStart")).await;
    assert_eq!(
        said,
        serde_json::json!({"systemMessage": format!(
            "smurg: this Codex becomes an agent of the workspace {ws_name}; other members' mail and tasks can wake it (smurg session leave to stop)"
        )})
    );
    let s = e.live("codex-1").expect("registered as codex-1");
    assert!(s.external);
    assert_eq!(s.agent, Some(AgentKind::Codex));
    assert_eq!(s.kind, SessionKind::Claude);
    assert_eq!(s.status, SessionStatus::Idle);
    let pid_link = e.home.join(format!("run/external/{}.json", x.pid()));
    let id_link = e.home.join(format!("run/external/codex-{thread}.json"));
    assert!(pid_link.exists() && id_link.exists());
    // Again: the same session, no second notice.
    assert_eq!(
        x.hook(&e, "SessionStart", input("SessionStart")).await,
        serde_json::json!({})
    );
    let o = e.cli(&["session", "list"]).await;
    assert!(out_of(&o).contains("codex (registered)"), "{}", out_of(&o));
    // A command it runs is that session.
    let o = x.cli(&e, &["--json", "session", "me"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let me: SessionMeResult = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(me.session.id, s.id);

    // Its approval of smurg's own commands comes at `PermissionRequest`.
    let ask = serde_json::json!({"session_id": thread, "hook_event_name": "PermissionRequest",
        "cwd": e.proj.to_string_lossy(), "tool_name": "Bash",
        "tool_input": {"command": format!("{SMURG} check --peek")}});
    assert_eq!(
        x.hook(&e, "PermissionRequest", ask).await,
        serde_json::json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest",
            "decision": {"behavior": "allow"}}})
    );
    // A question the hook answered is no question to the person: the session works, it does not wait.
    e.wait_status(&s.id, SessionStatus::Working).await;
    // Not in another folder than the hook's (a relative --body-file would be another file there), and
    // no other command: those are the person's to answer, and the session waits.
    let elsewhere = serde_json::json!({"session_id": thread, "hook_event_name": "PermissionRequest",
        "cwd": e.proj.to_string_lossy(), "tool_name": "Bash",
        "tool_input": {"command": format!("{SMURG} check --peek"), "workdir": "/"}});
    assert_eq!(
        x.hook(&e, "PermissionRequest", elsewhere).await,
        serde_json::json!({})
    );
    e.wait_status(&s.id, SessionStatus::Waiting).await;
    assert_eq!(x.hook(&e, "Stop", input("Stop")).await, serde_json::json!({}));
    e.wait_status(&s.id, SessionStatus::Idle).await;

    // Mail wakes it: `codex queue --thread <id> --message <the fixed note>`.
    let b = OwnClaude::start();
    b.register(&e, "b").await;
    let send = |subject: &'static str| {
        let b = &b;
        let e = &e;
        async move {
            b.cli(
                e,
                &[
                    "--json",
                    "send",
                    "--to",
                    &Env::addr("codex-1"),
                    "--subject",
                    subject,
                    "--body",
                    "hi",
                ],
            )
            .await
        }
    };
    let r = sent_of(&send("one").await);
    assert!(!r.cannot_wake, "{r:?}");
    wait_for("codex queue", 10, || codex_calls(&bin).len() == 1).await;
    assert_eq!(codex_calls(&bin)[0], queue_call(thread, &wake_note(1)));
    // Its Stop says it too, in Codex's form.
    assert_eq!(
        x.hook(&e, "Stop", input("Stop")).await,
        serde_json::json!({"decision": "block", "reason": wake_note(1)})
    );
    let o = x.cli(&e, &["check"]).await;
    assert!(out_of(&o).contains("| hi"), "{}{}", out_of(&o), err_of(&o));
    assert_eq!(x.hook(&e, "Stop", input("Stop")).await, serde_json::json!({}));
    e.wait_status(&s.id, SessionStatus::Idle).await;

    // The owner's prompt from the interface takes the same road; its conversation is read from the rollout.
    let t = e
        .api(SessionTranscriptParams {
            workspace: None,
            machine: None,
            session: s.id,
            after: None,
        })
        .await
        .unwrap();
    assert!(t.listens);
    let said: Vec<&str> = t.items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(said, ["run the tests", "All green."]);
    e.api(SessionPromptParams {
        workspace: None,
        machine: None,
        session: s.id,
        text: "what is left?".into(),
    })
    .await
    .unwrap();
    wait_for("codex queue with the prompt", 10, || codex_calls(&bin).len() == 2).await;
    assert_eq!(
        codex_calls(&bin)[1],
        queue_call(
            thread,
            &prompt_note(&owner_prompts(&["what is left?".to_string()]), 0)
        )
    );
    e.wait_status(&s.id, SessionStatus::Working).await;
    wait_for("the prompt to count as handed over", 5, || {
        futures_block(e.api(SessionTranscriptParams {
            workspace: None,
            machine: None,
            session: s.id,
            after: None,
        }))
        .is_ok_and(|t| t.prompts.iter().all(|p| p.delivered_ms.is_some()))
    })
    .await;
    assert_eq!(x.hook(&e, "Stop", input("Stop")).await, serde_json::json!({}));
    e.wait_status(&s.id, SessionStatus::Idle).await;

    // `codex queue` fails: the mail waits for its next Stop, and the queue is not tried every tick.
    std::fs::write(bin.join("codex.code"), "1").unwrap();
    sent_of(&send("two").await);
    wait_for("the failing codex queue", 10, || codex_calls(&bin).len() == 3).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(codex_calls(&bin).len(), 3, "tried again at once");
    assert_eq!(
        x.hook(&e, "Stop", input("Stop")).await,
        serde_json::json!({"decision": "block", "reason": wake_note(1)})
    );

    // It leaves: both link files go.
    let o = x.cli(&e, &["session", "leave"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    e.wait_status(&s.id, SessionStatus::Exited).await;
    wait_for("the link files to go", 5, || {
        !pid_link.exists() && !id_link.exists()
    })
    .await;
    // It left: its hooks do not make it an agent again.
    assert_eq!(
        x.hook(&e, "SessionStart", input("SessionStart")).await,
        serde_json::json!({})
    );
    assert!(e.live("codex-1").is_none() && e.live("codex-2").is_none());
}

/// A new conversation of the same Codex process (`/new`): the same smurg session, found by the new
/// thread id from its next hook on, the old link gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_codex_conversation_is_the_same_session() {
    let (e, _bin) = agents_env().await;
    let x = OwnAgent::start("codex", "aaaa-1111");
    let input = |id: &str, event: &str| serde_json::json!({"session_id": id, "hook_event_name": event, "cwd": e.proj.to_string_lossy()});
    x.hook(&e, "SessionStart", input("aaaa-1111", "SessionStart"))
        .await;
    let s = e.live("codex-1").unwrap();
    let old = e.home.join("run/external/codex-aaaa-1111.json");
    let new = e.home.join("run/external/codex-bbbb-2222.json");
    assert!(old.exists());
    // The hook of the new conversation finds the session by the process and names the new id.
    assert_eq!(
        x.hook(&e, "SessionStart", input("bbbb-2222", "SessionStart"))
            .await,
        serde_json::json!({})
    );
    wait_for("the new link", 5, || new.exists() && !old.exists()).await;
    assert_eq!(e.live("codex-1").unwrap().id, s.id);
    let y = OwnAgent::start("codex", "bbbb-2222");
    // A command of the new conversation is that session (by its link), whatever its process.
    let o = y.cli(&e, &["--json", "session", "me"]).await;
    let me: SessionMeResult = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(me.session.id, s.id);
}

/// An Antigravity its person started registers itself at the first invocation of a turn (no notice),
/// is never woken while idle (`cannot_wake`, and the list of agents says when it reads mail), and gets
/// its mail and its owner's prompts in the `{"decision":"continue",…}` answer to its `Stop`. Its
/// approval comes at `PreToolUse`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_registered_antigravity_waits_for_its_stop() {
    let (e, bin) = agents_env().await;
    let conv = "5f4e3d2c-0000-1111";
    let g = OwnAgent::start("antigravity", conv);
    let input = |event: &str, extra: serde_json::Value| {
        let mut v = serde_json::json!({"conversationId": conv, "hookEventName": event,
            "cwd": e.proj.to_string_lossy(), "lastUserInput": "a secret prompt"});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    };
    // Not the first invocation of a turn, and `PostInvocation`: nothing, not even a register.
    assert_eq!(
        g.hook(
            &e,
            "PreInvocation",
            input("PreInvocation", serde_json::json!({"invocationNum": 2}))
        )
        .await,
        serde_json::json!({})
    );
    assert_eq!(
        g.hook(
            &e,
            "PostInvocation",
            input("PostInvocation", serde_json::json!({}))
        )
        .await,
        serde_json::json!({})
    );
    assert!(e.live("agy-1").is_none());
    // The first one registers it, and says nothing.
    assert_eq!(
        g.hook(
            &e,
            "PreInvocation",
            input("PreInvocation", serde_json::json!({"invocationNum": 0}))
        )
        .await,
        serde_json::json!({})
    );
    let s = e.live("agy-1").expect("registered as agy-1");
    assert_eq!(s.agent, Some(AgentKind::Antigravity));
    e.wait_status(&s.id, SessionStatus::Working).await;
    assert!(
        e.home
            .join(format!("run/external/antigravity-{conv}.json"))
            .exists()
    );

    // Its approval of smurg's own commands, at `PreToolUse` (args as an object or as JSON text).
    for args in [
        serde_json::json!({"CommandLine": format!("{SMURG} check --peek")}),
        serde_json::json!(serde_json::json!({"CommandLine": format!("{SMURG} agents")}).to_string()),
    ] {
        let tool = input(
            "PreToolUse",
            serde_json::json!({"toolCall": {"name": "run_command", "args": args}}),
        );
        assert_eq!(
            g.hook(&e, "PreToolUse", tool).await,
            serde_json::json!({"decision": "auto_approve"})
        );
    }
    let other = input(
        "PreToolUse",
        serde_json::json!({"toolCall": {"name": "run_command", "args": {"CommandLine": "rm -rf /"}}}),
    );
    assert_eq!(g.hook(&e, "PreToolUse", other).await, serde_json::json!({}));
    // Nor smurg's own command when the call names another folder to run it in.
    let elsewhere = input(
        "PreToolUse",
        serde_json::json!({"toolCall": {"name": "run_command",
            "args": {"CommandLine": format!("{SMURG} check --peek"), "Cwd": "/"}}}),
    );
    assert_eq!(g.hook(&e, "PreToolUse", elsewhere).await, serde_json::json!({}));

    let stop = || input("Stop", serde_json::json!({"continuationActive": false}));
    assert_eq!(g.hook(&e, "Stop", stop()).await, serde_json::json!({}));
    e.wait_status(&s.id, SessionStatus::Idle).await;

    // Idle: mail does not wake it, and the sender is told so.
    let b = OwnClaude::start();
    b.register(&e, "b").await;
    let o = b
        .cli(
            &e,
            &[
                "--json",
                "send",
                "--to",
                &Env::addr("agy-1"),
                "--subject",
                "s",
                "--body",
                "hi",
            ],
        )
        .await;
    assert!(sent_of(&o).cannot_wake);
    let o = b.cli(&e, &["agents"]).await;
    assert!(
        out_of(&o).contains("delivered, read when its next turn ends"),
        "{}",
        out_of(&o)
    );
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(e.info(&s.id).status, SessionStatus::Idle);
    assert!(codex_calls(&bin).is_empty());
    // The owner's prompt waits too: nothing listens.
    let r = e
        .api(SessionPromptParams {
            workspace: None,
            machine: None,
            session: s.id,
            text: "and the docs".into(),
        })
        .await
        .unwrap();
    assert!(!r.listens);
    // Its next turn ends: both, in Antigravity's form.
    g.hook(
        &e,
        "PreInvocation",
        input("PreInvocation", serde_json::json!({"invocationNum": 0})),
    )
    .await;
    assert_eq!(
        g.hook(&e, "Stop", stop()).await,
        serde_json::json!({"decision": "continue",
            "reason": prompt_note(&owner_prompts(&["and the docs".to_string()]), 1)})
    );
    let o = g.cli(&e, &["check"]).await;
    assert!(out_of(&o).contains("| hi"), "{}{}", out_of(&o), err_of(&o));
    assert_eq!(g.hook(&e, "Stop", stop()).await, serde_json::json!({}));
}

/// A session smurg starts with `--kind codex` runs `codex -- <prompt>`, and only while smurg's plugin
/// is installed in Codex (its marker holds this version); `--kind antigravity` runs `agy
/// --prompt-interactive <prompt>`. Without a kind the machine's default agent starts, which `smurg
/// settings --default-agent` sets; the status lists the agents found.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sessions_of_other_agents_start_with_their_command() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::Builder::new().prefix("sa").tempdir_in("/tmp").unwrap();
    // Stand-ins that write their arguments and stay. Asked for `--help`, they name two options as
    // Codex's help does: the daemon starts a Codex with the options its help names.
    let stand_in = |name: &str| {
        let p = tmp.path().join(name);
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --help ]; then\n  printf '%s\\n' 'Options:' '  -c, --config <key=value>' \\\n    '          Override a value' '      --no-daemon' '          Run without the shared server'\n  exit 0\nfi\n\
                 printf '%s\\n' \"$@\" > '{}.args'\necho ready\nexec sleep 600\n",
                p.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    let codex = stand_in("codex");
    let agy = stand_in("agy");
    let args_of = |p: &Path| std::fs::read_to_string(format!("{}.args", p.display())).unwrap_or_default();
    let (c2, a2) = (codex.clone(), agy.clone());
    let e = env_custom(false, Timings::default(), None, move |cfg| {
        cfg.codex_bin = c2.to_string_lossy().into_owned();
        cfg.agy_bin = a2.to_string_lossy().into_owned();
    })
    .await;
    let st = e.api(StatusParams {}).await.unwrap();
    assert_eq!(st.api, LOCAL_API);
    assert_eq!(
        st.agents,
        [AgentKind::Claude, AgentKind::Codex, AgentKind::Antigravity]
    );
    assert_eq!(st.default_agent, None);
    let start = |agent: Option<AgentKind>, prompt: Option<&str>| SessionStartParams {
        workspace: None,
        machine: None,
        kind: SessionKind::Claude,
        agent,
        name: None,
        worktree: None,
        title: Some("a title".into()),
        prompt: prompt.map(str::to_string),
        cols: Some(80),
        rows: Some(24),
    };

    // Not without smurg's plugin in Codex, nor with a plugin of another version.
    let err = e
        .api(start(Some(AgentKind::Codex), Some("fix it")))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
    assert!(err.message.contains("smurg setup"), "{err:?}");
    std::fs::write(e.home.join("plugin.installed.codex"), "0.0.1\n").unwrap();
    assert!(e.api(start(Some(AgentKind::Codex), None)).await.is_err());
    let o = e.cli(&["session", "start", "--kind", "codex"]).await;
    assert!(err_of(&o).contains("smurg setup"), "{}", err_of(&o));
    assert!(
        e.api(SessionListParams::default())
            .await
            .unwrap()
            .sessions
            .is_empty()
    );

    std::fs::write(
        e.home.join("plugin.installed.codex"),
        format!("{}\n", env!("CARGO_PKG_VERSION")),
    )
    .unwrap();
    let s = e
        .api(start(Some(AgentKind::Codex), Some("fix it")))
        .await
        .unwrap()
        .session;
    assert_eq!((s.name.as_str(), s.agent), ("codex-1", Some(AgentKind::Codex)));
    assert_eq!(s.kind, SessionKind::Claude);
    e.wait_output(&s.id, "ready").await;
    // No plugin folder and no name on Codex's command line; not Codex's shared background server, and
    // no menu about an update before the prompt.
    assert_eq!(
        args_of(&codex),
        "--no-daemon\n-c\ncheck_for_update_on_startup=false\n--\nfix it\n"
    );

    std::fs::write(
        e.home.join("plugin.installed.antigravity"),
        format!("{}\n", env!("CARGO_PKG_VERSION")),
    )
    .unwrap();
    let o = e.cli(&["session", "start", "--kind", "antigravity"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    let a = e.live("agy-1").expect("agy-1");
    assert_eq!(a.agent, Some(AgentKind::Antigravity));
    e.wait_output(&a.id, "ready").await;
    // No arguments (printf writes one empty line).
    assert_eq!(args_of(&agy), "\n");
    let a2 = e
        .api(start(Some(AgentKind::Antigravity), Some("plan it")))
        .await
        .unwrap()
        .session;
    e.wait_output(&a2.id, "ready").await;
    assert_eq!(args_of(&agy), "--prompt-interactive\nplan it\n");
    let o = e.cli(&["session", "list"]).await;
    assert!(
        out_of(&o).contains("codex") && out_of(&o).contains("antigravity"),
        "{}",
        out_of(&o)
    );

    // Without a kind: the first agent found, then the one the owner set.
    let o = e.cli(&["session", "start"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert!(e.live("claude-1").is_some());
    let o = e.cli(&["settings", "--default-agent", "codex"]).await;
    assert!(
        out_of(&o).contains("default agent: codex"),
        "{}{}",
        out_of(&o),
        err_of(&o)
    );
    assert_eq!(
        e.api(StatusParams {}).await.unwrap().default_agent,
        Some(AgentKind::Codex)
    );
    let o = e.cli(&["session", "start"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert_eq!(e.live("codex-2").unwrap().agent, Some(AgentKind::Codex));
    // Claude Code asked for by name is Claude Code, whatever the default is.
    let o = e.cli(&["session", "start", "--kind", "claude"]).await;
    assert!(o.status.success(), "{}", err_of(&o));
    assert_eq!(e.live("claude-2").unwrap().agent, None);
    let o = e.cli(&["status"]).await;
    assert!(
        out_of(&o).contains("agents found: claude, codex, antigravity (default: codex)"),
        "{}",
        out_of(&o)
    );
}

/// Section 7b: `smurg plugin install` installs smurg's plugin into Codex and Antigravity (their
/// commands are stand-ins that record plugin calls and otherwise run as an agent), writes their
/// markers, and after it `smurg session start --kind codex` is no longer refused. `--agent` limits it
/// to one agent, `smurg plugin path --agent` names each agent's folder, and `smurg plugin uninstall`
/// runs each agent's remove commands and removes the markers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plugin_install_makes_codex_sessions_possible() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::Builder::new().prefix("pi").tempdir_in("/tmp").unwrap();
    let fake_home = tmp.path().join("fh");
    std::fs::create_dir_all(&fake_home).unwrap();
    // `<name> plugin …` records its arguments; anything else runs as an agent that stays.
    let stand_in = |name: &str| {
        let p = tmp.path().join(name);
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\nif [ \"$1\" = plugin ]; then echo \"$@\" >> '{0}.calls'; exit 0; fi\necho ready\nexec sleep 600\n",
                p.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    let codex = stand_in("codex");
    let agy = stand_in("agy");
    let calls = |p: &Path| -> Vec<String> {
        std::fs::read_to_string(format!("{}.calls", p.display()))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    };
    let (c2, a2) = (codex.clone(), agy.clone());
    let e = env_custom(false, Timings::default(), None, move |cfg| {
        cfg.codex_bin = c2.to_string_lossy().into_owned();
        cfg.agy_bin = a2.to_string_lossy().into_owned();
    })
    .await;
    let missing = tmp.path().join("no-claude");
    let smurg = |args: &[&str]| {
        let mut c = tokio::process::Command::new(SMURG);
        without_session_env(c.as_std_mut());
        c.args(args)
            .env("SMURG_HOME", &e.home)
            .env("HOME", &fake_home)
            .env("SMURG_CLAUDE_BIN", &missing)
            .env("SMURG_CODEX_BIN", &codex)
            .env("SMURG_AGY_BIN", &agy);
        c.output()
    };

    let o = smurg(&["session", "start", "--kind", "codex"]).await.unwrap();
    assert!(err_of(&o).contains("smurg setup"), "{}", err_of(&o));

    // Both found agents; Claude Code is not there and is not an error.
    let o = smurg(&["plugin", "install"]).await.unwrap();
    assert!(o.status.success(), "{}{}", out_of(&o), err_of(&o));
    let out = out_of(&o);
    assert!(
        out.contains(&format!(
            "installed smurg@smurg for Codex (from {})",
            e.home.join("codex-marketplace").display()
        )),
        "{out}"
    );
    assert!(out.contains("choose \"Trust all and continue\""), "{out}");
    assert!(
        out.contains(&format!(
            "installed smurg for Antigravity (from {})",
            e.home.join("agy-plugin").display()
        )),
        "{out}"
    );
    assert!(!out.contains("Claude Code"), "{out}");
    assert_eq!(
        calls(&codex),
        [
            "plugin marketplace remove smurg".to_string(),
            format!(
                "plugin marketplace add {}",
                e.home.join("codex-marketplace").display()
            ),
            "plugin add smurg@smurg".to_string(),
        ]
    );
    assert_eq!(
        calls(&agy),
        [
            "plugin uninstall smurg".to_string(),
            format!("plugin install {}", e.home.join("agy-plugin").display()),
        ]
    );
    for m in ["plugin.installed.codex", "plugin.installed.antigravity"] {
        let text = std::fs::read_to_string(e.home.join(m)).unwrap();
        assert_eq!(text.lines().next(), Some(env!("CARGO_PKG_VERSION")), "{m}");
    }
    assert!(!e.home.join("plugin.installed").exists());

    // Codex sessions start now.
    let o = smurg(&["session", "start", "--kind", "codex"]).await.unwrap();
    assert!(o.status.success(), "{}", err_of(&o));
    let s = e.live("codex-1").expect("codex-1");
    e.wait_output(&s.id, "ready").await;

    // One agent only; its JSON.
    let o = smurg(&["--json", "plugin", "install", "--agent", "codex"])
        .await
        .unwrap();
    assert!(o.status.success(), "{}", err_of(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["agents"][0]["agent"], "codex", "{v}");
    assert_eq!(v["agents"][0]["installed"], true, "{v}");
    assert_eq!(v["agents"].as_array().unwrap().len(), 1, "{v}");
    assert!(v.get("installed").is_none(), "{v}");
    assert_eq!(calls(&agy).len(), 2);
    let o = smurg(&["plugin", "install", "--agent", "claude"]).await.unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(
        err_of(&o).contains("error: not_found: the command `") && err_of(&o).contains("SMURG_CLAUDE_BIN"),
        "{}",
        err_of(&o)
    );

    // The folders of each agent.
    for (agent, dir) in [
        ("codex", e.home.join("codex-marketplace")),
        ("antigravity", e.home.join("agy-plugin")),
        ("claude", e.home.join("marketplace/smurg")),
    ] {
        let o = smurg(&["plugin", "path", "--agent", agent]).await.unwrap();
        assert_eq!(out_of(&o).trim(), dir.to_str().unwrap(), "{agent}");
    }

    // Uninstall: each agent's remove commands, and the markers are gone.
    let o = smurg(&["plugin", "uninstall"]).await.unwrap();
    assert!(o.status.success(), "{}{}", out_of(&o), err_of(&o));
    assert!(
        out_of(&o).contains("removed smurg@smurg from Codex"),
        "{}",
        out_of(&o)
    );
    assert!(
        out_of(&o).contains("removed smurg from Antigravity"),
        "{}",
        out_of(&o)
    );
    let c = calls(&codex);
    assert_eq!(
        &c[c.len() - 2..],
        ["plugin remove smurg@smurg", "plugin marketplace remove smurg"]
    );
    assert_eq!(calls(&agy).last().unwrap(), "plugin uninstall smurg");
    assert!(!e.home.join("plugin.installed.codex").exists());
    assert!(!e.home.join("plugin.installed.antigravity").exists());
    let o = smurg(&["session", "start", "--kind", "codex"]).await.unwrap();
    assert!(err_of(&o).contains("smurg setup"), "{}", err_of(&o));
}
