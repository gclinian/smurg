//! Removing what is of no use any more (DESIGN.md sections 4 and 7): a session (ended by hand, a
//! registered one taken off the list, an ended one removed from it), on this machine or on another
//! machine of the workspace; and a workspace, taken off this machine.
//!
//! Taking a workspace off a machine never touches its folder, the files in it, its git worktrees or
//! the agents' own files: only smurg's state of the workspace on this machine goes. A member's machine
//! asks the owner's machine to take it out of the roster first (best effort); the owner's machine ends
//! the workspace for everyone with a last roster that lists no machine.

use crate::error::{ApiError, ApiResult};
use crate::mail::Caller;
use crate::sessions::Session;
use crate::{Daemon, Save, lock};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, SessionId, WorkspaceId};
use smurg_proto::local::{
    CloseOutcome, RosterOutcome, SessionCloseParams, SessionCloseResult, WorkspaceRemoveParams,
    WorkspaceRemoveResult,
};
use smurg_proto::peer::{FEATURE_CLOSE_SESSION, FEATURE_LEAVE, PeerEvent, PeerMsg, PeerReq, PeerRes};
use smurg_proto::roster::MemberRole;
use std::sync::Arc;
use std::time::Duration;

/// How long a machine that leaves waits for the owner's machine to take it out of the roster.
const LEAVE_WAIT: Duration = Duration::from_secs(15);
/// How long the owner's machine waits for each other machine to take the last roster.
const ENDED_WAIT: Duration = Duration::from_secs(10);
/// How long the owner's machine waits for the relay to forget the workspace's code.
const CODE_WAIT: Duration = Duration::from_secs(5);
/// How long the owner's machine waits for its answer to a `Leave` to be on its way before the channel
/// to the machine that leaves closes.
const ANSWER_OUT_WAIT: Duration = Duration::from_secs(5);

