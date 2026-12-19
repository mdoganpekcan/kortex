//! Nashi-parity pure-Rust WIC photo tools: Add Background, Collage, Multi-Image PDF, Compress.

use std::path::{Path, PathBuf};

use super::convert;
use super::pdf::{self, Page};
use crate::render::picture::{self, Format};

const MAX_DIM: u32 = 2400;

fn load_bgra(path: &Path, max_dim: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let wic = picture::factory().map_err(|e| format!("WIC init failed: {e}"))?;
    let src = picture::open(&wic, path).map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
    picture::pixels(&wic, &src, max_dim).map_err(|e| format!("Failed to decode {}: {e}", path.display()))
}

fn save_bgra(path: &Path, w: u32, h: u32, px: &[u8], fmt: Format) -> Result<(), String> {
    let wic = picture::factory().map_err(|e| format!("WIC init failed: {e}"))?;
    let bytes = picture::encode(&wic, w, h, px, fmt).map_err(|e| format!("Encode failed: {e}"))?;
    std::fs::write(path, bytes).map_err(|e| format!("Write failed: {e}"))
}

pub fn grid_dims(count: usize) -> (usize, usize) {
    match count {
        0 | 1 => (1, 1),
        2 => (2, 1),
        3 | 4 => (2, 2),
        5 | 6 => (3, 2),
        _ => (3, 3),
    }
}

fn fill_gradient(w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for y in 0..h {
        let ty = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let tx = x as f32 / w.max(1) as f32;
            let t = (tx * 0.4 + ty * 0.6).clamp(0.0, 1.0);
            // #1E293B -> #0F172A (BGRA)
            let r = (30.0 + (15.0 - 30.0) * t) as u8;
            let g = (41.0 + (23.0 - 41.0) * t) as u8;
            let b = (59.0 + (42.0 - 59.0) * t) as u8;
            let idx = (y as usize * w as usize + x as usize) * 4;
            out[idx] = b;
            out[idx + 1] = g;
            out[idx + 2] = r;
            out[idx + 3] = 255;
        }
    }
    out
}

fn blit_fit(dst: &mut [u8], dw: u32, dh: u32, dx: u32, dy: u32, box_w: u32, box_h: u32, src: &[u8], sw: u32, sh: u32) {
    if sw == 0 || sh == 0 || box_w == 0 || box_h == 0 {
        return;
    }
    let scale = (box_w as f32 / sw as f32).min(box_h as f32 / sh as f32);
    let rw = ((sw as f32 * scale).round() as u32).max(1).min(box_w);
    let rh = ((sh as f32 * scale).round() as u32).max(1).min(box_h);
    let ox = dx + (box_w - rw) / 2;
    let oy = dy + (box_h - rh) / 2;

    for y in 0..rh {
        let sy = ((y as f32 / rh as f32) * sh as f32).min((sh - 1) as f32) as u32;
        let ty = oy + y;
        if ty >= dh {
            continue;
        }
        for x in 0..rw {
            let sx = ((x as f32 / rw as f32) * sw as f32).min((sw - 1) as f32) as u32;
            let tx = ox + x;
            if tx >= dw {
                continue;
            }
            let si = (sy as usize * sw as usize + sx as usize) * 4;
            let di = (ty as usize * dw as usize + tx as usize) * 4;
            let a = src[si + 3] as u16;
            let inv = 255 - a;
            dst[di] = src[si].saturating_add(((dst[di] as u16 * inv) / 255) as u8);
            dst[di + 1] = src[si + 1].saturating_add(((dst[di + 1] as u16 * inv) / 255) as u8);
            dst[di + 2] = src[si + 2].saturating_add(((dst[di + 2] as u16 * inv) / 255) as u8);
            dst[di + 3] = 255;
        }
    }
}

