//! The mails about the plan ([`crate::plan`]), and the round that sends them.
//!
//! The shell calls [`round`] now and then. It goes through the accounts that have a plan, asks the
//! payment service about those whose period is over, and sends the mails that are due: only to an
//! account whose address the relay keeps ([`crate::contacts`]), each once, and only while what it says
//! is true. The relay does not know the names of workspaces or members, so no mail has one.

use crate::billing::Billing;
use crate::contacts::{self, Contact};
use crate::plan::{
    self, NEWS_MS, PlanConfig, PlanRecord, RESERVE_MS, SubscriptionStatus, TRIAL_PLACES, edit, record,
};
use crate::platform::{JsonApi, Storage, StorageError};
use crate::stats::{Event, Kind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use smurg_proto::ids::WorkspaceId;
use smurg_proto::relay::{PlanState, no_place, price};
use std::collections::BTreeSet;

const HOUR_MS: u64 = 3600 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;
/// What was sent is remembered this long; no mail is due for so long.
const KEEP_MS: u64 = 90 * DAY_MS;
const CURSOR: &str = "plan-log:cursor";

/// How the mails go out.
pub struct Mailer<'a> {
    /// The mailing service.
    pub api: &'a dyn JsonApi,
    /// `smurg <notice@smurg.ai>`.
    pub from: String,
    /// Where answers go.
    pub reply_to: Option<String>,
}

/// A mail about an account's plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// The trial started.
    TrialStarted {
        /// When it ends.
        end: u64,
    },
    /// The trial ends soon.
    TrialSoon {
        /// The days left, 3 or 1.
        days: u32,
        /// When it ends.
        end: u64,
        /// How many workspaces are shared.
        shared: usize,
    },
    /// The trial is over.
    TrialOver {
        /// How many workspaces were shared.
        shared: usize,
    },
    /// Somebody wants to join a workspace that gets no place.
    Waiting {
        /// Where the account stands.
        state: PlanState,
    },
    /// A charge failed, and sharing stops soon.
    ChargeFailed {
        /// When it stops.
        end: u64,
    },
    /// Sharing stopped after a failed charge.
    ChargeStopped,
    /// A cancelled subscription ends soon.
    EndsSoon {
        /// When.
        end: u64,
        /// How many workspaces are shared.
        shared: usize,
    },
}

impl Notice {
    /// Its name in the statistics.
    pub fn name(self) -> &'static str {
        match self {
            Notice::TrialStarted { .. } => "trial_started",
            Notice::TrialSoon { days: 3, .. } => "trial_3_days",
            Notice::TrialSoon { .. } => "trial_1_day",
            Notice::TrialOver { .. } => "trial_over",
            Notice::Waiting { .. } => "waiting",
            Notice::ChargeFailed { .. } => "charge_failed",
            Notice::ChargeStopped => "charge_stopped",
            Notice::EndsSoon { .. } => "ends_soon",
        }
    }
}

