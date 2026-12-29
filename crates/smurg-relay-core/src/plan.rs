//! The plan of a shared relay: who may be in a workspace's room besides its owner.
//!
//! Off without a [`PlanConfig`], and before its start: then everybody who is let in today is let in.
//! With it:
//!
//! - The owner's machine says who the members of a workspace are ([`report`]). It sends hashes
//!   ([`member_hash`]), never a name or an address.
//! - A workspace is *shared* when an account other than the owner's has a machine in it. Each shared
//!   workspace takes one of the owner's places: [`TRIAL_PLACES`] in the trial of [`PlanConfig::trial_ms`], then as
//!   many as the subscription has. The owner alone needs no place.
//! - Before the owner's machine lets the first other account in, it asks for a place ([`reserve`]).
//! - [`Gate::access`] says what an account may do in the room: be in it (until a time after which it is
//!   asked again), only talk to the owner's machines to join, or nothing.
//!
//! What is stored: `plan:<hash of the account>` ([`PlanRecord`]), `members:<workspace>`
//! ([`MembersRecord`]) and a list of the accounts that have a plan ([`accounts`]). Every change goes through [`Storage::swap`], so two workspaces that take the
//! last place at once cannot both have it.

use crate::contacts::contact_id;
use crate::platform::{Storage, StorageError};
use crate::room::{Access, Attachment, ConnId};
use crate::stats::subject;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use smurg_proto::ids::{UserId, WorkspaceId};
use smurg_proto::relay::{
    BYE_NOT_A_MEMBER, BYE_SHARING_STOPPED, MembersReport, NOT_SHARED, NOT_SHARED_TOO_OLD, PlanResponse,
    PlanState, PlanSubscription, SharedWorkspace, member_hash, no_place,
};
use std::collections::{BTreeMap, BTreeSet};

const DAY_MS: u64 = 24 * 3600 * 1000;
/// How long the trial of an account is.
pub const TRIAL_MS: u64 = 7 * DAY_MS;
/// How many workspaces may be shared in the trial.
pub const TRIAL_PLACES: u32 = 3;
/// How long sharing goes on after a failed charge.
pub const GRACE_MS: u64 = 7 * DAY_MS;
/// How long sharing goes on after a paid period when no news of the next one came (the payment service
/// may be down).
pub const NEWS_MS: u64 = DAY_MS;
/// How long it goes on when the payment service was asked and could not say: nobody who paid is shut out
/// for its fault, or for a key of this relay that ran out.
pub const UNSAID_MS: u64 = 7 * DAY_MS;
/// How long a place is kept for a workspace that asked and has not reported its first member yet.
pub const RESERVE_MS: u64 = 10 * 60 * 1000;
/// An account in a room is asked about again at least this often.
pub const ASK_AGAIN_MS: u64 = DAY_MS;
/// How long an account that is no member may stay in the room to join.
pub const JOIN_MS: u64 = 2 * 60 * 1000;
/// How many bytes such an account may exchange with the owner's machines, both ways together.
pub const JOIN_BYTES: u32 = 512 * 1024;
/// How often a change is tried again when another one came between.
const TRIES: usize = 8;

/// How a relay charges for shared workspaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanConfig {
    /// When it starts, milliseconds since the epoch. The owners' machines report the members before,
    /// so that the relay knows them on that day.
    pub starts_at: u64,
    /// Accounts ([`plan_id`]) without a limit.
    pub free: BTreeSet<String>,
    /// How long the trial is ([`TRIAL_MS`]; shorter to try it out).
    pub trial_ms: u64,
    /// How long sharing goes on after a failed charge ([`GRACE_MS`]).
    pub grace_ms: u64,
    /// Accounts ([`contact_id`]) that want what is kept of them deleted: their plan goes too, unless a
    /// subscription runs.
    pub forget: BTreeSet<String>,
}

impl PlanConfig {
    /// A plan that starts at `starts_at` and lets nobody off.
    pub fn new(starts_at: u64) -> Self {
        PlanConfig {
            starts_at,
            free: BTreeSet::new(),
            forget: BTreeSet::new(),
            trial_ms: TRIAL_MS,
            grace_ms: GRACE_MS,
        }
    }
}

/// The id of an account in the plan: a hash, another one than the statistics and the contacts use.
pub fn plan_id(user: &UserId) -> String {
    subject("plan", user.as_str())
}

fn plan_key(id: &str) -> String {
    format!("plan:{id}")
}

fn list_key(n: u64) -> String {
    format!("plan-log:{n}")
}

const LIST_COUNT: &str = "plan-log:count";
const SOON: &str = "plan-log:soon";
/// More than these wait for the round.
const MOST_SOON: usize = 100;

fn members_key(ws: &WorkspaceId) -> String {
    format!("members:{ws}")
}

/// What the payment service last said of a subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    /// Its id there.
    pub id: String,
    /// Its state.
    pub status: SubscriptionStatus,
    /// How many workspaces it pays for.
    pub places: u32,
    /// The end of the paid period.
    pub period_end: u64,
    /// When the first charge that failed was seen; gone once one worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub past_due_since: Option<u64>,
    /// The start of the paid period.
    #[serde(default)]
    pub period_start: u64,
    /// The price of a period in US cents.
    #[serde(default)]
    pub amount: u32,
    /// It ends with the period.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
    /// How many it pays for from the next period on, when that changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_places: Option<u32>,
    /// When the payment service changed it: an answer older than the one here is not taken.
    #[serde(default)]
    pub modified: u64,
    /// When the relay asked the question whose answer this is: the answer to an earlier one is not taken.
    #[serde(default)]
    pub checked: u64,
    /// Since when the payment service was asked and could not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsaid_since: Option<u64>,
}

impl Subscription {
    /// Whether it still gives places (perhaps only for the days after a failed charge).
    pub fn live(&self) -> bool {
        self.status != SubscriptionStatus::Ended
    }
}

/// The states of a subscription that matter here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionStatus {
    /// Paid (also when it is cancelled for the end of the period).
    Active,
    /// The last charge failed and is tried again.
    PastDue,
    /// Over.
    Ended,
}

