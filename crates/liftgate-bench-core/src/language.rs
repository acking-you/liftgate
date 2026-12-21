use super::{CATALOG, Catalog, HARNESSES, Harness, Invalid, MODES, Task};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, HashMap},
    str::FromStr,
    sync::LazyLock,
};

/// UI preferences never select the prompt. Old plans ran the Chinese catalog.
#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Zh,
    En,
}
impl FromStr for Language {
    type Err = Invalid;
    fn from_str(input: &str) -> Result<Self, Invalid> {
        match input {
            "zh" => Ok(Self::Zh),
            "en" => Ok(Self::En),
            _ => Err(Invalid("Expected zh or en")),
        }
    }
}

#[derive(Deserialize)]
struct TaskText {
    title: String,
    instruction: String,
    labels: [String; 6],
}
#[derive(Deserialize)]
struct HarnessText {
    enabled: String,
    detail: String,
}
#[derive(Deserialize)]
struct English {
    categories: HashMap<String, String>,
    tasks: HashMap<String, TaskText>,
    rule: String,
    harnesses: HashMap<String, HarnessText>,
    modes: Box<RawValue>,
    history: HashMap<String, [String; 2]>,
}

static EN: LazyLock<English> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../bench/data/en.json"))
        .expect("bundled English text matches the schema")
});

pub fn canonical_category(input: &str) -> &str {
    EN.categories
        .iter()
        .find(|(_, en)| en.eq_ignore_ascii_case(input))
        .map_or(input, |(zh, _)| zh)
}

impl Language {
    pub fn catalog(self) -> &'static Catalog {
        static TRANSLATED: LazyLock<Catalog> = LazyLock::new(|| {
            let mut catalog = CATALOG.clone();
            catalog.rubric.rule.clone_from(&EN.rule);
            for t in &mut catalog.tasks {
                let text = EN
                    .tasks
                    .get(&t.id)
                    .expect("each bundled task has an English prompt");
                t.title.clone_from(&text.title);
                t.instruction.clone_from(&text.instruction);
                t.labels.clone_from(&text.labels);
                t.category = EN
                    .categories
                    .get(&t.category)
                    .expect("all task categories are translated")
                    .clone();
            }
            catalog
        });
        match self {
            Self::Zh => &CATALOG,
            Self::En => &TRANSLATED,
        }
    }

    pub fn task(self, id: &str) -> Result<&'static Task, Invalid> {
        self.catalog()
            .tasks
            .iter()
            .find(|t| t.id.eq_ignore_ascii_case(id))
            .ok_or(Invalid("Unknown task ID"))
    }

    pub fn categories(self) -> BTreeMap<&'static str, Vec<&'static str>> {
        let mut groups = BTreeMap::new();
        for t in &self.catalog().tasks {
            groups
                .entry(t.category.as_str())
                .or_insert_with(Vec::new)
                .push(t.id.as_str());
        }
        groups
    }

    pub fn harnesses(self) -> &'static [Harness] {
        static TRANSLATED: LazyLock<Vec<Harness>> = LazyLock::new(|| {
            let mut list = HARNESSES.clone();
            for h in &mut list {
                let text = EN
                    .harnesses
                    .get(&h.id)
                    .expect("each bundled harness has an English description");
                h.detail.clone_from(&text.detail);
                h.enabled.clone_from(&text.enabled);
            }
            list
        });
        match self {
            Self::Zh => &HARNESSES,
            Self::En => &TRANSLATED,
        }
    }

    pub fn modes(self) -> &'static str {
        match self {
            Self::Zh => MODES,
            Self::En => EN.modes.get(),
        }
    }
}

pub fn english_history(id: &str) -> Option<&'static [String; 2]> {
    EN.history.get(id)
}
