//! One active stream per desktop process. Keep the connection, credentials
//! and task on the Rust side. Blocking reads run on a Dart worker isolate.
use liftgate_sidebar_core::{
    SidebarConfig,
    translation::{Destination, Submission},
};
use liftgate_translation::{Event, Uuid};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::{sync::mpsc, task::JoinSet};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Command {
    Catalog(Destination),
    Refresh(Destination),
    Reset {
        destination: Destination,
        session: Uuid,
    },
    Start(Submission),
    Next(Uuid),
    Stop(Uuid),
}

struct Flight {
    id: Uuid,
    receiver: Arc<tokio::sync::Mutex<mpsc::Receiver<Event>>>,
    _task: JoinSet<()>,
}

static ACTIVE: Mutex<Option<Flight>> = Mutex::new(None);

fn active() -> std::sync::MutexGuard<'static, Option<Flight>> {
    ACTIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn clear(id: Uuid) {
    let mut slot = active();
    if slot.as_ref().is_some_and(|f| f.id == id) {
        *slot = None;
    }
}

pub(super) async fn dispatch(config: SidebarConfig, command: Command) -> Value {
    let refresh = matches!(command, Command::Refresh(_));
    match command {
        Command::Reset {
            destination,
            session,
        } => match destination.reset(&config, session).await {
            Ok(()) => json!({"ok":true}),
            Err(e) => json!({"failure":e.to_string()}),
        },
        Command::Catalog(dest) | Command::Refresh(dest) => {
            match dest.catalog(&config, refresh).await {
                Ok(catalog) => json!(catalog),
                Err(e) => json!({"failure":e.to_string()}),
            }
        }
        Command::Start(submission) => {
            let mut slot = active();
            if slot.is_some() {
                return json!({"failure":"busy"});
            }
            let id = submission.turn.action;
            let (tx, rx) = mpsc::channel(32);
            let mut task = JoinSet::new();
            task.spawn(async move {
                let result = submission
                    .run(&config, &tx)
                    .await
                    .unwrap_or_else(|e| Event::Failed {
                        reason: e.to_string(),
                    });
                let _ = tx.send(result).await;
            });
            *slot = Some(Flight {
                id,
                receiver: Arc::new(tokio::sync::Mutex::new(rx)),
                _task: task,
            });
            json!({"ok":true})
        }
        Command::Next(id) => {
            let Some(rx) = active()
                .as_ref()
                .filter(|f| f.id == id)
                .map(|f| f.receiver.clone())
            else {
                return json!({"failure":"cancelled"});
            };
            let mut events = Vec::new();
            let mut rx = rx.lock().await;
            rx.recv_many(&mut events, 32).await;
            if events.is_empty() {
                clear(id);
                return json!({"failure":"incomplete"});
            }
            if events.iter().any(|e| !matches!(e, Event::Delta { .. })) {
                clear(id);
            }
            json!({"events":events})
        }
        Command::Stop(id) => {
            clear(id);
            json!({"ok":true})
        }
    }
}
