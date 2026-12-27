use flate2::{write::ZlibEncoder, Compression};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use std::fmt::Write as FmtWrite;
use std::io::{Cursor, Write};

pub const MAX_IMAGES: usize = 100;

const A4_W: f64 = 595.28;
const A4_H: f64 = 841.89;
const A4_MARGIN: f64 = 28.35; // 1 cm
const PX_TO_PT: f64 = 0.75; // 96 dpi
const MAX_PAGE_PT: f64 = 14_400.0; // PDF viewer page size limit
const REENCODE_JPEG_QUALITY: u8 = 92;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageLayout {
    /// A4 page, portrait or landscape following the image, image fitted inside a margin.
    A4,
    /// Page has the same proportions as the image, no margin.
    Fit,
}

impl PageLayout {
    pub fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "a4" => Ok(Self::A4),
            "fit" => Ok(Self::Fit),
            other => Err(format!("Ukuran halaman tidak didukung: {other}")),
        }
    }
}

#[derive(Debug)]
pub struct ImagePdfResult {
    pub bytes: Vec<u8>,
    pub page_count: usize,
}

struct PdfImage {
    width: u32,
    height: u32,
    color_space: &'static str,
    filter: &'static str,
    data: Vec<u8>,
    alpha: Option<Vec<u8>>,
}

/// Merges JPG/PNG images into one PDF, one image per page, in the given order.
pub fn images_to_pdf(images: &[&[u8]], layout: PageLayout) -> Result<ImagePdfResult, String> {
    if images.is_empty() {
        return Err("Tidak ada gambar untuk dijadikan PDF.".to_string());
    }
    if images.len() > MAX_IMAGES {
        return Err(format!("Maksimal {MAX_IMAGES} gambar per PDF."));
    }

    let mut prepared = Vec::with_capacity(images.len());
    for (idx, bytes) in images.iter().enumerate() {
        let img = prepare_image(bytes).map_err(|e| format!("Gambar ke-{}: {e}", idx + 1))?;
        prepared.push(img);
    }

    Ok(ImagePdfResult {
        bytes: assemble_pdf(&prepared, layout),
        page_count: prepared.len(),
    })
}

fn prepare_image(bytes: &[u8]) -> Result<PdfImage, String> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("gagal membaca file: {e}"))?;
    let format = reader.format();
    if !matches!(format, Some(ImageFormat::Jpeg) | Some(ImageFormat::Png)) {
        return Err("format tidak didukung, gunakan JPG, JPEG, atau PNG.".to_string());
    }

    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("file gambar rusak atau tidak valid: {e}"))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("file gambar rusak atau tidak valid: {e}"))?;

    if format == Some(ImageFormat::Jpeg) {
        // Embed the original JPEG bytes as-is when possible: no quality loss, small file.
        if orientation == Orientation::NoTransforms {
            if let Some(color_space) = jpeg_color_space(bytes) {
                return Ok(PdfImage {
                    width: img.width(),
                    height: img.height(),
                    color_space,
                    filter: "/DCTDecode",
                    data: bytes.to_vec(),
                    alpha: None,
                });
            }
        }
        img.apply_orientation(orientation);
        return encode_as_jpeg(&img);
    }

    img.apply_orientation(orientation);
    encode_as_flate(&img)
}

/// Returns the PDF color space for a baseline/progressive JPEG with 1 or 3 components.
/// CMYK and unusual JPEGs return None so they get re-encoded instead.
fn jpeg_color_space(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        let marker = bytes[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        let seg_len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        let is_sof = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_sof {
            // FF Cx | len(2) | precision(1) | height(2) | width(2) | components(1)
            return match bytes.get(i + 9) {
                Some(1) => Some("/DeviceGray"),
                Some(3) => Some("/DeviceRGB"),
                _ => None,
            };
        }
        i += 2 + seg_len;
    }
    None
}

