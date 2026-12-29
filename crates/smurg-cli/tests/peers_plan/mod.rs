//! Machines at a relay that charges for shared workspaces (`smurg_relay_core::plan`). The other tests of
//! this file run at such a relay too with `SMURG_TEST_PLAN=1`.

use super::*;
use smurg_proto::ErrorCode;
use smurg_proto::ids::UserId;
use smurg_proto::relay::{PlanResponse, PlanState};
use smurg_relay_dev::PlanConfig;
use smurg_relay_dev::plan::{Subscription, SubscriptionStatus};

fn now() -> u64 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    t.unwrap().as_millis() as u64
}

async fn relay_with(plan: PlanConfig) -> RelayHandle {
    smurg_relay_dev::spawn(DevRelayConfig {
        plan: Some(plan),
        ..DevRelayConfig::default()
    })
    .await
    .unwrap()
}

fn alice() -> UserId {
    UserId::new("dev:alice@example.com").unwrap()
}

async fn standing(r: &RelayHandle) -> PlanResponse {
    r.plan_of(&alice()).await.unwrap()
}

/// Waits until the relay's view of Alice's plan is as `f` wants it.
async fn wait_plan(r: &RelayHandle, what: &str, f: impl Fn(&PlanResponse) -> bool) -> PlanResponse {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let p = standing(r).await;
        if f(&p) {
            return p;
        }
        assert!(Instant::now() < deadline, "{what}: {p:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn pays(places: u32) -> Subscription {
    Subscription {
        id: "sub".into(),
        status: SubscriptionStatus::Active,
        places,
        period_end: now() + 30 * 24 * 3_600_000,
        past_due_since: None,
        period_start: now(),
        amount: 2000,
        cancelled: false,
        next_places: None,
        modified: 0,
        checked: 0,
        unsaid_since: None,
    }
}

async fn wants_in(n: &Node, link: &str) -> bool {
    n.api(JoinStartParams {
        link: link.to_string(),
        folder: n.proj.to_string_lossy().into_owned(),
        machine_name: None,
    })
    .await
    .unwrap()
    .joined
}

async fn allow(a: &Node, item: &InboxItem) -> Result<(), ErrorBody> {
    a.api(InboxAnswerParams {
        workspace: None,
        item: item.id,
        answer: InboxAnswer::Allow,
    })
    .await
    .map(|_| ())
}

/// Alice's other computer comes in, as any does: she allows it on the first.
async fn own_computer(a: &Node, a2: &Node) {
    let link = a.invite(1).await.link;
    if !wants_in(a2, &link).await {
        let item = a
            .wait_inbox(|i| matches!(&i.item, InboxItemKind::MachineJoin { .. }))
            .await;
        allow(a, &item).await.unwrap();
    }
}

/// The first person who comes in starts the trial, and the place is given back when they are gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shared_workspace_takes_a_place_while_somebody_is_in_it() {
    let r = relay_with(PlanConfig::new(1)).await;
    let a = node("a-box").await;
    a.login(&r, "Alice").await;
    let ws = a.create().await;
    a.wait_online().await;
    // The owner's other computer is nobody else.
    let a2 = node("a2-box").await;
    a2.login(&r, "Alice").await;
    own_computer(&a, &a2).await;
    connected(&a, &a2).await;
    let p = standing(&r).await;
    assert_eq!((p.state, p.shared.len()), (PlanState::New, 0), "{p:?}");

    let b = node("b-box").await;
    b.login(&r, "Bob").await;
    b.join(&a.invite(1).await.link).await.unwrap();
    connected(&a, &b).await;
    connected(&a2, &b).await;
    let p = standing(&r).await;
    assert_eq!((p.state, p.places), (PlanState::Trial, Some(3)), "{p:?}");
    assert!(
        p.shared.len() == 1 && p.shared[0].workspace_id == ws && p.shared[0].sharing,
        "{p:?}"
    );

    a.api(MemberRemoveParams {
        workspace: None,
        member: "Bob".into(),
    })
    .await
    .unwrap();
    // Bob's computer hears it from Alice's, before the relay closes its socket.
    wait_for("Bob's machine knows it was removed", 20, || {
        futures_block(b.inbox()).iter().any(
            |i| matches!(&i.item, InboxItemKind::Problem { message } if message.contains("removed this computer")),
        )
    })
    .await;
    let p = wait_plan(&r, "the place is back", |p| p.shared.is_empty()).await;
    assert_eq!(p.state, PlanState::Trial, "a trial is not given back");
    assert!(a.channel_to(&a2));
    drop((a, a2, b));
    r.shutdown().await;
}

