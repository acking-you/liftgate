//! Provider-reported activity, separate from tools a harness is asked to run.
//! Only project displayable fields. Never copy an opaque provider payload, signatures,
//! encrypted search results, binary documents, headers or environment into telemetry.
use serde_json::{Value, json, value::RawValue};

/// Upper bound for one provider field before the gateway's configured ledger limits.
const FIELD_BYTES: usize = 16 * 1024;
const MAX_RESULTS: usize = 24;

/// A provider can report the name, arguments and result in separate frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    pub id: String,
    /// Empty for a partial update that must not start a new call.
    pub name: String,
    pub arguments: Option<String>,
    pub report: Report,
}

/// A missing result is different from a failed tool. A pending report has no end time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Report {
    #[default]
    Pending,
    /// A content update before the provider sends the terminal status.
    Progress(String),
    Completed(Option<String>),
    Failed(Option<String>),
}

/// The lifecycle seen by the gateway and the web client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    InProgress,
    Completed,
    Failed,
}

impl Report {
    #[must_use]
    pub const fn phase(&self) -> Phase {
        match self {
            Self::Pending | Self::Progress(_) => Phase::InProgress,
            Self::Completed(_) => Phase::Completed,
            Self::Failed(_) => Phase::Failed,
        }
    }

    #[must_use]
    pub fn finished(failed: bool, output: Option<String>) -> Self {
        if failed {
            Self::Failed(output)
        } else {
            Self::Completed(output)
        }
    }

    #[must_use]
    pub fn from_status(status: &str, output: Option<String>) -> Self {
        match status.trim().to_ascii_lowercase().as_str() {
            "failed" | "error" | "cancelled" | "canceled" | "rejected" | "incomplete" => {
                Self::Failed(output)
            }
            "completed" | "success" | "succeeded" | "done" => Self::Completed(output),
            _ => output.map_or(Self::Pending, Self::Progress),
        }
    }
}

/// One provider-hosted web action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostedWebActivity {
    Search {
        id: String,
        query: Option<String>,
    },
    Fetch {
        id: String,
        url: String,
        pattern: Option<String>,
    },
}

impl HostedWebActivity {
    /// The same search or page read, for the dashboard only.
    #[must_use]
    pub fn telemetry(&self, report: Report) -> Activity {
        match self {
            Self::Search { id, query } => Activity::search(id, query.as_deref(), report),
            Self::Fetch { id, url, pattern } => {
                Activity::fetch(id, url, pattern.as_deref(), report)
            }
        }
    }

    /// Provider call id (a call may be reported more than once; consumers de-duplicate on it).
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Search { id, .. } | Self::Fetch { id, .. } => id,
        }
    }
}

impl Activity {
    #[must_use]
    pub fn new(id: &str, name: &str, arguments: Option<String>, report: Report) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments,
            report,
        }
    }

    #[must_use]
    pub fn search(id: &str, query: Option<&str>, report: Report) -> Self {
        Self::new(
            id,
            "web_search",
            query
                .filter(|q| !q.is_empty())
                .map(|q| json!({"query": bounded(q)}).to_string()),
            report,
        )
    }

    #[must_use]
    pub fn fetch(id: &str, url: &str, pattern: Option<&str>, report: Report) -> Self {
        let url = display_url(url);
        let arguments = (url.is_some() || pattern.is_some())
            .then(|| json!({"url": url, "pattern": pattern.map(bounded)}).to_string());
        Self::new(id, "web_fetch", arguments, report)
    }

    #[must_use]
    pub fn update(id: &str, report: Report) -> Self {
        Self::new(id, "", None, report)
    }
}

/// Bounded UTF-8 text with a visible truncation marker.
#[must_use]
pub fn bounded(text: &str) -> String {
    if text.len() <= FIELD_BYTES {
        return text.to_owned();
    }
    let end = text.floor_char_boundary(FIELD_BYTES - '…'.len_utf8());
    format!("{}…", text.get(..end).unwrap_or_default())
}

/// Do not retain credentials or signed query strings in a clickable source.
/// This projection is for local display only and never changes provider traffic.
fn display_url(raw: &str) -> Option<String> {
    if raw.len() > 4096 {
        return None;
    }
    let mut parsed = url::Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "https" | "http")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    if parsed.query_pairs().any(|(key, _)| {
        let key = key.to_ascii_lowercase();
        matches!(key.as_str(), "key" | "code" | "sig" | "jwt" | "state")
            || [
                "auth",
                "token",
                "secret",
                "credential",
                "password",
                "signature",
                "api_key",
                "apikey",
                "api-key",
                "session",
            ]
            .iter()
            .any(|field| key.contains(field))
    }) {
        parsed.set_query(None);
    }
    if parsed.fragment().is_some_and(|frag| frag.contains('=')) {
        parsed.set_fragment(None);
    }
    Some(parsed.into())
}