impl Daemon {
    /// `session.close`: on this machine, or forwarded to the machine named (which checks the caller's
    /// grant there: the role `agent`).
    pub(crate) async fn session_close(
        &self,
        caller: &Caller,
        p: SessionCloseParams,
    ) -> ApiResult<SessionCloseResult> {
        if p.machine.is_none_or(|m| m == self.machine_id()) {
            if let Some(w) = p.workspace {
                // A named workspace must exist here (and not be damaged).
                self.resolve_ws(caller, Some(w))?;
            }
            let outcome = self.close_local(p.workspace, &p.session)?;
            return Ok(SessionCloseResult {
                outcome: Some(outcome),
            });
        }
        let ws = self.session_ws(caller, p.workspace, p.machine, &p.session)?;
        let Some(m) = self.remote_target(&ws, p.machine)? else {
            return Err(ApiError::internal("no machine"));
        };
        let h = self
            .peer_handle(&ws, &m)
            .ok_or_else(|| self.offline_error(&ws, &m))?;
        // An older machine could not read the request: the channel would close.
        if !h.features.iter().any(|f| f == FEATURE_CLOSE_SESSION) {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "that machine runs an older smurg that cannot end or remove its sessions for another \
                 machine: update smurg there (smurg 0.9.5 or later)",
            ));
        }
        let req = PeerReq::CloseSession { session: p.session };
        match h.call(req, crate::api::FORWARD_TIMEOUT).await? {
            PeerRes::Closed(outcome) => Ok(SessionCloseResult {
                outcome: Some(outcome),
            }),
            _ => Err(ApiError::internal(
                "the other machine answered with something unexpected",
            )),
        }
    }

    /// Closes a session of this machine (in `ws`, or in whichever workspace holds it): a session smurg
    /// started that runs is ended (its record stays, ended, so its last screen stays readable); a
    /// registered one that runs is taken off the list and leaves the workspace (its agent keeps
    /// running); an ended one is removed from the list.
    pub(crate) fn close_local(&self, ws: Option<WorkspaceId>, id: &SessionId) -> ApiResult<CloseOutcome> {
        let holder = {
            let st = self.state();
            st.workspaces
                .iter()
                .filter(|(k, _)| ws.is_none_or(|w| w == **k))
                .find_map(|(k, w)| w.sessions.iter().any(|r| r.info.id == *id).then_some(*k))
        };
        let Some(holder) = holder else {
            return Err(ApiError::not_found("no such session on this machine"));
        };
        match self.session(id).filter(|s| !s.pty.has_exited()) {
            None => {
                self.remove_from_list(&holder, &[*id]);
                Ok(CloseOutcome::Removed)
            }
            Some(s) if s.pty.is_detached() => {
                self.take_off_list(&s);
                Ok(CloseOutcome::Left)
            }
            Some(s) => {
                s.pty.close();
                Ok(CloseOutcome::Ended)
            }
        }
    }

    /// Removes session records from the list of a workspace (and from memory, once ended).
    fn remove_from_list(&self, ws: &WorkspaceId, ids: &[SessionId]) {
        let mut st = self.state();
        let Some(w) = st.workspaces.get_mut(ws) else {
            return;
        };
        let before = w.sessions.len();
        w.sessions.retain(|r| !ids.contains(&r.info.id));
        if w.sessions.len() != before {
            self.save(w, Save::Sessions);
            self.publish_sessions(w);
        }
        self.forget_sessions(ids);
    }

    /// A registered session that runs leaves the workspace, as `session.leave` does for itself: the
    /// plugin does not register its agent again by itself, its record goes from the list, and it ends
    /// here (its process is not touched).
    fn take_off_list(&self, s: &Arc<Session>) {
        {
            let mut st = self.state();
            if let Some(w) = st.workspaces.get_mut(&s.workspace)
                && let Some(r) = w.sessions.iter_mut().find(|r| r.info.id == s.id)
            {
                r.left = true;
                if let Some(pid) = r.claude_pid {
                    self.mark_left(pid);
                }
            }
        }
        s.pty.end_detached();
        self.remove_from_list(&s.workspace, &[s.id]);
    }

    /// `run/left/<pid>`: the plugin neither registers this agent process by itself again nor shows its
    /// notice (also after a restart of the daemon).
    pub(crate) fn mark_left(&self, pid: u32) {
        let marked = crate::util::private_dir(&self.paths.left())
            .and_then(|()| crate::util::write_atomic(&self.paths.left_marker(pid), b""));
        if let Err(e) = marked {
            eprintln!("smurg daemon: cannot mark that {pid} left: {e}");
        }
    }

    // --- workspaces --------------------------------------------------------------------------------

    /// `workspace.remove`.
    pub(crate) async fn workspace_remove(
        self: &Arc<Self>,
        p: WorkspaceRemoveParams,
    ) -> ApiResult<WorkspaceRemoveResult> {
        let id = p.workspace;
        let me = self.machine_id();
        let damaged = self.state().damaged.get(&id).cloned();
        if let Some(d) = damaged {
            self.state().damaged.remove(&id);
            self.delete_state_dir(&id).await?;
            self.own_changed();
            return Ok(WorkspaceRemoveResult {
                workspace: id,
                name: String::new(),
                folder: d.folder,
                machine: me,
                roster: RosterOutcome::Damaged,
                told: 0,
                not_told: 0,
                ended_sessions: Vec::new(),
                left_sessions: Vec::new(),
            });
        }
        let (name, folder, owner, gone) = {
            let st = self.state();
            let w = st
                .workspaces
                .get(&id)
                .ok_or_else(|| ApiError::new(ErrorCode::NoWorkspace, format!("no workspace {id}")))?;
            (
                w.meta.name.clone(),
                w.meta.folder.to_string_lossy().into_owned(),
                w.key.is_some(),
                w.gone(&me),
            )
        };
        let live: Vec<Arc<Session>> = self
            .all_sessions()
            .into_iter()
            .filter(|s| s.workspace == id && !s.pty.has_exited())
            .collect();
        let mut running: Vec<String> = live
            .iter()
            .filter(|s| !s.pty.is_detached())
            .map(|s| s.name())
            .collect();
        running.sort();
        if !running.is_empty() && !p.force {
            // Session names are smurg's own checked names (letters, digits, `._-`): safe in a sentence.
            return Err(ApiError::conflict(format!(
                "sessions smurg started still run in this workspace: {}. Removing it ends them: \
                 run it again with --yes (the page asks first)",
                running.join(", ")
            )));
        }
        let (roster, told, not_told) = match gone {
            Some(_) => (RosterOutcome::WasOut, 0, 0),
            None if owner => {
                // The relay keeps the workspace's code until it is told: without this a person who types
                // it would wait for a computer that is no more. Best effort: the relay may be away.
                let _ = tokio::time::timeout(CODE_WAIT, self.code_off(id)).await;
                let ended = self.end_workspace(&id).await?;
                self.tell_ended(&id).await;
                ended
            }
            None => (self.leave_workspace(&id).await, 0, 0),
        };
        let mut ended_sessions = Vec::new();
        let mut left_sessions = Vec::new();
        for s in &live {
            if s.pty.is_detached() {
                left_sessions.push(s.name());
                s.pty.end_detached();
            } else {
                ended_sessions.push(s.name());
                s.pty.close();
            }
        }
        ended_sessions.sort();
        left_sessions.sort();
        self.forget_workspace(&id).await?;
        Ok(WorkspaceRemoveResult {
            workspace: id,
            name,
            folder,
            machine: me,
            roster,
            told,
            not_told,
            ended_sessions,
            left_sessions,
        })
    }

    /// The owner's machine ends the workspace: it signs a last roster that lists no machine (every
    /// key remembered as removed), hands it to every other machine that is online now and waits a
    /// little for each to take it. A machine takes it as it takes any removal: it stops its room and
    /// shows the workspace as ended. Returns how many were told and how many were not.
    async fn end_workspace(&self, id: &WorkspaceId) -> ApiResult<(RosterOutcome, u32, u32)> {
        let me = self.machine_id();
        let (signed, others) = {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(id)
                .ok_or_else(|| ApiError::new(ErrorCode::NoWorkspace, format!("no workspace {id}")))?;
            let mut r = w.roster.clone();
            let now = crate::util::now_ms();
            let machines = r.machines.clone();
            for m in &machines {
                r.remember_removed(m, now);
            }
            r.machines.clear();
            // No `roster_changed` here: that would close every channel before the roster is out.
            self.sign_new(w, r)?;
            let others = machines.iter().filter(|m| m.machine_id != me).count();
            (w.signed.clone(), others)
        };
        let handles = self.peer_handles(id);
        let tell = handles.into_iter().map(|h| {
            let ev = PeerMsg::Ev(PeerEvent::Roster(signed.clone()));
            async move {
                if h.out.send(ev).await.is_err() {
                    return false;
                }
                // The channel keeps the order: a request after the roster is read after it. Its answer
                // says the roster was taken; so does the channel closing, which is what a machine does
                // when it takes a roster that no longer lists it.
                match h.call(PeerReq::ListSessions, ENDED_WAIT).await {
                    Ok(_) => true,
                    Err(e) => e.code == ErrorCode::Unavailable,
                }
            }
        });
        let told = futures_util::future::join_all(tell)
            .await
            .into_iter()
            .filter(|t| *t)
            .count();
        let told = u32::try_from(told).unwrap_or(u32::MAX);
        let others = u32::try_from(others).unwrap_or(u32::MAX);
        Ok((RosterOutcome::Ended, told, others.saturating_sub(told)))
    }

    /// A member's machine leaves: it asks a machine of the owner's account to take it out of the
    /// roster (only the one that holds the workspace key does). Best effort.
    async fn leave_workspace(&self, id: &WorkspaceId) -> RosterOutcome {
        let owners: Vec<MachineId> = {
            let st = self.state();
            let Some(w) = st.workspaces.get(id) else {
                return RosterOutcome::OwnerNotTold;
            };
            let Some(owner) = w.roster.owner() else {
                return RosterOutcome::OwnerNotTold;
            };
            w.roster
                .machines_of(&owner.user_id)
                .map(|m| m.machine_id)
                .collect()
        };
        for h in self.peer_handles(id) {
            if !owners.contains(&h.machine) || !h.features.iter().any(|f| f == FEATURE_LEAVE) {
                continue;
            }
            match h.call(PeerReq::Leave, LEAVE_WAIT).await {
                Ok(PeerRes::Ok) => return RosterOutcome::Left,
                Ok(_) => {}
                Err(e) => eprintln!(
                    "smurg daemon: {} did not take this machine out of {id}: {e}",
                    h.machine
                ),
            }
        }
        RosterOutcome::OwnerNotTold
    }

    /// Forgets a workspace on this machine: its room and channels, its file watcher and documents, its
    /// sessions in memory, then its folder of state (`workspaces/<id>/`: the roster, grants, invites,
    /// inbox, mail and tasks).
    async fn forget_workspace(&self, id: &WorkspaceId) -> ApiResult<()> {
        self.stop_room(id);
        self.files_forget(id).await;
        self.state().workspaces.remove(id);
        lock(&self.sessions).retain(|_, s| &s.workspace != id);
        lock(&self.net.views).retain(|(w, _, _), _| w != id);
        self.delete_state_dir(id).await?;
        // The account's other computers list this computer's workspaces.
        self.own_changed();
        Ok(())
    }

    /// Removes `workspaces/<id>/` once every write queued for it is done (a later write would make
    /// the folder again).
    async fn delete_state_dir(&self, id: &WorkspaceId) -> ApiResult<()> {
        self.persist.flush().await;
        let dir = self.paths.workspace(id);
        tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(&dir) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(ApiError::internal(format!(
                "cannot remove {}: {e}",
                dir.display()
            ))),
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
    }

    /// Whether this machine would take machine `m` out of the roster of `ws` (it holds the key and the
    /// roster lists `m`).
    pub(crate) fn can_take_leave(&self, ws: &WorkspaceId, m: &MachineId) -> Result<(), ApiError> {
        let st = self.state();
        let w = st
            .workspaces
            .get(ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        if w.key.is_none() {
            return Err(ApiError::forbidden(
                "this machine does not hold the workspace key: ask the machine that does",
            ));
        }
        if w.roster.machine(m).is_none() {
            return Err(ApiError::not_found(
                "your machine is not in this workspace's roster",
            ));
        }
        Ok(())
    }

    /// The owner's machine takes machine `m`, which leaves, out of the roster. Unlike `machine.remove`
    /// its key is not remembered as removed: it may join again with an invite. A member whose last
    /// machine leaves leaves too (and their grants here go): joining again later is a new member's join.
    pub(crate) fn machine_leaves(&self, ws: &WorkspaceId, m: &MachineId) {
        let done = {
            let mut st = self.state();
            let Some(w) = st.workspaces.get_mut(ws) else {
                return;
            };
            if w.key.is_none() {
                return;
            }
            let Some(machine) = w.roster.machine(m).cloned() else {
                return;
            };
            let mut r = w.roster.clone();
            r.machines.retain(|x| x.machine_id != *m);
            let user = machine.user_id.clone();
            let last = r.machines_of(&user).next().is_none()
                && r.member(&user).is_some_and(|x| x.role != MemberRole::Owner);
            if last {
                r.members.retain(|x| x.user_id != user);
            }
            match self.sign_new(w, r) {
                Ok(()) => {
                    if last && w.grants.remove(&user).is_some() {
                        self.save(w, Save::Grants);
                    }
                    true
                }
                Err(e) => {
                    eprintln!("smurg daemon: cannot sign the roster without {m}: {e}");
                    false
                }
            }
        };
        if done {
            self.after_removal(ws, &[*m]);
        }
    }

    /// Waits (bounded) until the answer queued for a peer has left the queue, so that the channel the
    /// answer goes on is not closed before it (a roster change closes it).
    pub(crate) async fn answer_out(&self, h: &crate::peers::PeerHandle) {
        let deadline = tokio::time::Instant::now() + ANSWER_OUT_WAIT;
        while h.out.capacity() < h.out.max_capacity() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
