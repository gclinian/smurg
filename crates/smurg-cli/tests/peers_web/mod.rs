//! A browser among the machines: the core of the web app (`smurg-web`) with sockets and HTTP of this
//! test, logged in with the relay's form and its cookie as a page of the web app is.

use super::*;
use smurg_proto::ErrorCode;
use smurg_proto::relay::{MeResponse, paths};
use smurg_web::{In, Out};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const PAGE: &str = "http://127.0.0.1:5180";

async fn web_relay() -> RelayHandle {
    smurg_relay_dev::spawn(DevRelayConfig {
        web_origins: vec![PAGE.to_string()],
        ..DevRelayConfig::default()
    })
    .await
    .unwrap()
}

/// One HTTP request, as plain as it gets: the status, the head and the body.
async fn http(
    r: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    let host = r.strip_prefix("http://").unwrap();
    let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\ncontent-length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        req += &format!("{k}: {v}\r\n");
    }
    s.write_all(format!("{req}\r\n{body}").as_bytes()).await.unwrap();
    let mut all = String::new();
    s.read_to_string(&mut all).await.unwrap();
    let (head, body) = all.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_string(), body.to_string())
}

struct Browser {
    input: UnboundedSender<In>,
    lines: UnboundedReceiver<String>,
    events: VecDeque<Event>,
    next: u64,
    saved: Arc<Mutex<String>>,
    replaced: Arc<Mutex<bool>>,
    id: MachineId,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Logs a person in as a browser does; the cookie.
async fn web_login(r: &RelayHandle, person: &str) -> String {
    let form = format!(
        "name={person}&email={}%40example.com&return_to=http%3A%2F%2F127.0.0.1%3A5180%2F",
        person.to_lowercase()
    );
    let h = [
        ("content-type", "application/x-www-form-urlencoded"),
        ("origin", r.url.as_str()),
    ];
    let (status, head, _) = http(&r.url, "POST", "/auth/dev", &h, &form).await;
    assert_eq!(status, 303, "{head}");
    let cookie = head
        .lines()
        .find_map(|l| l.to_lowercase().starts_with("set-cookie:").then(|| &l[11..]))
        .unwrap();
    cookie.trim().split(';').next().unwrap().to_string()
}

async fn browser(r: &RelayHandle, person: &str) -> Browser {
    let cookie = web_login(r, person).await;
    open_tab(r, &cookie, None).await
}

async fn open_tab(r: &RelayHandle, cookie: &str, saved: Option<String>) -> Browser {
    let (status, _, me) = http(
        &r.url,
        "GET",
        paths::ME,
        &[("origin", PAGE), ("cookie", cookie)],
        "",
    )
    .await;
    assert_eq!(status, 200, "{me}");
    let me: MeResponse = serde_json::from_str(&me).unwrap();
    let account = Account {
        relay: r.url.clone(),
        user_id: me.user_id,
        name: me.name,
        email: me.email,
    };
    let config = smurg_web::Config {
        relay: r.url.clone(),
        account,
    };
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    };
    let mut node = smurg_web::Node::new(config, saved.as_deref(), now()).unwrap();
    let id = node.machine_id();
    let (input, mut inputs) = unbounded_channel::<In>();
    let (line_tx, lines) = unbounded_channel();
    let kept = Arc::new(Mutex::new(String::new()));
    let replaced = Arc::new(Mutex::new(false));
    let (tx, relay, ws, cookie) = (input.clone(), r.url.clone(), r.ws_url(), cookie.to_string());
    let (kept2, replaced2) = (kept.clone(), replaced.clone());
    let task = tokio::spawn(async move {
        let mut socks: BTreeMap<u32, UnboundedSender<Message>> = BTreeMap::new();
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        loop {
            let i = tokio::select! {
                i = inputs.recv() => match i { Some(i) => i, None => return },
                _ = tick.tick() => In::Tick,
            };
            for o in node.input(now(), i) {
                match o {
                    Out::Open { sock, path } => {
                        let (out, outs) = unbounded_channel();
                        socks.insert(sock, out);
                        tokio::spawn(socket(
                            format!("{ws}{path}"),
                            cookie.clone(),
                            sock,
                            tx.clone(),
                            outs,
                        ));
                    }
                    Out::Close { sock } => drop(socks.remove(&sock)),
                    Out::Text { sock, text } => {
                        socks.get(&sock).map(|s| s.send(Message::text(text)));
                    }
                    Out::Binary { sock, data } => {
                        socks.get(&sock).map(|s| s.send(Message::binary(data)));
                    }
                    Out::Http {
                        id,
                        method,
                        path,
                        body,
                    } => {
                        let (tx, relay, cookie) = (tx.clone(), relay.clone(), cookie.clone());
                        tokio::spawn(async move {
                            let h = [
                                ("origin", PAGE),
                                ("cookie", cookie.as_str()),
                                ("content-type", "application/json"),
                            ];
                            let (status, _, body) =
                                http(&relay, method, &path, &h, &body.unwrap_or_default()).await;
                            let _ = tx.send(In::Http { id, status, body });
                        });
                    }
                    Out::Line(l) => drop(line_tx.send(l)),
                    Out::Save(s) => *kept2.lock().unwrap() = s,
                    Out::LoggedOut => panic!("logged out"),
                    Out::Replaced => *replaced2.lock().unwrap() = true,
                }
            }
        }
    });
    Browser {
        input,
        lines,
        events: VecDeque::new(),
        next: 1,
        saved: kept,
        replaced,
        id,
        task,
    }
}

