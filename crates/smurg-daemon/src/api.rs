//! The local API dispatcher (section 11): authentication, the owner-only rule, and one arm for every op
//! of [`smurg_proto::local::Op`].

use crate::error::{ApiError, ApiResult};
use crate::mail::Caller;
use crate::pty::AttachData;
use crate::sessions::StartReq;
use crate::state::{WorkspaceMeta, Ws, WsFiles, json_bytes};
use crate::{Daemon, util, worktree};
use serde::Serialize;
use smurg_proto::Base64Bytes;
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, SessionId, WorkspaceId};
use smurg_proto::local::*;
use smurg_proto::roster::{Machine, Member, MemberRole, Roster, SignedRoster, generate_signing_key};
use smurg_proto::types::{AgentInfo, SessionKind, SessionStatus};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;

/// One client connection's state.
pub(crate) struct Conn {
    pub out: mpsc::Sender<String>,
    pub closed: watch::Receiver<bool>,
    pub subs: Vec<JoinHandle<()>>,
    pub attached: HashMap<SessionId, JoinHandle<()>>,
}

impl Conn {
    pub fn new(out: mpsc::Sender<String>, closed: watch::Receiver<bool>) -> Self {
        Conn {
            out,
            closed,
            subs: Vec::new(),
            attached: HashMap::new(),
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        for h in &self.subs {
            h.abort();
        }
        for h in self.attached.values() {
            h.abort();
        }
    }
}

fn ok<T: Serialize>(v: &T) -> ApiResult<serde_json::Value> {
    serde_json::to_value(v).map_err(|e| ApiError::internal(e.to_string()))
}

fn empty() -> ApiResult<serde_json::Value> {
    ok(&Empty {})
}

/// The response line for a result.
pub(crate) fn respond(id: RequestId, r: ApiResult<serde_json::Value>) -> String {
    let resp = match r {
        Ok(v) => Response {
            id,
            ok: true,
            result: Some(v),
            error: None,
        },
        Err(e) => Response::failure(id, e.code, e.message),
    };
    resp.to_line().unwrap_or_else(|_| {
        "{\"id\":\"\",\"ok\":false,\"error\":{\"code\":\"internal\",\"message\":\"encode\"}}\n".to_string()
    })
}

fn not_built(what: &str) -> ApiError {
    ApiError::unavailable(format!("{what} is not available yet in this build"))
}

fn local_machine(d: &Daemon, m: Option<MachineId>) -> ApiResult<()> {
    match m {
        Some(m) if m != d.machine_id() => Err(ApiError::other_machine()),
        _ => Ok(()),
    }
}

fn event_ws(ev: &Event) -> WorkspaceId {
    match ev {
        Event::Sessions(e) => e.workspace,
        Event::Output(e) => e.workspace,
        Event::Roster(e) => e.workspace,
        Event::Presence(e) => e.workspace,
        Event::Inbox(e) => e.workspace,
        Event::Mail(e) => e.workspace,
        Event::Tasks(e) => e.workspace,
        Event::Files(e) => e.workspace,
        Event::Doc(e) => e.workspace,
    }
}

impl Daemon {
    fn authenticate(&self, auth: &Auth, op: &Op) -> ApiResult<Caller> {
        if !op.auth().permits(auth) {
            return Err(ApiError::new(
                ErrorCode::OwnerOnly,
                format!("{} is for the machine's owner only, not for an agent", op.name()),
            ));
        }
        match auth {
            Auth::Owner { owner } => {
                if util::secret_eq(owner, self.owner_token()) {
                    Ok(Caller::Owner)
                } else {
                    Err(ApiError::new(ErrorCode::Unauthorized, "wrong owner token"))
                }
            }
            Auth::Session { session, token } => match self.session(session) {
                Some(s) if s.token_matches(token) && !s.pty.has_exited() => Ok(Caller::Session(s)),
                _ => Err(ApiError::new(
                    ErrorCode::Unauthorized,
                    "unknown session or wrong session token",
                )),
            },
        }
    }

