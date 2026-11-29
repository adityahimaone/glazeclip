//! External content-addressed blob & PNG thumbnail manager.
//!
//! Layout under `base_dir`:
//! - `blobs/<hash>.bin`
//! - `thumbs/<hash>.png` (max 320px on longest edge, bilinear downsampled)

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use crate::error::{Result, StorageError};

/// Maximum width or height (in pixels) for generated thumbnails.
pub const MAX_THUMB_DIM: u32 = 320;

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

    /// Downsamples an RGBA8 image to fit within `MAX_THUMB_DIM` (320px) and writes `thumbs/<hash>.png`.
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
        let scaled = if tw == width && th == height {
            rgba.to_vec()
        } else {
            downsample_bilinear_rgba(rgba, width, height, tw, th)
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
                for chunk in bytes.chunks_exact(3) {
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
                for chunk in bytes.chunks_exact(2) {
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

    /// Deletes `thumbs/<hash>.png` if it exists.
    pub fn delete_thumbnail(&self, hash: &str) -> Result<()> {
        let path = self.thumb_path(hash)?;
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }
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

/// Fast bilinear RGBA8 downsampler.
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
