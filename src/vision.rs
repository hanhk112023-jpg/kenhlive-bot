use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::imageops::FilterType;
use image::{GenericImageView, ImageEncoder};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedImage {
    pub label: String,
    pub data_url: String,
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Giải mã Base64 chuẩn RFC 4648 (bỏ qua khoảng trắng ASCII).
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = b64_val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = b64_val(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return None;
        }
    }
    Some(out)
}

/// Tách ảnh lớn thành ảnh toàn cảnh + 4 ảnh phóng to theo lưới 2×2 chồng lấn để model đọc rõ chữ nhỏ.
/// Nếu ảnh nhỏ (< 500px) hoặc giải mã lỗi thì trả về chỉ 1 ảnh gốc.
pub fn prepare_vision_images_from_data_url(data_url: &str) -> Vec<PreparedImage> {
    let mut out =
        vec![PreparedImage { label: "Ảnh gốc toàn cảnh:".to_string(), data_url: data_url.to_string() }];
    let Some(payload) = data_url.strip_prefix("data:").and_then(|s| s.split_once(";base64,")).map(|(_, b64)| b64)
    else {
        return out;
    };
    let Some(bytes) = base64_decode(payload) else {
        return out;
    };
    let Ok(img) = image::load_from_memory(&bytes) else {
        return out;
    };

    let (w, h) = img.dimensions();
    if w < 500 && h < 500 {
        return out;
    }

    let xs: [(f32, f32); 2] = [(0.0, 0.58), (0.42, 1.0)];
    let ys: [(f32, f32); 2] = [(0.0, 0.56), (0.44, 1.0)];

    for (r_idx, &(y0, y1)) in ys.iter().enumerate() {
        for (c_idx, &(x0, x1)) in xs.iter().enumerate() {
            let px = ((w as f32 * x0).floor() as u32).min(w.saturating_sub(1));
            let py = ((h as f32 * y0).floor() as u32).min(h.saturating_sub(1));
            let x_end = ((w as f32 * x1).ceil() as u32).clamp(px + 1, w);
            let y_end = ((h as f32 * y1).ceil() as u32).clamp(py + 1, h);
            let cw = x_end - px;
            let ch = y_end - py;

            let mut tile = img.crop_imm(px, py, cw, ch);
            if cw < 1000 && ch < 1000 {
                let mut nw = cw.saturating_mul(2);
                let mut nh = ch.saturating_mul(2);
                let max_dim = nw.max(nh);
                if max_dim > 1400 {
                    let ratio = 1400.0 / max_dim as f32;
                    nw = ((nw as f32 * ratio).round() as u32).max(1);
                    nh = ((nh as f32 * ratio).round() as u32).max(1);
                }
                tile = tile.resize(nw, nh, FilterType::Lanczos3);
            }
            tile = tile.unsharpen(1.2, 1);
            let rgb = tile.to_rgb8();
            let mut png_bytes = Vec::new();
            let encoder = PngEncoder::new_with_quality(&mut png_bytes, CompressionType::Fast, PngFilterType::Sub);
            if encoder.write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8).is_ok() {
                out.push(PreparedImage {
                    label: format!("Phóng to vùng ({}/2, {}/2):", r_idx + 1, c_idx + 1),
                    data_url: format!("data:image/png;base64,{}", crate::llm::base64_encode(&png_bytes)),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn encode_rgb_png(w: u32, h: u32) -> String {
        let mut img = RgbImage::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = Rgb([(x % 255) as u8, (y % 255) as u8, 128]);
        }
        let mut buf = Vec::new();
        PngEncoder::new_with_quality(&mut buf, CompressionType::Fast, PngFilterType::Sub)
            .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgb8)
            .unwrap();
        format!("data:image/png;base64,{}", crate::llm::base64_encode(&buf))
    }

    #[test]
    fn small_image_is_not_tiled() {
        let url = encode_rgb_png(64, 64);
        let prepared = prepare_vision_images_from_data_url(&url);
        assert_eq!(prepared.len(), 1);
        assert_eq!(prepared[0].data_url, url);
    }

    #[test]
    fn large_image_produces_full_plus_four_tiles() {
        let url = encode_rgb_png(1024, 473);
        let prepared = prepare_vision_images_from_data_url(&url);
        assert_eq!(prepared.len(), 5);
        assert_eq!(prepared[0].label, "Ảnh gốc toàn cảnh:");
        assert_eq!(prepared[1].label, "Phóng to vùng (1/2, 1/2):");
        assert_eq!(prepared[4].label, "Phóng to vùng (2/2, 2/2):");
        assert!(prepared[1].data_url.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn malformed_data_url_falls_back_safely() {
        let bad = "data:image/png;base64,not-valid-base64!!!";
        let prepared = prepare_vision_images_from_data_url(bad);
        assert_eq!(prepared.len(), 1);
        assert_eq!(prepared[0].data_url, bad);
    }
}