/// The place of one workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// Since when it is shared; for a reservation, since when it is asked for.
    pub since: u64,
    /// Only reserved, until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserved_until: Option<u64>,
    /// It was shared before the plan started: it stays shared in the trial even over its places.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_before: bool,
    /// The owner stopped sharing it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

/// What the relay keeps of an owner, under `plan:<hash of the account>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRecord {
    /// When the trial started. A trial that started on the day of the plan is written with the next
    /// change only ([`PlanRecord::trial_start`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trial_started: Option<u64>,
    /// The subscription, once there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<Subscription>,
    /// The workspaces that take a place.
    #[serde(default)]
    pub places: BTreeMap<WorkspaceId, Place>,
    /// The owner's contact ([`crate::contacts::contact_id`]), for the mails about the plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
    /// It is in the list of [`accounts`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub listed: bool,
    /// Where to write to an owner whose contact is not kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Address>,
    /// The mails that were sent ([`crate::notices`]), and when.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mailed: BTreeMap<String, u64>,
    /// Somebody wanted to join a workspace that got no place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<Waiting>,
}

/// Where to write to an owner, from the login of their computer: only about the plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    /// The verified email address.
    pub email: String,
    /// `en` or `zh-TW`.
    pub language: String,
}

/// The workspace that last got no place ([`PlanRecord::waiting`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// When it asked.
    pub at: u64,
}

/// Where an owner stands at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing {
    /// The state.
    pub state: PlanState,
    /// How many workspaces may be shared; `None` without a limit.
    pub places: Option<u32>,
    /// When the state ends by itself.
    pub until: Option<u64>,
}

impl PlanRecord {
    /// The shared workspaces (not the reservations), the oldest first.
    pub fn shared(&self) -> Vec<(&WorkspaceId, &Place)> {
        let mut all: Vec<_> = self
            .places
            .iter()
            .filter(|(_, p)| p.reserved_until.is_none())
            .collect();
        all.sort_by_key(|(id, p)| (p.since, **id));
        all
    }

    /// When the trial started: when the first workspace was shared, but not before the plan started.
    pub fn trial_start(&self, cfg: &PlanConfig) -> Option<u64> {
        self.trial_started
            .or_else(|| self.shared().first().map(|(_, p)| p.since.max(cfg.starts_at)))
    }

    /// Where the owner stands. `free`: the account has no limit.
    pub fn standing(&self, cfg: &PlanConfig, free: bool, now: u64) -> Standing {
        let at = |state, places, until| Standing { state, places, until };
        if now < cfg.starts_at {
            return at(PlanState::Later, None, Some(cfg.starts_at));
        }
        if free {
            return at(PlanState::Free, None, None);
        }
        if let Some(s) = &self.subscription {
            let (state, until) = match s.status {
                SubscriptionStatus::Active => {
                    let more = s.unsaid_since.map_or(NEWS_MS, |_| UNSAID_MS);
                    (PlanState::Paid, s.period_end.saturating_add(more))
                }
                SubscriptionStatus::PastDue => (
                    PlanState::PastDue,
                    s.past_due_since
                        .unwrap_or(s.period_end)
                        .saturating_add(cfg.grace_ms),
                ),
                SubscriptionStatus::Ended => (PlanState::Over, 0),
            };
            if now < until {
                return at(state, Some(s.places), Some(until));
            }
        }
        match self.trial_start(cfg).map(|t| t.saturating_add(cfg.trial_ms)) {
            Some(end) if now < end => at(PlanState::Trial, Some(TRIAL_PLACES), Some(end)),
            // Whoever paid before they shared anything has had their start.
            None if self.subscription.is_none() => at(PlanState::New, Some(TRIAL_PLACES), None),
            _ => at(PlanState::Over, Some(0), None),
        }
    }

    /// Whether `ws` is shared and may be. With fewer places than shared workspaces the oldest have
    /// them; the owner chooses others by stopping some.
    pub fn sharing(&self, ws: &WorkspaceId, st: &Standing) -> bool {
        let mut on = self.shared();
        on.retain(|(_, p)| !p.off);
        let Some(rank) = on.iter().position(|(id, _)| *id == ws) else {
            return false;
        };
        let Some(places) = st.places else {
            return true;
        };
        rank < places as usize || (st.state == PlanState::Trial && on[rank].1.from_before)
    }

    /// How many places are taken at `now`, apart from the one of `ws`.
    fn taken_besides(&self, ws: &WorkspaceId, now: u64) -> usize {
        self.places
            .iter()
            .filter(|(id, p)| *id != ws && !p.off && p.reserved_until.is_none_or(|t| now < t))
            .count()
    }

    /// Writes down what depends on places that a change may take away, and drops old reservations.
    fn settle(&mut self, cfg: &PlanConfig, now: u64) {
        if now >= cfg.starts_at {
            self.trial_started = self.trial_start(cfg);
        }
        self.places
            .retain(|_, p| p.reserved_until.is_none_or(|t| now < t));
    }

    /// The first call after the plan started writes down that the trial did.
    pub(crate) fn start_trial(&mut self, cfg: &PlanConfig, now: u64) {
        self.settle(cfg, now);
    }

