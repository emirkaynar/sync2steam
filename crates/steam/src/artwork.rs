use std::{
    io::{self, Cursor},
    path::Path,
    sync::Arc,
};

use image::{ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};

use crate::{files, invalid};

pub(crate) const MAX_ART: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum ArtworkSlot {
    Portrait,
    Landscape,
    Hero,
    Logo,
    Icon,
}

impl ArtworkSlot {
    pub(crate) const ALL: [Self; 5] = [
        Self::Portrait,
        Self::Landscape,
        Self::Hero,
        Self::Logo,
        Self::Icon,
    ];

    pub(crate) fn stem(self, app_id: u32) -> String {
        match self {
            Self::Portrait => format!("{app_id}p"),
            Self::Landscape => app_id.to_string(),
            Self::Hero => format!("{app_id}_hero"),
            Self::Logo => format!("{app_id}_logo"),
            Self::Icon => format!("{app_id}_icon"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Artwork {
    pub(crate) slot: ArtworkSlot,
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) portrait_grayscale: Option<bool>,
}

impl Artwork {
    pub fn size(&self) -> usize {
        self.bytes.len()
    }

    /// Set the portrait rendering independently of the shortcut's installation tag.
    pub fn with_portrait_grayscale(mut self, grayscale: Option<bool>) -> Self {
        if self.slot == ArtworkSlot::Portrait {
            self.portrait_grayscale = grayscale;
        }
        self
    }

    pub fn load(slot: ArtworkSlot, path: &Path) -> io::Result<Self> {
        let data = files::read(&files::absolute(path)?, MAX_ART)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "artwork file is missing"))?;
        Self::from_bytes(slot, data.bytes.to_vec())
    }

    pub fn from_bytes(slot: ArtworkSlot, bytes: Vec<u8>) -> io::Result<Self> {
        if bytes.len() > MAX_ART {
            return Err(invalid("artwork exceeds the compressed size limit"));
        }
        let format =
            image::guess_format(&bytes).map_err(|_| invalid("unrecognized artwork format"))?;
        match (format, slot) {
            (ImageFormat::Png, _)
            | (
                ImageFormat::Jpeg,
                ArtworkSlot::Portrait | ArtworkSlot::Landscape | ArtworkSlot::Hero,
            ) => {}
            _ => {
                return Err(invalid(
                    "choose static PNG or JPEG artwork; icons and logos require PNG",
                ));
            }
        };
        if format == ImageFormat::Png && !static_png(&bytes) {
            return Err(invalid("animated or malformed PNG artwork is unsupported"));
        }
        let image = decode(&bytes, format)?;
        let bytes = if format == ImageFormat::Png {
            bytes
        } else {
            let mut normalized = Cursor::new(Vec::new());
            image
                .write_to(&mut normalized, ImageFormat::Png)
                .map_err(|_| invalid("failed to normalize JPEG artwork to PNG"))?;
            normalized.into_inner()
        };
        if bytes.len() > MAX_ART {
            return Err(invalid("normalized artwork exceeds the size limit"));
        }
        Ok(Self {
            slot,
            bytes: bytes.into(),
            portrait_grayscale: None,
        })
    }
}

pub(crate) fn grayscale_portrait(color: &[u8]) -> io::Result<Arc<[u8]>> {
    let image = decode(color, ImageFormat::Png)?.grayscale();
    let mut bytes = Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, ImageFormat::Png)
        .map_err(|_| invalid("failed to encode grayscale portrait"))?;
    let bytes = bytes.into_inner();
    if bytes.len() > MAX_ART {
        return Err(invalid("grayscale portrait exceeds the size limit"));
    }
    Ok(bytes.into())
}

fn decode(bytes: &[u8], format: ImageFormat) -> io::Result<image::DynamicImage> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|_| invalid("artwork failed bounded decoding"))
}

fn static_png(bytes: &[u8]) -> bool {
    let Some(mut chunks) = bytes.get(8..) else {
        return false;
    };
    while let Some((length, head)) = chunks.split_first_chunk::<4>() {
        let len = u32::from_be_bytes(*length) as usize;
        let Some(kind) = head.first_chunk::<4>() else {
            return false;
        };
        let Some(rest) = head.get(8usize.saturating_add(len)..) else {
            return false;
        };
        match kind {
            b"acTL" | b"fcTL" | b"fdAT" => return false,
            b"IEND" => return len == 0 && rest.is_empty(),
            _ => chunks = rest,
        }
    }
    false
}
