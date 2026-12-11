//! The managed home's `models.json`: the gateway's models as WorkBuddy custom models.
//!
//! Every entry Liftgate writes is a Responses-API model (`"api": "openai-responses"`): WorkBuddy
//! sends its requests to `{url}/responses` through the OpenAI Agents SDK. Only Liftgate's own
//! entries are changed: those with `vendor: "liftgate"`, and those WorkBuddy saved again as
//! `vendor: "Custom"` after the user edited one, recognised by the launch scope in their `url`
//! (`/l/workbuddy/`). A `Custom` entry with no `url` is Liftgate's only when Liftgate recorded
//! writing its id. A key is never the mark: a keyless gateway's placeholder can sit on any other
//! endpoint's entry, and WorkBuddy may encrypt the key it saves. Every other entry, and every key
//! Liftgate does not set, is kept as it was. In `availableModels` (the picker, where the user
//! narrowed it) only a model Liftgate lists for the first time is added, so one the user took
//! out stays out. On Liftgate's entries, the user's own choices survive a sync: a
//! disabled flag (any key Liftgate does not set), a typed output limit (`maxOutputTokens`) and a
//! default effort (`reasoning.defaultEffort`). A value counts as the user's when it differs from
//! the one Liftgate wrote last (recorded beside the file), or, on an entry with no record, when
//! WorkBuddy saved it as `Custom`.
//!
//! The file is replaced atomically (a private temporary file renamed over it), and only when its
//! content changes. WorkBuddy 5.6 watches the file itself, not its directory, so a rename while it
//! runs goes unseen; `lg wb` therefore writes only while no WorkBuddy runs (it stops one first
//! when asked to restart it), and the app reads the file afresh when it starts. A few seconds
//! after it starts, WorkBuddy rewrites the file itself (it may encrypt `apiKey` and reformat
//! it); the next sync recognises its entries by `url` and writes them again.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use liftgate_state_file::{read_json_lenient, remove_if_exists, write_json_private};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{LAUNCH_HARNESS, WorkBuddyHomeError, io_error};

pub(crate) const MODELS_FILE: &str = "models.json";
/// What Liftgate wrote last on its own entries, so the user's later edits can be told apart.
const WRITTEN_FILE: &str = "liftgate-models.json";
const MAX_MODELS_BYTES: u64 = 4 * 1024 * 1024;

/// The vendor of the entries Liftgate writes.
pub const VENDOR: &str = "liftgate";
/// The vendor WorkBuddy saves an entry under after the user edits it.
const CUSTOM_VENDOR: &str = "Custom";
const RESPONSES_API: &str = "openai-responses";
/// Used when the catalog reports no window at all.
const FALLBACK_CONTEXT_WINDOW: u64 = 128_000;

/// One model of the gateway's catalog, as `lg wb` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogModel {
    /// The id requests use: plain, or `model@instance` where the catalog lists it so.
    pub id: String,
    pub name: String,
    /// The provider's whole window: `maxInputTokens` and the largest context size.
    pub context_window: u64,
    /// The window a session starts with (`contextWindow.defaultLength`); `0` for the whole one.
    pub default_context: u64,
    pub max_output_tokens: u64,
    pub supports_images: bool,
    /// The efforts the model takes, lowest first; empty when it takes none.
    pub efforts: Vec<String>,
    /// One of [`Self::efforts`].
    pub default_effort: Option<String>,
}

/// What [`sync_models`] writes.
#[derive(Debug, Clone, Copy)]
pub struct ModelsSync<'a> {
    /// The launch-scoped Responses base URL, `<gateway>/l/workbuddy/<launch>[/p/<spec>]/v1`.
    pub url: &'a str,
    /// The gateway key, or the placeholder a keyless gateway accepts.
    pub api_key: &'a str,
    pub models: &'a [CatalogModel],
}

/// What [`sync_models`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncOutcome {
    pub path: PathBuf,
    /// `false` when the file already held exactly these entries.
    pub written: bool,
    /// Liftgate's entries in the file.
    pub listed: usize,
}

/// The values Liftgate last wrote on its own entries, by model id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Written {
    #[serde(default)]
    pub(crate) models: BTreeMap<String, WrittenModel>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WrittenModel {
    #[serde(default)]
    max_output_tokens: Option<u64>,
    #[serde(default)]
    default_effort: Option<String>,
}

