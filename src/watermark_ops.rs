use image::{DynamicImage, RgbaImage};

const GLYPH_W: u32 = 5;
const GLYPH_H: u32 = 7;
const ADVANCE: u32 = GLYPH_W + 1;
pub const MAX_TEXT_CHARS: usize = 40;
const ANGLE_DEG: f32 = 30.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatermarkLayout {
    Tile,
    Center,
}

impl WatermarkLayout {
    pub fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "tile" => Ok(Self::Tile),
            "center" => Ok(Self::Center),
            other => Err(format!("Layout watermark tidak dikenal: {other}")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct WatermarkOptions {
    pub text: String,
    pub opacity_percent: u8,
    pub size_percent: u8,
    pub layout: WatermarkLayout,
}

pub fn to_grayscale(img: &DynamicImage) -> DynamicImage {
    let mut rgba = img.to_rgba8();
    for p in rgba.pixels_mut() {
        let luma = (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32).round() as u8;
        p[0] = luma;
        p[1] = luma;
        p[2] = luma;
    }
    DynamicImage::ImageRgba8(rgba)
}

pub fn apply_watermark(img: &DynamicImage, opts: &WatermarkOptions) -> Result<DynamicImage, String> {
    if opts.opacity_percent == 0 || opts.opacity_percent > 100 {
        return Err("Opasitas watermark harus 1 sampai 100.".to_string());
    }
    if opts.size_percent == 0 || opts.size_percent > 50 {
        return Err("Ukuran watermark harus 1 sampai 50.".to_string());
    }
    let cells = text_cells(&opts.text);
    if cells.is_empty() {
        return Err("Teks watermark tidak boleh kosong.".to_string());
    }

    let mut rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    let text_cols = cells.len() as u32 * ADVANCE - 1;

    let wanted = ((w.min(h) as f32 * opts.size_percent as f32 / 100.0) / GLYPH_H as f32).round();
    let max_fit = ((w as f32 * 0.9) / text_cols as f32).floor();
    let scale = wanted.min(max_fit).max(1.0) as u32;

    let layout = Layout {
        scale,
        text_w: (text_cols * scale) as f32,
        text_h: (GLYPH_H * scale) as f32,
        tile: opts.layout == WatermarkLayout::Tile,
    };
    draw(&mut rgba, &cells, &layout, opts.opacity_percent as f32 / 100.0);
    Ok(DynamicImage::ImageRgba8(rgba))
}

struct Layout {
    scale: u32,
    text_w: f32,
    text_h: f32,
    tile: bool,
}

fn draw(rgba: &mut RgbaImage, cells: &[[u8; 7]], l: &Layout, alpha: f32) {
    let (w, h) = (rgba.width() as f32, rgba.height() as f32);
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (sin, cos) = ANGLE_DEG.to_radians().sin_cos();
    let shadow = l.scale as f32;

    for (x, y, p) in rgba.enumerate_pixels_mut() {
        let dx = x as f32 - cx;
        let dy = y as f32 - cy;
        let u = dx * cos + dy * sin;
        let v = -dx * sin + dy * cos;

        let (target, strength) = if hit(cells, l, u, v) {
            (255.0, alpha)
        } else if hit(cells, l, u - shadow, v - shadow) {
            (0.0, alpha * 0.8)
        } else {
            continue;
        };
        for c in 0..3 {
            p[c] = (p[c] as f32 * (1.0 - strength) + target * strength).round() as u8;
        }
        p[3] = p[3].max((strength * 255.0).round() as u8);
    }
}

/// Whether the rotated-space point (u, v) lies on a lit glyph cell.
fn hit(cells: &[[u8; 7]], l: &Layout, u: f32, v: f32) -> bool {
    let (tu, tv) = if l.tile {
        let tile_w = l.text_w + l.text_h * 2.0;
        let tile_h = l.text_h * 4.0;
        let row = (v / tile_h).floor();
        let shift = if (row as i64).rem_euclid(2) == 1 { tile_w / 2.0 } else { 0.0 };
        ((u + shift).rem_euclid(tile_w), v.rem_euclid(tile_h))
    } else {
        (u + l.text_w / 2.0, v + l.text_h / 2.0)
    };
    if tu < 0.0 || tv < 0.0 || tu >= l.text_w || tv >= l.text_h {
        return false;
    }
    let col = (tu / l.scale as f32) as u32;
    let row = (tv / l.scale as f32) as u32;
    let (ch, gx) = ((col / ADVANCE) as usize, col % ADVANCE);
    if gx >= GLYPH_W {
        return false;
    }
    cells
        .get(ch)
        .map_or(false, |g| g[row as usize] >> (GLYPH_W - 1 - gx) & 1 == 1)
}

fn text_cells(text: &str) -> Vec<[u8; 7]> {
    text.trim().chars().take(MAX_TEXT_CHARS).map(glyph).collect()
}

fn glyph(c: char) -> [u8; 7] {
    match c.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        ' ' => [0; 7],
        '.' => [0, 0, 0, 0, 0, 0b00110, 0b00110],
        ',' => [0, 0, 0, 0, 0b00110, 0b00100, 0b01000],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 0b11111],
        ':' => [0, 0b00110, 0b00110, 0, 0b00110, 0b00110, 0],
        '/' => [0b00001, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b10000],
        '@' => [0b01110, 0b10001, 0b10111, 0b10101, 0b10110, 0b10000, 0b01110],
        '&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        _ => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b00000, 0b00100],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray_square(n: u32, v: u8) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(n, n, image::Rgba([v, v, v, 255])))
    }

    fn opts(layout: WatermarkLayout) -> WatermarkOptions {
        WatermarkOptions { text: "Hak Cipta".into(), opacity_percent: 60, size_percent: 8, layout }
    }

    #[test]
    fn grayscale_makes_channels_equal_and_keeps_alpha() {
        let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(2, 2, image::Rgba([200, 30, 90, 128])));
        let out = to_grayscale(&img).to_rgba8();
        let p = out.get_pixel(0, 0);
        assert!(p[0] == p[1] && p[1] == p[2]);
        assert_eq!(p[3], 128);
    }

    #[test]
    fn watermark_changes_pixels_for_both_layouts() {
        for layout in [WatermarkLayout::Tile, WatermarkLayout::Center] {
            let img = gray_square(300, 128);
            let out = apply_watermark(&img, &opts(layout)).unwrap();
            assert_ne!(out.to_rgba8().into_raw(), img.to_rgba8().into_raw(), "{layout:?}");
        }
    }

    #[test]
    fn tile_covers_more_area_than_center() {
        let img = gray_square(300, 128);
        let count = |l| {
            let out = apply_watermark(&img, &opts(l)).unwrap().to_rgba8();
            out.pixels().filter(|p| p[0] != 128).count()
        };
        assert!(count(WatermarkLayout::Tile) > count(WatermarkLayout::Center));
    }

    #[test]
    fn rejects_empty_text_and_bad_ranges() {
        let img = gray_square(50, 128);
        let mut o = opts(WatermarkLayout::Tile);
        o.text = "   ".into();
        assert!(apply_watermark(&img, &o).is_err());
        let mut o = opts(WatermarkLayout::Tile);
        o.opacity_percent = 0;
        assert!(apply_watermark(&img, &o).is_err());
    }
}
