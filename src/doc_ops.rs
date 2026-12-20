use calamine::{open_workbook_auto_from_rs, Data, Reader};
use lopdf::content::Content;
use lopdf::{Document, Encoding, Object};
use rust_xlsxwriter::{Color, Format, Workbook};
use std::collections::BTreeMap;
use std::fmt::Write as FmtWrite;
use std::io::Cursor;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfOrientation {
    Auto,
    Portrait,
    Landscape,
}

impl PdfOrientation {
    pub fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "portrait" => Ok(Self::Portrait),
            "landscape" => Ok(Self::Landscape),
            other => Err(format!("Orientasi PDF tidak didukung: {other}")),
        }
    }
}

pub struct SheetPreview {
    pub name: String,
    pub total_rows: usize,
    pub total_cols: usize,
    pub rows: Vec<Vec<String>>,
}

pub struct WordPreviewBlock {
    pub kind: String,
    pub text: String,
    pub rows: Vec<Vec<String>>,
}

pub struct WordPreview {
    pub total_paragraphs: usize,
    pub total_tables: usize,
    pub blocks: Vec<WordPreviewBlock>,
}

pub enum DocPreview {
    Sheet(SheetPreview),
    Word(WordPreview),
}

pub struct DocConvertResult {
    pub bytes: Vec<u8>,
    pub mime_type: &'static str,
    pub extension: &'static str,
    pub source_summary: String,
    pub output_summary: String,
    pub preview: Option<DocPreview>,
}