async fn socket(
    url: String,
    cookie: String,
    sock: u32,
    tx: UnboundedSender<In>,
    mut outs: UnboundedReceiver<Message>,
) {
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert("cookie", cookie.parse().unwrap());
    req.headers_mut().insert("origin", PAGE.parse().unwrap());
    if let Ok((ws, _)) = tokio_tungstenite::connect_async(req).await {
        let (mut w, mut r) = ws.split();
        loop {
            tokio::select! {
                o = outs.recv() => match o {
                    Some(m) => if w.send(m).await.is_err() { break },
                    // Closed by the node: nothing of it comes in any more.
                    None => {
                        let _ = w.close().await;
                        return;
                    }
                },
                m = r.next() => match m {
                    Some(Ok(Message::Text(t))) => drop(tx.send(In::Text { sock, text: t.to_string() })),
                    Some(Ok(Message::Binary(b))) => drop(tx.send(In::Binary { sock, data: b.to_vec() })),
                    Some(Ok(_)) => {}
                    _ => break,
                },
            }
        }
    }
    let _ = tx.send(In::Closed { sock });
}

impl Browser {
    async fn msg(&mut self, secs: u64) -> Option<ServerMessage> {
        let l = tokio::time::timeout(Duration::from_secs(secs), self.lines.recv())
            .await
            .ok()??;
        Some(ServerMessage::from_line(&l).unwrap_or_else(|e| panic!("{e}: {l}")))
    }

    async fn call<P: LocalOp>(&mut self, p: P) -> Result<P::Result, ErrorBody> {
        self.call_via(None, p).await
    }

    async fn call_via<P: LocalOp>(&mut self, via: Option<MachineId>, p: P) -> Result<P::Result, ErrorBody> {
        let id = RequestId::Num(self.next);
        self.next += 1;
        let mut req = Request::new(id.clone(), p, Auth::Owner { owner: String::new() });
        req.via = via;
        self.input.send(In::Line(req.to_line().unwrap())).unwrap();
        loop {
            match self.msg(60).await.expect("an answer") {
                ServerMessage::Response(r) if r.id == id => return r.into_result(),
                ServerMessage::Event(e) => self.events.push_back(e),
                ServerMessage::Response(_) => {}
            }
        }
    }