fn encode_as_jpeg(img: &DynamicImage) -> Result<PdfImage, String> {
    let rgb = img.to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, REENCODE_JPEG_QUALITY)
        .encode_image(&rgb)
        .map_err(|e| format!("gagal memproses JPEG: {e}"))?;
    Ok(PdfImage {
        width: rgb.width(),
        height: rgb.height(),
        color_space: "/DeviceRGB",
        filter: "/DCTDecode",
        data: out,
        alpha: None,
    })
}

fn encode_as_flate(img: &DynamicImage) -> Result<PdfImage, String> {
    let rgba = img.to_rgba8();
    let pixel_count = (rgba.width() * rgba.height()) as usize;
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    let mut alpha = Vec::with_capacity(pixel_count);
    let mut has_alpha = false;
    for px in rgba.pixels() {
        rgb.extend_from_slice(&px.0[..3]);
        alpha.push(px.0[3]);
        has_alpha |= px.0[3] != 255;
    }

    Ok(PdfImage {
        width: rgba.width(),
        height: rgba.height(),
        color_space: "/DeviceRGB",
        filter: "/FlateDecode",
        data: zlib(&rgb)?,
        alpha: if has_alpha { Some(zlib(&alpha)?) } else { None },
    })
}

fn zlib(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data)
        .and_then(|_| enc.finish())
        .map_err(|e| format!("gagal mengompres gambar: {e}"))
}

/// Returns (page_w, page_h, draw_x, draw_y, draw_w, draw_h) in PDF points.
fn page_geometry(img: &PdfImage, layout: PageLayout) -> (f64, f64, f64, f64, f64, f64) {
    let (w, h) = (img.width as f64, img.height as f64);
    match layout {
        PageLayout::Fit => {
            let mut pw = w * PX_TO_PT;
            let mut ph = h * PX_TO_PT;
            let over = (pw.max(ph) / MAX_PAGE_PT).max(1.0);
            pw /= over;
            ph /= over;
            (pw, ph, 0.0, 0.0, pw, ph)
        }
        PageLayout::A4 => {
            let (pw, ph) = if w > h { (A4_H, A4_W) } else { (A4_W, A4_H) };
            let box_w = pw - 2.0 * A4_MARGIN;
            let box_h = ph - 2.0 * A4_MARGIN;
            let scale = (box_w / w).min(box_h / h);
            let (dw, dh) = (w * scale, h * scale);
            (pw, ph, (pw - dw) / 2.0, (ph - dh) / 2.0, dw, dh)
        }
    }
}

fn assemble_pdf(images: &[PdfImage], layout: PageLayout) -> Vec<u8> {
    // 1: Catalog, 2: Pages, then per image: Page, Contents, Image, optional SMask.
    let mut ids = Vec::with_capacity(images.len());
    let mut next_id = 3usize;
    for img in images {
        let smask = img.alpha.as_ref().map(|_| next_id + 3);
        ids.push((next_id, next_id + 1, next_id + 2, smask));
        next_id += if smask.is_some() { 4 } else { 3 };
    }

    let mut pdf = Vec::<u8>::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets = vec![0usize; next_id];

    offsets[1] = pdf.len();
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    offsets[2] = pdf.len();
    let mut kids = String::new();
    for (page_id, ..) in &ids {
        let _ = write!(kids, "{page_id} 0 R ");
    }
    let pages_obj = format!(
        "2 0 obj\n<< /Type /Pages /Kids [ {kids}] /Count {} >>\nendobj\n",
        images.len()
    );
    pdf.extend_from_slice(pages_obj.as_bytes());

    for (img, &(page_id, content_id, image_id, smask_id)) in images.iter().zip(&ids) {
        let (pw, ph, x, y, dw, dh) = page_geometry(img, layout);

        offsets[page_id] = pdf.len();
        let page_obj = format!(
            "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.2} {ph:.2}] /Resources << /XObject << /Im0 {image_id} 0 R >> >> /Contents {content_id} 0 R >>\nendobj\n"
        );
        pdf.extend_from_slice(page_obj.as_bytes());

        let stream = format!("q\n{dw:.2} 0 0 {dh:.2} {x:.2} {y:.2} cm\n/Im0 Do\nQ");
        offsets[content_id] = pdf.len();
        write_stream(&mut pdf, content_id, "", stream.as_bytes());

        let smask_ref = smask_id.map(|id| format!(" /SMask {id} 0 R")).unwrap_or_default();
        let image_dict = format!(
            "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace {} /BitsPerComponent 8 /Filter {}{smask_ref}",
            img.width, img.height, img.color_space, img.filter
        );
        offsets[image_id] = pdf.len();
        write_stream(&mut pdf, image_id, &image_dict, &img.data);

        if let (Some(id), Some(alpha)) = (smask_id, img.alpha.as_ref()) {
            let smask_dict = format!(
                "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode",
                img.width, img.height
            );
            offsets[id] = pdf.len();
            write_stream(&mut pdf, id, &smask_dict, alpha);
        }
    }

    let xref_offset = pdf.len();
    let mut tail = format!("xref\n0 {next_id}\n0000000000 65535 f \n");
    for off in &offsets[1..] {
        let _ = writeln!(tail, "{off:010} 00000 n ");
    }
    let _ = write!(
        tail,
        "trailer\n<< /Size {next_id} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
    );
    pdf.extend_from_slice(tail.as_bytes());
    pdf
}

