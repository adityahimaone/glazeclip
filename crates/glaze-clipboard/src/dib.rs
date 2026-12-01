//! Pure-Rust Windows DIB (`CF_DIB` / `CF_DIBV5`) ↔ PNG image conversion helpers.
//!
//! Covers screenshots and copied images from Lightshot, Greenshot, ShareX, Snipping Tool,
//! Paint, browsers, and Office apps, while keeping unit tests runnable on macOS & Windows.

use std::io::Cursor;

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const MAX_IMAGE_DIM: u32 = 16_384;

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_le(bytes: &[u8], off: usize) -> Option<i32> {
    let slice = bytes.get(off..off + 4)?;
    Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn extract_masked_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    if max_val == 0 {
        return 0;
    }
    let raw = (pixel & mask) >> shift;
    if max_val == 255 {
        raw as u8
    } else {
        ((u64::from(raw) * 255) / u64::from(max_val)) as u8
    }
}

/// Encodes tightly packed `width × height` RGBA8 pixels into PNG bytes.
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let expected = pixel_count.checked_mul(4)?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return None;
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
    }
    Some(out)
}

/// Converts a Windows `CF_DIB` or `CF_DIBV5` memory block into standard RGBA PNG bytes.
pub fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = read_u32_le(dib, 0)? as usize;
    if !(40..=dib.len()).contains(&header_size) {
        return None;
    }

    let width_signed = read_i32_le(dib, 4)?;
    let height_signed = read_i32_le(dib, 8)?;
    if width_signed <= 0 || height_signed == 0 {
        return None;
    }
    let width = width_signed as u32;
    let height = height_signed.unsigned_abs();
    let bottom_up = height_signed > 0;
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return None;
    }

    let bit_count = read_u16_le(dib, 14)?;
    let compression = read_u32_le(dib, 16)?;
    let clr_used = read_u32_le(dib, 32)? as usize;

    if bit_count != 24 && bit_count != 32 {
        return None;
    }
    if compression != BI_RGB && compression != BI_BITFIELDS {
        return None;
    }

    let (r_mask, g_mask, b_mask, a_mask, masks_extra) = if compression == BI_BITFIELDS {
        if header_size == 40 {
            let rm = read_u32_le(dib, 40)?;
            let gm = read_u32_le(dib, 44)?;
            let bm = read_u32_le(dib, 48)?;
            (rm, gm, bm, 0u32, 12usize)
        } else if header_size >= 56 {
            let rm = read_u32_le(dib, 40)?;
            let gm = read_u32_le(dib, 44)?;
            let bm = read_u32_le(dib, 48)?;
            let am = read_u32_le(dib, 52)?;
            (rm, gm, bm, am, 0usize)
        } else {
            return None;
        }
    } else {
        (0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000, 0usize)
    };

    let pixel_offset = header_size
        .checked_add(masks_extra)?
        .checked_add(clr_used.checked_mul(4)?)?;
    if pixel_offset >= dib.len() {
        return None;
    }

    let w_usize = width as usize;
    let h_usize = height as usize;
    let bytes_per_pixel = usize::from(bit_count / 8);
    let raw_stride = w_usize.checked_mul(bytes_per_pixel)?;
    let row_stride = raw_stride.checked_next_multiple_of(4)?;
    let needed = row_stride.checked_mul(h_usize)?;
    let pixels = dib.get(pixel_offset..pixel_offset.checked_add(needed)?)?;

    let pixel_count = w_usize.checked_mul(h_usize)?;
    let mut rgba = vec![0u8; pixel_count.checked_mul(4)?];
    let mut any_nonzero_alpha = false;

    for dst_y in 0..h_usize {
        let src_y = if bottom_up {
            h_usize - 1 - dst_y
        } else {
            dst_y
        };
        let src_row = &pixels[src_y * row_stride..src_y * row_stride + raw_stride];
        let dst_row = &mut rgba[dst_y * w_usize * 4..(dst_y + 1) * w_usize * 4];

        if bit_count == 24 {
            let (src_chunks, _) = src_row.as_chunks::<3>();
            let (dst_chunks, _) = dst_row.as_chunks_mut::<4>();
            for (src_px, dst_px) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
                dst_px[3] = 255;
            }
            any_nonzero_alpha = true;
        } else if compression == BI_BITFIELDS {
            let (src_chunks, _) = src_row.as_chunks::<4>();
            let (dst_chunks, _) = dst_row.as_chunks_mut::<4>();
            for (src_px, dst_px) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
                let px = u32::from_le_bytes(*src_px);
                let a = if a_mask != 0 {
                    extract_masked_channel(px, a_mask)
                } else {
                    255
                };
                if a != 0 {
                    any_nonzero_alpha = true;
                }
                dst_px[0] = extract_masked_channel(px, r_mask);
                dst_px[1] = extract_masked_channel(px, g_mask);
                dst_px[2] = extract_masked_channel(px, b_mask);
                dst_px[3] = a;
            }
        } else {
            let (src_chunks, _) = src_row.as_chunks::<4>();
            let (dst_chunks, _) = dst_row.as_chunks_mut::<4>();
            for (src_px, dst_px) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
                let a = src_px[3];
                if a != 0 {
                    any_nonzero_alpha = true;
                }
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
                dst_px[3] = a;
            }
        }
    }

    // GDI / Lightshot / PrintScreen often emit 32-bit opaque BGRX bitmaps with alpha=0x00.
    // Promote alpha to 255 when every pixel has zero alpha so screenshots render visibly.
    if !any_nonzero_alpha {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }

    encode_rgba_to_png(width, height, &rgba)
}