    async fn event<T>(&mut self, what: &str, mut f: impl FnMut(&Event) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            while let Some(e) = self.events.pop_front() {
                if let Some(t) = f(&e) {
                    return t;
                }
            }
            assert!(Instant::now() < deadline, "no event in time: {what}");
            if let Some(ServerMessage::Event(e)) = self.msg(1).await {
                self.events.push_back(e);
            }
        }
    }

    async fn all_topics(&mut self) {
        let topics = vec![Topic::Sessions, Topic::Roster, Topic::Files, Topic::Computers];
        self.call(SubscribeParams {
            workspace: None,
            topics,
        })
        .await
        .unwrap();
    }

    /// Waits until the channel with a computer is up.
    async fn reaches(&mut self, n: &Node) {
        let m = n.d.machine_id();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let r = self.call(MembersParams::default()).await.unwrap();
            let x = r
                .members
                .iter()
                .flat_map(|x| &x.machines)
                .find(|x| x.machine_id == m);
            if x.is_some_and(|x| x.grants_for_you.is_some()) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the browser does not reach {}: {x:?}",
                n.name
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Watches a terminal until it shows `text`.
    async fn shows(&mut self, seen: &mut Vec<u8>, session: smurg_proto::ids::SessionId, text: &str) {
        if String::from_utf8_lossy(seen).contains(text) {
            return;
        }
        self.event(text, |e| match e {
            Event::Output(o) if o.session == session => {
                seen.extend_from_slice(&o.data.0);
                String::from_utf8_lossy(seen).contains(text).then_some(())
            }
            _ => None,
        })
        .await;
    }
}

fn join_start(what: &str) -> JoinStartParams {
    JoinStartParams {
        link: what.to_string(),
        folder: String::new(),
        machine_name: None,
    }
}

/// The path the web app is for: log in, type the workspace's code, its owner allows it, and the
/// terminals of their computer are there to watch and type into.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_browser_with_a_code_is_let_in_and_drives_a_terminal() {
    let r = web_relay().await;
    let a = node("a-box").await;
    a.login(&r, "Alice").await;
    let ws = a.create().await;
    a.wait_online().await;
    let code = a.api(CodeGetParams::default()).await.unwrap().code.unwrap();

    let cookie = web_login(&r, "Bob").await;
    let mut b = open_tab(&r, &cookie, None).await;
    b.all_topics().await;
    let e = b.call(join_start("ABCD-EFGH")).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound, "{e:?}");
    assert!(!b.call(join_start(&code.to_lowercase())).await.unwrap().joined);
    let joins = b.call(StatusParams {}).await.unwrap().joins;
    assert!(joins.len() == 1 && joins[0].waiting, "{joins:?}");
    assert_eq!(joins[0].name, "team");

    let item = a
        .wait_inbox(
            |i| matches!(&i.item, InboxItemKind::MachineJoin { name, new_member: true, .. } if name == "Bob"),
        )
        .await;
    a.api(InboxAnswerParams {
        workspace: None,
        item: item.id,
        answer: InboxAnswer::Allow,
    })
    .await
    .unwrap();
    let allowed = Instant::now();
    b.event("the workspace", |e| match e {
        Event::Roster(x) if x.workspace == ws => Some(()),
        _ => None,
    })
    .await;
    assert!(
        allowed.elapsed() < Duration::from_secs(6),
        "in at once: {:?}",
        allowed.elapsed()
    );
    b.reaches(&a).await;
    let members = b.call(MembersParams::default()).await.unwrap().members;
    let mine: Vec<_> = members
        .iter()
        .filter(|m| m.you)
        .flat_map(|m| &m.machines)
        .collect();
    assert!(
        mine.len() == 1 && mine[0].browser && mine[0].machine_id == b.id,
        "{mine:?}"
    );

    // A shell on Alice's computer, from the browser.
    let am = a.d.machine_id();
    let s = b
        .call(SessionStartParams {
            workspace: Some(ws),
            machine: Some(am),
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
        .unwrap()
        .session;
    b.event("the session", |e| match e {
        Event::Sessions(x) if x.sessions.iter().any(|i| i.id == s.id) => Some(()),
        _ => None,
    })
    .await;
    let at = b
        .call(SessionAttachParams {
            workspace: Some(ws),
            machine: Some(am),
            session: s.id,
            have_offset: None,
        })
        .await
        .unwrap();
    let mut seen = match at.data {
        AttachView::Snapshot { screen, .. } => screen.0,
        AttachView::Tail { data, .. } => data.0,
    };
    b.call(SessionInputParams {
        workspace: Some(ws),
        machine: Some(am),
        session: s.id,
        data: Base64Bytes::new(b"echo from-$((40+2))-browser\n".to_vec()),
    })
    .await
    .unwrap();
    b.shows(&mut seen, s.id, "from-42-browser").await;

    // Files of her folder, and a file it changes.
    std::fs::write(a.proj.join("note.txt"), "hello").unwrap();
    let files = b
        .call(FilesListParams {
            workspace: Some(ws),
            machine: Some(am),
            dir: FileRef {
                worktree: None,
                path: String::new(),
            },
            recursive: false,
        })
        .await
        .unwrap();
    assert!(
        files.entries.iter().any(|e| e.path == "note.txt"),
        "{:?}",
        files.entries
    );

    // Mail to a person goes to their computers: a browser keeps none, and the sender hears it.
    let e = a
        .api(MailSendParams {
            workspace: None,
            to: "@Bob".parse().unwrap(),
            kind: MailKind::Status,
            subject: "hi".into(),
            body: "are you there?".into(),
            task: None,
        })
        .await
        .unwrap_err();
    assert!(e.message.contains("no computer"), "{}", e.message);

    // What only a computer can do is refused, not lost.
    let e = b.call(CodeGetParams::default()).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden);

    // The page is loaded again: the same machine, in the workspace at once. The old tab stops.
    let kept = b.saved.lock().unwrap().clone();
    let mut b2 = open_tab(&r, &cookie, Some(kept)).await;
    assert_eq!(b2.id, b.id);
    b2.reaches(&a).await;
    let replaced = b.replaced.clone();
    wait_for("the old tab to stop", 10, || *replaced.lock().unwrap()).await;

    // Another browser of Bob's comes in without a question; he leaves with the first.
    let mut c = browser(&r, "Bob").await;
    assert!(c.call(join_start(&ws.to_string())).await.unwrap().joined);
    c.reaches(&a).await;
    let left = b2
        .call(WorkspaceRemoveParams {
            workspace: ws,
            force: false,
        })
        .await
        .unwrap();
    assert_eq!(left.roster, RosterOutcome::Left);
    assert!(b2.call(StatusParams {}).await.unwrap().workspaces.is_empty());
    wait_for("Bob's first browser to be out", 10, || {
        let m = futures_block(a.api(MembersParams::default())).unwrap().members;
        m.iter()
            .any(|m| m.name == "Bob" && m.machines.len() == 1 && m.machines[0].machine_id == c.id)
    })
    .await;
    drop((a, b, b2, c));
    r.shutdown().await;
}

