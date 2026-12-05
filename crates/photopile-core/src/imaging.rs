//! Decode → EXIF-orient → downscale → re-encode as JPEG.
//!
//! Everything the renderer reads has been through [`normalize`], so the frontend
//! never has to care about EXIF, colour types, alpha or odd formats.

use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageFormat, ImageReader};
use std::io::Cursor;

/// Longest edge of a cached photo. Big enough for a "hero" print on a 4K monitor
/// (prints never exceed ~60% of the short side), small enough to decode instantly.
pub const MAX_EDGE: u32 = 2400;
pub const JPEG_QUALITY: u8 = 88;

#[derive(Debug, thiserror::Error)]
pub enum ImagingError {
    #[error("not a supported still image (video or unknown format)")]
    Unsupported,
    #[error("image is too small ({0}x{1})")]
    TooSmall(u32, u32),
    #[error("decode failed: {0}")]
    Decode(String),
    #[error("encode failed: {0}")]
    Encode(String),
}

#[derive(Debug, Clone)]
pub struct Normalized {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Cheap sniff used before downloading/processing: is this likely a video container?
pub fn looks_like_video(bytes: &[u8]) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    // ISO-BMFF ("ftyp") brands used by MP4/MOV/3GP. HEIC also uses ftyp, but with heic/mif1 brands.
    if &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        let still = [b"heic", b"heix", b"mif1", b"msf1", b"avif", b"heim", b"heis"];
        return !still.iter().any(|b| brand == *b);
    }
    // Matroska/WebM, AVI, MPEG-PS/TS
    bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
        || (bytes.starts_with(b"RIFF") && &bytes[8..12] == b"AVI ")
        || bytes.starts_with(&[0x00, 0x00, 0x01, 0xBA])
        || bytes[0] == 0x47 && bytes.get(188) == Some(&0x47)
}

/// Read the EXIF orientation tag (1..=8). Returns 1 when absent or unreadable.
pub fn exif_orientation(bytes: &[u8]) -> u32 {
    let reader = exif::Reader::new();
    let Ok(ex) = reader.read_from_container(&mut Cursor::new(bytes)) else { return 1 };
    ex.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .filter(|v| (1..=8).contains(v))
        .unwrap_or(1)
}

/// Apply an EXIF orientation so the pixels are upright.
pub fn apply_orientation(img: DynamicImage, orientation: u32) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// Full pipeline. CPU heavy: call from a blocking thread.
pub fn normalize(bytes: &[u8]) -> Result<Normalized, ImagingError> {
    if looks_like_video(bytes) {
        return Err(ImagingError::Unsupported);
    }
    let format = image::guess_format(bytes).map_err(|_| ImagingError::Unsupported)?;
    if !matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP | ImageFormat::Gif | ImageFormat::Bmp | ImageFormat::Tiff
    ) {
        return Err(ImagingError::Unsupported);
    }
    let orientation = if matches!(format, ImageFormat::Jpeg | ImageFormat::Tiff | ImageFormat::WebP | ImageFormat::Png) {
        exif_orientation(bytes)
    } else {
        1
    };

    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.no_limits();
    let img = reader.decode().map_err(|e| ImagingError::Decode(e.to_string()))?;
    let img = apply_orientation(img, orientation);

    let (w, h) = (img.width(), img.height());
    if w < 64 || h < 64 {
        return Err(ImagingError::TooSmall(w, h));
    }
    let img = if w.max(h) > MAX_EDGE { img.resize(MAX_EDGE, MAX_EDGE, FilterType::CatmullRom) } else { img };

    // Flatten alpha onto white (it will sit inside a white print border anyway).
    let rgb = if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        let mut out = image::RgbImage::new(rgba.width(), rgba.height());
        for (o, p) in out.pixels_mut().zip(rgba.pixels()) {
            let a = p[3] as u32;
            for c in 0..3 {
                o[c] = ((p[c] as u32 * a + 255 * (255 - a)) / 255) as u8;
            }
        }
        out
    } else {
        img.to_rgb8()
    };

    let mut jpeg = Vec::with_capacity((rgb.width() * rgb.height() / 4) as usize);
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode_image(&rgb)
        .map_err(|e| ImagingError::Encode(e.to_string()))?;
    Ok(Normalized { jpeg, width: rgb.width(), height: rgb.height() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut img = RgbImage::new(w, h);
        // Mark the top-left pixel region red so orientation can be checked.
        for y in 0..h {
            for x in 0..w {
                img.put_pixel(x, y, if x < w / 4 && y < h / 4 { Rgb([255, 0, 0]) } else { Rgb([0, 0, 255]) });
            }
        }
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(img).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn orientation_6_rotates_landscape_to_portrait() {
        let img = DynamicImage::ImageRgb8(RgbImage::new(400, 200));
        let r = apply_orientation(img, 6);
        assert_eq!((r.width(), r.height()), (200, 400));
    }

    #[test]
    fn orientation_6_moves_top_left_to_top_right() {
        let mut img = RgbImage::new(4, 2);
        img.put_pixel(0, 0, Rgb([255, 0, 0]));
        let r = apply_orientation(DynamicImage::ImageRgb8(img), 6).to_rgb8();
        // 90° clockwise: old top-left ends up top-right.
        assert_eq!(r.get_pixel(r.width() - 1, 0), &Rgb([255, 0, 0]));
    }

    #[test]
    fn normalize_png_to_jpeg_and_downscale() {
        let n = normalize(&png(3000, 1500)).unwrap();
        assert_eq!((n.width, n.height), (MAX_EDGE, MAX_EDGE / 2));
        assert_eq!(image::guess_format(&n.jpeg).unwrap(), ImageFormat::Jpeg);
    }

    #[test]
    fn rejects_video_and_garbage() {
        let mut mp4 = vec![0, 0, 0, 0x20];
        mp4.extend_from_slice(b"ftypisom");
        mp4.extend_from_slice(&[0; 32]);
        assert!(looks_like_video(&mp4));
        assert!(matches!(normalize(&mp4), Err(ImagingError::Unsupported)));
        assert!(matches!(normalize(b"hello world, definitely not an image"), Err(ImagingError::Unsupported)));
    }

    #[test]
    fn heic_brand_is_not_flagged_as_video() {
        let mut heic = vec![0, 0, 0, 0x18];
        heic.extend_from_slice(b"ftypheic");
        heic.extend_from_slice(&[0; 32]);
        assert!(!looks_like_video(&heic));
    }
}
