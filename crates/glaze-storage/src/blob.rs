//! External content-addressed blob & PNG thumbnail manager.
//!
//! Layout under `base_dir`:
//! - `blobs/<hash>.bin`
//! - `thumbs/<hash>.png` (max 640px on longest edge, area-averaged for crisp Retina display)

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use crate::error::{Result, StorageError};

/// Maximum width or height (in pixels) for generated thumbnails (2× Retina for ~290–320pt cards).
pub const MAX_THUMB_DIM: u32 = 640;

/// Legacy pre-v0.4.1 thumbnail cap used to detect blurry low-resolution thumbnails on disk.
pub const LEGACY_THUMB_DIM: u32 = 320;

/// Manages external binary blobs and PNG thumbnails on disk.
#[derive(Debug, Clone)]
pub struct BlobManager {
    blobs_dir: PathBuf,
    thumbs_dir: PathBuf,
}

impl BlobManager {
    /// Creates a `BlobManager` rooted at `base_dir`, creating `blobs/` and `thumbs/` if needed.
    pub fn new(base_dir: impl AsRef<Path>) -> Result<Self> {
        let base = base_dir.as_ref();
        let blobs_dir = base.join("blobs");
        let thumbs_dir = base.join("thumbs");
        fs::create_dir_all(&blobs_dir)?;
        fs::create_dir_all(&thumbs_dir)?;
        Ok(Self {
            blobs_dir,
            thumbs_dir,
        })
    }

    pub fn blobs_dir(&self) -> &Path {
        &self.blobs_dir
    }

    pub fn thumbs_dir(&self) -> &Path {
        &self.thumbs_dir
    }

    /// Returns the canonical path for a blob (`blobs/<hash>.bin`).
    pub fn blob_path(&self, hash: &str) -> Result<PathBuf> {
        validate_hash(hash)?;
        Ok(self.blobs_dir.join(format!("{hash}.bin")))
    }

    /// Returns the canonical path for a thumbnail (`thumbs/<hash>.png`).
    pub fn thumb_path(&self, hash: &str) -> Result<PathBuf> {
        validate_hash(hash)?;
        Ok(self.thumbs_dir.join(format!("{hash}.png")))
    }

    /// Writes `data` to `blobs/<hash>.bin` (idempotent if already present).
    pub fn write_blob(&self, hash: &str, data: &[u8]) -> Result<PathBuf> {
        let path = self.blob_path(hash)?;
        if !path.exists() {
            fs::write(&path, data)?;
        }
        Ok(path)
    }

    /// Reads `blobs/<hash>.bin`.
    pub fn read_blob(&self, hash: &str) -> Result<Vec<u8>> {
        let path = self.blob_path(hash)?;
        Ok(fs::read(path)?)
    }