#[derive(Debug, Clone)]
pub(crate) struct TableCell {
    pub text: String,
    pub is_numeric: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SheetTable {
    pub name: String,
    pub rows: Vec<Vec<TableCell>>,
}

#[derive(Debug, Clone)]
struct TextSpan {
    x: f64,
    y: f64,
    text: String,
}

#[derive(Debug, Clone)]
pub(crate) struct RichTextSpan {
    pub x: f64,
    pub y: f64,
    pub font_size: f64,
    pub is_bold: bool,
    pub is_italic: bool,
    pub text: String,
}

pub fn pdf_to_xlsx(pdf_bytes: &[u8], merge_sheets: bool) -> Result<DocConvertResult, String> {
    let doc = Document::load_mem(pdf_bytes)
        .map_err(|e| format!("Gagal membaca file PDF (pastikan PDF valid dan tidak terkunci password): {e}"))?;

    let pages = doc.get_pages();
    if pages.is_empty() {
        return Err("File PDF tidak memiliki halaman.".to_string());
    }

    let total_pages = pages.len();
    let mut extracted_sheets: Vec<(String, Vec<Vec<String>>)> = Vec::new();

    for (idx, (&page_num, &page_id)) in pages.iter().enumerate() {
        let spans = extract_page_spans(&doc, page_id)?;
        let rows = spans_to_rows(spans);
        if !rows.is_empty() {
            let name = format!("Halaman {}", if page_num > 0 { page_num } else { (idx + 1) as u32 });
            extracted_sheets.push((name, rows));
        }
    }

    if extracted_sheets.is_empty() {
        return Err(
            "Tidak ada teks yang dapat diekstrak dari PDF ini (kemungkinan berupa PDF hasil scan/gambar)."
                .to_string(),
        );
    }

    let mut workbook = Workbook::new();
    let header_format = Format::new()
        .set_bold()
        .set_background_color(Color::RGB(0xE6F2F1))
        .set_font_color(Color::RGB(0x0F4C48));

    let mut preview_sheet: Option<SheetPreview> = None;
    let mut total_rows_written = 0usize;
    let sheet_count: usize;

    if merge_sheets {
        let mut combined_rows: Vec<Vec<String>> = Vec::new();
        for (idx, (_name, rows)) in extracted_sheets.into_iter().enumerate() {
            if idx > 0 && !combined_rows.is_empty() {
                combined_rows.push(Vec::new());
            }
            combined_rows.extend(rows);
        }
        let ws = workbook.add_worksheet();
        let _ = ws.set_name("PDF_Data");
        write_rows_to_worksheet(ws, &combined_rows, &header_format)?;
        ws.autofit();

        total_rows_written = combined_rows.len();
        sheet_count = 1;
        preview_sheet = Some(build_preview("PDF_Data", &combined_rows));
    } else {
        sheet_count = extracted_sheets.len();
        for (idx, (name, rows)) in extracted_sheets.into_iter().enumerate() {
            let ws = workbook.add_worksheet();
            let safe_name = sanitize_sheet_name(&name, idx + 1);
            let _ = ws.set_name(&safe_name);
            write_rows_to_worksheet(ws, &rows, &header_format)?;
            ws.autofit();

            total_rows_written += rows.len();
            if preview_sheet.is_none() {
                preview_sheet = Some(build_preview(&safe_name, &rows));
            }
        }
    }

    let bytes = workbook
        .save_to_buffer()
        .map_err(|e| format!("Gagal membuat file Excel: {e}"))?;

    Ok(DocConvertResult {
        bytes,
        mime_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        extension: "xlsx",
        source_summary: format!("{total_pages} halaman PDF"),
        output_summary: format!("{sheet_count} sheet, {total_rows_written} baris"),
        preview: preview_sheet.map(DocPreview::Sheet),
    })
}

pub fn excel_to_pdf(
    input_bytes: &[u8],
    file_name: &str,
    orientation: PdfOrientation,
) -> Result<DocConvertResult, String> {
    let tables = load_spreadsheet_tables(input_bytes, file_name)?;
    if tables.is_empty() {
        return Err("File Excel/CSV kosong, tidak ada data untuk dikonversi ke PDF.".to_string());
    }

    let total_sheets = tables.len();
    let total_rows: usize = tables.iter().map(|t| t.rows.len()).sum();
    let preview = tables.first().map(|t| {
        let raw_rows: Vec<Vec<String>> = t
            .rows
            .iter()
            .map(|r| r.iter().map(|c| c.text.clone()).collect())
            .collect();
        DocPreview::Sheet(build_preview(&t.name, &raw_rows))
    });

    let (pdf_bytes, page_count) = render_tables_to_pdf(&tables, orientation)?;

    Ok(DocConvertResult {
        bytes: pdf_bytes,
        mime_type: "application/pdf",
        extension: "pdf",
        source_summary: format!("{total_sheets} sheet, {total_rows} baris"),
        output_summary: format!("{page_count} halaman PDF"),
        preview,
    })
}

fn write_rows_to_worksheet(
    ws: &mut rust_xlsxwriter::Worksheet,
    rows: &[Vec<String>],
    header_format: &Format,
) -> Result<(), String> {
    for (r_idx, row) in rows.iter().enumerate() {
        let row_num = r_idx as u32;
        for (c_idx, cell) in row.iter().enumerate() {
            let col_num = c_idx as u16;
            let trimmed = cell.trim();
            if trimmed.is_empty() {
                continue;
            }
            if r_idx == 0 {
                ws.write_string_with_format(row_num, col_num, trimmed, header_format)
                    .map_err(|e| format!("Gagal menulis sel Excel: {e}"))?;
            } else if let Some(num) = parse_plain_number(trimmed) {
                ws.write_number(row_num, col_num, num)
                    .map_err(|e| format!("Gagal menulis angka Excel: {e}"))?;
            } else {
                ws.write_string(row_num, col_num, trimmed)
                    .map_err(|e| format!("Gagal menulis teks Excel: {e}"))?;
            }
        }
    }
    Ok(())
}

fn parse_plain_number(s: &str) -> Option<f64> {
    if s.is_empty() || s.len() > 20 {
        return None;
    }
    // Preserve codes with leading zeros like "00123" or "+62..."
    let unsigned = s.strip_prefix('-').unwrap_or(s);
    if s.starts_with('+') {
        return None;
    }
    if unsigned.starts_with('0') && unsigned.len() > 1 && !unsigned.starts_with("0.") {
        return None;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.' || c == '-')
    {
        return None;
    }
    let val = s.parse::<f64>().ok()?;
    if val.is_finite() {
        Some(val)
    } else {
        None
    }
}

fn sanitize_sheet_name(name: &str, fallback_idx: usize) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\'))
        .take(31)
        .collect();
    if cleaned.trim().is_empty() {
        format!("Sheet {fallback_idx}")
    } else {
        cleaned
    }
}

fn build_preview(name: &str, rows: &[Vec<String>]) -> SheetPreview {
    let total_rows = rows.len();
    let total_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let preview_rows = rows
        .iter()
        .take(15)
        .map(|r| r.iter().take(12).cloned().collect())
        .collect();
    SheetPreview {
        name: name.to_string(),
        total_rows,
        total_cols,
        rows: preview_rows,
    }
}

pub fn preview_to_json(preview: &DocPreview) -> String {
    match preview {
        DocPreview::Sheet(s) => {
            let mut out = String::from("{\"kind\":\"sheet\",\"name\":");
            push_json_str(&mut out, &s.name);
            let _ = write!(
                out,
                ",\"total_rows\":{},\"total_cols\":{},\"rows\":[",
                s.total_rows, s.total_cols
            );
            for (ri, row) in s.rows.iter().enumerate() {
                if ri > 0 {
                    out.push(',');
                }
                out.push('[');
                for (ci, cell) in row.iter().enumerate() {
                    if ci > 0 {
                        out.push(',');
                    }
                    push_json_str(&mut out, cell);
                }
                out.push(']');
            }
            out.push_str("]}");
            out
        }
        DocPreview::Word(w) => {
            let mut out = String::from("{\"kind\":\"word\"");
            let _ = write!(
                out,
                ",\"total_paragraphs\":{},\"total_tables\":{},\"blocks\":[",
                w.total_paragraphs, w.total_tables
            );
            for (bi, block) in w.blocks.iter().enumerate() {
                if bi > 0 {
                    out.push(',');
                }
                out.push_str("{\"kind\":");
                push_json_str(&mut out, &block.kind);
                out.push_str(",\"text\":");
                push_json_str(&mut out, &block.text);
                if !block.rows.is_empty() {
                    out.push_str(",\"rows\":[");
                    for (ri, row) in block.rows.iter().enumerate() {
                        if ri > 0 {
                            out.push(',');
                        }
                        out.push('[');
                        for (ci, cell) in row.iter().enumerate() {
                            if ci > 0 {
                                out.push(',');
                            }
                            push_json_str(&mut out, cell);
                        }
                        out.push(']');
                    }
                    out.push(']');
                }
                out.push('}');
            }
            out.push_str("]}");
            out
        }
    }
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars().take(160) {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
}

struct FontStyleInfo<'a> {
    encoding: Option<Encoding<'a>>,
    is_bold: bool,
    is_italic: bool,
}

fn extract_page_spans(doc: &Document, page_id: lopdf::ObjectId) -> Result<Vec<TextSpan>, String> {
    let rich = extract_page_rich_spans(doc, page_id)?;
    Ok(rich
        .into_iter()
        .map(|r| TextSpan {
            x: r.x,
            y: r.y,
            text: r.text,
        })
        .collect())
}

pub(crate) fn extract_page_rich_spans(
    doc: &Document,
    page_id: lopdf::ObjectId,
) -> Result<Vec<RichTextSpan>, String> {
    let fonts = doc.get_page_fonts(page_id).unwrap_or_default();
    let mut font_infos: BTreeMap<Vec<u8>, FontStyleInfo<'_>> = BTreeMap::new();
    for (name, font) in fonts {
        let encoding = font.get_font_encoding(doc).ok();
        let base_font = font
            .get(b"BaseFont")
            .ok()
            .and_then(|o| o.as_name().ok())
            .map(|n| String::from_utf8_lossy(n).to_ascii_lowercase())
            .unwrap_or_default();
        let is_bold = base_font.contains("bold")
            || base_font.contains("black")
            || base_font.contains("heavy")
            || base_font.contains("demi")
            || base_font.contains("semibold");
        let is_italic = base_font.contains("italic")
            || base_font.contains("oblique")
            || base_font.contains("slanted");
        font_infos.insert(
            name,
            FontStyleInfo {
                encoding,
                is_bold,
                is_italic,
            },
        );
    }

    let content_bytes = doc
        .get_page_content_with_limit(page_id, lopdf::DEFAULT_MAX_DECOMPRESSED_SIZE)
        .map_err(|e| format!("Gagal membaca konten halaman PDF: {e}"))?;
    let content = Content::decode(&content_bytes)
        .map_err(|e| format!("Gagal mengurai stream konten PDF: {e}"))?;

    let mut ctm_stack: Vec<[f64; 6]> = Vec::new();
    let mut ctm = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut tm = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut tlm = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut leading = 0.0f64;
    let mut font_size = 10.0f64;
    let mut current_font: Option<&FontStyleInfo<'_>> = None;
    let mut spans: Vec<RichTextSpan> = Vec::new();

    for op in &content.operations {
        match op.operator.as_str() {
            "q" => ctm_stack.push(ctm),
            "Q" => {
                if let Some(prev) = ctm_stack.pop() {
                    ctm = prev;
                }
            }
            "cm" if op.operands.len() >= 6 => {
                if let Some(m) = read_matrix(&op.operands) {
                    ctm = mul_matrix(m, ctm);
                }
            }
            "BT" => {
                tm = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
                tlm = tm;
            }
            "ET" => {}
            "Tf" => {
                if let Some(Ok(font_name)) = op.operands.first().map(|o| o.as_name()) {
                    current_font = font_infos.get(font_name);
                }
                if let Some(sz) = op.operands.get(1).and_then(obj_as_f64) {
                    if sz > 0.0 {
                        font_size = sz;
                    }
                }
            }
            "TL" => {
                if let Some(l) = op.operands.first().and_then(obj_as_f64) {
                    leading = l;
                }
            }
            "Tm" if op.operands.len() >= 6 => {
                if let Some(m) = read_matrix(&op.operands) {
                    tm = m;
                    tlm = m;
                }
            }
            "Td" if op.operands.len() >= 2 => {
                let tx = obj_as_f64(&op.operands[0]).unwrap_or(0.0);
                let ty = obj_as_f64(&op.operands[1]).unwrap_or(0.0);
                tlm = mul_matrix([1.0, 0.0, 0.0, 1.0, tx, ty], tlm);
                tm = tlm;
            }
            "TD" if op.operands.len() >= 2 => {
                let tx = obj_as_f64(&op.operands[0]).unwrap_or(0.0);
                let ty = obj_as_f64(&op.operands[1]).unwrap_or(0.0);
                leading = -ty;
                tlm = mul_matrix([1.0, 0.0, 0.0, 1.0, tx, ty], tlm);
                tm = tlm;
            }
            "T*" => {
                tlm = mul_matrix([1.0, 0.0, 0.0, 1.0, 0.0, -leading], tlm);
                tm = tlm;
            }
            "Tj" => {
                if let Some(Object::String(bytes, _)) = op.operands.first() {
                    let text = decode_pdf_bytes(current_font.and_then(|f| f.encoding.as_ref()), bytes);
                    let (is_bold, is_italic) = current_font
                        .map(|f| (f.is_bold, f.is_italic))
                        .unwrap_or((false, false));
                    push_rich_span(&mut spans, tm, ctm, font_size, is_bold, is_italic, &mut tm[4], text);
                }
            }
            "'" => {
                tlm = mul_matrix([1.0, 0.0, 0.0, 1.0, 0.0, -leading], tlm);
                tm = tlm;
                if let Some(Object::String(bytes, _)) = op.operands.first() {
                    let text = decode_pdf_bytes(current_font.and_then(|f| f.encoding.as_ref()), bytes);
                    let (is_bold, is_italic) = current_font
                        .map(|f| (f.is_bold, f.is_italic))
                        .unwrap_or((false, false));
                    push_rich_span(&mut spans, tm, ctm, font_size, is_bold, is_italic, &mut tm[4], text);
                }
            }
            "\"" if op.operands.len() >= 3 => {
                tlm = mul_matrix([1.0, 0.0, 0.0, 1.0, 0.0, -leading], tlm);
                tm = tlm;
                if let Object::String(bytes, _) = &op.operands[2] {
                    let text = decode_pdf_bytes(current_font.and_then(|f| f.encoding.as_ref()), bytes);
                    let (is_bold, is_italic) = current_font
                        .map(|f| (f.is_bold, f.is_italic))
                        .unwrap_or((false, false));
                    push_rich_span(&mut spans, tm, ctm, font_size, is_bold, is_italic, &mut tm[4], text);
                }
            }
            "TJ" => {
                if let Some(Object::Array(arr)) = op.operands.first() {
                    collect_tj_rich_spans(&mut spans, arr, current_font, &mut tm, ctm, font_size);
                }
            }
            _ => {}
        }
    }

    Ok(spans)
}

fn collect_tj_rich_spans(
    spans: &mut Vec<RichTextSpan>,
    arr: &[Object],
    font_info: Option<&FontStyleInfo<'_>>,
    tm: &mut [f64; 6],
    ctm: [f64; 6],
    font_size: f64,
) {
    let mut buf = String::new();
    let mut start_tm = *tm;
    let scale_x = (tm[0] * tm[0] + tm[1] * tm[1]).sqrt().max(0.1);
    let encoding = font_info.and_then(|f| f.encoding.as_ref());
    let (is_bold, is_italic) = font_info
        .map(|f| (f.is_bold, f.is_italic))
        .unwrap_or((false, false));

    for item in arr {
        match item {
            Object::String(bytes, _) => {
                if buf.is_empty() {
                    start_tm = *tm;
                }
                let decoded = decode_pdf_bytes(encoding, bytes);
                let char_len = decoded.chars().count() as f64;
                buf.push_str(&decoded);
                tm[4] += char_len * font_size * 0.48 * scale_x;
            }
            Object::Integer(n) => {
                let shift = -(*n as f64) / 1000.0 * font_size * scale_x;
                if *n <= -900 {
                    if !buf.trim().is_empty() {
                        let combined = mul_matrix(start_tm, ctm);
                        let eff_scale = (combined[0] * combined[0] + combined[1] * combined[1]).sqrt().max(0.1);
                        spans.push(RichTextSpan {
                            x: combined[4],
                            y: combined[5],
                            font_size: (font_size * eff_scale).clamp(4.0, 96.0),
                            is_bold,
                            is_italic,
                            text: buf.trim().to_string(),
                        });
                    }
                    buf.clear();
                    tm[4] += shift;
                    start_tm = *tm;
                } else {
                    if *n <= -120 && !buf.is_empty() && !buf.ends_with(' ') {
                        buf.push(' ');
                    }
                    tm[4] += shift;
                }
            }
            Object::Real(n) => {
                let nf = *n as f64;
                let shift = -nf / 1000.0 * font_size * scale_x;
                if nf <= -900.0 {
                    if !buf.trim().is_empty() {
                        let combined = mul_matrix(start_tm, ctm);
                        let eff_scale = (combined[0] * combined[0] + combined[1] * combined[1]).sqrt().max(0.1);
                        spans.push(RichTextSpan {
                            x: combined[4],
                            y: combined[5],
                            font_size: (font_size * eff_scale).clamp(4.0, 96.0),
                            is_bold,
                            is_italic,
                            text: buf.trim().to_string(),
                        });
                    }
                    buf.clear();
                    tm[4] += shift;
                    start_tm = *tm;
                } else {
                    if nf <= -120.0 && !buf.is_empty() && !buf.ends_with(' ') {
                        buf.push(' ');
                    }
                    tm[4] += shift;
                }
            }
            _ => {}
        }
    }

    if !buf.trim().is_empty() {
        let combined = mul_matrix(start_tm, ctm);
        let eff_scale = (combined[0] * combined[0] + combined[1] * combined[1]).sqrt().max(0.1);
        spans.push(RichTextSpan {
            x: combined[4],
            y: combined[5],
            font_size: (font_size * eff_scale).clamp(4.0, 96.0),
            is_bold,
            is_italic,
            text: buf.trim().to_string(),
        });
    }
}

fn push_rich_span(
    spans: &mut Vec<RichTextSpan>,
    tm: [f64; 6],
    ctm: [f64; 6],
    font_size: f64,
    is_bold: bool,
    is_italic: bool,
    tm_x: &mut f64,
    text: String,
) {
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        let combined = mul_matrix(tm, ctm);
        let eff_scale = (combined[0] * combined[0] + combined[1] * combined[1]).sqrt().max(0.1);
        spans.push(RichTextSpan {
            x: combined[4],
            y: combined[5],
            font_size: (font_size * eff_scale).clamp(4.0, 96.0),
            is_bold,
            is_italic,
            text: trimmed.to_string(),
        });
    }
    let scale_x = (tm[0] * tm[0] + tm[1] * tm[1]).sqrt().max(0.1);
    *tm_x += (text.chars().count() as f64) * font_size * 0.48 * scale_x;
}

