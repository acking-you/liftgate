//! Shared image-generation contract. Drivers own inference. The gateway owns
//! validation, pixel dimensions, encoding and delivery, including tool results.

use std::future::Future;

use serde::{Deserialize, Serialize};

mod options;
mod render;

pub use options::{
    Background, Fit, Format, GenerationParams, ImageOptions, ImageRequest, InvalidRequest, Quality,
    Resolution,
};
pub use render::RenderError;

/// Public identifiers participate in routing. Compatibility aliases resolve
/// to the canonical id without appearing as extra choices in model discovery.
pub struct ImageModel {
    pub id: &'static str,
    pub aliases: &'static [&'static str],
}

impl ImageModel {
    #[must_use]
    pub fn accepts(&self, name: &str) -> bool {
        self.id == name || self.aliases.contains(&name)
    }
}

/// One operation produces one image. A batch reuses the prepared provider,
/// without replaying a potentially billable call on an error.
pub trait ImageProvider {
    type Error;
    /// The first model is the default for this provider.
    const MODELS: &'static [ImageModel];

    fn generate(
        &mut self,
        request: &ImageRequest,
    ) -> impl Future<Output = Result<GeneratedImage, Self::Error>> + Send;
}

pub struct GeneratedImage {
    pub bytes: Vec<u8>,
    pub usage: Usage,
}

/// Counts reported by the provider, with no estimated pixel charges.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Serialize)]
pub struct ImageData {
    pub b64_json: String,
}

#[derive(Serialize)]
pub struct ImageResponse {
    pub created: u64,
    pub data: Vec<ImageData>,
    pub size: String,
    pub output_format: Format,
    pub background: Background,
    pub usage: Usage,
}

impl ImageResponse {
    /// The provider may choose different dimensions and backgrounds under auto.
    pub fn append(&mut self, mut next: Self) {
        if self.size != next.size {
            self.size = "auto".into();
        }
        if self.background != next.background {
            self.background = Background::Auto;
        }
        self.data.append(&mut next.data);
        let a = &mut self.usage;
        let b = next.usage;
        a.input_tokens = a.input_tokens.saturating_add(b.input_tokens);
        a.output_tokens = a.output_tokens.saturating_add(b.output_tokens);
        a.total_tokens = a.total_tokens.saturating_add(b.total_tokens);
    }
}
