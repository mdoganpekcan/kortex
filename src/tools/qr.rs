//! Pure-Rust QR code decoder from image files using `rqrr`.

use std::path::Path;

use crate::render::image::decode_pixels;

/// Decodes the first QR code found in an image file.
pub fn decode_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Cannot read image: {e}"))?;
    let (w, h, bgra) = decode_pixels(&bytes, 2048).map_err(|e| format!("Cannot decode image: {e}"))?;
    decode_bgra(w, h, &bgra)
}

pub fn decode_bgra(w: u32, h: u32, bgra: &[u8]) -> Result<String, String> {
    if w == 0 || h == 0 || bgra.len() < (w * h * 4) as usize {
        return Err("Invalid image dimensions".into());
    }
    let luma: Vec<u8> = bgra
        .chunks_exact(4)
        .take((w * h) as usize)
        .map(|px| ((u16::from(px[2]) * 77 + u16::from(px[1]) * 150 + u16::from(px[0]) * 29) >> 8) as u8)
        .collect();
    let mut img = rqrr::PreparedImage::prepare_from_greyscale(w as usize, h as usize, |x, y| luma[y * w as usize + x]);
    let grids = img.detect_grids();
    for grid in grids {
        if let Ok((_, content)) = grid.decode() {
            return Ok(content);
        }
    }
    Err("No QR code found in image".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_or_invalid_image_returns_clean_error() {
        let blank = vec![255u8; 64 * 64 * 4];
        assert!(decode_bgra(64, 64, &blank).is_err());
        assert!(decode_bgra(0, 0, &[]).is_err());
        assert!(decode_file(Path::new("nonexistent-qr.png")).is_err());
    }
}