fn decode_pdf_bytes(encoding: Option<&Encoding<'_>>, bytes: &[u8]) -> String {
    if let Some(enc) = encoding {
        let mut s = String::new();
        if enc.write_to_string(bytes, &mut s).is_ok() {
            return clean_extracted_text(&s);
        }
    }
    let lossy = String::from_utf8_lossy(bytes);
    clean_extracted_text(&lossy)
}

fn clean_extracted_text(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\u{00A0}' { ' ' } else { c })
        .filter(|c| !c.is_control() || *c == ' ')
        .collect()
}

fn obj_as_f64(obj: &Object) -> Option<f64> {
    match obj {
        Object::Real(v) => Some(*v as f64),
        Object::Integer(v) => Some(*v as f64),
        _ => None,
    }
}

fn read_matrix(operands: &[Object]) -> Option<[f64; 6]> {
    Some([
        obj_as_f64(operands.first()?)?,
        obj_as_f64(operands.get(1)?)?,
        obj_as_f64(operands.get(2)?)?,
        obj_as_f64(operands.get(3)?)?,
        obj_as_f64(operands.get(4)?)?,
        obj_as_f64(operands.get(5)?)?,
    ])
}

fn mul_matrix(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

fn spans_to_rows(mut spans: Vec<TextSpan>) -> Vec<Vec<String>> {
    if spans.is_empty() {
        return Vec::new();
    }

    // PDF Y increases upward: sort top-to-bottom, then left-to-right.
    spans.sort_by(|a, b| {
        b.y.partial_cmp(&a.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });

    // Cluster into horizontal lines by Y coordinate.
    let mut lines: Vec<Vec<TextSpan>> = Vec::new();
    let mut line_y: Vec<f64> = Vec::new();

    for span in spans {
        if let Some(last_y) = line_y.last_mut() {
            if (span.y - *last_y).abs() <= 3.5 {
                lines.last_mut().unwrap().push(span);
                continue;
            }
        }
        line_y.push(span.y);
        lines.push(vec![span]);
    }

    // Merge spans that sit right next to each other on the same line.
    let merged_lines: Vec<Vec<TextSpan>> = lines
        .into_iter()
        .map(|mut row| {
            row.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
            let mut merged: Vec<TextSpan> = Vec::new();
            for span in row {
                if let Some(prev) = merged.last_mut() {
                    let approx_prev_end = prev.x + (prev.text.chars().count() as f64) * 4.2;
                    let gap = span.x - approx_prev_end;
                    if gap < 6.0 && (span.x - prev.x) < 120.0 {
                        if gap > 1.0 && !prev.text.ends_with(' ') {
                            prev.text.push(' ');
                        }
                        prev.text.push_str(&span.text);
                        continue;
                    }
                }
                merged.push(span);
            }
            merged
        })
        .collect();

    // Discover consistent column anchors by clustering X positions.
    let mut xs: Vec<f64> = merged_lines
        .iter()
        .flat_map(|r| r.iter().map(|s| s.x))
        .collect();
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let mut col_anchors: Vec<f64> = Vec::new();
    for x in xs {
        if let Some(last) = col_anchors.last_mut() {
            if (x - *last).abs() <= 14.0 {
                continue;
            }
        }
        col_anchors.push(x);
    }

    let use_anchors = col_anchors.len() > 1 && col_anchors.len() <= 24;

    let mut rows: Vec<Vec<String>> = Vec::new();
    for line in merged_lines {
        if use_anchors {
            let mut row = vec![String::new(); col_anchors.len()];
            for span in line {
                let best_col = col_anchors
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| {
                        ((*a - span.x).abs())
                            .partial_cmp(&((*b - span.x).abs()))
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                if row[best_col].is_empty() {
                    row[best_col] = span.text;
                } else {
                    row[best_col].push(' ');
                    row[best_col].push_str(&span.text);
                }
            }
            while row.last().map(|s| s.is_empty()).unwrap_or(false) {
                row.pop();
            }
            if !row.is_empty() {
                rows.push(row);
            }
        } else {
            let row: Vec<String> = line
                .into_iter()
                .map(|s| s.text)
                .filter(|t| !t.is_empty())
                .collect();
            if !row.is_empty() {
                rows.push(row);
            }
        }
    }

    rows
}

fn load_spreadsheet_tables(bytes: &[u8], file_name: &str) -> Result<Vec<SheetTable>, String> {
    let lower = file_name.to_ascii_lowercase();
    let looks_like_csv = lower.ends_with(".csv")
        || (!bytes.starts_with(b"PK") && !bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]));

    if looks_like_csv {
        if let Ok(text) = std::str::from_utf8(bytes) {
            if lower.ends_with(".csv") || text.contains(',') || text.contains(';') || text.contains('\t') {
                let rows = parse_csv_rows(text);
                let trimmed = trim_empty_edges(rows);
                if trimmed.is_empty() {
                    return Ok(Vec::new());
                }
                return Ok(vec![SheetTable {
                    name: "CSV".to_string(),
                    rows: trimmed,
                }]);
            }
        }
    }

    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes))
        .map_err(|e| format!("Gagal membaca file Excel (.xlsx/.xls/.ods): {e}"))?;

    let mut tables = Vec::new();
    for (sheet_name, range) in workbook.worksheets() {
        let mut raw_rows: Vec<Vec<TableCell>> = Vec::with_capacity(range.height());
        for row in range.rows() {
            let cells: Vec<TableCell> = row.iter().map(format_calamine_cell).collect();
            raw_rows.push(cells);
        }
        let trimmed = trim_empty_edges(raw_rows);
        if !trimmed.is_empty() {
            tables.push(SheetTable {
                name: sheet_name,
                rows: trimmed,
            });
        }
    }

    Ok(tables)
}

