//! Model-scoped metadata shared by the Grok Build and CodeBuddy ACP adapters.
//! No CLI, account or process state is needed to interpret a catalog.
#![forbid(unsafe_code)]

use liftgate_types::canonical::ReasoningEffort;
use serde_json::Value;

/// Keep ACP setting IDs distinct from their display names and categories.
#[must_use]
pub fn effort_id(option: &Value) -> Option<&'static str> {
    match option
        .get("id")
        .or_else(|| option.get("configId"))?
        .as_str()?
    {
        "reasoning_effort" => Some("reasoning_effort"),
        "thought_level" => Some("thought_level"),
        _ => None,
    }
}

fn levels(choices: &Value, current: Option<&str>) -> Option<Vec<ReasoningEffort>> {
    let mut levels = Vec::new();
    let mut default = None;
    for choice in choices.as_array()? {
        let Some(level) = choice
            .get("value")
            .or_else(|| choice.get("id"))
            .unwrap_or(choice)
            .as_str()
            .and_then(ReasoningEffort::from_effort_str)
        else {
            continue;
        };
        if !levels.contains(&level) {
            levels.push(level);
        }
        if choice.get("default").and_then(Value::as_bool) == Some(true) {
            default = Some(level);
        }
    }
    let preferred = default.or_else(|| current.and_then(ReasoningEffort::from_effort_str));
    if let Some(pos) = levels.iter().position(|&v| Some(v) == preferred) {
        levels.swap(0, pos);
    }
    Some(levels)
}

/// One model a CLI lists, with the limits and capabilities its `_meta` carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub display_name: Option<String>,
    pub max_input_tokens: Option<u64>,
    pub default_context_window: Option<u64>,
    pub supports_images: Option<bool>,
    pub supports_reasoning: Option<bool>,
    /// The preferred level first. None means unknown, an empty list means fixed.
    pub efforts: Option<Vec<ReasoningEffort>>,
}

impl Model {
    fn parse(item: &Value) -> Option<Self> {
        let text = |keys: &[&str]| {
            let found = keys.iter().find_map(|key| item.get(key)?.as_str())?.trim();
            (!found.is_empty()).then(|| found.to_owned())
        };
        let meta = |key| item.get("_meta")?.get(key);
        let limit = |key| meta(key)?.as_u64().filter(|&tokens| tokens > 0);
        Some(Self {
            id: text(&["modelId", "value", "id"])
                .filter(|id| id.len() <= 512 && !id.contains(char::is_control))?,
            display_name: text(&["name", "displayName"]),
            max_input_tokens: limit("maxInputTokens").or_else(|| limit("totalContextTokens")),
            default_context_window: limit("defaultContextWindow"),
            supports_images: meta("supportsImages").and_then(Value::as_bool),
            supports_reasoning: meta("supportsReasoning").and_then(Value::as_bool),
            efforts: item.get("_meta").and_then(|meta| {
                if meta.get("supportsReasoningEffort").and_then(Value::as_bool) == Some(false) {
                    return Some(Vec::new());
                }
                if let Some(options) = meta.get("reasoningEfforts") {
                    return levels(options, meta.get("reasoningEffort").and_then(Value::as_str));
                }
                // CodeBuddy exposes a separate native list per model.
                // Its session-wide "enabled" means CLI default and isn't
                // a Codex level. Preserve the usual high preset if available.
                let preferred = meta
                    .get("thoughtLevel")
                    .and_then(Value::as_str)
                    .filter(|v| ReasoningEffort::from_effort_str(v).is_some())
                    .unwrap_or("high");
                levels(meta.get("effortOptions")?, Some(preferred))
            }),
        })
    }
}

/// The models the CLI lists and the one it has selected, gathered from the frames
/// that say so: the `session/new` result, and the `config_option_update` sent before it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Models {
    pub models: Vec<Model>,
    pub current: Option<String>,
    pub effort_option: Option<&'static str>,
}

impl Models {
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Model> {
        self.models
            .iter()
            .find(|m| m.id.eq_ignore_ascii_case(id.trim()))
    }