/// A person who is refused hears it, and an owner's link works in the browser as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_browser_is_refused_or_comes_in_with_a_link() {
    let r = web_relay().await;
    let a = node("a-box").await;
    a.login(&r, "Alice").await;
    let ws = a.create().await;
    a.wait_online().await;

    let mut c = browser(&r, "Carol").await;
    assert!(!c.call(join_start(&ws.to_string())).await.unwrap().joined);
    let item = a
        .wait_inbox(|i| matches!(&i.item, InboxItemKind::MachineJoin { .. }))
        .await;
    // Another browser of hers asks nothing more: one person is one question.
    let mut c2 = browser(&r, "Carol").await;
    assert!(!c2.call(join_start(&ws.to_string())).await.unwrap().joined);
    let asked = a.api(InboxListParams::default()).await.unwrap().items;
    let asked = asked
        .iter()
        .filter(|i| matches!(&i.item, InboxItemKind::MachineJoin { .. }))
        .count();
    assert_eq!(asked, 1);
    a.api(InboxAnswerParams {
        workspace: None,
        item: item.id,
        answer: InboxAnswer::Deny,
    })
    .await
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let j = c.call(StatusParams {}).await.unwrap().joins;
        if j.iter().any(|j| !j.waiting && j.error.is_some()) {
            break;
        }
        assert!(Instant::now() < deadline, "{j:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let mut d = browser(&r, "Dora").await;
    let link = a.invite(1).await.link;
    assert!(d.call(join_start(&link)).await.unwrap().joined);
    d.reaches(&a).await;

    // An owner who does not trust a login alone is asked about another browser of hers as well.
    a.api(SettingsSetParams {
        own_computers: Some(OwnPolicy::Ask),
        ..Default::default()
    })
    .await
    .unwrap();
    let mut d2 = browser(&r, "Dora").await;
    let link = a.invite(1).await.link;
    assert!(!d2.call(join_start(&link)).await.unwrap().joined);
    let item = a
        .wait_inbox(|i| matches!(&i.item, InboxItemKind::MachineJoin { .. }))
        .await;
    a.api(InboxAnswerParams {
        workspace: None,
        item: item.id,
        answer: InboxAnswer::Allow,
    })
    .await
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while d2
        .call(WorkspaceListParams {})
        .await
        .unwrap()
        .workspaces
        .is_empty()
    {
        assert!(Instant::now() < deadline, "Dora's second browser is not in");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    d2.reaches(&a).await;

    // Out of the roster: the browser hears that too.
    a.api(MemberRemoveParams {
        workspace: None,
        member: "Dora".into(),
    })
    .await
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while d.call(WorkspaceListParams {}).await.unwrap().workspaces[0]
        .gone
        .is_none()
    {
        assert!(Instant::now() < deadline, "Dora's browser still shows it");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    drop((a, c, c2, d, d2));
    r.shutdown().await;
}

/// A person's own computers are there after the login, with no code at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_browser_uses_the_accounts_own_computers() {
    let r = web_relay().await;
    let a = node("a-box").await;
    a.login(&r, "Alice").await;
    let ws = a.create().await;
    a.wait_online().await;
    let am = a.d.machine_id();

    let mut b = browser(&r, "Alice").await;
    b.all_topics().await;
    b.event("her computer", |e| match e {
        Event::Computers(c) => c
            .computers
            .iter()
            .any(|x| x.machine_id == am && x.lets_you.is_some_and(|l| l.allowed()) && x.workspaces.len() == 1)
            .then_some(()),
        _ => None,
    })
    .await;
    let st = b.call_via(Some(am), StatusParams {}).await.unwrap();
    assert_eq!((st.machine_id, st.workspaces[0].id), (am, ws));
    let s = b
        .call_via(
            Some(am),
            SessionStartParams {
                workspace: Some(ws),
                machine: None,
                kind: SessionKind::Shell,
                agent: None,
                name: None,
                worktree: None,
                title: None,
                prompt: None,
                cols: Some(80),
                rows: Some(24),
            },
        )
        .await
        .unwrap()
        .session;
    b.call_via(
        Some(am),
        SessionAttachParams {
            workspace: Some(ws),
            machine: None,
            session: s.id,
            have_offset: None,
        },
    )
    .await
    .unwrap();
    b.call_via(
        Some(am),
        SessionInputParams {
            workspace: Some(ws),
            machine: None,
            session: s.id,
            data: Base64Bytes::new(b"echo own-$((40+2))\n".to_vec()),
        },
    )
    .await
    .unwrap();
    b.shows(&mut Vec::new(), s.id, "own-42").await;

    let e = b.call(ComputerForgetParams { machine: am }).await.unwrap_err();
    assert!(e.message.contains("online"), "{}", e.message);

    // The computer goes: what is asked of it is answered, not left waiting.
    drop(a);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match b.call_via(Some(am), StatusParams {}).await {
            Err(e) => {
                assert_eq!(e.code, ErrorCode::Unavailable, "{e:?}");
                break;
            }
            Ok(_) => assert!(Instant::now() < deadline),
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // The list keeps it with the workspace it had, until it is told to forget it.
    let known = b.call(StatusParams {}).await.unwrap().computers;
    assert_eq!((known.len(), known[0].workspaces.len()), (1, 1), "{known:?}");
    let left = b
        .call(ComputerForgetParams { machine: am })
        .await
        .unwrap()
        .computers;
    assert!(left.is_empty(), "{left:?}");
    assert!(b.call(StatusParams {}).await.unwrap().computers.is_empty());
    drop(b);
    r.shutdown().await;
}
