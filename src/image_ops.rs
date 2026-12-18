use image::{
    codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageFormat, Rgba, RgbaImage,
};
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;

use crate::watermark_ops::{apply_watermark, to_grayscale, WatermarkOptions};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Png,
    Jpeg,
    Webp,
    Bmp,
    Gif,
}

impl OutputFormat {
    pub fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "png" => Ok(Self::Png),
            "jpg" | "jpeg" => Ok(Self::Jpeg),
            "webp" => Ok(Self::Webp),
            "bmp" => Ok(Self::Bmp),
            "gif" => Ok(Self::Gif),
            other => Err(format!("Unsupported output format: {other}")),
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Bmp => "bmp",
            Self::Gif => "gif",
        }
    }

    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Bmp => "image/bmp",
            Self::Gif => "image/gif",
        }
    }

    fn to_image_format(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Jpeg => ImageFormat::Jpeg,
            Self::Webp => ImageFormat::WebP,
            Self::Bmp => ImageFormat::Bmp,
            Self::Gif => ImageFormat::Gif,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgRemoveMode {
    EdgeFlood,
    GlobalColor,
}

impl BgRemoveMode {
    pub fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "edge" | "flood" => Ok(Self::EdgeFlood),
            "global" | "all" => Ok(Self::GlobalColor),
            other => Err(format!("Unsupported remove-bg mode: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BgRemoveOptions {
    pub tolerance: u8,
    pub mode: BgRemoveMode,
    pub target_color: Option<[u8; 3]>,
    pub feather: u8,
    pub replace_color: Option<[u8; 3]>,
}

impl Default for BgRemoveOptions {
    fn default() -> Self {
        Self {
            tolerance: 32,
            mode: BgRemoveMode::EdgeFlood,
            target_color: None,
            feather: 2,
            replace_color: None,
        }
    }
}

pub fn parse_hex_color(s: &str) -> Result<Option<[u8; 3]>, String> {
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("auto")
        || trimmed.eq_ignore_ascii_case("transparent")
        || trimmed.eq_ignore_ascii_case("none")
    {
        return Ok(None);
    }
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 {
        return Err(format!("Format warna hex tidak valid: {trimmed}"));
    }
    let r = u8::from_str_radix(&hex[0..2], 16)
        .map_err(|_| format!("Format warna hex tidak valid: {trimmed}"))?;
    let g = u8::from_str_radix(&hex[2..4], 16)
        .map_err(|_| format!("Format warna hex tidak valid: {trimmed}"))?;
    let b = u8::from_str_radix(&hex[4..6], 16)
        .map_err(|_| format!("Format warna hex tidak valid: {trimmed}"))?;
    Ok(Some([r, g, b]))
}

#[derive(Debug, Clone)]
pub struct ProcessOptions {
    pub scale_percent: u32,
    pub remove_bg: bool,
    pub bg_options: BgRemoveOptions,
    pub jpeg_quality: u8,
    pub output_format: OutputFormat,
    pub grayscale: bool,
    pub watermark: Option<WatermarkOptions>,
}

pub struct ProcessResult {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    pub mime_type: &'static str,
    pub extension: &'static str,
}

pub fn process_image(input_bytes: &[u8], opts: ProcessOptions) -> Result<ProcessResult, String> {
    if opts.scale_percent == 0 || opts.scale_percent > 200 {
        return Err("Scale percentage must be between 1 and 200.".to_string());
    }
    if opts.jpeg_quality == 0 || opts.jpeg_quality > 100 {
        return Err("JPEG quality must be between 1 and 100.".to_string());
    }

    let mut img = image::load_from_memory(input_bytes)
        .map_err(|e| format!("Failed to decode image: {e}"))?;

    let original_width = img.width();
    let original_height = img.height();

    if opts.scale_percent != 100 {
        let new_w = ((original_width as u64 * opts.scale_percent as u64) / 100).max(1) as u32;
        let new_h = ((original_height as u64 * opts.scale_percent as u64) / 100).max(1) as u32;
        img = img.resize_exact(new_w, new_h, FilterType::Lanczos3);
    }

    if opts.remove_bg {
        img = remove_background_with_options(&img, opts.bg_options);
    }

    if opts.grayscale {
        img = to_grayscale(&img);
    }

    if let Some(wm) = opts.watermark.as_ref() {
        img = apply_watermark(&img, wm)?;
    }

    let width = img.width();
    let height = img.height();

    let encoded = encode_image(&img, opts.output_format, opts.jpeg_quality)?;

    Ok(ProcessResult {
        bytes: encoded,
        width,
        height,
        original_width,
        original_height,
        mime_type: opts.output_format.mime_type(),
        extension: opts.output_format.extension(),
    })
}

fn encode_image(img: &DynamicImage, format: OutputFormat, jpeg_quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    if format == OutputFormat::Jpeg {
        // Composite transparency onto white before encoding JPEG (no alpha support).
        let rgba = img.to_rgba8();
        let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
        for (x, y, p) in rgba.enumerate_pixels() {
            let a = p[3] as f32 / 255.0;
            let r = (p[0] as f32 * a + 255.0 * (1.0 - a)).round() as u8;
            let g = (p[1] as f32 * a + 255.0 * (1.0 - a)).round() as u8;
            let b = (p[2] as f32 * a + 255.0 * (1.0 - a)).round() as u8;
            rgb.put_pixel(x, y, image::Rgb([r, g, b]));
        }
        let encoder = JpegEncoder::new_with_quality(&mut out, jpeg_quality);
        DynamicImage::ImageRgb8(rgb)
            .write_with_encoder(encoder)
            .map_err(|e| format!("Failed to encode JPEG: {e}"))?;
    } else {
        img.write_to(&mut out, format.to_image_format())
            .map_err(|e| format!("Failed to encode image: {e}"))?;
    }
    Ok(out.into_inner())
}

#[allow(dead_code)]
pub fn remove_background(img: &DynamicImage, tolerance: u8) -> DynamicImage {
    remove_background_with_options(
        img,
        BgRemoveOptions {
            tolerance,
            ..BgRemoveOptions::default()
        },
    )
}

pub fn remove_background_with_options(img: &DynamicImage, opts: BgRemoveOptions) -> DynamicImage {
    let mut rgba: RgbaImage = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return DynamicImage::ImageRgba8(rgba);
    }

    let bg_ref = match opts.target_color {
        Some([r, g, b]) => [r as f32, g as f32, b as f32],
        None => estimate_border_color_robust(&rgba),
    };
    let tol = opts.tolerance.min(100) as f32;
    let max_dist = tol * 1.8 + 4.0;
    let soft_start = max_dist * 0.72;

    match opts.mode {
        BgRemoveMode::EdgeFlood => {
            let total = (w as usize) * (h as usize);
            let mut visited = vec![false; total];
            let mut queue = VecDeque::new();

            let enqueue_if_match =
                |x: u32, y: u32, q: &mut VecDeque<(u32, u32)>, vis: &mut [bool]| {
                    let idx = (y as usize) * (w as usize) + (x as usize);
                    if vis[idx] {
                        return;
                    }
                    let p = rgba.get_pixel(x, y);
                    if perceptual_distance(p, bg_ref) <= max_dist {
                        vis[idx] = true;
                        q.push_back((x, y));
                    }
                };

            for x in 0..w {
                enqueue_if_match(x, 0, &mut queue, &mut visited);
                if h > 1 {
                    enqueue_if_match(x, h - 1, &mut queue, &mut visited);
                }
            }
            for y in 1..h.saturating_sub(1) {
                enqueue_if_match(0, y, &mut queue, &mut visited);
                if w > 1 {
                    enqueue_if_match(w - 1, y, &mut queue, &mut visited);
                }
            }

            while let Some((x, y)) = queue.pop_front() {
                let p = *rgba.get_pixel(x, y);
                let dist = perceptual_distance(&p, bg_ref);
                let new_alpha = compute_soft_alpha(p[3], dist, soft_start, max_dist);
                rgba.put_pixel(x, y, Rgba([p[0], p[1], p[2], new_alpha]));

                let neighbors = [
                    (x.wrapping_sub(1), y, x > 0),
                    (x + 1, y, x + 1 < w),
                    (x, y.wrapping_sub(1), y > 0),
                    (x, y + 1, y + 1 < h),
                ];
                for (nx, ny, valid) in neighbors {
                    if valid {
                        let nidx = (ny as usize) * (w as usize) + (nx as usize);
                        if !visited[nidx] {
                            let np = rgba.get_pixel(nx, ny);
                            if perceptual_distance(np, bg_ref) <= max_dist {
                                visited[nidx] = true;
                                queue.push_back((nx, ny));
                            }
                        }
                    }
                }
            }
        }
        BgRemoveMode::GlobalColor => {
            for y in 0..h {
                for x in 0..w {
                    let p = *rgba.get_pixel(x, y);
                    let dist = perceptual_distance(&p, bg_ref);
                    if dist <= max_dist {
                        let new_alpha = compute_soft_alpha(p[3], dist, soft_start, max_dist);
                        rgba.put_pixel(x, y, Rgba([p[0], p[1], p[2], new_alpha]));
                    }
                }
            }
        }
    }

    if opts.feather > 0 {
        soften_edges(&mut rgba, bg_ref, opts.feather.min(10));
    }

    if let Some([br, bg, bb]) = opts.replace_color {
        composite_background(&mut rgba, [br, bg, bb]);
    }

    DynamicImage::ImageRgba8(rgba)
}

fn compute_soft_alpha(orig_alpha: u8, dist: f32, soft_start: f32, max_dist: f32) -> u8 {
    if dist <= soft_start {
        0
    } else {
        let t = ((dist - soft_start) / (max_dist - soft_start).max(0.001)).clamp(0.0, 1.0);
        ((orig_alpha as f32) * t).round() as u8
    }
}

fn soften_edges(rgba: &mut RgbaImage, bg_ref: [f32; 3], feather: u8) {
    let (w, h) = rgba.dimensions();
    if w < 3 || h < 3 {
        return;
    }

    let strength = (feather as f32 / 10.0).clamp(0.0, 1.0);
    let snapshot = rgba.clone();

    for y in 1..(h - 1) {
        for x in 1..(w - 1) {
            let p = *snapshot.get_pixel(x, y);
            let n_alphas = [
                snapshot.get_pixel(x - 1, y)[3],
                snapshot.get_pixel(x + 1, y)[3],
                snapshot.get_pixel(x, y - 1)[3],
                snapshot.get_pixel(x, y + 1)[3],
            ];
            let has_transparent_neighbor = n_alphas.iter().any(|&a| a < 200);
            let is_boundary = (p[3] > 0 && has_transparent_neighbor) || (p[3] > 0 && p[3] < 255);
            if !is_boundary {
                continue;
            }

            let avg_neighbor_alpha =
                n_alphas.iter().map(|&a| a as f32).sum::<f32>() / 4.0;
            let blended_alpha =
                ((p[3] as f32) * (1.0 - 0.55 * strength) + avg_neighbor_alpha * (0.55 * strength))
                    .round()
                    .clamp(0.0, 255.0) as u8;

            // Gentle color decontamination to reduce background halo along semi-transparent edges.
            let mut rgb = [p[0], p[1], p[2]];
            if blended_alpha > 0 && blended_alpha < 245 {
                let a = (blended_alpha as f32 / 255.0).max(0.25);
                let mix = 0.45 * strength;
                for i in 0..3 {
                    let decontam = ((p[i] as f32 - bg_ref[i] * (1.0 - a)) / a).clamp(0.0, 255.0);
                    rgb[i] = ((p[i] as f32) * (1.0 - mix) + decontam * mix).round() as u8;
                }
            }

            rgba.put_pixel(x, y, Rgba([rgb[0], rgb[1], rgb[2], blended_alpha]));
        }
    }
}

fn composite_background(rgba: &mut RgbaImage, bg: [u8; 3]) {
    for p in rgba.pixels_mut() {
        let a = p[3] as f32 / 255.0;
        let inv = 1.0 - a;
        let r = (p[0] as f32 * a + bg[0] as f32 * inv).round() as u8;
        let g = (p[1] as f32 * a + bg[1] as f32 * inv).round() as u8;
        let b = (p[2] as f32 * a + bg[2] as f32 * inv).round() as u8;
        *p = Rgba([r, g, b, 255]);
    }
}

fn estimate_border_color_robust(rgba: &RgbaImage) -> [f32; 3] {
    let (w, h) = rgba.dimensions();
    let step_x = (w / 24).max(1);
    let step_y = (h / 24).max(1);

    let mut samples: Vec<([u8; 3], u32)> = Vec::new();
    for x in (0..w).step_by(step_x as usize) {
        let p_top = rgba.get_pixel(x, 0);
        samples.push(([p_top[0], p_top[1], p_top[2]], 2));
        if h > 1 {
            let p_bot = rgba.get_pixel(x, h - 1);
            samples.push(([p_bot[0], p_bot[1], p_bot[2]], 1));
        }
    }
    for y in (0..h).step_by(step_y as usize) {
        let weight = if y < h / 2 { 2 } else { 1 };
        let p_left = rgba.get_pixel(0, y);
        samples.push(([p_left[0], p_left[1], p_left[2]], weight));
        if w > 1 {
            let p_right = rgba.get_pixel(w - 1, y);
            samples.push(([p_right[0], p_right[1], p_right[2]], weight));
        }
    }
    // Corners receive extra weight because subjects almost never touch corners.
    for &(cx, cy) in &[(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
        let p = rgba.get_pixel(cx, cy);
        samples.push(([p[0], p[1], p[2]], 4));
    }

    let mut buckets: HashMap<(u8, u8, u8), u32> = HashMap::new();
    for &(rgb, weight) in &samples {
        let key = (rgb[0] >> 4, rgb[1] >> 4, rgb[2] >> 4);
        *buckets.entry(key).or_insert(0) += weight;
    }

    let best_key = buckets
        .into_iter()
        .max_by_key(|&(_, count)| count)
        .map(|(k, _)| k)
        .unwrap_or((15, 15, 15));

    let mut sum = [0.0f64; 3];
    let mut weight_sum = 0.0f64;
    for &(rgb, weight) in &samples {
        let key = (rgb[0] >> 4, rgb[1] >> 4, rgb[2] >> 4);
        let diff = key.0.abs_diff(best_key.0)
            + key.1.abs_diff(best_key.1)
            + key.2.abs_diff(best_key.2);
        if diff <= 2 {
            let wf = weight as f64;
            sum[0] += (rgb[0] as f64) * wf;
            sum[1] += (rgb[1] as f64) * wf;
            sum[2] += (rgb[2] as f64) * wf;
            weight_sum += wf;
        }
    }

    if weight_sum > 0.0 {
        [
            (sum[0] / weight_sum) as f32,
            (sum[1] / weight_sum) as f32,
            (sum[2] / weight_sum) as f32,
        ]
    } else {
        [255.0, 255.0, 255.0]
    }
}

fn perceptual_distance(p: &Rgba<u8>, target: [f32; 3]) -> f32 {
    let r_mean = (p[0] as f32 + target[0]) * 0.5;
    let dr = p[0] as f32 - target[0];
    let dg = p[1] as f32 - target[1];
    let db = p[2] as f32 - target[2];
    let wr = 2.0 + r_mean / 256.0;
    let wg = 4.0;
    let wb = 2.0 + (255.0 - r_mean) / 256.0;
    ((wr * dr * dr + wg * dg * dg + wb * db * db) / 9.0).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png_with_subject() -> Vec<u8> {
        let mut img = RgbaImage::from_pixel(20, 20, Rgba([255, 255, 255, 255]));
        for y in 6..14 {
            for x in 6..14 {
                img.put_pixel(x, y, Rgba([20, 40, 200, 255]));
            }
        }
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    }

    #[test]
    fn test_resize_percentage_and_convert_webp_to_png() {
        let png = sample_png_with_subject();
        let webp_res = process_image(
            &png,
            ProcessOptions {
                scale_percent: 100,
                remove_bg: false,
                bg_options: BgRemoveOptions::default(),
                jpeg_quality: 85,
                output_format: OutputFormat::Webp,
                grayscale: false,
                watermark: None,
            },
        )
        .unwrap();
        assert_eq!((webp_res.width, webp_res.height), (20, 20));

        let resized_png = process_image(
            &webp_res.bytes,
            ProcessOptions {
                scale_percent: 50,
                remove_bg: false,
                bg_options: BgRemoveOptions::default(),
                jpeg_quality: 85,
                output_format: OutputFormat::Png,
                grayscale: false,
                watermark: None,
            },
        )
        .unwrap();
        assert_eq!((resized_png.width, resized_png.height), (10, 10));
        assert_eq!(resized_png.extension, "png");
    }

    #[test]
    fn test_remove_background_preserves_subject() {
        let png = sample_png_with_subject();
        let res = process_image(
            &png,
            ProcessOptions {
                scale_percent: 100,
                remove_bg: true,
                bg_options: BgRemoveOptions {
                    tolerance: 25,
                    feather: 0,
                    ..BgRemoveOptions::default()
                },
                jpeg_quality: 85,
                output_format: OutputFormat::Png,
                grayscale: false,
                watermark: None,
            },
        )
        .unwrap();

        let out = image::load_from_memory(&res.bytes).unwrap().to_rgba8();
        assert_eq!(out.get_pixel(0, 0)[3], 0, "border should be transparent");
        assert_eq!(out.get_pixel(10, 10)[3], 255, "center subject should stay opaque");
    }

    #[test]
    fn test_remove_background_global_mode_and_replace_color() {
        // White frame + blue ring + enclosed white hole in center
        let mut img = RgbaImage::from_pixel(24, 24, Rgba([255, 255, 255, 255]));
        for y in 5..19 {
            for x in 5..19 {
                img.put_pixel(x, y, Rgba([20, 40, 200, 255]));
            }
        }
        for y in 9..15 {
            for x in 9..15 {
                img.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();

        let res = process_image(
            &buf.into_inner(),
            ProcessOptions {
                scale_percent: 100,
                remove_bg: true,
                bg_options: BgRemoveOptions {
                    tolerance: 20,
                    mode: BgRemoveMode::GlobalColor,
                    target_color: Some([255, 255, 255]),
                    feather: 0,
                    replace_color: Some([219, 31, 38]), // Pas foto red
                },
                jpeg_quality: 85,
                output_format: OutputFormat::Png,
                grayscale: false,
                watermark: None,
            },
        )
        .unwrap();

        let out = image::load_from_memory(&res.bytes).unwrap().to_rgba8();
        assert_eq!(out.get_pixel(0, 0), &Rgba([219, 31, 38, 255]));
        assert_eq!(out.get_pixel(12, 12), &Rgba([219, 31, 38, 255]), "enclosed hole should be replaced too");
        assert_eq!(out.get_pixel(6, 6), &Rgba([20, 40, 200, 255]), "subject stays intact");
    }

    #[test]
    fn test_rejects_zero_scale() {
        let png = sample_png_with_subject();
        let err = process_image(
            &png,
            ProcessOptions {
                scale_percent: 0,
                remove_bg: false,
                bg_options: BgRemoveOptions::default(),
                jpeg_quality: 85,
                output_format: OutputFormat::Png,
                grayscale: false,
                watermark: None,
            },
        );
        assert!(err.is_err());
    }

    #[test]
    fn test_jpeg_quality_compression() {
        let png = sample_png_with_subject();
        let low_q = process_image(
            &png,
            ProcessOptions {
                scale_percent: 100,
                remove_bg: false,
                bg_options: BgRemoveOptions::default(),
                jpeg_quality: 10,
                output_format: OutputFormat::Jpeg,
                grayscale: false,
                watermark: None,
            },
        )
        .unwrap();
        let high_q = process_image(
            &png,
            ProcessOptions {
                scale_percent: 100,
                remove_bg: false,
                bg_options: BgRemoveOptions::default(),
                jpeg_quality: 95,
                output_format: OutputFormat::Jpeg,
                grayscale: false,
                watermark: None,
            },
        )
        .unwrap();
        assert!(low_q.bytes.len() <= high_q.bytes.len());
    }

    #[test]
    fn test_parse_hex_color_and_robust_border() {
        assert_eq!(parse_hex_color("auto").unwrap(), None);
        assert_eq!(parse_hex_color("transparent").unwrap(), None);
        assert_eq!(parse_hex_color("#db1f26").unwrap(), Some([219, 31, 38]));
        assert!(parse_hex_color("#12345").is_err());

        // Portrait-like image: white backdrop on top/left/right, dark shirt touching bottom edge
        let mut img = RgbaImage::from_pixel(32, 32, Rgba([245, 245, 245, 255]));
        for y in 16..32 {
            for x in 6..26 {
                img.put_pixel(x, y, Rgba([20, 20, 30, 255]));
            }
        }
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();

        let res = process_image(
            &buf.into_inner(),
            ProcessOptions {
                scale_percent: 100,
                remove_bg: true,
                bg_options: BgRemoveOptions {
                    tolerance: 25,
                    mode: BgRemoveMode::EdgeFlood,
                    target_color: None,
                    feather: 0,
                    replace_color: None,
                },
                jpeg_quality: 85,
                output_format: OutputFormat::Png,
                grayscale: false,
                watermark: None,
            },
        )
        .unwrap();

        let out = image::load_from_memory(&res.bytes).unwrap().to_rgba8();
        assert_eq!(out.get_pixel(0, 0)[3], 0, "backdrop corner should be removed");
        assert_eq!(out.get_pixel(16, 28)[3], 255, "dark subject touching bottom edge should remain opaque");
    }
}
