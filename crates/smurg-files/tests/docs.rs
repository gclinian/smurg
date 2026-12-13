//! The document engine: sync, updates, awareness, roles, the disk rules and interop with the real
//! JavaScript yjs / y-protocols (fixtures in tests/fixtures/yjs_vectors.json, made by
//! tests/fixtures/gen_yjs_vectors.cjs with the repo's node_modules).

#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers panic on failure
use smurg_files::{Delivery, DocMsg, Docs, DocsConfig, FileTree, IgnoreOptions, Roots, TEXT_NAME};
use smurg_proto::ErrorCode;
use smurg_proto::peer::MAX_FILE_BYTES;
use smurg_proto::types::{FileRef, Role};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use yrs::sync::SyncMessage;
use yrs::sync::awareness::AwarenessUpdate;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{Assoc, Doc, GetString, IndexedSequence, ReadTxn, StateVector, Text, Transact, Update};

const OWNER: Role = Role::Agent;

type C = &'static str;

struct Env {
    _t: tempfile::TempDir,
    root: PathBuf,
    docs: Docs<C>,
    rx: mpsc::Receiver<Delivery<C>>,
}

/// Disk work only when the test calls `maintain()` (the driver's tick is an hour).
fn manual() -> DocsConfig {
    DocsConfig {
        save_delay: Duration::from_millis(0),
        idle_drop: Duration::from_millis(0),
        tick: Duration::from_secs(3600),
        ..DocsConfig::default()
    }
}

fn env_with(cfg: DocsConfig, files: &[(&str, &[u8])]) -> Env {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("ws");
    std::fs::create_dir_all(&root).unwrap();
    for (p, c) in files {
        std::fs::write(root.join(p), c).unwrap();
    }
    let tree = Arc::new(FileTree::new(
        Roots::new(&root).unwrap(),
        IgnoreOptions { global: false },
    ));
    let (docs, rx) = Docs::new(tree, cfg);
    Env {
        _t: t,
        root,
        docs,
        rx,
    }
}

fn f(p: &str) -> FileRef {
    FileRef {
        worktree: None,
        path: p.into(),
    }
}

/// A simulated y-monaco client: its own Y.Doc, a fresh one per open.
struct Client {
    doc: Doc,
}

impl Client {
    fn from_state(state: &[u8]) -> Client {
        let doc = Doc::new();
        doc.get_or_insert_text(TEXT_NAME);
        doc.transact_mut()
            .apply_update(Update::decode_v1(state).unwrap())
            .unwrap();
        Client { doc }
    }
    fn text(&self) -> String {
        let t = self.doc.get_or_insert_text(TEXT_NAME);
        t.get_string(&self.doc.transact())
    }
    /// Makes a local edit and returns its update.
    fn edit(&self, f: impl FnOnce(&yrs::TextRef, &mut yrs::TransactionMut)) -> Vec<u8> {
        let t = self.doc.get_or_insert_text(TEXT_NAME);
        let mut txn = self.doc.transact_mut();
        f(&t, &mut txn);
        txn.encode_update_v1()
    }
    fn apply(&self, update: &[u8]) {
        self.doc
            .transact_mut()
            .apply_update(Update::decode_v1(update).unwrap())
            .unwrap();
    }
    fn apply_all(&self, me: C, ds: &[Delivery<C>]) {
        for d in ds.iter().filter(|d| d.to == me) {
            if let DocMsg::Update(u) = &d.msg {
                self.apply(u);
            }
        }
    }
    fn step1(&self) -> Vec<u8> {
        SyncMessage::SyncStep1(self.doc.transact().state_vector()).encode_v1()
    }
}

fn updates_for(ds: &[Delivery<C>], who: C) -> Vec<Vec<u8>> {
    ds.iter()
        .filter(|d| d.to == who)
        .filter_map(|d| match &d.msg {
            DocMsg::Update(u) => Some(u.clone()),
            _ => None,
        })
        .collect()
}

fn drain(rx: &mut mpsc::Receiver<Delivery<C>>) -> Vec<Delivery<C>> {
    let mut v = Vec::new();
    while let Ok(d) = rx.try_recv() {
        v.push(d);
    }
    v
}

