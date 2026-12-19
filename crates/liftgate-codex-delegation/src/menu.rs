//! Selection for a specific managed desktop. Resolve only unambiguous, listed
//! routes using the same IDs and effort values that Codex receives.

use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub struct Menu {
    #[serde(default)]
    liftgate_delegation: bool,
    models: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    slug: String,
    visibility: String,
    liftgate_provider: Option<String>,
    default_reasoning_level: Option<String>,
    supported_reasoning_levels: Vec<Preset>,
}

#[derive(Deserialize)]
struct Preset {
    effort: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuItem<'a> {
    pub model: &'a str,
    pub provider: &'a str,
    pub efforts: Vec<&'a str>,
    pub default_effort: Option<&'a str>,
}

/// A validated wire selection. Never construct a new provider route by
/// appending untrusted text to a model.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub model: String,
    pub provider: String,
    pub effort: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, thiserror::Error)]
pub enum SelectionError {
    #[error(
        "this gateway cannot pin a delegated task to its provider. Upgrade the gateway to v0.3.47 or later"
    )]
    Upgrade,
    #[error("no listed model with this provider. Refresh lg cxs models and use a listed ID")]
    Missing,
    #[error("this model has multiple routes. Specify its provider or use the qualified ID")]
    Ambiguous,
    #[error("unsupported effort for this model. Choose one of its listed levels or omit effort")]
    Effort,
}

impl Row {
    fn owner(&self) -> Option<&str> {
        let provider = self.liftgate_provider.as_deref()?;
        (self.visibility == "list" && !provider.trim().is_empty()).then_some(provider)
    }

    fn matches(&self, requested: &str, owner: &str) -> bool {
        let qualified = |slug: &str, name: &str| {
            slug.rsplit_once('@').is_some_and(|(id, suffix)| {
                suffix.eq_ignore_ascii_case(owner) && name.eq_ignore_ascii_case(id)
            })
        };
        self.slug.eq_ignore_ascii_case(requested)
            || qualified(&self.slug, requested)
            || qualified(requested, &self.slug)
    }
}

impl Menu {
    fn listed(&self, provider: Option<&str>) -> impl Iterator<Item = (&Row, &str)> {
        self.models.iter().filter_map(move |row| {
            let owner = row.owner()?;
            provider
                .is_none_or(|p| p.eq_ignore_ascii_case(owner))
                .then_some((row, owner))
        })
    }

    /// A picker projection drops instructions, hidden historical aliases and
    /// route groups that do not identify a unique destination.
    pub fn items(
        &self,
        provider: Option<&str>,
        search: Option<&str>,
    ) -> impl Iterator<Item = MenuItem<'_>> {
        let query = search.map(str::to_ascii_lowercase);
        self.listed(provider)
            .filter(move |(row, owner)| {
                query.as_ref().is_none_or(|q| {
                    row.slug.to_ascii_lowercase().contains(q)
                        || owner.to_ascii_lowercase().contains(q)
                })
            })
            .map(|(row, owner)| MenuItem {
                model: &row.slug,
                provider: owner,
                efforts: row
                    .supported_reasoning_levels
                    .iter()
                    .map(|p| p.effort.as_str())
                    .collect(),
                default_effort: row.default_reasoning_level.as_deref(),
            })
    }

    pub fn select(
        &self,
        model: &str,
        provider: Option<&str>,
        effort: Option<&str>,
    ) -> Result<Selection, SelectionError> {
        if !self.liftgate_delegation {
            return Err(SelectionError::Upgrade);
        }
        let mut matches = self
            .listed(provider)
            .filter(|(row, owner)| row.matches(model, owner));
        let (row, owner) = matches.next().ok_or(SelectionError::Missing)?;
        if matches.next().is_some() {
            return Err(SelectionError::Ambiguous);
        }
        let effort = effort
            .or(row.default_reasoning_level.as_deref())
            .map(|v| {
                row.supported_reasoning_levels
                    .iter()
                    .find(|p| p.effort.eq_ignore_ascii_case(v))
                    .map(|p| p.effort.clone())
                    .ok_or(SelectionError::Effort)
            })
            .transpose()?;
        Ok(Selection {
            model: row.slug.clone(),
            provider: owner.to_owned(),
            effort,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_delegated_task_has_exactly_one_visible_destination_and_a_native_effort() {
        let row = |slug: &str, provider: Option<&str>, visibility: &str| {
            json!({
                "slug":slug, "visibility":visibility, "liftgate_provider":provider,
                "default_reasoning_level":"high", "supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]
            })
        };
        let legacy: Menu =
            serde_json::from_value(json!({"models":[row("shared", Some("agy"), "list")]})).unwrap();
        assert!(matches!(
            legacy.select("shared", None, None),
            Err(SelectionError::Upgrade)
        ));
        let menu: Menu = serde_json::from_value(json!({"liftgate_delegation":true,"models":[
            row("shared@agy", Some("agy"), "list"),
            row("shared@grok-acp", Some("grok-acp"), "list"),
            row("grok-4.7", Some("grok-acp"), "list"),
            row("shared-high@agy", Some("agy"), "hide"),
            row("group",None,"list")
        ]}))
        .unwrap();
        assert!(matches!(
            menu.select("shared", None, None),
            Err(SelectionError::Ambiguous)
        ));
        for blocked in ["group", "shared-high@agy", "shared@grok-acp", "grok-4.7"] {
            assert!(matches!(
                menu.select(blocked, Some("agy"), None),
                Err(SelectionError::Missing)
            ));
        }
        assert_eq!(
            menu.select("shared", Some("agy"), None).unwrap().model,
            "shared@agy"
        );
        let qualified = menu.select("grok-4.7@grok-acp", None, None).unwrap();
        assert_eq!(qualified.model, "grok-4.7");
        assert_eq!(qualified.effort.as_deref(), Some("high"));
        assert!(matches!(
            menu.select("shared@grok-acp", None, Some("medium")),
            Err(SelectionError::Effort)
        ));
    }
}
