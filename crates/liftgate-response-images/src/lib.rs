//! A Responses planner chooses whether to generate an image and composes
//! its prompt. The API caller owns all other options and input references.

use liftgate_images::{
    Background, Format, GenerationParams, ImageOptions, ImageRequest, ImageResponse, InvalidRequest,
};
use liftgate_types::{
    canonical::{CanonicalPart, CanonicalRole, NormalizedTurnRequest},
    openai::{CreateResponseRequest, ResponseOutputItem},
};
use serde::Deserialize;
use serde_json::{Map, Value, value::RawValue};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error(
        "Invalid image_generation tool. Use one declaration with Images API output settings and action auto, generate or edit."
    )]
    Options,
    #[error("Supply an inline input_image or a stored image via previous_response_id for an edit.")]
    MissingInput,
    #[error(
        "The model must request one image with a nonempty prompt, separately from any other tools."
    )]
    Call,
    #[error(transparent)]
    Invalid(#[from] InvalidRequest),
}

pub struct Plan {
    pub options: ImageOptions,
    pub forced: bool,
}

#[derive(Deserialize)]
struct Tools<'a> {
    #[serde(borrow)]
    tools: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
struct Prompt {
    prompt: String,
}

impl Plan {
    /// Only the rarely used hosted-image path pays for scanning the original
    /// declarations. Other tools and the entire input stay borrowed or skipped.
    pub fn prepare(
        raw: &[u8],
        req: &mut CreateResponseRequest,
        normalized: &NormalizedTurnRequest,
        previous: impl FnOnce(&str) -> Option<String>,
    ) -> Result<Self, Error> {
        let index = req
            .tools
            .iter()
            .position(|t| t.tool_type == "image_generation")
            .ok_or(Error::Options)?;
        let wire = serde_json::from_slice::<Tools<'_>>(raw).map_err(|_| Error::Options)?;
        let declaration = wire
            .tools
            .get(index)
            .filter(|s| s.get().len() <= 64 * 1024)
            .ok_or(Error::Options)?;
        let mut options = serde_json::from_str::<Map<String, Value>>(declaration.get())
            .map_err(|_| Error::Options)?;
        options.remove("type");
        if [
            "user",
            "prompt",
            "stream",
            "reference_images",
            "response_format",
            "n",
        ]
        .iter()
        .any(|k| options.contains_key(*k))
        {
            return Err(Error::Options);
        }
        let echo = options.clone();
        let action = options.remove("action");
        let action = match action.as_ref() {
            None | Some(Value::Null) => "auto",
            Some(Value::String(s)) if matches!(s.as_str(), "auto" | "generate" | "edit") => {
                s.as_str()
            }
            Some(_) => return Err(Error::Options),
        };
        let mut inputs = Vec::new();
        if action != "generate" {
            if let Some(user) = normalized
                .messages
                .iter()
                .rev()
                .find(|m| m.role == CanonicalRole::User)
            {
                for part in &user.parts {
                    if let CanonicalPart::ImageBase64 { data, .. } = part {
                        inputs.push(Value::String(data.clone()));
                    }
                }
            }
            if inputs.is_empty()
                && let Some(image) = req.previous_response_id.as_deref().and_then(previous)
            {
                inputs.push(Value::String(image));
            }
            if inputs.is_empty() && action == "edit" {
                return Err(Error::MissingInput);
            }
        }
        options.insert("reference_images".into(), Value::Array(inputs));
        // Validate caller-supplied options before spending either kind of quota.
        // No generation is possible until the planner supplies its own prompt.
        let params = serde_json::from_value::<GenerationParams>(Value::Object(options))
            .map_err(|_| Error::Options)?;
        let (_, options) = params.into_parts()?;
        let forced = req.tool_choice.as_ref().is_some_and(|choice| {
            choice.get("type").and_then(Value::as_str) == Some("image_generation")
                || (choice.as_str() == Some("required") && req.tools.len() == 1)
        });
        req.tools
            .get_mut(index)
            .ok_or(Error::Options)?
            .image_options = Some(Box::new(echo));
        Ok(Self { options, forced })
    }

    pub fn resolve(self, arguments: &str) -> Result<ImageRequest, Error> {
        let args = serde_json::from_str::<Prompt>(arguments).map_err(|_| Error::Call)?;
        Ok(self.options.with_prompt(args.prompt)?)
    }
}

/// Read only the last image result of an explicitly linked stored response.
pub fn previous_image(bytes: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Stored<'a> {
        #[serde(borrow)]
        output: Vec<Item<'a>>,
    }
    #[derive(Deserialize)]
    struct Item<'a> {
        r#type: &'a str,
        #[serde(borrow)]
        result: Option<&'a str>,
    }
    let stored: Stored<'_> = serde_json::from_slice(bytes).ok()?;
    stored
        .output
        .into_iter()
        .rev()
        .find(|item| item.r#type == "image_generation_call")?
        .result
        .map(str::to_owned)
}

/// A failed generation has no delivered pixels or output metadata.
#[must_use]
pub fn failed(id: String) -> ResponseOutputItem {
    ResponseOutputItem::ImageGenerationCall {
        id,
        status: "failed".into(),
        result: None,
        size: None,
        output_format: None,
        background: None,
    }
}

pub fn completed(id: String, response: ImageResponse) -> Result<ResponseOutputItem, Error> {
    let format = match response.output_format {
        Format::Png => "png",
        Format::Jpeg => "jpeg",
        Format::Webp => "webp",
    };
    let background = match response.background {
        Background::Auto => "auto",
        Background::Opaque => "opaque",
        Background::Transparent => "transparent",
    };
    Ok(ResponseOutputItem::ImageGenerationCall {
        id,
        status: "completed".into(),
        result: Some(
            response
                .data
                .into_iter()
                .next()
                .ok_or(Error::Call)?
                .b64_json,
        ),
        size: Some(response.size),
        output_format: Some(format.into()),
        background: Some(background.into()),
    })
}