    /// The owner stops sharing `ws`, or goes on with it. More than there are places for cannot go on;
    /// while nothing may be shared at all, it only says which are to go on once there are places.
    pub fn set_sharing(
        &mut self,
        cfg: &PlanConfig,
        free: bool,
        ws: &WorkspaceId,
        on: bool,
        now: u64,
    ) -> Result<(), &'static str> {
        self.settle(cfg, now);
        let st = self.standing(cfg, free, now);
        let besides = self.taken_besides(ws, now);
        let Some(p) = self.places.get_mut(ws).filter(|p| p.reserved_until.is_none()) else {
            return Ok(());
        };
        let room = match st.places {
            None | Some(0) => true,
            Some(n) => besides < n as usize || (st.state == PlanState::Trial && p.from_before),
        };
        if on && p.off && !room {
            return Err(if st.state == PlanState::Trial {
                no_place::TRIAL_FULL
            } else {
                no_place::PLAN_FULL
            });
        }
        p.off = !on;
        Ok(())
    }

    /// Takes the payment service's word, the answer to a question of the moment `asked`; answers what
    /// changed, for the statistics.
    fn take(&mut self, new: Option<Subscription>, asked: u64, now: u64) -> Vec<&'static str> {
        let old = self.subscription.clone();
        // Two requests asked, and the one that asked first writes last.
        if old.as_ref().is_some_and(|o| asked < o.checked) {
            return Vec::new();
        }
        let Some(mut new) = new else {
            // The service does not know it (any more).
            if let Some(s) = self.subscription.as_mut() {
                s.status = SubscriptionStatus::Ended;
                s.checked = asked;
                s.unsaid_since = None;
            }
            return Vec::from_iter(old.filter(Subscription::live).map(|_| "ended"));
        };
        let same = old.as_ref().filter(|o| o.id == new.id);
        if same.is_some_and(|o| new.modified < o.modified) {
            return Vec::new();
        }
        if new.status == SubscriptionStatus::PastDue {
            let known = same.and_then(|o| o.past_due_since);
            new.past_due_since = Some(new.past_due_since.or(known).unwrap_or(now));
        } else {
            new.past_due_since = None;
        }
        new.checked = asked;
        new.unsaid_since = None;
        let was = same.filter(|o| o.live());
        let mut out = Vec::new();
        match (was.map(|o| o.status), new.status) {
            (None, SubscriptionStatus::Active | SubscriptionStatus::PastDue) => out.push("paid"),
            (Some(SubscriptionStatus::Active), SubscriptionStatus::PastDue) => out.push("charge_failed"),
            (Some(SubscriptionStatus::PastDue), SubscriptionStatus::Active) => out.push("charge_made_good"),
            (Some(_), SubscriptionStatus::Ended) => out.push("ended"),
            _ => {}
        }
        if let Some(o) = was.filter(|_| new.live()) {
            match (o.cancelled, new.cancelled) {
                (false, true) => out.push("cancelled"),
                (true, false) => out.push("resumed"),
                _ => {}
            }
            let next = |s: &Subscription| s.next_places.unwrap_or(s.places);
            match next(&new).cmp(&next(o)) {
                std::cmp::Ordering::Greater => out.push("more_places"),
                std::cmp::Ordering::Less => out.push("fewer_places"),
                std::cmp::Ordering::Equal => {}
            }
        }
        self.subscription = Some(new);
        out
    }

    /// A place for `ws`, before its first other account comes in: kept for [`RESERVE_MS`].
    pub fn reserve(
        &mut self,
        cfg: &PlanConfig,
        free: bool,
        ws: &WorkspaceId,
        now: u64,
    ) -> Result<(), &'static str> {
        self.settle(cfg, now);
        let st = self.standing(cfg, free, now);
        let Some(places) = st.places else {
            return Ok(());
        };
        if self.places.get(ws).is_some_and(|p| p.off) {
            return Err(no_place::STOPPED);
        }
        if self.sharing(ws, &st) {
            return Ok(());
        }
        let shared = self.places.get(ws).is_some_and(|p| p.reserved_until.is_none());
        if !shared && self.taken_besides(ws, now) < places as usize {
            self.places.insert(
                *ws,
                Place {
                    since: now,
                    reserved_until: Some(now.saturating_add(RESERVE_MS)),
                    ..Place::default()
                },
            );
            return Ok(());
        }
        Err(match st.state {
            PlanState::Over if self.subscription.is_some() => no_place::UNPAID,
            PlanState::Over => no_place::TRIAL_OVER,
            PlanState::Paid | PlanState::PastDue => no_place::PLAN_FULL,
            _ => no_place::TRIAL_FULL,
        })
    }

    /// `ws` has other accounts in it, or no more.
    fn set_shared(&mut self, cfg: &PlanConfig, ws: &WorkspaceId, others: bool, from_before: bool, now: u64) {
        self.settle(cfg, now);
        let reserved = self.places.get(ws).is_some_and(|p| p.reserved_until.is_some());
        let known = self.places.contains_key(ws) && !reserved;
        if others && !known {
            self.places.insert(
                *ws,
                Place {
                    since: now,
                    from_before: from_before || now < cfg.starts_at,
                    ..Place::default()
                },
            );
            self.settle(cfg, now);
        } else if !others && known {
            self.places.remove(ws);
        }
    }
}

/// Who the members of a workspace are, under `members:<workspace>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembersRecord {
    /// The version of the roster it comes from.
    pub version: u64,
    /// The other accounts ([`member_hash`]), sorted.
    pub members: Vec<String>,
    /// The workspace was deleted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
}

async fn read<S: Storage, T: DeserializeOwned>(
    storage: &S,
    key: &str,
) -> Result<(Option<String>, Option<T>), StorageError> {
    let raw = storage.get(key).await?;
    let v = match &raw {
        Some(s) => Some(serde_json::from_str(s).map_err(|_| StorageError("unreadable plan record".into()))?),
        None => None,
    };
    Ok((raw, v))
}

/// Changes the record under `key` as one step: `f` sees it as it is and answers something, and is
/// called again when somebody else changed it meanwhile. An unchanged record is not written.
async fn change<S, T, R>(storage: &S, key: &str, f: impl Fn(&mut T) -> R) -> Result<R, StorageError>
where
    S: Storage,
    T: Default + Clone + PartialEq + Serialize + DeserializeOwned,
{
    for _ in 0..TRIES {
        let (raw, old) = read::<S, T>(storage, key).await?;
        let old = old.unwrap_or_default();
        let mut new = old.clone();
        let r = f(&mut new);
        if new == old {
            return Ok(r);
        }
        let v = serde_json::to_string(&new).map_err(|_| StorageError("cannot encode a plan".into()))?;
        if storage.swap(key, raw, v).await? {
            return Ok(r);
        }
    }
    Err(StorageError("too many changes of a plan at once".into()))
}

