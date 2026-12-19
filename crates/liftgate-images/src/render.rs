use std::io::Cursor;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, GenericImageView, ImageFormat, ImageReader, Limits, Rgba, RgbaImage,
    imageops::{FilterType, overlay},
};
use thiserror::Error;

use crate::{
    Background, Fit, Format, GeneratedImage, ImageData, ImageOptions, ImageResponse,
    InvalidRequest,
    options::{MAX_PIXELS, References, scaled},
};

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("Unsupported or oversized image")]
    Invalid,
    #[error("Could not process generated pixels")]
    Codec(#[from] image::ImageError),
    #[error("Could not encode WebP")]
    Webp(#[from] webp_rust::EncoderError),
    #[error("The provider did not return a transparent image")]
    Opaque,
}

fn decode(bytes: &[u8]) -> Result<DynamicImage, RenderError> {
    let codec = image::guess_format(bytes)?;
    if !matches!(
        codec,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return Err(RenderError::Invalid);
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), codec);
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?;
    if image.width() == 0 || image.height() == 0 {
        return Err(RenderError::Invalid);
    }
    Ok(if image.color().has_alpha() {
        DynamicImage::ImageRgba8(image.into_rgba8())
    } else {
        DynamicImage::ImageRgb8(image.into_rgb8())
    })
}

fn canvas(image: &DynamicImage, width: u32, height: u32, alpha: u8) -> DynamicImage {
    let mut canvas = DynamicImage::ImageRgba8(RgbaImage::from_pixel(
        width,
        height,
        Rgba([255, 255, 255, alpha]),
    ));
    overlay(
        &mut canvas,
        image,
        i64::from((width - image.width()) / 2),
        i64::from((height - image.height()) / 2),
    );
    canvas
}

// The resampler expects associated alpha. Widen as pixels are read so that
// partially transparent colors retain their precision without a second input
// buffer. Fully transparent pixels must contribute no color to adjacent edges.
struct Premultiplied<'a>(&'a RgbaImage);

impl GenericImageView for Premultiplied<'_> {
    type Pixel = Rgba<u16>;

    fn dimensions(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    fn get_pixel(&self, x: u32, y: u32) -> Self::Pixel {
        let [r, g, b, a] = self.0.get_pixel(x, y).0.map(u16::from);
        Rgba([r * a, g * a, b * a, 255 * a])
    }
}

fn resize(image: DynamicImage, width: u32, height: u32) -> DynamicImage {
    if image.dimensions() == (width, height) {
        return image;
    }
    let Some(rgba) = image
        .as_rgba8()
        .filter(|i| i.pixels().any(|p| p.0[3] != 255))
    else {
        return image.resize_exact(width, height, FilterType::Triangle);
    };
    let pixels = image::imageops::resize(&Premultiplied(rgba), width, height, FilterType::Triangle);
    drop(image);
    DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
        let [r, g, b, a] = pixels.get_pixel(x, y).0.map(u32::from);
        if a == 0 {
            return Rgba([0; 4]);
        }
        let straight = |c: u32| ((255 * c + a / 2) / a).min(255) as u8;
        Rgba([
            straight(r),
            straight(g),
            straight(b),
            ((a + 127) / 255) as u8,
        ])
    }))
}

impl ImageOptions {
    #[must_use]
    pub fn needs_reference_check(&self) -> bool {
        matches!(&self.references, References::Inline(data) if !data.is_empty())
    }

    /// Hosted tools check references before the chat turn. Keep the sanitized
    /// result for inference and release the encoded input.
    pub fn prepare_references(&mut self) -> Result<(), InvalidRequest> {
        self.references = References::Sanitized(self.take_reference_pngs()?);
        Ok(())
    }

    /// Only inline raster data is accepted. Re-encode references before the
    /// provider sees them, stripping metadata, trailing bytes and filenames.
    pub fn take_reference_pngs(&mut self) -> Result<Vec<Vec<u8>>, InvalidRequest> {
        let inputs = match std::mem::replace(&mut self.references, References::Inline(Vec::new())) {
            References::Sanitized(pngs) => return Ok(pngs),
            References::Inline(data) => data,
        };
        let mut budget = MAX_PIXELS;
        inputs
            .into_iter()
            .map(|data| {
                let encoded = match data.split_once(',') {
                    Some((
                        "data:image/png;base64"
                        | "data:image/jpeg;base64"
                        | "data:image/webp;base64",
                        data,
                    )) => data,
                    Some(_) => return Err(InvalidRequest::Reference),
                    None => data.as_str(),
                };
                let bytes = STANDARD
                    .decode(encoded)
                    .map_err(|_| InvalidRequest::Reference)?;
                let image = decode(&bytes).map_err(|_| InvalidRequest::Reference)?;
                budget = budget
                    .checked_sub(image.width() * image.height())
                    .ok_or(InvalidRequest::Reference)?;
                let mut png = Cursor::new(Vec::new());
                image
                    .write_to(&mut png, ImageFormat::Png)
                    .map_err(|_| InvalidRequest::Reference)?;
                Ok(png.into_inner())
            })
            .collect()
    }

