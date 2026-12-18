//! Codex has a model menu and a separate reasoning effort control. Some
//! providers take an effort field, others publish a model per effort. Project
//! the latter into one menu entry, keeping old slugs for resumed threads.
use std::collections::HashMap;

use serde::Deserialize;

pub const LEVELS: [&str; 4] = ["low", "medium", "high", "xhigh"];

mod effort;
pub use effort::{Effort, ModelPage, app_server, responses};

pub struct Model<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub listed: bool,
    pub effort: &'a Effort,
    /// Some for an instance-qualified entry or to disambiguate a bare
    /// family in a graph where another provider already serves the base.
    pub instance: Option<&'a str>,
}

pub struct Choice<'a> {
    pub source: usize,
    pub slug: String,
    pub listed: bool,
    pub default: Option<&'static str>,
    pub levels: Vec<&'static str>,
    pub alias_of: Option<String>,
    pub name: &'a str,
}

/// Split only the four effort levels the gateway knows how to express.
#[must_use]
pub fn variant(id: &str) -> Option<(&str, &'static str)> {
    let (base, suffix) = id.rsplit_once('-')?;
    let level = LEVELS
        .into_iter()
        .find(|s| s.eq_ignore_ascii_case(suffix))?;
    (!base.is_empty()).then_some((base, level))
}

fn family(model: &Model<'_>) -> Option<(String, &'static str)> {
    if model.effort != &Effort::Variants {
        return None;
    }
    let bare = model
        .instance
        .and_then(|i| model.id.strip_suffix(i)?.strip_suffix('@'))
        .unwrap_or(model.id);
    let (base, level) = variant(bare)?;
    let slug = model
        .instance
        .map_or_else(|| base.to_owned(), |i| format!("{base}@{i}"));
    Some((slug, level))
}

/// Prefer high by default. If a model has a smaller vocabulary, never invent
/// an extra level or silently send it to a neighboring model family.
fn preferred(levels: &[&'static str], requested: Option<&str>) -> Option<&'static str> {
    requested
        .and_then(|r| levels.iter().copied().find(|l| *l == r))
        .or_else(|| {
            ["high", "medium", "low", "xhigh"]
                .into_iter()
                .find(|l| levels.contains(l))
        })
}

struct Family {
    representative: usize,
    levels: Vec<&'static str>,
    listed: bool,
    requested: Option<&'static str>,
}

/// Input is already in provider/menu order. A family's first listed member
/// supplies its display metadata. Hidden aliases never appear in the picker.
#[must_use]
pub fn choices<'a>(models: &[Model<'a>], default: &str) -> Vec<Choice<'a>> {
    let mut families = HashMap::new();
    for (idx, model) in models.iter().enumerate() {
        let Some((slug, level)) = family(model) else {
            continue;
        };
        let group = families.entry(slug).or_insert_with(|| Family {
            representative: idx,
            levels: Vec::with_capacity(4),
            listed: false,
            requested: None,
        });
        if model.listed && !group.listed {
            group.representative = idx;
        }
        group.listed |= model.listed;
        if model.id.eq_ignore_ascii_case(default) {
            group.requested = Some(level);
        }
        if !group.levels.contains(&level) {
            group.levels.push(level);
        }
    }
    for group in families.values_mut() {
        group
            .levels
            .sort_by_key(|level| LEVELS.iter().position(|l| l == level));
    }

    let mut entries = Vec::with_capacity(models.len() + families.len());
    for (idx, model) in models.iter().enumerate() {
        let name = model.name;
        let mut single = |levels: &[&'static str], requested: Option<&str>| {
            entries.push(Choice {
                source: idx,
                name,
                slug: model.id.to_owned(),
                listed: model.listed,
                levels: levels.to_vec(),
                default: preferred(levels, requested).or_else(|| levels.first().copied()),
                alias_of: None,
            });
        };
        let Some((slug, level)) = family(model) else {
            match model.effort {
                Effort::Field { levels, default } => single(levels, *default),
                Effort::Variants if families.contains_key(model.id) => {}
                Effort::Variants | Effort::Fixed => single(&[], None),
            }
            continue;
        };
        let Some(group) = families.get(&slug) else {
            continue;
        };
        if group.representative == idx {
            entries.push(Choice {
                source: idx,
                name,
                slug: slug.clone(),
                listed: group.listed,
                levels: group.levels.clone(),
                default: preferred(&group.levels, group.requested),
                alias_of: None,
            });
        }
        entries.push(Choice {
            source: idx,
            name,
            slug: model.id.to_owned(),
            listed: false,
            levels: group.levels.clone(),
            default: Some(level),
            alias_of: Some(slug),
        });
    }
    entries.sort_by_key(|entry| (!entry.listed, !entry.slug.eq_ignore_ascii_case(default)));
    entries
}