/// Changes the plan of the account `id` ([`plan_id`]) like [`change`], and puts it into the list of
/// [`accounts`] once there is something to look at. `owner` is known when the owner asks, not when the
/// payment service does.
async fn change_plan<S: Storage, R>(
    storage: &S,
    id: &str,
    owner: Option<&UserId>,
    f: impl Fn(&mut PlanRecord) -> R,
) -> Result<R, StorageError> {
    let contact = owner.map(|u| contact_id(u.as_str()));
    let key = plan_key(id);
    let (r, list, news) = change(storage, &key, |r: &mut PlanRecord| {
        let (waited, tried) = (r.waiting.clone(), r.trial_started);
        let answer = f(r);
        let news = (r.waiting.is_some() && r.waiting != waited) || r.trial_started != tried;
        let used = !r.places.is_empty() || r.subscription.is_some() || r.trial_started.is_some();
        if used && let Some(c) = &contact {
            r.contact = Some(c.clone());
        }
        (answer, used && !r.listed, news)
    })
    .await?;
    if list {
        // One that is counted and not written, or written twice, does no harm.
        let n = storage.add(LIST_COUNT, 1).await?;
        let v = serde_json::to_string(id).map_err(|_| StorageError("cannot encode a plan".into()))?;
        storage.put(&list_key(n), v, None).await?;
        change(storage, &key, |r: &mut PlanRecord| r.listed = true).await?;
    }
    if news {
        change(storage, SOON, |s: &mut Vec<String>| {
            if s.len() < MOST_SOON && !s.iter().any(|i| i == id) {
                s.push(id.to_string());
            }
        })
        .await?;
    }
    Ok(r)
}

/// The accounts with a mail that should not wait until the round comes to them.
pub(crate) async fn soon<S: Storage>(storage: &S) -> Result<Vec<String>, StorageError> {
    Ok(read(storage, SOON).await?.1.unwrap_or_default())
}

/// These accounts were looked at.
pub(crate) async fn not_soon<S: Storage>(storage: &S, done: &[String]) -> Result<(), StorageError> {
    if done.is_empty() {
        return Ok(());
    }
    change(storage, SOON, |s: &mut Vec<String>| {
        s.retain(|i| !done.contains(i))
    })
    .await
}

/// Keeps where to write to an owner who shares something and whose contact is not kept.
pub async fn keep_address<S: Storage>(storage: &S, id: &str, to: Address) -> Result<(), StorageError> {
    let r = record(storage, id).await?;
    if r.places.is_empty() || r.address.as_ref() == Some(&to) {
        return Ok(());
    }
    if let Some(c) = &r.contact
        && crate::contacts::get(storage, c).await?.is_some()
    {
        return Ok(());
    }
    change(storage, &plan_key(id), |r: &mut PlanRecord| {
        r.address = Some(to.clone());
    })
    .await
}

/// Deletes what is kept of the account of entry `n`: its plan, and the lists of the members of its
/// workspaces. A smurg of theirs that goes on reporting starts anew.
pub(crate) async fn delete_account<S: Storage>(
    storage: &S,
    n: u64,
    id: &str,
    r: &PlanRecord,
) -> Result<(), StorageError> {
    for ws in r.places.keys() {
        storage.delete(&members_key(ws)).await?;
    }
    storage.delete(&plan_key(id)).await?;
    storage.delete(&list_key(n)).await
}

/// How many entries the list of the accounts with a plan has.
pub async fn accounts<S: Storage>(storage: &S) -> Result<u64, StorageError> {
    let n = storage.get(LIST_COUNT).await?;
    Ok(n.and_then(|v| v.parse().ok()).unwrap_or(0))
}

/// The account of entry `n` (from 1), and its plan. An account can be there twice.
pub async fn account<S: Storage>(storage: &S, n: u64) -> Result<Option<(String, PlanRecord)>, StorageError> {
    let Some(id) = read::<S, String>(storage, &list_key(n)).await?.1 else {
        return Ok(None);
    };
    let r = record(storage, &id).await?;
    Ok(Some((id, r)))
}

/// The plan of an account ([`plan_id`]).
pub async fn record<S: Storage>(storage: &S, id: &str) -> Result<PlanRecord, StorageError> {
    Ok(read(storage, &plan_key(id)).await?.1.unwrap_or_default())
}

/// Changes the plan of an account for [`crate::notices`].
pub(crate) async fn edit<S: Storage, R>(
    storage: &S,
    id: &str,
    f: impl Fn(&mut PlanRecord) -> R,
) -> Result<R, StorageError> {
    change_plan(storage, id, None, f).await
}

/// Keeps a place for a workspace of `owner`; the error is one of the [`no_place`] words.
pub async fn reserve<S: Storage>(
    storage: &S,
    cfg: &PlanConfig,
    owner: &UserId,
    ws: &WorkspaceId,
    now: u64,
) -> Result<Result<(), &'static str>, StorageError> {
    let id = plan_id(owner);
    let free = cfg.free.contains(&id);
    change_plan(storage, &id, Some(owner), |r| {
        let got = r.reserve(cfg, free, ws, now);
        let here = r.waiting.as_ref().is_some_and(|w| w.workspace == *ws);
        match got {
            Ok(()) if here => r.waiting = None,
            // The machine asks again and again while somebody waits.
            Err(why) if why != no_place::STOPPED => {
                let new = r
                    .waiting
                    .as_ref()
                    .is_none_or(|w| !here || now >= w.at + RESERVE_MS);
                if new {
                    r.waiting = Some(Waiting {
                        workspace: *ws,
                        at: now,
                    });
                }
            }
            _ => {}
        }
        got
    })
    .await
}

