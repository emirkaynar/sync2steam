use std::{
    io::{BufRead, Seek},
    path::Path,
    sync::Arc,
};

use gpui_kit::RenderImage;
use image::{Frame, ImageReader, Limits};

pub(super) fn image_preview(path: &Path) -> Result<Arc<RenderImage>, String> {
    let file = ImageReader::open(path).map_err(|_| "Artwork preview file is unavailable.")?;
    render_preview(file)
}

pub(super) fn render_preview(
    file: ImageReader<impl BufRead + Seek>,
) -> Result<Arc<RenderImage>, String> {
    render_artwork_image(file, 384)
}

pub(super) fn render_artwork_image(
    file: ImageReader<impl BufRead + Seek>,
    max_size: u32,
) -> Result<Arc<RenderImage>, String> {
    let mut file = file
        .with_guessed_format()
        .map_err(|_| "Unable to read the artwork format.")?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    file.limits(limits);
    let image = file
        .decode()
        .map_err(|_| "Unable to decode the artwork preview.")?;
    let image = if image.width() > max_size || image.height() > max_size {
        image.thumbnail(max_size, max_size)
    } else {
        image
    };
    let mut rgba = image.into_rgba8();
    // RenderImage expects BGRA; retain alpha and the original image on disk.
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([Frame::new(rgba)])))
}

#[cfg(test)]
mod tests {
    use super::render_preview;
    use image::{ImageFormat, ImageReader, Rgba, RgbaImage};
    use std::io::Cursor;

    #[test]
    fn render_preview_uses_bgra_and_preserves_alpha() {
        let mut png = Cursor::new(Vec::new());
        RgbaImage::from_pixel(1, 1, Rgba([240, 32, 12, 192]))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        png.set_position(0);
        let image = render_preview(ImageReader::new(png)).unwrap();
        assert_eq!(image.as_bytes(0), Some([12, 32, 240, 192].as_slice()));
    }
}
