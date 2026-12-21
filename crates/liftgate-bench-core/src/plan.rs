use super::{CATALOG, Invalid, Language, Task, canonical_category, harness};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, str::FromStr};

impl Language {
    pub fn select(self, query: &str) -> Result<Vec<&'static Task>, Invalid> {
        if query == "quick" {
            return CATALOG.quick.iter().map(|id| self.task(id)).collect();
        }
        let category = canonical_category(query);
        let tier = super::tier(query);
        let suite: Vec<_> = self
            .catalog()
            .tasks
            .iter()
            .zip(&CATALOG.tasks)
            .filter(|(_, t)| {
                query == "all"
                    || t.suite == query
                    || t.category == category
                    || tier == Some(t.difficulty.tier)
            })
            .map(|(t, _)| t)
            .collect();
        if !suite.is_empty() {
            return Ok(suite);
        }
        let mut seen = HashSet::new();
        query
            .split(',')
            .map(|id| {
                let t = self.task(id)?;
                if !seen.insert(&t.id) {
                    return Err(Invalid("Duplicate task ID"));
                }
                Ok(t)
            })
            .collect()
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct Limit(u32);
impl TryFrom<u32> for Limit {
    type Error = Invalid;
    fn try_from(n: u32) -> Result<Self, Self::Error> {
        (1..=86400)
            .contains(&n)
            .then_some(Self(n))
            .ok_or(Invalid("Limit must be 1 to 86400 seconds"))
    }
}
impl From<Limit> for u32 {
    fn from(v: Limit) -> Self {
        v.0
    }
}
impl Default for Limit {
    fn default() -> Self {
        Self(540)
    }
}

#[derive(Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Client {
    #[default]
    Cli,
    App,
    Both,
    Split,
}
impl FromStr for Client {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "cli" => Ok(Self::Cli),
            "app" => Ok(Self::App),
            "both" => Ok(Self::Both),
            "split" => Ok(Self::Split),
            _ => Err(Invalid("Expected cli, app, both or split")),
        }
    }
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Off,
    On,
}
impl FromStr for Side {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "off" => Ok(Self::Off),
            "on" => Ok(Self::On),
            _ => Err(Invalid("Expected off or on")),
        }
    }
}
impl Side {
    pub fn other(self) -> Self {
        match self {
            Self::Off => Self::On,
            Self::On => Self::Off,
        }
    }
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum First {
    Off,
    On,
    Parallel,
}
impl From<Side> for First {
    fn from(side: Side) -> Self {
        match side {
            Side::Off => Self::Off,
            Side::On => Self::On,
        }
    }
}

fn quick() -> String {
    "quick".into()
}
fn codex() -> Vec<String> {
    vec!["codex".into()]
}
pub const fn seed() -> u64 {
    141
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest {
    #[serde(default)]
    pub lang: Language,
    #[serde(default = "quick")]
    pub tasks: String,
    pub models: Vec<String>,
    #[serde(default = "codex")]
    pub harnesses: Vec<String>,
    #[serde(default)]
    pub client: Client,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub strict: bool,
    #[serde(default)]
    pub limit: Limit,
    #[serde(default = "seed")]
    pub seed: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub task: String,
    pub model: String,
    pub harness: String,
    pub client: String,
    pub effort: String,
}
#[derive(Serialize, Deserialize)]
pub struct Planned {
    #[serde(flatten)]
    pub entry: Entry,
    pub first: Side,
}
#[derive(Serialize, Deserialize)]
pub struct Plan {
    #[serde(default)]
    pub lang: Language,
    pub base: String,
    pub limit: Limit,
    pub strict: bool,
    pub seed: u64,
    pub pairs: Vec<Planned>,
}
fn unique(list: &[String]) -> bool {
    !list.is_empty() && list.iter().collect::<HashSet<_>>().len() == list.len()
}
fn model_id(id: &str) -> bool {
    id.len() <= 150
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./@:+-".contains(&b))
}
impl PlanRequest {
    pub fn plan(&self) -> Result<Plan, Invalid> {
        if !unique(&self.models)
            || self.models.len() > 32
            || !self.models.iter().all(|s| model_id(s))
        {
            return Err(Invalid("Use 1–32 unique Liftgate model IDs"));
        }
        if !unique(&self.harnesses) {
            return Err(Invalid("Expected unique harness IDs"));
        }
        for id in &self.harnesses {
            harness(id)?;
        }
        let has_codex = self.harnesses.iter().any(|s| s == "codex");
        if !has_codex && (self.effort.is_some() || self.client != Client::Cli || self.strict) {
            return Err(Invalid(
                "Reasoning overrides, desktop and strict mode require Codex",
            ));
        }
        let effort = self.effort.as_deref().unwrap_or("high");
        if !matches!(effort, "low" | "medium" | "high" | "xhigh") {
            return Err(Invalid("Expected low, medium, high or xhigh"));
        }
        let (mut web, mut rust): (Vec<_>, Vec<_>) = self
            .lang
            .select(&self.tasks)?
            .into_iter()
            .partition(|t| t.web());
        let mut rng = fastrand::Rng::with_seed(self.seed);
        rng.shuffle(&mut web);
        rng.shuffle(&mut rust);
        let mut order: Vec<_> = web
            .into_iter()
            .enumerate()
            .chain(rust.into_iter().enumerate())
            .collect();
        rng.shuffle(&mut order);
        let count = order.len()
            * self.models.len()
            * (self.harnesses.len() + usize::from(self.client == Client::Both));
        if count > 5000 {
            return Err(Invalid("Limit each run to 5000 pairs"));
        }
        let mut pairs = Vec::with_capacity(count);
        for (i, t) in order {
            for model in &self.models {
                for h in &self.harnesses {
                    let client = if h == "codex" {
                        self.client
                    } else {
                        Client::Cli
                    };
                    let (entries, index): (&[&str], usize) = match client {
                        Client::Cli => (&["cli"], i),
                        Client::App => (&["app"], i),
                        Client::Both => (&["cli", "app"], i),
                        Client::Split if i % 2 == 0 => (&["cli"], i / 2),
                        Client::Split => (&["app"], i / 2),
                    };
                    for (j, entry) in entries.iter().enumerate() {
                        let first = if ((index + j) as u64 ^ self.seed) & 1 == 0 {
                            Side::Off
                        } else {
                            Side::On
                        };
                        pairs.push(Planned {
                            entry: Entry {
                                task: t.id.clone(),
                                client: (*entry).into(),
                                model: model.clone(),
                                harness: h.clone(),
                                effort: if h == "codex" { effort } else { "default" }.into(),
                            },
                            first,
                        });
                    }
                }
            }
        }
        Ok(Plan {
            lang: self.lang,
            base: CATALOG.base.clone(),
            limit: self.limit,
            strict: self.strict,
            seed: self.seed,
            pairs,
        })
    }
}
