//! Invites, joins and removals (section 4).
//!
//! - `invite.create|list|revoke` on the owner's machine; `invites.json` keeps `{invite_id, psk,
//!   created_at, expires_at, uses_left}`, never the secret.
//! - The owner's side of a join: the joiner's first frame names the invite id, so the owner picks the
//!   psk before the `XXpsk3` handshake (an unknown or expired invite gets a random psk: the handshake
//!   then fails exactly like a wrong one). Inside the channel the `JoinRequest`'s identity token is
//!   verified against the relay's JWKS (signature, issuer, audience, expiry, `mk` = the handshake key's
//!   machine id) and the request is checked against the invite and the roster without changing
//!   anything ([`Daemon::accept_join`]); the answer is a `JoinOffer`. Only the joiner's `JoinConfirm`
//!   commits ([`Daemon::commit_join`]): the checks run again on the state as it is then, an invite use
//!   is spent and roster version+1 is signed (or the inbox item of a machine that waits for approval
//!   is made). Every refusal is the same answer.
//! - The joiner's side (`join`): an identity token, the room, an owner machine (`owner: true`), the
//!   handshake with the invite's psk, the checks of the `JoinOffer` (the key fingerprint against the
//!   link, the roster against that key, the answering machine being the owner's) before it confirms,
//!   then the checks of `JoinAccepted` (the same key, this machine and the owner's machine in the new
//!   roster) before the key is pinned.
//! - `member.remove` and `machine.remove`: a roster without them; every machine drops their channels.

use crate::error::{ApiError, ApiResult};
use crate::net;
use crate::state::{StoredKind, WorkspaceMeta, Ws, WsFiles, json_bytes};
use crate::{Daemon, Save, util};
use futures_util::{SinkExt, StreamExt};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{InviteId, MachineId, UserId, WorkspaceId};
use smurg_proto::invite::{Invite, InviteRecord};
use smurg_proto::local::{
    CodeResult, INVITE_MAX_DAYS, INVITE_MAX_USES, InviteCreateParams, InviteCreateResult, InviteListResult,
    InviteView, JoinParams, JoinPending, JoinStartParams, JoinStartResult, MembersResult, OwnPolicy,
    WorkspaceResult,
};
use smurg_proto::noise::{Handshake, Side};
use smurg_proto::peer::{JoinAccepted, JoinOffer, JoinRequest, PeerMsg, Wire};
use smurg_proto::relay::{
    CodeCreateRequest, CodeCreateResponse, CodeLookupResponse, CodeRemoveRequest, IdentityClaims, RelayMsg,
    decode_frame, encode_frame, identity_audience, paths,
};
use smurg_proto::roster::{Machine, Member, MemberRole, Roster, SignedRoster, browser_name};
use smurg_proto::types::{validate_member_name, validate_name};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

/// The one answer to every refused join: it does not say which check failed.
pub(crate) const REFUSED: &str = "the invite was refused";

/// The most invites kept per workspace.
const MAX_INVITES: usize = 100;
/// The most machine joins waiting for the owner's approval per workspace.
const MAX_PENDING_JOINS: usize = 8;
/// The most join attempts per workspace that were offered and wait for the joiner's confirmation at
/// once: someone who holds a valid invite secret but never confirms holds at most this many.
const MAX_UNCONFIRMED_JOINS: usize = 8;
/// How long the owner's machine waits for the joiner's `JoinConfirm` after its `JoinOffer`.
pub(crate) const JOIN_CONFIRM_WAIT: Duration = Duration::from_secs(15);

/// The number of offered, unconfirmed joins per workspace on this machine.
#[derive(Default, Clone)]
pub(crate) struct JoinOffers(Arc<Mutex<HashMap<WorkspaceId, usize>>>);

impl JoinOffers {
    /// A place for one more unconfirmed join of `ws`, or `None` when all are taken.
    fn take(&self, ws: WorkspaceId) -> Option<OfferSlot> {
        let mut m = crate::lock(&self.0);
        let n = m.entry(ws).or_insert(0);
        if *n >= MAX_UNCONFIRMED_JOINS {
            return None;
        }
        *n += 1;
        Some(OfferSlot {
            offers: self.clone(),
            ws,
        })
    }
}

/// One unconfirmed join's place; given back when it is dropped (confirmed, declined, timed out or
/// the channel closed).
pub(crate) struct OfferSlot {
    offers: JoinOffers,
    ws: WorkspaceId,
}

impl Drop for OfferSlot {
    fn drop(&mut self) {
        let mut m = crate::lock(&self.offers.0);
        if let Some(n) = m.get_mut(&self.ws) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                m.remove(&self.ws);
            }
        }
    }
}

/// A join the owner's machine offered and would make once the joiner confirms. It holds what was
/// verified (the identity token's claims), so the confirmation only checks the state again.
pub(crate) struct JoinPlan {
    invite: InviteId,
    key: [u8; 32],
    user_id: UserId,
    name: String,
    email: String,
    machine_name: String,
    /// The owner's plan has no place for this person: they wait in the inbox, whatever the invite says.
    held: bool,
    _slot: OfferSlot,
}

/// What the owner's machine answers a join request (before the confirmation).
pub(crate) enum OfferAnswer {
    /// The request is valid: the offer for the joiner to check, and the plan to commit on its
    /// confirmation.
    Offer(JoinOffer, Box<JoinPlan>),
    /// Refused (the one generic answer).
    Refused,
}

/// The most browsers of one account in a roster: one more takes the place of the oldest.
const MAX_BROWSERS_PER_MEMBER: usize = 10;

/// What the owner's machine answers a confirmed join.
pub(crate) enum JoinAnswer {
    /// The machine is in the roster.
    Accepted(JoinAccepted),
    /// The machine's account is already a member: the owner must allow it first.
    Pending(String),
    /// Refused (the one generic answer).
    Refused,
}

/// What [`Daemon::decide_join`] found (and, when committing, did).
enum Decision {
    /// The machine is (now) in the roster; `changed` when this decision signed a new roster.
    Accepted { changed: bool },
    /// The machine waits for the owner's approval in the inbox.
    Pending(String),
}

/// What one join attempt gave the joiner.
enum Attempt {
    Accepted(JoinAccepted, [u8; 32]),
    Pending(Waiting),
}

/// The owner's machine must allow this one first: what it said, and the names from the roster it
/// offered (checked against the link and the answering machine's key).
struct Waiting {
    /// The owner's machine's message.
    message: String,
    /// The workspace's name.
    workspace: String,
    /// The name of the owner's machine that answered.
    machine: String,
}

/// `join.start` keeps trying every `join_retry` for this long, then every [`JOIN_SLOW_RETRY`].
const JOIN_FAST_FOR: Duration = Duration::from_secs(600);
/// The pause between two join attempts after [`JOIN_FAST_FOR`].
const JOIN_SLOW_RETRY: Duration = Duration::from_secs(60);
/// `join.start` gives up after this long.
const JOIN_GIVE_UP: Duration = Duration::from_secs(24 * 3600);
/// How long a join that gave up stays in `status.joins` (unless a workspace comes first).
const JOIN_ENDED_SHOWN: Duration = Duration::from_secs(600);

/// The longest a second `join.start` waits for the outcome of the first one's attempt.
const JOIN_ATTEMPT: Duration = Duration::from_secs(60);

/// What the first attempt of a `join.start` answered (a second start that came meanwhile answers
/// the same).
type FirstAttempt = tokio::sync::watch::Receiver<Option<ApiResult<JoinStartResult>>>;

/// A join of `join.start`, in memory.
pub(crate) struct JoinEntry {
    /// What `status.joins` shows.
    pub view: JoinPending,
    /// When it gave up (`view.waiting` is then false).
    pub ended: Option<Instant>,
    /// While the first attempt runs: its outcome, once there.
    first: Option<FirstAttempt>,
}