/// The mails that are due at `now` and were not sent, each with the name it is remembered under. The
/// days count in sevenths of the trial and of the time after a failed charge, so that a short trial
/// (to try it out) has them all.
pub fn due(r: &PlanRecord, cfg: &PlanConfig, free: bool, now: u64) -> Vec<(String, Notice)> {
    let st = r.standing(cfg, free, now);
    let shared = r.shared().iter().filter(|(_, p)| !p.off).count();
    let mut out = Vec::new();
    let trial_day = cfg.trial_ms / 7;
    let trial = r.trial_start(cfg).map(|t| (t, t.saturating_add(cfg.trial_ms)));
    match (st.state, trial, &r.subscription) {
        (PlanState::Trial, Some((start, end)), _) if shared > 0 => {
            let left = end.saturating_sub(now);
            if left <= trial_day {
                out.push(("trial-1".to_string(), Notice::TrialSoon { days: 1, end, shared }));
            } else if left <= 3 * trial_day {
                out.push(("trial-3".to_string(), Notice::TrialSoon { days: 3, end, shared }));
            } else if now < start + 2 * trial_day {
                out.push(("trial-start".to_string(), Notice::TrialStarted { end }));
            }
        }
        (PlanState::Over, Some((_, end)), None) if shared > 0 && now < end + 3 * DAY_MS => {
            out.push(("trial-over".to_string(), Notice::TrialOver { shared }));
        }
        (PlanState::PastDue, _, Some(s)) => {
            let since = s.past_due_since.unwrap_or(s.period_end);
            let end = since.saturating_add(cfg.grace_ms);
            if end.saturating_sub(now) <= 2 * (cfg.grace_ms / 7) {
                out.push((format!("charge-soon-{since}"), Notice::ChargeFailed { end }));
            }
        }
        (PlanState::Over, _, Some(s)) if s.status == SubscriptionStatus::PastDue => {
            let since = s.past_due_since.unwrap_or(s.period_end);
            if now < since.saturating_add(cfg.grace_ms) + 3 * DAY_MS {
                out.push((format!("charge-stopped-{since}"), Notice::ChargeStopped));
            }
        }
        (PlanState::Paid, _, Some(s))
            if s.cancelled && shared > 0 && now < s.period_end && s.period_end - now <= 3 * DAY_MS =>
        {
            let end = s.period_end;
            out.push((format!("ends-{end}"), Notice::EndsSoon { end, shared }));
        }
        _ => {}
    }
    if let Some(w) = r.waiting.as_ref().filter(|w| now < w.at + 2 * RESERVE_MS) {
        let refused = r.clone().reserve(cfg, free, &w.workspace, now);
        if refused.is_err_and(|why| why != no_place::STOPPED) {
            out.push((
                format!("waiting-{}", now / DAY_MS),
                Notice::Waiting { state: st.state },
            ));
        }
    }
    out.retain(|(name, _)| !r.mailed.contains_key(name));
    out
}

/// A mail as it is written: the subject, what it says, and the word on the button.
pub(crate) struct Letter {
    pub(crate) subject: String,
    pub(crate) lines: Vec<String>,
    pub(crate) button: &'static str,
}

