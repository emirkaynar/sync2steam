use std::{
    io::{self, Cursor},
    sync::LazyLock,
};

use image::{DynamicImage, GrayImage, ImageFormat, Pixel, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

use crate::{
    ArtworkSlot,
    artwork::{MAX_ART, decode, static_png},
    invalid,
};

#[cfg(test)]
mod tests;
mod title;

pub use title::fallback;

/// Track changes separately so a portrait adjustment never invalidates heroes.
pub const fn renderer_version(slot: ArtworkSlot) -> u32 {
    match slot {
        ArtworkSlot::Portrait => 3,
        ArtworkSlot::Hero => 2,
        _ => 1,
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum Corner {
    TopLeft,
    TopRight,
    #[default]
    BottomLeft,
    BottomRight,
}

impl Corner {
    const ALL: [Self; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    fn right(self) -> bool {
        matches!(self, Self::TopRight | Self::BottomRight)
    }

    fn top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct RenderSpec {
    pub grayscale: bool,
    pub status: Option<Corner>,
    pub stores: Vec<(String, u32)>,
    pub store_corner: Corner,
}

pub fn render(slot: ArtworkSlot, original: &[u8], spec: &RenderSpec) -> io::Result<Vec<u8>> {
    if original.len() > MAX_ART {
        return Err(invalid("artwork exceeds the compressed size limit"));
    }
    let format =
        image::guess_format(original).map_err(|_| invalid("unrecognized artwork format"))?;
    match format {
        ImageFormat::Png if static_png(original) => {}
        ImageFormat::Jpeg if !matches!(slot, ArtworkSlot::Logo | ArtworkSlot::Icon) => {}
        _ => return Err(invalid("visual cues require static PNG or JPEG artwork")),
    }
    let image = decode(original, format)?;
    if !matches!(slot, ArtworkSlot::Portrait | ArtworkSlot::Hero)
        || (!(spec.grayscale && slot == ArtworkSlot::Portrait)
            && spec.status.is_none()
            && spec.stores.is_empty())
    {
        return if format == ImageFormat::Png {
            Ok(original.to_vec())
        } else {
            encode(image)
        };
    }
    render_decoded(slot, image, spec)
}

pub(crate) fn render_decoded(
    slot: ArtworkSlot,
    image: DynamicImage,
    spec: &RenderSpec,
) -> io::Result<Vec<u8>> {
    let mut image = image.into_rgba8();
    paint(slot, &mut image, spec)?;
    encode(DynamicImage::ImageRgba8(image))
}

fn encode(image: DynamicImage) -> io::Result<Vec<u8>> {
    let mut bytes = Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, ImageFormat::Png)
        .map_err(|_| invalid("failed to encode artwork"))?;
    let bytes = bytes.into_inner();
    if bytes.len() > MAX_ART {
        return Err(invalid("rendered artwork exceeds the size limit"));
    }
    Ok(bytes)
}

macro_rules! mask {
    ($name:ident, $file:literal) => {
        static $name: LazyLock<GrayImage> = LazyLock::new(|| {
            let rgba = image::load_from_memory_with_format(include_bytes!($file), ImageFormat::Png)
                .expect("checked-in cue mask")
                .into_rgba8();
            GrayImage::from_fn(rgba.width(), rgba.height(), |x, y| {
                image::Luma([rgba[(x, y)][3]])
            })
        });
    };
}
mask!(DOWNLOAD, "cues/assets/download-v1.png");
mask!(NOT_INSTALLED, "cues/assets/not-installed-v1.png");
mask!(EPIC, "cues/assets/epic-v1.png");
mask!(GOG, "cues/assets/gog-v1.png");
mask!(XBOX, "cues/assets/xbox-v1.png");
mask!(GAME_PASS, "cues/assets/game-pass-v1.png");

struct Badge {
    mask: &'static GrayImage,
    color: [u8; 3],
    square: bool,
}

impl Badge {
    // All word masks use the same typographic canvas, including room for
    // descenders. Keep one type size and let the pill fit the word.
    const TEXT_SCALE: f32 = 0.60;
    const SIDE_PADDING: f32 = 0.30;

    fn ratio(&self) -> f32 {
        if self.square {
            1.0
        } else {
            let aspect = self.mask.width() as f32 / self.mask.height() as f32;
            (aspect * Self::TEXT_SCALE + 2.0 * Self::SIDE_PADDING).max(1.9)
        }
    }
}

struct Placement {
    badge: Badge,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

/// Apply the same geometry to an already decoded preview or publication image.
pub fn paint(slot: ArtworkSlot, image: &mut RgbaImage, spec: &RenderSpec) -> io::Result<()> {
    let hero = match slot {
        ArtworkSlot::Portrait => false,
        ArtworkSlot::Hero => true,
        _ => return Ok(()),
    };
    let placements = layout(image.width() as f32, image.height() as f32, hero, spec)?;
    if spec.grayscale && !hero {
        for pixel in image.pixels_mut() {
            let [luma, alpha] = pixel.to_luma_alpha().0;
            *pixel = Rgba([luma, luma, luma, alpha]);
        }
    }
    for placement in placements {
        draw(image, placement);
    }
    Ok(())
}

fn layout(width: f32, height: f32, hero: bool, spec: &RenderSpec) -> io::Result<Vec<Placement>> {
    let short = width.min(height);
    // Steam scales portraits down to thumbnails but displays heroes across
    // the window. Size each for its displayed width. Keep both hero anchors
    // inside the cropped banner and below Steam's own upper-right labels.
    let (wanted, inset_x, inset_y) = if hero {
        (
            (height * 0.06).min(width * 0.02),
            width * 0.025,
            height * 0.24,
        )
    } else {
        let inset = short * 0.025;
        (short * 0.105, inset, inset)
    };
    // Keep previously supported low-resolution sources usable. Never enlarge
    // a badge past the old 14% limit just to meet the readability threshold.
    const MIN_HEIGHT: f32 = 10.0;
    let wanted = wanted.max(MIN_HEIGHT).min(short * 0.14);
    let mut placements = Vec::with_capacity(3);
    for corner in Corner::ALL {
        let mut badges = Vec::with_capacity(3);
        if spec.status == Some(corner) {
            badges.push(Badge {
                mask: if hero { &NOT_INSTALLED } else { &DOWNLOAD },
                color: [27, 30, 36],
                square: !hero,
            });
        }
        if spec.store_corner == corner {
            let first_store = badges.len();
            let mut seen = [false; 4];
            for (name, color) in &spec.stores {
                let (index, mask) = match name.as_str() {
                    "Epic" => (0, &*EPIC),
                    "GOG" => (1, &*GOG),
                    "Xbox" => (2, &*XBOX),
                    "Game Pass" => (3, &*GAME_PASS),
                    _ => continue,
                };
                if std::mem::replace(&mut seen[index], true) {
                    continue;
                }
                let [_, red, green, blue] = color.to_be_bytes();
                badges.push(Badge {
                    mask,
                    color: [red, green, blue],
                    square: false,
                });
            }
            if corner.right() {
                badges[first_store..].reverse();
            }
        }
        if badges.is_empty() {
            continue;
        }
        if hero && !corner.right() {
            return Err(invalid("hero badges require a right corner"));
        }
        let gap_ratio = 0.18;
        let ratios =
            badges.iter().map(Badge::ratio).sum::<f32>() + (badges.len() - 1) as f32 * gap_ratio;
        // Opposing groups each get half the row, preventing collisions.
        let other = if corner.right() {
            if corner.top() {
                Corner::TopLeft
            } else {
                Corner::BottomLeft
            }
        } else if corner.top() {
            Corner::TopRight
        } else {
            Corner::BottomRight
        };
        let paired =
            spec.status == Some(other) || (spec.store_corner == other && !spec.stores.is_empty());
        let row_width = width - inset_x * 2.0;
        let available = if paired {
            (row_width - wanted * gap_ratio) / 2.0
        } else {
            row_width
        };
        let size = wanted.min(available / ratios);
        if size < MIN_HEIGHT {
            return Err(invalid("artwork is too small for readable badges"));
        }
        let mut edge = if corner.right() {
            width - inset_x
        } else {
            inset_x
        };
        let y = if corner.top() {
            inset_y
        } else {
            height - inset_y - size
        };
        for badge in badges {
            let badge_width = size * badge.ratio();
            let x = if corner.right() {
                edge - badge_width
            } else {
                edge
            };
            placements.push(Placement {
                badge,
                x,
                y,
                width: badge_width,
                height: size,
            });
            let step = badge_width + size * gap_ratio;
            edge += if corner.right() { -step } else { step };
        }
    }
    Ok(placements)
}

fn draw(
    image: &mut RgbaImage,
    Placement {
        badge,
        x,
        y,
        width,
        height,
    }: Placement,
) {
    let radius = height / 2.0;
    let [red, green, blue] = badge.color;
    for py in y.floor() as u32..((y + height).ceil() as u32).min(image.height()) {
        for px in x.floor() as u32..((x + width).ceil() as u32).min(image.width()) {
            let dx =
                ((px as f32 + 0.5 - (x + width / 2.0)).abs() - (width / 2.0 - radius)).max(0.0);
            let dy = y + radius - (py as f32 + 0.5);
            let coverage = (radius + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0);
            image[(px, py)].blend(&Rgba([red, green, blue, (coverage * 255.0).round() as u8]));
        }
    }
    // Center the cap line optically. A geometric center would push words
    // without descenders upward on the shared canvas.
    let (scale, offset) = if badge.square {
        (0.54, 0.0)
    } else {
        (Badge::TEXT_SCALE, 0.04)
    };
    let mask_height = (height * scale).round() as u32;
    let mask_width = (mask_height as f32 * badge.mask.width() as f32 / badge.mask.height() as f32)
        .round() as u32;
    let mask = image::imageops::resize(
        badge.mask,
        mask_width,
        mask_height,
        image::imageops::FilterType::Lanczos3,
    );
    let left = (x + (width - mask_width as f32) / 2.0).round() as u32;
    let top = (y + (height - mask_height as f32) / 2.0 + offset * height).round() as u32;
    let tint = foreground(badge.color);
    for (mx, my, alpha) in mask.enumerate_pixels() {
        image[(left + mx, top + my)].blend(&Rgba([tint, tint, tint, alpha[0]]));
    }
}

fn foreground([r, g, b]: [u8; 3]) -> u8 {
    let linear = |channel: u8| {
        let value = f32::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    let luma = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    if luma > 0.179 { 0 } else { 255 }
}
