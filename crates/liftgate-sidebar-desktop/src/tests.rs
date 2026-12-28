//! Pin the trust boundary and preservation of files already owned by the receiver.
use super::*;
use isthmus_link::{
    LinkOptions, LinkService,
    status::{PairStage, TransferFailure, TransferState},
};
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
    let root = first.path();
    let mut desktop = Desktop::default();
    desktop.change(Command::Claim, root, true).unwrap();
    assert!(desktop.link.is_none());
    desktop.change(Command::Unlock, root, true).unwrap();
    desktop.change(Command::Enable, root, true).unwrap();
    let a = desktop.linked().unwrap().service.as_ref();
    // Use a synthetic receiver so the test can never replace a user's copy.
    let inbox = second.path().join("inbox");
    fs::create_dir(&inbox).unwrap();
    let mut options = LinkOptions::new(second.path().to_owned(), Some(Arc::new(signal)));
    options.discovery = false;
    options.loopback = true;
    options.port = Some(0);
    options.receive_dir = Some(inbox.clone());
    let copies = Arc::new(Mutex::new(Vec::new()));
    let received = copies.clone();
    options.on_clipboard = Some(Arc::new(move |_, text, authorized| {
        if !authorized() {
            return false;
        }
        guard(&received).push(text);
        true
    }));
    let receiver = LinkService::start(options).unwrap();
    let b = &receiver;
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
    assert!(
        a.status()
            .transfers
            .iter()
            .any(|t| t.id == refused && t.failure == Some(TransferFailure::Refused))
    );
    assert_eq!(fs::read_dir(&inbox).unwrap().count(), 1);
    b.set_inbox(&source.id, true).unwrap();
    a.set_inbox(&target.id, true).unwrap();
    // A same-sized replacement after scanning must never be spliced into a send.
    let swap = first.path().join("swap.txt");
    fs::write(&swap, b"one").unwrap();
    let manifest = draft::scan(&[Item::new(&swap).unwrap()], &AtomicBool::new(false)).unwrap();
    fs::write(&swap, b"two").unwrap();
    fs::File::options()
        .write(true)
        .open(&swap)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000))
        .unwrap();
    let changed = a.send_prepared(&target.id, manifest).unwrap();
    until(|| {
        a.status()
            .transfers
            .iter()
            .any(|t| t.id == changed && t.state.is_finished())
    });
    assert!(
        a.status()
            .transfers
            .iter()
            .any(|t| t.id == changed && t.failure == Some(TransferFailure::Source))
    );
    assert!(!inbox.join("swap.txt").exists());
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
        fs::read(first.path().join("link/inbox/样例.txt")).unwrap(),
        b"original"
    );
    b.grant(&source.id, false, true).unwrap();
    a.share_clipboard("before grant");
    a.grant(&target.id, true, false).unwrap();
    a.share_clipboard("first");
    until(|| !guard(&copies).is_empty());
    assert_eq!(guard(&copies).as_slice(), ["first"]);
    a.pause_clipboard();
    a.share_clipboard("paused");
    a.grant(&target.id, true, false).unwrap();
    for n in 0..64 {
        a.share_clipboard(&format!("new {n}"));
    }
    until(|| guard(&copies).last().is_some_and(|last| last == "new 63"));
    assert!(!guard(&copies).iter().any(|s| s == "paused"));
    assert!(b.status().clipboard.last.unwrap().preview.is_empty());
    // Restore only confirmed permissions. A locked session never resumes a
    // manual pause, and a new process must not replay a transfer or a copy.
    let id = target.id.clone();
    desktop
        .change(
            Command::Inbox {
                peer: id.clone(),
                allow: true,
            },
            root,
            true,
        )
        .unwrap();
    desktop
        .change(
            Command::Sharing {
                peer: id.clone(),
                send: false,
                receive: true,
                excluded: vec![],
            },
            root,
            true,
        )
        .unwrap();
    desktop.change(Command::Suspend, root, true).unwrap();
    assert!(desktop.linked().unwrap().service.sharing().is_empty());
    desktop.change(Command::Unlock, root, true).unwrap();
    assert_eq!(
        desktop.linked().unwrap().service.sharing(),
        [(id.clone(), false, true)]
    );
    // A regular file as parent fails writes even when running as root.
    assert!(matches!(
        desktop.change(Command::Pause, &root.join("desktop.lock"), true),
        Err(Failure::PauseWrite)
    ));
    desktop.change(Command::Suspend, root, true).unwrap();
    desktop.change(Command::Unlock, root, true).unwrap();
    assert_eq!(desktop.state()["paused"], true);
    assert!(desktop.linked().unwrap().service.sharing().is_empty());
    desktop.change(Command::Pause, root, true).unwrap();
    desktop.change(Command::Quit, root, true).unwrap();
    let mut desktop = Desktop::default();
    desktop.change(Command::Claim, root, true).unwrap();
    assert!(desktop.suspended && desktop.link.is_none());
    desktop.change(Command::Suspend, root, true).unwrap();
    desktop.change(Command::Unlock, root, true).unwrap();
    let link = &desktop.linked().unwrap().service;
    assert!(link.sharing().is_empty());
    assert_eq!(link.inbox_peers(), std::slice::from_ref(&id));
    assert!(link.status().transfers.is_empty());
    desktop.change(Command::Resume, root, true).unwrap();
    let a = &desktop.linked().unwrap().service;
    assert_eq!(a.sharing(), [(id.clone(), false, true)]);
    a.unpair(&target.id).unwrap();
    assert!(a.permissions().is_empty());
    assert!(a.sharing().is_empty() && a.inbox_peers().is_empty());
    assert!(a.send(&target.id, vec![file]).is_err());
}
