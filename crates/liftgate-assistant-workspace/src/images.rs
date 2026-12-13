//! Only generated names under the private assistant directory reach a launcher.
//! Neither an uploaded filename nor an arbitrary client path is accepted.
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use liftgate_state_file::{create_private_dir_all, remove_if_exists, write_private};
use liftgate_types::canonical::image_signature;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::Error;

const MAX_IMAGES: usize = 8;
const MAX_BYTES: usize = 12 * 1024 * 1024;
pub(super) const MAX_STORED: u64 = 128 * 1024 * 1024;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    Png,
    Jpeg,
    Webp,
    Gif,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Image {
    pub id: Uuid,
    format: Format,
    pub bytes: u64,
}

impl Image {
    pub fn path(&self, home: &Path) -> PathBuf {
        home.join("images")
            .join(format!("{}.{}", self.id, self.format.extension()))
    }

    pub fn read(&self, home: &Path) -> Result<String, Error> {
        let mut data = Vec::new();
        File::open(self.path(home))?
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut data)?;
        if data.len() > MAX_BYTES || self.bytes != data.len() as u64 {
            return Err(Error::Image);
        }
        Ok(format!(
            "data:image/{};base64,{}",
            self.format.extension(),
            STANDARD.encode(data)
        ))
    }

    pub fn remove(&self, home: &Path) -> Result<(), Error> {
        remove_if_exists(&self.path(home))?;
        Ok(())
    }
}

/// Clean up uncommitted uploads if the next file or the topic write fails.
#[derive(Default)]
pub(super) struct Uploads {
    pub images: Vec<Image>,
    pub paths: Vec<PathBuf>,
}

impl Uploads {
    pub fn save(home: &Path, images: Vec<String>, mut used: u64) -> Result<Self, Error> {
        let mut uploads = Self::default();
        if images.is_empty() {
            return Ok(uploads);
        }
        if images.len() > MAX_IMAGES {
            return Err(Error::Image);
        }
        create_private_dir_all(&home.join("images"))?;
        let mut total = 0_usize;
        for raw in images {
            let format = match image_signature(&raw) {
                Some("image/png") => Format::Png,
                Some("image/jpeg") => Format::Jpeg,
                Some("image/gif") => Format::Gif,
                Some("image/webp") => Format::Webp,
                _ => return Err(Error::Image),
            };
            let data = STANDARD.decode(raw).map_err(|_| Error::Image)?;
            total = total.saturating_add(data.len());
            if total > MAX_BYTES {
                return Err(Error::Image);
            }
            used = used.saturating_add(data.len() as u64);
            if used > MAX_STORED {
                return Err(Error::Full);
            }
            let image = Image {
                id: Uuid::new_v4(),
                format,
                bytes: data.len() as u64,
            };
            let path = image.path(home);
            write_private(&path, &data)?;
            uploads.paths.push(path);
            uploads.images.push(image);
        }
        Ok(uploads)
    }
}

impl Drop for Uploads {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = remove_if_exists(path);
        }
    }
}