/// Writes the gateway's models into `home`'s `models.json`, keeping every entry that is not
/// Liftgate's and the user's edits of Liftgate's own.
pub fn sync_models(home: &Path, sync: &ModelsSync<'_>) -> Result<SyncOutcome, WorkBuddyHomeError> {
    let path = home.join(MODELS_FILE);
    let written_path = home.join(WRITTEN_FILE);
    let existing = read_models(&path)?;
    let last: Written = read_json_lenient(&written_path).unwrap_or_default();
    let (merged, now_written) = merge_models(existing.as_ref(), sync, &last)
        .map_err(|InvalidShape| WorkBuddyHomeError::InvalidModels { path: path.clone() })?;
    let listed = now_written.models.len();
    let written = existing.as_ref() != Some(&merged);
    if written {
        write_json_private(&path, &merged)?;
    }
    if now_written != last {
        write_json_private(&written_path, &now_written)?;
    }
    Ok(SyncOutcome {
        path,
        written,
        listed,
    })
}

/// What [`sync_models`] would leave in `home`'s `models.json`, without writing anything, with
/// every credential replaced by [`REDACTED`] so the preview can be printed.
pub fn preview_models(home: &Path, sync: &ModelsSync<'_>) -> Result<Value, WorkBuddyHomeError> {
    let path = home.join(MODELS_FILE);
    let existing = read_models(&path)?;
    let last: Written = read_json_lenient(&home.join(WRITTEN_FILE)).unwrap_or_default();
    let mut merged = merge_models(existing.as_ref(), sync, &last)
        .map(|(merged, _)| merged)
        .map_err(|InvalidShape| WorkBuddyHomeError::InvalidModels { path })?;
    redact_credentials(&mut merged);
    Ok(merged)
}

/// What [`remove_models`] would leave in `home`'s `models.json`, redacted like
/// [`preview_models`], without writing anything. `None` when there is no `models.json`.
pub fn preview_removal(home: &Path) -> Result<Option<Value>, WorkBuddyHomeError> {
    if read_models(&home.join(MODELS_FILE))?.is_none() {
        return Ok(None);
    }
    preview_models(home, &REMOVE_ALL).map(Some)
}

/// What a printed preview shows in place of a credential.
pub const REDACTED: &str = "<redacted>";

/// Replaces every string under a key that may name a credential (one ending in `key`, such as
/// `apiKey` or `Ocp-Apim-Subscription-Key`, or naming a token, secret, password, auth, credential
/// or cookie, in any case), at any depth, and the query of every URL (`?key=...`).
fn redact_credentials(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map.iter_mut() {
                let key: String = key
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                let secret = key.ends_with("key")
                    || [
                        "token",
                        "secret",
                        "password",
                        "auth",
                        "credential",
                        "cookie",
                    ]
                    .iter()
                    .any(|word| key.contains(word));
                match inner {
                    Value::String(text) if secret => *text = REDACTED.to_owned(),
                    Value::String(text) if key.contains("url") => {
                        if let Some((base, _)) = text.split_once('?') {
                            *text = format!("{base}?{REDACTED}");
                        }
                    }
                    inner => redact_credentials(inner),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_credentials),
        _ => {}
    }
}

/// A sync that lists no models: it leaves only the entries that are not Liftgate's.
const REMOVE_ALL: ModelsSync<'static> = ModelsSync {
    url: "",
    api_key: "",
    models: &[],
};

/// Takes Liftgate's entries out of `home`'s `models.json`, keeping every other entry, and drops
/// the record of what Liftgate wrote. `true` when the file held some.
pub fn remove_models(home: &Path) -> Result<bool, WorkBuddyHomeError> {
    if read_models(&home.join(MODELS_FILE))?.is_none() {
        remove_if_exists(&home.join(WRITTEN_FILE))?;
        return Ok(false);
    }
    let outcome = sync_models(home, &REMOVE_ALL)?;
    remove_if_exists(&home.join(WRITTEN_FILE))?;
    Ok(outcome.written)
}

/// `Ok(None)` when the file does not exist or is empty.
fn read_models(path: &Path) -> Result<Option<Value>, WorkBuddyHomeError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(io_error(path, source)),
    };
    let mut raw = Vec::new();
    file.take(MAX_MODELS_BYTES.saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|source| io_error(path, source))?;
    if u64::try_from(raw.len()).map_or(true, |len| len > MAX_MODELS_BYTES) {
        return Err(WorkBuddyHomeError::ModelsTooLarge {
            path: path.to_owned(),
            limit: MAX_MODELS_BYTES,
        });
    }
    if raw.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    serde_json::from_slice(&raw)
        .map(Some)
        .map_err(|_| WorkBuddyHomeError::InvalidModels {
            path: path.to_owned(),
        })
}

/// The file is neither a list nor an object with a `models` list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InvalidShape;

