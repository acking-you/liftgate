use std::num::NonZeroU8;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Png,
    #[serde(alias = "jpg")]
    Jpeg,
    Webp,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Background {
    #[default]
    Auto,
    Opaque,
    Transparent,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    #[default]
    Auto,
    Low,
    #[serde(alias = "standard")]
    Medium,
    #[serde(alias = "hd")]
    High,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    #[default]
    Cover,
    Contain,
    Stretch,
}

/// Long-edge presets. Actual provider resolution may differ.
#[derive(Clone, Copy, Default, Deserialize)]
pub enum Resolution {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "512px", alias = "512")]
    Small,
    #[serde(rename = "1K", alias = "1k")]
    OneK,
    #[serde(rename = "2K", alias = "2k")]
    TwoK,
    #[serde(rename = "4K", alias = "4k")]
    FourK,
}

impl Resolution {
    #[must_use]
    pub fn pixels(self) -> Option<u32> {
        match self {
            Self::Auto => None,
            Self::Small => Some(512),
            Self::OneK => Some(1024),
            Self::TwoK => Some(2048),
            Self::FourK => Some(4096),
        }
    }
}

pub(super) const MAX_PIXELS: u32 = 4096 * 4096;

fn pair(text: &str, separator: char, min: u32) -> Option<(u32, u32)> {
    let (w, h) = text.split_once(separator)?;
    let w = w.parse::<u32>().ok()?;
    let h = h.parse::<u32>().ok()?;
    ((min..=4096).contains(&w) && (min..=4096).contains(&h) && w.max(h) <= 8 * w.min(h))
        .then_some((w, h))
}

fn reduce((w, h): (u32, u32)) -> (u32, u32) {
    let (mut a, mut b) = (w, h);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    (w / a, h / a)
}

/// Deserialize once and reject invalid combinations before routing or spending quota.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerationParams {
    prompt: Option<String>,
    model: Option<String>,
    n: Option<u8>,
    size: Option<String>,
    #[serde(alias = "aspectRatio")]
    aspect_ratio: Option<String>,
    #[serde(alias = "imageSize", alias = "resolution")]
    image_size: Option<Resolution>,
    fit: Option<Fit>,
    style: Option<String>,
    negative_prompt: Option<String>,
    reference_images: Option<Vec<String>>,
    response_format: Option<String>,
    background: Option<Background>,
    output_format: Option<Format>,
    output_compression: Option<u8>,
    quality: Option<Quality>,
    moderation: Option<String>,
    stream: Option<bool>,
    partial_images: Option<u8>,
    #[serde(rename = "user")]
    _user: Option<String>,
}

pub struct ImageRequest {
    prompt: String,
    pub options: ImageOptions,
}

pub(super) enum References {
    Inline(Vec<String>),
    Sanitized(Vec<Vec<u8>>),
}

/// Validated settings shared by a direct request and a hosted tool that is
/// still waiting for its planner to supply a prompt.
pub struct ImageOptions {
    pub model: Option<String>,
    pub(super) count: NonZeroU8,
    pub(super) size: Option<(u32, u32)>,
    pub(super) aspect_ratio: Option<(u32, u32)>,
    pub image_size: Resolution,
    pub fit: Fit,
    pub style: Option<String>,
    pub negative_prompt: Option<String>,
    pub(super) references: References,
    pub background: Background,
    pub format: Format,
    pub compression: Option<u8>,
    pub quality: Quality,
    pub stream: bool,
}

impl ImageRequest {
    #[must_use]
    pub fn prompt(&self) -> &str {
        &self.prompt
    }
}

impl ImageOptions {
    #[must_use]
    pub fn count(&self) -> NonZeroU8 {
        self.count
    }

    #[must_use]
    pub fn size(&self) -> Option<(u32, u32)> {
        self.size
    }

    #[must_use]
    pub fn aspect_ratio(&self) -> Option<(u32, u32)> {
        self.aspect_ratio
    }

    pub fn with_prompt(self, prompt: String) -> Result<ImageRequest, InvalidRequest> {
        if prompt.trim().is_empty() || prompt.len() > self.prompt_budget() {
            return Err(InvalidRequest::Prompt);
        }
        Ok(ImageRequest {
            prompt,
            options: self,
        })
    }

    fn prompt_budget(&self) -> usize {
        32_000usize.saturating_sub(
            self.style.as_ref().map_or(0, String::len)
                + self.negative_prompt.as_ref().map_or(0, String::len),
        )
    }
}