#[tokio::test]
async fn two_clients_edit_concurrently_and_converge() {
    let e = env_with(manual(), &[("a.txt", b"hello world\n")]);
    let oa = e.docs.open("a", OWNER, f("a.txt")).await.unwrap();
    let ob = e.docs.open("b", Role::Editor, f("a.txt")).await.unwrap();
    assert!(oa.writable && ob.writable);
    let a = Client::from_state(&oa.state);
    let b = Client::from_state(&ob.state);
    assert_eq!(a.text(), "hello world\n");
    // Concurrent: neither has seen the other's edit.
    let ua = a.edit(|t, txn| t.insert(txn, 0, "A: "));
    let ub = b.edit(|t, txn| {
        t.remove_range(txn, 6, 5);
        t.insert(txn, 6, "there");
    });
    let to_b = e.docs.update(&"a", OWNER, &f("a.txt"), &ua).unwrap();
    let to_a = e.docs.update(&"b", Role::Editor, &f("a.txt"), &ub).unwrap();
    assert!(to_b.iter().all(|d| d.to == "b") && !to_b.is_empty());
    assert!(to_a.iter().all(|d| d.to == "a") && !to_a.is_empty());
    b.apply_all("b", &to_b);
    a.apply_all("a", &to_a);
    let server = e.docs.text(&"a", &f("a.txt")).unwrap();
    assert_eq!(a.text(), server);
    assert_eq!(b.text(), server);
    assert_eq!(server, "A: hello there\n");
    // A step 1 from a client that missed updates gets them in step 2.
    let c = Client::from_state(&e.docs.open("c", OWNER, f("a.txt")).await.unwrap().state);
    let late = Client {
        doc: {
            let d = Doc::new();
            d.get_or_insert_text(TEXT_NAME);
            d.transact_mut()
                .apply_update(Update::decode_v1(&oa.state).unwrap())
                .unwrap();
            d
        },
    };
    let r = e.docs.sync(&"a", OWNER, &f("a.txt"), &late.step1()).unwrap();
    match SyncMessage::decode_v1(&r.reply.unwrap()).unwrap() {
        SyncMessage::SyncStep2(u) => late.apply(&u),
        m => panic!("{m:?}"),
    }
    assert_eq!(late.text(), server);
    assert_eq!(c.text(), server);
}

#[tokio::test]
async fn viewer_may_read_sync_and_point_but_not_edit() {
    let e = env_with(manual(), &[("a.txt", b"abc")]);
    let oe = e.docs.open("ed", OWNER, f("a.txt")).await.unwrap();
    let ed = Client::from_state(&oe.state);
    // Make a deletion so the state has a delete set.
    let u = ed.edit(|t, txn| t.remove_range(txn, 0, 1));
    e.docs.update(&"ed", OWNER, &f("a.txt"), &u).unwrap();
    let ov = e.docs.open("v", Role::Viewer, f("a.txt")).await.unwrap();
    assert!(!ov.writable);
    let v = Client::from_state(&ov.state);
    assert_eq!(v.text(), "bc");
    // A viewer's step 2 that brings nothing (it carries the delete set) is accepted.
    let noop = v.doc.transact().encode_diff_v1(&StateVector::default());
    let r = e.docs.sync(
        &"v",
        Role::Viewer,
        &f("a.txt"),
        &SyncMessage::SyncStep2(noop).encode_v1(),
    );
    assert!(r.unwrap().deliveries.is_empty());
    // Step 1 is answered.
    assert!(
        e.docs
            .sync(&"v", Role::Viewer, &f("a.txt"), &v.step1())
            .unwrap()
            .reply
            .is_some()
    );
    // A real edit is refused, through `update` and through `sync`, and changes nothing.
    let edit = v.edit(|t, txn| t.insert(txn, 0, "VIEWER"));
    let err = e.docs.update(&"v", Role::Viewer, &f("a.txt"), &edit).unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    let err = e
        .docs
        .sync(
            &"v",
            Role::Viewer,
            &f("a.txt"),
            &SyncMessage::Update(edit.clone()).encode_v1(),
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    let err = e
        .docs
        .sync(
            &"v",
            Role::Viewer,
            &f("a.txt"),
            &SyncMessage::SyncStep2(edit).encode_v1(),
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(e.docs.text(&"ed", &f("a.txt")).unwrap(), "bc");
    // Awareness from a viewer is relayed.
    let aw = hex::decode(fixtures()["awareness_update"].as_str().unwrap()).unwrap();
    let ds = e.docs.awareness(&"v", Role::Viewer, &f("a.txt"), &aw).unwrap();
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].to, "ed");
}

#[tokio::test]
async fn bad_updates_are_refused_without_poisoning() {
    let e = env_with(manual(), &[("a.txt", b"abc")]);
    let a = Client::from_state(&e.docs.open("a", OWNER, f("a.txt")).await.unwrap().state);
    for junk in [
        &b""[..],
        &[0xff; 3],
        &[1, 2, 3, 4, 5, 6, 7],
        &[0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0x0f],
    ] {
        // Refused, or (bytes that decode as an empty update) a no-op that reaches no one.
        match e.docs.update(&"a", OWNER, &f("a.txt"), junk) {
            Err(err) => assert!(
                matches!(err.code, ErrorCode::BadRequest | ErrorCode::Conflict),
                "{junk:?}: {err}"
            ),
            Ok(ds) => assert!(ds.is_empty(), "{junk:?}"),
        }
        if let Ok(r) = e.docs.sync(&"a", OWNER, &f("a.txt"), junk) {
            assert!(r.deliveries.is_empty(), "{junk:?}");
        }
        assert_eq!(e.docs.text(&"a", &f("a.txt")).unwrap(), "abc");
    }
    // An update from an unrelated document (missing dependencies) is a conflict and is not kept.
    let other = Doc::new();
    let t = other.get_or_insert_text(TEXT_NAME);
    t.insert(&mut other.transact_mut(), 0, "zzz");
    let mut tx = other.transact_mut();
    t.insert(&mut tx, 1, "y");
    let dependent = tx.encode_update_v1();
    drop(tx);
    let err = e.docs.update(&"a", OWNER, &f("a.txt"), &dependent).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(e.docs.text(&"a", &f("a.txt")).unwrap(), "abc");
    // Still works.
    let u = a.edit(|t, txn| t.insert(txn, 3, "d"));
    e.docs.update(&"a", OWNER, &f("a.txt"), &u).unwrap();
    assert_eq!(e.docs.text(&"a", &f("a.txt")).unwrap(), "abcd");
    // Not open by this client; too large.
    assert_eq!(
        e.docs.update(&"zz", OWNER, &f("a.txt"), &u).unwrap_err().code,
        ErrorCode::NotFound
    );
    let big = vec![0u8; MAX_FILE_BYTES + 128 * 1024];
    assert_eq!(
        e.docs.update(&"a", OWNER, &f("a.txt"), &big).unwrap_err().code,
        ErrorCode::TooLarge
    );
}