    fn dimensions(&self, w: u32, h: u32) -> (u32, u32) {
        if let Some(size) = self.size {
            return size;
        }
        let ratio = self.aspect_ratio.unwrap_or((w, h));
        if let Some(edge) = self.image_size.pixels() {
            return scaled(ratio, edge);
        }
        let budget = MAX_PIXELS / u32::from(self.count.get());
        let mut edge = w.max(h);
        let (width, height) = scaled(ratio, edge);
        if width * height > budget {
            let scale = (f64::from(budget) / f64::from(width * height)).sqrt();
            edge = (f64::from(edge) * scale) as u32;
            // A rounded short edge can still put the output above its share.
            while {
                let (x, y) = scaled(ratio, edge);
                x * y > budget
            } {
                edge -= 1;
            }
        }
        scaled(ratio, edge)
    }

    fn fit(&self, image: DynamicImage, alpha: bool) -> DynamicImage {
        let (w, h) = image.dimensions();
        let (width, height) = self.dimensions(w, h);
        if (w, h) == (width, height) {
            return image;
        }
        let source = match self.fit {
            Fit::Stretch => image,
            Fit::Cover => {
                // Crop before scaling. A thin input scaled to cover a large
                // canvas could otherwise allocate far more than either image.
                let cw = w.min((h * width / height).max(1));
                let ch = h.min((w * height / width).max(1));
                if (cw, ch) == (w, h) {
                    image
                } else {
                    image.crop_imm((w - cw) / 2, (h - ch) / 2, cw, ch)
                }
            }
            Fit::Contain => {
                let (rw, rh) = if w * height > h * width {
                    (width, ((h * width + w / 2) / w).max(1))
                } else {
                    (((w * height + h / 2) / h).max(1), height)
                };
                let resized = resize(image, rw, rh);
                return canvas(&resized, width, height, if alpha { 0 } else { 255 });
            }
        };
        resize(source, width, height)
    }

    /// Always decode under a pixel budget and strip metadata, even on a
    /// same-format request. A transparent canvas cannot fix an opaque subject.
    pub fn render(
        &self,
        source: GeneratedImage,
        created: u64,
    ) -> Result<ImageResponse, RenderError> {
        let image = decode(&source.bytes)?;
        let has_transparency = |image: &DynamicImage| {
            image.color().has_alpha() && image.pixels().any(|(_, _, p)| p.0[3] < 255)
        };
        let keep_alpha = self.background != Background::Opaque && self.format != Format::Jpeg;
        // Padding must never make an opaque provider image pass as transparent.
        let alpha_pad = matches!(self.fit, Fit::Contain) && keep_alpha && has_transparency(&image);
        let mut image = self.fit(image, alpha_pad);
        let transparent = has_transparency(&image);
        if !transparent && self.background == Background::Transparent {
            return Err(RenderError::Opaque);
        }
        let (width, height) = image.dimensions();
        let background = if keep_alpha && transparent {
            Background::Transparent
        } else {
            if transparent {
                image = canvas(&image, width, height, 255);
            }
            Background::Opaque
        };
        let mut bytes = Cursor::new(Vec::new());
        match self.format {
            Format::Png => image.write_to(&mut bytes, ImageFormat::Png)?,
            Format::Jpeg => image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut bytes,
                self.compression.unwrap_or(100).max(1),
            )
            .encode_image(&image.into_rgb8())?,
            Format::Webp => match self.compression {
                None | Some(100) => image.write_to(&mut bytes, ImageFormat::WebP)?,
                Some(quality) => {
                    let pixels = webp_rust::ImageBuffer {
                        width: width as usize,
                        height: height as usize,
                        rgba: image.into_rgba8().into_raw(),
                    };
                    let options = webp_rust::LossyEncodingConfig {
                        quality: f32::from(quality),
                        method: 0,
                        ..Default::default()
                    };
                    bytes = Cursor::new(webp_rust::encode_lossy_with_config(
                        &pixels, &options, None,
                    )?);
                }
            },
        }
        Ok(ImageResponse {
            created,
            data: vec![ImageData {
                b64_json: STANDARD.encode(bytes.into_inner()),
            }],
            size: format!("{width}x{height}"),
            output_format: self.format,
            background,
            usage: source.usage,
        })
    }
}