/// Stops or goes on sharing a workspace ([`PlanRecord::set_sharing`]); the rooms where somebody's access
/// may have changed, or one of the [`no_place`] words.
pub async fn set_sharing<S: Storage>(
    storage: &S,
    cfg: &PlanConfig,
    owner: &UserId,
    ws: &WorkspaceId,
    on: bool,
    now: u64,
) -> Result<Result<Vec<WorkspaceId>, &'static str>, StorageError> {
    let id = plan_id(owner);
    let free = cfg.free.contains(&id);
    change_plan(storage, &id, Some(owner), |r| {
        r.set_sharing(cfg, free, ws, on, now)
            .map(|()| r.shared().into_iter().map(|(id, _)| *id).collect())
    })
    .await
}

/// What a report changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reported {
    /// Whether other accounts may be in the workspace's room.
    pub sharing: bool,
    /// The rooms where somebody's access may have changed.
    pub rooms: Vec<WorkspaceId>,
    /// It started the owner's trial.
    pub trial: bool,
}

/// Takes the owner's word of who the members of a workspace are. `None`: it is older than what the
/// relay has. `claimed_at` is when the workspace was made.
pub async fn report<S: Storage>(
    storage: &S,
    cfg: &PlanConfig,
    owner: &UserId,
    claimed_at: u64,
    rep: &MembersReport,
    now: u64,
) -> Result<Option<Reported>, StorageError> {
    let mut members = if rep.ended {
        Vec::new()
    } else {
        rep.members.clone()
    };
    members.sort_unstable();
    members.dedup();
    let others = !members.is_empty();
    let next = MembersRecord {
        version: rep.version,
        members,
        ended: rep.ended,
    };
    let key = members_key(&rep.workspace_id);
    let known = read::<S, MembersRecord>(storage, &key).await?.1;
    // The word that it was deleted is the last one: it counts whatever its version, and nothing said
    // before it and heard after it shares the workspace again.
    let old = |k: &MembersRecord| !rep.ended && (k.ended || rep.version < k.version);
    if known.as_ref().is_some_and(old) {
        return Ok(None);
    }
    // The first word about a workspace that was there before the plan (its owner updated later).
    let from_before = known.is_none() && claimed_at < cfg.starts_at;
    let id = plan_id(owner);
    let free = cfg.free.contains(&id);
    let ws = rep.workspace_id;
    let on = |r: &PlanRecord| {
        let st = r.standing(cfg, free, now);
        r.shared()
            .into_iter()
            .map(|(id, _)| *id)
            .filter(|id| r.sharing(id, &st))
            .collect::<BTreeSet<_>>()
    };
    let set = |others: bool| {
        move |r: &mut PlanRecord| {
            let (before, tried) = (on(r), r.trial_started.is_some());
            r.set_shared(cfg, &ws, others, from_before, now);
            (before, on(r), !tried && r.trial_started.is_some() && !free)
        }
    };
    // The place first: whoever is on the list below may be let in at once.
    let (before, mut after, trial) = change_plan(storage, &id, Some(owner), set(others)).await?;
    let stored = change(storage, &key, |r: &mut MembersRecord| {
        let new = !old(r);
        if new {
            *r = next.clone();
        }
        new
    })
    .await?;
    // Another report may have come between the two: the place follows the list that stays, whoever wrote
    // it. Each report looks at the list again after its last write of the place, so the last one of them
    // leaves the two alike.
    let mut others = has_members(storage, &key).await?;
    for _ in 0..TRIES {
        after = change_plan(storage, &id, Some(owner), set(others)).await?.1;
        let now_has = has_members(storage, &key).await?;
        if now_has == others {
            break;
        }
        others = now_has;
    }
    if !stored {
        return Ok(None);
    }
    // The room itself always, so that a report sent again makes good a room that could not be asked.
    let mut rooms: BTreeSet<WorkspaceId> = before.symmetric_difference(&after).copied().collect();
    rooms.insert(ws);
    Ok(Some(Reported {
        sharing: after.contains(&ws),
        rooms: rooms.into_iter().collect(),
        trial,
    }))
}

async fn has_members<S: Storage>(storage: &S, key: &str) -> Result<bool, StorageError> {
    let r: Option<MembersRecord> = read(storage, key).await?.1;
    Ok(r.is_some_and(|r| !r.members.is_empty()))
}

/// The owner deleted a workspace while the relay has no plan: what an earlier plan kept of it goes, so
/// that it takes no place when there is one again.
pub async fn forget<S: Storage>(storage: &S, owner: &UserId, ws: &WorkspaceId) -> Result<(), StorageError> {
    if storage.get(&members_key(ws)).await?.is_some() {
        change(storage, &members_key(ws), |r: &mut MembersRecord| {
            r.members.clear();
            r.ended = true;
        })
        .await?;
    }
    let key = plan_key(&plan_id(owner));
    if storage.get(&key).await?.is_some() {
        change(storage, &key, |r: &mut PlanRecord| {
            r.places.remove(ws);
        })
        .await?;
    }
    Ok(())
}

/// What the payment service's word changed ([`set_subscription`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Paid {
    /// The rooms where somebody's access may have changed.
    pub rooms: Vec<WorkspaceId>,
    /// What happened, for the statistics.
    pub events: Vec<&'static str>,
}

/// Writes down what the payment service says of the subscription of the account `id` ([`plan_id`]);
/// `None`: it knows none. `asked` is when it was asked: an answer older than the last one, or to an older
/// question, changes nothing. Without a plan (it was
/// turned off for a while) it is written down all the same.
pub async fn set_subscription<S: Storage>(
    storage: &S,
    cfg: Option<&PlanConfig>,
    id: &str,
    subscription: Option<Subscription>,
    asked: u64,
    now: u64,
) -> Result<Paid, StorageError> {
    if subscription.is_none() && storage.get(&plan_key(id)).await?.is_none() {
        return Ok(Paid::default());
    }
    change_plan(storage, id, None, |r| {
        if let Some(cfg) = cfg {
            r.settle(cfg, now);
        }
        let free = cfg.is_some_and(|c| c.free.contains(id));
        let st = |r: &PlanRecord| cfg.map(|c| r.standing(c, free, now));
        let before = st(r);
        let events = r.take(subscription.clone(), asked, now);
        let rooms = if before == st(r) {
            Vec::new()
        } else {
            r.shared().into_iter().map(|(id, _)| *id).collect()
        };
        Paid { rooms, events }
    })
    .await
}