fn format_calamine_cell(cell: &Data) -> TableCell {
    match cell {
        Data::Empty => TableCell {
            text: String::new(),
            is_numeric: false,
        },
        Data::Int(v) => TableCell {
            text: v.to_string(),
            is_numeric: true,
        },
        Data::Float(v) => {
            let text = if (v.fract()).abs() < 1e-9 && v.abs() < 1e15 {
                format!("{:.0}", v)
            } else {
                let s = format!("{v:.6}");
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            };
            TableCell {
                text,
                is_numeric: true,
            }
        }
        Data::String(s) => TableCell {
            text: s.trim().to_string(),
            is_numeric: false,
        },
        Data::Bool(b) => TableCell {
            text: if *b { "TRUE" } else { "FALSE" }.to_string(),
            is_numeric: false,
        },
        Data::DateTime(dt) => TableCell {
            text: dt.to_string(),
            is_numeric: false,
        },
        Data::DateTimeIso(s) | Data::DurationIso(s) => TableCell {
            text: s.clone(),
            is_numeric: false,
        },
        Data::Error(e) => TableCell {
            text: format!("#{e:?}"),
            is_numeric: false,
        },
    }
}

fn parse_csv_rows(text: &str) -> Vec<Vec<TableCell>> {
    let first_line = text.lines().next().unwrap_or("");
    let delimiter = if first_line.matches(';').count() > first_line.matches(',').count() {
        ';'
    } else if first_line.matches('\t').count() > first_line.matches(',').count() {
        '\t'
    } else {
        ','
    };

    let mut rows = Vec::new();
    let mut current_row = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    current_field.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                current_field.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == delimiter {
            let val = current_field.trim().to_string();
            let is_num = parse_plain_number(&val).is_some();
            current_row.push(TableCell {
                text: val,
                is_numeric: is_num,
            });
            current_field.clear();
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            let val = current_field.trim().to_string();
            let is_num = parse_plain_number(&val).is_some();
            current_row.push(TableCell {
                text: val,
                is_numeric: is_num,
            });
            current_field.clear();
            rows.push(current_row);
            current_row = Vec::new();
        } else {
            current_field.push(c);
        }
    }

    if !current_field.is_empty() || !current_row.is_empty() {
        let val = current_field.trim().to_string();
        let is_num = parse_plain_number(&val).is_some();
        current_row.push(TableCell {
            text: val,
            is_numeric: is_num,
        });
        rows.push(current_row);
    }

    rows
}