#[tokio::test]
async fn open_refuses_binary_large_and_non_utf8() {
    let big = vec![b'a'; MAX_FILE_BYTES + 1];
    let e = env_with(
        manual(),
        &[
            ("bin", &[0u8, 1, 2]),
            ("latin1", &[0x63, 0xe9]),
            ("big", &big),
            ("ok", b""),
        ],
    );
    for (p, code) in [
        ("bin", ErrorCode::BadRequest),
        ("latin1", ErrorCode::BadRequest),
        ("big", ErrorCode::TooLarge),
        ("missing", ErrorCode::NotFound),
        ("../x", ErrorCode::BadRequest),
    ] {
        let err = e.docs.open("a", OWNER, f(p)).await.unwrap_err();
        assert_eq!(err.code, code, "{p}: {err}");
    }
    let o = e.docs.open("a", OWNER, f("ok")).await.unwrap();
    assert_eq!(Client::from_state(&o.state).text(), "");
}

#[tokio::test]
async fn writes_back_after_the_quiet_second() {
    let cfg = DocsConfig {
        save_delay: Duration::from_millis(400),
        tick: Duration::from_millis(50),
        ..DocsConfig::default()
    };
    // CRLF and no final newline: both stay as the file has them.
    let e = env_with(cfg, &[("a.txt", b"one\r\ntwo")]);
    let o = e.docs.open("a", OWNER, f("a.txt")).await.unwrap();
    let a = Client::from_state(&o.state);
    assert_eq!(a.text(), "one\r\ntwo");
    let mtime = std::fs::metadata(e.root.join("a.txt"))
        .unwrap()
        .modified()
        .unwrap();
    for (i, ch) in ["!", "!", "!"].iter().enumerate() {
        let u = a.edit(|t, txn| t.insert(txn, 8 + i as u32, ch));
        e.docs.update(&"a", OWNER, &f("a.txt"), &u).unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    // Changes kept coming faster than the delay: not written yet.
    assert_eq!(std::fs::read(e.root.join("a.txt")).unwrap(), b"one\r\ntwo");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(std::fs::read(e.root.join("a.txt")).unwrap(), b"one\r\ntwo!!!");
    assert_ne!(
        std::fs::metadata(e.root.join("a.txt"))
            .unwrap()
            .modified()
            .unwrap(),
        mtime
    );
    // An edit and its undo leave the text as on disk: no write.
    let m2 = std::fs::metadata(e.root.join("a.txt"))
        .unwrap()
        .modified()
        .unwrap();
    let u = a.edit(|t, txn| t.insert(txn, 0, "x"));
    e.docs.update(&"a", OWNER, &f("a.txt"), &u).unwrap();
    let u = a.edit(|t, txn| t.remove_range(txn, 0, 1));
    e.docs.update(&"a", OWNER, &f("a.txt"), &u).unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        std::fs::metadata(e.root.join("a.txt"))
            .unwrap()
            .modified()
            .unwrap(),
        m2
    );
}

#[tokio::test]
async fn external_change_is_merged_minimally() {
    let base = "line one\nline two\nline three\n";
    let mut e = env_with(manual(), &[("a.txt", base.as_bytes())]);
    let o = e.docs.open("a", OWNER, f("a.txt")).await.unwrap();
    let a = Client::from_state(&o.state);
    // A cursor at the start of "line three" (a relative position, as y-monaco keeps them).
    let t = a.doc.get_or_insert_text(TEXT_NAME);
    let cursor = t.sticky_index(&a.doc.transact(), 18, Assoc::After).unwrap();
    std::fs::write(e.root.join("a.txt"), "line one\nline 2\nline three\n").unwrap();
    e.docs.maintain().await;
    let ds = drain(&mut e.rx);
    let ups = updates_for(&ds, "a");
    assert_eq!(ups.len(), 1, "{ds:?}");
    assert!(ups[0].len() < 60, "not a minimal diff: {} bytes", ups[0].len());
    a.apply(&ups[0]);
    assert_eq!(a.text(), "line one\nline 2\nline three\n");
    let off = cursor.get_offset(&a.doc.transact()).unwrap();
    assert_eq!(off.index, 16, "the cursor still sits before \"line three\"");
    // Not unsaved: nothing is written back.
    e.docs.maintain().await;
    assert_eq!(
        std::fs::read_to_string(e.root.join("a.txt")).unwrap(),
        "line one\nline 2\nline three\n"
    );
    assert!(drain(&mut e.rx).is_empty());
}