/// The answer of `GET /api/plan` ([`PlanResponse::can_pay`] is the router's).
pub async fn view<S: Storage>(
    storage: &S,
    cfg: Option<&PlanConfig>,
    owner: &UserId,
    now: u64,
) -> Result<PlanResponse, StorageError> {
    let mut out = PlanResponse {
        state: PlanState::None,
        starts_at: None,
        until: None,
        places: None,
        shared: Vec::new(),
        can_pay: false,
        subscription: None,
        page: None,
    };
    let Some(cfg) = cfg else {
        return Ok(out);
    };
    let id = plan_id(owner);
    let r = record(storage, &id).await?;
    let st = r.standing(cfg, cfg.free.contains(&id), now);
    for (ws, p) in r.shared() {
        let m: Option<MembersRecord> = read(storage, &members_key(ws)).await?.1;
        out.shared.push(SharedWorkspace {
            workspace_id: *ws,
            since: p.since,
            sharing: r.sharing(ws, &st),
            people: m.map_or(0, |m| u32::try_from(m.members.len()).unwrap_or(u32::MAX)),
            off: p.off,
        });
    }
    out.state = st.state;
    out.starts_at = Some(cfg.starts_at);
    out.until = st.until;
    out.places = st.places;
    out.subscription = r
        .subscription
        .as_ref()
        .filter(|s| s.live())
        .map(|s| PlanSubscription {
            places: s.places,
            next_places: s.next_places,
            amount: s.amount,
            period_start: s.period_start,
            period_end: s.period_end,
            cancelled: s.cancelled,
        });
    Ok(out)
}

/// What decides who may be in one workspace's room, read once for any number of accounts.
#[derive(Debug, Clone)]
pub struct Gate {
    workspace: WorkspaceId,
    owner: UserId,
    members: Option<MembersRecord>,
    standing: Standing,
    sharing: bool,
}

impl Gate {
    /// Reads the owner's plan and the workspace's members.
    pub async fn load<S: Storage>(
        storage: &S,
        cfg: &PlanConfig,
        workspace: WorkspaceId,
        owner: UserId,
        now: u64,
    ) -> Result<Gate, StorageError> {
        // Nothing to look up before the plan starts.
        let (members, plan) = if now < cfg.starts_at {
            (None, None)
        } else {
            (
                read(storage, &members_key(&workspace)).await?.1,
                Some(record(storage, &plan_id(&owner)).await?),
            )
        };
        let plan = plan.unwrap_or_default();
        let standing = plan.standing(cfg, cfg.free.contains(&plan_id(&owner)), now);
        Ok(Gate {
            sharing: plan.sharing(&workspace, &standing),
            workspace,
            owner,
            members,
            standing,
        })
    }

    /// What `user` may do in the room from `now` on.
    pub fn access(&self, user: &UserId, now: u64) -> Access {
        if *user == self.owner {
            return Access::default();
        }
        let again = now.saturating_add(ASK_AGAIN_MS);
        let until = Some(self.standing.until.map_or(again, |t| t.min(again)));
        let stopped = |reason: &str| Access::Refused {
            code: BYE_SHARING_STOPPED,
            reason: reason.to_string(),
        };
        match (&self.members, self.standing.state) {
            (_, PlanState::Later) => Access::Member { until },
            // An account without a limit needs no list; with one, it is kept to like every other.
            (None, PlanState::Free) => Access::Member { until },
            (None, _) => stopped(NOT_SHARED_TOO_OLD),
            (Some(m), _) if !m.members.contains(&member_hash(&self.workspace, user)) => Access::Joining {
                until: now.saturating_add(JOIN_MS),
                left: JOIN_BYTES,
            },
            (Some(_), _) if self.sharing => Access::Member { until },
            (Some(_), _) => stopped(NOT_SHARED),
        }
    }

    /// What becomes of a socket that is in the room with `now_has`: the access it has from now on.
    pub fn renew(&self, user: &UserId, now_has: &Access, now: u64) -> Access {
        match (self.access(user, now), now_has) {
            // Whoever is joining gets no second time by staying, and is no full member before they
            // come again: the others were never told of them.
            (Access::Joining { .. } | Access::Member { .. }, Access::Joining { until, .. })
                if now < *until =>
            {
                now_has.clone()
            }
            (Access::Joining { .. }, _) | (Access::Member { .. }, Access::Joining { .. }) => {
                Access::Refused {
                    code: BYE_NOT_A_MEMBER,
                    reason: "this account is no member of the workspace".into(),
                }
            }
            (a, _) => a,
        }
    }
}