fn trim_empty_edges(mut rows: Vec<Vec<TableCell>>) -> Vec<Vec<TableCell>> {
    while rows
        .last()
        .map(|r| r.iter().all(|c| c.text.is_empty()))
        .unwrap_or(false)
    {
        rows.pop();
    }
    while rows
        .first()
        .map(|r| r.iter().all(|c| c.text.is_empty()))
        .unwrap_or(false)
    {
        rows.remove(0);
    }
    let max_non_empty_col = rows
        .iter()
        .filter_map(|r| r.iter().rposition(|c| !c.text.is_empty()).map(|i| i + 1))
        .max()
        .unwrap_or(0);

    if max_non_empty_col == 0 {
        return Vec::new();
    }
    for row in &mut rows {
        row.truncate(max_non_empty_col);
    }
    rows
}

pub(crate) struct PdfImageResource {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub jpeg_bytes: Vec<u8>,
}

pub(crate) struct PdfPageBuffer {
    pub width: f64,
    pub height: f64,
    pub stream: String,
    pub images: Vec<PdfImageResource>,
}

pub(crate) fn render_tables_to_pdf(
    tables: &[SheetTable],
    orientation: PdfOrientation,
) -> Result<(Vec<u8>, usize), String> {
    let margin = 36.0f64;
    let font_size = 8.5f64;
    let line_height = 11.5f64;
    let cell_pad_x = 5.0f64;
    let cell_pad_y = 4.0f64;

    let mut pages: Vec<PdfPageBuffer> = Vec::new();

    for table in tables {
        let col_count = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        if col_count == 0 {
            continue;
        }

        let is_landscape = match orientation {
            PdfOrientation::Landscape => true,
            PdfOrientation::Portrait => false,
            PdfOrientation::Auto => col_count > 6,
        };
        let (page_w, page_h) = if is_landscape {
            (841.89, 595.28)
        } else {
            (595.28, 841.89)
        };
        let usable_w = page_w - margin * 2.0;
        let col_widths = compute_col_widths(&table.rows, col_count, usable_w, font_size);

        let wrapped_rows: Vec<(Vec<Vec<String>>, f64)> = table
            .rows
            .iter()
            .map(|row| {
                let mut wrapped_cells = Vec::with_capacity(col_count);
                let mut max_lines = 1usize;
                for c in 0..col_count {
                    let text = row.get(c).map(|cell| cell.text.as_str()).unwrap_or("");
                    let avail = (col_widths[c] - cell_pad_x * 2.0).max(16.0);
                    let lines = wrap_text(text, avail, font_size);
                    max_lines = max_lines.max(lines.len());
                    wrapped_cells.push(lines);
                }
                let row_h = (max_lines as f64) * line_height + cell_pad_y * 2.0;
                (wrapped_cells, row_h)
            })
            .collect();

        let header_row = wrapped_rows.first();
        let mut cursor_y = start_sheet_page(&mut pages, page_w, page_h, margin, &table.name);

        for (r_idx, (wrapped_cells, row_h)) in wrapped_rows.iter().enumerate() {
            if cursor_y - row_h < margin + 20.0 {
                cursor_y = start_sheet_page(&mut pages, page_w, page_h, margin, &table.name);
                // Repeat header row on continuation pages
                if r_idx > 0 {
                    if let Some((hdr_cells, hdr_h)) = header_row {
                        draw_table_row(
                            &mut pages.last_mut().unwrap().stream,
                            margin,
                            cursor_y,
                            *hdr_h,
                            &col_widths,
                            hdr_cells,
                            table.rows.first(),
                            true,
                            false,
                            font_size,
                            line_height,
                            cell_pad_x,
                            cell_pad_y,
                        );
                        cursor_y -= *hdr_h;
                    }
                }
            }

            let is_header = r_idx == 0;
            let is_zebra = r_idx % 2 == 1;
            draw_table_row(
                &mut pages.last_mut().unwrap().stream,
                margin,
                cursor_y,
                *row_h,
                &col_widths,
                wrapped_cells,
                table.rows.get(r_idx),
                is_header,
                is_zebra,
                font_size,
                line_height,
                cell_pad_x,
                cell_pad_y,
            );
            cursor_y -= *row_h;
        }
    }

    if pages.is_empty() {
        return Err("Tidak ada data tabel yang dapat dirender ke PDF.".to_string());
    }

    let total_pages = pages.len();
    for (idx, page) in pages.iter_mut().enumerate() {
        let footer = format!("ImgKit | Halaman {} / {}", idx + 1, total_pages);
        let _ = writeln!(
            page.stream,
            "BT /F1 8 Tf 0.40 0.40 0.45 rg 36 18 Td ({}) Tj ET",
            escape_pdf_winansi(&footer)
        );
    }

    Ok((assemble_pdf_document(&pages), total_pages))
}

