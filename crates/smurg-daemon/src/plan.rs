//! What the owner's machine tells a relay with a plan (`smurg_relay_core::plan`): who the members of a
//! workspace are, that it is about to share one, and that it deleted one.
//!
//! A relay asks for the members in its `hello` (`report_members`); without that nothing is sent. Members
//! are named by hashes only ([`member_hash`]). The machine that holds the workspace key reports when it
//! enters the room and after every roster it signs, and before a new member hears that they are in, so
//! that the relay knows them when they come. The relay decides who gets into a room; a report that is
//! lost here is sent again, and shuts nobody out for longer than that.

use crate::error::{ApiError, ApiResult};
use crate::room::{MAX_BACKOFF, RoomShared, jitter};
use crate::state::{Ws, json_bytes};
use crate::{Daemon, lock, net};
use serde::{Deserialize, Serialize};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{UserId, WorkspaceId};
use smurg_proto::local::PlanGetParams;
use smurg_proto::relay::{
    MembersReport, MembersReportResponse, PlaceRequest, PlaceResponse, PlanResponse, member_hash, no_place,
    paths,
};
use smurg_proto::roster::Roster;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a join waits for the relay's word (a place, or that it took the new list).
const RELAY_WAIT: Duration = Duration::from_secs(5);
/// How long after a change the relay is told of it.
const REPORT_AFTER: Duration = Duration::from_secs(2);
/// The most deleted workspaces remembered for a relay that is away.
const MAX_ENDED: usize = 200;

/// A deleted workspace the relay does not know of yet (`ended.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ended {
    relay: String,
    account: UserId,
    workspace: WorkspaceId,
    version: u64,
}

/// Reads `ended.json`. One that cannot be read is no reason to stop: it only holds what the relay was
/// not told yet.
pub(crate) fn load_ended(path: &std::path::Path) -> Vec<Ended> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The other accounts that have a machine in the roster.
fn others(r: &Roster) -> BTreeSet<&UserId> {
    let owner = r.owner().map(|o| &o.user_id);
    r.machines
        .iter()
        .map(|m| &m.user_id)
        .filter(|u| Some(*u) != owner)
        .collect()
}

/// True when `user` coming in would be the first machine of another account's: the relay is asked first.
pub(crate) fn comes_new(w: &Ws, user: &UserId) -> bool {
    w.roster.owner().is_none_or(|o| o.user_id != *user) && !others(&w.roster).contains(user)
}

/// Why nobody new can be let in, for the owner.
fn no_place_text(reason: Option<&str>) -> &'static str {
    match reason {
        Some(no_place::TRIAL_FULL) => {
            "your trial has no place for another shared workspace: subscribe, or stop sharing one (smurg plan)"
        }
        Some(no_place::TRIAL_OVER) => "your trial is over: subscribe to share a workspace again (smurg plan)",
        Some(no_place::PLAN_FULL) => {
            "every shared workspace of your plan is in use: add one to your plan, or stop sharing one (smurg plan)"
        }
        Some(no_place::UNPAID) => {
            "your plan is not paid for: subscribe to share a workspace again (smurg plan)"
        }
        Some(no_place::STOPPED) => "you stopped sharing this workspace: share it again first (smurg plan)",
        _ => "your plan has no place for another shared workspace",
    }
}

/// The relay's last answer about the plan of an account.
pub(crate) struct Known {
    account: UserId,
    relay: String,
    at: Instant,
    plan: PlanResponse,
}

impl Daemon {
    /// `plan.get`.
    pub(crate) async fn plan_get(&self, p: &PlanGetParams) -> ApiResult<PlanResponse> {
        let (c, o) = self.credentials()?;
        if let Some(max) = p.max_age_secs {
            let k = lock(&self.net.plan);
            if let Some(k) = k.as_ref()
                && k.account == c.account.user_id
                && k.relay == c.account.relay
                && k.at.elapsed() <= Duration::from_secs(max.into())
            {
                return Ok(k.plan.clone());
            }
        }
        let ask = net::get_json_as::<PlanResponse>(&o, paths::PLAN, Some(&c.session_token));
        let plan = match tokio::time::timeout(RELAY_WAIT, ask).await {
            Ok(Ok(p)) => p,
            Ok(Err(e)) if e.code == ErrorCode::NotFound => {
                return Err(ApiError::not_found("this relay knows no plan"));
            }
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(ApiError::unavailable("the relay did not answer in time")),
        };
        *lock(&self.net.plan) = Some(Known {
            account: c.account.user_id.clone(),
            relay: c.account.relay.clone(),
            at: Instant::now(),
            plan: plan.clone(),
        });
        Ok(plan)
    }

    /// The room of a workspace whose key this machine holds, when its relay asked for the members.
    fn reporting_room(&self, ws: &WorkspaceId) -> Option<Arc<RoomShared>> {
        self.room(ws).filter(|r| r.inner().reports)
    }

    /// Asks the relay for a place before the first machine of another account comes in. An error says
    /// why there is none. When the relay gives no clear answer the join goes on: the relay itself lets
    /// nobody into a room that has no place.
    pub(crate) async fn ask_place(&self, ws: &WorkspaceId) -> ApiResult<()> {
        if self.reporting_room(ws).is_none() {
            return Ok(());
        }
        let ask = async {
            let (c, o) = self.credentials()?;
            net::post_json::<_, PlaceResponse>(
                &o,
                paths::PLACE,
                Some(&c.session_token),
                &PlaceRequest { workspace_id: *ws },
            )
            .await
        };
        match tokio::time::timeout(RELAY_WAIT, ask).await {
            Ok(Ok(p)) if !p.granted => Err(ApiError::conflict(no_place_text(p.reason.as_deref()))),
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => {
                eprintln!("smurg daemon: the relay gave no word on a place for {ws}: {e}");
                Ok(())
            }
            Err(_) => {
                eprintln!("smurg daemon: the relay gave no word on a place for {ws} in time");
                Ok(())
            }
        }
    }