#[tokio::test]
async fn both_changed_the_document_wins_and_the_conflict_is_reported_once() {
    let cfg = DocsConfig {
        save_delay: Duration::from_secs(3600),
        ..manual()
    };
    let mut e = env_with(cfg, &[("a.txt", b"base\n")]);
    let a = Client::from_state(&e.docs.open("a", OWNER, f("a.txt")).await.unwrap().state);
    let _b = e.docs.open("b", OWNER, f("a.txt")).await.unwrap();
    let u = a.edit(|t, txn| t.insert(txn, 0, "doc "));
    e.docs.update(&"a", OWNER, &f("a.txt"), &u).unwrap();
    std::fs::write(e.root.join("a.txt"), "disk\n").unwrap();
    e.docs.maintain().await;
    let ds = drain(&mut e.rx);
    let conflicts: Vec<_> = ds
        .iter()
        .filter(|d| matches!(d.msg, DocMsg::Conflict(_)))
        .collect();
    assert_eq!(conflicts.len(), 2, "one per client: {ds:?}");
    // The document wins and is written now (whatever the delay).
    assert_eq!(e.docs.text(&"a", &f("a.txt")).unwrap(), "doc base\n");
    assert_eq!(
        std::fs::read_to_string(e.root.join("a.txt")).unwrap(),
        "doc base\n"
    );
    e.docs.maintain().await;
    assert!(
        drain(&mut e.rx)
            .iter()
            .all(|d| !matches!(d.msg, DocMsg::Conflict(_)))
    );
}

#[tokio::test]
async fn deleted_file_closes_and_idle_document_is_dropped_then_reopened() {
    let mut e = env_with(manual(), &[("a.txt", b"one"), ("b.txt", b"bee")]);
    let a = Client::from_state(&e.docs.open("a", OWNER, f("a.txt")).await.unwrap().state);
    e.docs.open("a", OWNER, f("b.txt")).await.unwrap();
    std::fs::remove_file(e.root.join("b.txt")).unwrap();
    e.docs.maintain().await;
    let ds = drain(&mut e.rx);
    assert!(
        ds.iter().any(|d| d.msg == DocMsg::Closed && d.file == f("b.txt")),
        "{ds:?}"
    );
    assert_eq!(e.docs.open_documents(), [("a.txt".to_string(), 1)]);
    // An unsaved edit, then the client goes away: saved, then dropped.
    let u = a.edit(|t, txn| t.insert(txn, 3, " two"));
    e.docs.update(&"a", OWNER, &f("a.txt"), &u).unwrap();
    e.docs.client_gone(&"a");
    e.docs.maintain().await;
    assert_eq!(std::fs::read_to_string(e.root.join("a.txt")).unwrap(), "one two");
    e.docs.maintain().await;
    assert!(e.docs.open_documents().is_empty());
    assert!(e.docs.text(&"a", &f("a.txt")).is_err());
    // Reopen: a fresh document from the file.
    std::fs::write(e.root.join("a.txt"), "one two three").unwrap();
    let o = e.docs.open("a", OWNER, f("a.txt")).await.unwrap();
    assert_eq!(Client::from_state(&o.state).text(), "one two three");
    // The old client's state does not apply to the new document: refused, not duplicated.
    let stale = a.edit(|t, txn| t.insert(txn, 0, ">"));
    let r = e.docs.update(&"a", OWNER, &f("a.txt"), &stale);
    assert_eq!(r.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(e.docs.text(&"a", &f("a.txt")).unwrap(), "one two three");
}

#[tokio::test]
async fn save_failure_is_reported_once() {
    let mut e = env_with(manual(), &[("a.txt", b"x")]);
    let a = Client::from_state(&e.docs.open("a", OWNER, f("a.txt")).await.unwrap().state);
    let big = "y".repeat(MAX_FILE_BYTES);
    let u = a.edit(|t, txn| t.insert(txn, 1, &big));
    e.docs.update(&"a", OWNER, &f("a.txt"), &u).unwrap();
    e.docs.maintain().await;
    e.docs.maintain().await;
    let ds = drain(&mut e.rx);
    let fails = ds
        .iter()
        .filter(|d| matches!(d.msg, DocMsg::SaveFailed(_)))
        .count();
    assert_eq!(fails, 1, "{ds:?}");
    assert_eq!(std::fs::read(e.root.join("a.txt")).unwrap(), b"x");
}

#[tokio::test]
async fn limits_on_documents_clients_and_awareness() {
    let cfg = DocsConfig {
        max_docs: 1,
        max_clients_per_doc: 2,
        max_awareness_bytes: 100,
        max_awareness_ids_per_client: 1,
        ..manual()
    };
    let e = env_with(cfg, &[("a.txt", b"a"), ("b.txt", b"b")]);
    e.docs.open("1", OWNER, f("a.txt")).await.unwrap();
    e.docs.open("2", OWNER, f("a.txt")).await.unwrap();
    assert_eq!(
        e.docs.open("3", OWNER, f("a.txt")).await.unwrap_err().code,
        ErrorCode::TooLarge
    );
    assert_eq!(
        e.docs.open("1", OWNER, f("b.txt")).await.unwrap_err().code,
        ErrorCode::TooLarge
    );
    let big = vec![0u8; 101];
    assert_eq!(
        e.docs.awareness(&"1", OWNER, &f("a.txt"), &big).unwrap_err().code,
        ErrorCode::TooLarge
    );
    let two = AwarenessUpdate {
        clients: [(1u64, "{}"), (2u64, "{}")]
            .into_iter()
            .map(|(id, j)| {
                (
                    yrs::ClientID::new(id),
                    yrs::sync::awareness::AwarenessUpdateEntry {
                        clock: 1,
                        json: j.into(),
                    },
                )
            })
            .collect(),
    };
    let err = e
        .docs
        .awareness(&"1", OWNER, &f("a.txt"), &two.encode_v1())
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::TooLarge);
    assert_eq!(
        e.docs
            .awareness(&"1", OWNER, &f("a.txt"), &[0xff])
            .unwrap_err()
            .code,
        ErrorCode::BadRequest
    );
}