/// Omit very large raw JSON fields before parsing (e.g. embedded image data).
#[must_use]
pub fn project_raw(raw: &RawValue) -> Option<String> {
    if raw.get().len() > 16 * FIELD_BYTES {
        return None;
    }
    project(&serde_json::from_str::<Value>(raw.get()).ok()?)
}

/// Extract text, source titles/links, status and errors from ACP content, API results or
/// structured tool input. Provider-specific envelopes such as Gemini's `web` are transparent.
#[must_use]
pub fn project(value: &Value) -> Option<String> {
    let mut remaining = FIELD_BYTES;
    let data = select(value, &mut remaining, 0)?;
    Some(match data {
        Value::String(text) => text,
        data => data.to_string(),
    })
}

fn select(value: &Value, budget: &mut usize, depth: usize) -> Option<Value> {
    if *budget < 16 || depth > 6 {
        return None;
    }
    *budget -= 16;
    match value {
        Value::String(text)
            if !text.is_empty()
                && !text
                    .trim_start()
                    .get(..5)
                    .is_some_and(|v| v.eq_ignore_ascii_case("data:")) =>
        {
            let end = text.floor_char_boundary((*budget).min(text.len()));
            *budget -= end;
            let mut out = text.get(..end)?.to_owned();
            if end < text.len() {
                out.push('…');
            }
            Some(Value::String(out))
        }
        Value::Array(items) => {
            let entries: Vec<_> = items
                .iter()
                .take(MAX_RESULTS)
                .filter_map(|v| select(v, budget, depth + 1))
                .collect();
            (!entries.is_empty()).then_some(Value::Array(entries))
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            // Do not descend into unrecognized fields, including base64 data and opaque tokens.
            for key in ["url", "uri", "href", "link"] {
                if let Some(url) = map.get(key).and_then(Value::as_str).and_then(display_url)
                    && url.len().saturating_add(16) <= *budget
                {
                    *budget -= url.len() + 16;
                    out.insert(key.to_owned(), Value::String(url));
                }
            }
            for key in [
                "title",
                "web",
                "query",
                "queries",
                "pattern",
                "path",
                "file_path",
                "filePath",
                "filename",
                "language",
                "description",
                "status",
                "error_code",
                "error",
                "message",
                "code",
                "sources",
                "results",
                "result",
                "snippet",
                "text",
                "content",
                "output",
                "outputs",
                "logs",
                "stdout",
                "stderr",
                "exit_code",
                "outcome",
                "return_code",
                "document",
                "source",
            ] {
                if let Some(v) = map.get(key).and_then(|v| select(v, budget, depth + 1)) {
                    out.insert(key.to_owned(), v);
                }
            }
            if map.get("type").and_then(Value::as_str) == Some("text")
                && let Some(text) = map.get("data").and_then(|v| select(v, budget, depth + 1))
            {
                out.insert("text".into(), text);
            }
            (!out.is_empty()).then_some(Value::Object(out))
        }
        Value::Number(_) | Value::Bool(_) => Some(value.clone()),
        Value::String(_) | Value::Null => None,
    }
}

fn item_result(item: &Value, output: Option<String>) -> Report {
    if item.get("error").is_some_and(|v| !v.is_null()) {
        return Report::Failed(output);
    }
    match item.get("status").and_then(Value::as_str) {
        Some(status) => Report::from_status(status, output),
        None => Report::Completed(output),
    }
}

/// Outcome of a Responses or Codex completed search item. A search can contain several
/// queries and a (separate) list of consulted sources.
#[must_use]
pub fn openai_web_report(item: &Value) -> Report {
    let output = item.get("error").and_then(project).or_else(|| {
        let action = item.get("action")?;
        if action.get("sources").is_some()
            || action
                .get("queries")
                .and_then(Value::as_array)
                .is_some_and(|q| q.len() > 1)
        {
            project(action)
        } else {
            item.get("sources").and_then(project)
        }
    });
    item_result(item, output)
}

/// Other hosted Responses items. A function or custom tool is always the caller's job.
/// No generated image or file bytes are retained.
#[must_use]
pub fn openai_builtin(item: &Value, finished: bool) -> Option<Activity> {
    let name = match item.get("type")?.as_str()? {
        "file_search_call" => "file_search",
        "code_interpreter_call" => "code_interpreter",
        "image_generation_call" => "image_generation",
        _ => return None,
    };
    let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
    if !finished && id.is_empty() {
        return None;
    }
    let args = item
        .get("queries")
        .or_else(|| item.get("code"))
        .and_then(project);
    let report = if finished {
        let output = ["error", "results", "outputs"]
            .into_iter()
            .find_map(|key| item.get(key).and_then(project));
        item_result(item, output)
    } else {
        Report::Pending
    };
    Some(Activity::new(id, name, args, report))
}
