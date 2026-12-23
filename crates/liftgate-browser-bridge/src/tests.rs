use std::sync::Arc;

use serde_json::json;

use crate::{Answer, BridgeError, Browser, BrowserBridge, News, Report, Unauthorized};

fn browser() -> Browser {
    Browser {
        build: crate::extension::build().to_owned(),
        name: "Test".to_owned(),
        run: "1".to_owned(),
    }
}

fn state_root() -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("lg-bridge-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    root
}

fn report(id: &str, news: News) -> Report {
    Report {
        id: id.to_owned(),
        news,
    }
}

/// Only the extension that was paired works for a gateway, and the pairing outlives a restart.
#[tokio::test(start_paused = true)]
async fn a_paired_browser_runs_calls_until_nobody_wants_them() {
    let root = state_root();
    let first = BrowserBridge::open(Some(&root)).unwrap();
    assert!(!first.has_pairing(), "nothing is paired yet");
    let key = first.issue_pairing();
    assert!(first.next(&key, browser()).await.unwrap().is_none());
    assert!(first.has_pairing());
    drop(first);

    let bridge = Arc::new(BrowserBridge::open(Some(&root)).unwrap());
    assert!(bridge.is_paired(&key) && !bridge.is_paired("") && !bridge.is_paired("guess"));
    assert_eq!(
        bridge.next("guess", browser()).await.unwrap_err(),
        Unauthorized
    );
    assert!(matches!(
        bridge.call("site", "work", json!({})),
        Err(BridgeError::NotConnected)
    ));

    assert!(
        bridge.next(&key, browser()).await.unwrap().is_none(),
        "there is no job yet"
    );
    let mut call = bridge.call("site", "work", json!({ "n": 1 })).unwrap();
    let job = bridge.next(&key, browser()).await.unwrap().unwrap();
    assert_eq!(
        (job.site, job.call, &job.args),
        ("site", "work", &json!({ "n": 1 }))
    );
    let say = |news| bridge.report(&key, report(&job.id, news)).unwrap();
    assert!(say(News::Event(json!("half"))));
    assert!(matches!(call.next().await, Ok(Answer::Event(half)) if half == "half"));
    drop(call);
    assert!(
        !say(News::Result(json!("all"))),
        "the script is told to stop"
    );
    assert_eq!(
        bridge.report("guess", report(&job.id, News::Result(json!("all")))),
        Err(Unauthorized)
    );

    // A script that started anew does not know what it was doing, only what it has yet to get.
    let lost = bridge.call("site", "work", json!({})).unwrap();
    bridge.next(&key, browser()).await.unwrap().unwrap();
    let kept = bridge.call("site", "work", json!({ "n": 2 })).unwrap();
    let anew = Browser {
        run: "2".to_owned(),
        ..browser()
    };
    let job = bridge.next(&key, anew).await.unwrap().unwrap();
    assert_eq!(job.args, json!({ "n": 2 }));
    assert!(matches!(lost.result().await, Err(BridgeError::Gone)));
    drop(kept);

    // A browser that no longer asks is gone, and so is what it was doing.
    let waiting = bridge.call("site", "work", json!({})).unwrap();
    assert!(matches!(waiting.result().await, Err(BridgeError::Gone)));
    let _ = std::fs::remove_dir_all(root);
}

/// One extension works for a gateway: a newly paired one replaces it, and is the only one to see
/// what is asked, and revoking the pairing ends that one too.
#[tokio::test(start_paused = true)]
async fn a_new_pairing_replaces_the_extension_and_a_revoked_one_is_ended() {
    let bridge = Arc::new(BrowserBridge::unsaved());
    let one = bridge.issue_pairing();
    assert!(bridge.next(&one, browser()).await.unwrap().is_none());
    let mut old_call = bridge.call("site", "work", json!({ "secret": 1 })).unwrap();
    let old_job = bridge.next(&one, browser()).await.unwrap().unwrap();
    assert_eq!(old_job.args, json!({ "secret": 1 }));

    let queued = bridge.call("site", "work", json!({ "secret": 2 })).unwrap();

    let two = bridge.issue_pairing();
    assert!(
        bridge.is_paired(&one),
        "the first goes on until the second asks"
    );
    // The second hears at once that it is let in, and gets nothing of what the first was to do.
    assert!(bridge.next(&two, browser()).await.unwrap().is_none());
    assert!(bridge.connected().is_some() && !bridge.is_paired(&one));
    assert!(matches!(old_call.next().await, Err(BridgeError::Gone)));
    assert!(matches!(queued.result().await, Err(BridgeError::Gone)));

    let mut call = bridge.call("site", "work", json!({ "secret": 3 })).unwrap();
    assert_eq!(
        bridge.next(&one, browser()).await.unwrap_err(),
        Unauthorized,
        "the first gets nothing"
    );
    let job = bridge.next(&two, browser()).await.unwrap().unwrap();
    assert_eq!(job.args, json!({ "secret": 3 }));
    assert_eq!(
        bridge.report(&one, report(&job.id, News::Result(json!("stolen")))),
        Err(Unauthorized)
    );
    assert_eq!(
        bridge.report(&two, report(&job.id, News::Result(json!("done")))),
        Ok(true)
    );
    assert!(matches!(call.next().await, Ok(Answer::Done(done)) if done == "done"));

    let waiting = tokio::spawn({
        let (bridge, two) = (Arc::clone(&bridge), two.clone());
        async move { bridge.next(&two, browser()).await }
    });
    tokio::task::yield_now().await;
    bridge.revoke().unwrap();
    assert_eq!(waiting.await.unwrap().unwrap_err(), Unauthorized);
    assert!(!bridge.has_pairing() && bridge.connected().is_none());
    assert_eq!(
        bridge.next(&two, browser()).await.unwrap_err(),
        Unauthorized
    );
    assert_eq!(
        bridge.report(&two, report(&job.id, News::Result(json!("late")))),
        Err(Unauthorized)
    );
}

/// A late report of a job of an earlier run of the gateway completes nothing of this one.
#[tokio::test(start_paused = true)]
async fn a_report_of_an_earlier_run_completes_no_call_of_this_one() {
    let root = state_root();
    let first = BrowserBridge::open(Some(&root)).unwrap();
    let key = first.issue_pairing();
    assert!(first.next(&key, browser()).await.unwrap().is_none());
    let call = first.call("site", "work", json!({ "n": 1 })).unwrap();
    let old = first.next(&key, browser()).await.unwrap().unwrap();
    drop(call);
    drop(first);

    let bridge = BrowserBridge::open(Some(&root)).unwrap();
    assert!(bridge.next(&key, browser()).await.unwrap().is_none());
    let call = bridge.call("site", "work", json!({ "n": 2 })).unwrap();
    let new = bridge.next(&key, browser()).await.unwrap().unwrap();
    assert_ne!(old.id, new.id);

    assert_eq!(
        bridge.report(&key, report(&old.id, News::Result(json!("stale")))),
        Ok(false)
    );
    assert_eq!(
        bridge.report(&key, report(&new.id, News::Result(json!("fresh")))),
        Ok(true)
    );
    assert_eq!(call.result().await.unwrap(), json!("fresh"));
    let _ = std::fs::remove_dir_all(root);
}