/// Refuses a folder that a waiting join in `joins` reserved (the folder, one inside it, or one
/// holding it), apart from the join of `except`.
fn reserved_in(
    joins: &BTreeMap<WorkspaceId, JoinEntry>,
    folder: &std::path::Path,
    except: Option<&WorkspaceId>,
) -> ApiResult<()> {
    for j in joins
        .values()
        .map(|j| &j.view)
        .filter(|j| j.waiting && Some(&j.workspace) != except)
    {
        let f = std::path::Path::new(&j.folder);
        if folder == f || folder.starts_with(f) || f.starts_with(folder) {
            return Err(ApiError::conflict(format!(
                "the folder {} is reserved for joining {}",
                f.display(),
                j.name
            )));
        }
    }
    Ok(())
}

/// The refusal of a second join of a workspace into another folder than the join that waits. Only a
/// daemon restart drops a waiting join, and `smurg stop` ends every session smurg started. An agent
/// and a person in their own terminal both read it, so it does not say "your user"; the guide tells an
/// agent to run `smurg stop` only on its user's word.
fn already_waits(folder: &str) -> ApiError {
    ApiError::conflict(format!(
        "a join of this workspace already waits, into {folder}: wait for it. To start over, run smurg stop first (it ends every session smurg started), then join again"
    ))
}

/// Refuses a second join of a workspace whose join waits into `waiting`, when `asked` is another
/// folder (an `asked` that does not exist is another folder too).
async fn same_folder(asked: &str, waiting: &str) -> ApiResult<()> {
    match check_folder(asked).await {
        Ok(f) if f.to_string_lossy() == waiting => Ok(()),
        _ => Err(already_waits(waiting)),
    }
}

/// What a second `join.start` answers while a join waits: the outcome of the first one's attempt
/// when it is still running (waited for at most [`JOIN_ATTEMPT`]), else that the join waits.
async fn second_start(first: Option<FirstAttempt>) -> ApiResult<JoinStartResult> {
    let waiting = JoinStartResult {
        joined: false,
        workspace: None,
    };
    let Some(mut rx) = first else {
        return Ok(waiting);
    };
    match tokio::time::timeout(JOIN_ATTEMPT, rx.wait_for(Option::is_some)).await {
        Ok(Ok(v)) => v.clone().unwrap_or(Ok(waiting)),
        _ => Ok(waiting),
    }
}

/// What the checks of a join found: the link, the folder (canonical) and the machine name.
#[derive(Clone)]
struct JoinPrep {
    invite: Invite,
    folder: std::path::PathBuf,
    machine_name: String,
}

/// What one round in the room gave.
enum JoinStep {
    Accepted(JoinAccepted, [u8; 32]),
    Pending(Waiting),
}

/// A member name that no other member has: `name`, else `name (2)`, `name (3)`, ...
pub(crate) fn unique_member_name(r: &Roster, name: &str) -> String {
    if r.members_named(name).next().is_none() {
        return name.to_string();
    }
    let base: String = name.chars().take(100).collect();
    (2..)
        .map(|n| format!("{base} ({n})"))
        .find(|c| r.members_named(c).next().is_none())
        .unwrap_or_else(|| base.clone())
}

/// The name an account gets as a member: its own when it can be one, else the start of its email.
fn wanted_member_name(name: &str, email: &str) -> String {
    if validate_member_name(name).is_ok() {
        name.to_string()
    } else {
        util::sanitize_name(email.split('@').next().unwrap_or(""), "member")
    }
}

/// A machine name that no other machine of the roster has.
fn unique_machine_name(r: &Roster, wanted: &str) -> String {
    let base = if validate_name(wanted).is_ok() {
        wanted.to_string()
    } else {
        util::sanitize_name(wanted, "machine")
    };
    let mut name = base.clone();
    let mut n = 2;
    while r.machine_by_name(&name).is_some() {
        name = util::sanitize_name(&format!("{}-{n}", &base[..base.len().min(56)]), "machine");
        n += 1;
    }
    name
}

