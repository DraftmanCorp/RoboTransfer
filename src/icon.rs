//! Icona dell'applicazione, letta da `assets/robotransfer.ico`.
//!
//! Lo stesso file `.ico` viene incorporato nell'eseguibile (icona di programma,
//! finestra e tray) e usato dal setup. La funzione [`icon_rgba`] estrae
//! l'immagine dell'icona e la restituisce come RGBA per le finestre egui.

use std::io::Cursor;
use std::sync::OnceLock;

const ICO_BYTES: &[u8] = include_bytes!("../assets/robotransfer.ico");

/// Immagine decodificata dall'ICO: dimensioni e pixel RGBA (riga per riga dall'alto).
struct DecodedIcon {
    size: usize,
    rgba: Vec<u8>,
}

struct IcoEntry {
    size: usize,
    offset: usize,
    len: usize,
}

fn read_u16(data: &[u8], pos: usize) -> Option<u16> {
    data.get(pos..pos + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(data: &[u8], pos: usize) -> Option<u32> {
    data.get(pos..pos + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn ico_entries(data: &[u8]) -> Vec<IcoEntry> {
    let Some(count) = read_u16(data, 4) else {
        return Vec::new();
    };
    let mut entries = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let base = 6 + i * 16;
        let Some(slice) = data.get(base..base + 16) else {
            break;
        };
        let width = if slice[0] == 0 { 256 } else { slice[0] as usize };
        let bytes = read_u32(data, base + 8).unwrap_or(0) as usize;
        let offset = read_u32(data, base + 12).unwrap_or(0) as usize;
        if offset.checked_add(bytes).is_some_and(|end| end <= data.len()) {
            entries.push(IcoEntry {
                size: width,
                offset,
                len: bytes,
            });
        }
    }
    entries
}

fn decode_png(data: &[u8]) -> Option<(usize, Vec<u8>)> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let buf_len = reader.output_buffer_size()?;
    let mut buf = vec![0u8; buf_len];
    let info = reader.next_frame(&mut buf).ok()?;
    let width = info.width as usize;
    let height = info.height as usize;
    let pixels = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => pixels.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(width * height * 4);
            for px in pixels.chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(width * height * 4);
            for px in pixels.chunks_exact(2) {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(width * height * 4);
            for &g in pixels {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        _ => return None,
    };
    (rgba.len() == width * height * 4).then_some((width, rgba))
}

/// Decodifica una voce ICO in formato DIB (BITMAPINFOHEADER + pixel BGRA + maschera AND).
fn decode_dib(data: &[u8]) -> Option<(usize, Vec<u8>)> {
    if data.len() < 40 {
        return None;
    }
    let width = read_u32(data, 4)? as i32;
    let double_height = read_u32(data, 8)? as i32;
    let bpp = read_u16(data, 14)?;
    if width <= 0 || double_height <= 0 || bpp != 32 {
        return None;
    }
    let width = width as usize;
    let height = (double_height as usize) / 2;
    let pixels_offset = read_u32(data, 0)? as usize + 40;
    let row_bytes = width.checked_mul(4)?;
    let needed = row_bytes.checked_mul(height)?;
    let pixels = data.get(pixels_offset..pixels_offset.checked_add(needed)?)?;
    let mut rgba = vec![0u8; width * height * 4];
    for y in 0..height {
        let src_row = &pixels[(height - 1 - y) * row_bytes..][..row_bytes];
        let dst_row = &mut rgba[y * width * 4..][..row_bytes];
        for x in 0..width {
            let s = &src_row[x * 4..x * 4 + 4];
            // BGRA -> RGBA
            dst_row[x * 4] = s[2];
            dst_row[x * 4 + 1] = s[1];
            dst_row[x * 4 + 2] = s[0];
            dst_row[x * 4 + 3] = s[3];
        }
    }
    Some((width, rgba))
}

fn decode_embedded() -> Option<DecodedIcon> {
    static CACHE: OnceLock<Option<DecodedIcon>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let entries = ico_entries(ICO_BYTES);
            // Prova prima con l'immagine più grande (di norma 256 px PNG).
            let mut sorted: Vec<&IcoEntry> = entries.iter().collect();
            sorted.sort_by_key(|e| std::cmp::Reverse(e.size));
            for entry in sorted {
                let data = &ICO_BYTES[entry.offset..entry.offset + entry.len];
                let decoded = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
                    decode_png(data)
                } else {
                    decode_dib(data)
                };
                if let Some((width, rgba)) = decoded {
                    return Some(DecodedIcon {
                        size: width,
                        rgba,
                    });
                }
            }
            None
        })
        .as_ref()
        .map(|d| DecodedIcon {
            size: d.size,
            rgba: d.rgba.clone(),
        })
}