fn fixtures() -> serde_json::Value {
    serde_json::from_str(include_str!("fixtures/yjs_vectors.json")).unwrap()
}

fn fx(name: &str) -> Vec<u8> {
    hex::decode(fixtures()[name].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn interop_with_javascript_yjs_updates_and_sync_messages() {
    let v = fixtures();
    let base = v["base_text"].as_str().unwrap();
    let merged = v["merged_text"].as_str().unwrap();
    let e = env_with(manual(), &[("js.txt", b""), ("js2.txt", b"")]);
    e.docs.open("js", OWNER, f("js.txt")).await.unwrap();
    e.docs.open("other", OWNER, f("js.txt")).await.unwrap();
    // A JS client's whole document as an update (Y.encodeStateAsUpdate).
    let ds = e
        .docs
        .update(&"js", OWNER, &f("js.txt"), &fx("a_full_update"))
        .unwrap();
    assert_eq!(e.docs.text(&"js", &f("js.txt")).unwrap(), base);
    assert_eq!(updates_for(&ds, "other").len(), 1);
    // A concurrent edit from another JS client (a plain update), and one as a y-protocols update
    // message (writeUpdate) through `sync`.
    e.docs.update(&"js", OWNER, &f("js.txt"), &fx("b_edit")).unwrap();
    let r = e
        .docs
        .sync(&"js", OWNER, &f("js.txt"), &fx("a_edit_sync_update"))
        .unwrap();
    assert!(r.reply.is_none());
    assert_eq!(updates_for(&r.deliveries, "other").len(), 1);
    assert_eq!(
        e.docs.text(&"js", &f("js.txt")).unwrap(),
        merged,
        "same text as yjs"
    );
    // A JS sync step 1 (writeSyncStep1 of an empty doc) gets a step 2 that a fresh doc applies.
    let r = e
        .docs
        .sync(&"js", OWNER, &f("js.txt"), &fx("empty_sync_step1"))
        .unwrap();
    let reply = r.reply.unwrap();
    assert_eq!(reply[0], 1, "message type: sync step 2");
    match SyncMessage::decode_v1(&reply).unwrap() {
        SyncMessage::SyncStep2(u) => {
            let c = Client::from_state(&u);
            assert_eq!(c.text(), merged);
        }
        m => panic!("{m:?}"),
    }
    // A JS step 1 with a state vector, and a JS step 2 into another document.
    assert!(
        e.docs
            .sync(&"js", OWNER, &f("js.txt"), &fx("a_sync_step1"))
            .unwrap()
            .reply
            .is_some()
    );
    e.docs.open("js", OWNER, f("js2.txt")).await.unwrap();
    e.docs
        .sync(&"js", OWNER, &f("js2.txt"), &fx("a_sync_step2_for_empty"))
        .unwrap();
    assert_eq!(e.docs.text(&"js", &f("js2.txt")).unwrap(), merged);
    // Our step 1 has the y-protocols layout: type 0, then the state vector as a byte array.
    let ours = SyncMessage::SyncStep1(StateVector::default()).encode_v1();
    assert_eq!(ours, fx("empty_sync_step1"));
}

#[tokio::test]
async fn interop_with_javascript_awareness_and_removal_on_close() {
    let e = env_with(manual(), &[("a.txt", b"a")]);
    e.docs.open("js", OWNER, f("a.txt")).await.unwrap();
    e.docs.open("peer", Role::Viewer, f("a.txt")).await.unwrap();
    let up = fx("awareness_update");
    let ds = e.docs.awareness(&"js", OWNER, &f("a.txt"), &up).unwrap();
    assert_eq!(
        ds,
        [Delivery {
            to: "peer",
            file: f("a.txt"),
            msg: DocMsg::Awareness(up.clone())
        }]
    );
    // Another client may not speak for that awareness id.
    let err = e
        .docs
        .awareness(&"peer", Role::Viewer, &f("a.txt"), &fx("awareness_removal"))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    // A late opener gets the current states.
    let o = e.docs.open("late", OWNER, f("a.txt")).await.unwrap();
    match &o.deliveries[..] {
        [
            Delivery {
                to: "late",
                msg: DocMsg::Awareness(b),
                ..
            },
        ] => {
            let u = AwarenessUpdate::decode_v1(b).unwrap();
            let id = yrs::ClientID::new(fixtures()["awareness_client"].as_u64().unwrap());
            assert!(u.clients[&id].json.contains("\"ian\""));
        }
        other => panic!("{other:?}"),
    }
    // When the JS client closes, the others get exactly the removal y-protocols itself would send.
    let ds = e.docs.close(&"js", &f("a.txt"));
    assert_eq!(ds.len(), 2);
    for d in &ds {
        assert_eq!(d.msg, DocMsg::Awareness(fx("awareness_removal")));
    }
    // Disconnecting without close does the same.
    e.docs.open("js", OWNER, f("a.txt")).await.unwrap();
    e.docs.awareness(&"js", OWNER, &f("a.txt"), &up).unwrap();
    let ds = e.docs.client_gone(&"js");
    assert!(
        ds.iter()
            .all(|d| d.msg == DocMsg::Awareness(fx("awareness_removal")))
            && ds.len() == 2
    );
    assert!(
        e.docs.close(&"js", &f("a.txt")).is_empty(),
        "closing twice is harmless"
    );
}

/// One file opened under two names (a link inside the folder) is one document.
#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn aliases_share_one_document() {
    let e = env_with(manual(), &[("a.txt", b"x")]);
    std::os::unix::fs::symlink("a.txt", e.root.join("alias.txt")).unwrap();
    let a = Client::from_state(&e.docs.open("a", OWNER, f("a.txt")).await.unwrap().state);
    e.docs.open("b", OWNER, f("alias.txt")).await.unwrap();
    assert_eq!(e.docs.open_documents().len(), 1);
    let u = a.edit(|t, txn| t.insert(txn, 1, "y"));
    let ds = e.docs.update(&"a", OWNER, &f("a.txt"), &u).unwrap();
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].file, f("alias.txt"), "each client hears the name it used");
}