    /// Deletes `blobs/<hash>.bin` if it exists.
    pub fn delete_blob(&self, hash: &str) -> Result<()> {
        let path = self.blob_path(hash)?;
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Downsamples an RGBA8 image to fit within `MAX_THUMB_DIM` (640px) using exact
    /// area-averaging and writes `thumbs/<hash>.png`.
    ///
    /// Returns `(path, thumb_width, thumb_height)`.
    pub fn write_thumbnail_rgba(
        &self,
        hash: &str,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(PathBuf, u32, u32)> {
        if width == 0 || height == 0 {
            return Err(StorageError::InvalidInput(
                "image dimensions must be non-zero".into(),
            ));
        }
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| StorageError::InvalidInput("image dimensions overflow".into()))?;
        if rgba.len() != expected_len {
            return Err(StorageError::InvalidInput(format!(
                "expected {expected_len} RGBA bytes for {width}x{height}, got {}",
                rgba.len()
            )));
        }

        let (tw, th) = fit_within(width, height, MAX_THUMB_DIM);
        let scaled = if tw < width || th < height {
            downsample_area_rgba(rgba, width, height, tw, th)
        } else {
            rgba.to_vec()
        };

        let path = self.thumb_path(hash)?;
        let mut buf = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut buf, tw, th);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder.write_header()?;
            writer.write_image_data(&scaled)?;
        }
        fs::write(&path, buf)?;
        Ok((path, tw, th))
    }

    /// Decodes a PNG byte slice and generates a `thumbs/<hash>.png` thumbnail.
    pub fn write_thumbnail_png(&self, hash: &str, png_bytes: &[u8]) -> Result<(PathBuf, u32, u32)> {
        let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info()?;
        let mut img_buf = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut img_buf)?;
        let bytes = &img_buf[..info.buffer_size()];

        let rgba = match info.color_type {
            png::ColorType::Rgba => bytes.to_vec(),
            png::ColorType::Rgb => {
                let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
                for chunk in bytes.chunks(3) {
                    out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
                }
                out
            }
            png::ColorType::Grayscale => {
                let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
                for &g in bytes {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                out
            }
            png::ColorType::GrayscaleAlpha => {
                let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
                for chunk in bytes.chunks(2) {
                    out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
                }
                out
            }
            other => {
                return Err(StorageError::InvalidInput(format!(
                    "unsupported PNG color type: {other:?}"
                )));
            }
        };

        self.write_thumbnail_rgba(hash, &rgba, info.width, info.height)
    }

    /// Ensures `thumbs/<hash>.png` exists at full Retina resolution (up to `MAX_THUMB_DIM`),
    /// transparently regenerating legacy `<= 320px` thumbnails from `raw_png_bytes` when the
    /// raw source image has higher resolution.
    pub fn ensure_retina_thumbnail_png(
        &self,
        hash: &str,
        raw_png_bytes: &[u8],
    ) -> Result<(PathBuf, u32, u32)> {
        let thumb_path = self.thumb_path(hash)?;
        if let Some((tw, th)) = read_png_dimensions(&thumb_path) {
            if tw > LEGACY_THUMB_DIM || th > LEGACY_THUMB_DIM {
                return Ok((thumb_path, tw, th));
            }
            if let Some((rw, rh)) = parse_png_ihdr_dimensions(raw_png_bytes) {
                let (target_w, target_h) = fit_within(rw, rh, MAX_THUMB_DIM);
                if tw >= target_w && th >= target_h {
                    return Ok((thumb_path, tw, th));
                }
            }
        }
        self.write_thumbnail_png(hash, raw_png_bytes)
    }

    /// Deletes `thumbs/<hash>.png` if it exists.
    pub fn delete_thumbnail(&self, hash: &str) -> Result<()> {
        let path = self.thumb_path(hash)?;
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

/// Reads `(width, height)` from a PNG file's 24-byte signature + `IHDR` header without decoding pixels.
pub fn read_png_dimensions(path: &Path) -> Option<(u32, u32)> {
    let mut file = fs::File::open(path).ok()?;
    let mut header = [0u8; 24];
    file.read_exact(&mut header).ok()?;
    parse_png_ihdr_dimensions(&header)
}

fn parse_png_ihdr_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

/// Returns `true` if `path` is an existing PNG whose width and height are both `<= 320` pixels
/// (a legacy pre-v0.4.1 low-resolution thumbnail eligible for transparent Retina upgrade).
pub fn thumbnail_is_low_res(path: &Path) -> bool {
    read_png_dimensions(path).is_some_and(|(w, h)| w <= LEGACY_THUMB_DIM && h <= LEGACY_THUMB_DIM)
}

fn validate_hash(hash: &str) -> Result<()> {
    if hash.is_empty()
        || !hash
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(StorageError::InvalidInput(format!(
            "invalid content hash: {hash:?}"
        )));
    }
    Ok(())
}

/// Computes target `(w, h)` fitting inside `max_dim x max_dim` while preserving aspect ratio.
pub fn fit_within(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    if width <= max_dim && height <= max_dim {
        return (width, height);
    }
    if width >= height {
        let tw = max_dim;
        let th = ((u64::from(height) * u64::from(max_dim) + u64::from(width) / 2)
            / u64::from(width))
        .max(1) as u32;
        (tw, th)
    } else {
        let th = max_dim;
        let tw = ((u64::from(width) * u64::from(max_dim) + u64::from(height) / 2)
            / u64::from(height))
        .max(1) as u32;
        (tw, th)
    }
}

