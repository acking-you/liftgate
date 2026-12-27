//! Pin the trust boundary and preservation of files already owned by the receiver.
use super::*;
use isthmus_link::status::{PairStage, TransferState};
use std::{fs, time::Instant};

fn until(ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let last = *guard(&CHANGES.0);
        if ready() {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "link handshake or transfer timed out");
        let _wait = CHANGES
            .1
            .wait_timeout_while(guard(&CHANGES.0), left, |seq| *seq == last);
    }
}

#[test]
fn only_confirmed_peer_can_receive_and_existing_files_survive() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let a = Link::start(first.path(), true).unwrap();
    let b = Link::start(second.path(), true).unwrap();
    let a = &a.service;
    let b = &b.service;
    let target = b.status().me;
    let source = a.status().me;
    assert!(a.sharing().is_empty() && b.sharing().is_empty());
    assert!(a.grant(&target.id, true, false).is_err());
    a.pair_address(&format!("127.0.0.1:{}", target.port))
        .unwrap();
    for link in [a, b] {
        until(|| {
            link.status()
                .pairing
                .is_some_and(|p| p.stage == PairStage::Confirm)
        });
    }
    let left = a.status().pairing.unwrap();
    let right = b.status().pairing.unwrap();
    assert!(left.code.is_some() && left.code == right.code);
    assert!(a.accept_pairing(left.serial + 1).is_err());
    b.accept_pairing(right.serial).unwrap();
    a.accept_pairing(left.serial).unwrap();
    for link in [a, b] {
        until(|| link.status().peers.iter().any(|p| p.online && p.paired));
    }
    assert!(a.sharing().is_empty() && b.sharing().is_empty());
    let file = first.path().join("样例.txt");
    fs::write(&file, b"new").unwrap();
    let inbox = second.path().join("inbox");
    fs::write(inbox.join("样例.txt"), b"original").unwrap();
    let dir = first.path().join("sub");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("empty"), []).unwrap();
    let items = [Item::new(&file).unwrap(), Item::new(&dir).unwrap()];
    assert!(matches!(
        draft::scan(&items, &AtomicBool::new(true)),
        Err(Failure::Cancelled)
    ));
    assert!(a.status().transfers.is_empty());
    assert!(b.inbox_peers().is_empty());
    let refused = a.send(&target.id, vec![file.clone()]).unwrap();
    until(|| {
        a.status()
            .transfers
            .iter()
            .any(|t| t.id == refused && t.state.is_finished() && t.state != TransferState::Done)
    });
    assert_eq!(fs::read_dir(&inbox).unwrap().count(), 1);
    b.set_inbox(&source.id, true).unwrap();
    a.set_inbox(&target.id, true).unwrap();
    let manifest = draft::scan(&items, &AtomicBool::new(false)).unwrap();
    let id = a.send_prepared(&target.id, manifest).unwrap();
    until(|| {
        a.status()
            .transfers
            .iter()
            .any(|t| t.id == id && t.state == TransferState::Done)
    });
    assert_eq!(fs::read(inbox.join("样例.txt")).unwrap(), b"original");
    assert!(inbox.join("sub/empty").is_file());
    assert!(
        fs::read_dir(&inbox)
            .unwrap()
            .flatten()
            .any(|p| fs::read(p.path()).is_ok_and(|data| data == b"new"))
    );
    let id = b.send(&source.id, vec![inbox.join("样例.txt")]).unwrap();
    until(|| {
        b.status()
            .transfers
            .iter()
            .any(|t| t.id == id && t.state == TransferState::Done)
    });
    assert_eq!(
        fs::read(first.path().join("inbox/样例.txt")).unwrap(),
        b"original"
    );
    a.grant(&target.id, false, true).unwrap();
    a.unpair(&target.id).unwrap();
    assert!(a.sharing().is_empty() && a.inbox_peers().is_empty());
    assert!(a.send(&target.id, vec![file]).is_err());
}