impl Daemon {
    fn owned_ws<'a>(&self, st: &'a mut crate::State, ws: &WorkspaceId) -> ApiResult<&'a mut Ws> {
        let w = st
            .workspaces
            .get_mut(ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        if w.key.is_none() {
            return Err(ApiError::forbidden(
                "only the owner's machine (the one that created the workspace) can do this",
            ));
        }
        Ok(w)
    }

    /// `invite.create`.
    pub(crate) fn invite_create(
        &self,
        ws: WorkspaceId,
        p: InviteCreateParams,
    ) -> ApiResult<InviteCreateResult> {
        let (c, _) = self.credentials()?;
        let uses = p.uses.unwrap_or(1);
        let days = p.days.unwrap_or(7);
        if !(1..=INVITE_MAX_USES).contains(&uses) || !(1..=INVITE_MAX_DAYS).contains(&days) {
            return Err(ApiError::bad(format!(
                "--uses is 1 to {INVITE_MAX_USES} and --days is 1 to {INVITE_MAX_DAYS}"
            )));
        }
        let mut st = self.state();
        let w = self.owned_ws(&mut st, &ws)?;
        let now = util::now_ms();
        w.invites.retain(|i| i.unexpired(now));
        if w.invites.len() >= MAX_INVITES {
            return Err(ApiError::conflict("too many open invites: revoke some first"));
        }
        let invite = Invite::generate(&c.account.relay, ws, &w.verify_key)?;
        let expires_at = now + u64::from(days) * 24 * 3600 * 1000;
        w.invites.push(InviteRecord::new(&invite, now, expires_at, uses));
        self.save(w, Save::Invites);
        Ok(InviteCreateResult {
            link: invite.to_link(),
            app_link: invite.to_app_link(),
            invite_id: invite.invite_id(),
            expires_at,
            uses,
        })
    }

    /// `invite.list`.
    pub(crate) fn invite_list(&self, ws: WorkspaceId) -> ApiResult<InviteListResult> {
        let mut st = self.state();
        let w = self.owned_ws(&mut st, &ws)?;
        let now = util::now_ms();
        let mut invites: Vec<InviteView> = w
            .invites
            .iter()
            // The invite of the workspace's code is shown as the code (`code.get`).
            .filter(|i| !i.asks())
            .map(|i| InviteView {
                invite_id: i.invite_id,
                created_at: i.created_at,
                expires_at: i.expires_at,
                uses_left: i.uses_left,
                spent: !i.usable(now),
            })
            .collect();
        invites.sort_by_key(|i| std::cmp::Reverse(i.created_at));
        Ok(InviteListResult { invites })
    }

    /// `invite.revoke`.
    pub(crate) fn invite_revoke(&self, ws: WorkspaceId, id: InviteId) -> ApiResult<()> {
        let mut st = self.state();
        let w = self.owned_ws(&mut st, &ws)?;
        let before = w.invites.len();
        w.invites.retain(|i| i.invite_id != id);
        if w.invites.len() == before {
            return Err(ApiError::not_found(format!("no invite {id}")));
        }
        self.save(w, Save::Invites);
        Ok(())
    }

    /// `code.get`: the workspace's code, if it has one.
    pub(crate) fn code_get(&self, ws: WorkspaceId) -> ApiResult<CodeResult> {
        let mut st = self.state();
        let w = self.owned_ws(&mut st, &ws)?;
        Ok(CodeResult {
            workspace: ws,
            code: w.invites.iter().find_map(|i| i.code.clone()),
            page: w.invites.iter().find_map(|i| i.page.clone()),
        })
    }

    /// `code.new`: a new invite that asks the owner about every new member, registered at the relay
    /// under a short code. The code the workspace had stops working. The relay keeps the invite's link,
    /// so it could knock at this workspace like everyone who has the code; only the owner lets in.
    pub(crate) async fn code_new(&self, ws: WorkspaceId) -> ApiResult<CodeResult> {
        let (c, o) = self.credentials()?;
        let invite = {
            let mut st = self.state();
            let w = self.owned_ws(&mut st, &ws)?;
            Invite::generate(&c.account.relay, ws, &w.verify_key)?
        };
        let r: CodeCreateResponse = net::post_json(
            &o,
            paths::CODES,
            Some(&c.session_token),
            &CodeCreateRequest {
                link: invite.to_link(),
            },
        )
        .await?;
        {
            let mut st = self.state();
            let w = self.owned_ws(&mut st, &ws)?;
            self.drop_code(w);
            w.invites
                .push(InviteRecord::of_code(&invite, util::now_ms(), r.code, r.page));
            self.save(w, Save::Invites);
        }
        self.code_get(ws)
    }

    /// `code.off`: nobody joins with the workspace's code any more.
    pub(crate) async fn code_off(&self, ws: WorkspaceId) -> ApiResult<CodeResult> {
        {
            let mut st = self.state();
            let w = self.owned_ws(&mut st, &ws)?;
            self.drop_code(w);
            self.save(w, Save::Invites);
        }
        // The invite is gone here, so the code admits nobody whatever the relay still answers.
        let (c, o) = self.credentials()?;
        let _: serde_json::Value = net::post_json(
            &o,
            paths::CODES_REMOVE,
            Some(&c.session_token),
            &CodeRemoveRequest { workspace_id: ws },
        )
        .await?;
        self.code_get(ws)
    }

    /// Drops the invite of the workspace's code, and the people who wait with it.
    fn drop_code(&self, w: &mut Ws) {
        let Some(old) = w.invites.iter().find(|i| i.asks()).map(|i| i.invite_id) else {
            return;
        };
        w.invites.retain(|i| !i.asks());
        let before = w.inbox.len();
        w.inbox.retain(|i| {
            !matches!(&i.item, StoredKind::MachineJoin { invite, new_member: true, .. } if *invite == old)
        });
        if w.inbox.len() != before {
            self.save(w, Save::Inbox);
            self.publish_inbox(w);
        }
    }

    /// What `join` and `join.start` were given: an invite link as it is, else a workspace's code or id,
    /// which the relay turns into the link.
    pub(crate) async fn join_link(&self, given: &str) -> ApiResult<String> {
        let given = given.trim();
        if given.contains('/') {
            return Ok(given.to_string());
        }
        if given.is_empty()
            || !given
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_ ".contains(&b))
        {
            return Err(ApiError::bad("give an invite link, or a workspace's code or id"));
        }
        let (c, o) = self.credentials()?;
        let path = format!("{}{}", paths::CODES_PREFIX, given.replace(' ', ""));
        let r: CodeLookupResponse = net::get_json_as(&o, &path, Some(&c.session_token)).await?;
        Ok(r.link)
    }

    /// The psk for a joiner's handshake: the invite's when it is known, not expired and not used up,
    /// otherwise a random one (so the handshake fails the same way as with a wrong psk). A spent,
    /// expired or revoked invite is never accepted for anything; the one exception is the machine the
    /// invite brought in (`peer`, the relay's sender of the frames, which the handshake key must match),
    /// which may run the join again to get the roster whose answer it lost.
    pub(crate) fn join_psk(&self, ws: &WorkspaceId, id: &InviteId, peer: &MachineId) -> [u8; 32] {
        let now = util::now_ms();
        let found = self.state().workspaces.get(ws).and_then(|w| {
            w.key.as_ref()?;
            w.invites
                .iter()
                .find(|i| &i.invite_id == id && i.usable_by(now, peer))
                .map(|i| i.psk)
        });
        found.unwrap_or_else(|| {
            let mut b = [0u8; 32];
            if getrandom::fill(&mut b).is_err() {
                // Without randomness no psk can match a real invite either: a fixed value that no
                // derivation produces in practice still fails the handshake.
                b = [0x5a; 32];
            }
            b
        })
    }

    /// The owner's side of a join, after the `XXpsk3` handshake with the psk of `invite`: checks the
    /// request and answers with an offer. Nothing is changed here; [`Daemon::commit_join`] does that
    /// when the joiner confirms.
    pub(crate) async fn accept_join(
        &self,
        ws: &WorkspaceId,
        key: &[u8; 32],
        invite: &InviteId,
        req: JoinRequest,
    ) -> OfferAnswer {
        match self.check_join(ws, key, invite, req).await {
            Ok((offer, plan)) => OfferAnswer::Offer(offer, Box::new(plan)),
            Err(e) => {
                eprintln!("smurg daemon: refused a join to {ws}: {e}");
                OfferAnswer::Refused
            }
        }
    }

    async fn check_join(
        &self,
        ws: &WorkspaceId,
        key: &[u8; 32],
        invite: &InviteId,
        req: JoinRequest,
    ) -> ApiResult<(JoinOffer, JoinPlan)> {
        if &req.invite_id != invite {
            return Err(ApiError::bad(
                "the request names another invite than the handshake",
            ));
        }
        let (_, o) = self.credentials()?;
        let claims: IdentityClaims = self
            .verify_relay_token(&o, &req.identity_token, &identity_audience(ws))
            .await?;
        if claims.iss != o.origin {
            return Err(ApiError::new(
                ErrorCode::TokenInvalid,
                "the token's issuer is not this relay",
            ));
        }
        let machine_id = MachineId::from_noise_key(key);
        if claims.mk != machine_id {
            return Err(ApiError::new(
                ErrorCode::TokenInvalid,
                "the token is for another machine",
            ));
        }
        let slot = self
            .join_offers
            .take(*ws)
            .ok_or_else(|| ApiError::conflict("too many joins wait for their confirmation"))?;
        let plan = JoinPlan {
            invite: *invite,
            key: *key,
            user_id: claims.sub,
            name: claims.name,
            email: claims.email,
            machine_name: req.machine_name,
            held: false,
            _slot: slot,
        };
        let mut st = self.state();
        let w = self.owned_ws(&mut st, ws)?;
        // The same checks as the commit, without changing anything.
        self.decide_join(w, &plan, false)?;
        let offer = JoinOffer {
            verify_key: w.verify_key.to_bytes(),
            roster: w.signed.clone(),
        };
        Ok((offer, plan))
    }

    /// The joiner confirmed the offer of `plan`: the checks run again on the state as it is now and,
    /// when they pass, the join is made (an invite use spent and the roster signed, or the inbox item
    /// of a machine that waits for approval).
    pub(crate) async fn commit_join(&self, ws: &WorkspaceId, plan: &mut JoinPlan) -> JoinAnswer {
        // The relay is asked for a place before somebody new is let in. Whoever waits for the owner
        // anyway needs none yet.
        let new = {
            let mut st = self.state();
            self.owned_ws(&mut st, ws).is_ok_and(|w| {
                crate::plan::comes_new(w, &plan.user_id)
                    && w.invites.iter().any(|i| i.invite_id == plan.invite && !i.asks())
            })
        };
        if new && let Err(e) = self.ask_place(ws).await {
            eprintln!("smurg daemon: a person who joins {ws} waits: {e}");
            plan.held = true;
        }
        let decided = {
            let mut st = self.state();
            self.owned_ws(&mut st, ws).and_then(|w| {
                let d = self.decide_join(w, plan, true)?;
                Ok((d, w.verify_key.to_bytes(), w.signed.clone()))
            })
        };
        match decided {
            Ok((Decision::Accepted { changed }, verify_key, roster)) => {
                if changed {
                    self.publish_roster(ws);
                }
                // Before they hear that they are in: the relay lets in whom it knows. Also when they were
                // let in a moment ago, in the inbox: that report may still be on its way.
                self.members_now(ws).await;
                JoinAnswer::Accepted(JoinAccepted { verify_key, roster })
            }
            Ok((Decision::Pending(m), _, _)) => JoinAnswer::Pending(m),
            Err(e) => {
                eprintln!("smurg daemon: refused a confirmed join to {ws}: {e}");
                JoinAnswer::Refused
            }
        }
    }

    /// The owner's decision on a join. With `commit` false it only checks (for the offer); with
    /// `commit` true it also makes the change. Both see the same rules:
    /// - the invite must be known and unexpired, and usable, except for the machine it already
    ///   brought in (a retry after a lost answer, which gets the roster again and spends nothing);
    /// - a removed machine key is refused until the owner forgives it;
    /// - a machine of an account that is already a member waits for the owner's approval, but a browser
    ///   of it comes in at once while the owner's own computers come in by their login;
    /// - a new member takes one use of the invite.
    fn decide_join(&self, w: &mut Ws, p: &JoinPlan, commit: bool) -> ApiResult<Decision> {
        let now = util::now_ms();
        let machine_id = MachineId::from_noise_key(&p.key);
        let Some(idx) = w
            .invites
            .iter()
            .position(|i| i.invite_id == p.invite && i.usable_by(now, &machine_id))
        else {
            return Err(ApiError::new(
                ErrorCode::InvalidInvite,
                "unknown, expired, used-up or revoked invite",
            ));
        };
        if w.roster.is_removed(&machine_id) {
            return Err(ApiError::new(
                ErrorCode::InvalidInvite,
                "the owner removed this machine; it joins again only after `smurg machine forgive`",
            ));
        }
        if let Some(m) = w.roster.machine(&machine_id) {
            if m.user_id == p.user_id && m.noise_key == p.key {
                // A retry after a lost answer, or after the owner allowed it: the roster again, and
                // the invite remembers the machine so that a later retry works once it is used up.
                if commit && !w.invites[idx].used_by.contains(&machine_id) {
                    w.invites[idx].note_used_by(machine_id);
                    self.save(w, Save::Invites);
                }
                return Ok(Decision::Accepted { changed: false });
            }
            return Err(ApiError::conflict(
                "the machine is in the roster under another account",
            ));
        }
        // Anything that is not a retry needs an invite that still has uses.
        if !w.invites[idx].usable(now) {
            return Err(ApiError::new(ErrorCode::InvalidInvite, "the invite is used up"));
        }
        let member = w.roster.member(&p.user_id).is_some();
        let browser = p.machine_name == browser_name(&machine_id);
        if member && browser && self.settings().own_computers == OwnPolicy::Allow {
            // People are let in, not browsers: the account was allowed before, so each browser it logs
            // in with comes in without a question, and takes no use of the invite. Only the relay says
            // whose login it is, so an owner who does not trust a login alone for their own computers
            // (`own_computers` is `ask` or `off`) is asked about each browser, as about any machine.
            if commit {
                let mut r = w.roster.clone();
                let mut theirs: Vec<(u64, MachineId)> = r
                    .machines_of(&p.user_id)
                    .filter(|m| m.is_browser())
                    .map(|m| (m.added_at, m.machine_id))
                    .collect();
                theirs.sort_unstable();
                let over = (theirs.len() + 1).saturating_sub(MAX_BROWSERS_PER_MEMBER);
                for (_, old) in theirs.into_iter().take(over) {
                    r.machines.retain(|m| m.machine_id != old);
                }
                r.machines.push(Machine {
                    machine_id,
                    user_id: p.user_id.clone(),
                    name: unique_machine_name(&r, &p.machine_name),
                    noise_key: p.key,
                    added_at: now,
                });
                self.sign_new(w, r)?;
                w.invites[idx].note_used_by(machine_id);
                self.save(w, Save::Invites);
            }
            return Ok(Decision::Accepted { changed: commit });
        }
        if !member && w.invites[idx].denied.contains(&p.user_id) {
            return Err(ApiError::new(
                ErrorCode::InvalidInvite,
                "the owner refused this account at this code",
            ));
        }
        if member || w.invites[idx].asks() || p.held {
            // A machine for an account that is already a member (the owner's own too) is never
            // added by the join alone: the owner allows it in the inbox first. So does a new member
            // who came with the workspace's code.
            let waiting = w.inbox.iter().any(|i| {
                matches!(&i.item, StoredKind::MachineJoin { noise_key, user_id, .. }
                    if user_id == &p.user_id && (noise_key == &p.key || !member))
            });
            // (One question per new person, however many keys they come with: the others are in by
            // their next try once the person is a member, and nobody fills the places alone.)
            if !waiting {
                let pending = w
                    .inbox
                    .iter()
                    .filter(|i| matches!(i.item, StoredKind::MachineJoin { .. }))
                    .count();
                if pending >= MAX_PENDING_JOINS {
                    return Err(ApiError::conflict("too many machine joins wait for approval"));
                }
                if commit {
                    let name = if member {
                        w.member_name(&p.user_id)
                    } else {
                        wanted_member_name(&p.name, &p.email)
                    };
                    w.push_item(StoredKind::MachineJoin {
                        user_id: p.user_id.clone(),
                        name,
                        email: p.email.clone(),
                        noise_key: p.key,
                        machine_name: p.machine_name.chars().take(64).collect(),
                        invite: p.invite,
                        new_member: !member,
                    });
                    self.save(w, Save::Inbox);
                    self.publish_inbox(w);
                }
            }
            if !member {
                return Ok(Decision::Pending(
                    "the owner of the workspace was asked to let you in".into(),
                ));
            }
            return Ok(Decision::Pending(format!(
                "the account {} is already a member: this machine ({}) joins when the owner allows it (smurg inbox on the owner's machine)",
                p.email,
                machine_id.to_string().get(..16).unwrap_or_default()
            )));
        }
        if !commit {
            return Ok(Decision::Accepted { changed: false });
        }
        let mut r: Roster = w.roster.clone();
        let wanted = wanted_member_name(&p.name, &p.email);
        r.members.push(Member {
            user_id: p.user_id.clone(),
            name: unique_member_name(&r, &wanted),
            email: p.email.clone(),
            role: MemberRole::Member,
        });
        let name = unique_machine_name(&r, &p.machine_name);
        r.machines.push(Machine {
            machine_id,
            user_id: p.user_id.clone(),
            name,
            noise_key: p.key,
            added_at: now,
        });
        self.sign_new(w, r)?;
        // They waited for a place before: that question is answered.
        let waited = w.inbox.len();
        w.inbox
            .retain(|i| !matches!(&i.item, StoredKind::MachineJoin { user_id, .. } if *user_id == p.user_id));
        if w.inbox.len() != waited {
            self.save(w, Save::Inbox);
            self.publish_inbox(w);
        }
        w.invites[idx].uses_left -= 1;
        w.invites[idx].note_used_by(machine_id);
        self.save(w, Save::Invites);
        Ok(Decision::Accepted { changed: true })
    }

    /// The owner's answer to a machine join waiting in the inbox: allowed, the machine is added (and
    /// its account, when it is new) and the roster signed (its next join attempt gets it); refused, its
    /// key is remembered as removed, or a new account is not asked about again.
    pub(crate) fn answer_join(&self, ws: WorkspaceId, item: StoredKind, allow: bool) -> ApiResult<()> {
        let StoredKind::MachineJoin {
            user_id,
            name,
            email,
            noise_key,
            machine_name,
            invite,
            new_member,
        } = item
        else {
            return Ok(());
        };
        let machine_id = MachineId::from_noise_key(&noise_key);
        {
            let mut st = self.state();
            let w = self.owned_ws(&mut st, &ws)?;
            let unknown = w.roster.member(&user_id).is_none();
            if unknown && !new_member {
                return Err(ApiError::conflict("that account is no longer a member"));
            }
            if w.roster.machine(&machine_id).is_some() {
                return Ok(());
            }
            if unknown && !allow {
                if let Some(i) = w.invites.iter_mut().find(|i| i.invite_id == invite) {
                    i.note_denied(&user_id);
                    self.save(w, Save::Invites);
                }
                return Ok(());
            }
            let mut r = w.roster.clone();
            if unknown {
                r.members.push(Member {
                    user_id: user_id.clone(),
                    name: unique_member_name(&r, &name),
                    email,
                    role: MemberRole::Member,
                });
                // Their other browsers that wait are let in by their next try.
                w.inbox.retain(|i| {
                    !matches!(&i.item, StoredKind::MachineJoin { user_id: u, new_member: true, .. } if *u == user_id)
                });
                self.save(w, Save::Inbox);
                self.publish_inbox(w);
            }
            let m = Machine {
                machine_id,
                user_id,
                name: unique_machine_name(&r, &machine_name),
                noise_key,
                added_at: util::now_ms(),
            };
            if allow {
                r.removed_keys.retain(|k| k.machine_id != machine_id);
                r.machines.push(m);
                // The machine's next join attempt may come after the invite is used up.
                if let Some(i) = w.invites.iter_mut().find(|i| i.invite_id == invite) {
                    i.note_used_by(machine_id);
                    self.save(w, Save::Invites);
                }
            } else {
                r.remember_removed(&m, util::now_ms());
            }
            self.sign_new(w, r)?;
        }
        self.publish_roster(&ws);
        self.roster_changed(&ws, &[]);
        Ok(())
    }

    /// The checks of `join` and `join.start` before the first attempt: the link, the relay, the folder
    /// (not a workspace's, not reserved by a waiting join other than one for `except`) and the machine
    /// name.
    async fn join_checks(&self, p: &JoinParams, except: Option<&WorkspaceId>) -> ApiResult<JoinPrep> {
        let invite = Invite::parse(&p.link)?;
        let ws = invite.workspace_id;
        let (_, o) = self.credentials()?;
        let link_origin = net::parse_origin(&invite.relay)?;
        if link_origin.origin != o.origin {
            return Err(ApiError::bad(format!(
                "the link is for the relay {}, but this machine is logged in at {}: log in there first",
                link_origin.origin, o.origin
            )));
        }
        if self.state().workspaces.contains_key(&ws) {
            return Err(ApiError::conflict("this machine is already in that workspace"));
        }
        let folder = check_folder(&p.folder).await?;
        if self.state().workspaces.values().any(|w| w.meta.folder == folder) {
            return Err(ApiError::conflict(format!(
                "{} is already a workspace's folder",
                folder.display()
            )));
        }
        self.check_reserved(&folder, except)?;
        let machine_name = p
            .machine_name
            .clone()
            .unwrap_or_else(|| self.machine_name().to_string());
        validate_name(&machine_name)
            .map_err(|_| ApiError::bad(format!("{machine_name:?} is not a valid machine name")))?;
        Ok(JoinPrep {
            invite,
            folder,
            machine_name,
        })
    }

    /// Refuses a folder that a waiting join reserved (the folder, one inside it, or one holding it),
    /// apart from the join of `except`.
    pub(crate) fn check_reserved(
        &self,
        folder: &std::path::Path,
        except: Option<&WorkspaceId>,
    ) -> ApiResult<()> {
        reserved_in(&crate::lock(&self.net.joins), folder, except)
    }

    /// The end of a join the owner's machine accepted: the roster checked, the workspace made, the room
    /// started.
    async fn join_finish(
        self: &Arc<Self>,
        prep: JoinPrep,
        o: &net::Origin,
        acc: JoinAccepted,
        owner_key: [u8; 32],
    ) -> ApiResult<smurg_proto::local::WorkspaceInfo> {
        let ws = prep.invite.workspace_id;
        let me = self.machine_id();
        let (vk, roster) = acc.check(&prep.invite)?;
        // This machine and the owner's machine (the one that answered) must be in the roster.
        let mine = roster
            .machine(&me)
            .is_some_and(|m| m.noise_key == self.keypair().public);
        let owner_ok = roster
            .machine_by_key(&owner_key)
            .zip(roster.owner())
            .is_some_and(|(m, o)| m.user_id == o.user_id);
        if !mine || !owner_ok {
            return Err(ApiError::new(
                ErrorCode::InvalidInvite,
                "the owner's answer does not list this machine",
            ));
        }
        let info = self
            .create_joined(ws, prep.folder, vk, roster, acc.roster, &o.origin)
            .await?;
        self.ensure_room(ws);
        Ok(info)
    }

    /// `join`: the joiner's side (the interface): waits up to `join_wait` for the owner's approval of a
    /// machine of an existing member.
    pub(crate) async fn join(self: &Arc<Self>, p: JoinParams) -> ApiResult<WorkspaceResult> {
        let prep = self.join_checks(&p, None).await?;
        let (c, o) = self.credentials()?;
        let wait_until = Instant::now() + self.cfg.timings.join_wait;
        let mut pending: Option<String> = None;
        let (acc, owner_key) = loop {
            match self.join_once(&c, &o, &prep.invite, &prep.machine_name).await {
                Ok(JoinStep::Accepted(a, k)) => break (a, k),
                Ok(JoinStep::Pending(w)) => pending = Some(w.message),
                // After a pending answer the owner's machine may close a quick retry: try again.
                Err(e) if pending.is_none() => return Err(e),
                Err(e) => eprintln!("smurg daemon: a join attempt failed while waiting for approval: {e}"),
            }
            if Instant::now() + self.cfg.timings.join_retry > wait_until {
                return Err(ApiError::new(
                    ErrorCode::Timeout,
                    format!(
                        "waiting for the owner's approval: {}. Not approved within {} s; run join again after the owner allowed it",
                        pending.unwrap_or_default(),
                        self.cfg.timings.join_wait.as_secs()
                    ),
                ));
            }
            tokio::time::sleep(self.cfg.timings.join_retry).await;
        };
        let info = self.join_finish(prep, &o, acc, owner_key).await?;
        Ok(WorkspaceResult { workspace: info })
    }

    /// `join.start`: one join attempt. When the owner's machine must allow this one first, the join
    /// waits in `status.joins` and the daemon keeps trying in the background (every `join_retry` for
    /// 10 minutes, then every minute, for at most a day); the answer comes at once. A second
    /// `join.start` for a join that waits starts no second loop. Memory only: a restart forgets it.
    pub(crate) async fn join_start(self: &Arc<Self>, p: JoinStartParams) -> ApiResult<JoinStartResult> {
        let p: JoinParams = p.into();
        let ws = Invite::parse(&p.link)?.workspace_id;
        // A join that waits already: a second start answers what the first attempt gave (once it
        // is known), and starts no second loop.
        let first = {
            let joins = crate::lock(&self.net.joins);
            joins
                .get(&ws)
                .filter(|j| j.view.waiting)
                .map(|j| (j.first.clone(), j.view.folder.clone()))
        };
        if let Some((first, folder)) = first {
            same_folder(&p.folder, &folder).await?;
            return second_start(first).await;
        }
        // A start of the same join that came first reserved the folder: that is checked below.
        let prep = self.join_checks(&p, Some(&ws)).await?;
        let entry = JoinPending {
            workspace: ws,
            name: ws.to_string(),
            machine: None,
            folder: prep.folder.to_string_lossy().into_owned(),
            since: util::now_ms(),
            waiting: true,
            error: None,
            last_error: None,
        };
        // Reserved from here on: a second start waits for this attempt's outcome, other joins and
        // creates keep off the folder. The reservation is checked again in the same section that
        // inserts the entry (another start may have reserved the folder since the checks).
        let (tx, rx) = tokio::sync::watch::channel(None);
        let came_first = {
            let mut joins = crate::lock(&self.net.joins);
            match joins.get(&ws).filter(|j| j.view.waiting) {
                Some(j) => {
                    if prep.folder.to_string_lossy() != j.view.folder {
                        return Err(already_waits(&j.view.folder));
                    }
                    Some(j.first.clone())
                }
                None => {
                    reserved_in(&joins, &prep.folder, Some(&ws))?;
                    joins.insert(
                        ws,
                        JoinEntry {
                            view: entry,
                            ended: None,
                            first: Some(rx),
                        },
                    );
                    None
                }
            }
        };
        if let Some(first) = came_first {
            return second_start(first).await;
        }
        let outcome = self.join_first(ws, prep).await;
        let _ = tx.send(Some(outcome.clone()));
        outcome
    }

    /// The first attempt of a `join.start` (bounded by [`JOIN_ATTEMPT`]): joined, or waiting with the
    /// retry loop started, or an error (the entry is then gone).
    async fn join_first(self: &Arc<Self>, ws: WorkspaceId, prep: JoinPrep) -> ApiResult<JoinStartResult> {
        let forget = |d: &Daemon| {
            crate::lock(&d.net.joins).remove(&ws);
        };
        let (c, o) = match self.credentials() {
            Ok(x) => x,
            Err(e) => {
                forget(self);
                return Err(e);
            }
        };
        let attempt = tokio::time::timeout(
            JOIN_ATTEMPT,
            self.join_once(&c, &o, &prep.invite, &prep.machine_name),
        )
        .await
        .unwrap_or_else(|_| {
            Err(ApiError::unavailable(
                "the join attempt did not end in time: try again",
            ))
        });
        match attempt {
            Ok(JoinStep::Accepted(a, k)) => {
                // The entry stays until the workspace is made, so that a second start meanwhile
                // waits for this outcome instead of using the link again.
                let info = self.join_finish(prep, &o, a, k).await;
                forget(self);
                let info = info?;
                Ok(JoinStartResult {
                    joined: true,
                    workspace: Some(info),
                })
            }
            Ok(JoinStep::Pending(w)) => {
                self.join_names(&ws, &w);
                if let Some(j) = crate::lock(&self.net.joins).get_mut(&ws) {
                    j.first = None;
                }
                let d = self.clone();
                tokio::spawn(async move { d.join_retry(prep).await });
                Ok(JoinStartResult {
                    joined: false,
                    workspace: None,
                })
            }
            Err(e) => {
                forget(self);
                Err(e)
            }
        }
    }

    /// The background part of `join.start`: tries again until the owner's machine accepts this one,
    /// a permanent error comes, a day has passed or the daemon stops.
    async fn join_retry(self: Arc<Self>, prep: JoinPrep) {
        let ws = prep.invite.workspace_id;
        let started = Instant::now();
        let mut stop = self.shutdown_rx();
        let mut refusals = 0u32;
        let give_up = |d: &Daemon, why: String| {
            if let Some(j) = crate::lock(&d.net.joins).get_mut(&ws) {
                j.view.waiting = false;
                j.view.error = Some(crate::peers::clip(&why));
                j.ended = Some(Instant::now());
            }
        };
        loop {
            let pause = if started.elapsed() < JOIN_FAST_FOR {
                self.cfg.timings.join_retry
            } else {
                JOIN_SLOW_RETRY
            };
            tokio::select! {
                _ = tokio::time::sleep(pause) => {}
                _ = stop.changed() => return,
            }
            if *stop.borrow() {
                return;
            }
            if started.elapsed() >= JOIN_GIVE_UP {
                give_up(
                    &self,
                    "the owner's machine did not allow this one within a day".into(),
                );
                return;
            }
            if self.state().workspaces.contains_key(&ws) {
                crate::lock(&self.net.joins).remove(&ws);
                return;
            }
            let (c, o) = match self.credentials() {
                Ok(x) => x,
                Err(e) => {
                    give_up(&self, e.message);
                    return;
                }
            };
            match self.join_once(&c, &o, &prep.invite, &prep.machine_name).await {
                Ok(JoinStep::Accepted(a, k)) => {
                    let r = self.join_finish(prep.clone(), &o, a, k).await;
                    match r {
                        Ok(_) => {
                            crate::lock(&self.net.joins).remove(&ws);
                            self.publish_roster(&ws);
                        }
                        Err(e) => give_up(&self, e.message),
                    }
                    return;
                }
                Ok(JoinStep::Pending(w)) => {
                    self.join_names(&ws, &w);
                    refusals = 0;
                }
                // The owner's machine may close a quick retry with the generic refusal: only a few
                // in a row mean that the link no longer works (or the owner denied this machine).
                Err(e) if e.code == ErrorCode::InvalidInvite => {
                    // An owner's machine answered: no error of an earlier try to show.
                    if let Some(j) = crate::lock(&self.net.joins).get_mut(&ws) {
                        j.view.last_error = None;
                    }
                    refusals += 1;
                    if refusals >= 3 {
                        give_up(&self, e.message);
                        return;
                    }
                }
                Err(e)
                    if matches!(
                        e.code,
                        ErrorCode::NotLoggedIn | ErrorCode::BadRequest | ErrorCode::Conflict
                    ) =>
                {
                    give_up(&self, e.message);
                    return;
                }
                Err(e) => {
                    eprintln!("smurg daemon: a join attempt failed while waiting for approval: {e}");
                    if let Some(j) = crate::lock(&self.net.joins).get_mut(&ws) {
                        j.view.last_error = Some(crate::peers::clip(&e.message));
                    }
                }
            }
        }
    }

    /// Shows the workspace's name and the owner's machine that answered in the waiting join, and
    /// clears the error of an earlier attempt (this one reached the owner's machine).
    fn join_names(&self, ws: &WorkspaceId, w: &Waiting) {
        if let Some(j) = crate::lock(&self.net.joins).get_mut(ws) {
            j.view.name = w.workspace.clone();
            j.view.machine = Some(w.machine.clone());
            j.view.last_error = None;
        }
    }

    /// The joins that wait (or gave up), for `status`. A join that gave up is shown until its
    /// workspace is on this machine (it got in another way), this machine creates or joins another
    /// workspace, or for [`JOIN_ENDED_SHOWN`]: after that its link is no longer the next step.
    pub(crate) fn joins_pending(&self) -> Vec<JoinPending> {
        let have: Vec<WorkspaceId> = self.state().workspaces.keys().copied().collect();
        let mut joins = crate::lock(&self.net.joins);
        joins.retain(|ws, j| match j.ended {
            None => true,
            Some(at) => at.elapsed() < JOIN_ENDED_SHOWN && !have.contains(ws),
        });
        joins.values().map(|j| j.view.clone()).collect()
    }

    /// Forgets the joins that gave up: this machine has just created or joined a workspace.
    pub(crate) fn forget_ended_joins(&self) {
        crate::lock(&self.net.joins).retain(|_, j| j.ended.is_none());
    }

    /// One join attempt: a fresh identity token, the room, the handshake with an owner machine.
    async fn join_once(
        &self,
        c: &crate::state::Credentials,
        o: &net::Origin,
        invite: &Invite,
        machine_name: &str,
    ) -> ApiResult<JoinStep> {
        let ws = invite.workspace_id;
        let token = self.identity_token(&ws).await?;
        let mut sock = match crate::room::open_room(self, o, &ws, &c.session_token).await {
            Ok(s) => s,
            Err(net::WsError::Refused { status: 404, .. }) => {
                return Err(ApiError::new(
                    ErrorCode::NoWorkspace,
                    "the relay does not know that workspace",
                ));
            }
            Err(net::WsError::Refused {
                status: 403, message, ..
            }) => return Err(ApiError::unavailable(message)),
            Err(net::WsError::Refused { message, .. }) => {
                return Err(ApiError::unavailable(format!(
                    "the relay refused the room: {message}"
                )));
            }
            Err(net::WsError::Other(m)) => return Err(ApiError::unavailable(m)),
        };
        let result = self.join_in_room(&mut sock, invite, &token, machine_name).await;
        let _ = sock.close(None).await;
        result
    }

    /// Runs the join handshake with each owner machine in the room until one answers.
    async fn join_in_room(
        &self,
        sock: &mut net::RoomSocket,
        invite: &Invite,
        token: &str,
        machine_name: &str,
    ) -> ApiResult<JoinStep> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let owners = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let m = tokio::time::timeout(left, sock.next())
                .await
                .map_err(|_| ApiError::unavailable("the relay did not greet the room in time"))?;
            match m {
                Some(Ok(Message::Text(t))) => {
                    if let Ok(RelayMsg::Hello { peers, .. }) = RelayMsg::from_json(t.as_str()) {
                        break peers
                            .into_iter()
                            .filter(|p| p.owner && p.machine != self.machine_id())
                            .map(|p| p.machine)
                            .collect::<Vec<_>>();
                    }
                }
                Some(Ok(_)) => {}
                _ => return Err(ApiError::unavailable("the room socket closed")),
            }
        };
        if owners.is_empty() {
            return Err(ApiError::unavailable(format!(
                "{}: try again when the owner's machine runs smurg",
                smurg_proto::local::NO_OWNER_ONLINE
            )));
        }
        let mut last = ApiError::new(ErrorCode::InvalidInvite, REFUSED);
        for owner in owners {
            match self.join_with(sock, owner, invite, token, machine_name).await {
                Ok(Attempt::Accepted(a, k)) => return Ok(JoinStep::Accepted(a, k)),
                Ok(Attempt::Pending(w)) => return Ok(JoinStep::Pending(w)),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn join_with(
        &self,
        sock: &mut net::RoomSocket,
        owner: MachineId,
        invite: &Invite,
        token: &str,
        machine_name: &str,
    ) -> ApiResult<Attempt> {
        let refused = || {
            ApiError::new(
                ErrorCode::InvalidInvite,
                format!(
                    "{REFUSED}: the link may be wrong, expired or used up, or the computer that made it is not running smurg now"
                ),
            )
        };
        let send = |w: Wire<'_>| -> ApiResult<Message> {
            Ok(Message::Binary(encode_frame(&owner, &w.encode())?.into()))
        };
        let psk = invite.psk();
        let mut hs = Handshake::new(Side::Initiator, self.keypair(), &invite.workspace_id, Some(&psk))?;
        let m1 = hs.write_message()?;
        sock.send(send(Wire::JoinStart {
            invite_id: invite.invite_id(),
            message: &m1,
        })?)
        .await
        .map_err(|_| ApiError::unavailable("the room socket closed"))?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut channel = None;
        // The verify key of the offer this machine confirmed: the final answer must carry the same.
        let mut confirmed: Option<[u8; 32]> = None;
        // From the checked offer: the workspace's name and the answering machine's name.
        let mut names = (String::new(), String::new());
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let m = tokio::time::timeout(left, sock.next()).await.map_err(|_| {
                ApiError::new(ErrorCode::Timeout, "the owner's machine did not answer in time")
            })?;
            let frame = match m {
                Some(Ok(Message::Binary(b))) => b,
                Some(Ok(Message::Text(t))) => {
                    match RelayMsg::from_json(t.as_str()) {
                        Ok(RelayMsg::PeerOffline { machine }) | Ok(RelayMsg::Unreachable { machine })
                            if machine == owner =>
                        {
                            return Err(ApiError::unavailable("the owner's machine went offline"));
                        }
                        _ => {}
                    }
                    continue;
                }
                Some(Ok(_)) => continue,
                _ => return Err(ApiError::unavailable("the room socket closed")),
            };
            let Ok((src, payload)) = decode_frame(&frame) else {
                continue;
            };
            if src != owner {
                continue;
            }
            let Ok(w) = Wire::decode(payload) else {
                return Err(refused());
            };
            match (w, channel.as_mut()) {
                (Wire::Handshake(m2), None) => {
                    hs.read_message(m2).map_err(|_| refused())?;
                    let m3 = hs.write_message().map_err(|_| refused())?;
                    sock.send(send(Wire::Handshake(&m3))?)
                        .await
                        .map_err(|_| ApiError::unavailable("the room socket closed"))?;
                    let hs_done = std::mem::replace(
                        &mut hs,
                        Handshake::new(Side::Initiator, self.keypair(), &invite.workspace_id, None)?,
                    );
                    let mut ch = hs_done.into_channel().map_err(|_| refused())?;
                    if ch.remote_machine_id() != owner {
                        return Err(refused());
                    }
                    ch.set_max_message(crate::peers::MAX_PEER_MESSAGE);
                    let req = PeerMsg::Join(JoinRequest {
                        invite_id: invite.invite_id(),
                        identity_token: token.to_string(),
                        machine_name: machine_name.to_string(),
                    });
                    for r in ch.seal_msg(&req)? {
                        sock.send(send(Wire::Record(&r))?)
                            .await
                            .map_err(|_| ApiError::unavailable("the room socket closed"))?;
                    }
                    channel = Some(ch);
                }
                (Wire::Record(r), Some(ch)) => match ch.open_msg(r).map_err(|_| refused())? {
                    None => continue,
                    Some(PeerMsg::JoinOffer(offer)) if confirmed.is_none() => {
                        // Everything that can be checked before the owner's machine commits: the
                        // key against the link, the roster against the key, the answering machine.
                        // A failure tells the owner's machine to drop the attempt.
                        let roster = match offer.check(invite, &ch.remote_static()) {
                            Ok((_, roster)) => roster,
                            Err(e) => {
                                let decline = PeerMsg::JoinDecline(e.to_string());
                                if let Ok(records) = ch.seal_msg(&decline) {
                                    for r in records {
                                        let _ = sock.send(send(Wire::Record(&r))?).await;
                                    }
                                }
                                let _ = sock.send(send(Wire::Close)?).await;
                                return Err(e.into());
                            }
                        };
                        names = (
                            crate::peers::clip(&roster.name),
                            roster
                                .machine_by_key(&ch.remote_static())
                                .map(|m| crate::peers::clip(&m.name))
                                .unwrap_or_default(),
                        );
                        for r in ch.seal_msg(&PeerMsg::JoinConfirm)? {
                            sock.send(send(Wire::Record(&r))?)
                                .await
                                .map_err(|_| ApiError::unavailable("the room socket closed"))?;
                        }
                        confirmed = Some(offer.verify_key);
                    }
                    Some(PeerMsg::JoinAccepted(a)) if confirmed == Some(a.verify_key) => {
                        let key = ch.remote_static();
                        let _ = sock.send(send(Wire::Close)?).await;
                        return Ok(Attempt::Accepted(a, key));
                    }
                    Some(PeerMsg::JoinPending(m)) if confirmed.is_some() => {
                        let _ = sock.send(send(Wire::Close)?).await;
                        return Ok(Attempt::Pending(Waiting {
                            message: crate::peers::clip(&m),
                            workspace: std::mem::take(&mut names.0),
                            machine: std::mem::take(&mut names.1),
                        }));
                    }
                    Some(_) => return Err(refused()),
                },
                // The owner's machine may also try an ordinary channel with this machine (once the
                // owner allowed it into the roster): those frames are not part of the join.
                (Wire::HandshakeStart(_) | Wire::Connect, _) => continue,
                (Wire::Close, _) => return Err(refused()),
                _ => return Err(refused()),
            }
        }
    }

    async fn create_joined(
        &self,
        ws: WorkspaceId,
        folder: std::path::PathBuf,
        vk: smurg_proto::VerifyingKey,
        roster: Roster,
        signed: SignedRoster,
        relay: &str,
    ) -> ApiResult<smurg_proto::local::WorkspaceInfo> {
        let now = util::now_ms();
        let meta = WorkspaceMeta {
            id: ws,
            name: roster.name.clone(),
            folder,
            created_at: now,
            verify_key: hex::encode(vk.to_bytes()),
            relay: Some(relay.to_string()),
        };
        let files = WsFiles::new(self.paths(), &ws);
        crate::util::private_dir(files.dir())?;
        let empty: Vec<u8> = b"[]\n".to_vec();
        let writes: Vec<(&str, Vec<u8>)> = vec![
            ("roster.bin", signed.to_bytes()?),
            ("grants.json", b"{}\n".to_vec()),
            ("invites.json", empty.clone()),
            ("inbox.json", empty.clone()),
            ("sessions.json", empty),
            ("workspace.json", json_bytes(&meta)),
        ];
        for (n, b) in writes {
            self.persist.write_now(files.file(n), b).await?;
        }
        let w = Ws {
            meta,
            key: None,
            verify_key: vk,
            roster,
            signed,
            grants: BTreeMap::new(),
            mail: Vec::new(),
            tasks: Vec::new(),
            inbox: Vec::new(),
            sessions: Vec::new(),
            invites: Vec::new(),
            problems: Vec::new(),
            grants_damaged: false,
        };
        let info = w.info(false, &self.machine_id());
        self.state().workspaces.insert(ws, w);
        self.forget_ended_joins();
        // The account's other computers list this computer's workspaces.
        self.own_changed();
        Ok(info)
    }

    /// `member.remove`: a roster without the member and their machines (their keys are remembered as
    /// removed), their grants here dropped, and every open invite revoked.
    pub(crate) fn member_remove(&self, ws: WorkspaceId, who: &str) -> ApiResult<MembersResult> {
        let (removed, revoked) = {
            let mut st = self.state();
            let w = self.owned_ws(&mut st, &ws)?;
            let user = self.find_member_in(w, who)?;
            if w.roster
                .member(&user)
                .is_some_and(|m| m.role == MemberRole::Owner)
            {
                return Err(ApiError::bad("the owner cannot be removed"));
            }
            let mut r = w.roster.clone();
            let theirs: Vec<Machine> = r.machines_of(&user).cloned().collect();
            let now = util::now_ms();
            for m in &theirs {
                r.remember_removed(m, now);
            }
            r.members.retain(|m| m.user_id != user);
            r.machines.retain(|m| m.user_id != user);
            self.sign_new(w, r)?;
            w.grants.remove(&user);
            self.save(w, Save::Grants);
            // Every open invite goes too: a removed member must not come back with one. The workspace's
            // code stays: it lets nobody in without the owner.
            let open = w.invites.iter().filter(|i| i.usable(now) && !i.asks()).count();
            let revoked = u32::try_from(open).unwrap_or(u32::MAX);
            w.invites.retain(|i| i.asks());
            self.save(w, Save::Invites);
            // Join requests of that account are moot.
            w.inbox
                .retain(|i| !matches!(&i.item, StoredKind::MachineJoin { user_id, .. } if user_id == &user));
            self.save(w, Save::Inbox);
            (
                theirs.into_iter().map(|m| m.machine_id).collect::<Vec<_>>(),
                revoked,
            )
        };
        self.after_removal(&ws, &removed);
        let mut m = self.members(ws)?;
        m.invites_revoked = Some(revoked);
        Ok(m)
    }

    /// `machine.remove`: a roster without that machine; its key is remembered as removed.
    pub(crate) fn machine_remove(&self, ws: WorkspaceId, which: &str) -> ApiResult<MembersResult> {
        let removed = {
            let mut st = self.state();
            let w = self.owned_ws(&mut st, &ws)?;
            let m = which
                .parse::<MachineId>()
                .ok()
                .and_then(|id| w.roster.machine(&id))
                .or_else(|| w.roster.machine_by_name(which))
                .cloned()
                .ok_or_else(|| ApiError::not_found(format!("no machine {which:?} in this workspace")))?;
            if m.machine_id == self.machine_id() {
                return Err(ApiError::bad(
                    "this machine holds the workspace key and cannot be removed",
                ));
            }
            let mut r = w.roster.clone();
            r.machines.retain(|x| x.machine_id != m.machine_id);
            r.remember_removed(&m, util::now_ms());
            self.sign_new(w, r)?;
            vec![m.machine_id]
        };
        self.after_removal(&ws, &removed);
        self.members(ws)
    }

    /// `machine.forgive`: the roster no longer remembers a removed machine key.
    pub(crate) fn machine_forgive(&self, ws: WorkspaceId, which: &str) -> ApiResult<MembersResult> {
        {
            let mut st = self.state();
            let w = self.owned_ws(&mut st, &ws)?;
            let id = which
                .parse::<MachineId>()
                .ok()
                .filter(|id| w.roster.is_removed(id))
                .or_else(|| {
                    w.roster
                        .removed_keys
                        .iter()
                        .rev()
                        .find(|k| k.name == which)
                        .map(|k| k.machine_id)
                })
                .ok_or_else(|| ApiError::not_found(format!("no removed machine {which:?}")))?;
            let mut r = w.roster.clone();
            r.removed_keys.retain(|k| k.machine_id != id);
            self.sign_new(w, r)?;
        }
        self.publish_roster(&ws);
        self.roster_changed(&ws, &[]);
        self.members(ws)
    }

    pub(crate) fn sign_new(&self, w: &mut Ws, mut r: Roster) -> ApiResult<()> {
        let key = w
            .key
            .clone()
            .ok_or_else(|| ApiError::forbidden("no workspace key"))?;
        r.version += 1;
        r.issued_at = util::now_ms();
        let signed = SignedRoster::sign(&r, &key)?;
        w.roster = r;
        w.signed = signed;
        self.save(w, Save::Roster);
        self.members_changed(&w.roster.workspace_id);
        Ok(())
    }

    pub(crate) fn after_removal(&self, ws: &WorkspaceId, removed: &[MachineId]) {
        self.publish_roster(ws);
        // The new roster goes to every listed machine; the removed ones lose their channels.
        self.roster_changed(ws, removed);
    }

    pub(crate) fn find_member_in(&self, w: &Ws, who: &str) -> ApiResult<UserId> {
        if let Ok(u) = UserId::new(who)
            && w.roster.member(&u).is_some()
        {
            return Ok(u);
        }
        let mut named = w.roster.members_named(who);
        let m = named
            .next()
            .ok_or_else(|| ApiError::not_found(format!("no member {who:?}")))?;
        if named.next().is_some() {
            return Err(ApiError::bad(format!(
                "two members are named {who:?}; give the account id instead"
            )));
        }
        Ok(m.user_id.clone())
    }
}

async fn check_folder(folder: &str) -> ApiResult<std::path::PathBuf> {
    let f = std::path::PathBuf::from(folder);
    if !f.is_absolute() {
        return Err(ApiError::bad("the folder must be an absolute path"));
    }
    let meta = tokio::fs::metadata(&f)
        .await
        .map_err(|_| ApiError::not_found(format!("the folder {} does not exist", f.display())))?;
    if !meta.is_dir() {
        return Err(ApiError::bad(format!("{} is not a folder", f.display())));
    }
    Ok(crate::os::canonicalize_async(&f).await?)
}
