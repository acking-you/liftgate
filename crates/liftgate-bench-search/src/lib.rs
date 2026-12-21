//! The index unit is a task, a single comparison pair, or one explicitly captured trace.
//! Text and facet selection are shared by the directory and ClickHouse adapters.
mod documents;
mod index;

pub use documents::{Document, Hit, localized, pairs, trace};
pub use index::Index;
use liftgate_bench_core::{CATALOG, HISTORY, Invalid, Language, Report};
use serde::Deserialize;
use std::{str::FromStr, sync::LazyLock};
use uuid::Uuid;

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Tasks,
    History,
    #[default]
    Runs,
    Traces,
}
impl FromStr for Scope {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "tasks" => Ok(Self::Tasks),
            "history" => Ok(Self::History),
            "runs" => Ok(Self::Runs),
            "traces" => Ok(Self::Traces),
            _ => Err(Invalid("Expected tasks, history, runs or traces")),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Request {
    pub lang: Language,
    pub scope: Scope,
    pub q: String,
    pub run_id: Option<Uuid>,
    pub task: Option<String>,
    pub model: Option<String>,
    pub harness: Option<String>,
    pub limit: Option<usize>,
    pub offset: usize,
}

pub struct Query {
    input: Request,
    terms: Vec<String>,
    grams: Vec<(char, char)>,
}
impl TryFrom<Request> for Query {
    type Error = Invalid;
    fn try_from(input: Request) -> Result<Self, Invalid> {
        let terms: Vec<_> = input.q.split_whitespace().map(str::to_lowercase).collect();
        if terms.len() > 8
            || input.q.chars().count() > 256
            || input.q.chars().any(char::is_control)
            || [&input.task, &input.model, &input.harness]
                .into_iter()
                .flatten()
                .any(|v| {
                    v.trim().is_empty()
                        || v.chars().count() > 200
                        || v.chars().any(char::is_control)
                })
        {
            return Err(Invalid(
                "Use up to 8 search terms and 256 characters, with valid task, model or harness filters",
            ));
        }
        let mut query = Self {
            input,
            terms,
            grams: Vec::new(),
        };
        if query.terms.is_empty() && query.fields().next().is_none() && query.run_id().is_none() {
            return Err(Invalid(
                "Specify a query or an exact run, task, model or harness filter",
            ));
        }
        if matches!(query.scope(), Scope::Tasks | Scope::History) && query.run_id().is_some() {
            return Err(Invalid(
                "Run ID filters apply to saved runs and traces only",
            ));
        }
        if query.scope() == Scope::Tasks
            && (query.input.model.is_some() || query.input.harness.is_some())
        {
            return Err(Invalid(
                "Model and harness filters apply to measurements only",
            ));
        }
        // A directory query may visit many independent run segments.
        // Prepare the lookup keys just once.
        let mut grams: Vec<_> = query.terms.iter().flat_map(|s| index::grams(s)).collect();
        for (_, value) in query.fields() {
            grams.extend(index::grams(&value.to_lowercase()));
        }
        grams.sort_unstable();
        grams.dedup();
        query.grams = grams;
        Ok(query)
    }
}
impl Query {
    pub fn lang(&self) -> Language {
        self.input.lang
    }
    pub fn scope(&self) -> Scope {
        self.input.scope
    }
    pub fn run_id(&self) -> Option<Uuid> {
        self.input.run_id
    }
    pub fn limit(&self) -> usize {
        self.input.limit.unwrap_or(30).clamp(1, 100)
    }
    pub fn offset(&self) -> usize {
        self.input.offset
    }
    pub fn terms(&self) -> &[String] {
        &self.terms
    }
    pub fn fields(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("model", &self.input.model),
            ("harness", &self.input.harness),
            ("task", &self.input.task),
        ]
        .into_iter()
        .filter_map(|(k, s)| Some((k, s.as_deref()?)))
    }
    pub fn matches(&self, doc: &Document) -> bool {
        let h = &doc.hit;
        self.run_id().is_none_or(|id| h.run_id == Some(id))
            && self
                .input
                .model
                .as_ref()
                .is_none_or(|v| h.model.as_ref() == Some(v))
            && self
                .input
                .harness
                .as_ref()
                .is_none_or(|v| h.harness.as_ref() == Some(v))
            && self.input.task.as_ref().is_none_or(|v| h.task == *v)
            && self.terms.iter().all(|t| doc.text.contains(t))
    }
    /// Static collections are available without a gateway, database or writable state.
    pub fn builtin(&self) -> Option<Vec<Hit>> {
        static TASKS: LazyLock<Index> =
            LazyLock::new(|| CATALOG.tasks.iter().map(documents::task).collect());
        static HISTORY_INDEX: LazyLock<Index> = LazyLock::new(|| {
            let report: Report =
                serde_json::from_str(HISTORY).expect("bundled history matches the report schema");
            pairs(None, &report).collect()
        });
        let index = match self.scope() {
            Scope::Tasks => &*TASKS,
            Scope::History => &*HISTORY_INDEX,
            Scope::Runs | Scope::Traces => return None,
        };
        Some(localized(
            self.lang(),
            index
                .hits(self)
                .skip(self.offset())
                .take(self.limit())
                .cloned()
                .collect(),
        ))
    }
}