/// Writes our reply bytes for the JavaScript cross-check (tests/fixtures/check_rust_output.cjs) when
/// SMURG_FILES_EXPORT names a file.
#[tokio::test]
async fn export_for_javascript_check() {
    let Ok(path) = std::env::var("SMURG_FILES_EXPORT") else {
        return;
    };
    let mut e = env_with(manual(), &[("a.txt", "héllo\r\nwörld 😀".as_bytes())]);
    let o = e.docs.open("a", OWNER, f("a.txt")).await.unwrap();
    let step2 = e
        .docs
        .sync(&"a", OWNER, &f("a.txt"), &fx("empty_sync_step1"))
        .unwrap()
        .reply
        .unwrap();
    std::fs::write(e.root.join("a.txt"), "héllo\r\nbrave wörld 😀\n").unwrap();
    e.docs.maintain().await;
    let ups = updates_for(&drain(&mut e.rx), "a");
    let out = serde_json::json!({
        "state": hex::encode(&o.state),
        "step2": hex::encode(&step2),
        "disk_update": hex::encode(&ups[0]),
        "text_after": "héllo\r\nbrave wörld 😀\n",
    });
    std::fs::write(path, out.to_string()).unwrap();
}

/// A worktree removed from the roots closes its documents (nothing is written there any more).
#[tokio::test]
async fn removed_worktree_closes_its_documents() {
    let t = tempfile::tempdir().unwrap();
    let main = t.path().join("ws");
    let wt = t.path().join("wt");
    std::fs::create_dir_all(&main).unwrap();
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join("a.txt"), "a").unwrap();
    let roots = Roots::new(&main).unwrap().with_worktree("w", &wt).unwrap();
    let tree = Arc::new(FileTree::new(roots, IgnoreOptions { global: false }));
    let (docs, mut rx) = Docs::<C>::new(tree.clone(), manual());
    let file = FileRef {
        worktree: Some("w".into()),
        path: "a.txt".into(),
    };
    docs.open("a", OWNER, file.clone()).await.unwrap();
    tree.set_roots(Roots::new(&main).unwrap());
    docs.maintain().await;
    assert!(
        drain(&mut rx)
            .iter()
            .any(|d| d.msg == DocMsg::Closed && d.file == file)
    );
    assert!(docs.open_documents().is_empty());
    assert_eq!(
        docs.open("a", OWNER, file).await.unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn saved_and_reloaded_reach_every_client() {
    let mut e = env_with(manual(), &[("a.txt", b"one\n")]);
    let a = Client::from_state(&e.docs.open("a", OWNER, f("a.txt")).await.unwrap().state);
    let _b = e.docs.open("b", OWNER, f("a.txt")).await.unwrap();
    let u = a.edit(|t, txn| t.insert(txn, 0, "zero "));
    e.docs.update(&"a", OWNER, &f("a.txt"), &u).unwrap();
    e.docs.maintain().await;
    assert_eq!(
        std::fs::read_to_string(e.root.join("a.txt")).unwrap(),
        "zero one\n"
    );
    let ds = drain(&mut e.rx);
    let saved: Vec<C> = ds
        .iter()
        .filter(|d| d.msg == DocMsg::Saved)
        .map(|d| d.to)
        .collect();
    assert_eq!(saved, vec!["a", "b"], "{ds:?}");
    // A change on disk: the update, then `reloaded`, to both.
    std::fs::write(e.root.join("a.txt"), "zero one two\n").unwrap();
    e.docs.maintain().await;
    let ds = drain(&mut e.rx);
    for who in ["a", "b"] {
        let mine: Vec<&DocMsg> = ds.iter().filter(|d| d.to == who).map(|d| &d.msg).collect();
        assert_eq!(mine.len(), 2, "{ds:?}");
        assert!(
            matches!(mine[0], DocMsg::Update(_)) && *mine[1] == DocMsg::Reloaded,
            "{ds:?}"
        );
    }
    assert!(
        !ds.iter().any(|d| d.msg == DocMsg::Saved),
        "a reload is not a save: {ds:?}"
    );
}

#[tokio::test]
async fn open_limited_counts_the_documents_of_one_client() {
    use smurg_files::Access;
    let e = env_with(
        manual(),
        &[
            ("1.txt", b"1"),
            ("2.txt", b"2"),
            ("3.txt", b"3"),
            (".env", b"S=1"),
        ],
    );
    let peer = Access::peer(Role::Viewer);
    e.docs.open_limited("p", peer, f("1.txt"), Some(2)).await.unwrap();
    e.docs.open_limited("p", peer, f("2.txt"), Some(2)).await.unwrap();
    // Opening one of its documents again is fine; a third is not.
    e.docs.open_limited("p", peer, f("1.txt"), Some(2)).await.unwrap();
    let err = e
        .docs
        .open_limited("p", peer, f("3.txt"), Some(2))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::TooLarge);
    // Another client is counted on its own; after a close there is room again.
    e.docs.open_limited("q", peer, f("3.txt"), Some(2)).await.unwrap();
    e.docs.close(&"p", &f("2.txt"));
    e.docs.open_limited("p", peer, f("3.txt"), Some(2)).await.unwrap();
    assert_eq!(e.docs.files_of(&"p"), vec![f("1.txt"), f("3.txt")]);
    // The secret rule applies to documents too; the owner opens the file.
    let err = e.docs.open("q", peer, f(".env")).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    e.docs.open("o", OWNER, f(".env")).await.unwrap();
}