/// Converts PNG bytes into a standard bottom-up 32-bit `CF_DIB` (`BITMAPINFOHEADER` + BGRA)
/// so pasted images work in every Windows app (Paint, Word, Discord, Slack, Lightshot, etc.).
pub fn png_to_dib(png_bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size();
    if !(1..=128 * 1024 * 1024).contains(&buf_size) {
        return None;
    }
    let mut raw = vec![0u8; buf_size];
    let info = reader.next_frame(&mut raw).ok()?;
    let w = info.width;
    let h = info.height;
    if !(1..=MAX_IMAGE_DIM).contains(&w) || !(1..=MAX_IMAGE_DIM).contains(&h) {
        return None;
    }
    let src = &raw[..info.buffer_size()];
    let pixel_bytes = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let mut dib = Vec::with_capacity(40 + pixel_bytes);

    // 40-byte BITMAPINFOHEADER (bottom-up 32bpp BI_RGB)
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&(h as i32).to_le_bytes()); // biHeight (>0 = bottom-up)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&BI_RGB.to_le_bytes()); // biCompression
    dib.extend_from_slice(&(pixel_bytes as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let w_usize = w as usize;
    let h_usize = h as usize;
    match info.color_type {
        png::ColorType::Rgba => {
            for src_y in (0..h_usize).rev() {
                let row = &src[src_y * w_usize * 4..(src_y + 1) * w_usize * 4];
                for px in row.as_chunks::<4>().0 {
                    dib.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
            }
        }
        png::ColorType::Rgb => {
            for src_y in (0..h_usize).rev() {
                let row = &src[src_y * w_usize * 3..(src_y + 1) * w_usize * 3];
                for px in row.as_chunks::<3>().0 {
                    dib.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for src_y in (0..h_usize).rev() {
                let row = &src[src_y * w_usize * 2..(src_y + 1) * w_usize * 2];
                for px in row.as_chunks::<2>().0 {
                    dib.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
            }
        }
        png::ColorType::Grayscale => {
            for src_y in (0..h_usize).rev() {
                let row = &src[src_y * w_usize..(src_y + 1) * w_usize];
                for &g in row {
                    dib.extend_from_slice(&[g, g, g, 255]);
                }
            }
        }
        _ => return None,
    }

    Some(dib)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_32bit_zero_alpha_screenshot_converts_to_opaque_png_and_roundtrips() {
        // Simulate a 2x2 Lightshot/GDI 32-bit bottom-up DIB with alpha=0x00
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&BI_RGB.to_le_bytes());
        dib.extend_from_slice(&16u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]);
        // Bottom row (y=1): Blue, Green (BGRA with A=0)
        dib.extend_from_slice(&[255, 0, 0, 0, 0, 255, 0, 0]);
        // Top row (y=0): Red, White (BGRA with A=0)
        dib.extend_from_slice(&[0, 0, 255, 0, 255, 255, 255, 0]);

        let png_bytes = dib_to_png(&dib).expect("32-bit DIB should convert to PNG");
        assert_eq!(&png_bytes[..8], b"\x89PNG\r\n\x1a\n");

        let decoder = png::Decoder::new(Cursor::new(png_bytes.as_slice()));
        let mut reader = decoder.read_info().unwrap();
        let mut out = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut out).unwrap();
        assert_eq!((info.width, info.height), (2, 2));
        // Top-left pixel is opaque Red (255, 0, 0, 255)
        assert_eq!(&out[..4], &[255, 0, 0, 255]);
        // Bottom-left pixel is opaque Blue (0, 0, 255, 255)
        assert_eq!(&out[8..12], &[0, 0, 255, 255]);

        // Roundtrip PNG -> CF_DIB -> PNG
        let back_dib = png_to_dib(&png_bytes).expect("PNG should convert back to CF_DIB");
        let back_png = dib_to_png(&back_dib).expect("roundtrip DIB should convert to PNG");
        assert_eq!(&back_png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn dib_24bit_padded_stride_converts_to_png() {
        // 3x1 24-bit BGR needs 9 bytes + 3 padding bytes = 12 byte stride
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&3i32.to_le_bytes());
        dib.extend_from_slice(&(-1i32).to_le_bytes()); // top-down
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&24u16.to_le_bytes());
        dib.extend_from_slice(&BI_RGB.to_le_bytes());
        dib.extend_from_slice(&12u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]);
        // B,G,R for 3 pixels + 3 padding bytes
        dib.extend_from_slice(&[10, 20, 30, 40, 50, 60, 70, 80, 90, 0, 0, 0]);

        let png_bytes = dib_to_png(&dib).expect("24-bit DIB should convert to PNG");
        assert_eq!(&png_bytes[..8], b"\x89PNG\r\n\x1a\n");
    }
}
