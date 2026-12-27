//! `smurg plan`: what the account's plan is. It only reads: paying, and stopping to share a workspace,
//! is a person's click on the web page.

use crate::client::{CliError, Client};
use crate::render::l;
use smurg_proto::ids::WorkspaceId;
use smurg_proto::local::{API_PLAN, PlanGetParams, StatusParams, StatusResult, WorkspaceInfo};
use smurg_proto::relay::{PlanResponse, PlanState, price};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DAY_MS: u64 = 24 * 3600 * 1000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// `2027-01-20`, in UTC.
fn date(ms: u64) -> String {
    // Howard Hinnant's algorithm.
    let z = i64::try_from(ms / DAY_MS).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!(
        "{:04}-{m:02}-{:02}",
        yoe + era * 400 + i64::from(m <= 2),
        doy - (153 * mp + 2) / 5 + 1
    )
}

fn dollars(cents: u32) -> String {
    match cents % 100 {
        0 => format!("US${}", cents / 100),
        c => format!("US${}.{c:02}", cents / 100),
    }
}

/// `5 days left`, `3 hours left`.
fn left(until: u64, now: u64) -> String {
    let ms = until.saturating_sub(now);
    let (n, unit) = if ms > DAY_MS {
        (ms.div_ceil(DAY_MS), "day")
    } else {
        ((ms / 3_600_000).max(1), "hour")
    };
    format!("{n} {unit}{} left", if n == 1 { "" } else { "s" })
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The lines of `smurg plan`.
fn lines(p: &PlanResponse, name: &dyn Fn(&WorkspaceId) -> String, now: u64) -> Vec<String> {
    let base = dollars(price::BASE_CENTS);
    let until = p.until.unwrap_or(0);
    let mut out = vec![match (p.state, &p.subscription) {
        (PlanState::None, _) => "This relay has no plan: sharing is free and has no limit".into(),
        (PlanState::Later, _) => format!(
            "Sharing is free until {}",
            p.starts_at.map_or_else(String::new, date)
        ),
        (PlanState::Free, _) => "This account pays nothing and has no limit".into(),
        (PlanState::New, _) => format!(
            "Free: no workspace is shared. When the first person joins one, 7 free days start; after that \
             sharing is {base} a month"
        ),
        (PlanState::Trial, _) => format!("Trial: {} (ends {})", left(until, now), date(until)),
        (PlanState::Paid, Some(s)) if s.cancelled => {
            format!("Subscription: cancelled, ends {}", date(s.period_end))
        }
        (PlanState::Paid, Some(s)) => format!(
            "Subscription: {} a month, next charge {}",
            dollars(s.amount),
            date(s.period_end)
        ),
        (PlanState::Paid, None) => "Subscription".into(),
        (PlanState::PastDue, _) => format!(
            "Subscription: the last charge failed. {} before sharing stops ({})",
            left(until, now),
            date(until)
        ),
        (PlanState::Over, _) if p.shared.is_empty() => {
            format!("Free: no workspace is shared. Sharing is {base} a month")
        }
        (PlanState::Over, Some(_)) => {
            "Sharing has stopped: your card could not be charged. Everything is kept and \
             comes back once the charge works"
                .into()
        }
        (PlanState::Over, None) => format!(
            "Sharing has stopped: nobody else can connect. Everything is kept and comes back with a \
             subscription ({base} a month)"
        ),
    }];
    if !p.shared.is_empty() {
        let used = p.shared.iter().filter(|s| !s.off).count();
        out.push(match p.places {
            Some(0) | None => format!("Shared workspaces: {used}"),
            Some(n) => format!("Shared workspaces: {used} of {n}"),
        });
        let names: Vec<String> = p.shared.iter().map(|s| name(&s.workspace_id)).collect();
        let width = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
        for (s, n) in p.shared.iter().zip(&names) {
            let people = s.people as usize + 1;
            let note = match (s.off, s.sharing) {
                (true, _) => ", you stopped sharing it",
                (false, false) => ", not shared now",
                (false, true) => "",
            };
            let pad = " ".repeat(width - n.chars().count());
            out.push(format!("  {n}{pad}  {people} people{note}"));
        }
    }
    if let Some(n) = p.subscription.as_ref().and_then(|s| s.next_places) {
        out.push(format!(
            "From the next charge on: {n} shared workspace{}",
            plural(n as usize)
        ));
    }
    if let Some(page) = &p.page {
        let what = match p.state {
            PlanState::PastDue => "Update your card",
            PlanState::Over if p.subscription.is_some() => "Update your card",
            PlanState::Trial | PlanState::Over => "Upgrade",
            PlanState::New => "See it",
            _ => "Change it",
        };
        out.push(format!("{what}: {}", l(page)));
    }
    out
}

/// `smurg plan`.
pub fn run(json: bool) -> Result<(), CliError> {
    let mut c = Client::connect()?;
    c.require_api(API_PLAN)?;
    let p = c.call(PlanGetParams::default())?;
    if json {
        return crate::print_json(&p);
    }
    let all = c.call(StatusParams {})?.workspaces;
    let name = |id: &WorkspaceId| {
        all.iter()
            .find(|w| w.id == *id)
            .map_or_else(|| id.to_string(), |w| l(&w.name))
    };
    for line in lines(&p, &name, now_ms()) {
        say!("{line}");
    }
    Ok(())
}

/// The plan, for one more line of another command: at most an hour old, and `None` when there is no
/// answer soon. No command fails or waits for long over it.
fn known(c: &mut Client) -> Option<PlanResponse> {
    c.require_api(API_PLAN).ok()?;
    let id = smurg_proto::local::RequestId::Str(crate::client::new_request_id());
    let ask = PlanGetParams {
        max_age_secs: Some(3600),
    };
    c.call_id(id, ask, Duration::from_secs(8)).ok()
}

/// One more line when somebody is about to be invited: what it will cost, or that nobody can come in.
pub fn before_invite(c: &mut Client) {
    let Some(p) = known(c) else { return };
    if let Some(line) = invite_line(&p) {
        say!("{line}");
    }
}

fn invite_line(p: &PlanResponse) -> Option<String> {
    let base = dollars(price::BASE_CENTS);
    match p.state {
        PlanState::New => Some(format!(
            "7 free days start when the first person joins; after that sharing is {base} a month (smurg plan)"
        )),
        PlanState::Over if p.subscription.is_some() => {
            Some("nobody can join now: your card could not be charged (smurg plan)".to_string())
        }
        PlanState::Over => Some("nobody can join now: sharing needs a subscription (smurg plan)".to_string()),
        _ => None,
    }
}

/// One more line of `smurg status` when the owner has to do something. Asks only when this machine holds
/// a workspace with somebody else in it.
pub fn in_status(c: &mut Client, st: &StatusResult) {
    let shared = |w: &WorkspaceInfo| w.owner && w.gone.is_none() && w.members.is_some_and(|m| m > 1);
    if st.account.is_none() || !st.workspaces.iter().any(shared) {
        return;
    }
    let Some(p) = known(c) else { return };
    if let Some(line) = status_line(&p, now_ms()) {
        say!("{line}");
    }
}

fn status_line(p: &PlanResponse, now: u64) -> Option<String> {
    let until = p.until.unwrap_or(0);
    match p.state {
        PlanState::Trial if until.saturating_sub(now) <= 3 * DAY_MS && !p.shared.is_empty() => {
            Some(format!("plan: the trial has {} (smurg plan)", left(until, now)))
        }
        PlanState::PastDue => Some(format!(
            "plan: the last charge failed, {} before sharing stops (smurg plan)",
            left(until, now)
        )),
        PlanState::Over if !p.shared.is_empty() => {
            Some("plan: sharing has stopped, nobody else can connect (smurg plan)".to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smurg_proto::relay::{PlanSubscription, SharedWorkspace};

    const NOW: u64 = 1_800_000_000_000; // 2027-01-15

    fn plan(state: PlanState, until: u64) -> PlanResponse {
        let shared = |n: u8, people: u32, off: bool| SharedWorkspace {
            workspace_id: WorkspaceId::from_random_bytes([n; 16]),
            since: NOW,
            sharing: !off,
            people,
            off,
        };
        PlanResponse {
            state,
            starts_at: Some(1),
            until: Some(until),
            places: Some(3),
            shared: vec![shared(1, 2, false), shared(2, 1, true)],
            can_pay: true,
            subscription: None,
            page: Some("https://web.test/?plan".into()),
        }
    }
    fn text(p: &PlanResponse) -> String {
        let first = WorkspaceId::from_random_bytes([1; 16]);
        lines(
            p,
            &|id| if *id == first { "storefront" } else { "api" }.into(),
            NOW,
        )
        .join("\n")
    }

    #[test]
    fn a_trial() {
        let p = plan(PlanState::Trial, NOW + 5 * DAY_MS - 1);
        assert_eq!(
            text(&p),
            "Trial: 5 days left (ends 2027-01-20)\nShared workspaces: 1 of 3\n  storefront  3 people\n  \
             api         2 people, you stopped sharing it\nUpgrade: https://web.test/?plan"
        );
        assert_eq!(status_line(&p, NOW), None);
        assert_eq!(invite_line(&p), None);
        let p = plan(PlanState::Trial, NOW + DAY_MS);
        assert_eq!(
            status_line(&p, NOW).unwrap(),
            "plan: the trial has 24 hours left (smurg plan)"
        );
    }

    #[test]
    fn a_subscription() {
        let mut p = plan(PlanState::Paid, NOW + 31 * DAY_MS);
        let mut s = PlanSubscription {
            places: 6,
            next_places: Some(5),
            amount: 2500,
            period_start: NOW,
            period_end: NOW + 30 * DAY_MS,
            cancelled: false,
        };
        p.subscription = Some(s.clone());
        let t = text(&p);
        assert!(
            t.starts_with("Subscription: US$25 a month, next charge 2027-02-14\n"),
            "{t}"
        );
        assert!(t.contains("From the next charge on: 5 shared workspaces"), "{t}");
        s.cancelled = true;
        p.subscription = Some(s);
        assert!(text(&p).starts_with("Subscription: cancelled, ends 2027-02-14\n"));
        assert_eq!(status_line(&p, NOW), None);
    }

    #[test]
    fn what_the_owner_has_to_know() {
        let p = plan(PlanState::Over, 0);
        assert!(text(&p).starts_with("Sharing has stopped"));
        assert!(status_line(&p, NOW).unwrap().contains("stopped"));
        assert!(invite_line(&p).unwrap().starts_with("nobody can join now"));
        let mut unpaid = p.clone();
        unpaid.page = Some("https://web.test/?plan".into());
        unpaid.subscription = Some(PlanSubscription {
            places: 5,
            next_places: None,
            amount: 2000,
            period_start: NOW,
            period_end: NOW,
            cancelled: false,
        });
        assert!(
            text(&unpaid).contains("Update your card: https"),
            "{}",
            text(&unpaid)
        );
        assert!(invite_line(&unpaid).unwrap().contains("card"));
        let p = plan(PlanState::PastDue, NOW + 4 * DAY_MS);
        assert!(status_line(&p, NOW).unwrap().contains("4 days left"));
        assert!(invite_line(&plan(PlanState::New, 0)).unwrap().contains("US$20"));
        assert_eq!(invite_line(&plan(PlanState::None, 0)), None);
        assert_eq!(status_line(&plan(PlanState::Free, 0), NOW), None);
    }
}