#[test]
fn awareness_and_sync_helpers() {
    use smurg_files::{awareness_entries, awareness_removal, sync_message_update};
    let removal = awareness_removal(&[(7, 3), (9, 0)]).unwrap();
    let es = awareness_entries(&removal).unwrap();
    assert_eq!(es.len(), 2);
    assert!(es.iter().all(|e| e.removed));
    assert_eq!((es[0].id, es[0].clock), (7, 4));
    assert!(awareness_removal(&[]).is_none());
    assert!(awareness_entries(b"\xff\xff").is_err());
    let doc = Doc::new();
    let t = doc.get_or_insert_text(TEXT_NAME);
    t.insert(&mut doc.transact_mut(), 0, "x");
    let u = doc.transact().encode_state_as_update_v1(&StateVector::default());
    assert_eq!(
        sync_message_update(&SyncMessage::Update(u.clone()).encode_v1()),
        Some(u.clone())
    );
    assert_eq!(
        sync_message_update(&SyncMessage::SyncStep2(u.clone()).encode_v1()),
        Some(u)
    );
    assert_eq!(
        sync_message_update(&SyncMessage::SyncStep1(StateVector::default()).encode_v1()),
        None
    );
    let _ = AwarenessUpdate::decode_v1(&removal).unwrap();
}