fn write_stream(pdf: &mut Vec<u8>, id: usize, dict: &str, data: &[u8]) {
    let sep = if dict.is_empty() { "" } else { " " };
    let header = format!("{id} 0 obj\n<< {dict}{sep}/Length {} >>\nstream\n", data.len());
    pdf.extend_from_slice(header.as_bytes());
    pdf.extend_from_slice(data);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    fn png_bytes(w: u32, h: u32, alpha: u8) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, Rgba([200, 30, 30, alpha]));
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    fn jpeg_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = RgbImage::from_pixel(w, h, Rgb([10, 120, 200]));
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
            .unwrap();
        out
    }

    #[test]
    fn merges_jpg_and_png_into_one_pdf_in_order() {
        let jpg = jpeg_bytes(300, 200);
        let png = png_bytes(100, 400, 128);
        let res = images_to_pdf(&[&jpg, &png], PageLayout::A4).unwrap();
        assert_eq!(res.page_count, 2);

        let doc = lopdf::Document::load_mem(&res.bytes).expect("valid PDF");
        let pages = doc.get_pages();
        assert_eq!(pages.len(), 2);

        let media_box = |n: u32| {
            let page = doc.get_object(pages[&n]).unwrap().as_dict().unwrap();
            let mb = page.get(b"MediaBox").unwrap().as_array().unwrap();
            (mb[2].as_float().unwrap(), mb[3].as_float().unwrap())
        };
        // Landscape JPEG first, portrait PNG second.
        let (w1, h1) = media_box(1);
        let (w2, h2) = media_box(2);
        assert!(w1 > h1 && h2 > w2);

        // Original JPEG bytes are embedded unchanged.
        assert!(res.bytes.windows(jpg.len()).any(|w| w == jpg.as_slice()));
        assert!(String::from_utf8_lossy(&res.bytes).contains("/SMask"));
    }

    #[test]
    fn fit_layout_matches_image_proportions() {
        let png = png_bytes(400, 200, 255);
        let res = images_to_pdf(&[&png], PageLayout::Fit).unwrap();
        let text = String::from_utf8_lossy(&res.bytes);
        assert!(text.contains("/MediaBox [0 0 300.00 150.00]"));
        assert!(!text.contains("/SMask"));
    }

    #[test]
    fn rejects_empty_and_unsupported_input() {
        assert!(images_to_pdf(&[], PageLayout::A4).is_err());
        let err = images_to_pdf(&[b"bukan gambar".as_slice()], PageLayout::A4).unwrap_err();
        assert!(err.starts_with("Gambar ke-1"));
        assert!(PageLayout::from_str("letter").is_err());
    }
}