#[derive(Debug, Error)]
pub enum InvalidRequest {
    #[error(
        "Provide a nonempty prompt. Prompt, style and negative_prompt together allow 32,000 UTF-8 bytes."
    )]
    Prompt,
    #[error("Use size auto or WIDTHxHEIGHT, 64–4096 pixels per side and a maximum ratio of 8:1.")]
    Size,
    #[error(
        "Use aspect_ratio auto or W:H (up to 8:1). Explicit size, ratio and image_size must agree."
    )]
    Ratio,
    #[error("Use 1–10 images with at most 16,777,216 output pixels in total.")]
    Count,
    #[error(
        "Supply up to 14 inline PNG, JPEG or WebP references, at most 4096 pixels per side, 16 MiB of base64 and 16,777,216 pixels in total."
    )]
    Reference,
    #[error("Use response_format=b64_json. Hosted image URLs are unavailable.")]
    ResponseFormat,
    #[error("Use PNG or WebP for transparent images.")]
    TransparentJpeg,
    #[error("Use output_compression 0–100 with JPEG or WebP.")]
    Compression,
    #[error("This provider supports only automatic moderation.")]
    Moderation,
    #[error("Only final images are available. Set partial_images to 0.")]
    Partial,
}

impl TryFrom<GenerationParams> for ImageRequest {
    type Error = InvalidRequest;

    fn try_from(params: GenerationParams) -> Result<Self, Self::Error> {
        let (prompt, options) = params.into_parts()?;
        options.with_prompt(prompt.ok_or(InvalidRequest::Prompt)?)
    }
}

impl GenerationParams {
    pub fn into_parts(self) -> Result<(Option<String>, ImageOptions), InvalidRequest> {
        let count = NonZeroU8::new(self.n.unwrap_or(1))
            .filter(|n| n.get() <= 10)
            .ok_or(InvalidRequest::Count)?;
        if self
            .response_format
            .as_deref()
            .is_some_and(|f| f != "b64_json")
        {
            return Err(InvalidRequest::ResponseFormat);
        }
        if self.moderation.as_deref().is_some_and(|m| m != "auto") {
            return Err(InvalidRequest::Moderation);
        }
        if self.partial_images.unwrap_or_default() != 0 {
            return Err(InvalidRequest::Partial);
        }
        let format = self.output_format.unwrap_or_default();
        let background = self.background.unwrap_or_default();
        if background == Background::Transparent && format == Format::Jpeg {
            return Err(InvalidRequest::TransparentJpeg);
        }
        if self
            .output_compression
            .is_some_and(|q| q > 100 || format == Format::Png)
        {
            return Err(InvalidRequest::Compression);
        }
        let size = match self.size.as_deref() {
            None | Some("auto") => None,
            Some(s) => Some(pair(s, 'x', 64).ok_or(InvalidRequest::Size)?),
        };
        let aspect_ratio = match self.aspect_ratio.as_deref() {
            None | Some("auto") => size.map(reduce),
            Some(s) => Some(reduce(pair(s, ':', 1).ok_or(InvalidRequest::Ratio)?)),
        };
        let image_size = self.image_size.unwrap_or_default();
        let edge = image_size.pixels();
        if let Some((w, h)) = size
            && (edge.is_some_and(|e| e != w.max(h)) || aspect_ratio != Some(reduce((w, h))))
        {
            return Err(InvalidRequest::Ratio);
        }
        let max_area = size.or_else(|| edge.map(|e| scaled(aspect_ratio.unwrap_or((1, 1)), e)));
        if max_area.is_some_and(|(w, h)| w * h * u32::from(count.get()) > MAX_PIXELS) {
            return Err(InvalidRequest::Count);
        }
        let references = self.reference_images.unwrap_or_default();
        if references.len() > 14
            || references.iter().map(String::len).sum::<usize>() > 16 * 1024 * 1024
        {
            return Err(InvalidRequest::Reference);
        }
        let options = ImageOptions {
            model: self.model,
            count,
            size,
            aspect_ratio,
            image_size,
            fit: self.fit.unwrap_or_default(),
            style: self.style,
            negative_prompt: self.negative_prompt,
            references: References::Inline(references),
            background,
            format,
            compression: self.output_compression,
            quality: self.quality.unwrap_or_default(),
            stream: self.stream.unwrap_or_default(),
        };
        if options.prompt_budget() == 0 {
            return Err(InvalidRequest::Prompt);
        }
        Ok((self.prompt, options))
    }
}

pub(super) fn scaled((w, h): (u32, u32), edge: u32) -> (u32, u32) {
    let longest = w.max(h);
    let scale = |v: u32| ((v * edge + longest / 2) / longest).max(1);
    (scale(w), scale(h))
}