/// The trial ends while people are connected: the others are out and the owner's own computers stay;
/// whoever wants to come in waits; and all of it is back once the owner pays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_of_the_trial_stops_sharing_until_it_is_paid_for() {
    let r = relay_with(PlanConfig {
        trial_ms: 8_000,
        ..PlanConfig::new(1)
    })
    .await;
    let (a, mut b) = team(&r).await;
    let a2 = node("a2-box").await;
    a2.login(&r, "Alice").await;
    own_computer(&a, &a2).await;
    connected(&a, &a2).await;
    wait_for("Bob's computer is out", 25, || {
        !a.channel_to(&b) && !b.channel_to(&a)
    })
    .await;
    let p = standing(&r).await;
    assert!(
        p.state == PlanState::Over && p.shared.len() == 1 && !p.shared[0].sharing,
        "{p:?}"
    );
    // The command reads the same through the daemon; an older answer only when it is asked for one.
    let asked = a.api(PlanGetParams::default()).await.unwrap();
    assert_eq!((asked.state, asked.shared), (PlanState::Over, p.shared.clone()));
    let kept = PlanGetParams {
        max_age_secs: Some(3600),
    };
    assert_eq!(a.api(kept).await.unwrap().state, PlanState::Over);
    assert_eq!(
        b.api(PlanGetParams::default()).await.unwrap().state,
        PlanState::New,
        "Bob's own plan, not Alice's"
    );
    assert!(a.channel_to(&a2), "the owner's own computers go on");
    assert!(a.online().await);
    let m = b.api(MembersParams::default()).await.unwrap();
    assert_eq!(m.members.len(), 2, "nothing was taken from anybody");

    // Nobody new gets in, whatever the invite says: the owner is asked.
    let c = node("c-box").await;
    c.login(&r, "Carol").await;
    let link = a.invite(1).await.link;
    assert!(!wants_in(&c, &link).await, "she waits");
    let item = a
        .wait_inbox(
            |i| matches!(&i.item, InboxItemKind::MachineJoin { name, new_member: true, .. } if name == "Carol"),
        )
        .await;
    let e = allow(&a, &item).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Conflict, "{e:?}");
    assert!(e.message.contains("your trial is over"), "{e:?}");
    assert!(a.inbox().await.iter().any(|i| i.id == item.id), "she still waits");

    r.set_subscription(&alice(), Some(pays(5))).await;
    // Bob's computer would try again by itself within a minute.
    b.restart().await;
    connected(&a, &b).await;
    allow(&a, &item).await.unwrap();
    wait_for("Carol is in", 30, || {
        !c.d.workspace_ids().is_empty() && a.channel_to(&c)
    })
    .await;
    connected(&b, &c).await;
    let p = standing(&r).await;
    assert!(
        p.state == PlanState::Paid && p.shared.len() == 1 && p.shared[0].sharing,
        "{p:?}"
    );
    drop((a, a2, b, c));
    r.shutdown().await;
}

/// Before the plan starts nothing is different, and a team of that time goes on when it does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_team_from_before_the_plan_goes_on_when_it_starts() {
    let starts = now() + 9_000;
    let r = relay_with(PlanConfig::new(starts)).await;
    let (a, b) = team(&r).await;
    let p = wait_plan(&r, "the relay knows the team", |p| p.shared.len() == 1).await;
    assert_eq!(p.state, PlanState::Later);
    let mut p = p;
    while p.state == PlanState::Later {
        tokio::time::sleep(Duration::from_millis(200)).await;
        p = standing(&r).await;
    }
    assert_eq!(p.state, PlanState::Trial, "{p:?}");
    assert!(p.shared[0].sharing, "{p:?}");
    assert_eq!(p.until, Some(starts + PlanConfig::new(starts).trial_ms));
    // An absence: watch that the channel stays.
    let until = Instant::now() + Duration::from_secs(4);
    while Instant::now() < until {
        assert!(a.channel_to(&b) && b.channel_to(&a));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop((a, b));
    r.shutdown().await;
}

