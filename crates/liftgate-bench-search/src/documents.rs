use liftgate_bench_core::{self as core, Entry, Language, Mode, Report, Side, Status, Task, Trace};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Hit {
    pub task: String,
    pub title: String,
    pub run_id: Option<Uuid>,
    pub cohort: Option<String>,
    pub batch: Option<String>,
    pub pair: Option<usize>,
    pub model: Option<String>,
    pub harness: Option<String>,
    pub client: Option<String>,
    pub ordinal: Option<u32>,
    pub side: Option<Side>,
}
pub struct Document {
    pub hit: Hit,
    pub text: String,
}
impl Document {
    fn add(&mut self, value: &str) {
        self.text.push('\n');
        self.text.push_str(&value.to_lowercase());
    }
    fn entry(entry: &Entry, id: Option<Uuid>) -> Self {
        let mut doc = Self {
            hit: Hit {
                task: entry.task.clone(),
                title: core::task(&entry.task)
                    .map(|t| t.title.clone())
                    .unwrap_or_default(),
                model: Some(entry.model.clone()),
                harness: Some(entry.harness.clone()),
                client: Some(entry.client.clone()),
                run_id: id,
                ..Hit::default()
            },
            text: String::new(),
        };
        for value in [
            &entry.task,
            &entry.model,
            &entry.harness,
            &entry.client,
            &entry.effort,
        ] {
            doc.add(value);
        }
        if let Ok(t) = core::task(&entry.task) {
            doc.catalog(t, false);
        }
        doc
    }

    fn catalog(&mut self, task: &Task, full: bool) {
        self.add(&task.scope);
        self.add(&task.suite);
        self.add(task.difficulty.tier);
        self.add(task.difficulty.tier_zh);
        for t in std::iter::once(task).chain(Language::En.task(&task.id)) {
            self.add(&t.title);
            self.add(&t.category);
            if full {
                self.add(&t.instruction);
                for label in &t.labels {
                    self.add(label);
                }
            }
        }
    }
}

pub(super) fn task(t: &Task) -> Document {
    let mut doc = Document {
        hit: Hit {
            task: t.id.clone(),
            title: t.title.clone(),
            ..Hit::default()
        },
        text: t.id.clone(),
    };
    doc.catalog(t, true);
    doc
}

pub fn localized(lang: Language, mut hits: Vec<Hit>) -> Vec<Hit> {
    if lang == Language::En {
        for hit in &mut hits {
            if let Ok(t) = lang.task(&hit.task) {
                hit.title.clone_from(&t.title);
            }
            if hit.run_id.is_none()
                && let Some([title, _]) = hit.cohort.as_deref().and_then(core::english_history)
            {
                hit.batch = Some(title.clone());
            }
        }
    }
    hits
}

pub fn pairs(id: Option<Uuid>, report: &Report) -> impl Iterator<Item = Document> + '_ {
    report.cohorts.iter().flat_map(move |c| {
        c.pairs.iter().enumerate().map(move |(i, p)| {
            let mut doc = Document::entry(&p.entry, id);
            doc.hit.cohort = Some(c.id.clone());
            doc.hit.batch = Some(c.title.clone());
            doc.hit.pair = Some(i);
            // Persisted run and cohort IDs contain random UUIDs. A short term
            // must not spuriously match every pair in an imported run.
            if id.is_none() {
                doc.add(&c.id);
                if let Some([title, note]) = core::english_history(&c.id) {
                    doc.add(title);
                    doc.add(note);
                }
            }
            for s in [&c.title, &c.date, &c.build, &c.note] {
                doc.add(s);
            }
            doc.add(match c.mode {
                Mode::Hybrid => "hybrid",
                Mode::Strict => "strict",
                Mode::Native => "native",
            });
            if let Some(prompt) = &p.instruction {
                doc.add(prompt);
            } else if let Ok(t) = core::task(&p.entry.task) {
                doc.add(&t.instruction);
            }
            for arm in [&p.off, &p.on].into_iter().flatten() {
                doc.add(match arm.status {
                    Status::Valid => "valid",
                    Status::Timeout => "timeout",
                    Status::Failed => "failed",
                    Status::Scope => "scope",
                    Status::Build => "build",
                    Status::Primary => "primary",
                    Status::Unverified => "unverified",
                });
                for s in [&arm.resolved, &arm.provider, &arm.observed]
                    .into_iter()
                    .flatten()
                {
                    doc.add(s);
                }
            }
            if let Some(reason) = p.exclusion() {
                doc.add(reason);
            }
            doc
        })
    })
}

// Never include trace text in a report document. Even the trace index is restricted
// to the typed, sanitised fields captured by the runner.
pub fn trace(id: Uuid, trace: &Trace) -> Document {
    let mut doc = Document::entry(&trace.entry, Some(id));
    doc.hit.ordinal = Some(trace.ordinal);
    doc.hit.side = Some(trace.side);
    doc.add(match trace.side {
        Side::On => "on",
        Side::Off => "off",
    });
    for req in &trace.requests {
        for s in [&req.task_id, &req.provider, &req.model, &req.phase] {
            doc.add(s);
        }
        if let Some(route) = &req.route {
            doc.add(&route.id);
            for step in &route.steps {
                doc.add(&step.step);
                for s in [&step.chosen, &step.instance, &step.node, &step.outcome]
                    .into_iter()
                    .flatten()
                {
                    doc.add(s);
                }
            }
        }
    }
    for tool in &trace.tools {
        doc.add(&tool.tool);
        doc.add(tool.status.as_str());
    }
    doc
}
