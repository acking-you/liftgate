//! Fork from a short-lived, text-only Codex rollout. A paginated thread's
//! original path is not portable across SQLite homes. The public fork API
//! reads this snapshot and owns all writes to the receiving thread store.
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use liftgate_home_links::{home_id, is_redirected};
use liftgate_state_file::{
    create_private_dir_all, read_json_bounded, remove_if_exists, write_json_private,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use super::history::{Thread, Turn};
use super::{Client, Desktop, Error, Pair, Side};

const MAX_TURNS: usize = 2000;
const MAX_TEXT: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Continuation {
    thread: Uuid,
    source_updated: i64,
}

struct Snapshot(PathBuf);

impl Snapshot {
    // The source lock is held from before creation through the fork. Write
    // directly to a private, exclusively created file so even a process killed
    // in the middle of a write leaves only a recoverable snapshot.
    fn create(dir: &Path, name: &str, id: Uuid, data: &[u8]) -> Result<Self, Error> {
        let pending = dir.join("pending");
        let path = pending.join(format!("rollout-{name}-{id}.jsonl"));
        if is_redirected(&[&pending, &path]) {
            return Err(Error::Overlap);
        }
        create_private_dir_all(&pending)?;
        remove_if_exists(&path)?;
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        let snapshot = Self(path);
        file.write_all(data)?;
        Ok(snapshot)
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Recover after abnormal termination. The small pending directory contains
/// no continuation records. Taking the same source lock protects a concurrent
/// writer regardless of elapsed time, clock skew or PID reuse.
pub(super) fn reap_snapshots(state: &Path) {
    let dir = state.join("codex-handoffs");
    let pending = dir.join("pending");
    if is_redirected(&[&dir, &pending]) {
        return;
    }
    let Ok(entries) = fs::read_dir(pending) else {
        return;
    };
    for entry in entries.take(32).flatten() {
        let filename = entry.file_name();
        let Some((name, id)) = filename.to_str().and_then(|s| {
            s.strip_prefix("rollout-")?
                .strip_suffix(".jsonl")?
                .split_once('-')
        }) else {
            continue;
        };
        if name.len() != 32
            || !name.bytes().all(|b| b.is_ascii_hexdigit())
            || id.len() != 36
            || Uuid::try_parse(id).is_err()
            || !entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            continue;
        }
        let lock = dir.join(format!("{name}.lock"));
        if !is_redirected(&[&lock])
            && let Ok(owner) = File::options().read(true).write(true).open(&lock)
            && owner.try_lock().is_ok()
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

struct Transcript {
    thread: Thread,
    turns: Vec<Turn>,
    earlier: bool,
}

impl Transcript {
    async fn collect(c: &mut Client, thread: Thread, last: Option<u32>) -> Result<Self, Error> {
        let mut cursor = None;
        let mut turns = Vec::new();
        let mut bytes = 0usize;
        let mut earlier = false;
        let mut seen = 0;
        'pages: loop {
            let size = last.map_or(10, |n| (n as usize - turns.len()).min(10) as u32);
            let page = c.page(thread.id, size, cursor.as_deref()).await?;
            let n = page.turns.len();
            for (idx, turn) in page.turns.into_iter().enumerate() {
                seen += 1;
                if seen > MAX_TURNS {
                    return Err(Error::Large);
                }
                if turn.status != "completed" || turn.messages.iter().all(|m| m.text.is_empty()) {
                    continue;
                }
                bytes += turn.messages.iter().map(|m| m.text.len()).sum::<usize>();
                if bytes > MAX_TEXT {
                    return Err(Error::Large);
                }
                turns.push(turn);
                if last.is_some_and(|limit| turns.len() >= limit as usize) {
                    earlier = page.next.is_some() || idx + 1 < n;
                    break 'pages;
                }
            }
            if page.next.is_none() {
                break;
            }
            if n == 0 || page.next == cursor {
                return Err(Error::Protocol);
            }
            cursor = page.next;
        }
        if turns.is_empty() {
            return Err(Error::Empty);
        }
        if c.selected(thread.id).await?.updated_at != thread.updated_at {
            return Err(Error::Changed);
        }
        turns.reverse();
        Ok(Self {
            thread,
            turns,
            earlier,
        })
    }

    fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        let stamp = OffsetDateTime::from_unix_timestamp(self.thread.created_at)
            .ok()
            .and_then(|t| t.format(&Rfc3339).ok())
            .ok_or(Error::Protocol)?;
        let mut line = |kind: &str, payload: Value| -> Result<(), Error> {
            serde_json::to_writer(
                &mut bytes,
                &json!({"timestamp":stamp,"type":kind,"payload":payload}),
            )?;
            bytes.push(b'\n');
            if bytes.len() > 3 * MAX_TEXT {
                return Err(Error::Large);
            }
            Ok(())
        };
        line(
            "session_meta",
            json!({"session_id":self.thread.id,"id":self.thread.id,
            "timestamp":stamp,"cwd":self.thread.cwd,"originator":"liftgate","cli_version":env!("CARGO_PKG_VERSION"),
            "source":"cli","history_mode":"legacy"}),
        )?;
        for turn in &self.turns {
            line(
                "event_msg",
                json!({"type":"task_started","turn_id":turn.id,
                "root_turn_id":turn.id,"collaboration_mode_kind":"default"}),
            )?;
            // Codex reconstructs the visible conversation from events and the
            // model's context from response items. Neither record grants tools.
            for m in turn.messages.iter().filter(|m| !m.text.is_empty()) {
                if m.role == "user" {
                    line(
                        "response_item",
                        json!({"type":"message","role":"user","content":[{"type":"input_text","text":m.text}]}),
                    )?;
                    line("event_msg", json!({"type":"user_message","message":m.text}))?;
                } else {
                    line(
                        "event_msg",
                        json!({"type":"agent_message","message":m.text,"phase":m.phase}),
                    )?;
                    line(
                        "response_item",
                        json!({"type":"message","role":"assistant","phase":m.phase,
                        "content":[{"type":"output_text","text":m.text}]}),
                    )?;
                }
            }
            line(
                "event_msg",
                json!({"type":"task_complete","turn_id":turn.id,"root_turn_id":turn.id}),
            )?;
        }
        Ok(bytes)
    }
}

impl Pair {
    pub(super) async fn handoff(
        &self,
        desktop: &impl Desktop,
        source: Side,
        id: Uuid,
        fresh: bool,
        open: bool,
        last: Option<u32>,
    ) -> Result<Value, Error> {
        let dest = source.other();
        let dir = self.state.join("codex-handoffs");
        if is_redirected(&[&dir]) {
            return Err(Error::Overlap);
        }
        create_private_dir_all(&dir)?;
        let name = home_id(&[
            self.native.as_os_str().as_encoded_bytes(),
            self.native_sqlite.as_os_str().as_encoded_bytes(),
            source.label().as_bytes(),
            id.as_bytes(),
        ]);
        let record = dir.join(format!("{name}.json"));
        let lock = record.with_extension("lock");
        if is_redirected(&[&record, &lock]) {
            return Err(Error::Overlap);
        }
        let guard = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock)?;
        guard.try_lock().map_err(|e| match e {
            fs::TryLockError::WouldBlock => Error::Busy,
            fs::TryLockError::Error(source) => Error::Io(source),
        })?;
        let entry = self
            .with_client(source, async |c| c.selected(id).await)
            .await?;
        let existing: Option<Continuation> = read_json_bounded(&record, 4096)?;
        let mut result = json!({"side":dest.label(),"from":source.label(),"sourceId":id});
        let mut selected = None;
        if !fresh
            && self.home(dest).is_dir()
            && let Some(previous) = existing
        {
            let found = self
                .with_client(dest, async |c| {
                    if c.lookup(previous.thread, false).await?.is_none() {
                        return Ok(false);
                    }
                    let r = c
                        .call(
                            "thread/read",
                            json!({"threadId":previous.thread,"includeTurns":false}),
                        )
                        .await?;
                    Ok(r["thread"]["forkedFromId"] == id.to_string())
                })
                .await?;
            if found {
                result["sourceChanged"] = json!(previous.source_updated != entry.updated_at);
                selected = Some(previous.thread);
            }
        }
        result["reused"] = json!(selected.is_some());
        let target = if let Some(thread) = selected {
            thread
        } else {
            // A closed managed profile has no login or provider config. Launch it
            // before forking so Codex records the actual destination provider.
            if dest == Side::Liftgate && !self.liftgate.join("config.toml").is_file() {
                if !open {
                    return Err(Error::Offline);
                }
                desktop.open(dest, None).await?;
            }
            let history = self
                .with_client(source, async |c| Transcript::collect(c, entry, last).await)
                .await?;
            result["turns"] = json!(history.turns.len());
            result["earlierTurnsOmitted"] = json!(history.earlier);
            result["skippedAttachments"] = json!(
                history
                    .turns
                    .iter()
                    .map(|t| t.skipped_attachments)
                    .sum::<usize>()
            );
            let snapshot = Snapshot::create(&dir, &name, id, &history.encode()?)?;
            let target = self
                .with_client(dest, async |c| {
                    let fork = c
                        .call(
                            "thread/fork",
                            json!({"threadId":id,"path":snapshot.0,"excludeTurns":true,
                    "deferGoalContinuation":true}),
                        )
                        .await?;
                    let t = &fork["thread"];
                    if t["forkedFromId"] != id.to_string() {
                        return Err(Error::Protocol);
                    }
                    let new_id: Uuid = serde_json::from_value(t["id"].clone())?;
                    if new_id == id {
                        return Err(Error::Protocol);
                    }
                    // Save the new ID before any optional UI work. A retry then opens this branch.
                    write_json_private(
                        &record,
                        &Continuation {
                            thread: new_id,
                            source_updated: history.thread.updated_at,
                        },
                    )?;
                    Ok(new_id)
                })
                .await?;
            drop(snapshot);
            target
        };
        drop(guard);
        result["threadId"] = json!(target);
        if open {
            result["opened"] = json!(desktop.open(dest, Some(target)).await.is_ok());
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_fork_excludes_private_items_and_credentials() {
        let turn = Turn::from_wire(&json!({
            "id":"turn-1","status":"completed","items":[
                {"type":"userMessage","content":[
                    {"type":"text","text":"visible question\nAPI_KEY=private-sentinel\n"},
                    {"type":"localImage","path":"/private-sentinel.png"}
                ]},
                {"type":"reasoning","text":"private-sentinel"},
                {"type":"developerMessage","text":"private-sentinel"},
                {"type":"mcpToolCall","result":"private-sentinel"},
                {"type":"commandExecution","aggregatedOutput":"private-sentinel"},
                {"type":"agentMessage","phase":"final_answer",
                 "text":"-----BEGIN PRIVATE KEY-----\nprivate-sentinel\n-----END PRIVATE KEY-----\nvisible answer"}
            ]
        })).unwrap();
        assert_eq!(turn.skipped_attachments, 1);
        assert!(
            !serde_json::to_string(&turn)
                .unwrap()
                .contains("private-sentinel")
        );
        let transcript = Transcript {
            thread: Thread {
                id: Uuid::new_v4(),
                name: Some("private-sentinel".to_owned()),
                cwd: PathBuf::from("work"),
                created_at: 1,
                updated_at: 2,
                model: None,
                can_accept_direct_input: Some(true),
            },
            turns: vec![turn],
            earlier: false,
        };
        let snapshot = String::from_utf8(transcript.encode().unwrap()).unwrap();
        assert!(!snapshot.contains("private-sentinel"));
        // UI event history and model input each receive the same cleaned text.
        for text in ["visible question", "visible answer"] {
            assert_eq!(snapshot.matches(text).count(), 2);
        }

        // Simulate a killed owner by retaining the file past the lock. A
        // sweep must leave the active snapshot intact and reclaim it later.
        let root = std::env::temp_dir().join(format!("lg-snapshot-{}", Uuid::new_v4()));
        let dir = root.join("codex-handoffs");
        create_private_dir_all(&dir).unwrap();
        let key = home_id(&[b"test"]);
        let lock = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(dir.join(format!("{key}.lock")))
            .unwrap();
        lock.try_lock().unwrap();
        let saved =
            Snapshot::create(&dir, &key, transcript.thread.id, snapshot.as_bytes()).unwrap();
        reap_snapshots(&root);
        assert!(saved.0.exists());
        drop(lock);
        reap_snapshots(&root);
        assert!(!saved.0.exists());
        drop(saved);
        fs::remove_dir_all(root).unwrap();
    }
}