fn dollars(cents: u32) -> String {
    if cents.is_multiple_of(100) {
        format!("US${}", cents / 100)
    } else {
        format!("US${}.{:02}", cents / 100, cents % 100)
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A day as a mail in that language writes it: in Taiwan's time, or in UTC (and it says so).
fn day(ms: u64, zh: bool) -> String {
    let d = crate::stats::day_of(if zh { ms + 8 * HOUR_MS } else { ms });
    let mut p = d.split('-').map(|n| n.parse::<usize>().unwrap_or(1));
    let (y, m, d) = (
        p.next().unwrap_or(0),
        p.next().unwrap_or(1),
        p.next().unwrap_or(1),
    );
    if zh {
        format!("{y} 年 {m} 月 {d} 日")
    } else {
        format!("{} {d}, {y} (UTC)", MONTHS[(m - 1) % 12])
    }
}

pub(crate) fn letter(n: Notice, zh: bool) -> Letter {
    let base = dollars(price::BASE_CENTS);
    let extra = dollars(price::EXTRA_CENTS);
    let included = price::INCLUDED;
    let on = |ms| day(ms, zh);
    let count = |n: usize| match (zh, n) {
        (true, n) => format!("{n} 個"),
        (false, 1) => "1 shared workspace".to_string(),
        (false, n) => format!("{n} shared workspaces"),
    };
    let kept = if zh {
        "成員名單、檔案和對話都會保留。你自己的電腦照常使用，付費後其他人會自動恢復，不用重新邀請。"
    } else {
        "The members, files and conversations all stay. Your own computers keep working, and once you \
         subscribe everybody is back without a new invite."
    };
    let cost = if zh {
        format!("每月 {base}，含 {included} 個多人 workspace，人數不限。稅金依地區計算。")
    } else {
        format!(
            "It is {base} a month for {included} shared workspaces with any number of people. Tax depends on where you are."
        )
    };
    let (subject, lines, button) = match (n, zh) {
        (Notice::TrialStarted { end }, true) => (
            "smurg 免費試用開始了".to_string(),
            vec![
                format!("有人加入了你的 workspace，7 天免費試用從現在開始，到 {}為止。", on(end)),
                format!("試用期間最多可以有 {TRIAL_PLACES} 個多人 workspace，不用信用卡，也不會自動扣款。"),
                format!("只有你一個人的 workspace 永遠免費。試用結束後要繼續和其他人一起用，才需要付費：{cost}"),
            ],
            "看方案",
        ),
        (Notice::TrialStarted { end }, false) => (
            "Your smurg trial has started".to_string(),
            vec![
                format!("Somebody joined your workspace, so your 7 free days have started. They end on {}.", on(end)),
                format!("You can share up to {TRIAL_PLACES} workspaces until then. There is no card to enter and nothing is charged by itself."),
                format!("Workspaces with only you in them are always free. To go on sharing with others after the trial, you need a subscription. {cost}"),
            ],
            "See your plan",
        ),
        (Notice::TrialSoon { days, end, shared }, true) => (
            format!("smurg 試用剩 {days} 天"),
            vec![
                format!("你的免費試用到 {}結束。到時其他人會連不進你共用的 {} workspace。", on(end), count(shared)),
                kept.to_string(),
                cost,
            ],
            "升級",
        ),
        (Notice::TrialSoon { days, end, shared }, false) => (
            format!("{days} {} left in your smurg trial", if days == 1 { "day" } else { "days" }),
            vec![
                format!("Your free trial ends on {}. From then on the others cannot connect to your {}.", on(end), count(shared)),
                kept.to_string(),
                cost,
            ],
            "Upgrade",
        ),
        (Notice::TrialOver { shared }, true) => (
            "smurg 試用結束，已停止共用".to_string(),
            vec![
                format!("你的免費試用結束了，其他人現在連不進你共用的 {} workspace。", count(shared)),
                kept.to_string(),
                cost,
            ],
            "升級",
        ),
        (Notice::TrialOver { shared }, false) => (
            "Your smurg trial is over and sharing has stopped".to_string(),
            vec![
                format!("Your free trial is over. The others cannot connect to your {} now.", count(shared)),
                kept.to_string(),
                cost,
            ],
            "Upgrade",
        ),
        (Notice::Waiting { state }, true) => (
            "有人想加入你的 smurg workspace".to_string(),
            vec![
                match state {
                    PlanState::Trial => format!("試用最多 {TRIAL_PLACES} 個多人 workspace，名額已經用完，所以對方正在等候。"),
                    PlanState::Over => "你目前沒有可用的方案，所以對方正在等候。".to_string(),
                    _ => "你的名額已經用完，所以對方正在等候。".to_string(),
                },
                match state {
                    PlanState::Paid | PlanState::PastDue => format!("你可以每月加 {extra} 多一個名額，或停止共用另一個 workspace。確認之前不會扣款。"),
                    _ => cost,
                },
            ],
            "查看",
        ),
        (Notice::Waiting { state }, false) => (
            "Somebody wants to join your smurg workspace".to_string(),
            vec![
                match state {
                    PlanState::Trial => format!("The trial has {TRIAL_PLACES} shared workspaces and all of them are in use, so they are waiting."),
                    PlanState::Over => "You have no plan now, so they are waiting.".to_string(),
                    _ => "All your shared workspaces are in use, so they are waiting.".to_string(),
                },
                match state {
                    PlanState::Paid | PlanState::PastDue => format!("You can add one for {extra} a month, or stop sharing another workspace. Nothing is charged before you confirm it."),
                    _ => cost,
                },
            ],
            "Take a look",
        ),
        (Notice::ChargeFailed { end }, true) => (
            "smurg 扣款失敗，即將停止共用".to_string(),
            vec![
                format!("我們還是沒辦法向你的信用卡扣款。{}起，其他人會連不進你的 workspace。", on(end)),
                "請更新信用卡。扣款成功後一切照常，資料都會保留。".to_string(),
            ],
            "更新信用卡",
        ),
        (Notice::ChargeFailed { end }, false) => (
            "Your smurg payment failed and sharing is about to stop".to_string(),
            vec![
                format!("Your card still could not be charged. From {} the others cannot connect to your workspaces.", on(end)),
                "Please update your card. Everything goes on as before once the charge works, and nothing is deleted.".to_string(),
            ],
            "Update your card",
        ),
        (Notice::ChargeStopped, true) => (
            "smurg 已停止共用：扣款失敗".to_string(),
            vec![
                "扣款一直沒有成功，所以其他人現在連不進你的 workspace。你自己的電腦照常使用，資料都會保留。".to_string(),
                "更新信用卡並扣款成功後，其他人會自動恢復，不用重新邀請。".to_string(),
            ],
            "更新信用卡",
        ),
        (Notice::ChargeStopped, false) => (
            "smurg has stopped sharing: your payment failed".to_string(),
            vec![
                "Your card could not be charged, so the others cannot connect to your workspaces now. Your own computers keep working and nothing is deleted.".to_string(),
                "Update your card. Once the charge works everybody is back without a new invite.".to_string(),
            ],
            "Update your card",
        ),
        (Notice::EndsSoon { end, shared }, true) => (
            "你的 smurg 訂閱即將結束".to_string(),
            vec![
                format!("你取消的訂閱到 {}結束。到時其他人會連不進你共用的 {} workspace。", on(end), count(shared)),
                kept.to_string(),
                "想繼續的話，在那之前恢復訂閱就好，不會重複扣款。".to_string(),
            ],
            "恢復訂閱",
        ),
        (Notice::EndsSoon { end, shared }, false) => (
            "Your smurg subscription ends soon".to_string(),
            vec![
                format!("The subscription you cancelled ends on {}. From then on the others cannot connect to your {}.", on(end), count(shared)),
                kept.to_string(),
                "To keep it, resume it before that day. You are not charged twice.".to_string(),
            ],
            "Resume",
        ),
    };
    Letter {
        subject,
        lines,
        button,
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The body of the mailing service's request. `page` is the web app.
fn mail(m: &Mailer<'_>, to: &Contact, n: Notice, page: &str) -> serde_json::Value {
    let zh = to.language == "zh-TW";
    let l = letter(n, zh);
    let url = format!("{page}/?plan");
    let why = if zh {
        "這是和你的 smurg 帳號有關的服務通知。有問題直接回信就好。"
    } else {
        "This is a notice about your smurg account. If something is unclear, just answer this mail."
    };
    let text = format!("{}\n\n{}: {url}\n\n{why}\n", l.lines.join("\n\n"), l.button);
    let p = |s: &str| format!("<p style=\"margin:0 0 16px\">{}</p>", escape(s));
    let html = format!(
        "<!doctype html><html lang=\"{}\"><body style=\"margin:0;padding:32px 20px;background:#ffffff;color:#1c1917;\
         font:16px/1.6 -apple-system,BlinkMacSystemFont,'Segoe UI','Noto Sans TC',sans-serif\">\
         <div style=\"max-width:520px;margin:0 auto\">\
         <p style=\"margin:0 0 24px;font-weight:700;font-size:18px\">smurg</p>{}\
         <p style=\"margin:24px 0\"><a href=\"{}\" style=\"display:inline-block;padding:10px 20px;border-radius:8px;\
         background:#1c1917;color:#ffffff;text-decoration:none;font-weight:600\">{}</a></p>\
         <p style=\"margin:32px 0 0;color:#78716c;font-size:13px\">{}</p></div></body></html>",
        if zh { "zh-Hant-TW" } else { "en" },
        l.lines.iter().map(|s| p(s)).collect::<String>(),
        escape(&url),
        escape(l.button),
        escape(why),
    );
    let mut v = json!({
        "from": m.from, "to": [to.email], "subject": l.subject, "text": text, "html": html,
    });
    if let Some(r) = &m.reply_to {
        v["reply_to"] = json!(r);
    }
    v
}

/// What the accounts come to: how many are in the trial, how many pay, and how much a month.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Totals {
    /// In the trial.
    pub trial: u64,
    /// With a subscription (also one whose last charge failed).
    pub paying: u64,
    /// US cents a month.
    pub cents: u64,
}

/// What a [`round`] did. Holds no address, so a shell may log it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Round {
    /// The rooms where somebody's access may have changed.
    pub rooms: Vec<WorkspaceId>,
    /// What to count.
    pub events: Vec<Event>,
    /// Mails that were sent.
    pub sent: u32,
    /// The last thing that did not work.
    pub problem: Option<String>,
    /// The totals, when this round came to the end of the list.
    pub totals: Option<Totals>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Cursor {
    done: u64,
    totals: Totals,
}

/// How much one [`round`] may do.
#[derive(Debug, Clone, Copy)]
pub struct Most {
    /// Accounts to look at.
    pub accounts: u64,
    /// Mails to send.
    pub mails: u32,
    /// Questions to the payment service.
    pub questions: u32,
}

/// Goes on through the accounts with a plan where the last round stopped. `page` is the web app.
pub async fn round<S: Storage>(
    storage: &S,
    cfg: &PlanConfig,
    billing: Option<&Billing<'_>>,
    mailer: Option<&Mailer<'_>>,
    page: &str,
    now: u64,
    most: Most,
) -> Result<Round, StorageError> {
    let mut out = Round::default();
    if now < cfg.starts_at {
        return Ok(out);
    }
    let count = plan::accounts(storage).await?;
    let mut at: Cursor = storage
        .get(CURSOR)
        .await?
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default();
    if at.done >= count {
        at = Cursor::default();
    }
    let (mut mails, mut questions) = (most.mails, most.questions);
    let mut seen = BTreeSet::new();
    let last = count.min(at.done.saturating_add(most.accounts));
    for n in at.done + 1..=last {
        at.done = n;
        let Some((id, mut r)) = plan::account(storage, n).await? else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let free = cfg.free.contains(&id);
        // It was shared before the plan started.
        if r.trial_started.is_none() && r.trial_start(cfg).is_some() {
            edit(storage, &id, |r| r.start_trial(cfg, now)).await?;
            r = record(storage, &id).await?;
            if !free {
                let mut e = Event::new(Kind::Plan, id.clone());
                e.detail = "trial";
                out.events.push(e);
            }
        }
        // The word of the next period, or of a charge that worked in the end, may have been lost.
        let ask = r.subscription.as_ref().is_some_and(|s| match s.status {
            SubscriptionStatus::Active => now >= s.period_end && now >= s.checked + HOUR_MS / 2,
            SubscriptionStatus::PastDue => now >= s.checked + NEWS_MS / 4,
            SubscriptionStatus::Ended => false,
        });
        if ask
            && questions > 0
            && let Some(b) = billing
        {
            questions -= 1;
            match b.current(&id).await {
                Ok(s) => {
                    let p = plan::set_subscription(storage, Some(cfg), &id, s, now).await?;
                    out.rooms.extend(p.rooms);
                    for what in p.events {
                        let mut e = Event::new(Kind::Plan, id.clone());
                        e.detail = what;
                        out.events.push(e);
                    }
                    r = record(storage, &id).await?;
                }
                Err(f) => out.problem = Some(format!("{f:?}")),
            }
        }
        if !free {
            match (r.standing(cfg, free, now).state, &r.subscription) {
                (PlanState::Trial, _) => at.totals.trial += 1,
                (PlanState::Paid | PlanState::PastDue, Some(s)) => {
                    at.totals.paying += 1;
                    at.totals.cents += u64::from(s.amount);
                }
                _ => {}
            }
        }
        let Some(m) = mailer else { continue };
        for (name, notice) in due(&r, cfg, free, now) {
            if mails == 0 {
                break;
            }
            let Some(contact) = &r.contact else { break };
            let Some(to) = contacts::get(storage, contact)
                .await?
                .filter(|c| !c.email.is_empty())
            else {
                break;
            };
            mails -= 1;
            let once = Some(format!("{id}/{name}"));
            let body = mail(m, &to, notice, page);
            let status = m
                .api
                .request("POST", "/emails".into(), Some(body), once)
                .await
                .map(|r| r.status);
            let mut e = Event::new(Kind::Mail, id.clone());
            e.detail = notice.name();
            let done = match status {
                Ok(200..=299) => {
                    out.sent += 1;
                    true
                }
                Ok(s) => {
                    e.client = "failed";
                    out.problem = Some(format!("mail: HTTP {s}"));
                    // An address or a mail it will never take is not tried for ever.
                    !matches!(s, 401 | 403 | 408 | 409 | 429 | 500..=599)
                }
                Err(_) => {
                    e.client = "failed";
                    out.problem = Some("mail: no answer".into());
                    false
                }
            };
            out.events.push(e);
            if !done {
                // Not now: the next round tries this account and the rest again.
                mails = 0;
                break;
            }
            edit(storage, &id, |r| {
                r.mailed.retain(|_, t| now < t.saturating_add(KEEP_MS));
                r.mailed.insert(name.clone(), now);
            })
            .await?;
        }
    }
    if at.done >= count {
        out.totals = Some(at.totals);
        at = Cursor::default();
    }
    let v = serde_json::to_string(&at).map_err(|_| StorageError("cannot encode a cursor".into()))?;
    storage.put(CURSOR, v, None).await?;
    Ok(out)
}