/// Ridimensiona un'immagine RGBA quadrata a `size` px (interpolazione bilineare
/// con alpha premoltiplicato per evitare bordi scuri).
fn resize_rgba(src: &DecodedIcon, size: usize) -> Vec<u8> {
    if src.size == size {
        return src.rgba.clone();
    }
    let s = src.size;
    let mut out = vec![0u8; size * size * 4];
    let sample = |x: usize, y: usize| -> [f32; 4] {
        let i = (y.min(s - 1) * s + x.min(s - 1)) * 4;
        let a = src.rgba[i + 3] as f32 / 255.0;
        [
            src.rgba[i] as f32 * a,
            src.rgba[i + 1] as f32 * a,
            src.rgba[i + 2] as f32 * a,
            a,
        ]
    };
    for oy in 0..size {
        let fy = ((oy as f32 + 0.5) * s as f32 / size as f32 - 0.5).max(0.0);
        let y0 = fy.floor() as usize;
        let ty = fy - y0 as f32;
        for ox in 0..size {
            let fx = ((ox as f32 + 0.5) * s as f32 / size as f32 - 0.5).max(0.0);
            let x0 = fx.floor() as usize;
            let tx = fx - x0 as f32;
            let mut acc = [0.0f32; 4];
            for (dy, wy) in [(0usize, 1.0 - ty), (1usize, ty)] {
                for (dx, wx) in [(0usize, 1.0 - tx), (1usize, tx)] {
                    let p = sample(x0 + dx, y0 + dy);
                    let w = wx * wy;
                    for c in 0..4 {
                        acc[c] += p[c] * w;
                    }
                }
            }
            let a = acc[3].clamp(0.0, 1.0);
            let i = (oy * size + ox) * 4;
            if a > 0.0 {
                out[i] = (acc[0] / a).round().clamp(0.0, 255.0) as u8;
                out[i + 1] = (acc[1] / a).round().clamp(0.0, 255.0) as u8;
                out[i + 2] = (acc[2] / a).round().clamp(0.0, 255.0) as u8;
                out[i + 3] = (a * 255.0).round() as u8;
            }
        }
    }
    out
}

/// Pixel RGBA (non premoltiplicati, riga per riga dall'alto) dell'icona a `size` px.
pub fn icon_rgba(size: usize) -> Vec<u8> {
    assert!(size > 0, "dimensione icona non valida");
    let Some(src) = decode_embedded() else {
        // Ripiego: quadrato trasparente se l'icona incorporata non è valida.
        return vec![0u8; size * size * 4];
    };
    resize_rgba(&src, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_sizes_and_transparency() {
        for size in [16usize, 32, 64] {
            let px = icon_rgba(size);
            assert_eq!(px.len(), size * size * 4);
            // angolo trasparente
            assert_eq!(px[3], 0, "angolo non trasparente a {size}px");
            // centro opaco
            let center = ((size / 2) * size + size / 2) * 4;
            assert_eq!(px[center + 3], 255, "centro trasparente a {size}px");
        }
    }
}
