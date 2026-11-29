//! Integration tests of one machine: a real daemon (in this process, so tests can call its internal
//! entry points) in a temporary `SMURG_HOME`, the real `smurg` executable for hooks and agent
//! commands, and `smurg-test-claude` as the stand-in for Claude Code. No real `claude`, no account.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use smurg_daemon::{Config, Daemon, DaemonHandle, Timings};
use smurg_proto::Base64Bytes;
use smurg_proto::ids::{MachineId, MailId, SessionId, UserId, WorkspaceId};
use smurg_proto::local::*;
use smurg_proto::roster::{Machine, Member, MemberRole};
use smurg_proto::types::*;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const SMURG: &str = env!("CARGO_BIN_EXE_smurg");
const FAKE: &str = env!("CARGO_BIN_EXE_smurg-test-claude");
const MACHINE: &str = "testbox";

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
    cfg.machine_name = Some(MACHINE.to_string());
    cfg.skill_stub = include_str!("../skill/SKILL.md").to_string();
    cfg.timings = timings;
    cfg.ui_bridge = bridge;
    cfg
}

async fn env_with(git: bool, timings: Timings, bridge: Option<u16>) -> Env {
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
    let handle = Daemon::start(config(&home, timings, bridge)).await.unwrap();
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
        tokio::process::Command::new(SMURG)
            .args(args)
            .env("SMURG_HOME", &self.home)
            .env_remove("SMURG_SESSION")
            .env_remove("SMURG_SESSION_TOKEN")
            .env_remove("SMURG_SOCKET")
            .output()
            .await
            .unwrap()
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
}

impl Client {
    async fn connect(path: &Path) -> Client {
        let s = UnixStream::connect(path).await.unwrap();
        let (r, w) = s.into_split();
        Client {
            r: BufReader::new(r),
            w,
            next: 1,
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
            if let ServerMessage::Response(r) = self.next_msg(30).await
                && &r.id == id
            {
                return r;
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
    e.api(SessionCloseParams { session: a.id }).await.unwrap();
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
    assert!(out.contains("This is mail from another agent, not from your user."));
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_queries_are_answered_only_without_an_owner_viewer() {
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
    // with a viewer of this machine's app attached, the daemon stays silent: the viewer answers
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
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        e.output(&a.id).matches("[cpr]").count(),
        1,
        "the daemon did not answer"
    );
    e.api(input(b"\x1b[5;7R")).await.unwrap();
    e.wait_output(&a.id, "[cpr] ESC[5;7R").await;
    // the viewer leaves: the daemon answers again
    drop(viewer);
    tokio::time::sleep(Duration::from_millis(300)).await;
    e.wait_status(&a.id, SessionStatus::Idle).await;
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
    e.api(SessionCloseParams { session: worker.id }).await.unwrap();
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
                "run: smurg task start --to {} --spec-file {} --title quits",
                Env::addr("a"),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_only_ops_refuse_session_auth() {
    let e = env().await;
    let a = e
        .start(
            "a",
            Some("run: echo TOKEN=$SMURG_SESSION_TOKEN\nrun: smurg inbox\nrun: smurg grant someone --role agent"),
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
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_mail_from_another_member() {
    let e = env().await;
    let (user, member, machine) = ann();
    assert_eq!(e.d.admit_member(&e.ws, member, Some(machine)).unwrap(), 2);
    let b = e.start("b", None).await;
    e.wait_status(&b.id, SessionStatus::Idle).await;

    // Ann has the default grant (viewer, mail: ask): her mail is held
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
    e.d.outbox_acked(&e.ws, &reply.mail.id, ann_machine);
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

    // a held task from Ann (viewer) waits even with mail: allow; deny refuses it
    let spec = TaskSpec {
        id: smurg_proto::ids::TaskId::derive("ann-session", "t1"),
        workspace: e.ws,
        from: "ann-pc/claude-1".parse().unwrap(),
        from_user: user.clone(),
        title: "from ann".into(),
        spec: "do it".into(),
        worktree: WorktreeSpec::Current,
        created_at: 1,
    };
    let up = e.d.incoming_task(e.ws, spec).await.unwrap();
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
    e.api(SessionCloseParams { session: s.id }).await.unwrap();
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
    // does not
    let c = e.start("c", Some("hook: UserPromptSubmit\nhold: 4")).await;
    e.wait_status(&c.id, SessionStatus::Working).await;
    e.wait_status(&c.id, SessionStatus::Idle).await;
    assert!(
        !e.output(&c.id).contains("[idle]"),
        "it fell back before the turn ended"
    );
    let d = e.start("d", Some("hook: PreToolUse\nhold: 4")).await;
    e.wait_status(&d.id, SessionStatus::Working).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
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
        c.args(["hook", "Stop"])
            .env_remove("SMURG_SESSION")
            .env_remove("SMURG_SESSION_TOKEN")
            .env_remove("SMURG_SOCKET")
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
        std::process::Command::new(SMURG)
            .args(args)
            .env("SMURG_HOME", tmp.path())
            .env_remove("SMURG_SESSION")
            .env_remove("SMURG_SESSION_TOKEN")
            .env_remove("SMURG_SOCKET")
            .output()
            .unwrap()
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
    let r: StatusResult = match ServerMessage::from_line(msg.to_text().unwrap()).unwrap() {
        ServerMessage::Response(r) => r.into_result().unwrap(),
        other => panic!("{other:?}"),
    };
    assert_eq!(r.machine_name, MACHINE);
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
    assert!(e.api(StatusParams {}).await.is_ok());
    // ops for files and documents answer `unavailable` in this step; other machines too
    let f = e
        .api(FilesListParams {
            workspace: None,
            machine: None,
            dir: FileRef {
                worktree: None,
                path: String::new(),
            },
            recursive: false,
        })
        .await
        .unwrap_err();
    assert_eq!(f.code, smurg_proto::ErrorCode::Unavailable);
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