pub fn add_background(input: &Path) -> Result<PathBuf, String> {
    let (sw, sh, px) = load_bgra(input, MAX_DIM)?;
    let pad = (sw.max(sh) as f32 * 0.12).round().max(24.0) as u32;
    let dw = sw + pad * 2;
    let dh = sh + pad * 2;
    let mut canvas = fill_gradient(dw, dh);
    blit_fit(&mut canvas, dw, dh, pad, pad, sw, sh, &px, sw, sh);

    let dir = input.parent().ok_or_else(|| "No parent folder".to_string())?;
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    let out = convert::free_name(dir, &format!("{stem}_framed"), "png", Path::exists);
    save_bgra(&out, dw, dh, &canvas, Format::Png)?;
    Ok(out)
}

pub fn create_collage(inputs: &[PathBuf]) -> Result<PathBuf, String> {
    if inputs.len() < 2 {
        return Err("Select at least 2 images for a collage".into());
    }
    let slice = &inputs[..inputs.len().min(9)];
    let (cols, rows) = grid_dims(slice.len());
    let cell = 480u32;
    let gap = 16u32;
    let dw = cols as u32 * cell + (cols as u32 + 1) * gap;
    let dh = rows as u32 * cell + (rows as u32 + 1) * gap;
    let mut canvas = fill_gradient(dw, dh);

    for (i, p) in slice.iter().enumerate() {
        let (sw, sh, px) = load_bgra(p, cell * 2)?;
        let c = (i % cols) as u32;
        let r = (i / cols) as u32;
        let dx = gap + c * (cell + gap);
        let dy = gap + r * (cell + gap);
        blit_fit(&mut canvas, dw, dh, dx, dy, cell, cell, &px, sw, sh);
    }

    let dir = inputs[0].parent().ok_or_else(|| "No parent folder".to_string())?;
    let out = convert::free_name(dir, "collage", "png", Path::exists);
    save_bgra(&out, dw, dh, &canvas, Format::Png)?;
    Ok(out)
}

pub fn create_pdf_from_images(inputs: &[PathBuf]) -> Result<PathBuf, String> {
    if inputs.is_empty() {
        return Err("No images provided".into());
    }
    let wic = picture::factory().map_err(|e| format!("WIC init failed: {e}"))?;
    let mut pages = Vec::with_capacity(inputs.len());
    for p in inputs {
        let src = picture::open(&wic, p).map_err(|e| format!("Open {} failed: {e}", p.display()))?;
        let (w, h, px) = picture::pixels(&wic, &src, MAX_DIM).map_err(|e| format!("Decode failed: {e}"))?;
        let jpeg = picture::encode(&wic, w, h, &px, Format::Jpeg).map_err(|e| format!("JPEG encode failed: {e}"))?;
        pages.push(Page { jpeg, size: (w, h) });
    }
    let bytes = pdf::write(&pages);
    let dir = inputs[0].parent().ok_or_else(|| "No parent folder".to_string())?;
    let out = convert::free_name(dir, "images", "pdf", Path::exists);
    std::fs::write(&out, bytes).map_err(|e| format!("Write PDF failed: {e}"))?;
    Ok(out)
}

pub fn compress_image(input: &Path) -> Result<PathBuf, String> {
    let (w, h, px) = load_bgra(input, 1920)?;
    let dir = input.parent().ok_or_else(|| "No parent folder".to_string())?;
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    let out = convert::free_name(dir, &format!("{stem}_compressed"), "jpg", Path::exists);
    save_bgra(&out, w, h, &px, Format::Jpeg)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_dims_maps_item_counts_cleanly() {
        assert_eq!(grid_dims(2), (2, 1));
        assert_eq!(grid_dims(4), (2, 2));
        assert_eq!(grid_dims(6), (3, 2));
        assert_eq!(grid_dims(9), (3, 3));
    }

    #[test]
    fn gradient_canvas_has_expected_byte_len() {
        let px = fill_gradient(10, 8);
        assert_eq!(px.len(), 10 * 8 * 4);
        assert_eq!(px[3], 255);
    }
}
