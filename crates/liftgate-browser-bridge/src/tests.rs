use std::sync::Arc;

use serde_json::json;

use crate::{Answer, BridgeError, Browser, BrowserBridge, News, Report};

fn browser() -> Browser {
    Browser {
        build: crate::extension::build().to_owned(),
        name: "Test".to_owned(),
    }
}

/// Only the extension that was paired works for a gateway, and the pairing outlives a restart.
#[tokio::test(start_paused = true)]
async fn a_paired_browser_runs_calls_until_nobody_wants_them() {
    let root = std::env::temp_dir().join(format!("lg-bridge-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let key = BrowserBridge::open(Some(&root)).unwrap().key().to_owned();
    let bridge = Arc::new(BrowserBridge::open(Some(&root)).unwrap());
    assert!(bridge.is_paired(&key) && !bridge.is_paired("") && !bridge.is_paired("guess"));
    assert!(matches!(
        bridge.call("site", "work", json!({})),
        Err(BridgeError::NotConnected)
    ));

    assert!(
        bridge.next(browser()).await.is_none(),
        "there is no job yet"
    );
    let mut call = bridge.call("site", "work", json!({ "n": 1 })).unwrap();
    let job = bridge.next(browser()).await.unwrap();
    assert_eq!(
        (job.site, job.call, &job.args),
        ("site", "work", &json!({ "n": 1 }))
    );
    let say = |news| bridge.report(Report { id: job.id, news });
    assert!(say(News::Event(json!("half"))));
    assert!(matches!(call.next().await, Ok(Answer::Event(half)) if half == "half"));
    drop(call);
    assert!(
        !say(News::Result(json!("all"))),
        "the script is told to stop"
    );

    // A browser that no longer asks is gone, and so is what it was doing.
    let waiting = bridge.call("site", "work", json!({})).unwrap();
    assert!(matches!(waiting.result().await, Err(BridgeError::Gone)));
    let _ = std::fs::remove_dir_all(root);
}
