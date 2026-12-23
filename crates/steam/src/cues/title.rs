use std::io;

use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap, fontdb,
};
use image::{DynamicImage, GrayImage, Pixel, Rgba, RgbaImage, imageops};

use super::encode;
use crate::invalid;

const WIDTH: u32 = 600;
const HEIGHT: u32 = 900;
const INSET_X: i32 = 48;
const INSET_Y: i32 = 150;

pub fn fallback(title: &str) -> io::Result<Vec<u8>> {
    if title.len() > 1024 || title.trim().is_empty() {
        return Err(invalid("fallback portrait needs a short, visible title"));
    }
    let mut database = fontdb::Database::new();
    database.load_font_data(include_bytes!("assets/NotoSans-Regular.ttf").to_vec());
    let mut fonts = FontSystem::new_with_locale_and_db("en-US".to_owned(), database);
    let mut cache = SwashCache::new();
    let mut buffer = Buffer::new_empty(Metrics::new(64.0, 78.0));
    buffer.set_wrap(Wrap::WordOrGlyph);
    let max_width = WIDTH as i32 - 2 * INSET_X;
    let max_height = HEIGHT as i32 - 2 * INSET_Y;
    for size in [64.0, 56.0, 48.0, 40.0, 34.0, 28.0] {
        buffer.set_metrics(Metrics::new(size, (size * 1.24_f32).ceil()));
        buffer.set_size(Some(max_width as f32), None);
        buffer.set_text(
            title,
            &Attrs::new().family(Family::Name("Noto Sans")),
            Shaping::Advanced,
            Some(Align::Center),
        );
        buffer.shape_until_scroll(&mut fonts, false);
        let mut bottom = 0.0_f32;
        for run in buffer.layout_runs() {
            if run.glyphs.iter().any(|glyph| glyph.glyph_id == 0) {
                return Err(invalid(
                    "fallback portrait title contains unsupported glyphs",
                ));
            }
            bottom = bottom.max(run.line_top + run.line_height);
        }
        if bottom > max_height as f32 {
            continue;
        }
        let mut image = RgbaImage::new(WIDTH, HEIGHT);
        let top = (HEIGHT as i32 - bottom.round() as i32) / 2;
        let mut clipped = false;
        let (mut first, mut last) = (HEIGHT, 0);
        buffer.draw(
            &mut fonts,
            &mut cache,
            Color::rgb(255, 255, 255),
            |x, y, w, h, color| {
                if color.a() == 0 {
                    return;
                }
                for py in y + top..y + top + h as i32 {
                    for px in x + INSET_X..x + INSET_X + w as i32 {
                        if (INSET_X..WIDTH as i32 - INSET_X).contains(&px)
                            && (INSET_Y..HEIGHT as i32 - INSET_Y).contains(&py)
                        {
                            first = first.min(py as u32);
                            last = last.max(py as u32);
                            let pixel = &mut image[(px as u32, py as u32)];
                            *pixel = Rgba([255, 255, 255, pixel[3].max(color.a())]);
                        } else {
                            clipped = true;
                        }
                    }
                }
            },
        );
        if !clipped && first <= last {
            add_shadow(&mut image, first, last);
            return encode(DynamicImage::ImageRgba8(image));
        }
    }
    Err(invalid("fallback portrait title could not fit readably"))
}

fn add_shadow(title: &mut RgbaImage, first: u32, last: u32) {
    // Only blur the rows containing ink, plus transparent margins wider than
    // the blur kernel. The title insets leave room for the downward offset.
    const MARGIN: u32 = 20;
    const OFFSET: u32 = 3;
    const _: () = assert!(MARGIN + OFFSET < INSET_Y as u32);
    let start = first - MARGIN;
    let height = last - first + 1 + 2 * MARGIN;
    let alpha = GrayImage::from_fn(WIDTH, height, |x, y| {
        image::Luma([title[(x, y + start)][3]])
    });
    let softened = imageops::blur(&alpha, 2.5);
    for (x, y, shadow) in softened.enumerate_pixels() {
        if shadow[0] == 0 {
            continue;
        }
        let ink = &mut title[(x, y + start + OFFSET)];
        let mut pixel = Rgba([0, 0, 0, (u16::from(shadow[0]) * 2 / 3) as u8]);
        pixel.blend(ink);
        *ink = pixel;
    }
}