/// Remove a level badge before an optional graph provider label. Keep model
/// versions, user labels and instance qualifiers intact.
#[must_use]
pub fn display_name(name: &str) -> String {
    let (title, rest) = name
        .split_once(" · ")
        .map_or((name, None), |(title, rest)| (title, Some(rest)));
    let title = title.trim();
    let clean = if let Some((base, badge)) = title.rsplit_once(" (")
        && badge.strip_suffix(')').is_some_and(|s| {
            LEVELS
                .into_iter()
                .chain(["extra high", "extra", "minimal"])
                .any(|level| level.eq_ignore_ascii_case(s))
        }) {
        base
    } else {
        variant(title).map_or(title, |(base, _)| base)
    };
    rest.map_or_else(|| clean.to_owned(), |rest| format!("{clean} · {rest}"))
}

/// The router sees concrete catalog IDs. Preserve the instance qualifier
/// until normal graph routing has selected it. Never synthesize a variant
/// the provider doesn't list.
#[must_use]
pub fn resolve<'a>(model: &str, effort: Option<&str>, available: &'a [String]) -> Option<&'a str> {
    let (base, suffix) = variant(model).map_or((model, None), |(base, level)| (base, Some(level)));
    let wanted = effort.or(suffix);
    let mut candidates = [None; 4];
    for id in available {
        if let Some((name, level)) = variant(id)
            && name.eq_ignore_ascii_case(base)
        {
            if wanted == Some(level) {
                return Some(id);
            }
            if let Some(slot) = LEVELS
                .iter()
                .position(|&s| s == level)
                .and_then(|i| candidates.get_mut(i))
            {
                *slot = Some(id.as_str());
            }
        }
    }
    let [low, medium, high, xhigh] = candidates;
    match wanted {
        Some("low") => low.or(medium).or(high).or(xhigh),
        Some("medium") => medium.or(high).or(low).or(xhigh),
        Some("xhigh") => xhigh.or(high).or(medium).or(low),
        _ => high.or(medium).or(low).or(xhigh),
    }
}

#[derive(Deserialize)]
struct Catalog {
    models: Vec<Entry>,
}
#[derive(Deserialize)]
struct Entry {
    slug: String,
    liftgate_family: Option<String>,
}

/// Check the model list before replacing a running app's catalog and route.
/// Extra fields from older and newer versions remain opaque to the launcher.
pub fn validate_catalog(catalog: &[u8]) -> Result<(), serde_json::Error> {
    let catalog = serde_json::from_slice::<Catalog>(catalog)?;
    if catalog.models.is_empty()
        || catalog
            .models
            .iter()
            .any(|entry| entry.slug.trim().is_empty())
    {
        return Err(serde::de::Error::custom(
            "expected a nonempty Codex model list with model IDs",
        ));
    }
    Ok(())
}

/// New launchers accept legacy -m IDs and legacy servers. The alias also
/// carries the requested default effort through the family's catalog entry.
#[must_use]
pub fn primary(catalog: &[u8], requested: &str) -> Option<String> {
    let catalog = serde_json::from_slice::<Catalog>(catalog).ok()?;
    let entry = catalog
        .models
        .iter()
        .find(|m| m.slug.eq_ignore_ascii_case(requested))?;
    let family = entry.liftgate_family.as_ref()?;
    catalog
        .models
        .iter()
        .any(|m| m.slug == *family)
        .then(|| family.clone())
}