/// `existing` (the file's content, a bare list or `{"models": […], "availableModels": […]}`)
/// with Liftgate's entries replaced by `sync`'s, and what Liftgate wrote on them. `last` is what
/// it wrote the time before. A new file is written as `{"models": […]}`.
pub(crate) fn merge_models(
    existing: Option<&Value>,
    sync: &ModelsSync<'_>,
    last: &Written,
) -> Result<(Value, Written), InvalidShape> {
    let empty = Vec::new();
    let (entries, object) = match existing {
        None => (&empty, None),
        Some(Value::Array(entries)) => (entries, None),
        Some(Value::Object(object)) => match object.get("models") {
            None => (&empty, Some(object)),
            Some(Value::Array(entries)) => (entries, Some(object)),
            Some(_) => return Err(InvalidShape),
        },
        Some(_) => return Err(InvalidShape),
    };

    let ours = |entry: &Value| is_ours(entry, last);
    // An id another entry already uses is left to it: two entries would share one picker row.
    let foreign: HashSet<&str> = entries
        .iter()
        .filter(|entry| !ours(entry))
        .filter_map(entry_id)
        .collect();
    let mut wanted: Vec<&CatalogModel> = Vec::with_capacity(sync.models.len());
    let mut wanted_ids = HashSet::new();
    for model in sync.models {
        let id = model.id.as_str();
        if !id.is_empty() && !foreign.contains(id) && wanted_ids.insert(id) {
            wanted.push(model);
        }
    }

    // Each of Liftgate's ids once; WorkBuddy's `Custom` copy holds the user's edits.
    let mut previous: HashMap<&str, &Map<String, Value>> = HashMap::new();
    for entry in entries.iter().filter(|entry| ours(entry)) {
        let (Some(id), Value::Object(fields)) = (entry_id(entry), entry) else {
            continue;
        };
        match previous.get(id) {
            Some(kept) if is_custom(kept) || !is_custom(fields) => {}
            _ => {
                previous.insert(id, fields);
            }
        }
    }

    let by_id: HashMap<&str, &CatalogModel> = wanted.iter().map(|m| (m.id.as_str(), *m)).collect();
    let mut written = Written::default();
    let mut out = Vec::with_capacity(entries.len() + wanted.len());
    let mut emit = |model: &CatalogModel, out: &mut Vec<Value>| {
        let previous = previous.get(model.id.as_str()).copied();
        let (entry, record) = build_entry(model, sync, previous, last.models.get(&model.id));
        written.models.insert(model.id.clone(), record);
        out.push(entry);
    };
    let mut emitted = HashSet::new();
    for entry in entries {
        if !ours(entry) {
            out.push(entry.clone());
            continue;
        }
        // A model the catalog no longer lists, or a second copy, is dropped.
        if let Some(model) = entry_id(entry).and_then(|id| by_id.get(id))
            && emitted.insert(model.id.as_str())
        {
            emit(model, &mut out);
        }
    }
    for model in &wanted {
        if emitted.insert(model.id.as_str()) {
            emit(model, &mut out);
        }
    }

    let Some(object) = object else {
        return Ok(match existing {
            Some(_) => (Value::Array(out), written),
            None => (json!({ "models": out }), written),
        });
    };
    let mut object = object.clone();
    object.insert("models".to_owned(), Value::Array(out));
    // Where the user narrowed the picker, a model Liftgate no longer lists leaves it (unless
    // another entry holds that id) and only one it lists for the first time joins it: a model the
    // user took out stays out.
    if let Some(Value::Array(available)) = object.get_mut("availableModels") {
        available.retain(|id| {
            id.as_str().is_none_or(|id| {
                wanted_ids.contains(id) || foreign.contains(id) || !previous.contains_key(id)
            })
        });
        for model in &wanted {
            let id = model.id.as_str();
            if !previous.contains_key(id)
                && !available.iter().any(|known| known.as_str() == Some(id))
            {
                available.push(Value::String(model.id.clone()));
            }
        }
    }
    Ok((Value::Object(object), written))
}