fn start_sheet_page(
    pages: &mut Vec<PdfPageBuffer>,
    page_w: f64,
    page_h: f64,
    margin: f64,
    sheet_name: &str,
) -> f64 {
    let mut stream = String::new();
    let title_y = page_h - margin - 4.0;
    let _ = writeln!(
        stream,
        "BT /F2 11.5 Tf 0.067 0.369 0.349 rg {margin:.2} {title_y:.2} Td ({}) Tj ET",
        escape_pdf_winansi(sheet_name)
    );
    let rule_y = title_y - 8.0;
    let right_x = page_w - margin;
    let _ = writeln!(
        stream,
        "0.067 0.369 0.349 RG 1 w {margin:.2} {rule_y:.2} m {right_x:.2} {rule_y:.2} l S"
    );
    pages.push(PdfPageBuffer {
        width: page_w,
        height: page_h,
        stream,
        images: Vec::new(),
    });
    rule_y - 10.0
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_table_row(
    stream: &mut String,
    start_x: f64,
    top_y: f64,
    row_h: f64,
    col_widths: &[f64],
    wrapped_cells: &[Vec<String>],
    raw_row: Option<&Vec<TableCell>>,
    is_header: bool,
    is_zebra: bool,
    font_size: f64,
    line_height: f64,
    pad_x: f64,
    pad_y: f64,
) {
    let total_w: f64 = col_widths.iter().sum();
    let bottom_y = top_y - row_h;

    if is_header {
        let _ = writeln!(
            stream,
            "0.90 0.95 0.94 rg {start_x:.2} {bottom_y:.2} {total_w:.2} {row_h:.2} re f"
        );
    } else if is_zebra {
        let _ = writeln!(
            stream,
            "0.97 0.97 0.97 rg {start_x:.2} {bottom_y:.2} {total_w:.2} {row_h:.2} re f"
        );
    }

    let _ = writeln!(
        stream,
        "0.78 0.80 0.82 RG 0.5 w {start_x:.2} {bottom_y:.2} {total_w:.2} {row_h:.2} re S"
    );

    let font_key = if is_header { "/F2" } else { "/F1" };
    let mut x = start_x;

    for (c_idx, &w) in col_widths.iter().enumerate() {
        if c_idx > 0 {
            let _ = writeln!(
                stream,
                "0.78 0.80 0.82 RG 0.5 w {x:.2} {bottom_y:.2} m {x:.2} {top_y:.2} l S"
            );
        }

        let is_num = !is_header
            && raw_row
                .and_then(|r| r.get(c_idx))
                .map(|c| c.is_numeric)
                .unwrap_or(false);

        if let Some(lines) = wrapped_cells.get(c_idx) {
            for (l_idx, line) in lines.iter().enumerate() {
                if line.is_empty() {
                    continue;
                }
                let text_y = top_y - pad_y - font_size - (l_idx as f64) * line_height + 1.5;
                let text_x = if is_num {
                    let approx_w = approx_text_width(line, font_size, is_header);
                    (x + w - pad_x - approx_w).max(x + pad_x)
                } else {
                    x + pad_x
                };
                let color = if is_header {
                    "0.06 0.30 0.28 rg"
                } else {
                    "0.10 0.10 0.12 rg"
                };
                let _ = writeln!(
                    stream,
                    "BT {font_key} {font_size:.2} Tf {color} {text_x:.2} {text_y:.2} Td ({}) Tj ET",
                    escape_pdf_winansi(line)
                );
            }
        }

        x += w;
    }
}

pub(crate) fn compute_col_widths(
    rows: &[Vec<TableCell>],
    col_count: usize,
    usable_w: f64,
    font_size: f64,
) -> Vec<f64> {
    let mut max_chars = vec![4usize; col_count];
    for row in rows.iter().take(200) {
        for (c, cell) in row.iter().enumerate() {
            let len = cell.text.chars().count().clamp(4, 36);
            if len > max_chars[c] {
                max_chars[c] = len;
            }
        }
    }
    let raw: Vec<f64> = max_chars
        .iter()
        .map(|&n| ((n as f64) * font_size * 0.56 + 12.0).clamp(32.0, 220.0))
        .collect();
    let sum: f64 = raw.iter().sum::<f64>().max(1.0);
    raw.into_iter().map(|w| w * usable_w / sum).collect()
}

pub(crate) fn wrap_text(text: &str, max_width: f64, font_size: f64) -> Vec<String> {
    if text.trim().is_empty() {
        return vec![String::new()];
    }
    let mut lines = Vec::new();
    for raw_line in text.lines() {
        let mut current = String::new();
        for word in raw_line.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if approx_text_width(&candidate, font_size, false) <= max_width {
                current = candidate;
            } else {
                if !current.is_empty() {
                    lines.push(current);
                }
                if approx_text_width(word, font_size, false) <= max_width {
                    current = word.to_string();
                } else {
                    // Hard-split very long tokens (URLs, IDs)
                    let mut chunk = String::new();
                    for ch in word.chars() {
                        chunk.push(ch);
                        if approx_text_width(&chunk, font_size, false) > max_width {
                            let last = chunk.pop().unwrap();
                            if !chunk.is_empty() {
                                lines.push(chunk);
                            }
                            chunk = last.to_string();
                        }
                    }
                    current = chunk;
                }
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub(crate) fn approx_text_width(text: &str, font_size: f64, bold: bool) -> f64 {
    let factor = if bold { 0.58 } else { 0.52 };
    (text.chars().count() as f64) * font_size * factor
}

pub(crate) fn escape_pdf_winansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let byte = match ch {
            '\u{20AC}' => Some(0x80), // Euro
            '\u{2018}' => Some(0x91),
            '\u{2019}' => Some(0x92),
            '\u{201C}' => Some(0x93),
            '\u{201D}' => Some(0x94),
            '\u{2022}' => Some(0x95), // Bullet
            '\u{2013}' => Some(0x96), // En dash
            '\u{2014}' => Some(0x97), // Em dash
            '\u{00A0}' => Some(0x20),
            c if (c as u32) <= 0xFF => Some(c as u8),
            _ => None,
        };
        match byte {
            Some(b'(') => out.push_str("\\("),
            Some(b')') => out.push_str("\\)"),
            Some(b'\\') => out.push_str("\\\\"),
            Some(b) if b >= 0x20 && b <= 0x7E => out.push(b as char),
            Some(b) => {
                let _ = write!(out, "\\{b:03o}");
            }
            None => out.push('?'),
        }
    }
    out
}

pub(crate) fn assemble_pdf_document(pages: &[PdfPageBuffer]) -> Vec<u8> {
    // Object layout:
    // 1: Catalog
    // 2: Pages
    // 3: Font /F1 (Helvetica)
    // 4: Font /F2 (Helvetica-Bold)
    // 5: Font /F3 (Helvetica-Oblique)
    // 6: Font /F4 (Helvetica-BoldOblique)
    // 7.. : per page: Page obj, Content stream obj, followed by optional Image XObjects
    let mut pdf = Vec::<u8>::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut next_id = 7usize;
    let mut page_obj_ids = Vec::with_capacity(pages.len());
    for page in pages {
        page_obj_ids.push(next_id);
        next_id += 2 + page.images.len();
    }

    let mut offsets = Vec::<usize>::with_capacity(next_id - 1);

    // 1: Catalog
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // 2: Pages
    offsets.push(pdf.len());
    let mut kids = String::new();
    for &page_obj_id in &page_obj_ids {
        let _ = write!(kids, "{page_obj_id} 0 R ");
    }
    let pages_obj = format!(
        "2 0 obj\n<< /Type /Pages /Kids [ {kids}] /Count {} >>\nendobj\n",
        pages.len()
    );
    pdf.extend_from_slice(pages_obj.as_bytes());

    // 3: Helvetica
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>\nendobj\n",
    );

    // 4: Helvetica-Bold
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>\nendobj\n",
    );

    // 5: Helvetica-Oblique
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Oblique /Encoding /WinAnsiEncoding >>\nendobj\n",
    );

    // 6: Helvetica-BoldOblique
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"6 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-BoldOblique /Encoding /WinAnsiEncoding >>\nendobj\n",
    );

    for (i, page) in pages.iter().enumerate() {
        let page_id = page_obj_ids[i];
        let content_id = page_id + 1;

        let mut xobject_res = String::new();
        if !page.images.is_empty() {
            xobject_res.push_str(" /XObject << ");
            for (j, img) in page.images.iter().enumerate() {
                let img_id = page_id + 2 + j;
                let _ = write!(xobject_res, "/{} {} 0 R ", img.name, img_id);
            }
            xobject_res.push_str(">>");
        }

        offsets.push(pdf.len());
        let page_obj = format!(
            "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.2} {:.2}] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R /F4 6 0 R >>{xobject_res} >> /Contents {content_id} 0 R >>\nendobj\n",
            page.width, page.height
        );
        pdf.extend_from_slice(page_obj.as_bytes());

        offsets.push(pdf.len());
        let stream_bytes = page.stream.as_bytes();
        let content_header = format!(
            "{content_id} 0 obj\n<< /Length {} >>\nstream\n",
            stream_bytes.len()
        );
        pdf.extend_from_slice(content_header.as_bytes());
        pdf.extend_from_slice(stream_bytes);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        for (j, img) in page.images.iter().enumerate() {
            let img_id = page_id + 2 + j;
            offsets.push(pdf.len());
            let img_header = format!(
                "{img_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                img.width,
                img.height,
                img.jpeg_bytes.len()
            );
            pdf.extend_from_slice(img_header.as_bytes());
            pdf.extend_from_slice(&img.jpeg_bytes);
            pdf.extend_from_slice(b"\nendstream\nendobj\n");
        }
    }

    let xref_offset = pdf.len();
    let total_objs = offsets.len() + 1;
    let xref_header = format!("xref\n0 {total_objs}\n0000000000 65535 f \n");
    pdf.extend_from_slice(xref_header.as_bytes());
    for off in offsets {
        let line = format!("{off:010} 00000 n \n");
        pdf.extend_from_slice(line.as_bytes());
    }
    let trailer = format!(
        "trailer\n<< /Size {total_objs} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
    );
    pdf.extend_from_slice(trailer.as_bytes());
    pdf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_csv_to_pdf_and_back_to_xlsx() {
        let csv = b"Produk,Qty,Harga\nKopi Arabika,3,45000\nTeh Hijau,10,18500\n";
        let pdf_res = excel_to_pdf(csv, "daftar.csv", PdfOrientation::Auto).unwrap();
        assert!(pdf_res.bytes.starts_with(b"%PDF-1.4"));
        assert_eq!(pdf_res.extension, "pdf");

        let xlsx_res = pdf_to_xlsx(&pdf_res.bytes, false).unwrap();
        assert!(xlsx_res.bytes.starts_with(b"PK"));
        assert_eq!(xlsx_res.extension, "xlsx");

        // Verify round-trip XLSX can be read back via calamine and turned into PDF again
        let pdf_roundtrip = excel_to_pdf(&xlsx_res.bytes, "roundtrip.xlsx", PdfOrientation::Portrait).unwrap();
        assert!(pdf_roundtrip.bytes.starts_with(b"%PDF-1.4"));
        let preview = xlsx_res.preview.unwrap();
        let flat: String = match preview {
            DocPreview::Sheet(s) => s
                .rows
                .iter()
                .flat_map(|r| r.iter())
                .cloned()
                .collect::<Vec<_>>()
                .join(" "),
            DocPreview::Word(_) => panic!("expected sheet preview"),
        };
        assert!(flat.contains("Produk"));
        assert!(flat.contains("Kopi Arabika"));
        assert!(flat.contains("45000"));
    }

    #[test]
    fn test_xlsx_to_pdf_multi_sheet() {
        let mut wb = Workbook::new();
        let ws1 = wb.add_worksheet();
        let _ = ws1.set_name("Penjualan");
        ws1.write_string(0, 0, "Bulan").unwrap();
        ws1.write_string(0, 1, "Total").unwrap();
        ws1.write_string(1, 0, "Januari").unwrap();
        ws1.write_number(1, 1, 1500000.0).unwrap();

        let ws2 = wb.add_worksheet();
        let _ = ws2.set_name("Catatan");
        ws2.write_string(0, 0, "Info").unwrap();
        ws2.write_string(1, 0, "Laporan kuartal pertama").unwrap();

        let xlsx_bytes = wb.save_to_buffer().unwrap();
        let pdf = excel_to_pdf(&xlsx_bytes, "laporan.xlsx", PdfOrientation::Landscape).unwrap();
        assert!(pdf.bytes.starts_with(b"%PDF-1.4"));
        assert!(pdf.source_summary.contains("2 sheet"));
    }

    #[test]
    fn test_empty_spreadsheet_rejected() {
        let mut wb = Workbook::new();
        wb.add_worksheet();
        let empty_xlsx = wb.save_to_buffer().unwrap();
        let err = excel_to_pdf(&empty_xlsx, "kosong.xlsx", PdfOrientation::Auto);
        assert!(err.is_err());
    }
}