/// High-quality area-averaging (box filter) RGBA8 downsampler.
///
/// Integrates exact fractional source pixel coverage across `[x0..x1] × [y0..y1]` in
/// premultiplied-alpha space so large UI screenshots downscaled to `MAX_THUMB_DIM` retain
/// sharp, legible text without aliasing, moiré, or dark fringing on transparent edges.
pub fn downsample_area_rgba(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Vec::new();
    }
    let dst_len = (dst_w as usize) * (dst_h as usize) * 4;
    if src_w == dst_w && src_h == dst_h {
        return src[..dst_len.min(src.len())].to_vec();
    }

    let mut dst = vec![0u8; dst_len];
    let scale_x = f64::from(src_w) / f64::from(dst_w);
    let scale_y = f64::from(src_h) / f64::from(dst_h);
    let src_w_f = f64::from(src_w);
    let src_h_f = f64::from(src_h);
    let row_stride = (src_w as usize) * 4;

    for dy in 0..dst_h {
        let y0 = f64::from(dy) * scale_y;
        let y1 = (f64::from(dy + 1) * scale_y).min(src_h_f);
        let iy_start = (y0.floor() as u32).min(src_h - 1);
        let iy_end = (y1.ceil() as u32).clamp(iy_start + 1, src_h);

        let dst_row = (dy as usize) * (dst_w as usize) * 4;

        for dx in 0..dst_w {
            let x0 = f64::from(dx) * scale_x;
            let x1 = (f64::from(dx + 1) * scale_x).min(src_w_f);
            let ix_start = (x0.floor() as u32).min(src_w - 1);
            let ix_end = (x1.ceil() as u32).clamp(ix_start + 1, src_w);

            let mut total_area = 0.0_f64;
            let mut acc_alpha = 0.0_f64;
            let mut acc_premul_w = 0.0_f64;
            let mut acc_r = 0.0_f64;
            let mut acc_g = 0.0_f64;
            let mut acc_b = 0.0_f64;

            for sy in iy_start..iy_end {
                let sy_f = f64::from(sy);
                let wy = (y1.min(sy_f + 1.0) - y0.max(sy_f)).max(0.0);
                if wy <= 0.0 {
                    continue;
                }
                let src_row = (sy as usize) * row_stride;

                for sx in ix_start..ix_end {
                    let sx_f = f64::from(sx);
                    let wx = (x1.min(sx_f + 1.0) - x0.max(sx_f)).max(0.0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let w = wx * wy;
                    let idx = src_row + (sx as usize) * 4;
                    let a = f64::from(src[idx + 3]);
                    let af = a / 255.0;
                    let wa = w * af;

                    total_area += w;
                    acc_alpha += w * a;
                    acc_premul_w += wa;
                    acc_r += wa * f64::from(src[idx]);
                    acc_g += wa * f64::from(src[idx + 1]);
                    acc_b += wa * f64::from(src[idx + 2]);
                }
            }

            let out_idx = dst_row + (dx as usize) * 4;
            if total_area > 0.0 {
                let out_a = (acc_alpha / total_area).round().clamp(0.0, 255.0) as u8;
                dst[out_idx + 3] = out_a;
                if acc_premul_w > 1e-12 {
                    dst[out_idx] = (acc_r / acc_premul_w).round().clamp(0.0, 255.0) as u8;
                    dst[out_idx + 1] = (acc_g / acc_premul_w).round().clamp(0.0, 255.0) as u8;
                    dst[out_idx + 2] = (acc_b / acc_premul_w).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    dst
}

/// Fast bilinear RGBA8 downsampler (kept public for backward compatibility).
pub fn downsample_bilinear_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let mut dst = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;
    let max_x = src_w - 1;
    let max_y = src_h - 1;

    for dy in 0..dst_h {
        let sy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_y as f32);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(max_y);
        let wy = sy - y0 as f32;
        let inv_wy = 1.0 - wy;

        let row0 = (y0 as usize) * (src_w as usize) * 4;
        let row1 = (y1 as usize) * (src_w as usize) * 4;

        for dx in 0..dst_w {
            let sx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_x as f32);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(max_x);
            let wx = sx - x0 as f32;
            let inv_wx = 1.0 - wx;

            let i00 = row0 + (x0 as usize) * 4;
            let i10 = row0 + (x1 as usize) * 4;
            let i01 = row1 + (x0 as usize) * 4;
            let i11 = row1 + (x1 as usize) * 4;

            let out_idx = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 4;
            let w00 = inv_wx * inv_wy;
            let w10 = wx * inv_wy;
            let w01 = inv_wx * wy;
            let w11 = wx * wy;

            for c in 0..4 {
                let val = f32::from(src[i00 + c]) * w00
                    + f32::from(src[i10 + c]) * w10
                    + f32::from(src[i01 + c]) * w01
                    + f32::from(src[i11 + c]) * w11;
                dst[out_idx + c] = val.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    dst
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_rgba_png(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut buf, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(rgba).unwrap();
        }
        buf
    }

    #[test]
    fn max_thumb_dim_is_retina_640() {
        assert_eq!(MAX_THUMB_DIM, 640);
        assert_eq!(fit_within(2390, 1098, MAX_THUMB_DIM), (640, 294));
        assert_eq!(fit_within(640, 480, MAX_THUMB_DIM), (640, 480));
        assert_eq!(fit_within(1280, 960, MAX_THUMB_DIM), (640, 480));
    }

    #[test]
    fn downsample_area_preserves_fine_stripes_as_mid_gray() {
        // 1px alternating black/white vertical stripes (64x16 -> 16x4, exact 4x downscale):
        // every destination pixel integrates 2 black + 2 white pixels = exact 127.5 -> 128.
        let src_w = 64u32;
        let src_h = 16u32;
        let mut stripes = vec![0u8; (src_w * src_h * 4) as usize];
        for y in 0..src_h {
            for x in 0..src_w {
                let v = if x % 2 == 0 { 0u8 } else { 255u8 };
                let idx = ((y * src_w + x) * 4) as usize;
                stripes[idx..idx + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }

        let area_4x = downsample_area_rgba(&stripes, src_w, src_h, 16, 4);
        assert_eq!(area_4x.len(), 16 * 4 * 4);
        for px in area_4x.chunks_exact(4) {
            assert!(
                (127..=128).contains(&px[0])
                    && (127..=128).contains(&px[1])
                    && (127..=128).contains(&px[2])
                    && px[3] == 255,
                "expected smooth mid-gray pixel, got {px:?}"
            );
        }

        // 5x downscale (100x10 -> 20x2) on 1px alternating stripes:
        // 1-tap bilinear aliases wildly to pure 0 and 255, whereas area averaging integrates all 5 pixels.
        let src_w5 = 100u32;
        let src_h5 = 10u32;
        let mut stripes5 = vec![0u8; (src_w5 * src_h5 * 4) as usize];
        for y in 0..src_h5 {
            for x in 0..src_w5 {
                let v = if x % 2 == 0 { 0u8 } else { 255u8 };
                let idx = ((y * src_w5 + x) * 4) as usize;
                stripes5[idx..idx + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let bil = downsample_bilinear_rgba(&stripes5, src_w5, src_h5, 20, 2);
        assert_eq!(bil[0], 0);
        assert_eq!(bil[4], 255);

        let area_5x = downsample_area_rgba(&stripes5, src_w5, src_h5, 20, 2);
        for px in area_5x.chunks_exact(4) {
            assert!(
                (100..=155).contains(&px[0]) && px[3] == 255,
                "area downsampler must not alias to 0 or 255, got {px:?}"
            );
        }
    }

    #[test]
    fn downsample_area_premultiplied_alpha_avoids_dark_fringing() {
        // 2x1: left pixel opaque red (255,0,0,255), right pixel fully transparent black (0,0,0,0).
        // Downscaled to 1x1: alpha=128, RGB must remain pure red (255,0,0), not darkened (128,0,0).
        let src = [255, 0, 0, 255, 0, 0, 0, 0];
        let out = downsample_area_rgba(&src, 2, 1, 1, 1);
        assert_eq!(out, vec![255, 0, 0, 128]);
    }

    #[test]
    fn thumbnail_is_low_res_detects_legacy_320px_and_ensure_retina_upgrades() {
        let dir =
            std::env::temp_dir().join(format!("glazeclip_blob_retina_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mgr = BlobManager::new(&dir).unwrap();

        let hash = "legacy320hash";
        let thumb_path = mgr.thumb_path(hash).unwrap();
        assert!(!thumbnail_is_low_res(&thumb_path));

        // Write a legacy 320x240 PNG directly to thumbs/<hash>.png.
        let legacy_rgba = vec![90u8; 320 * 240 * 4];
        let legacy_png = encode_rgba_png(&legacy_rgba, 320, 240);
        fs::write(&thumb_path, &legacy_png).unwrap();
        assert!(thumbnail_is_low_res(&thumb_path));
        assert_eq!(read_png_dimensions(&thumb_path), Some((320, 240)));

        // Raw source PNG is 1280x960 -> ensure_retina_thumbnail_png must upgrade to 640x480.
        let raw_rgba = vec![200u8; 1280 * 960 * 4];
        let raw_png = encode_rgba_png(&raw_rgba, 1280, 960);
        let (upgraded_path, tw, th) = mgr.ensure_retina_thumbnail_png(hash, &raw_png).unwrap();
        assert_eq!(upgraded_path, thumb_path);
        assert_eq!((tw, th), (640, 480));
        assert!(!thumbnail_is_low_res(&thumb_path));
        assert_eq!(read_png_dimensions(&thumb_path), Some((640, 480)));

        // Calling again when already Retina is a no-op returning (640, 480).
        let (_, tw2, th2) = mgr.ensure_retina_thumbnail_png(hash, &raw_png).unwrap();
        assert_eq!((tw2, th2), (640, 480));

        // Genuinely small raw PNG (128x128) keeps native dimensions without upscaling.
        let small_hash = "small128hash";
        let small_rgba = vec![150u8; 128 * 128 * 4];
        let small_png = encode_rgba_png(&small_rgba, 128, 128);
        let (small_path, sw, sh) = mgr
            .ensure_retina_thumbnail_png(small_hash, &small_png)
            .unwrap();
        assert_eq!((sw, sh), (128, 128));
        assert!(thumbnail_is_low_res(&small_path));
        let (_, sw2, sh2) = mgr
            .ensure_retina_thumbnail_png(small_hash, &small_png)
            .unwrap();
        assert_eq!((sw2, sh2), (128, 128));

        let _ = fs::remove_dir_all(&dir);
    }
}
