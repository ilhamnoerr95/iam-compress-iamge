use image::{
    imageops::FilterType, DynamicImage, ImageFormat, Rgba, RgbaImage,
};
use std::collections::VecDeque;
use std::io::Cursor;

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

#[derive(Debug, Clone, Copy)]
pub struct ProcessOptions {
    pub scale_percent: u32,
    pub remove_bg: bool,
    pub bg_tolerance: u8,
    pub output_format: OutputFormat,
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
        img = remove_background(&img, opts.bg_tolerance);
    }

    let width = img.width();
    let height = img.height();

    let encoded = encode_image(&img, opts.output_format)?;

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

fn encode_image(img: &DynamicImage, format: OutputFormat) -> Result<Vec<u8>, String> {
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
        DynamicImage::ImageRgb8(rgb)
            .write_to(&mut out, ImageFormat::Jpeg)
            .map_err(|e| format!("Failed to encode JPEG: {e}"))?;
    } else {
        img.write_to(&mut out, format.to_image_format())
            .map_err(|e| format!("Failed to encode image: {e}"))?;
    }
    Ok(out.into_inner())
}

// shortcut: edge-seeded flood-fill + color distance; upgrade to an ONNX segmentation model (e.g. RMBG-1.4) for complex/busy backgrounds
pub fn remove_background(img: &DynamicImage, tolerance: u8) -> DynamicImage {
    let mut rgba: RgbaImage = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return DynamicImage::ImageRgba8(rgba);
    }

    let bg_ref = estimate_border_color(&rgba);
    let max_dist = (tolerance as f32) * 2.5 + 4.0;
    let soft_start = max_dist * 0.72;

    let total = (w as usize) * (h as usize);
    let mut visited = vec![false; total];
    let mut queue = VecDeque::new();

    let mut enqueue_if_match = |x: u32, y: u32, q: &mut VecDeque<(u32, u32)>, vis: &mut [bool]| {
        let idx = (y as usize) * (w as usize) + (x as usize);
        if vis[idx] {
            return;
        }
        let p = rgba.get_pixel(x, y);
        if color_distance(p, bg_ref) <= max_dist {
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
        let dist = color_distance(&p, bg_ref);
        let new_alpha = if dist <= soft_start {
            0
        } else {
            let t = ((dist - soft_start) / (max_dist - soft_start)).clamp(0.0, 1.0);
            ((p[3] as f32) * t).round() as u8
        };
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
                    if color_distance(np, bg_ref) <= max_dist {
                        visited[nidx] = true;
                        queue.push_back((nx, ny));
                    }
                }
            }
        }
    }

    DynamicImage::ImageRgba8(rgba)
}

fn estimate_border_color(rgba: &RgbaImage) -> [f32; 3] {
    let (w, h) = rgba.dimensions();
    let mut sum = [0u64; 3];
    let mut count = 0u64;

    let step_x = (w / 16).max(1);
    let step_y = (h / 16).max(1);

    for x in (0..w).step_by(step_x as usize) {
        for &y in &[0, h - 1] {
            let p = rgba.get_pixel(x, y);
            sum[0] += p[0] as u64;
            sum[1] += p[1] as u64;
            sum[2] += p[2] as u64;
            count += 1;
        }
    }
    for y in (0..h).step_by(step_y as usize) {
        for &x in &[0, w - 1] {
            let p = rgba.get_pixel(x, y);
            sum[0] += p[0] as u64;
            sum[1] += p[1] as u64;
            sum[2] += p[2] as u64;
            count += 1;
        }
    }

    let c = count.max(1) as f32;
    [sum[0] as f32 / c, sum[1] as f32 / c, sum[2] as f32 / c]
}

fn color_distance(p: &Rgba<u8>, target: [f32; 3]) -> f32 {
    let dr = p[0] as f32 - target[0];
    let dg = p[1] as f32 - target[1];
    let db = p[2] as f32 - target[2];
    (dr * dr + dg * dg + db * db).sqrt()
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
                bg_tolerance: 30,
                output_format: OutputFormat::Webp,
            },
        )
        .unwrap();
        assert_eq!((webp_res.width, webp_res.height), (20, 20));

        let resized_png = process_image(
            &webp_res.bytes,
            ProcessOptions {
                scale_percent: 50,
                remove_bg: false,
                bg_tolerance: 30,
                output_format: OutputFormat::Png,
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
                bg_tolerance: 25,
                output_format: OutputFormat::Png,
            },
        )
        .unwrap();

        let out = image::load_from_memory(&res.bytes).unwrap().to_rgba8();
        assert_eq!(out.get_pixel(0, 0)[3], 0, "border should be transparent");
        assert_eq!(out.get_pixel(10, 10)[3], 255, "center subject should stay opaque");
    }

    #[test]
    fn test_rejects_zero_scale() {
        let png = sample_png_with_subject();
        let err = process_image(
            &png,
            ProcessOptions {
                scale_percent: 0,
                remove_bg: false,
                bg_tolerance: 30,
                output_format: OutputFormat::Png,
            },
        );
        assert!(err.is_err());
    }
}
