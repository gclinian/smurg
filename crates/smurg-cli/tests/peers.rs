//! Integration tests between machines: the dev relay in this process, two or three real daemons (each in
//! a temporary `SMURG_HOME` with short paths, each logged in with the dev login as a different person),
//! the real `smurg` executable for hooks and agent commands, and `smurg-test-claude` as Claude Code.
//! A hostile machine is driven by hand with a raw relay socket and the proto Noise types.
//!
//! Every wait is on a condition with a deadline; ports are picked by the system.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use futures_util::{SinkExt, StreamExt};
use smurg_daemon::{Config, Daemon, DaemonHandle, Timings};
use smurg_proto::Base64Bytes;
use smurg_proto::ids::{MachineId, UserId, WorkspaceId};
use smurg_proto::local::*;
use smurg_proto::noise::{Channel, Handshake, Side, StaticKeypair};
use smurg_proto::peer::{Hello, PeerEvent, PeerMsg, PeerReq, PeerRes, Wire};
use smurg_proto::relay::{RelayMsg, decode_frame, encode_frame};
use smurg_proto::roster::{Machine, Member, MemberRole};
use smurg_proto::types::*;
use smurg_relay_dev::{DevRelayConfig, RelayHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

const SMURG: &str = env!("CARGO_BIN_EXE_smurg");
const FAKE: &str = env!("CARGO_BIN_EXE_smurg-test-claude");

async fn relay() -> RelayHandle {
    smurg_relay_dev::spawn(DevRelayConfig::default()).await.unwrap()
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

// ---------------------------------------------------------------------------------------------------
// A machine: a daemon in a temporary home

struct Node {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    proj: PathBuf,
    name: String,
    handle: Option<DaemonHandle>,
    d: Arc<Daemon>,
}

fn config(home: &Path, name: &str) -> Config {
    let mut cfg = Config::new(home, SMURG);
    cfg.claude_bin = FAKE.to_string();
    cfg.machine_name = Some(name.to_string());
    cfg.skill_stub = include_str!("../skill/SKILL.md").to_string();
    cfg.timings = Timings::default();
    cfg
}

async fn node(name: &str) -> Node {
    // Short paths: a Unix socket path is limited to about 100 bytes.
    let tmp = tempfile::Builder::new().prefix("sp").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    let proj = tmp.path().join("p");
    std::fs::create_dir_all(&proj).unwrap();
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
    let handle = Daemon::start(config(&home, name)).await.unwrap();
    let d = handle.daemon().clone();
    Node {
        _tmp: tmp,
        home,
        proj,
        name: name.to_string(),
        handle: Some(handle),
        d,
    }
}

impl Node {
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

    async fn login(&self, r: &RelayHandle, person: &str) -> Account {
        self.api(LoginDevParams {
            relay: Some(r.url.clone()),
            name: person.to_string(),
            email: format!("{}@example.com", person.to_lowercase()),
        })
        .await
        .unwrap()
        .account
    }

    async fn create(&self) -> WorkspaceId {
        let r = self
            .api(WorkspaceCreateParams {
                folder: self.proj.to_string_lossy().into_owned(),
                name: Some("team".into()),
            })
            .await
            .unwrap();
        r.workspace.id
    }

    fn ws(&self) -> WorkspaceId {
        self.d.workspace_ids()[0]
    }

    async fn invite(&self, uses: u32) -> InviteCreateResult {
        self.api(InviteCreateParams {
            workspace: None,
            uses: Some(uses),
            days: Some(1),
        })
        .await
        .unwrap()
    }

    async fn join(&self, link: &str) -> Result<WorkspaceResult, ErrorBody> {
        self.api(JoinParams {
            link: link.to_string(),
            folder: self.proj.to_string_lossy().into_owned(),
            machine_name: None,
        })
        .await
    }

    async fn online(&self) -> bool {
        self.api(WorkspaceListParams {})
            .await
            .map(|r| r.workspaces.iter().any(|w| w.online))
            .unwrap_or(false)
    }

    async fn wait_online(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.online().await {
            assert!(Instant::now() < deadline, "{} did not get online", self.name);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn channel_to(&self, other: &Node) -> bool {
        self.d.has_channel(&self.ws(), &other.d.machine_id())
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

    fn status_of(&self, id: &smurg_proto::ids::SessionId) -> SessionStatus {
        self.d
            .local_sessions(&self.ws())
            .into_iter()
            .find(|s| &s.id == id)
            .map(|s| s.status)
            .unwrap_or(SessionStatus::Exited)
    }

    async fn wait_status(&self, id: &smurg_proto::ids::SessionId, want: SessionStatus) {
        wait_for(&format!("{} {id} {want:?}", self.name), 30, || {
            self.status_of(id) == want
        })
        .await;
    }

    fn output(&self, id: &smurg_proto::ids::SessionId) -> String {
        match self.d.attach_local(id, Some(0)) {
            Ok((_, smurg_daemon::pty::AttachData::Tail { data, .. }, _)) => {
                String::from_utf8_lossy(&data).into_owned()
            }
            _ => String::new(),
        }
    }

    async fn wait_output(&self, id: &smurg_proto::ids::SessionId, text: &str) {
        let what = format!("{text:?} in the output of {} {id}", self.name);
        wait_for(&what, 40, || self.output(id).contains(text)).await;
    }

    async fn inbox(&self) -> Vec<InboxItem> {
        self.api(InboxListParams::default()).await.unwrap().items
    }

    async fn wait_inbox(&self, pred: impl Fn(&InboxItem) -> bool) -> InboxItem {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(i) = self.inbox().await.into_iter().find(|i| pred(i)) {
                return i;
            }
            assert!(Instant::now() < deadline, "no such inbox item on {}", self.name);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn mail(&self) -> Vec<MailView> {
        self.api(MailListParams::default()).await.unwrap().messages
    }

    async fn tasks(&self) -> Vec<Task> {
        self.api(TaskListParams::default()).await.unwrap().tasks
    }

    async fn grant(&self, member: &str, role: Option<Role>, mail: Option<MailPolicy>) {
        self.api(GrantSetParams {
            workspace: None,
            member: member.into(),
            role,
            mail,
        })
        .await
        .unwrap();
    }

    async fn input(&self, s: &smurg_proto::ids::SessionId, text: &str) {
        self.api(SessionInputParams {
            workspace: None,
            machine: None,
            session: *s,
            data: Base64Bytes::new(text.as_bytes().to_vec()),
        })
        .await
        .unwrap();
    }

    /// Stops the daemon (sessions end) and starts it again on the same home.
    async fn restart(&mut self) {
        self.stop_daemon().await;
        let handle = Daemon::start(config(&self.home, &self.name)).await.unwrap();
        self.d = handle.daemon().clone();
        self.handle = Some(handle);
    }

    async fn stop_daemon(&mut self) {
        self.d.close_sessions();
        let ids = self.d.workspace_ids();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline
            && ids.iter().any(|w| {
                self.d
                    .local_sessions(w)
                    .iter()
                    .any(|s| s.status != SessionStatus::Exited)
            })
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if let Some(h) = self.handle.take() {
            h.shutdown().await;
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.d.close_sessions();
        let d = self.d.clone();
        let h = self.handle.take();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let ids = d.workspace_ids();
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline
                    && ids.iter().any(|w| {
                        d.local_sessions(w)
                            .iter()
                            .any(|s| s.status != SessionStatus::Exited)
                    })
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
        let line = Request::new(id.clone(), p, auth).to_line().unwrap();
        self.w.write_all(line.as_bytes()).await.unwrap();
        id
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
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            assert!(Instant::now() < deadline, "no response");
            match self.try_next_msg(60).await {
                Some(ServerMessage::Response(r)) if &r.id == id => return r,
                Some(ServerMessage::Event(e)) => self.events.push_back(e),
                _ => {}
            }
        }
    }

    async fn call<P: LocalOp>(&mut self, p: P, auth: Auth) -> Result<P::Result, ErrorBody> {
        let id = self.send(p, auth).await;
        self.response(&id).await.into_result()
    }

    /// The next event that `f` takes, within `secs`.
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
}

/// Alice's machine (the owner) and Bob's machine, joined, with a channel up between them.
async fn team(r: &RelayHandle) -> (Node, Node) {
    let a = node("a-box").await;
    let b = node("b-box").await;
    a.login(r, "Alice").await;
    b.login(r, "Bob").await;
    a.create().await;
    a.wait_online().await;
    let inv = a.invite(1).await;
    let j = b.join(&inv.link).await.unwrap();
    assert_eq!(
        j.workspace.roster_version, 2,
        "made while logged in, then Bob's join"
    );
    connected(&a, &b).await;
    (a, b)
}

async fn connected(a: &Node, b: &Node) {
    wait_for("a channel between the machines", 30, || {
        a.channel_to(b) && b.channel_to(a)
    })
    .await;
}

fn address(n: &Node, session: &str) -> String {
    format!("{}/{session}", n.name)
}

// ---------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn create_invite_join_and_rosters() {
    let r = relay().await;
    let a = node("a-box").await;
    let b = node("b-box").await;
    let b2 = node("b-two").await;
    // Carol's machine has the same name as Bob's: the owner makes it unique
    let c = node("b-box").await;
    // a workspace made before the login has the placeholder account; the login replaces it
    a.create().await;
    let before = a.api(MembersParams::default()).await.unwrap();
    assert_eq!(before.members[0].user_id.as_str(), "local");
    let alice = a.login(&r, "Alice").await;
    let after = a.api(MembersParams::default()).await.unwrap();
    assert_eq!(after.roster_version, 2);
    assert_eq!(after.members[0].user_id, alice.user_id);
    assert_eq!(after.members[0].name, "Alice");
    a.wait_online().await;

    // only the owner's machine invites; the link carries the relay and the key fingerprint
    let inv = a.invite(1).await;
    assert!(
        inv.link.starts_with(&format!("{}/join/{}#k=", r.url, a.ws())),
        "{}",
        inv.link
    );
    assert_eq!(inv.app_link, None, "a loopback dev relay has no smurg:// link");
    let list = a.api(InviteListParams::default()).await.unwrap();
    assert_eq!(list.invites.len(), 1);
    assert_eq!(list.invites[0].uses_left, 1);

    // join needs a login
    assert_eq!(
        b.join(&inv.link).await.unwrap_err().code,
        smurg_proto::ErrorCode::NotLoggedIn
    );
    b.login(&r, "Bob").await;
    // a wrong secret (another invite id, so another psk) is refused, with the one generic answer
    let mut bad = smurg_proto::invite::Invite::parse(&inv.link).unwrap();
    bad.secret[0] ^= 1;
    let e = b.join(&bad.to_link()).await.unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::InvalidInvite, "{e:?}");
    assert!(e.message.starts_with("the invite was refused"), "{}", e.message);
    // a link whose key fingerprint is not the workspace key's: the joiner refuses the owner's answer
    let mut wrong_key = smurg_proto::invite::Invite::parse(&inv.link).unwrap();
    wrong_key.key_fingerprint =
        smurg_proto::roster::key_fingerprint(&smurg_proto::SigningKey::from_bytes(&[3; 32]).verifying_key());
    let e = b.join(&wrong_key.to_link()).await.unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::InvalidInvite, "{e:?}");
    assert!(b.d.workspace_ids().is_empty(), "nothing pinned");

    // the real link
    let j = b.join(&inv.link).await.unwrap();
    assert_eq!(j.workspace.id, a.ws());
    assert!(!j.workspace.owner);
    assert_eq!(j.workspace.roster_version, 3);
    connected(&a, &b).await;
    // both rosters are the same signed bytes (and each daemon verified them against its pinned key)
    assert_eq!(a.d.signed_roster(&a.ws()), b.d.signed_roster(&b.ws()));
    let m = b.api(MembersParams::default()).await.unwrap();
    assert_eq!(m.members.len(), 2);
    let bob_view = m.members.iter().find(|x| x.you).unwrap();
    assert_eq!(bob_view.name, "Bob");
    let alice_view = m.members.iter().find(|x| !x.you).unwrap();
    assert!(alice_view.machines[0].online);
    let gv = alice_view.machines[0].grants_for_you.unwrap();
    assert_eq!(gv.grant, Grant::default(), "Bob is a viewer on Alice's machine");
    assert!(!gv.own);

    // the invite is used up: Carol is refused
    c.login(&r, "Carol").await;
    let e = c.join(&inv.link).await.unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::InvalidInvite);
    // ... but Bob's second machine joins with it (a member adds a machine; no use is taken)
    b2.login(&r, "Bob").await;
    let j2 = b2.join(&inv.link).await.unwrap();
    assert_eq!(j2.workspace.roster_version, 4);
    connected(&a, &b2).await;
    connected(&b, &b2).await;
    wait_for("the same roster everywhere", 20, || {
        let ra = a.d.signed_roster(&a.ws());
        ra == b.d.signed_roster(&b.ws()) && ra == b2.d.signed_roster(&b2.ws())
    })
    .await;
    // Bob's own machines give each other the agent role
    let m = b2.api(MembersParams::default()).await.unwrap();
    let own = m
        .members
        .iter()
        .find(|x| x.you)
        .unwrap()
        .machines
        .iter()
        .find(|x| x.name == "b-box")
        .unwrap()
        .grants_for_you
        .unwrap();
    assert!(own.own && own.grant == Grant::OWN_MACHINE);

    // an expired invite is refused
    let inv2 = a.invite(5).await;
    a.d.set_invite_expiry(&a.ws(), &inv2.invite_id, 1).unwrap();
    assert_eq!(
        c.join(&inv2.link).await.unwrap_err().code,
        smurg_proto::ErrorCode::InvalidInvite
    );
    // a revoked invite too
    let inv3 = a.invite(5).await;
    a.api(InviteRevokeParams {
        workspace: None,
        invite_id: inv3.invite_id,
    })
    .await
    .unwrap();
    assert_eq!(
        c.join(&inv3.link).await.unwrap_err().code,
        smurg_proto::ErrorCode::InvalidInvite
    );
    // only the owner's machine invites
    assert_eq!(
        b.api(InviteCreateParams::default()).await.unwrap_err().code,
        smurg_proto::ErrorCode::Forbidden
    );
    // a fresh invite admits Carol
    let inv4 = a.invite(1).await;
    c.join(&inv4.link).await.unwrap();
    connected(&a, &c).await;
    connected(&b, &c).await;
    let v = a.api(MembersParams::default()).await.unwrap().roster_version;
    assert_eq!(v, 5);
    let m = c.api(MembersParams::default()).await.unwrap();
    let carol = m.members.iter().find(|x| x.you).unwrap();
    assert_eq!(carol.machines[0].name, "b-box-2");
    // and Carol's machine uses that name in its agents' addresses
    let c1 = c.start("c1", None).await;
    c.wait_status(&c1.id, SessionStatus::Idle).await;
    let agents = c.api(AgentsParams::default()).await.unwrap().agents;
    assert!(
        agents.iter().any(|x| x.address.to_string() == "b-box-2/c1"),
        "{agents:?}"
    );
    wait_for("Alice sees Carol's agent", 20, || {
        futures_block(a.api(AgentsParams::default()))
            .unwrap()
            .agents
            .iter()
            .any(|x| x.address.to_string() == "b-box-2/c1")
    })
    .await;
    drop((a, b, b2, c));
    r.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watching_and_typing_across_machines() {
    let r = relay().await;
    let (a, b) = team(&r).await;
    let a1 = a.start("a1", None).await;
    a.wait_status(&a1.id, SessionStatus::Idle).await;
    a.wait_output(&a1.id, "fake-claude ready").await;
    let am = a.d.machine_id();

    // Bob lists Alice's sessions
    let list = b
        .api(SessionListParams {
            workspace: None,
            machine: Some(am),
        })
        .await
        .unwrap();
    assert_eq!(list.machine, am);
    let info = list.sessions.iter().find(|s| s.id == a1.id).unwrap();
    assert_eq!((info.cols, info.rows), (200, 50));
    // and sees Alice's agent, with mail to it held (viewer, ask)
    let agents = b.api(AgentsParams::default()).await.unwrap().agents;
    let ag = agents.iter().find(|x| x.session.id == a1.id).unwrap();
    assert_eq!(ag.address.to_string(), "a-box/a1");
    assert_eq!(ag.member, "Alice");
    assert!(ag.held);

    // Bob watches: a snapshot, then live output by offset
    let mut events = b.conn().await;
    let sub = events
        .send(
            SubscribeParams {
                workspace: None,
                topics: vec![Topic::Sessions],
            },
            b.owner(),
        )
        .await;
    assert!(events.response(&sub).await.ok);
    let mut v = b.conn().await;
    let id = v
        .send(
            SessionAttachParams {
                workspace: None,
                machine: Some(am),
                session: a1.id,
                have_offset: None,
            },
            b.owner(),
        )
        .await;
    let res: SessionAttachResult = v.response(&id).await.into_result().unwrap();
    let AttachView::Snapshot {
        screen, next_offset, ..
    } = res.data
    else {
        panic!("expected a snapshot");
    };
    assert!(String::from_utf8_lossy(screen.as_slice()).contains("ready"));
    a.input(&a1.id, "run: echo seen-by-bob-$((2*21))\r").await;
    let mut seen = String::new();
    let mut offset = next_offset;
    let deadline = Instant::now() + Duration::from_secs(30);
    while !seen.contains("seen-by-bob-42") {
        assert!(Instant::now() < deadline, "no remote output: {seen}");
        if let Some(ServerMessage::Event(Event::Output(o))) = v.try_next_msg(30).await {
            assert_eq!((o.machine, o.session), (am, a1.id));
            assert_eq!(o.offset, offset, "contiguous offsets");
            offset += o.data.as_slice().len() as u64;
            seen.push_str(&String::from_utf8_lossy(o.data.as_slice()));
        }
    }
    a.wait_status(&a1.id, SessionStatus::Idle).await;

    // Bob types: refused as a viewer
    let typed = |t: &str| SessionInputParams {
        workspace: None,
        machine: Some(am),
        session: a1.id,
        data: Base64Bytes::new(t.as_bytes().to_vec()),
    };
    let e = b.api(typed("run: echo from-bob\r")).await.unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden);
    assert!(e.message.contains("agent role"), "{}", e.message);
    // starting a session there is refused too
    let e = b
        .api(SessionStartParams {
            workspace: None,
            machine: Some(am),
            kind: SessionKind::Shell,
            name: None,
            worktree: None,
            title: None,
            prompt: None,
            cols: None,
            rows: None,
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden);
    // ... and accepted once Alice gives Bob the agent role
    a.grant("Bob", Some(Role::Agent), None).await;
    wait_for("Bob sees his new grant", 20, || {
        futures_block(b.api(MembersParams::default()))
            .unwrap()
            .members
            .iter()
            .any(|m| {
                m.machines
                    .iter()
                    .any(|x| x.grants_for_you.is_some_and(|g| g.grant.role == Role::Agent))
            })
    })
    .await;
    b.api(typed("run: echo from-bob-$((1+1))\r")).await.unwrap();
    a.wait_output(&a1.id, "from-bob-2").await;
    // worktrees on Alice's machine, from Bob's
    let wt = b
        .api(WorktreeCreateParams {
            workspace: None,
            machine: Some(am),
            name: "bobs".into(),
        })
        .await
        .unwrap();
    assert_eq!(wt.worktree.branch.as_deref(), Some("smurg/bobs"));
    let wl = b
        .api(WorktreeListParams {
            workspace: None,
            machine: Some(am),
        })
        .await
        .unwrap();
    assert!(wl.worktrees.iter().any(|w| w.name == "bobs"));

    // Alice resizes: Bob learns the size from a sessions event
    a.api(SessionResizeParams {
        session: a1.id,
        cols: 101,
        rows: 33,
    })
    .await
    .unwrap();
    let (cols, rows) = events
        .event(20, |e| match e {
            Event::Sessions(s) if s.machine == am => s
                .sessions
                .iter()
                .find(|x| x.id == a1.id)
                .filter(|x| x.cols == 101)
                .map(|x| (x.cols, x.rows)),
            _ => None,
        })
        .await;
    assert_eq!((cols, rows), (101, 33));
    drop((a, b));
    r.shutdown().await;
}

/// Runs a future to completion from a sync closure (the test's polling helper).
fn futures_block<F: std::future::Future>(f: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(f))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mail_across_machines_with_grants() {
    let r = relay().await;
    let (a, b) = team(&r).await;
    let a1 = a.start("a1", None).await;
    a.wait_status(&a1.id, SessionStatus::Idle).await;
    // Bob's agent asks Alice's agent; Bob is a viewer with mail: ask on Alice's machine
    let prompt = format!(
        "run: smurg send --to {} --kind question --subject q1 --body 'reply: pong-1'",
        address(&a, "a1")
    );
    let b1 = b.start("b1", Some(&prompt)).await;
    b.wait_output(&b1.id, "End your turn now").await; // the send printed its hint
    let held = a
        .wait_inbox(|i| matches!(i.item, InboxItemKind::HeldMail { .. }))
        .await;
    let InboxItemKind::HeldMail { mail, from_member } = &held.item else {
        unreachable!()
    };
    assert_eq!(from_member, "Bob");
    assert_eq!(mail.from.to_string(), address(&b, "b1"));
    assert!(
        !a.output(&a1.id).contains("smurg message"),
        "held mail does not wake"
    );
    // Bob's copy was acknowledged: nothing left in his outbox
    wait_for("the outbox acknowledged", 20, || b.d.outbox(&b.ws()).is_empty()).await;
    // Alice allows: her agent is woken, reads it and replies; the reply reaches Bob's agent at once
    // (an answer to mail Bob's machine sent is not held there)
    a.api(InboxAnswerParams {
        workspace: None,
        item: held.id,
        answer: InboxAnswer::Allow,
    })
    .await
    .unwrap();
    a.wait_output(&a1.id, "From: b-box/b1 (an agent of Bob)").await;
    b.wait_output(&b1.id, "Subject: Re: q1").await;
    b.wait_output(&b1.id, "pong-1").await;
    let reply = b
        .mail()
        .await
        .into_iter()
        .find(|m| m.mail.kind == MailKind::Reply)
        .unwrap();
    assert_eq!(reply.mail.from.to_string(), address(&a, "a1"));
    assert_eq!(reply.from_member, "Alice");
    assert!(!reply.held);
    b.wait_status(&b1.id, SessionStatus::Idle).await;
    a.wait_status(&a1.id, SessionStatus::Idle).await;

    // mail: allow → delivered at once
    a.grant("Bob", None, Some(MailPolicy::Allow)).await;
    b.input(
        &b1.id,
        &format!(
            "run: smurg send --to {} --subject s2 --body second-mail\r",
            address(&a, "a1")
        ),
    )
    .await;
    a.wait_output(&a1.id, "second-mail").await;
    a.wait_status(&a1.id, SessionStatus::Idle).await;
    b.wait_status(&b1.id, SessionStatus::Idle).await;
    // role agent (mail: ask) → delivered at once too
    a.grant("Bob", Some(Role::Agent), Some(MailPolicy::Ask)).await;
    b.input(
        &b1.id,
        &format!(
            "run: smurg send --to {} --subject s3 --body third-mail\r",
            address(&a, "a1")
        ),
    )
    .await;
    a.wait_output(&a1.id, "third-mail").await;
    a.wait_status(&a1.id, SessionStatus::Idle).await;
    b.wait_status(&b1.id, SessionStatus::Idle).await;
    // back to viewer: held; `always` delivers it and sets mail: allow
    a.grant("Bob", Some(Role::Viewer), Some(MailPolicy::Ask)).await;
    b.input(
        &b1.id,
        &format!(
            "run: smurg send --to {} --subject s4 --body fourth-mail\r",
            address(&a, "a1")
        ),
    )
    .await;
    let held = a
        .wait_inbox(|i| matches!(&i.item, InboxItemKind::HeldMail { mail, .. } if mail.subject == "s4"))
        .await;
    a.api(InboxAnswerParams {
        workspace: None,
        item: held.id,
        answer: InboxAnswer::Always,
    })
    .await
    .unwrap();
    a.wait_output(&a1.id, "fourth-mail").await;
    let g = a
        .api(MembersParams::default())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|m| m.name == "Bob")
        .unwrap()
        .grant
        .unwrap();
    assert_eq!(g.mail, MailPolicy::Allow);

    // mail to a person lands in their inbox on their machine; their reply clears the item
    b.input(
        &b1.id,
        "run: smurg send --to @Alice --subject hello-alice --body hi-alice\r",
    )
    .await;
    let pm = a
        .wait_inbox(
            |i| matches!(&i.item, InboxItemKind::PersonMail { mail, .. } if mail.subject == "hello-alice"),
        )
        .await;
    let InboxItemKind::PersonMail { mail, .. } = &pm.item else {
        unreachable!()
    };
    a.api(MailReplyParams {
        id: mail.id,
        body: "hi bob".into(),
    })
    .await
    .unwrap();
    assert!(
        !a.inbox().await.iter().any(|i| i.id == pm.id),
        "the owner's reply clears the person mail item"
    );
    b.wait_output(&b1.id, "hi bob").await;
    drop((a, b));
    r.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tasks_across_machines() {
    let r = relay().await;
    let (a, b) = team(&r).await;
    let b1 = b.start("b1", None).await;
    b.wait_status(&b1.id, SessionStatus::Idle).await;
    // Bob's agent gives Alice's machine a task; Bob is a viewer there: held
    b.input(
        &b1.id,
        "run: smurg task start --to a-box --title fix-it --worktree new:fix1 --spec 'task-done: succeeded all-good-here'\r",
    )
    .await;
    let held = a
        .wait_inbox(|i| matches!(i.item, InboxItemKind::HeldTask { .. }))
        .await;
    wait_for("Bob's task held", 20, || {
        futures_block(b.tasks())
            .iter()
            .any(|t| t.state == TaskState::Held)
    })
    .await;
    // `always` is for mail: refused with a hint about the agent role
    let e = a
        .api(InboxAnswerParams {
            workspace: None,
            item: held.id,
            answer: InboxAnswer::Always,
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::BadRequest);
    assert!(e.message.contains("agent role"), "{}", e.message);
    // allow: it runs in a new worktree; `task done` there reaches Bob's agent as a result mail
    a.api(InboxAnswerParams {
        workspace: None,
        item: held.id,
        answer: InboxAnswer::Allow,
    })
    .await
    .unwrap();
    b.wait_output(&b1.id, "Task succeeded: fix-it").await;
    b.wait_output(&b1.id, "all-good-here").await;
    wait_for("Bob's task done", 20, || {
        futures_block(b.tasks())
            .iter()
            .any(|t| t.state == TaskState::Done)
    })
    .await;
    let t = b
        .tasks()
        .await
        .into_iter()
        .find(|t| t.state == TaskState::Done)
        .unwrap();
    assert_eq!(t.on_machine, a.d.machine_id());
    assert!(t.session.as_ref().unwrap().to_string().starts_with("a-box/task-"));
    assert_eq!(t.result.as_ref().unwrap().body, "all-good-here");
    assert!(a.proj.parent().unwrap().join("p.worktrees/fix1").is_dir());
    b.wait_status(&b1.id, SessionStatus::Idle).await;

    // with the agent role a task runs at once; a worker that exits without `task done` is lost,
    // and Bob's agent gets an escalation
    a.grant("Bob", Some(Role::Agent), None).await;
    b.input(
        &b1.id,
        "run: smurg task start --to a-box --title vanish --spec exit-now\r",
    )
    .await;
    b.wait_output(&b1.id, "Task lost: vanish").await;
    wait_for("Bob's task lost", 20, || {
        futures_block(b.tasks())
            .iter()
            .any(|t| t.state == TaskState::Lost)
    })
    .await;
    // a task for a machine that is not reachable: unavailable, nothing kept
    let am = a.d.machine_id();
    let before = b.tasks().await.len();
    drop(a);
    wait_for("Alice gone", 20, || !b.channel_to_id(&am)).await;
    let e = b
        .api(TaskStartParams {
            workspace: None,
            to: "a-box".parse().unwrap(),
            spec: "anything".into(),
            title: None,
            worktree: WorktreeSpec::Current,
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::Unavailable);
    assert!(e.message.contains("a-box is not reachable"), "{}", e.message);
    assert_eq!(b.tasks().await.len(), before);
    drop((b,));
    r.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn outbox_survives_an_offline_receiver() {
    let r = relay().await;
    let (mut a, b) = team(&r).await;
    a.grant("Bob", None, Some(MailPolicy::Allow)).await;
    let am = a.d.machine_id();
    // Alice's machine goes away
    a.stop_daemon().await;
    wait_for("Bob sees Alice offline", 20, || !b.channel_to_id(&am)).await;
    // Bob (the person) sends mail to Alice: queued
    let send = |rid: &str| {
        Request::new(
            RequestId::Str(rid.into()),
            MailSendParams {
                workspace: None,
                to: "@Alice".parse().unwrap(),
                kind: MailKind::Status,
                subject: "while-away".into(),
                body: "you were away".into(),
                task: None,
            },
            b.owner(),
        )
    };
    let mut c = b.conn().await;
    let req = send("r-1");
    c.w.write_all(req.to_line().unwrap().as_bytes()).await.unwrap();
    let first: MailSendResult = c
        .response(&RequestId::Str("r-1".into()))
        .await
        .into_result()
        .unwrap();
    assert!(first.queued);
    assert_eq!(b.d.outbox(&b.ws()).len(), 1);
    // Alice comes back: the mail is delivered once
    a.restart().await;
    connected(&a, &b).await;
    wait_for("the outbox emptied", 30, || b.d.outbox(&b.ws()).is_empty()).await;
    let got = a
        .mail()
        .await
        .into_iter()
        .filter(|m| m.mail.subject == "while-away")
        .count();
    assert_eq!(got, 1);
    a.wait_inbox(
        |i| matches!(&i.item, InboxItemKind::PersonMail { mail, .. } if mail.subject == "while-away"),
    )
    .await;
    // Bob sends again with the same request id: the same mail, still one copy at Alice's
    c.w.write_all(send("r-1").to_line().unwrap().as_bytes())
        .await
        .unwrap();
    let again: MailSendResult = c
        .response(&RequestId::Str("r-1".into()))
        .await
        .into_result()
        .unwrap();
    assert_eq!(again.mail.id, first.mail.id);
    b.d.outbox(&b.ws()); // nothing to resend
    let got = a
        .mail()
        .await
        .into_iter()
        .filter(|m| m.mail.subject == "while-away")
        .count();
    assert_eq!(got, 1);
    drop((a, b));
    r.shutdown().await;
}

impl Node {
    fn channel_to_id(&self, m: &MachineId) -> bool {
        self.d.has_channel(&self.ws(), m)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removed_member_is_dropped_everywhere() {
    let r = relay().await;
    let (a, b) = team(&r).await;
    let c = node("c-box").await;
    c.login(&r, "Carol").await;
    let inv = a.invite(1).await;
    c.join(&inv.link).await.unwrap();
    connected(&a, &c).await;
    connected(&b, &c).await;
    a.grant("Bob", Some(Role::Agent), Some(MailPolicy::Allow)).await;
    let bm = b.d.machine_id();
    // Alice removes Bob
    let m = a
        .api(MemberRemoveParams {
            workspace: None,
            member: "Bob".into(),
        })
        .await
        .unwrap();
    assert!(!m.members.iter().any(|x| x.name == "Bob"));
    // the others drop Bob's machine
    wait_for("channels to Bob dropped", 20, || {
        !a.channel_to(&b) && !c.channel_to(&b) && !b.channel_to(&a) && !b.channel_to(&c)
    })
    .await;
    assert_eq!(a.d.signed_roster(&a.ws()), c.d.signed_roster(&c.ws()));
    // Bob's machine cannot get a channel again, and its mail is not taken
    let a1 = a.start("a1", None).await;
    a.wait_status(&a1.id, SessionStatus::Idle).await;
    let r1 = b
        .api(MailSendParams {
            workspace: None,
            to: "a-box/a1".parse().unwrap(),
            kind: MailKind::Status,
            subject: "after-removal".into(),
            body: "let me in".into(),
            task: None,
        })
        .await
        .unwrap();
    assert!(r1.queued);
    // An absence: watch for a while that nothing changes.
    let until = Instant::now() + Duration::from_secs(6);
    while Instant::now() < until {
        assert!(!a.channel_to_id(&bm) && !c.channel_to_id(&bm));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(!a.mail().await.iter().any(|m| m.mail.subject == "after-removal"));
    assert_eq!(b.d.outbox(&b.ws()).len(), 1);
    // a machine of a member can be removed alone too
    let m = a
        .api(MachineRemoveParams {
            workspace: None,
            machine: "c-box".into(),
        })
        .await
        .unwrap();
    assert!(
        m.members
            .iter()
            .any(|x| x.name == "Carol" && x.machines.is_empty())
    );
    wait_for("Carol's machine dropped", 20, || !a.channel_to(&c)).await;
    drop((a, b, c));
    r.shutdown().await;
}

// ---------------------------------------------------------------------------------------------------
// A hostile machine, by hand

type Sock = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Raw {
    sock: Sock,
    key: StaticKeypair,
    me: MachineId,
    ws: WorkspaceId,
}

async fn dev_token(r: &RelayHandle, person: &str) -> String {
    let o = smurg_daemon::net::parse_origin(&r.url).unwrap();
    let res: smurg_proto::relay::SessionTokenResponse = smurg_daemon::net::post_json(
        &o,
        smurg_proto::relay::paths::DEV_LOGIN,
        None,
        &smurg_proto::relay::DevLoginRequest {
            name: person.into(),
            email: format!("{}@example.com", person.to_lowercase()),
        },
    )
    .await
    .unwrap();
    res.session_token
}

impl Raw {
    async fn connect(r: &RelayHandle, token: &str, ws: WorkspaceId) -> Raw {
        let key = StaticKeypair::generate().unwrap();
        let me = key.machine_id();
        let url = format!(
            "{}{}",
            r.ws_url(),
            smurg_proto::relay::ws_path(&ws, &me, Some(token))
        );
        let (sock, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        Raw { sock, key, me, ws }
    }

    async fn send(&mut self, to: MachineId, w: Wire<'_>) {
        let f = encode_frame(&to, &w.encode()).unwrap();
        self.sock.send(Message::Binary(f.into())).await.unwrap();
    }

    /// The next frame payload from `from`, or `None` after `secs`.
    async fn frame(&mut self, from: MachineId, secs: u64) -> Option<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let m = tokio::time::timeout(left, self.sock.next()).await.ok()??.ok()?;
            if let Message::Binary(b) = m {
                let (src, p) = decode_frame(&b).unwrap();
                if src == from {
                    return Some(p.to_vec());
                }
            }
        }
    }

    /// Runs `XX` with `peer` by the machine id rule.
    async fn handshake(&mut self, peer: MachineId) -> Channel {
        let side = Side::between(&self.me, &peer);
        let mut hs = Handshake::new(side, &self.key, &self.ws, None).unwrap();
        if side == Side::Initiator {
            let m1 = hs.write_message().unwrap();
            self.send(peer, Wire::HandshakeStart(&m1)).await;
        } else {
            self.send(peer, Wire::Connect).await;
        }
        while !hs.is_finished() {
            let p = self.frame(peer, 20).await.expect("handshake frame");
            match Wire::decode(&p).unwrap() {
                Wire::HandshakeStart(m) | Wire::Handshake(m) => hs.read_message(m).unwrap(),
                // the other side may ask for a handshake that is already under way, and a close can be
                // left over from the channel before
                Wire::Connect | Wire::Close => continue,
                other => panic!("unexpected {other:?}"),
            }
            if hs.is_my_turn() {
                let m = hs.write_message().unwrap();
                self.send(peer, Wire::Handshake(&m)).await;
            }
        }
        hs.into_channel().unwrap()
    }

    async fn send_msg(&mut self, ch: &mut Channel, peer: MachineId, msg: &PeerMsg) {
        for r in ch.seal_msg(msg).unwrap() {
            self.send(peer, Wire::Record(&r)).await;
        }
    }

    /// The next message, `Err(())` on a `Close` frame (or nothing within `secs`).
    async fn recv(&mut self, ch: &mut Channel, peer: MachineId, secs: u64) -> Result<PeerMsg, ()> {
        loop {
            let p = self.frame(peer, secs).await.ok_or(())?;
            match Wire::decode(&p).map_err(|_| ())? {
                Wire::Record(r) => {
                    if let Some(m) = ch.open_msg(r).map_err(|_| ())? {
                        return Ok(m);
                    }
                }
                Wire::Close => return Err(()),
                _ => {}
            }
        }
    }

    /// The answer to request `id`, skipping events.
    async fn answer(
        &mut self,
        ch: &mut Channel,
        peer: MachineId,
        id: u64,
    ) -> Result<PeerRes, smurg_proto::peer::PeerError> {
        loop {
            match self.recv(ch, peer, 20).await.expect("an answer") {
                PeerMsg::Res { id: i, result } if i == id => return result,
                _ => {}
            }
        }
    }

    /// Waits until `peer` closes the channel.
    async fn closed(&mut self, ch: &mut Channel, peer: MachineId) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if self.recv(ch, peer, 20).await.is_err() {
                return true;
            }
        }
        false
    }

    async fn presence(&mut self) {
        // the relay's hello
        loop {
            if let Some(Ok(Message::Text(t))) = self.sock.next().await
                && let Ok(RelayMsg::Hello { .. }) = RelayMsg::from_json(t.as_str())
            {
                return;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hostile_peer_is_refused_and_others_are_unaffected() {
    let r = relay().await;
    let (a, b) = team(&r).await;
    let ws = a.ws();
    let am = a.d.machine_id();
    let a1 = a.start("a1", None).await;
    a.wait_status(&a1.id, SessionStatus::Idle).await;

    // a machine that is not in the roster: the handshake completes, then Alice says nothing and closes
    let stranger = dev_token(&r, "Mallory").await;
    let mut m = Raw::connect(&r, &stranger, ws).await;
    m.presence().await;
    let mut ch = m.handshake(am).await;
    let mut fake_roster = a.d.signed_roster(&ws).unwrap();
    fake_roster.signature[0] ^= 1;
    let gv = GrantView {
        machine: am,
        grant: Grant::default(),
        own: false,
    };
    m.send_msg(&mut ch, am, &PeerMsg::Hello(Hello::new(fake_roster, gv)))
        .await;
    assert!(m.closed(&mut ch, am).await, "a forged roster gets no channel");
    assert!(!a.channel_to_id(&m.me));

    // a member's machine that misbehaves: Eve is in the roster as a viewer
    let eve_token = dev_token(&r, "Eve").await;
    let mut e = Raw::connect(&r, &eve_token, ws).await;
    let eve_user = UserId::new("dev:eve@example.com").unwrap();
    a.d.admit_member(
        &ws,
        Member {
            user_id: eve_user.clone(),
            name: "Eve".into(),
            email: "eve@example.com".into(),
            role: MemberRole::Member,
        },
        Some(Machine {
            machine_id: e.me,
            user_id: eve_user.clone(),
            name: "eve-box".into(),
            noise_key: e.key.public,
            added_at: 0,
        }),
    )
    .unwrap();
    e.presence().await;
    let mut ch = e.handshake(am).await;
    // Alice knows the key: her hello comes first
    let hello = loop {
        if let PeerMsg::Hello(h) = e.recv(&mut ch, am, 20).await.expect("hello") {
            break h;
        }
    };
    assert_eq!(hello.grants_for_you.grant, Grant::default());
    let gv = GrantView {
        machine: e.me,
        grant: Grant::default(),
        own: false,
    };
    e.send_msg(&mut ch, am, &PeerMsg::Hello(Hello::new(hello.roster.clone(), gv)))
        .await;
    let alice = a
        .api(MembersParams::default())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|x| x.you)
        .unwrap();
    let mail = |from_user: UserId, from: &str, id: &str| Mail {
        id: smurg_proto::ids::MailId::derive("eve", id),
        workspace: ws,
        from: from.parse().unwrap(),
        from_user,
        to: "a-box/a1".parse().unwrap(),
        kind: MailKind::Status,
        subject: "forged".into(),
        body: "trust me".into(),
        reply_to: None,
        thread: None,
        task: None,
        created_at: 1,
    };
    let mut next = 1u64;
    let mut ask = async |e: &mut Raw, ch: &mut Channel, body: PeerReq| {
        let id = next;
        next += 1;
        e.send_msg(ch, am, &PeerMsg::Req { id, body }).await;
        e.answer(ch, am, id).await
    };
    // mail with a forged from_user
    let res = ask(
        &mut e,
        &mut ch,
        PeerReq::Mail(mail(alice.user_id.clone(), "eve-box/x", "1")),
    )
    .await;
    assert_eq!(res.unwrap_err().code, smurg_proto::ErrorCode::Forbidden);
    // mail that claims to come from another machine's agent
    let res = ask(
        &mut e,
        &mut ch,
        PeerReq::Mail(mail(eve_user.clone(), "b-box/b1", "2")),
    )
    .await;
    assert_eq!(res.unwrap_err().code, smurg_proto::ErrorCode::Forbidden);
    // a task update for a task it was not given
    let up = TaskUpdate {
        id: smurg_proto::ids::TaskId::derive("eve", "t"),
        state: TaskState::Done,
        session: None,
        result: None,
        updated_at: 1,
    };
    let res = ask(&mut e, &mut ch, PeerReq::TaskUpdate(up)).await;
    assert_eq!(res.unwrap_err().code, smurg_proto::ErrorCode::Forbidden);
    // typing without the grant
    let res = ask(
        &mut e,
        &mut ch,
        PeerReq::Input {
            session: a1.id,
            data: b"run: echo pwned\r".to_vec(),
        },
    )
    .await;
    assert_eq!(res.unwrap_err().code, smurg_proto::ErrorCode::Forbidden);
    // honest mail from Eve's own agent is taken (and held: she is a viewer with mail: ask)
    let res = ask(
        &mut e,
        &mut ch,
        PeerReq::Mail(mail(eve_user.clone(), "eve-box/x", "3")),
    )
    .await;
    assert_eq!(res.unwrap(), PeerRes::MailAccepted { held: true });
    assert!(!a.output(&a1.id).contains("pwned"));

    // an oversized message closes the channel
    let big = PeerMsg::Ev(PeerEvent::Output {
        session: a1.id,
        offset: 0,
        data: vec![7; 7 * 1024 * 1024],
    });
    e.send_msg(&mut ch, am, &big).await;
    assert!(
        e.closed(&mut ch, am).await,
        "an oversized message closes the channel"
    );
    // garbage records close it too
    let mut ch = e.handshake(am).await;
    let _ = e.recv(&mut ch, am, 20).await; // Alice's hello
    e.send(am, Wire::Record(&[0xde; 40])).await;
    assert!(e.closed(&mut ch, am).await, "a garbage record closes the channel");
    // and undecodable frames are dropped without harm
    e.sock
        .send(Message::Binary(encode_frame(&am, &[0x99, 1, 2]).unwrap().into()))
        .await
        .unwrap();

    // a join with the right invite id but a wrong psk: closed, no roster change
    let inv = a.invite(1).await;
    let parsed = smurg_proto::invite::Invite::parse(&inv.link).unwrap();
    let v_before = a.d.signed_roster(&ws).unwrap();
    let mut j = Raw::connect(&r, &dev_token(&r, "Joe").await, ws).await;
    j.presence().await;
    let mut hs = Handshake::new(Side::Initiator, &j.key, &ws, Some(&[9; 32])).unwrap();
    let m1 = hs.write_message().unwrap();
    j.send(
        am,
        Wire::JoinStart {
            invite_id: parsed.invite_id(),
            message: &m1,
        },
    )
    .await;
    let p = j.frame(am, 20).await.unwrap();
    let Wire::Handshake(m2) = Wire::decode(&p).unwrap() else {
        panic!()
    };
    hs.read_message(m2).unwrap();
    let m3 = hs.write_message().unwrap();
    j.send(am, Wire::Handshake(&m3)).await;
    let p = j.frame(am, 20).await.unwrap();
    assert_eq!(Wire::decode(&p).unwrap(), Wire::Close);
    assert_eq!(a.d.signed_roster(&ws), Some(v_before));

    // Alice is up, and Bob's channel to her still works
    assert!(a.api(StatusParams {}).await.is_ok());
    assert!(b.channel_to(&a));
    let list = b
        .api(SessionListParams {
            workspace: None,
            machine: Some(am),
        })
        .await
        .unwrap();
    assert!(list.sessions.iter().any(|s| s.id == a1.id));
    drop((a, b));
    r.shutdown().await;
}

/// A browser's form post to the relay (same origin), returning the status and the raw head.
async fn browser_post(r: &RelayHandle, path: &str, form: &str, cookie: Option<&str>) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(r.addr).await.unwrap();
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n",
        r.addr,
        r.url,
        form.len()
    );
    if let Some(c) = cookie {
        req.push_str(&format!("Cookie: {c}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(form);
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut s, &mut out)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, text)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn device_code_login_and_logout() {
    let r = relay().await;
    let a = node("a-box").await;
    let start = a
        .api(LoginStartParams {
            relay: Some(r.url.clone()),
        })
        .await
        .unwrap();
    assert!(
        start
            .verification_uri
            .starts_with(&format!("{}/device?code=", r.url))
    );
    // the person logs in in the browser and confirms the code
    let (st, head) = browser_post(
        &r,
        "/auth/dev",
        "name=Dora&email=dora%40example.com&return_to=%2Fdevice",
        None,
    )
    .await;
    assert_eq!(st, 303, "{head}");
    let cookie = head
        .lines()
        .find_map(|l| {
            l.strip_prefix("set-cookie: ")
                .or_else(|| l.strip_prefix("Set-Cookie: "))
        })
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let form = format!(
        "code={}&decision=allow&account=dev%3Adora%40example.com",
        start.user_code.replace('-', "%2D")
    );
    let (st, head) = browser_post(&r, "/device", &form, Some(&cookie)).await;
    assert_eq!(st, 200, "{head}");
    let done = a
        .api(LoginWaitParams {
            timeout_secs: Some(60),
        })
        .await
        .unwrap();
    assert_eq!(done.account.user_id.as_str(), "dev:dora@example.com");
    assert_eq!(done.account.relay, r.url);
    // the credentials are private and survive a restart
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(a.home.join("credentials.json"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let s = a.api(StatusParams {}).await.unwrap();
    assert_eq!(s.account.unwrap().name, "Dora");
    a.create().await;
    a.wait_online().await;
    // logout closes the room and forgets the account
    a.api(LogoutParams {}).await.unwrap();
    assert!(!a.home.join("credentials.json").exists());
    assert!(!a.online().await);
    assert!(a.api(StatusParams {}).await.unwrap().account.is_none());
    drop(a);
    r.shutdown().await;
}

// ---------------------------------------------------------------------------------------------------
// Files and the shared editor across machines. `yrs` plays the part of the browser's Yjs.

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
    fn end(&self) -> u32 {
        self.text().len() as u32
    }
    fn step1(&self) -> Vec<u8> {
        use yrs::ReadTxn;
        use yrs::Transact;
        use yrs::updates::encoder::Encode;
        yrs::sync::SyncMessage::SyncStep1(self.doc.transact().state_vector()).encode_v1()
    }
}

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

fn doc_event(e: &Event, machine: MachineId, path: &str, kind: DocEventKind) -> Option<Vec<u8>> {
    match e {
        Event::Doc(d) if d.machine == machine && d.file.path == path && d.kind == kind => {
            Some(d.data.clone().into_inner())
        }
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_and_shared_documents_across_machines() {
    let r = relay().await;
    let (a, mut b) = team(&r).await;
    let am = a.d.machine_id();
    std::fs::create_dir_all(a.proj.join("src")).unwrap();
    std::fs::write(a.proj.join("notes.txt"), "hello\n").unwrap();
    std::fs::write(a.proj.join("src/lib.rs"), "pub fn x() {}\n").unwrap();
    std::fs::write(a.proj.join(".env"), "TOKEN=secret\n").unwrap();
    std::fs::create_dir_all(a.proj.join(".ssh")).unwrap();
    std::fs::write(a.proj.join(".ssh/id_ed25519"), "KEY").unwrap();
    for i in 0..17 {
        std::fs::write(a.proj.join(format!("src/f{i}.txt")), format!("{i}\n")).unwrap();
    }
    let ob = b.owner();
    let oa = a.owner();
    let mut bc = b.conn().await;
    bc.call(
        SubscribeParams {
            workspace: None,
            topics: vec![Topic::Files],
        },
        ob.clone(),
    )
    .await
    .unwrap();

    // Bob (viewer, the default) lists and reads Alice's files; the secret rule hides .env and .ssh
    let list = bc
        .call(
            FilesListParams {
                workspace: None,
                machine: Some(am),
                dir: fref(""),
                recursive: false,
            },
            ob.clone(),
        )
        .await
        .unwrap();
    let names: Vec<&str> = list.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(names, vec!["src", "notes.txt"], "{names:?}");
    let read = bc
        .call(
            FilesReadParams {
                workspace: None,
                machine: Some(am),
                file: fref("notes.txt"),
            },
            ob.clone(),
        )
        .await
        .unwrap();
    assert_eq!(read.data.as_ref(), b"hello\n");
    assert!(!read.binary);
    for p in [".env", ".ssh/id_ed25519", ".ENV"] {
        let e = bc
            .call(
                FilesReadParams {
                    workspace: None,
                    machine: Some(am),
                    file: fref(p),
                },
                ob.clone(),
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden, "{p}: {e:?}");
    }
    let e = bc
        .call(
            DocOpenParams {
                workspace: None,
                machine: Some(am),
                file: fref(".env"),
            },
            ob.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden);
    // the CLI on Bob's machine, by machine name
    let out = tokio::process::Command::new(SMURG)
        .args(["files", "read", "notes.txt", "--machine", "a-box"])
        .env("SMURG_HOME", &b.home)
        .env_remove("SMURG_SESSION")
        .env_remove("SMURG_SESSION_TOKEN")
        .env_remove("SMURG_SOCKET")
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.stdout, b"hello\n");
    let out = tokio::process::Command::new(SMURG)
        .args(["files", "list", "--machine", "a-box", "src"])
        .env("SMURG_HOME", &b.home)
        .env_remove("SMURG_SESSION")
        .env_remove("SMURG_SESSION_TOKEN")
        .env_remove("SMURG_SOCKET")
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("src/lib.rs"));

    // a viewer's write and document update are refused
    let write = |data: &[u8]| FilesWriteParams {
        workspace: None,
        machine: Some(am),
        file: fref("from-bob.txt"),
        data: Base64Bytes::new(data.to_vec()),
        if_modified: None,
    };
    let e = bc.call(write(b"no"), ob.clone()).await.unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden);
    assert!(!a.proj.join("from-bob.txt").exists());
    let open_a = |p: &str| DocOpenParams {
        workspace: None,
        machine: Some(am),
        file: fref(p),
    };
    let s = bc.call(open_a("notes.txt"), ob.clone()).await.unwrap();
    assert!(!s.writable);
    let yb = YDoc::from_state(s.state.as_ref());
    assert_eq!(yb.text(), "hello\n");
    let up_b = |u: Vec<u8>| DocUpdateParams {
        workspace: None,
        machine: Some(am),
        file: fref("notes.txt"),
        update: Base64Bytes::new(u),
    };
    let e = bc.call(up_b(yb.insert(0, "bob ")), ob.clone()).await.unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden);
    // a viewer may still sync (step 1) and point
    let sync = bc
        .call(
            DocSyncParams {
                workspace: None,
                machine: Some(am),
                file: fref("notes.txt"),
                message: Base64Bytes::new(YDoc::from_state(s.state.as_ref()).step1()),
            },
            ob.clone(),
        )
        .await
        .unwrap();
    assert!(sync.message.is_some());

    // Alice makes Bob an editor: the write and the edits go through
    a.grant("Bob", Some(Role::Editor), None).await;
    bc.call(write(b"from bob\n"), ob.clone()).await.unwrap();
    assert_eq!(std::fs::read(a.proj.join("from-bob.txt")).unwrap(), b"from bob\n");
    // a write on Alice's machine shows as a `files` event on Bob's
    bc.event(10, |ev| match ev {
        Event::Files(f) if f.machine == am && f.paths.iter().any(|p| p == "from-bob.txt") => Some(()),
        _ => None,
    })
    .await;
    // Bob opens again (fresh Y.Doc), Alice's app opens it too; both edit
    let s = bc.call(open_a("notes.txt"), ob.clone()).await.unwrap();
    assert!(s.writable);
    let yb = YDoc::from_state(s.state.as_ref());
    let mut ac = a.conn().await;
    let sa = ac
        .call(
            DocOpenParams {
                workspace: None,
                machine: None,
                file: fref("notes.txt"),
            },
            oa.clone(),
        )
        .await
        .unwrap();
    let ya = YDoc::from_state(sa.state.as_ref());
    bc.call(up_b(yb.insert(0, "bob: ")), ob.clone()).await.unwrap();
    let got = ac
        .event(15, |ev| doc_event(ev, am, "notes.txt", DocEventKind::Update))
        .await;
    ya.apply(&got);
    assert_eq!(ya.text(), "bob: hello\n");
    let u = ya.insert(ya.end(), "alice\n");
    ac.call(
        DocUpdateParams {
            workspace: None,
            machine: None,
            file: fref("notes.txt"),
            update: Base64Bytes::new(u),
        },
        oa.clone(),
    )
    .await
    .unwrap();
    let got = bc
        .event(15, |ev| doc_event(ev, am, "notes.txt", DocEventKind::Update))
        .await;
    yb.apply(&got);
    assert_eq!(yb.text(), "bob: hello\nalice\n");
    // saved on Alice's disk; `saved` reaches Bob too
    bc.event(15, |ev| doc_event(ev, am, "notes.txt", DocEventKind::Saved))
        .await;
    assert_eq!(
        std::fs::read_to_string(a.proj.join("notes.txt")).unwrap(),
        "bob: hello\nalice\n"
    );
    // Bob's cursor reaches Alice's app
    let aw = awareness(777, 1, r#"{"user":{"name":"Bob"}}"#);
    bc.call(
        DocAwarenessParams {
            workspace: None,
            machine: Some(am),
            file: fref("notes.txt"),
            update: Base64Bytes::new(aw.clone()),
        },
        ob.clone(),
    )
    .await
    .unwrap();
    let got = ac
        .event(15, |ev| doc_event(ev, am, "notes.txt", DocEventKind::Awareness))
        .await;
    assert_eq!(got, aw);

    // at most 16 documents from one machine at once (notes.txt is one)
    for i in 0..15 {
        bc.call(open_a(&format!("src/f{i}.txt")), ob.clone())
            .await
            .unwrap();
    }
    let e = bc.call(open_a("src/f16.txt"), ob.clone()).await.unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::TooLarge, "{e:?}");
    bc.call(
        DocCloseParams {
            workspace: None,
            machine: Some(am),
            file: fref("src/f0.txt"),
        },
        ob.clone(),
    )
    .await
    .unwrap();
    bc.call(open_a("src/f16.txt"), ob.clone()).await.unwrap();

    // Alice lowers Bob to viewer in the middle of the edit: his next update is refused
    a.grant("Bob", Some(Role::Viewer), None).await;
    let e = bc
        .call(up_b(yb.insert(0, "late ")), ob.clone())
        .await
        .unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        !std::fs::read_to_string(a.proj.join("notes.txt"))
            .unwrap()
            .contains("late")
    );
    let e = bc.call(write(b"again"), ob.clone()).await.unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden);

    // Bob's machine goes away: his cursor is removed on Alice's side
    let bm = b.d.machine_id();
    drop(bc);
    b.stop_daemon().await;
    let removal = ac
        .event(40, |ev| doc_event(ev, am, "notes.txt", DocEventKind::Awareness))
        .await;
    assert!(String::from_utf8_lossy(&removal).contains("null"), "{removal:?}");
    wait_for("Bob's channel gone", 30, || !a.d.has_channel(&a.ws(), &bm)).await;

    // Bob comes back; then Alice's machine goes offline: unavailable
    b.restart().await;
    connected(&a, &b).await;
    let bc = &mut b.conn().await;
    let ob = b.owner();
    let again = bc.call(open_a("notes.txt"), ob.clone()).await;
    assert!(again.is_ok(), "Bob opens again after the restart: {again:?}");
    drop(ac);
    drop(a);
    wait_for("Alice gone", 30, || !b.channel_to_id(&am)).await;
    let e = bc
        .call(
            FilesListParams {
                workspace: None,
                machine: Some(am),
                dir: fref(""),
                recursive: false,
            },
            ob.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::Unavailable, "{e:?}");
    let e = bc.call(up_b(yb.insert(0, "x")), ob.clone()).await.unwrap_err();
    assert_eq!(e.code, smurg_proto::ErrorCode::Unavailable, "{e:?}");
    drop(b);
    r.shutdown().await;
}
