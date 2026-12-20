use crate::doc_ops::{
    approx_text_width, assemble_pdf_document, compute_col_widths, draw_table_row,
    escape_pdf_winansi, extract_page_rich_spans, wrap_text, DocConvertResult, DocPreview,
    PdfImageResource, PdfOrientation, PdfPageBuffer, RichTextSpan, TableCell, WordPreview,
    WordPreviewBlock,
};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GenericImageView, Rgb, RgbImage};
use lopdf::Document;
use quick_xml::escape::{resolve_xml_entity, unescape};
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::Reader;
use std::collections::HashMap;
use std::fmt::Write as FmtWrite;
use std::io::{Cursor, Read, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const A4_PORTRAIT_W: f64 = 595.28;
const A4_PORTRAIT_H: f64 = 841.89;
const A4_LANDSCAPE_W: f64 = 841.89;
const A4_LANDSCAPE_H: f64 = 595.28;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextAlign {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParagraphKind {
    Normal,
    Title,
    Subtitle,
    Heading1,
    Heading2,
    Heading3,
}

#[derive(Debug, Clone)]
struct StyleDef {
    name: String,
    based_on: Option<String>,
    outline_lvl: Option<u8>,
    font_size_pt: Option<f64>,
    bold: Option<bool>,
    italic: Option<bool>,
    color_rgb: Option<[f64; 3]>,
    space_before_pt: Option<f64>,
    space_after_pt: Option<f64>,
}

#[derive(Debug, Clone)]
struct NumberingLevel {
    fmt: String,
    lvl_text: String,
}

#[derive(Debug, Default)]
struct NumberingInfo {
    abstract_levels: HashMap<(String, u8), NumberingLevel>,
    num_to_abstract: HashMap<String, String>,
}

#[derive(Debug, Clone)]
struct DocxImage {
    jpeg_bytes: Vec<u8>,
    pixel_w: u32,
    pixel_h: u32,
    display_w_pt: Option<f64>,
    display_h_pt: Option<f64>,
}

#[derive(Debug, Clone)]
struct DocxRun {
    text: String,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    font_size_pt: Option<f64>,
    color_rgb: Option<[f64; 3]>,
    is_line_break: bool,
    is_page_break: bool,
    image: Option<DocxImage>,
}

#[derive(Debug, Clone)]
struct DocxParagraph {
    runs: Vec<DocxRun>,
    align: TextAlign,
    kind: ParagraphKind,
    list_marker: Option<(String, u8)>,
    indent_left_pt: f64,
    first_line_indent_pt: f64,
    space_before_pt: f64,
    space_after_pt: f64,
    bottom_border: bool,
    page_break_before: bool,
    default_font_size_pt: f64,
    default_bold: bool,
    default_italic: bool,
    default_color_rgb: Option<[f64; 3]>,
}

#[derive(Debug, Clone)]
struct DocxTable {
    col_widths_twips: Vec<f64>,
    rows: Vec<Vec<TableCell>>,
}

#[derive(Debug, Clone)]
enum DocxBlock {
    Paragraph(DocxParagraph),
    Table(DocxTable),
}

struct ParsedDocx {
    blocks: Vec<DocxBlock>,
    page_w_pt: Option<f64>,
    page_h_pt: Option<f64>,
    margins_pt: Option<[f64; 4]>, // top, right, bottom, left
}

pub fn docx_to_pdf(
    docx_bytes: &[u8],
    orientation: PdfOrientation,
) -> Result<DocConvertResult, String> {
    if docx_bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        return Err(
            "Format .doc (Word 97-2003 biner) belum didukung. Simpan ulang dokumen sebagai .docx lalu coba lagi."
                .to_string(),
        );
    }

    let mut archive = ZipArchive::new(Cursor::new(docx_bytes))
        .map_err(|e| format!("Gagal membuka file Word (.docx): {e}"))?;

    let document_xml = read_zip_entry_string(&mut archive, "word/document.xml")
        .ok_or_else(|| "File .docx tidak valid (tidak ditemukan word/document.xml).".to_string())?;

    let styles = read_zip_entry_string(&mut archive, "word/styles.xml")
        .map(|s| parse_styles_xml(&s))
        .unwrap_or_default();

    let numbering = read_zip_entry_string(&mut archive, "word/numbering.xml")
        .map(|s| parse_numbering_xml(&s))
        .unwrap_or_default();

    let rels = read_zip_entry_string(&mut archive, "word/_rels/document.xml.rels")
        .map(|s| parse_rels_xml(&s))
        .unwrap_or_default();

    let mut media_cache: HashMap<String, Option<DocxImage>> = HashMap::new();
    let parsed = parse_document_xml(
        &document_xml,
        &styles,
        &numbering,
        &rels,
        &mut archive,
        &mut media_cache,
    )?;

    if parsed.blocks.is_empty() {
        return Err("Dokumen Word (.docx) kosong, tidak ada konten untuk dikonversi.".to_string());
    }

    let para_count = parsed
        .blocks
        .iter()
        .filter(|b| matches!(b, DocxBlock::Paragraph(_)))
        .count();
    let table_count = parsed
        .blocks
        .iter()
        .filter(|b| matches!(b, DocxBlock::Table(_)))
        .count();

    let (pdf_bytes, page_count) = render_docx_to_pdf(&parsed, orientation)?;

    Ok(DocConvertResult {
        bytes: pdf_bytes,
        mime_type: "application/pdf",
        extension: "pdf",
        source_summary: format!("{para_count} paragraf, {table_count} tabel"),
        output_summary: format!("{page_count} halaman PDF"),
        preview: None,
    })
}

pub fn pdf_to_docx(
    pdf_bytes: &[u8],
    page_breaks: bool,
    unwrap_paragraphs: bool,
) -> Result<DocConvertResult, String> {
    let doc = Document::load_mem(pdf_bytes).map_err(|e| {
        format!("Gagal membaca file PDF (pastikan PDF valid dan tidak terkunci password): {e}")
    })?;

    let pages = doc.get_pages();
    if pages.is_empty() {
        return Err("File PDF tidak memiliki halaman.".to_string());
    }

    let total_pages = pages.len();
    let mut page_spans: Vec<Vec<RichTextSpan>> = Vec::with_capacity(total_pages);

    for &page_id in pages.values() {
        let spans = extract_page_rich_spans(&doc, page_id)?;
        if !spans.is_empty() {
            page_spans.push(spans);
        }
    }

    if page_spans.is_empty() {
        return Err(
            "Tidak ada teks yang dapat diekstrak dari PDF ini (kemungkinan berupa PDF hasil scan/gambar)."
                .to_string(),
        );
    }

    let body_font_size = estimate_body_font_size(&page_spans);
    let mut word_blocks: Vec<ExtractedWordBlock> = Vec::new();

    for (p_idx, spans) in page_spans.into_iter().enumerate() {
        if p_idx > 0 && page_breaks {
            word_blocks.push(ExtractedWordBlock::PageBreak);
        }
        let blocks = reconstruct_page_word_blocks(spans, body_font_size, unwrap_paragraphs);
        word_blocks.extend(blocks);
    }

    let para_count = word_blocks
        .iter()
        .filter(|b| matches!(b, ExtractedWordBlock::Paragraph { .. }))
        .count();
    let table_count = word_blocks
        .iter()
        .filter(|b| matches!(b, ExtractedWordBlock::Table { .. }))
        .count();

    if para_count == 0 && table_count == 0 {
        return Err("Tidak ada paragraf atau tabel yang berhasil diekstrak dari PDF.".to_string());
    }

    let docx_bytes = build_docx_zip(&word_blocks)?;
    let preview = build_word_preview(&word_blocks, para_count, table_count);

    Ok(DocConvertResult {
        bytes: docx_bytes,
        mime_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        extension: "docx",
        source_summary: format!("{total_pages} halaman PDF"),
        output_summary: format!("{para_count} paragraf, {table_count} tabel"),
        preview: Some(DocPreview::Word(preview)),
    })
}

fn read_zip_entry_string<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    target: &str,
) -> Option<String> {
    read_zip_entry_bytes(archive, target).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn read_zip_entry_bytes<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    target: &str,
) -> Option<Vec<u8>> {
    let target_norm = target.trim_start_matches('/').to_ascii_lowercase();
    let mut matched_name = None;
    for i in 0..archive.len() {
        if let Ok(file) = archive.by_index(i) {
            if let Ok(raw_name) = file.name() {
                let name_norm = raw_name.trim_start_matches('/').to_ascii_lowercase();
                if name_norm == target_norm {
                    matched_name = Some(raw_name.into_owned());
                    break;
                }
            }
        }
    }
    let name = matched_name?;
    let mut file = archive.by_name(&name).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn local_name(name: &str) -> &[u8] {
    match name.rfind(':') {
        Some(pos) => name[pos + 1..].as_bytes(),
        None => name.as_bytes(),
    }
}

fn attr_val(e: &BytesStart<'_>, target_local: &[u8]) -> Option<String> {
    for attr in e.attributes().flatten() {
        if local_name(attr.key.as_ref()) == target_local {
            let raw = attr.value.as_ref();
            if let Ok(val) = unescape(raw) {
                return Some(val.into_owned());
            }
            return Some(raw.to_string());
        }
    }
    None
}

fn is_toggle_on(e: &BytesStart<'_>) -> bool {
    match attr_val(e, b"val") {
        None => true,
        Some(v) => {
            let lv = v.trim().to_ascii_lowercase();
            !matches!(lv.as_str(), "0" | "false" | "off" | "none")
        }
    }
}

fn parse_hex_rgb(val: &str) -> Option<[f64; 3]> {
    let clean = val.trim().trim_start_matches('#');
    if clean.eq_ignore_ascii_case("auto") || clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    Some([r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0])
}

fn append_entity(entity: &BytesRef<'_>, buf: &mut String) {
    if let Some(resolved) = resolve_xml_entity(entity.as_ref()) {
        buf.push_str(resolved);
    } else if let Ok(Some(ch)) = entity.resolve_char_ref() {
        buf.push(ch);
    }
}

fn parse_styles_xml(xml: &str) -> HashMap<String, StyleDef> {
    let mut map = HashMap::new();
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut cur_id: Option<String> = None;
    let mut cur_style: Option<StyleDef> = None;
    let mut in_ppr = false;
    let mut in_rpr = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                match local_name(e.name().as_ref()) {
                    b"style" => {
                        if let Some(id) = attr_val(e, b"styleId") {
                            cur_id = Some(id);
                            cur_style = Some(StyleDef {
                                name: String::new(),
                                based_on: None,
                                outline_lvl: None,
                                font_size_pt: None,
                                bold: None,
                                italic: None,
                                color_rgb: None,
                                space_before_pt: None,
                                space_after_pt: None,
                            });
                        }
                    }
                    b"name" if cur_style.is_some() => {
                        if let Some(v) = attr_val(e, b"val") {
                            cur_style.as_mut().unwrap().name = v;
                        }
                    }
                    b"basedOn" if cur_style.is_some() => {
                        if let Some(v) = attr_val(e, b"val") {
                            cur_style.as_mut().unwrap().based_on = Some(v);
                        }
                    }
                    b"pPr" if cur_style.is_some() => in_ppr = true,
                    b"rPr" if cur_style.is_some() => in_rpr = true,
                    b"outlineLvl" if cur_style.is_some() && in_ppr => {
                        if let Some(lvl) = attr_val(e, b"val").and_then(|v| v.parse::<u8>().ok()) {
                            cur_style.as_mut().unwrap().outline_lvl = Some(lvl);
                        }
                    }
                    b"spacing" if cur_style.is_some() && in_ppr => {
                        let s = cur_style.as_mut().unwrap();
                        if let Some(before) = attr_val(e, b"before").and_then(|v| v.parse::<f64>().ok()) {
                            s.space_before_pt = Some((before / 20.0).clamp(0.0, 72.0));
                        }
                        if let Some(after) = attr_val(e, b"after").and_then(|v| v.parse::<f64>().ok()) {
                            s.space_after_pt = Some((after / 20.0).clamp(0.0, 72.0));
                        }
                    }
                    b"sz" if cur_style.is_some() && in_rpr => {
                        if let Some(hp) = attr_val(e, b"val").and_then(|v| v.parse::<f64>().ok()) {
                            cur_style.as_mut().unwrap().font_size_pt = Some((hp / 2.0).clamp(6.0, 72.0));
                        }
                    }
                    b"b" if cur_style.is_some() && in_rpr => {
                        cur_style.as_mut().unwrap().bold = Some(is_toggle_on(e));
                    }
                    b"i" if cur_style.is_some() && in_rpr => {
                        cur_style.as_mut().unwrap().italic = Some(is_toggle_on(e));
                    }
                    b"color" if cur_style.is_some() && in_rpr => {
                        if let Some(rgb) = attr_val(e, b"val").and_then(|v| parse_hex_rgb(&v)) {
                            cur_style.as_mut().unwrap().color_rgb = Some(rgb);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => match local_name(e.name().as_ref()) {
                b"pPr" => in_ppr = false,
                b"rPr" => in_rpr = false,
                b"style" => {
                    if let (Some(id), Some(st)) = (cur_id.take(), cur_style.take()) {
                        map.insert(id, st);
                    }
                    in_ppr = false;
                    in_rpr = false;
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    map
}

fn resolve_style<'a>(
    styles: &'a HashMap<String, StyleDef>,
    style_id: &str,
) -> Option<StyleDef> {
    let mut chain = Vec::new();
    let mut cur = Some(style_id);
    for _ in 0..8 {
        let Some(id) = cur else { break };
        let Some(def) = styles.get(id) else { break };
        chain.push(def);
        cur = def.based_on.as_deref();
    }
    if chain.is_empty() {
        return None;
    }
    let mut merged = StyleDef {
        name: chain[0].name.clone(),
        based_on: None,
        outline_lvl: None,
        font_size_pt: None,
        bold: None,
        italic: None,
        color_rgb: None,
        space_before_pt: None,
        space_after_pt: None,
    };
    for def in chain.into_iter().rev() {
        if def.outline_lvl.is_some() {
            merged.outline_lvl = def.outline_lvl;
        }
        if def.font_size_pt.is_some() {
            merged.font_size_pt = def.font_size_pt;
        }
        if def.bold.is_some() {
            merged.bold = def.bold;
        }
        if def.italic.is_some() {
            merged.italic = def.italic;
        }
        if def.color_rgb.is_some() {
            merged.color_rgb = def.color_rgb;
        }
        if def.space_before_pt.is_some() {
            merged.space_before_pt = def.space_before_pt;
        }
        if def.space_after_pt.is_some() {
            merged.space_after_pt = def.space_after_pt;
        }
    }
    Some(merged)
}

fn parse_numbering_xml(xml: &str) -> NumberingInfo {
    let mut info = NumberingInfo::default();
    let mut reader = Reader::from_str(xml);

    let mut cur_abstract_id: Option<String> = None;
    let mut cur_ilvl: Option<u8> = None;
    let mut cur_fmt = String::new();
    let mut cur_lvl_text = String::new();
    let mut cur_num_id: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => match local_name(e.name().as_ref()) {
                b"abstractNum" => {
                    cur_abstract_id = attr_val(e, b"abstractNumId");
                }
                b"lvl" if cur_abstract_id.is_some() => {
                    cur_ilvl = attr_val(e, b"ilvl").and_then(|v| v.parse::<u8>().ok());
                    cur_fmt.clear();
                    cur_lvl_text.clear();
                }
                b"numFmt" if cur_ilvl.is_some() => {
                    if let Some(v) = attr_val(e, b"val") {
                        cur_fmt = v;
                    }
                }
                b"lvlText" if cur_ilvl.is_some() => {
                    if let Some(v) = attr_val(e, b"val") {
                        cur_lvl_text = v;
                    }
                }
                b"num" => {
                    cur_num_id = attr_val(e, b"numId");
                }
                b"abstractNumId" if cur_num_id.is_some() => {
                    if let (Some(nid), Some(aid)) = (cur_num_id.as_ref(), attr_val(e, b"val")) {
                        info.num_to_abstract.insert(nid.clone(), aid);
                    }
                }
                _ => {}
            },
            Ok(Event::End(ref e)) => match local_name(e.name().as_ref()) {
                b"lvl" => {
                    if let (Some(aid), Some(ilvl)) = (cur_abstract_id.as_ref(), cur_ilvl.take()) {
                        info.abstract_levels.insert(
                            (aid.clone(), ilvl),
                            NumberingLevel {
                                fmt: std::mem::take(&mut cur_fmt),
                                lvl_text: std::mem::take(&mut cur_lvl_text),
                            },
                        );
                    }
                }
                b"abstractNum" => {
                    cur_abstract_id = None;
                    cur_ilvl = None;
                }
                b"num" => {
                    cur_num_id = None;
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    info
}

fn parse_rels_xml(xml: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                if local_name(e.name().as_ref()) == b"Relationship" {
                    if let (Some(id), Some(target)) = (attr_val(e, b"Id"), attr_val(e, b"Target")) {
                        let resolved = if target.starts_with('/') {
                            target.trim_start_matches('/').to_string()
                        } else if target.starts_with("word/") {
                            target
                        } else {
                            format!("word/{}", target.trim_start_matches("./"))
                        };
                        map.insert(id, resolved);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    map
}

#[derive(Default)]
struct RunStyleState {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    font_size_pt: Option<f64>,
    color_rgb: Option<[f64; 3]>,
}

fn parse_document_xml(
    xml: &str,
    styles: &HashMap<String, StyleDef>,
    numbering: &NumberingInfo,
    rels: &HashMap<String, String>,
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    media_cache: &mut HashMap<String, Option<DocxImage>>,
) -> Result<ParsedDocx, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut blocks: Vec<DocxBlock> = Vec::new();
    let mut list_counters: HashMap<(String, u8), usize> = HashMap::new();
    let mut page_w_pt: Option<f64> = None;
    let mut page_h_pt: Option<f64> = None;
    let mut margins_pt: Option<[f64; 4]> = None;

    let mut in_body = false;
    let mut skip_depth = 0usize; // Skip w:del, w:instrText, mc:Fallback, etc.

    // Paragraph state
    let mut in_p = false;
    let mut in_ppr = false;
    let mut in_num_pr = false;
    let mut in_pbdr = false;
    let mut cur_para: Option<DocxParagraph> = None;
    let mut cur_style_id: Option<String> = None;
    let mut cur_num_id: Option<String> = None;
    let mut cur_ilvl: u8 = 0;

    // Run state
    let mut in_r = false;
    let mut in_rpr = false;
    let mut in_t = false;
    let mut run_state = RunStyleState::default();
    let mut run_text = String::new();
    let mut cur_extent_pt: Option<(f64, f64)> = None;

    // Table state
    let mut table_depth = 0usize;
    let mut cur_table_col_widths: Vec<f64> = Vec::new();
    let mut cur_table_rows: Vec<Vec<TableCell>> = Vec::new();
    let mut cur_row: Vec<TableCell> = Vec::new();
    let mut in_tc = false;
    let mut cur_cell_paras: Vec<String> = Vec::new();

    loop {
        let ev = reader
            .read_event()
            .map_err(|e| format!("Gagal mengurai XML dokumen Word: {e}"))?;

        match ev {
            Event::Eof => break,
            Event::Start(ref e) => {
                let lname = local_name(e.name().as_ref()).to_vec();
                if skip_depth > 0 {
                    skip_depth += 1;
                    continue;
                }
                if matches!(
                    lname.as_slice(),
                    b"del" | b"instrText" | b"Fallback" | b"delText"
                ) {
                    skip_depth = 1;
                    continue;
                }

                if lname == b"body" {
                    in_body = true;
                    continue;
                }
                if !in_body {
                    continue;
                }

                match lname.as_slice() {
                    b"tbl" => {
                        if table_depth == 0 {
                            cur_table_col_widths.clear();
                            cur_table_rows.clear();
                        }
                        table_depth += 1;
                    }
                    b"gridCol" if table_depth == 1 => {
                        if let Some(w) = attr_val(e, b"w").and_then(|v| v.parse::<f64>().ok()) {
                            cur_table_col_widths.push(w.max(200.0));
                        }
                    }
                    b"tr" if table_depth == 1 => {
                        cur_row.clear();
                    }
                    b"tc" if table_depth == 1 => {
                        in_tc = true;
                        cur_cell_paras.clear();
                    }
                    b"p" => {
                        in_p = true;
                        cur_style_id = None;
                        cur_num_id = None;
                        cur_ilvl = 0;
                        cur_para = Some(DocxParagraph {
                            runs: Vec::new(),
                            align: TextAlign::Left,
                            kind: ParagraphKind::Normal,
                            list_marker: None,
                            indent_left_pt: 0.0,
                            first_line_indent_pt: 0.0,
                            space_before_pt: 0.0,
                            space_after_pt: 6.0,
                            bottom_border: false,
                            page_break_before: false,
                            default_font_size_pt: 10.5,
                            default_bold: false,
                            default_italic: false,
                            default_color_rgb: None,
                        });
                    }
                    b"pPr" if in_p && !in_r => in_ppr = true,
                    b"numPr" if in_ppr => in_num_pr = true,
                    b"pBdr" if in_ppr => in_pbdr = true,
                    b"r" if in_p => {
                        in_r = true;
                        run_state = RunStyleState::default();
                        run_text.clear();
                        cur_extent_pt = None;
                    }
                    b"rPr" if in_r => in_rpr = true,
                    b"t" if in_r => in_t = true,
                    _ => {
                        handle_ppr_or_rpr_attrs(
                            &lname,
                            e,
                            in_ppr,
                            in_num_pr,
                            in_pbdr,
                            in_rpr,
                            cur_para.as_mut(),
                            &mut cur_style_id,
                            &mut cur_num_id,
                            &mut cur_ilvl,
                            &mut run_state,
                            &mut cur_extent_pt,
                            &mut page_w_pt,
                            &mut page_h_pt,
                            &mut margins_pt,
                        );
                        if in_r && lname == b"blip" {
                            if let Some(embed_id) = attr_val(e, b"embed") {
                                attach_embedded_image(
                                    &embed_id,
                                    cur_extent_pt,
                                    rels,
                                    archive,
                                    media_cache,
                                    cur_para.as_mut(),
                                );
                            }
                        }
                    }
                }
            }
            Event::Empty(ref e) => {
                if skip_depth > 0 || !in_body {
                    continue;
                }
                let lname = local_name(e.name().as_ref()).to_vec();
                match lname.as_slice() {
                    b"gridCol" if table_depth == 1 => {
                        if let Some(w) = attr_val(e, b"w").and_then(|v| v.parse::<f64>().ok()) {
                            cur_table_col_widths.push(w.max(200.0));
                        }
                    }
                    b"tab" if in_r => run_text.push_str("    "),
                    b"noBreakHyphen" if in_r => run_text.push('-'),
                    b"cr" if in_r => {
                        flush_run_text(cur_para.as_mut(), &mut run_text, &run_state);
                        push_break_run(cur_para.as_mut(), false);
                    }
                    b"br" if in_r => {
                        flush_run_text(cur_para.as_mut(), &mut run_text, &run_state);
                        let is_page = attr_val(e, b"type")
                            .map(|t| t.eq_ignore_ascii_case("page"))
                            .unwrap_or(false);
                        push_break_run(cur_para.as_mut(), is_page);
                    }
                    b"blip" if in_r => {
                        if let Some(embed_id) = attr_val(e, b"embed") {
                            attach_embedded_image(
                                &embed_id,
                                cur_extent_pt,
                                rels,
                                archive,
                                media_cache,
                                cur_para.as_mut(),
                            );
                        }
                    }
                    _ => {
                        handle_ppr_or_rpr_attrs(
                            &lname,
                            e,
                            in_ppr,
                            in_num_pr,
                            in_pbdr,
                            in_rpr,
                            cur_para.as_mut(),
                            &mut cur_style_id,
                            &mut cur_num_id,
                            &mut cur_ilvl,
                            &mut run_state,
                            &mut cur_extent_pt,
                            &mut page_w_pt,
                            &mut page_h_pt,
                            &mut margins_pt,
                        );
                    }
                }
            }
            Event::Text(ref t) => {
                if skip_depth == 0 && in_t {
                    run_text.push_str(&t.xml10_content());
                }
            }
            Event::GeneralRef(ref entity) => {
                if skip_depth == 0 && in_t {
                    append_entity(entity, &mut run_text);
                }
            }
            Event::End(ref e) => {
                let lname = local_name(e.name().as_ref()).to_vec();
                if skip_depth > 0 {
                    skip_depth -= 1;
                    continue;
                }
                if !in_body {
                    continue;
                }
                match lname.as_slice() {
                    b"body" => in_body = false,
                    b"t" => in_t = false,
                    b"rPr" => in_rpr = false,
                    b"r" if in_r => {
                        flush_run_text(cur_para.as_mut(), &mut run_text, &run_state);
                        in_r = false;
                        in_rpr = false;
                        in_t = false;
                    }
                    b"pBdr" => in_pbdr = false,
                    b"numPr" => in_num_pr = false,
                    b"pPr" => in_ppr = false,
                    b"p" if in_p => {
                        if let Some(mut para) = cur_para.take() {
                            finalize_paragraph(
                                &mut para,
                                cur_style_id.as_deref(),
                                cur_num_id.as_deref(),
                                cur_ilvl,
                                styles,
                                numbering,
                                &mut list_counters,
                            );
                            if table_depth > 0 && in_tc {
                                let text: String = para
                                    .runs
                                    .iter()
                                    .map(|r| {
                                        if r.is_line_break {
                                            "\n"
                                        } else {
                                            r.text.as_str()
                                        }
                                    })
                                    .collect();
                                cur_cell_paras.push(text.trim().to_string());
                            } else if table_depth == 0 {
                                blocks.push(DocxBlock::Paragraph(para));
                            }
                        }
                        in_p = false;
                        in_ppr = false;
                        in_num_pr = false;
                        in_pbdr = false;
                    }
                    b"tc" if table_depth == 1 && in_tc => {
                        let cell_text = cur_cell_paras
                            .iter()
                            .filter(|s| !s.is_empty())
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("\n");
                        let is_num = !cell_text.is_empty()
                            && cell_text.chars().any(|c| c.is_ascii_digit())
                            && cell_text
                                .chars()
                                .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '%' | ' '));
                        cur_row.push(TableCell {
                            text: cell_text,
                            is_numeric: is_num,
                        });
                        in_tc = false;
                    }
                    b"tr" if table_depth == 1 => {
                        if !cur_row.is_empty() {
                            cur_table_rows.push(std::mem::take(&mut cur_row));
                        }
                    }
                    b"tbl" if table_depth > 0 => {
                        table_depth -= 1;
                        if table_depth == 0 && !cur_table_rows.is_empty() {
                            blocks.push(DocxBlock::Table(DocxTable {
                                col_widths_twips: std::mem::take(&mut cur_table_col_widths),
                                rows: std::mem::take(&mut cur_table_rows),
                            }));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    Ok(ParsedDocx {
        blocks,
        page_w_pt,
        page_h_pt,
        margins_pt,
    })
}

#[allow(clippy::too_many_arguments)]
fn handle_ppr_or_rpr_attrs(
    lname: &[u8],
    e: &BytesStart<'_>,
    in_ppr: bool,
    in_num_pr: bool,
    in_pbdr: bool,
    in_rpr: bool,
    para: Option<&mut DocxParagraph>,
    cur_style_id: &mut Option<String>,
    cur_num_id: &mut Option<String>,
    cur_ilvl: &mut u8,
    run_state: &mut RunStyleState,
    cur_extent_pt: &mut Option<(f64, f64)>,
    page_w_pt: &mut Option<f64>,
    page_h_pt: &mut Option<f64>,
    margins_pt: &mut Option<[f64; 4]>,
) {
    match lname {
        b"pgSz" => {
            if let (Some(w), Some(h)) = (
                attr_val(e, b"w").and_then(|v| v.parse::<f64>().ok()),
                attr_val(e, b"h").and_then(|v| v.parse::<f64>().ok()),
            ) {
                let mut w_pt = (w / 20.0).clamp(300.0, 1400.0);
                let mut h_pt = (h / 20.0).clamp(300.0, 1400.0);
                if attr_val(e, b"orient")
                    .map(|o| o.eq_ignore_ascii_case("landscape"))
                    .unwrap_or(false)
                    && w_pt < h_pt
                {
                    std::mem::swap(&mut w_pt, &mut h_pt);
                }
                *page_w_pt = Some(w_pt);
                *page_h_pt = Some(h_pt);
            }
        }
        b"pgMar" => {
            let top = attr_val(e, b"top")
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| (v / 20.0).clamp(24.0, 96.0))
                .unwrap_or(54.0);
            let right = attr_val(e, b"right")
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| (v / 20.0).clamp(24.0, 96.0))
                .unwrap_or(54.0);
            let bottom = attr_val(e, b"bottom")
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| (v / 20.0).clamp(24.0, 96.0))
                .unwrap_or(54.0);
            let left = attr_val(e, b"left")
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| (v / 20.0).clamp(24.0, 96.0))
                .unwrap_or(54.0);
            *margins_pt = Some([top, right, bottom, left]);
        }
        b"extent" => {
            if let (Some(cx), Some(cy)) = (
                attr_val(e, b"cx").and_then(|v| v.parse::<f64>().ok()),
                attr_val(e, b"cy").and_then(|v| v.parse::<f64>().ok()),
            ) {
                let w_pt = (cx / 12700.0).max(12.0);
                let h_pt = (cy / 12700.0).max(12.0);
                *cur_extent_pt = Some((w_pt, h_pt));
            }
        }
        b"pStyle" if in_ppr => {
            *cur_style_id = attr_val(e, b"val");
        }
        b"jc" if in_ppr => {
            if let (Some(p), Some(val)) = (para, attr_val(e, b"val")) {
                p.align = match val.trim().to_ascii_lowercase().as_str() {
                    "center" => TextAlign::Center,
                    "right" | "end" => TextAlign::Right,
                    "both" | "distribute" => TextAlign::Justify,
                    _ => TextAlign::Left,
                };
            }
        }
        b"ind" if in_ppr => {
            if let Some(p) = para {
                if let Some(left) = attr_val(e, b"left")
                    .or_else(|| attr_val(e, b"start"))
                    .and_then(|v| v.parse::<f64>().ok())
                {
                    p.indent_left_pt = (left / 20.0).clamp(0.0, 220.0);
                }
                if let Some(fl) = attr_val(e, b"firstLine").and_then(|v| v.parse::<f64>().ok()) {
                    p.first_line_indent_pt = (fl / 20.0).clamp(0.0, 120.0);
                }
            }
        }
        b"spacing" if in_ppr => {
            if let Some(p) = para {
                if let Some(before) = attr_val(e, b"before").and_then(|v| v.parse::<f64>().ok()) {
                    p.space_before_pt = (before / 20.0).clamp(0.0, 60.0);
                }
                if let Some(after) = attr_val(e, b"after").and_then(|v| v.parse::<f64>().ok()) {
                    p.space_after_pt = (after / 20.0).clamp(0.0, 60.0);
                }
            }
        }
        b"bottom" if in_pbdr => {
            if let Some(p) = para {
                let is_none = attr_val(e, b"val")
                    .map(|v| v.eq_ignore_ascii_case("none") || v.eq_ignore_ascii_case("nil"))
                    .unwrap_or(false);
                if !is_none {
                    p.bottom_border = true;
                }
            }
        }
        b"pageBreakBefore" if in_ppr => {
            if let Some(p) = para {
                if is_toggle_on(e) {
                    p.page_break_before = true;
                }
            }
        }
        b"ilvl" if in_num_pr => {
            if let Some(v) = attr_val(e, b"val").and_then(|s| s.parse::<u8>().ok()) {
                *cur_ilvl = v.min(6);
            }
        }
        b"numId" if in_num_pr => {
            *cur_num_id = attr_val(e, b"val");
        }
        b"b" | b"bCs" if in_rpr => {
            run_state.bold = is_toggle_on(e);
        }
        b"i" | b"iCs" if in_rpr => {
            run_state.italic = is_toggle_on(e);
        }
        b"u" if in_rpr => {
            run_state.underline = is_toggle_on(e);
        }
        b"strike" | b"dstrike" if in_rpr => {
            run_state.strike = is_toggle_on(e);
        }
        b"sz" if in_rpr => {
            if let Some(hp) = attr_val(e, b"val").and_then(|v| v.parse::<f64>().ok()) {
                run_state.font_size_pt = Some((hp / 2.0).clamp(6.0, 72.0));
            }
        }
        b"color" if in_rpr => {
            if let Some(rgb) = attr_val(e, b"val").and_then(|v| parse_hex_rgb(&v)) {
                run_state.color_rgb = Some(rgb);
            }
        }
        _ => {}
    }
}

fn attach_embedded_image(
    embed_id: &str,
    extent_pt: Option<(f64, f64)>,
    rels: &HashMap<String, String>,
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    media_cache: &mut HashMap<String, Option<DocxImage>>,
    para: Option<&mut DocxParagraph>,
) {
    let Some(para) = para else { return };
    let Some(target) = rels.get(embed_id) else {
        return;
    };
    if !media_cache.contains_key(target) {
        let loaded = read_zip_entry_bytes(archive, target).and_then(|raw| encode_image_to_pdf_jpeg(&raw));
        media_cache.insert(target.clone(), loaded);
    }
    if let Some(Some(mut img)) = media_cache.get(target).cloned() {
        if let Some((w_pt, h_pt)) = extent_pt {
            img.display_w_pt = Some(w_pt);
            img.display_h_pt = Some(h_pt);
        }
        para.runs.push(DocxRun {
            text: String::new(),
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            font_size_pt: None,
            color_rgb: None,
            is_line_break: false,
            is_page_break: false,
            image: Some(img),
        });
    }
}

fn encode_image_to_pdf_jpeg(raw: &[u8]) -> Option<DocxImage> {
    let dyn_img = image::load_from_memory(raw).ok()?;
    let (pixel_w, pixel_h) = dyn_img.dimensions();
    if pixel_w == 0 || pixel_h == 0 {
        return None;
    }

    // Limit extreme dimensions so embedded PDF stays nimble
    let resized: DynamicImage = if pixel_w > 1600 || pixel_h > 1600 {
        dyn_img.resize(1600, 1600, image::imageops::FilterType::Triangle)
    } else {
        dyn_img
    };
    let (rw, rh) = resized.dimensions();
    let rgba = resized.to_rgba8();
    let mut rgb = RgbImage::new(rw, rh);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = px[3] as f32 / 255.0;
        let inv = 1.0 - a;
        let r = (px[0] as f32 * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        let g = (px[1] as f32 * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        let b = (px[2] as f32 * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        rgb.put_pixel(x, y, Rgb([r, g, b]));
    }

    let mut jpeg_bytes = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut jpeg_bytes, 90);
    enc.encode_image(&rgb).ok()?;

    Some(DocxImage {
        jpeg_bytes,
        pixel_w: rw,
        pixel_h: rh,
        display_w_pt: None,
        display_h_pt: None,
    })
}

fn flush_run_text(para: Option<&mut DocxParagraph>, text: &mut String, state: &RunStyleState) {
    if text.is_empty() {
        return;
    }
    if let Some(p) = para {
        p.runs.push(DocxRun {
            text: std::mem::take(text),
            bold: state.bold,
            italic: state.italic,
            underline: state.underline,
            strike: state.strike,
            font_size_pt: state.font_size_pt,
            color_rgb: state.color_rgb,
            is_line_break: false,
            is_page_break: false,
            image: None,
        });
    } else {
        text.clear();
    }
}

fn push_break_run(para: Option<&mut DocxParagraph>, is_page_break: bool) {
    if let Some(p) = para {
        p.runs.push(DocxRun {
            text: String::new(),
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            font_size_pt: None,
            color_rgb: None,
            is_line_break: !is_page_break,
            is_page_break,
            image: None,
        });
    }
}

fn finalize_paragraph(
    para: &mut DocxParagraph,
    style_id: Option<&str>,
    num_id: Option<&str>,
    ilvl: u8,
    styles: &HashMap<String, StyleDef>,
    numbering: &NumberingInfo,
    list_counters: &mut HashMap<(String, u8), usize>,
) {
    let resolved_style = style_id.and_then(|id| resolve_style(styles, id));
    let style_name_lower = resolved_style
        .as_ref()
        .map(|s| s.name.to_ascii_lowercase())
        .or_else(|| style_id.map(|s| s.to_ascii_lowercase()))
        .unwrap_or_default();
    let style_id_lower = style_id.map(|s| s.to_ascii_lowercase()).unwrap_or_default();

    let kind = if style_name_lower == "title" || style_id_lower == "title" {
        ParagraphKind::Title
    } else if style_name_lower == "subtitle" || style_id_lower == "subtitle" {
        ParagraphKind::Subtitle
    } else if style_name_lower.contains("heading 1")
        || style_id_lower == "heading1"
        || resolved_style.as_ref().and_then(|s| s.outline_lvl) == Some(0)
    {
        ParagraphKind::Heading1
    } else if style_name_lower.contains("heading 2")
        || style_id_lower == "heading2"
        || resolved_style.as_ref().and_then(|s| s.outline_lvl) == Some(1)
    {
        ParagraphKind::Heading2
    } else if style_name_lower.contains("heading 3")
        || style_id_lower == "heading3"
        || resolved_style.as_ref().and_then(|s| s.outline_lvl) == Some(2)
    {
        ParagraphKind::Heading3
    } else {
        ParagraphKind::Normal
    };

    para.kind = kind;

    let (kind_size, kind_bold, kind_italic, kind_before, kind_after, kind_color) = match kind {
        ParagraphKind::Title => (20.0, true, false, 4.0, 10.0, Some([0.07, 0.25, 0.24])),
        ParagraphKind::Subtitle => (13.0, false, true, 0.0, 10.0, Some([0.32, 0.32, 0.36])),
        ParagraphKind::Heading1 => (16.0, true, false, 12.0, 6.0, Some([0.06, 0.30, 0.28])),
        ParagraphKind::Heading2 => (13.5, true, false, 10.0, 5.0, Some([0.10, 0.10, 0.14])),
        ParagraphKind::Heading3 => (11.5, true, false, 8.0, 4.0, Some([0.15, 0.15, 0.18])),
        ParagraphKind::Normal => (10.5, false, false, 0.0, 6.0, None),
    };

    para.default_font_size_pt = resolved_style
        .as_ref()
        .and_then(|s| s.font_size_pt)
        .unwrap_or(kind_size);
    para.default_bold = resolved_style
        .as_ref()
        .and_then(|s| s.bold)
        .unwrap_or(kind_bold);
    para.default_italic = resolved_style
        .as_ref()
        .and_then(|s| s.italic)
        .unwrap_or(kind_italic);
    para.default_color_rgb = resolved_style
        .as_ref()
        .and_then(|s| s.color_rgb)
        .or(kind_color);

    if para.space_before_pt == 0.0 {
        para.space_before_pt = resolved_style
            .as_ref()
            .and_then(|s| s.space_before_pt)
            .unwrap_or(kind_before);
    }
    if (para.space_after_pt - 6.0).abs() < 0.01 {
        para.space_after_pt = resolved_style
            .as_ref()
            .and_then(|s| s.space_after_pt)
            .unwrap_or(kind_after);
    }

    if let Some(nid) = num_id {
        if nid != "0" {
            let is_ordered = numbering
                .num_to_abstract
                .get(nid)
                .and_then(|aid| numbering.abstract_levels.get(&(aid.clone(), ilvl)))
                .map(|lvl| !lvl.fmt.eq_ignore_ascii_case("bullet") && !lvl.lvl_text.contains('\u{2022}'))
                .unwrap_or(false);

            let marker = if is_ordered {
                let count = list_counters.entry((nid.to_string(), ilvl)).or_insert(0);
                *count += 1;
                format!("{count}.")
            } else {
                "\u{2022}".to_string()
            };
            para.list_marker = Some((marker, ilvl));
            if para.indent_left_pt < 12.0 {
                para.indent_left_pt = 16.0 + (ilvl as f64) * 16.0;
            }
        }
    }
}

#[derive(Debug, Clone)]
struct StyledToken {
    text: String,
    is_space: bool,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    font_size_pt: f64,
    color_rgb: [f64; 3],
}

fn render_docx_to_pdf(
    doc: &ParsedDocx,
    orientation: PdfOrientation,
) -> Result<(Vec<u8>, usize), String> {
    let (page_w, page_h) = match orientation {
        PdfOrientation::Portrait => (A4_PORTRAIT_W, A4_PORTRAIT_H),
        PdfOrientation::Landscape => (A4_LANDSCAPE_W, A4_LANDSCAPE_H),
        PdfOrientation::Auto => match (doc.page_w_pt, doc.page_h_pt) {
            (Some(w), Some(h)) => (w, h),
            _ => (A4_PORTRAIT_W, A4_PORTRAIT_H),
        },
    };
    let [margin_top, margin_right, margin_bottom, margin_left] =
        doc.margins_pt.unwrap_or([54.0, 54.0, 54.0, 54.0]);
    let usable_w = (page_w - margin_left - margin_right).max(120.0);

    let mut pages = vec![new_docx_page(page_w, page_h)];
    let mut cursor_y = page_h - margin_top;
    let min_y = margin_bottom + 20.0;

    for block in &doc.blocks {
        match block {
            DocxBlock::Paragraph(para) => {
                if para.page_break_before && cursor_y < page_h - margin_top - 4.0 {
                    pages.push(new_docx_page(page_w, page_h));
                    cursor_y = page_h - margin_top;
                }

                // Render embedded images if present inside runs
                for run in &para.runs {
                    if run.is_page_break && cursor_y < page_h - margin_top - 4.0 {
                        pages.push(new_docx_page(page_w, page_h));
                        cursor_y = page_h - margin_top;
                    }
                    if let Some(img) = &run.image {
                        let max_img_w = (usable_w - para.indent_left_pt).max(60.0);
                        let max_img_h = (page_h - margin_top - min_y) * 0.85;
                        let mut draw_w = img.display_w_pt.unwrap_or(img.pixel_w as f64 * 0.75);
                        let mut draw_h = img.display_h_pt.unwrap_or(img.pixel_h as f64 * 0.75);
                        let scale = (max_img_w / draw_w).min(max_img_h / draw_h).min(1.0);
                        draw_w *= scale;
                        draw_h *= scale;

                        if cursor_y - draw_h < min_y {
                            pages.push(new_docx_page(page_w, page_h));
                            cursor_y = page_h - margin_top;
                        }
                        let cur_page = pages.last_mut().unwrap();
                        let im_name = format!("Im{}", cur_page.images.len() + 1);
                        let x = match para.align {
                            TextAlign::Center => margin_left + (usable_w - draw_w) / 2.0,
                            TextAlign::Right => margin_left + usable_w - draw_w,
                            _ => margin_left + para.indent_left_pt,
                        };
                        let bottom_y = cursor_y - draw_h;
                        let _ = writeln!(
                            cur_page.stream,
                            "q {draw_w:.2} 0 0 {draw_h:.2} {x:.2} {bottom_y:.2} cm /{im_name} Do Q"
                        );
                        cur_page.images.push(PdfImageResource {
                            name: im_name,
                            width: img.pixel_w,
                            height: img.pixel_h,
                            jpeg_bytes: img.jpeg_bytes.clone(),
                        });
                        cursor_y = bottom_y - 6.0;
                    }
                }

                let segments = build_paragraph_lines(para, usable_w);
                if segments.is_empty() {
                    if !para.bottom_border {
                        cursor_y -= (para.default_font_size_pt * 0.75).min(10.0);
                        if cursor_y < min_y {
                            pages.push(new_docx_page(page_w, page_h));
                            cursor_y = page_h - margin_top;
                        }
                        continue;
                    }
                } else {
                    cursor_y -= para.space_before_pt;
                }

                let total_lines = segments.len();
                for (l_idx, line_tokens) in segments.into_iter().enumerate() {
                    let line_font_max = line_tokens
                        .iter()
                        .map(|t| t.font_size_pt)
                        .fold(para.default_font_size_pt, f64::max);
                    let line_h = (line_font_max * 1.38).max(13.0);

                    if cursor_y - line_h < min_y {
                        pages.push(new_docx_page(page_w, page_h));
                        cursor_y = page_h - margin_top;
                    }

                    let line_indent = para.indent_left_pt
                        + if l_idx == 0 && para.list_marker.is_none() {
                            para.first_line_indent_pt
                        } else {
                            0.0
                        };
                    let start_x = margin_left + line_indent;
                    let avail_w = (usable_w - line_indent).max(40.0);

                    let stream = &mut pages.last_mut().unwrap().stream;

                    // Draw list marker on the first line
                    if l_idx == 0 {
                        if let Some((marker, _ilvl)) = &para.list_marker {
                            let marker_x = (start_x - 14.0).max(margin_left);
                            let baseline_y = cursor_y - line_font_max;
                            let font_key = if para.default_bold { "/F2" } else { "/F1" };
                            let [r, g, b] = para.default_color_rgb.unwrap_or([0.10, 0.10, 0.12]);
                            let _ = writeln!(
                                stream,
                                "BT {font_key} {:.2} Tf {r:.3} {g:.3} {b:.3} rg {marker_x:.2} {baseline_y:.2} Td ({}) Tj ET",
                                para.default_font_size_pt,
                                escape_pdf_winansi(marker)
                            );
                        }
                    }

                    let is_last_line = l_idx + 1 == total_lines;
                    draw_styled_pdf_line(
                        stream,
                        &line_tokens,
                        start_x,
                        avail_w,
                        cursor_y,
                        line_font_max,
                        para.align,
                        !is_last_line,
                    );
                    cursor_y -= line_h;
                }

                if para.bottom_border {
                    if cursor_y - 6.0 < min_y {
                        pages.push(new_docx_page(page_w, page_h));
                        cursor_y = page_h - margin_top;
                    }
                    let rule_y = cursor_y - 2.0;
                    let right_x = margin_left + usable_w;
                    let _ = writeln!(
                        pages.last_mut().unwrap().stream,
                        "0.72 0.74 0.76 RG 0.6 w {margin_left:.2} {rule_y:.2} m {right_x:.2} {rule_y:.2} l S"
                    );
                    cursor_y -= 6.0;
                }

                cursor_y -= para.space_after_pt;
            }
            DocxBlock::Table(table) => {
                cursor_y = render_docx_table_to_pdf(
                    table,
                    &mut pages,
                    cursor_y,
                    page_w,
                    page_h,
                    margin_left,
                    margin_top,
                    min_y,
                    usable_w,
                );
                cursor_y -= 8.0;
            }
        }
    }

    let total_pages = pages.len();
    for (idx, page) in pages.iter_mut().enumerate() {
        let footer = format!("ImgKit | Halaman {} / {}", idx + 1, total_pages);
        let _ = writeln!(
            page.stream,
            "BT /F1 8 Tf 0.45 0.45 0.50 rg {margin_left:.2} 22 Td ({}) Tj ET",
            escape_pdf_winansi(&footer)
        );
    }

    Ok((assemble_pdf_document(&pages), total_pages))
}

fn new_docx_page(width: f64, height: f64) -> PdfPageBuffer {
    PdfPageBuffer {
        width,
        height,
        stream: String::new(),
        images: Vec::new(),
    }
}

fn build_paragraph_lines(para: &DocxParagraph, usable_w: f64) -> Vec<Vec<StyledToken>> {
    let mut hard_lines: Vec<Vec<StyledToken>> = vec![Vec::new()];

    for run in &para.runs {
        if run.is_page_break || run.image.is_some() {
            continue;
        }
        if run.is_line_break {
            hard_lines.push(Vec::new());
            continue;
        }
        let bold = run.bold || para.default_bold;
        let italic = run.italic || para.default_italic;
        let font_size_pt = run.font_size_pt.unwrap_or(para.default_font_size_pt);
        let color_rgb = run
            .color_rgb
            .or(para.default_color_rgb)
            .unwrap_or([0.10, 0.10, 0.12]);

        for (seg_idx, seg) in run.text.split('\n').enumerate() {
            if seg_idx > 0 {
                hard_lines.push(Vec::new());
            }
            let cur_tokens = hard_lines.last_mut().unwrap();
            tokenize_into(
                seg,
                bold,
                italic,
                run.underline,
                run.strike,
                font_size_pt,
                color_rgb,
                cur_tokens,
            );
        }
    }

    let max_w = (usable_w - para.indent_left_pt).max(40.0);
    let mut wrapped_lines: Vec<Vec<StyledToken>> = Vec::new();

    for tokens in hard_lines {
        if tokens.is_empty() {
            continue;
        }
        let mut current: Vec<StyledToken> = Vec::new();
        let mut current_w = 0.0f64;

        for tok in tokens {
            if tok.is_space && current.is_empty() {
                continue;
            }
            let tw = token_width(&tok);
            if current_w + tw <= max_w || current.is_empty() {
                if tw > max_w && !tok.is_space {
                    // Hard-split huge unbroken words (e.g. long URLs)
                    let mut chunk = String::new();
                    for ch in tok.text.chars() {
                        chunk.push(ch);
                        if approx_text_width(&chunk, tok.font_size_pt, tok.bold) > max_w {
                            let last = chunk.pop().unwrap();
                            if !chunk.is_empty() {
                                current.push(StyledToken {
                                    text: chunk,
                                    is_space: false,
                                    ..tok
                                });
                                wrapped_lines.push(std::mem::take(&mut current));
                                current_w = 0.0;
                            }
                            chunk = last.to_string();
                        }
                    }
                    if !chunk.is_empty() {
                        let cw = approx_text_width(&chunk, tok.font_size_pt, tok.bold);
                        current.push(StyledToken {
                            text: chunk,
                            is_space: false,
                            ..tok
                        });
                        current_w += cw;
                    }
                } else {
                    current.push(tok);
                    current_w += tw;
                }
            } else {
                while current.last().map(|t| t.is_space).unwrap_or(false) {
                    current.pop();
                }
                if !current.is_empty() {
                    wrapped_lines.push(std::mem::take(&mut current));
                }
                current_w = 0.0;
                if !tok.is_space {
                    current_w = tw;
                    current.push(tok);
                }
            }
        }
        while current.last().map(|t| t.is_space).unwrap_or(false) {
            current.pop();
        }
        if !current.is_empty() {
            wrapped_lines.push(current);
        }
    }

    wrapped_lines
}

#[allow(clippy::too_many_arguments)]
fn tokenize_into(
    s: &str,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    font_size_pt: f64,
    color_rgb: [f64; 3],
    out: &mut Vec<StyledToken>,
) {
    let mut cur = String::new();
    let mut cur_space: Option<bool> = None;
    for ch in s.chars() {
        let is_sp = ch == ' ' || ch == '\t';
        if let Some(prev_sp) = cur_space {
            if prev_sp != is_sp {
                out.push(StyledToken {
                    text: if prev_sp { " ".to_string() } else { std::mem::take(&mut cur) },
                    is_space: prev_sp,
                    bold,
                    italic,
                    underline,
                    strike,
                    font_size_pt,
                    color_rgb,
                });
                cur.clear();
            }
        }
        cur_space = Some(is_sp);
        if !is_sp {
            cur.push(ch);
        }
    }
    if let Some(prev_sp) = cur_space {
        out.push(StyledToken {
            text: if prev_sp { " ".to_string() } else { cur },
            is_space: prev_sp,
            bold,
            italic,
            underline,
            strike,
            font_size_pt,
            color_rgb,
        });
    }
}

fn token_width(tok: &StyledToken) -> f64 {
    approx_text_width(&tok.text, tok.font_size_pt, tok.bold)
}

#[allow(clippy::too_many_arguments)]
fn draw_styled_pdf_line(
    stream: &mut String,
    tokens: &[StyledToken],
    start_x: f64,
    avail_w: f64,
    top_y: f64,
    line_font_max: f64,
    align: TextAlign,
    allow_justify: bool,
) {
    let total_w: f64 = tokens.iter().map(token_width).sum();
    let space_count = tokens.iter().filter(|t| t.is_space).count();

    let (mut x, extra_per_space) = match align {
        TextAlign::Center => (start_x + ((avail_w - total_w) / 2.0).max(0.0), 0.0),
        TextAlign::Right => (start_x + (avail_w - total_w).max(0.0), 0.0),
        TextAlign::Justify if allow_justify && space_count > 0 && avail_w > total_w => {
            let extra = ((avail_w - total_w) / space_count as f64).min(14.0);
            (start_x, extra)
        }
        _ => (start_x, 0.0),
    };

    let baseline_y = top_y - line_font_max;

    // Group adjacent non-space tokens with identical visual styling into fewer PDF operators
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.is_space {
            let w = token_width(tok) + extra_per_space;
            if tok.underline {
                let uy = baseline_y - 1.5;
                let _ = writeln!(
                    stream,
                    "{:.3} {:.3} {:.3} RG 0.6 w {x:.2} {uy:.2} m {:.2} {uy:.2} l S",
                    tok.color_rgb[0],
                    tok.color_rgb[1],
                    tok.color_rgb[2],
                    x + w
                );
            }
            x += w;
            i += 1;
            continue;
        }

        let mut text_group = tok.text.clone();
        let mut group_w = token_width(tok);
        let mut j = i + 1;
        while j < tokens.len() {
            let next = &tokens[j];
            let same_style = next.bold == tok.bold
                && next.italic == tok.italic
                && next.underline == tok.underline
                && next.strike == tok.strike
                && (next.font_size_pt - tok.font_size_pt).abs() < 0.05
                && next.color_rgb == tok.color_rgb;
            if !same_style {
                break;
            }
            if next.is_space && extra_per_space > 0.0 {
                break;
            }
            text_group.push_str(&next.text);
            group_w += token_width(next);
            j += 1;
        }

        let font_key = match (tok.bold, tok.italic) {
            (false, false) => "/F1",
            (true, false) => "/F2",
            (false, true) => "/F3",
            (true, true) => "/F4",
        };
        let [r, g, b] = tok.color_rgb;
        let _ = writeln!(
            stream,
            "BT {font_key} {:.2} Tf {r:.3} {g:.3} {b:.3} rg {x:.2} {baseline_y:.2} Td ({}) Tj ET",
            tok.font_size_pt,
            escape_pdf_winansi(&text_group)
        );
        if tok.underline {
            let uy = baseline_y - 1.5;
            let _ = writeln!(
                stream,
                "{r:.3} {g:.3} {b:.3} RG 0.6 w {x:.2} {uy:.2} m {:.2} {uy:.2} l S",
                x + group_w
            );
        }
        if tok.strike {
            let sy = baseline_y + tok.font_size_pt * 0.32;
            let _ = writeln!(
                stream,
                "{r:.3} {g:.3} {b:.3} RG 0.6 w {x:.2} {sy:.2} m {:.2} {sy:.2} l S",
                x + group_w
            );
        }

        x += group_w;
        i = j;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_docx_table_to_pdf(
    table: &DocxTable,
    pages: &mut Vec<PdfPageBuffer>,
    mut cursor_y: f64,
    page_w: f64,
    page_h: f64,
    margin_left: f64,
    margin_top: f64,
    min_y: f64,
    usable_w: f64,
) -> f64 {
    let col_count = table
        .rows
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or(0)
        .max(table.col_widths_twips.len());
    if col_count == 0 {
        return cursor_y;
    }

    let font_size = 9.0f64;
    let line_height = 12.0f64;
    let pad_x = 5.0f64;
    let pad_y = 4.0f64;

    let col_widths = if table.col_widths_twips.len() == col_count {
        let sum: f64 = table.col_widths_twips.iter().sum::<f64>().max(1.0);
        table
            .col_widths_twips
            .iter()
            .map(|w| w * usable_w / sum)
            .collect()
    } else {
        compute_col_widths(&table.rows, col_count, usable_w, font_size)
    };

    let wrapped_rows: Vec<(Vec<Vec<String>>, f64)> = table
        .rows
        .iter()
        .map(|row| {
            let mut wrapped_cells = Vec::with_capacity(col_count);
            let mut max_lines = 1usize;
            for c in 0..col_count {
                let text = row.get(c).map(|cell| cell.text.as_str()).unwrap_or("");
                let avail = (col_widths[c] - pad_x * 2.0).max(16.0);
                let lines = wrap_text(text, avail, font_size);
                max_lines = max_lines.max(lines.len());
                wrapped_cells.push(lines);
            }
            let row_h = (max_lines as f64) * line_height + pad_y * 2.0;
            (wrapped_cells, row_h)
        })
        .collect();

    let header_row = wrapped_rows.first();

    for (r_idx, (wrapped_cells, row_h)) in wrapped_rows.iter().enumerate() {
        if cursor_y - row_h < min_y {
            pages.push(new_docx_page(page_w, page_h));
            cursor_y = page_h - margin_top;
            if r_idx > 0 {
                if let Some((hdr_cells, hdr_h)) = header_row {
                    draw_table_row(
                        &mut pages.last_mut().unwrap().stream,
                        margin_left,
                        cursor_y,
                        *hdr_h,
                        &col_widths,
                        hdr_cells,
                        table.rows.first(),
                        true,
                        false,
                        font_size,
                        line_height,
                        pad_x,
                        pad_y,
                    );
                    cursor_y -= *hdr_h;
                }
            }
        }

        draw_table_row(
            &mut pages.last_mut().unwrap().stream,
            margin_left,
            cursor_y,
            *row_h,
            &col_widths,
            wrapped_cells,
            table.rows.get(r_idx),
            r_idx == 0,
            r_idx % 2 == 1,
            font_size,
            line_height,
            pad_x,
            pad_y,
        );
        cursor_y -= *row_h;
    }

    cursor_y
}

// ===== PDF -> DOCX =====

#[derive(Debug, Clone)]
struct WordRunOut {
    text: String,
    bold: bool,
    italic: bool,
}

#[derive(Debug, Clone)]
enum ExtractedWordBlock {
    Paragraph {
        kind: ParagraphKind,
        runs: Vec<WordRunOut>,
        is_list: bool,
    },
    Table {
        rows: Vec<Vec<String>>,
    },
    PageBreak,
}

#[derive(Debug, Clone)]
struct PdfLineSegment {
    x: f64,
    end_x: f64,
    runs: Vec<RichTextSpan>,
}

#[derive(Debug, Clone)]
struct PdfVisualLine {
    y: f64,
    left_x: f64,
    right_x: f64,
    avg_font_size: f64,
    all_bold: bool,
    segments: Vec<PdfLineSegment>,
    full_text: String,
}

fn estimate_body_font_size(pages: &[Vec<RichTextSpan>]) -> f64 {
    let mut sizes: Vec<f64> = pages
        .iter()
        .flat_map(|spans| spans.iter().map(|s| s.font_size))
        .collect();
    if sizes.is_empty() {
        return 11.0;
    }
    sizes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    sizes[sizes.len() / 2].clamp(8.0, 18.0)
}

fn reconstruct_page_word_blocks(
    mut spans: Vec<RichTextSpan>,
    body_font_size: f64,
    unwrap_paragraphs: bool,
) -> Vec<ExtractedWordBlock> {
    if spans.is_empty() {
        return Vec::new();
    }

    spans.sort_by(|a, b| {
        b.y.partial_cmp(&a.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });

    // Cluster spans into visual horizontal lines
    let mut raw_lines: Vec<Vec<RichTextSpan>> = Vec::new();
    let mut line_y: Vec<f64> = Vec::new();
    for span in spans {
        let tol = (span.font_size * 0.42).max(3.5);
        if let Some(last_y) = line_y.last_mut() {
            if (span.y - *last_y).abs() <= tol {
                raw_lines.last_mut().unwrap().push(span);
                continue;
            }
        }
        line_y.push(span.y);
        raw_lines.push(vec![span]);
    }

    let mut visual_lines: Vec<PdfVisualLine> = Vec::with_capacity(raw_lines.len());
    for (idx, mut row) in raw_lines.into_iter().enumerate() {
        row.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let mut segments: Vec<PdfLineSegment> = Vec::new();

        for span in row {
            let span_w = approx_text_width(&span.text, span.font_size, span.is_bold);
            let span_end = span.x + span_w;

            if let Some(prev_seg) = segments.last_mut() {
                let gap = span.x - prev_seg.end_x;
                let col_gap_threshold = (span.font_size * 2.1).max(18.0);
                if gap < col_gap_threshold {
                    prev_seg.end_x = prev_seg.end_x.max(span_end);
                    prev_seg.runs.push(span);
                    continue;
                }
            }
            segments.push(PdfLineSegment {
                x: span.x,
                end_x: span_end,
                runs: vec![span],
            });
        }

        let left_x = segments.first().map(|s| s.x).unwrap_or(0.0);
        let right_x = segments.last().map(|s| s.end_x).unwrap_or(left_x);

        let mut total_chars = 0usize;
        let mut weighted_font = 0.0f64;
        let mut all_bold = true;
        let mut full_text = String::new();

        for (si, seg) in segments.iter().enumerate() {
            if si > 0 {
                full_text.push(' ');
            }
            for (ri, r) in seg.runs.iter().enumerate() {
                if ri > 0 && !full_text.ends_with(' ') && !r.text.starts_with(' ') {
                    full_text.push(' ');
                }
                let c = r.text.chars().count();
                total_chars += c;
                weighted_font += r.font_size * (c.max(1) as f64);
                if !r.is_bold {
                    all_bold = false;
                }
                full_text.push_str(&r.text);
            }
        }

        let avg_font_size = if total_chars > 0 {
            weighted_font / (total_chars as f64)
        } else {
            body_font_size
        };

        visual_lines.push(PdfVisualLine {
            y: line_y[idx],
            left_x,
            right_x,
            avg_font_size,
            all_bold: all_bold && !full_text.trim().is_empty(),
            segments,
            full_text: full_text.trim().to_string(),
        });
    }

    let max_right_x = visual_lines
        .iter()
        .map(|l| l.right_x)
        .fold(0.0f64, f64::max);

    let mut out: Vec<ExtractedWordBlock> = Vec::new();
    let mut i = 0usize;

    while i < visual_lines.len() {
        // Detect consecutive multi-column lines as a table
        if visual_lines[i].segments.len() >= 2 && visual_lines[i].segments.len() <= 12 {
            let mut j = i + 1;
            while j < visual_lines.len()
                && visual_lines[j].segments.len() >= 2
                && visual_lines[j].segments.len() <= 12
                && (visual_lines[j - 1].y - visual_lines[j].y).abs()
                    <= visual_lines[j - 1].avg_font_size * 3.5
            {
                j += 1;
            }
            if j - i >= 2 {
                if let Some(table_rows) = try_build_word_table(&visual_lines[i..j]) {
                    out.push(ExtractedWordBlock::Table { rows: table_rows });
                    i = j;
                    continue;
                }
            }
        }

        let line = &visual_lines[i];
        let trimmed = line.full_text.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        let kind = classify_pdf_line(line, body_font_size);
        let is_list = is_list_like_line(trimmed);

        let mut runs = line_to_word_runs(line);
        let mut last_line = line;

        if unwrap_paragraphs && kind == ParagraphKind::Normal && !is_list {
            while i + 1 < visual_lines.len() {
                let next = &visual_lines[i + 1];
                if next.segments.len() >= 2
                    && i + 2 < visual_lines.len()
                    && visual_lines[i + 2].segments.len() >= 2
                {
                    break;
                }
                let next_trimmed = next.full_text.trim();
                if next_trimmed.is_empty() {
                    break;
                }
                if classify_pdf_line(next, body_font_size) != ParagraphKind::Normal
                    || is_list_like_line(next_trimmed)
                {
                    break;
                }
                let dy = last_line.y - next.y;
                if dy < 0.0 || dy > last_line.avg_font_size * 1.85 {
                    break;
                }
                let dx = (next.left_x - last_line.left_x).abs();
                if dx > 22.0 {
                    break;
                }
                let line_reached_margin = max_right_x > 160.0
                    && last_line.right_x >= max_right_x * 0.68
                    && !last_line.full_text.ends_with(':');
                if !line_reached_margin {
                    break;
                }

                // Append space and merge runs
                if let Some(last_run) = runs.last_mut() {
                    if !last_run.text.ends_with(' ') {
                        last_run.text.push(' ');
                    }
                }
                runs.extend(line_to_word_runs(next));
                last_line = next;
                i += 1;
            }
        }

        out.push(ExtractedWordBlock::Paragraph {
            kind,
            runs: coalesce_word_runs(runs),
            is_list,
        });
        i += 1;
    }

    out
}

fn try_build_word_table(lines: &[PdfVisualLine]) -> Option<Vec<Vec<String>>> {
    let mut xs: Vec<f64> = lines
        .iter()
        .flat_map(|l| l.segments.iter().map(|s| s.x))
        .collect();
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let mut anchors: Vec<f64> = Vec::new();
    for x in xs {
        if let Some(last) = anchors.last() {
            if (x - *last).abs() <= 18.0 {
                continue;
            }
        }
        anchors.push(x);
    }

    if anchors.len() < 2 || anchors.len() > 12 {
        return None;
    }

    let mut rows = Vec::with_capacity(lines.len());
    for line in lines {
        let mut row = vec![String::new(); anchors.len()];
        for seg in &line.segments {
            let best_col = anchors
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    ((*a - seg.x).abs())
                        .partial_cmp(&((*b - seg.x).abs()))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(idx, _)| idx)
                .unwrap_or(0);
            let seg_text = segment_text(seg);
            if row[best_col].is_empty() {
                row[best_col] = seg_text;
            } else {
                row[best_col].push(' ');
                row[best_col].push_str(&seg_text);
            }
        }
        rows.push(row);
    }
    Some(rows)
}

fn segment_text(seg: &PdfLineSegment) -> String {
    let mut s = String::new();
    for (idx, r) in seg.runs.iter().enumerate() {
        if idx > 0 && !s.ends_with(' ') && !r.text.starts_with(' ') {
            s.push(' ');
        }
        s.push_str(&r.text);
    }
    s.trim().to_string()
}

fn classify_pdf_line(line: &PdfVisualLine, body_size: f64) -> ParagraphKind {
    let len = line.full_text.chars().count();
    if line.avg_font_size >= body_size * 1.45 && len <= 120 {
        ParagraphKind::Heading1
    } else if line.avg_font_size >= body_size * 1.18 && len <= 140 {
        ParagraphKind::Heading2
    } else if line.all_bold
        && line.avg_font_size >= body_size * 0.98
        && len <= 90
        && !line.full_text.ends_with('.')
    {
        ParagraphKind::Heading3
    } else {
        ParagraphKind::Normal
    }
}

fn is_list_like_line(s: &str) -> bool {
    let trimmed = s.trim_start();
    if trimmed.starts_with('\u{2022}')
        || trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with("\u{25AA} ")
        || trimmed.starts_with("\u{25E6} ")
    {
        return true;
    }
    let digits_end = trimmed
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits_end > 0 && digits_end <= 3 {
        let rest = &trimmed[digits_end..];
        if rest.starts_with(". ") || rest.starts_with(") ") {
            return true;
        }
    }
    false
}

fn line_to_word_runs(line: &PdfVisualLine) -> Vec<WordRunOut> {
    let mut runs = Vec::new();
    for (si, seg) in line.segments.iter().enumerate() {
        if si > 0 {
            runs.push(WordRunOut {
                text: "  ".to_string(),
                bold: false,
                italic: false,
            });
        }
        for (ri, r) in seg.runs.iter().enumerate() {
            if ri > 0 {
                let prev_ends_sp = runs
                    .last()
                    .map(|x: &WordRunOut| x.text.ends_with(' '))
                    .unwrap_or(true);
                if !prev_ends_sp && !r.text.starts_with(' ') {
                    runs.push(WordRunOut {
                        text: " ".to_string(),
                        bold: r.is_bold,
                        italic: r.is_italic,
                    });
                }
            }
            runs.push(WordRunOut {
                text: r.text.clone(),
                bold: r.is_bold,
                italic: r.is_italic,
            });
        }
    }
    runs
}

fn coalesce_word_runs(runs: Vec<WordRunOut>) -> Vec<WordRunOut> {
    let mut merged: Vec<WordRunOut> = Vec::new();
    for r in runs {
        if r.text.is_empty() {
            continue;
        }
        if let Some(prev) = merged.last_mut() {
            if prev.bold == r.bold && prev.italic == r.italic {
                prev.text.push_str(&r.text);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

fn build_docx_zip(blocks: &[ExtractedWordBlock]) -> Result<Vec<u8>, String> {
    let document_xml = render_word_document_xml(blocks);
    let styles_xml = WORD_STYLES_XML;
    let content_types_xml = WORD_CONTENT_TYPES_XML;
    let root_rels_xml = WORD_ROOT_RELS_XML;
    let doc_rels_xml = WORD_DOC_RELS_XML;

    let buf = Cursor::new(Vec::new());
    let mut zip = ZipWriter::new(buf);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let entries: &[(&str, &[u8])] = &[
        ("[Content_Types].xml", content_types_xml.as_bytes()),
        ("_rels/.rels", root_rels_xml.as_bytes()),
        ("word/_rels/document.xml.rels", doc_rels_xml.as_bytes()),
        ("word/styles.xml", styles_xml.as_bytes()),
        ("word/document.xml", document_xml.as_bytes()),
    ];

    for (name, data) in entries {
        zip.start_file(*name, opts)
            .map_err(|e| format!("Gagal membuat arsip .docx ({name}): {e}"))?;
        zip.write_all(data)
            .map_err(|e| format!("Gagal menulis isi .docx ({name}): {e}"))?;
    }

    let cursor = zip
        .finish()
        .map_err(|e| format!("Gagal menyelesaikan file .docx: {e}"))?;
    Ok(cursor.into_inner())
}

fn render_word_document_xml(blocks: &[ExtractedWordBlock]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
        <w:body>",
    );

    for block in blocks {
        match block {
            ExtractedWordBlock::PageBreak => {
                xml.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>");
            }
            ExtractedWordBlock::Paragraph {
                kind,
                runs,
                is_list,
            } => {
                xml.push_str("<w:p><w:pPr>");
                match kind {
                    ParagraphKind::Heading1 => xml.push_str("<w:pStyle w:val=\"Heading1\"/>"),
                    ParagraphKind::Heading2 => xml.push_str("<w:pStyle w:val=\"Heading2\"/>"),
                    ParagraphKind::Heading3 => xml.push_str("<w:pStyle w:val=\"Heading3\"/>"),
                    ParagraphKind::Title => xml.push_str("<w:pStyle w:val=\"Title\"/>"),
                    ParagraphKind::Subtitle => xml.push_str("<w:pStyle w:val=\"Subtitle\"/>"),
                    ParagraphKind::Normal => {}
                }
                if *is_list {
                    xml.push_str("<w:ind w:left=\"360\" w:hanging=\"180\"/>");
                }
                xml.push_str("</w:pPr>");

                for run in runs {
                    xml.push_str("<w:r>");
                    if run.bold || run.italic {
                        xml.push_str("<w:rPr>");
                        if run.bold {
                            xml.push_str("<w:b/>");
                        }
                        if run.italic {
                            xml.push_str("<w:i/>");
                        }
                        xml.push_str("</w:rPr>");
                    }
                    xml.push_str("<w:t xml:space=\"preserve\">");
                    push_xml_escaped(&mut xml, &run.text);
                    xml.push_str("</w:t></w:r>");
                }
                xml.push_str("</w:p>");
            }
            ExtractedWordBlock::Table { rows } => {
                let col_count = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
                let col_w = 9000 / col_count;

                xml.push_str("<w:tbl><w:tblPr><w:tblStyle w:val=\"TableGrid\"/>\
                    <w:tblW w:w=\"9000\" w:type=\"dxa\"/>\
                    <w:tblBorders>\
                      <w:top w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"CBD5E1\"/>\
                      <w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"CBD5E1\"/>\
                      <w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"CBD5E1\"/>\
                      <w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"CBD5E1\"/>\
                      <w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"CBD5E1\"/>\
                      <w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"CBD5E1\"/>\
                    </w:tblBorders></w:tblPr><w:tblGrid>");
                for _ in 0..col_count {
                    let _ = write!(xml, "<w:gridCol w:w=\"{col_w}\"/>");
                }
                xml.push_str("</w:tblGrid>");

                for (r_idx, row) in rows.iter().enumerate() {
                    xml.push_str("<w:tr>");
                    for c_idx in 0..col_count {
                        let cell_text = row.get(c_idx).map(String::as_str).unwrap_or("");
                        let _ = write!(
                            xml,
                            "<w:tc><w:tcPr><w:tcW w:w=\"{col_w}\" w:type=\"dxa\"/></w:tcPr><w:p><w:r>"
                        );
                        if r_idx == 0 {
                            xml.push_str("<w:rPr><w:b/></w:rPr>");
                        }
                        xml.push_str("<w:t xml:space=\"preserve\">");
                        push_xml_escaped(&mut xml, cell_text);
                        xml.push_str("</w:t></w:r></w:p></w:tc>");
                    }
                    xml.push_str("</w:tr>");
                }
                xml.push_str("</w:tbl>");
            }
        }
    }

    xml.push_str(
        "<w:sectPr>\
          <w:pgSz w:w=\"11906\" w:h=\"16838\"/>\
          <w:pgMar w:top=\"1134\" w:right=\"1134\" w:bottom=\"1134\" w:left=\"1134\"/>\
        </w:sectPr></w:body></w:document>",
    );
    xml
}

fn push_xml_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
}

fn build_word_preview(
    blocks: &[ExtractedWordBlock],
    total_paragraphs: usize,
    total_tables: usize,
) -> WordPreview {
    let mut preview_blocks = Vec::new();
    for b in blocks {
        if preview_blocks.len() >= 18 {
            break;
        }
        match b {
            ExtractedWordBlock::PageBreak => {}
            ExtractedWordBlock::Paragraph {
                kind,
                runs,
                is_list,
            } => {
                let text: String = runs.iter().map(|r| r.text.as_str()).collect();
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let kind_str = if *is_list {
                    "list"
                } else {
                    match kind {
                        ParagraphKind::Title => "title",
                        ParagraphKind::Subtitle => "subtitle",
                        ParagraphKind::Heading1 => "heading1",
                        ParagraphKind::Heading2 => "heading2",
                        ParagraphKind::Heading3 => "heading3",
                        ParagraphKind::Normal => "paragraph",
                    }
                };
                preview_blocks.push(WordPreviewBlock {
                    kind: kind_str.to_string(),
                    text: trimmed.chars().take(150).collect(),
                    rows: Vec::new(),
                });
            }
            ExtractedWordBlock::Table { rows } => {
                let cropped: Vec<Vec<String>> = rows
                    .iter()
                    .take(5)
                    .map(|r| r.iter().take(5).map(|c| c.chars().take(40).collect()).collect())
                    .collect();
                preview_blocks.push(WordPreviewBlock {
                    kind: "table".to_string(),
                    text: format!("Tabel ({} baris)", rows.len()),
                    rows: cropped,
                });
            }
        }
    }
    WordPreview {
        total_paragraphs,
        total_tables,
        blocks: preview_blocks,
    }
}

const WORD_CONTENT_TYPES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;

const WORD_ROOT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

const WORD_DOC_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

const WORD_STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault>
      <w:rPr>
        <w:rFonts w:ascii="Calibri" w:hAnsi="Calibri"/>
        <w:sz w:val="22"/>
        <w:szCs w:val="22"/>
      </w:rPr>
    </w:rPrDefault>
    <w:pPrDefault>
      <w:pPr>
        <w:spacing w:after="120" w:line="276" w:lineRule="auto"/>
      </w:pPr>
    </w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Title">
    <w:name w:val="Title"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:spacing w:before="80" w:after="200"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="40"/><w:szCs w:val="40"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:outlineLvl w:val="0"/><w:spacing w:before="240" w:after="120"/></w:pPr>
    <w:rPr><w:b/><w:color w:val="115E59"/><w:sz w:val="32"/><w:szCs w:val="32"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading2">
    <w:name w:val="heading 2"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:outlineLvl w:val="1"/><w:spacing w:before="200" w:after="100"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="26"/><w:szCs w:val="26"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading3">
    <w:name w:val="heading 3"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:outlineLvl w:val="2"/><w:spacing w:before="160" w:after="80"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="23"/><w:szCs w:val="23"/></w:rPr>
  </w:style>
  <w:style w:type="table" w:styleId="TableGrid">
    <w:name w:val="Table Grid"/>
  </w:style>
</w:styles>"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_docx_bytes() -> Vec<u8> {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:r><w:t>Laporan Bulanan</w:t></w:r>
    </w:p>
    <w:p>
      <w:r><w:t xml:space="preserve">Halo </w:t></w:r>
      <w:r><w:rPr><w:b/></w:rPr><w:t>ImgKit</w:t></w:r>
      <w:r><w:t xml:space="preserve"> &amp; Word!</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
      <w:r><w:t>Poin pertama</w:t></w:r>
    </w:p>
    <w:tbl>
      <w:tblGrid><w:gridCol w:w="4500"/><w:gridCol w:w="4500"/></w:tblGrid>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Item</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Nilai</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Server</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>120000</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let buf = Cursor::new(Vec::new());
        let mut zip = ZipWriter::new(buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("[Content_Types].xml", opts).unwrap();
        zip.write_all(WORD_CONTENT_TYPES_XML.as_bytes()).unwrap();
        zip.start_file("_rels/.rels", opts).unwrap();
        zip.write_all(WORD_ROOT_RELS_XML.as_bytes()).unwrap();
        zip.start_file("word/styles.xml", opts).unwrap();
        zip.write_all(WORD_STYLES_XML.as_bytes()).unwrap();
        zip.start_file("word/document.xml", opts).unwrap();
        zip.write_all(doc_xml.as_bytes()).unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn test_docx_to_pdf_and_back_to_docx() {
        let docx = sample_docx_bytes();
        let pdf_res = docx_to_pdf(&docx, PdfOrientation::Auto).unwrap();
        assert!(pdf_res.bytes.starts_with(b"%PDF-1.4"));
        assert_eq!(pdf_res.extension, "pdf");
        assert!(pdf_res.source_summary.contains("3 paragraf"));
        assert!(pdf_res.source_summary.contains("1 tabel"));

        let docx_roundtrip = pdf_to_docx(&pdf_res.bytes, true, true).unwrap();
        assert!(docx_roundtrip.bytes.starts_with(b"PK"));
        assert_eq!(docx_roundtrip.extension, "docx");

        // Verify the generated .docx can be read back cleanly and converted back to PDF
        let mut archive = ZipArchive::new(Cursor::new(&docx_roundtrip.bytes)).unwrap();
        let doc_xml = read_zip_entry_string(&mut archive, "word/document.xml").unwrap();
        assert!(doc_xml.contains("Laporan Bulanan"));
        assert!(doc_xml.contains("ImgKit"));
        assert!(doc_xml.contains("Word!"));
        assert!(doc_xml.contains("Server"));
        assert!(doc_xml.contains("120000"));

        let pdf_again = docx_to_pdf(&docx_roundtrip.bytes, PdfOrientation::Portrait).unwrap();
        assert!(pdf_again.bytes.starts_with(b"%PDF-1.4"));
    }

    #[test]
    fn test_legacy_doc_rejected_with_helpful_error() {
        let fake_ole = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        let err = docx_to_pdf(&fake_ole, PdfOrientation::Auto).err().unwrap();
        assert!(err.contains(".docx"));
    }

    #[test]
    fn test_empty_docx_rejected() {
        let empty_xml = r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body></w:body></w:document>"#;
        let buf = Cursor::new(Vec::new());
        let mut zip = ZipWriter::new(buf);
        let opts = SimpleFileOptions::default();
        zip.start_file("word/document.xml", opts).unwrap();
        zip.write_all(empty_xml.as_bytes()).unwrap();
        let bytes = zip.finish().unwrap().into_inner();

        let err = docx_to_pdf(&bytes, PdfOrientation::Auto).err().unwrap();
        assert!(err.contains("kosong"));
    }

    #[test]
    fn test_docx_with_image_numbering_and_page_break() {
        let mut img = image::RgbaImage::new(16, 16);
        for px in img.pixels_mut() {
            *px = image::Rgba([17, 94, 89, 255]);
        }
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .unwrap();

        let numbering_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="10">
    <w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>
  </w:abstractNum>
  <w:num w:numId="2"><w:abstractNumId w:val="10"/></w:num>
</w:numbering>"#;

        let doc_rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdImg1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/logo.png"/>
</Relationships>"#;

        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:jc w:val="center"/></w:pPr>
      <w:r><w:rPr><w:b/><w:i/><w:u w:val="single"/><w:color w:val="115E59"/></w:rPr><w:t>Dokumen Berlogo</w:t></w:r>
    </w:p>
    <w:p>
      <w:r>
        <w:drawing><wp:inline><wp:extent cx="914400" cy="914400"/><a:graphic><a:graphicData><a:blip r:embed="rIdImg1"/></a:graphicData></a:graphic></wp:inline></w:drawing>
      </w:r>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr></w:pPr>
      <w:r><w:t>Langkah satu</w:t></w:r>
    </w:p>
    <w:p>
      <w:r><w:br w:type="page"/><w:t>Halaman kedua</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let buf = Cursor::new(Vec::new());
        let mut zip = ZipWriter::new(buf);
        let opts = SimpleFileOptions::default();
        for (name, data) in [
            ("[Content_Types].xml", WORD_CONTENT_TYPES_XML.as_bytes()),
            ("_rels/.rels", WORD_ROOT_RELS_XML.as_bytes()),
            ("word/_rels/document.xml.rels", doc_rels_xml.as_bytes()),
            ("word/numbering.xml", numbering_xml.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/media/logo.png", png_bytes.as_slice()),
        ] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        let docx = zip.finish().unwrap().into_inner();

        let pdf_res = docx_to_pdf(&docx, PdfOrientation::Auto).unwrap();
        assert_eq!(pdf_res.output_summary, "2 halaman PDF");
        assert!(pdf_res.bytes.windows(b"/DCTDecode".len()).any(|w| w == b"/DCTDecode"));

        let docx_back = pdf_to_docx(&pdf_res.bytes, true, true).unwrap();
        let preview_json = crate::doc_ops::preview_to_json(docx_back.preview.as_ref().unwrap());
        assert!(preview_json.len() <= 8192);
        assert!(preview_json.contains("\"kind\":\"word\""));
        assert!(preview_json.contains("Halaman kedua"));

        let mut archive = ZipArchive::new(Cursor::new(&docx_back.bytes)).unwrap();
        let xml_back = read_zip_entry_string(&mut archive, "word/document.xml").unwrap();
        assert!(xml_back.contains("<w:br w:type=\"page\"/>"));
    }
}