    /// The roster of a workspace changed: its room tells the relay.
    pub(crate) fn members_changed(&self, ws: &WorkspaceId) {
        if let Some(r) = self.room(ws) {
            r.report.notify_one();
        }
    }

    /// Tells the relay who the members are now and waits a little for it to know. The room's own task
    /// ([`report_loop`]) tries again when this fails.
    pub(crate) async fn members_now(&self, ws: &WorkspaceId) {
        let Some(room) = self.reporting_room(ws) else {
            return;
        };
        match tokio::time::timeout(RELAY_WAIT, self.report_members(&room)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("smurg daemon: the relay did not take the members of {ws}: {e}"),
            Err(_) => eprintln!("smurg daemon: the relay did not take the members of {ws} in time"),
        }
    }

    async fn report_members(&self, room: &RoomShared) -> ApiResult<()> {
        // One at a time, each with the roster as it is then: an older one never overtakes.
        let _one = room.reporting.lock().await;
        let report = {
            let st = self.state();
            let Some(w) = st.workspaces.get(&room.ws).filter(|w| w.key.is_some()) else {
                return Ok(());
            };
            MembersReport {
                workspace_id: room.ws,
                version: w.roster.version,
                members: others(&w.roster)
                    .into_iter()
                    .map(|u| member_hash(&room.ws, u))
                    .collect(),
                ended: false,
            }
        };
        {
            let i = room.inner();
            if !i.reports || i.reported == Some(report.version) {
                return Ok(());
            }
        }
        let (c, o) = self.credentials()?;
        let _: MembersReportResponse =
            net::post_json(&o, paths::MEMBERS, Some(&c.session_token), &report).await?;
        room.inner().reported = Some(report.version);
        Ok(())
    }

    /// The owner deleted a workspace: the relay gives its place and its claim back. Kept until the relay it
    /// lives at took it from the account it belongs to (that relay may be away, and this machine logged
    /// out or logged in elsewhere).
    pub(crate) async fn tell_ended(&self, ws: &WorkspaceId) {
        let ended = {
            let st = self.state();
            let at = st.credentials.as_ref().map(|c| c.account.relay.clone());
            let Some(w) = st.workspaces.get(ws) else { return };
            let (Some(relay), Some(owner)) = (w.meta.relay.clone().or(at), w.roster.owner()) else {
                return;
            };
            Ended {
                relay,
                account: owner.user_id.clone(),
                workspace: *ws,
                version: w.roster.version,
            }
        };
        {
            let mut e = lock(&self.net.ended);
            e.push(ended);
            let over = e.len().saturating_sub(MAX_ENDED);
            e.drain(..over);
            self.persist.write(self.paths.ended(), json_bytes(&*e));
        }
        let _ = tokio::time::timeout(RELAY_WAIT, self.flush_ended()).await;
    }

    /// Tells the relay of the deleted workspaces it does not know of yet.
    pub(crate) async fn flush_ended(&self) {
        let all = lock(&self.net.ended).clone();
        if all.is_empty() {
            return;
        }
        let Ok((c, o)) = self.credentials() else {
            return;
        };
        let me = &c.account;
        for e in all
            .into_iter()
            .filter(|e| e.relay == me.relay && e.account == me.user_id)
        {
            let report = MembersReport {
                workspace_id: e.workspace,
                version: e.version,
                members: Vec::new(),
                ended: true,
            };
            let r: ApiResult<MembersReportResponse> =
                net::post_json(&o, paths::MEMBERS, Some(&c.session_token), &report).await;
            if r.as_ref().is_err_and(|e| !is_final(e.code)) {
                return;
            }
            let mut left = lock(&self.net.ended);
            left.retain(|x| *x != e);
            self.persist.write(self.paths.ended(), json_bytes(&*left));
        }
    }
}

/// The relay understood a report and will say the same again: an older relay does not know the request,
/// one that never heard of the workspace, or has a newer list, says so. Anything else (no answer in
/// time, a login that ran out) may be different later.
fn is_final(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::BadRequest
            | ErrorCode::NotFound
            | ErrorCode::NoWorkspace
            | ErrorCode::Forbidden
            | ErrorCode::Conflict
            | ErrorCode::StaleRoster
    )
}

/// Runs while a room's socket is up: tells the relay who the members are when it asked and after every
/// change, until it took it.
pub(crate) async fn report_loop(d: Arc<Daemon>, room: Arc<RoomShared>) {
    loop {
        room.report.notified().await;
        // A join tells the relay itself ([`Daemon::members_now`]). Whoever was removed hears that from
        // this machine first, not from the relay that closes their socket.
        if room.inner().reported.is_some() {
            tokio::time::sleep(REPORT_AFTER).await;
        }
        let mut wait = Duration::from_secs(2);
        while let Err(e) = d.report_members(&room).await {
            eprintln!(
                "smurg daemon: the relay did not take the members of {}: {e}",
                room.ws
            );
            if is_final(e.code) {
                break;
            }
            tokio::time::sleep(jitter(wait)).await;
            wait = (wait * 2).min(MAX_BACKOFF);
        }
    }
}