    /// Handles one request. Returns the response line, or `None` when the op answers by itself later
    /// (a waiting `mail.check`) or has already queued its answer (attach, subscribe, stop).
    pub(crate) async fn dispatch(self: &Arc<Self>, conn: &mut Conn, req: Request) -> Option<String> {
        let Request { id, op, auth } = req;
        if let Auth::Session { session, .. } = &auth {
            self.wait_pending(session).await;
        }
        let caller = match self.authenticate(&auth, &op) {
            Ok(c) => c,
            Err(e) => return Some(respond(id, Err(e))),
        };
        match op {
            Op::MailCheck(p) if p.wait => {
                let d = self.clone();
                let out = conn.out.clone();
                let closed = conn.closed.clone();
                tokio::spawn(async move {
                    let r = d.mail_check(&caller, p, closed).await.and_then(|v| ok(&v));
                    let _ = out.send(respond(id, r)).await;
                });
                None
            }
            Op::SessionAttach(p) => match self.attach(conn, &id, p).await {
                Ok(()) => None,
                Err(e) => Some(respond(id, Err(e))),
            },
            Op::Subscribe(p) => {
                if let Some(w) = &p.workspace
                    && !self.state().workspaces.contains_key(w)
                {
                    return Some(respond(
                        id,
                        Err(ApiError::new(ErrorCode::NoWorkspace, "no such workspace")),
                    ));
                }
                let _ = conn.out.send(respond(id, empty())).await;
                self.subscribe(conn, p.workspace, p.topics.into_iter().collect());
                None
            }
            Op::Stop(_) => {
                let _ = conn.out.send(respond(id, empty())).await;
                self.request_stop();
                None
            }
            op => {
                let r = self.run_op(conn, &caller, &id, op).await;
                Some(respond(id, r))
            }
        }
    }

    async fn attach(&self, conn: &mut Conn, id: &RequestId, p: SessionAttachParams) -> ApiResult<()> {
        local_machine(self, p.machine)?;
        let ws = self.resolve_ws(&Caller::Owner, p.workspace)?;
        let s = self
            .session(&p.session)
            .filter(|s| s.workspace == ws)
            .ok_or_else(|| ApiError::not_found("no such session on this machine"))?;
        let (info, data, mut rx) = self.attach_local(&s.id, p.have_offset)?;
        let view = match data {
            AttachData::Snapshot {
                screen,
                next_offset,
                cols,
                rows,
            } => AttachView::Snapshot {
                screen: Base64Bytes::new(screen),
                next_offset,
                cols,
                rows,
            },
            AttachData::Tail { from_offset, data } => AttachView::Tail {
                from_offset,
                data: Base64Bytes::new(data),
            },
        };
        let _ = conn
            .out
            .send(respond(
                id.clone(),
                ok(&SessionAttachResult {
                    session: info,
                    data: view,
                }),
            ))
            .await;
        let out = conn.out.clone();
        let machine = self.machine_id();
        let session = s.id;
        let h = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(chunk) => {
                        let ev = Event::Output(OutputEvent {
                            workspace: ws,
                            machine,
                            session,
                            offset: chunk.offset,
                            data: Base64Bytes::new(chunk.data.clone()),
                        });
                        let Ok(line) = ev.to_line() else { continue };
                        if out.send(line).await.is_err() {
                            break;
                        }
                    }
                    // A slow viewer misses output; it sees the gap in the offsets and attaches again
                    // with `have_offset`.
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        if let Some(old) = conn.attached.insert(session, h) {
            old.abort();
        }
        Ok(())
    }

    fn subscribe(&self, conn: &mut Conn, ws: Option<WorkspaceId>, topics: HashSet<Topic>) {
        let mut rx = self.subscribe_events();
        let out = conn.out.clone();
        let h = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        // Output goes to the connections that attached the session.
                        if ev.topic() == Topic::Output || !topics.contains(&ev.topic()) {
                            continue;
                        }
                        if ws.is_some_and(|w| w != event_ws(&ev)) {
                            continue;
                        }
                        let Ok(line) = ev.to_line() else { continue };
                        if out.send(line).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        conn.subs.push(h);
    }

