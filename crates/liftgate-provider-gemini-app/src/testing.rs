//! A browser that answers as a test says, in place of the extension.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use liftgate_browser_bridge::{Browser, BrowserBridge, Failure, News, Report};
use serde_json::{Value, json};

/// What the page answers to one message. `$nonce` in it stands for the message's own.
#[derive(Clone, Debug)]
pub enum FakeReply {
    /// Its blocks, which appear one after another.
    Blocks(Vec<String>),
    Failure(Failure),
}

impl FakeReply {
    #[must_use]
    pub fn blocks<const N: usize>(blocks: [&str; N]) -> Self {
        Self::Blocks(blocks.map(str::to_owned).into())
    }

    #[must_use]
    pub fn failure(kind: &str, message: &str) -> Self {
        Self::Failure(Failure {
            kind: kind.to_owned(),
            message: message.to_owned(),
        })
    }
}

#[derive(Default)]
struct Script {
    replies: VecDeque<FakeReply>,
    /// The arguments of the messages it was asked to send.
    received: Vec<Value>,
}

/// It works until it is dropped.
pub struct FakeBrowser {
    bridge: Arc<BrowserBridge>,
    script: Arc<Mutex<Script>>,
    work: tokio::task::JoinHandle<()>,
}

impl FakeBrowser {
    /// Connects to `bridge` and answers messages with `replies`, in order.
    pub async fn connect(
        bridge: Arc<BrowserBridge>,
        replies: impl IntoIterator<Item = FakeReply>,
    ) -> Self {
        let script = Arc::new(Mutex::new(Script {
            replies: replies.into_iter().collect(),
            received: Vec::new(),
        }));
        let work = tokio::spawn(work(Arc::clone(&bridge), Arc::clone(&script)));
        while bridge.connected().is_none() {
            tokio::task::yield_now().await;
        }
        Self {
            bridge,
            script,
            work,
        }
    }

    #[must_use]
    pub fn bridge(&self) -> Arc<BrowserBridge> {
        Arc::clone(&self.bridge)
    }

    #[must_use]
    pub fn received(&self) -> Vec<Value> {
        lock(&self.script).received.clone()
    }
}

impl Drop for FakeBrowser {
    fn drop(&mut self) {
        self.work.abort();
    }
}

fn lock(script: &Mutex<Script>) -> std::sync::MutexGuard<'_, Script> {
    script.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn work(bridge: Arc<BrowserBridge>, script: Arc<Mutex<Script>>) {
    let browser = Browser {
        build: String::new(),
        name: "Test".to_owned(),
        run: String::new(),
    };
    let key = bridge.issue_pairing();
    loop {
        let job = match bridge.next(&key, browser.clone()).await {
            Ok(Some(job)) => job,
            Ok(None) => continue,
            // Another browser took over, or the pairing was ended.
            Err(_) => return,
        };
        let say = |news| {
            let _ = bridge.report(
                &key,
                Report {
                    id: job.id.clone(),
                    news,
                },
            );
        };
        if job.call != "turn" {
            say(News::Result(json!({ "models": [{ "name": "Carbon" }] })));
            continue;
        }
        let prompt = job.args["prompt"].as_str().unwrap_or_default();
        let nonce = prompt
            .split_once("<agy_tool_call_")
            .and_then(|(_, rest)| rest.split_once('>'))
            .map_or("", |(nonce, _)| nonce);
        let reply = {
            let mut script = lock(&script);
            script.received.push(job.args.clone());
            script.replies.pop_front()
        };
        match reply {
            Some(FakeReply::Blocks(blocks)) => {
                let blocks: Vec<_> = blocks
                    .iter()
                    .map(|block| block.replace("$nonce", nonce))
                    .collect();
                for shown in 0..=blocks.len() {
                    say(News::Event(json!({ "blocks": blocks[..shown] })));
                }
                say(News::Result(json!({ "blocks": blocks })));
            }
            Some(FakeReply::Failure(failure)) => {
                say(News::Failure(failure));
            }
            // It never answers.
            None => {}
        }
    }
}
