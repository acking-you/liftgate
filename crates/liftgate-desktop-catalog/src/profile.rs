use super::*;
use liftgate_types::model::{CLAUDE_DEFAULT_WINDOW, context_limits};
use serde_json::{Value, json};

pub fn gateway_profile(
    gateway_3p_url: &str,
    api_key: &str,
    primary_model: &str,
    mut inputs: Vec<ClaudeDesktopModelInput>,
) -> Value {
    let (primary_base, primary_effort) = split_known_effort_suffix(primary_model.trim());
    if !primary_base.is_empty()
        && !inputs.iter().any(|m| {
            split_known_effort_suffix(&m.id)
                .0
                .eq_ignore_ascii_case(primary_base)
        })
    {
        inputs.push(ClaudeDesktopModelInput {
            id: primary_model.to_owned(),
            display_name: String::new(),
            context_window: context_limits(primary_model).0,
        });
    }
    let mut families =
        plan_claude_desktop_models_with_pinned(&inputs, &ClaudeDesktopSlotPlan::default());
    prepare_picker(&mut families, primary_base);
    let default_effort = primary_effort.unwrap_or(ReasoningEffort::High);
    let default_effort = families
        .first()
        .and_then(|family| family.max_effort)
        .map_or(default_effort, |max| max.min(default_effort))
        .as_suffix();
    let base = gateway_3p_url.trim_end_matches('/');
    let effective_gateway_url = ClaudeDesktopSlotPlan::from_families(&families)
        .encode()
        .map_or_else(|| base.to_owned(), |token| format!("{base}/s/{token}"));
    let mut defaults = std::collections::HashSet::new();
    let inference_models: Vec<Value> = families
        .into_iter()
        .map(|family| {
            let supports_extended = family.context_window > CLAUDE_DEFAULT_WINDOW;
            let mut item = json!({
                "name": family.slot_id,
                "labelOverride": family.display_name,
            });
            if let Some(obj) = item.as_object_mut() {
                if let Some(max_effort) = family.max_effort {
                    obj.insert("maxEffort".to_owned(), json!(max_effort.as_suffix()));
                }
                if let Some(tier) = family.anthropic_family_tier {
                    obj.insert("anthropicFamilyTier".to_owned(), json!(tier));
                    if defaults.insert(tier) {
                        obj.insert("isFamilyDefault".to_owned(), json!(true));
                    }
                }
                if supports_extended {
                    obj.insert("supports1m".to_owned(), json!(true));
                    obj.insert("prefer1m".to_owned(), json!(true));
                }
            }
            item
        })
        .collect();

    json!({
        "bootstrapEnabled": false,
        "defaultModelEffort": default_effort,
        "desktopHome": "standard",
        "disableDeploymentModeChooser": false,
        "inferenceCredentialKind": "static",
        "inferenceGatewayApiKey": api_key,
        "inferenceGatewayAuthScheme": "bearer",
        "inferenceGatewayBaseUrl": effective_gateway_url,
        "inferenceModels": inference_models,
        "inferenceProvider": "gateway",
        "modelDiscoveryEnabled": false,
        "modelPrefer1mContext": true,
    })
}