    /// Takes what `frame` (a result, or a `session/update` notification's params) says of the
    /// models: its `models` state and its `model` config option. A later frame fills in what an
    /// earlier one left out, and names the selected model anew.
    pub fn absorb(&mut self, frame: &Value) {
        if let Some(state) = frame
            .get("models")
            .or_else(|| frame.get("_meta")?.get("modelState"))
        {
            self.add(state.get("availableModels"), state.get("currentModelId"));
        }
        let options = frame
            .get("configOptions")
            .or_else(|| frame.get("update")?.get("configOptions"));
        let options = options
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        self.effort_option = options.iter().find_map(effort_id).or(self.effort_option);
        for option in options {
            let text = |key| option.get(key).and_then(Value::as_str);
            if text("id").or_else(|| text("configId")) == Some("model")
                || text("category") == Some("model")
            {
                self.add(option.get("options"), option.get("currentValue"));
            }
        }
        // A session setting describes the selected model only. A later model
        // switch cannot inherit its predecessor's options or default.
        if let Some(id) = self.current.as_deref()
            && let Some(model) = self
                .models
                .iter_mut()
                .find(|m| m.id.eq_ignore_ascii_case(id))
            && model.efforts.is_none()
            && let Some(option) = options.iter().find(|o| effort_id(o).is_some())
            && let Some(choices) = option.get("options")
        {
            model.efforts = levels(choices, option.get("currentValue").and_then(Value::as_str));
        }
    }

    /// Refresh model-specific settings without moving the original CLI default.
    /// Ignore delayed notifications for the preceding model.
    pub fn absorb_selected(&mut self, id: &str, frame: &Value) -> bool {
        let options = frame
            .get("configOptions")
            .or_else(|| frame.get("update")?.get("configOptions"))
            .and_then(Value::as_array);
        let selected = options
            .and_then(|list| {
                list.iter().find(|o| {
                    o.get("id")
                        .or_else(|| o.get("configId"))
                        .and_then(Value::as_str)
                        == Some("model")
                        || o.get("category").and_then(Value::as_str) == Some("model")
                })
            })
            .and_then(|o| o.get("currentValue"))
            .or_else(|| frame.pointer("/models/currentModelId"))
            .or_else(|| frame.pointer("/_meta/modelState/currentModelId"))
            .and_then(Value::as_str);
        if selected.is_some_and(|active| !active.eq_ignore_ascii_case(id)) {
            return false;
        }
        if let Some(options) = options {
            let setting = options.iter().find(|o| effort_id(o).is_some());
            // ACP config_option_update contains the full set of options.
            self.effort_option = setting.and_then(effort_id);
            if let Some(model) = self
                .models
                .iter_mut()
                .find(|m| m.id.eq_ignore_ascii_case(id))
                && let Some(option) = setting
                && let Some(choices) = option.get("options")
                && let Some(allowed) = levels(choices, option.get("currentValue").and_then(Value::as_str))
                // A model can reason with a fixed budget. A session-wide
                // selector must never override that model's explicit opt-out.
                && model.efforts.as_ref().is_none_or(|known| {
                    !known.is_empty() && (known.len() != allowed.len()
                        || !known.iter().all(|v| allowed.contains(v)))
                })
            {
                model.efforts = Some(allowed);
            }
        }
        true
    }

    fn add(&mut self, listed: Option<&Value>, current: Option<&Value>) {
        if let Some(current) = current.and_then(Value::as_str).map(str::trim)
            && !current.is_empty()
        {
            self.current = Some(current.to_owned());
        }
        let listed = listed.and_then(Value::as_array).into_iter().flatten();
        for model in listed.take(1600).filter_map(Model::parse) {
            let known = self
                .models
                .iter_mut()
                .find(|known| known.id.eq_ignore_ascii_case(&model.id));
            let Some(known) = known else {
                self.models.push(model);
                continue;
            };
            known.display_name = known.display_name.take().or(model.display_name);
            known.max_input_tokens = known.max_input_tokens.or(model.max_input_tokens);
            known.default_context_window = known
                .default_context_window
                .or(model.default_context_window);
            known.supports_images = known.supports_images.or(model.supports_images);
            known.supports_reasoning = known.supports_reasoning.or(model.supports_reasoning);
            if known.efforts.is_none() {
                known.efforts = model.efforts;
            }
        }
    }
}