/// Asks again what the accounts of `sockets`, which are in the room of `workspace`, may do: the access
/// of each from now on, for [`crate::Room::set_access`].
pub async fn recheck<S: Storage>(
    storage: &S,
    cfg: Option<&PlanConfig>,
    workspace: WorkspaceId,
    owner: &UserId,
    sockets: &[Attachment],
    now: u64,
) -> Result<Vec<(ConnId, Access)>, StorageError> {
    let Some(cfg) = cfg else {
        return Ok(sockets.iter().map(|a| (a.conn, Access::default())).collect());
    };
    let gate = Gate::load(storage, cfg, workspace, owner.clone(), now).await?;
    Ok(sockets
        .iter()
        .map(|a| (a.conn, gate.renew(&a.user, &a.access, now)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryStorage;
    use crate::platform::MaybeSend;
    use std::future::Future;
    use std::pin::pin;
    use std::sync::Mutex;
    use std::task::{Context, Poll, Waker};

    const T0: u64 = 1_800_000_000_000;

    fn block_on<F: Future>(f: F) -> F::Output {
        let mut f = pin!(f);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }
    fn w(n: u8) -> WorkspaceId {
        WorkspaceId::from_random_bytes([n; 16])
    }
    fn u(s: &str) -> UserId {
        UserId::new(s).unwrap()
    }
    fn paid(places: u32, end: u64) -> Subscription {
        Subscription {
            id: "s".into(),
            status: SubscriptionStatus::Active,
            places,
            period_end: end,
            past_due_since: None,
            period_start: 0,
            amount: 2000,
            cancelled: false,
            next_places: None,
            modified: 0,
            checked: 0,
            unsaid_since: None,
        }
    }
    fn shared(n: u8) -> PlanRecord {
        let mut r = PlanRecord::default();
        for i in 1..=n {
            r.places.insert(
                w(i),
                Place {
                    since: T0 + u64::from(i),
                    ..Place::default()
                },
            );
        }
        r
    }
    fn on(r: &PlanRecord, st: &Standing, n: u8) -> Vec<u8> {
        (1..=n).filter(|i| r.sharing(&w(*i), st)).collect()
    }

    #[test]
    fn a_subscription_and_its_end() {
        let cfg = PlanConfig::new(T0);
        let mut r = shared(7);
        let end = T0 + 30 * DAY_MS;
        r.trial_started = Some(T0);
        r.subscription = Some(paid(5, end));
        let st = r.standing(&cfg, false, T0 + 20 * DAY_MS);
        assert_eq!((st.state, st.places), (PlanState::Paid, Some(5)));
        // the oldest five; the owner chooses others by stopping some
        assert_eq!(on(&r, &st, 7), vec![1, 2, 3, 4, 5]);
        r.places.get_mut(&w(1)).unwrap().off = true;
        r.places.get_mut(&w(2)).unwrap().off = true;
        assert_eq!(on(&r, &st, 7), vec![3, 4, 5, 6, 7]);
        // a stopped one takes no place, and does not start again by itself
        assert_eq!(
            r.reserve(&cfg, false, &w(1), T0 + 20 * DAY_MS),
            Err(no_place::STOPPED)
        );
        assert_eq!(
            r.reserve(&cfg, false, &w(8), T0 + 20 * DAY_MS),
            Err(no_place::PLAN_FULL)
        );
        // no news of the next period for a day, then it is over
        assert_eq!(r.standing(&cfg, false, end + 1).state, PlanState::Paid);
        let st = r.standing(&cfg, false, end + NEWS_MS);
        assert_eq!((st.state, st.places), (PlanState::Over, Some(0)));
        assert!(on(&r, &st, 7).is_empty());
        assert_eq!(
            r.reserve(&cfg, false, &w(8), end + NEWS_MS),
            Err(no_place::UNPAID)
        );
        // a failed charge: seven days
        let s = r.subscription.as_mut().unwrap();
        s.status = SubscriptionStatus::PastDue;
        s.past_due_since = Some(end);
        assert_eq!(
            r.standing(&cfg, false, end + GRACE_MS - 1).state,
            PlanState::PastDue
        );
        assert_eq!(r.standing(&cfg, false, end + GRACE_MS).state, PlanState::Over);
        // it ended in the trial: the trial goes on
        r.subscription.as_mut().unwrap().status = SubscriptionStatus::Ended;
        assert_eq!(r.standing(&cfg, false, T0 + DAY_MS).state, PlanState::Trial);
    }

    #[test]
    fn a_trial_is_once() {
        let cfg = PlanConfig::new(T0 - DAY_MS);
        let mut r = PlanRecord::default();
        r.set_shared(&cfg, &w(1), true, false, T0);
        assert_eq!(r.trial_started, Some(T0));
        // the place goes, the trial does not start over
        r.set_shared(&cfg, &w(1), false, false, T0 + DAY_MS);
        assert!(r.places.is_empty());
        r.set_shared(&cfg, &w(2), true, false, T0 + 2 * DAY_MS);
        assert_eq!(r.standing(&cfg, false, T0 + TRIAL_MS).state, PlanState::Over);
        // one shared and left before the plan started costs nothing
        let mut r = PlanRecord::default();
        r.set_shared(&cfg, &w(1), true, false, T0 - 5 * DAY_MS);
        r.set_shared(&cfg, &w(1), false, false, T0 - 4 * DAY_MS);
        assert_eq!(r.standing(&cfg, false, T0).state, PlanState::New);
    }

    #[test]
    fn a_reservation_runs_out() {
        let cfg = PlanConfig::new(T0);
        let mut r = PlanRecord::default();
        for i in 1..=3 {
            assert_eq!(r.reserve(&cfg, false, &w(i), T0), Ok(()));
        }
        assert_eq!(r.reserve(&cfg, false, &w(4), T0), Err(no_place::TRIAL_FULL));
        assert!(on(&r, &r.standing(&cfg, false, T0), 4).is_empty());
        // a report without members, from before the join, does not take it away
        r.set_shared(&cfg, &w(1), false, false, T0 + 1);
        assert_eq!(r.reserve(&cfg, false, &w(4), T0 + 1), Err(no_place::TRIAL_FULL));
        assert_eq!(r.reserve(&cfg, false, &w(4), T0 + RESERVE_MS), Ok(()));
        assert_eq!(r.places.len(), 1);
    }

    /// A storage where somebody else takes a place right before the first write.
    struct Race {
        inner: MemoryStorage,
        first: Mutex<Option<(String, String)>>,
    }
    impl Storage for Race {
        fn get(&self, k: &str) -> impl Future<Output = Result<Option<String>, StorageError>> + MaybeSend {
            self.inner.get(k)
        }
        fn put(
            &self,
            k: &str,
            v: String,
            e: Option<u64>,
        ) -> impl Future<Output = Result<(), StorageError>> + MaybeSend {
            self.inner.put(k, v, e)
        }
        fn put_if_absent(
            &self,
            k: &str,
            v: String,
            e: Option<u64>,
        ) -> impl Future<Output = Result<bool, StorageError>> + MaybeSend {
            self.inner.put_if_absent(k, v, e)
        }
        fn delete(&self, k: &str) -> impl Future<Output = Result<(), StorageError>> + MaybeSend {
            self.inner.delete(k)
        }
        fn add(&self, k: &str, by: u64) -> impl Future<Output = Result<u64, StorageError>> + MaybeSend {
            self.inner.add(k, by)
        }
        fn swap(
            &self,
            k: &str,
            old: Option<String>,
            v: String,
        ) -> impl Future<Output = Result<bool, StorageError>> + MaybeSend {
            if let Some((k, v)) = self.first.lock().unwrap().take() {
                block_on(self.inner.put(&k, v, None)).unwrap();
            }
            self.inner.swap(k, old, v)
        }
    }

    #[test]
    fn the_last_place_goes_to_one() {
        let cfg = PlanConfig::new(T0);
        let ann = u("dev:ann@example.com");
        let mut two = shared(2);
        two.trial_started = Some(T0);
        let mut three = two.clone();
        three.reserve(&cfg, false, &w(3), T0 + 9).unwrap();
        let s = Race {
            inner: MemoryStorage::without_expiry(),
            first: Mutex::new(Some((
                plan_key(&plan_id(&ann)),
                serde_json::to_string(&three).unwrap(),
            ))),
        };
        block_on(s.inner.put(
            &plan_key(&plan_id(&ann)),
            serde_json::to_string(&two).unwrap(),
            None,
        ))
        .unwrap();
        let got = block_on(reserve(&s, &cfg, &ann, &w(4), T0 + 9)).unwrap();
        assert_eq!(got, Err(no_place::TRIAL_FULL));
    }

    /// Two reports at once: whichever is the older, the place follows the list that stays.
    #[test]
    fn a_place_follows_the_newest_list() {
        let cfg = PlanConfig::new(T0);
        let (ann, bob) = (u("dev:ann@example.com"), u("dev:bob@example.com"));
        let who = vec![member_hash(&w(1), &bob)];
        let rep = |version, members: &[String]| MembersReport {
            workspace_id: w(1),
            version,
            members: members.to_vec(),
            ended: false,
        };
        for (known, late, newer) in [(&[][..], &who[..], &[][..]), (&who, &[], &who)] {
            let s = Race {
                inner: MemoryStorage::without_expiry(),
                first: Mutex::new(None),
            };
            block_on(report(&s, &cfg, &ann, T0, &rep(4, known), T0)).unwrap();
            let newest = MembersRecord {
                version: 6,
                members: newer.to_vec(),
                ended: false,
            };
            *s.first.lock().unwrap() = Some((members_key(&w(1)), serde_json::to_string(&newest).unwrap()));
            assert_eq!(
                block_on(report(&s, &cfg, &ann, T0, &rep(5, late), T0)).unwrap(),
                None
            );
            let p = block_on(view(&s, Some(&cfg), &ann, T0)).unwrap();
            assert_eq!(p.shared.len(), newer.len(), "{p:?}");
        }
    }

    #[test]
    fn a_workspace_deleted_while_there_is_no_plan_takes_no_place_later() {
        let cfg = PlanConfig::new(T0);
        let (ann, bob) = (u("dev:ann@example.com"), u("dev:bob@example.com"));
        let s = MemoryStorage::without_expiry();
        block_on(forget(&s, &ann, &w(1))).unwrap();
        assert!(
            s.keys().is_empty(),
            "it keeps nothing of a workspace it never had"
        );
        let rep = |version| MembersReport {
            workspace_id: w(1),
            version,
            members: vec![member_hash(&w(1), &bob)],
            ended: false,
        };
        block_on(report(&s, &cfg, &ann, T0, &rep(1), T0)).unwrap();
        block_on(forget(&s, &ann, &w(1))).unwrap();
        let p = block_on(view(&s, Some(&cfg), &ann, T0)).unwrap();
        assert!(p.shared.is_empty(), "{p:?}");
        let left = block_on(s.get(&members_key(&w(1)))).unwrap().unwrap();
        assert!(!left.contains(&member_hash(&w(1), &bob)), "{left}");
        // a report from before it was deleted comes too late
        assert_eq!(block_on(report(&s, &cfg, &ann, T0, &rep(2), T0)).unwrap(), None);
    }

    #[test]
    fn whoever_is_in_the_room_when_it_changes() {
        let cfg = PlanConfig::new(T0);
        let (ann, bob) = (u("dev:ann@example.com"), u("dev:bob@example.com"));
        let s = MemoryStorage::without_expiry();
        let rep = |version, who: &[&UserId]| MembersReport {
            workspace_id: w(1),
            version,
            members: who.iter().map(|x| member_hash(&w(1), x)).collect(),
            ended: false,
        };
        block_on(report(&s, &cfg, &ann, T0, &rep(1, &[&bob]), T0)).unwrap();
        let ask = |a: &Access, now| {
            let at = Attachment {
                conn: 1,
                user: bob.clone(),
                machine: smurg_proto::ids::MachineId::from_bytes([1; 16]),
                owner: false,
                access: a.clone(),
            };
            block_on(recheck(&s, Some(&cfg), w(1), &ann, &[at], now)).unwrap()[0]
                .1
                .clone()
        };
        let code = |a: Access| match a {
            Access::Refused { code, .. } => code,
            _ => 0,
        };
        let here = Access::Member { until: Some(T0) };
        assert_eq!(
            ask(&here, T0 + 1),
            Access::Member {
                until: Some(T0 + 1 + ASK_AGAIN_MS)
            }
        );
        // never past the end of the trial
        assert_eq!(
            ask(&here, T0 + TRIAL_MS - 5),
            Access::Member {
                until: Some(T0 + TRIAL_MS)
            }
        );
        assert_eq!(code(ask(&here, T0 + TRIAL_MS)), BYE_SHARING_STOPPED);
        // a join goes on undisturbed when it worked, and ends in time
        let join = Access::Joining {
            until: T0 + 50,
            left: 7,
        };
        assert_eq!(ask(&join, T0 + 49), join);
        assert_eq!(code(ask(&join, T0 + 50)), BYE_NOT_A_MEMBER);
        // removed
        block_on(report(&s, &cfg, &ann, T0, &rep(2, &[]), T0 + 9)).unwrap();
        assert_eq!(code(ask(&here, T0 + 10)), BYE_NOT_A_MEMBER);
    }
}