fn entry_id(entry: &Value) -> Option<&str> {
    entry
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

fn is_custom(fields: &Map<String, Value>) -> bool {
    fields
        .get("vendor")
        .and_then(Value::as_str)
        .is_some_and(|vendor| vendor.eq_ignore_ascii_case(CUSTOM_VENDOR))
}

/// Liftgate's own entry: `vendor: "liftgate"`, or WorkBuddy's `Custom` copy of one, which keeps
/// the launch-scoped `url`. A copy with no `url` counts only when Liftgate recorded writing its
/// id, whatever key it holds (WorkBuddy may encrypt it, and removal or a new gateway key must
/// still find it). An entry pointed anywhere else is never Liftgate's, whatever key it holds: a
/// keyless gateway's placeholder is shared with other endpoints.
fn is_ours(entry: &Value, last: &Written) -> bool {
    let Value::Object(fields) = entry else {
        return false;
    };
    match fields.get("vendor").and_then(Value::as_str) {
        Some(VENDOR) => true,
        Some(_) if is_custom(fields) => {
            match fields
                .get("url")
                .and_then(Value::as_str)
                .filter(|url| !url.trim().is_empty())
            {
                Some(url) => url.contains(&format!("/l/{LAUNCH_HARNESS}/")),
                None => entry_id(entry).is_some_and(|id| last.models.contains_key(id)),
            }
        }
        _ => false,
    }
}

/// `(supportedLengths, defaultLength)`: WorkBuddy shows its context menu only with two sizes or
/// more.
fn context_lengths(model: &CatalogModel) -> (Vec<u64>, u64) {
    let window = match model.context_window.max(model.default_context) {
        0 => FALLBACK_CONTEXT_WINDOW,
        window => window,
    };
    let default = match model.default_context {
        0 => window,
        default => default,
    };
    let mut sizes = vec![default, window];
    if default == window {
        sizes.push(window / 2);
    }
    sizes.retain(|size| *size > 0);
    sizes.sort_unstable();
    sizes.dedup();
    (sizes, default)
}

/// The entry for `model`, on top of `previous` (Liftgate's entry the file held, keys and all).
fn build_entry(
    model: &CatalogModel,
    sync: &ModelsSync<'_>,
    previous: Option<&Map<String, Value>>,
    last: Option<&WrittenModel>,
) -> (Value, WrittenModel) {
    let custom = previous.is_some_and(is_custom);
    // The user's when it is not what Liftgate wrote last; with no record, when WorkBuddy saved
    // the entry as the user's.
    let users = |value: &Value, last: Option<Value>| match last {
        Some(last) => *value != last,
        None => custom,
    };

    let max_output = previous
        .and_then(|fields| fields.get("maxOutputTokens"))
        .filter(|value| value.as_u64().is_some_and(|tokens| tokens > 0))
        .filter(|value| {
            users(
                value,
                last.and_then(|l| l.max_output_tokens).map(Value::from),
            )
        })
        .cloned()
        .unwrap_or_else(|| Value::from(model.max_output_tokens));

    let previous_reasoning = previous
        .and_then(|fields| fields.get("reasoning"))
        .and_then(Value::as_object);
    let default_effort = previous_reasoning
        .and_then(|reasoning| reasoning.get("defaultEffort"))
        .filter(|value| {
            value
                .as_str()
                .is_some_and(|effort| model.efforts.iter().any(|e| e == effort))
        })
        .filter(|value| {
            users(
                value,
                last.and_then(|l| l.default_effort.clone()).map(Value::from),
            )
        })
        .cloned()
        .or_else(|| model.default_effort.clone().map(Value::from));

    let mut entry = previous.cloned().unwrap_or_default();
    let vendor = if custom { CUSTOM_VENDOR } else { VENDOR };
    let (lengths, default_length) = context_lengths(model);
    let mut context = entry
        .get("contextWindow")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    context.insert("supportedLengths".to_owned(), json!(lengths));
    context.insert("defaultLength".to_owned(), json!(default_length));
    let reasons = !model.efforts.is_empty();
    for (key, value) in [
        ("id", json!(model.id)),
        ("name", json!(model.name)),
        ("vendor", json!(vendor)),
        ("api", json!(RESPONSES_API)),
        ("url", json!(sync.url)),
        ("apiKey", json!(sync.api_key)),
        (
            "maxInputTokens",
            json!(model.context_window.max(default_length)),
        ),
        ("maxOutputTokens", max_output),
        ("contextWindow", Value::Object(context)),
        ("supportsToolCall", json!(true)),
        ("supportsImages", json!(model.supports_images)),
        ("supportsReasoning", json!(reasons)),
    ] {
        entry.insert(key.to_owned(), value);
    }
    // A request that bypasses `{url}/responses` would miss the gateway's Responses ingress.
    entry.remove("useCustomProtocol");
    if reasons {
        let mut reasoning = previous_reasoning.cloned().unwrap_or_default();
        reasoning.insert("supportedEfforts".to_owned(), json!(model.efforts));
        reasoning.insert("canDisableThinking".to_owned(), json!(false));
        match &default_effort {
            Some(effort) => reasoning.insert("defaultEffort".to_owned(), effort.clone()),
            None => reasoning.remove("defaultEffort"),
        };
        entry.insert("reasoning".to_owned(), Value::Object(reasoning));
    } else {
        entry.remove("reasoning");
    }
    let record = WrittenModel {
        max_output_tokens: Some(model.max_output_tokens),
        default_effort: model.default_effort.clone(),
    };
    (Value::Object(entry), record)
}