/// A deleted workspace gives its place back, also when the relay was away while it was deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deleted_workspace_takes_no_place() {
    let relay = |port, key| {
        smurg_relay_dev::spawn(DevRelayConfig {
            port,
            signing_key: Some(key),
            plan: Some(PlanConfig::new(1)),
            ..DevRelayConfig::default()
        })
    };
    let key = smurg_relay_dev::generate_signing_key().unwrap();
    let r = relay(0, key.clone()).await.unwrap();
    let (mut a, b) = team(&r).await;
    assert_eq!(standing(&r).await.shared.len(), 1);
    let remove = |ws| WorkspaceRemoveParams {
        workspace: ws,
        force: true,
    };
    a.api(remove(a.ws())).await.unwrap();
    assert!(standing(&r).await.shared.is_empty());
    let left = || std::fs::read_to_string(a.home.join("ended.json")).unwrap_or_default();
    wait_for("nothing is left to tell", 5, || left().trim() == "[]").await;

    // Logged out while it is deleted: the relay hears it after the next login of that account.
    let ws = a.create().await;
    a.wait_online().await;
    b.api(remove(b.ws())).await.unwrap();
    b.join(&a.invite(1).await.link).await.unwrap();
    wait_plan(&r, "it takes a place", |p| p.shared.len() == 1).await;
    a.api(LogoutParams {}).await.unwrap();
    a.api(remove(ws)).await.unwrap();
    a.login(&r, "Eve").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(standing(&r).await.shared.len(), 1, "not from another account");
    a.api(LogoutParams {}).await.unwrap();
    a.login(&r, "Alice").await;
    wait_plan(&r, "the place is back", |p| p.shared.is_empty()).await;

    let ws = a.create().await;
    a.wait_online().await;
    let port = r.addr.port();
    r.shutdown().await;
    a.api(remove(ws)).await.unwrap();
    wait_for("the relay has to be told", 5, || left().contains(&ws.to_string())).await;
    // A relay at the same address again. It lost everything, so its answer is that it never heard of
    // that workspace: that settles it as well.
    let r = relay(port, key).await.unwrap();
    a.restart().await;
    let file = a.home.join("ended.json");
    wait_for("the relay was told", 10, || {
        std::fs::read_to_string(&file).unwrap().trim() == "[]"
    })
    .await;
    drop((a, b));
    r.shutdown().await;
}

/// The same at a relay that runs already: the real Worker under `wrangler dev` with a trial of 25 seconds
/// (docs/DEVELOPMENT.md, "The relay Worker").
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs SMURG_RELAY_PLAN_URL"]
async fn a_running_relay_with_a_plan() {
    let url = std::env::var("SMURG_RELAY_PLAN_URL").expect("SMURG_RELAY_PLAN_URL");
    // Nobody of an earlier run: they had their trial.
    let run = now();
    let login = async |n: &Node, who: &str| {
        n.api(LoginDevParams {
            relay: Some(url.clone()),
            name: who.to_string(),
            email: format!("{}-{run}@example.com", who.to_lowercase()),
        })
        .await
        .unwrap();
    };
    let plan = async |n: &Node| {
        let saved = std::fs::read_to_string(n.home.join("credentials.json")).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
        let auth = format!("Bearer {}", saved["session_token"].as_str().unwrap());
        let (status, _, body) = web::http(&url, "GET", "/api/plan", &[("authorization", &auth)], "").await;
        assert_eq!(status, 200, "{body}");
        let json = &body[body.find('{').unwrap()..=body.rfind('}').unwrap()];
        serde_json::from_str::<PlanResponse>(json).unwrap()
    };
    let (a, a2, b, c) = (
        node("a-box").await,
        node("a2-box").await,
        node("b-box").await,
        node("c-box").await,
    );
    login(&a, "Alice").await;
    login(&a2, "Alice").await;
    login(&b, "Bob").await;
    login(&c, "Carol").await;
    let ws = a.create().await;
    a.wait_online().await;
    own_computer(&a, &a2).await;
    connected(&a, &a2).await;
    assert_eq!(plan(&a).await.state, PlanState::New);
    b.join(&a.invite(1).await.link).await.unwrap();
    connected(&a, &b).await;
    let p = plan(&a).await;
    assert!(
        p.state == PlanState::Trial && p.shared.len() == 1 && p.shared[0].sharing,
        "{p:?}"
    );
    assert_eq!(plan(&b).await.shared.len(), 0, "it is the owner's place");
    // The relay looks by itself when the trial is over (the room's alarm).
    wait_for("Bob's computer is out", 45, || {
        !a.channel_to(&b) && !b.channel_to(&a)
    })
    .await;
    assert_eq!(plan(&a).await.state, PlanState::Over);
    assert!(a.channel_to(&a2) && a.online().await);
    assert!(!wants_in(&c, &a.invite(1).await.link).await);
    let item = a
        .wait_inbox(|i| matches!(&i.item, InboxItemKind::MachineJoin { new_member: true, .. }))
        .await;
    let e = allow(&a, &item).await.unwrap_err();
    assert!(e.message.contains("your trial is over"), "{e:?}");
    a.api(WorkspaceRemoveParams {
        workspace: ws,
        force: true,
    })
    .await
    .unwrap();
    assert!(plan(&a).await.shared.is_empty());
}