    async fn run_op(
        self: &Arc<Self>,
        conn: &mut Conn,
        caller: &Caller,
        rid: &RequestId,
        op: Op,
    ) -> ApiResult<serde_json::Value> {
        match op {
            Op::Status(_) => ok(&self.status()),
            Op::Stop(_) | Op::Subscribe(_) | Op::SessionAttach(_) => empty(),
            Op::LoginStart(_) | Op::LoginWait(_) | Op::LoginDev(_) => Err(not_built("logging in at a relay")),
            Op::LoginLogout(_) => {
                match tokio::fs::remove_file(self.paths().credentials()).await {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
                self.state().credentials = None;
                empty()
            }
            Op::WorkspaceCreate(p) => ok(&self.workspace_create(p).await?),
            Op::WorkspaceList(_) => ok(&WorkspaceListResult {
                workspaces: self.workspace_infos(),
            }),
            Op::InviteCreate(_) => Err(not_built("inviting people (it needs the relay)")),
            Op::Join(_) => Err(not_built("joining a workspace (it needs the relay)")),
            Op::Members(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.members(ws)?)
            }
            Op::GrantSet(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.grant_set(ws, p)?)
            }
            Op::InboxList(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.inbox_list(ws)?)
            }
            Op::InboxAnswer(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                self.inbox_answer(ws, p).await?;
                empty()
            }
            Op::SessionStart(p) => {
                local_machine(self, p.machine)?;
                let ws = self.resolve_ws(caller, p.workspace)?;
                let s = self
                    .start_session(StartReq {
                        ws,
                        kind: p.kind,
                        name: p.name,
                        worktree: p.worktree,
                        title: p.title,
                        prompt: p.prompt,
                        cols: p.cols,
                        rows: p.rows,
                        task: None,
                    })
                    .await?;
                ok(&SessionResult { session: s.info() })
            }
            Op::SessionList(p) => {
                local_machine(self, p.machine)?;
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&SessionListResult {
                    machine: self.machine_id(),
                    sessions: self.local_sessions(&ws),
                })
            }
            Op::SessionDetach(p) => {
                local_machine(self, p.machine)?;
                if let Some(h) = conn.attached.remove(&p.session) {
                    h.abort();
                }
                empty()
            }
            Op::SessionInput(p) => {
                local_machine(self, p.machine)?;
                let ws = self.resolve_ws(caller, p.workspace)?;
                let s = self
                    .session(&p.session)
                    .filter(|s| s.workspace == ws)
                    .ok_or_else(|| ApiError::not_found("no such session on this machine"))?;
                self.type_input(&s, p.data.into_inner())?;
                empty()
            }
            Op::SessionResize(p) => {
                let s = self
                    .session(&p.session)
                    .ok_or_else(|| ApiError::not_found("no such session on this machine"))?;
                if s.pty.has_exited() {
                    return Err(ApiError::conflict("the session has exited"));
                }
                s.pty.resize(p.cols, p.rows)?;
                empty()
            }
            Op::SessionClose(p) => {
                let s = self
                    .session(&p.session)
                    .ok_or_else(|| ApiError::not_found("no such session on this machine"))?;
                s.pty.close();
                empty()
            }
            Op::Agents(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.agents(ws)?)
            }
            Op::MailSend(p) => ok(&self.mail_send(caller, rid, p)?),
            Op::MailCheck(p) => ok(&self.mail_check(caller, p, conn.closed.clone()).await?),
            Op::MailReply(p) => ok(&self.mail_reply(caller, rid, p)?),
            Op::MailList(p) => ok(&self.mail_list(caller, p)?),
            Op::TaskStart(p) => ok(&self.task_start(caller, rid, p).await?),
            Op::TaskList(p) => ok(&self.task_list(caller, p)?),
            Op::TaskShow(p) => ok(&self.task_show(caller, p)?),
            Op::TaskDone(p) => ok(&self.task_done(caller, p)?),
            Op::WorktreeList(p) => {
                local_machine(self, p.machine)?;
                let folder = self.ws_folder(caller, p.workspace)?;
                ok(&WorktreeListResult {
                    worktrees: worktree::list(&folder).await?,
                })
            }
            Op::WorktreeCreate(p) => {
                local_machine(self, p.machine)?;
                let folder = self.ws_folder(caller, p.workspace)?;
                ok(&WorktreeResult {
                    worktree: worktree::create(&folder, &p.name).await?,
                })
            }
            Op::WorktreeRemove(p) => {
                local_machine(self, p.machine)?;
                let folder = self.ws_folder(caller, p.workspace)?;
                let in_use = self.all_sessions().iter().any(|s| {
                    !s.pty.has_exited() && {
                        let info = s.info();
                        info.folder == p.name && info.status != SessionStatus::Exited
                    }
                });
                if in_use && !p.force {
                    return Err(ApiError::conflict(format!(
                        "a session runs in the worktree {:?} (use force to remove it anyway)",
                        p.name
                    )));
                }
                worktree::remove(&folder, &p.name, p.force).await?;
                empty()
            }
            Op::FilesList(_)
            | Op::FilesRead(_)
            | Op::FilesWrite(_)
            | Op::FilesCreate(_)
            | Op::FilesRename(_)
            | Op::FilesDelete(_) => Err(not_built("the file tree")),
            Op::DocOpen(_) | Op::DocSync(_) | Op::DocUpdate(_) | Op::DocClose(_) | Op::DocAwareness(_) => {
                Err(not_built("the shared editor"))
            }
            Op::Hook(p) => match caller.session() {
                Some(s) => ok(&self.hook(s, p)),
                None => Err(ApiError::bad("the hook op needs a session auth")),
            },
        }
    }

    fn ws_folder(&self, caller: &Caller, ws: Option<WorkspaceId>) -> ApiResult<std::path::PathBuf> {
        let ws = self.resolve_ws(caller, ws)?;
        self.state()
            .workspaces
            .get(&ws)
            .map(|w| w.meta.folder.clone())
            .ok_or_else(|| ApiError::not_found("no such workspace"))
    }

    fn workspace_infos(&self) -> Vec<WorkspaceInfo> {
        self.state().workspaces.values().map(|w| w.info(false)).collect()
    }

    fn status(&self) -> StatusResult {
        // One lock at a time: a guard held in a struct literal would deadlock `workspace_infos`.
        let account = self.state().credentials.as_ref().map(|c| c.account.clone());
        let workspaces = self.workspace_infos();
        StatusResult {
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol: smurg_proto::PROTOCOL,
            machine_id: self.machine_id(),
            machine_name: self.machine_name().to_string(),
            account,
            workspaces,
            pid: std::process::id(),
        }
    }

    fn agents(&self, ws: WorkspaceId) -> ApiResult<AgentsResult> {
        let st = self.state();
        let w = st
            .workspaces
            .get(&ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let me = w.my_user(&self.machine_id()).unwrap_or_else(crate::local_user);
        let member = w.member_name(&me);
        let agents = w
            .sessions
            .iter()
            .filter(|r| r.info.kind == SessionKind::Claude && r.info.status != SessionStatus::Exited)
            .map(|r| AgentInfo {
                address: self.agent_address(&r.info.name),
                member: member.clone(),
                user_id: me.clone(),
                machine_name: self.machine_name().to_string(),
                online: true,
                session: r.info.clone(),
                held: false,
            })
            .collect();
        Ok(AgentsResult { agents })
    }

    async fn workspace_create(&self, p: WorkspaceCreateParams) -> ApiResult<WorkspaceResult> {
        let folder = std::path::PathBuf::from(&p.folder);
        if !folder.is_absolute() {
            return Err(ApiError::bad("the folder must be an absolute path"));
        }
        let meta = tokio::fs::metadata(&folder)
            .await
            .map_err(|_| ApiError::not_found(format!("the folder {} does not exist", folder.display())))?;
        if !meta.is_dir() {
            return Err(ApiError::bad(format!("{} is not a folder", folder.display())));
        }
        let folder = tokio::fs::canonicalize(&folder).await?;
        let name = p
            .name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| {
                folder
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "workspace".into())
            });
        if name.len() > 128 || name.chars().any(char::is_control) {
            return Err(ApiError::bad(
                "the workspace name is too long or has control characters",
            ));
        }
        if self.state().workspaces.values().any(|w| w.meta.folder == folder) {
            return Err(ApiError::conflict(format!(
                "{} is already a workspace's folder",
                folder.display()
            )));
        }
        let id = WorkspaceId::generate()?;
        let key = generate_signing_key()?;
        let account = self.account();
        let now = util::now_ms();
        let roster = Roster::new_workspace(
            id,
            name.clone(),
            Member {
                user_id: account.user_id.clone(),
                name: account.name.clone(),
                email: account.email.clone(),
                role: MemberRole::Owner,
            },
            Machine {
                machine_id: self.machine_id(),
                user_id: account.user_id.clone(),
                name: self.machine_name().to_string(),
                noise_key: self.keypair().public,
                added_at: now,
            },
            now,
        );
        let signed = SignedRoster::sign(&roster, &key)?;
        let meta = WorkspaceMeta {
            id,
            name,
            folder,
            created_at: now,
            verify_key: hex::encode(key.verifying_key().to_bytes()),
        };
        let files = WsFiles::new(self.paths(), &id);
        let empty_list: Vec<u8> = b"[]\n".to_vec();
        let writes: Vec<(&str, Vec<u8>)> = vec![
            (
                "workspace.key",
                format!("{}\n", hex::encode(key.to_bytes())).into_bytes(),
            ),
            ("roster.bin", signed.to_bytes()?),
            ("grants.json", b"{}\n".to_vec()),
            ("invites.json", empty_list.clone()),
            ("mail.json", empty_list.clone()),
            ("tasks.json", empty_list.clone()),
            ("inbox.json", empty_list.clone()),
            ("sessions.json", empty_list),
            // workspace.json last: a directory without it is skipped at load.
            ("workspace.json", json_bytes(&meta)),
        ];
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::create_dir_all(files.dir()).await?;
            tokio::fs::set_permissions(files.dir(), std::fs::Permissions::from_mode(0o700)).await?;
        }
        for (n, b) in writes {
            self.persist.write_now(files.file(n), b).await?;
        }
        let ws = Ws {
            verify_key: key.verifying_key(),
            key: Some(key),
            meta,
            roster,
            signed,
            grants: BTreeMap::new(),
            mail: Vec::new(),
            tasks: Vec::new(),
            inbox: Vec::new(),
            sessions: Vec::new(),
        };
        let info = ws.info(false);
        self.state().workspaces.insert(id, ws);
        Ok(WorkspaceResult { workspace: info })
    }
}