/// M5: a document with unsaved edits whose file disappears is kept, its clients are told once, and the
/// next save writes the file again; a document without unsaved edits is closed (as before).
#[tokio::test]
async fn unsaved_document_survives_its_file_disappearing() {
    use smurg_files::GONE_MESSAGE;
    // A long save delay: the edit stays unsaved while the file is deleted.
    let cfg = DocsConfig {
        save_delay: Duration::from_secs(3600),
        ..manual()
    };
    let mut e = env_with(cfg, &[("a.txt", b"one")]);
    let a = Client::from_state(&e.docs.open("a", OWNER, f("a.txt")).await.unwrap().state);
    e.docs.open("b", OWNER, f("a.txt")).await.unwrap();
    let u = a.edit(|t, txn| t.insert(txn, 3, " two"));
    e.docs.update(&"a", OWNER, &f("a.txt"), &u).unwrap();
    std::fs::remove_file(e.root.join("a.txt")).unwrap();
    e.docs.maintain().await;
    let ds = drain(&mut e.rx);
    assert!(!ds.iter().any(|d| d.msg == DocMsg::Closed), "{ds:?}");
    let told: Vec<C> = ds
        .iter()
        .filter(|d| d.msg == DocMsg::Conflict(GONE_MESSAGE.to_string()))
        .map(|d| d.to)
        .collect();
    assert_eq!(told, vec!["a", "b"], "{ds:?}");
    assert_eq!(e.docs.text(&"a", &f("a.txt")).unwrap(), "one two");
    assert!(!e.root.join("a.txt").exists(), "not written before the next save");
    // Told once only.
    e.docs.maintain().await;
    assert!(drain(&mut e.rx).is_empty());
    // The next save (here: forced by a flush) writes the file again.
    e.docs.flush().await;
    assert_eq!(std::fs::read_to_string(e.root.join("a.txt")).unwrap(), "one two");
    assert!(drain(&mut e.rx).iter().any(|d| d.msg == DocMsg::Saved));
    // Now saved: deleting the file again closes the document.
    std::fs::remove_file(e.root.join("a.txt")).unwrap();
    e.docs.maintain().await;
    assert!(drain(&mut e.rx).iter().any(|d| d.msg == DocMsg::Closed));
    assert!(e.docs.open_documents().is_empty());
}

/// M5: the folder went too (a branch switch, a removed folder): the document stays open with its text;
/// the save fails (reported once) until the folder exists again, then the file is written.
#[tokio::test]
async fn unsaved_document_waits_for_its_folder() {
    let mut e = env_with(manual(), &[]);
    std::fs::create_dir_all(e.root.join("sub")).unwrap();
    std::fs::write(e.root.join("sub/a.txt"), "one").unwrap();
    let a = Client::from_state(&e.docs.open("a", OWNER, f("sub/a.txt")).await.unwrap().state);
    let u = a.edit(|t, txn| t.insert(txn, 0, "zero "));
    e.docs.update(&"a", OWNER, &f("sub/a.txt"), &u).unwrap();
    std::fs::remove_dir_all(e.root.join("sub")).unwrap();
    e.docs.maintain().await;
    e.docs.maintain().await;
    let ds = drain(&mut e.rx);
    assert!(!ds.iter().any(|d| d.msg == DocMsg::Closed), "{ds:?}");
    let conflicts = ds.iter().filter(|d| matches!(d.msg, DocMsg::Conflict(_))).count();
    let fails = ds
        .iter()
        .filter(|d| matches!(d.msg, DocMsg::SaveFailed(_)))
        .count();
    assert_eq!((conflicts, fails), (1, 1), "{ds:?}");
    assert_eq!(e.docs.text(&"a", &f("sub/a.txt")).unwrap(), "zero one");
    std::fs::create_dir_all(e.root.join("sub")).unwrap();
    e.docs.maintain().await;
    assert_eq!(
        std::fs::read_to_string(e.root.join("sub/a.txt")).unwrap(),
        "zero one"
    );
}

/// M5: a worktree removed from the roots keeps a document with unsaved edits (written while its folder
/// exists, then closed); one without unsaved edits is closed at once (see the test above).
#[tokio::test]
async fn removed_worktree_keeps_unsaved_documents() {
    let t = tempfile::tempdir().unwrap();
    let main = t.path().join("ws");
    let wt = t.path().join("wt");
    std::fs::create_dir_all(&main).unwrap();
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join("a.txt"), "a").unwrap();
    let roots = Roots::new(&main).unwrap().with_worktree("w", &wt).unwrap();
    let tree = Arc::new(FileTree::new(roots, IgnoreOptions { global: false }));
    let cfg = DocsConfig {
        save_delay: Duration::from_secs(3600),
        ..manual()
    };
    let (docs, mut rx) = Docs::<C>::new(tree.clone(), cfg);
    let file = FileRef {
        worktree: Some("w".into()),
        path: "a.txt".into(),
    };
    let c = Client::from_state(&docs.open("a", OWNER, file.clone()).await.unwrap().state);
    let u = c.edit(|t, txn| t.insert(txn, 1, "b"));
    docs.update(&"a", OWNER, &file, &u).unwrap();
    tree.set_roots(Roots::new(&main).unwrap());
    docs.maintain().await;
    let ds = drain(&mut rx);
    assert!(!ds.iter().any(|d| d.msg == DocMsg::Closed), "{ds:?}");
    assert!(
        ds.iter()
            .any(|d| d.msg == DocMsg::Conflict(smurg_files::GONE_MESSAGE.into()))
    );
    docs.flush().await;
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "ab");
    docs.maintain().await;
    assert!(drain(&mut rx).iter().any(|d| d.msg == DocMsg::Closed));
    assert!(docs.open_documents().is_empty());
}
