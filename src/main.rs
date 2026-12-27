mod doc_ops;
mod image_ops;
mod image_pdf_ops;
mod watermark_ops;
mod word_ops;

use doc_ops::{excel_to_pdf, pdf_to_xlsx, preview_to_json, PdfOrientation};
use image_ops::{
    parse_hex_color, process_image, BgRemoveMode, BgRemoveOptions, OutputFormat, ProcessOptions,
};
use image_pdf_ops::{images_to_pdf, PageLayout, MAX_IMAGES};
use watermark_ops::{WatermarkLayout, WatermarkOptions, MAX_TEXT_CHARS};
use word_ops::{docx_to_pdf, pdf_to_docx};
use std::collections::HashMap;
use std::io::Read;
use std::process::Command;
use tiny_http::{Header, Method, Response, Server, StatusCode};

const INDEX_HTML: &str = include_str!("index.html");
const IMG_PDF_JS: &str = include_str!("img_pdf.js");
const MAX_UPLOAD_BYTES: usize = 50 * 1024 * 1024;

fn main() {
    let no_open = std::env::args().any(|a| a == "--no-open");

    let server = Server::http("127.0.0.1:8787")
        .or_else(|_| Server::http("127.0.0.1:0"))
        .expect("Failed to bind local HTTP server");

    let addr = server.server_addr().to_ip().expect("Expected TCP address");
    let url = format!("http://{addr}");
    println!("ImgKit running at {url}");

    if !no_open {
        open_browser(&url);
    }

    for mut request in server.incoming_requests() {
        let url_str = request.url().to_string();
        let (path, query) = match url_str.split_once('?') {
            Some((p, q)) => (p, q),
            None => (url_str.as_str(), ""),
        };

        match (request.method(), path) {
            (Method::Get, "/") => {
                let mut resp = Response::from_string(INDEX_HTML);
                resp.add_header(header("Content-Type", "text/html; charset=utf-8"));
                let _ = request.respond(resp);
            }
            (Method::Get, "/img-pdf.js") => {
                let mut resp = Response::from_string(IMG_PDF_JS);
                resp.add_header(header("Content-Type", "text/javascript; charset=utf-8"));
                let _ = request.respond(resp);
            }
            (Method::Post, "/api/images-to-pdf") => {
                let response = handle_images_to_pdf(&mut request, query);
                let _ = request.respond(response);
            }
            (Method::Post, "/api/process") => {
                let response = handle_process(&mut request, query);
                let _ = request.respond(response);
            }
            (Method::Post, "/api/doc/convert") => {
                let response = handle_doc_convert(&mut request, query);
                let _ = request.respond(response);
            }
            _ => {
                let resp = Response::from_string("Not Found").with_status_code(StatusCode(404));
                let _ = request.respond(resp);
            }
        }
    }
}

fn handle_process(
    request: &mut tiny_http::Request,
    query: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let params = parse_query(query);

    let scale_percent: u32 = params
        .get("scale")
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);

    let remove_bg = params
        .get("remove_bg")
        .map(|s| s == "true" || s == "1")
        .unwrap_or(false);

    let bg_tolerance: u8 = params
        .get("tolerance")
        .and_then(|s| s.parse().ok())
        .unwrap_or(32);

    let bg_mode = match params.get("bg_mode").map(String::as_str).unwrap_or("edge") {
        s => match BgRemoveMode::from_str(s) {
            Ok(m) => m,
            Err(msg) => return error_response(400, &msg),
        },
    };

    let bg_feather: u8 = params
        .get("bg_feather")
        .and_then(|s| s.parse().ok())
        .unwrap_or(2);

    let bg_target_raw = params
        .get("bg_target")
        .map(|s| percent_decode(s))
        .unwrap_or_default();
    let target_color = match parse_hex_color(&bg_target_raw) {
        Ok(c) => c,
        Err(msg) => return error_response(400, &msg),
    };

    let bg_replace_raw = params
        .get("bg_replace")
        .map(|s| percent_decode(s))
        .unwrap_or_default();
    let replace_color = match parse_hex_color(&bg_replace_raw) {
        Ok(c) => c,
        Err(msg) => return error_response(400, &msg),
    };

    let jpeg_quality: u8 = params
        .get("quality")
        .and_then(|s| s.parse().ok())
        .unwrap_or(85);

    let format_str = params.get("format").map(String::as_str).unwrap_or("png");
    let output_format = match OutputFormat::from_str(format_str) {
        Ok(f) => f,
        Err(msg) => return error_response(400, &msg),
    };

    let grayscale = is_true(params.get("grayscale"));

    let watermark = if is_true(params.get("watermark")) {
        let text = params.get("wm_text").map(|s| percent_decode(s)).unwrap_or_default();
        if text.trim().is_empty() {
            return error_response(400, "Teks watermark tidak boleh kosong.");
        }
        if text.trim().chars().count() > MAX_TEXT_CHARS {
            return error_response(400, &format!("Teks watermark maksimal {MAX_TEXT_CHARS} karakter."));
        }
        let layout = match WatermarkLayout::from_str(params.get("wm_layout").map(String::as_str).unwrap_or("tile")) {
            Ok(l) => l,
            Err(msg) => return error_response(400, &msg),
        };
        Some(WatermarkOptions {
            text,
            opacity_percent: params.get("wm_opacity").and_then(|s| s.parse().ok()).unwrap_or(40),
            size_percent: params.get("wm_size").and_then(|s| s.parse().ok()).unwrap_or(6),
            layout,
        })
    } else {
        None
    };

    let body = match read_request_body(request, "gambar") {
        Ok(b) => b,
        Err((code, msg)) => return error_response(code, &msg),
    };

    let opts = ProcessOptions {
        scale_percent,
        remove_bg,
        bg_options: BgRemoveOptions {
            tolerance: bg_tolerance,
            mode: bg_mode,
            target_color,
            feather: bg_feather,
            replace_color,
        },
        jpeg_quality,
        output_format,
        grayscale,
        watermark,
    };

    match process_image(&body, opts) {
        Ok(res) => {
            let mut resp = Response::from_data(res.bytes);
            resp.add_header(header("Content-Type", res.mime_type));
            resp.add_header(header(
                "X-Original-Size",
                &format!("{}x{}", res.original_width, res.original_height),
            ));
            resp.add_header(header("X-Output-Size", &format!("{}x{}", res.width, res.height)));
            resp.add_header(header("X-Output-Ext", res.extension));
            resp
        }
        Err(msg) => error_response(400, &msg),
    }
}

fn handle_doc_convert(
    request: &mut tiny_http::Request,
    query: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let params = parse_query(query);
    let direction = params
        .get("direction")
        .map(String::as_str)
        .unwrap_or("pdf-to-xlsx");
    let merge_sheets = params
        .get("merge_sheets")
        .map(|s| s == "true" || s == "1")
        .unwrap_or(false);
    let page_breaks = params
        .get("page_breaks")
        .map(|s| s == "true" || s == "1")
        .unwrap_or(true);
    let unwrap_paragraphs = params
        .get("unwrap_paragraphs")
        .map(|s| s == "true" || s == "1")
        .unwrap_or(true);
    let orientation_str = params
        .get("orientation")
        .map(String::as_str)
        .unwrap_or("auto");
    let orientation = match PdfOrientation::from_str(orientation_str) {
        Ok(o) => o,
        Err(msg) => return error_response(400, &msg),
    };
    let filename = params
        .get("filename")
        .map(|s| percent_decode(s))
        .unwrap_or_default();

    let body = match read_request_body(request, "dokumen") {
        Ok(b) => b,
        Err((code, msg)) => return error_response(code, &msg),
    };

    let result = match direction {
        "pdf-to-xlsx" => pdf_to_xlsx(&body, merge_sheets),
        "xlsx-to-pdf" => excel_to_pdf(&body, &filename, orientation),
        "docx-to-pdf" => docx_to_pdf(&body, orientation),
        "pdf-to-docx" => pdf_to_docx(&body, page_breaks, unwrap_paragraphs),
        other => Err(format!("Mode konversi tidak dikenal: {other}")),
    };

    match result {
        Ok(res) => {
            let mut resp = Response::from_data(res.bytes);
            resp.add_header(header("Content-Type", res.mime_type));
            resp.add_header(header("X-Output-Ext", res.extension));
            resp.add_header(header("X-Source-Summary", &res.source_summary));
            resp.add_header(header("X-Output-Summary", &res.output_summary));
            if let Some(preview) = res.preview.as_ref() {
                let json = preview_to_json(preview);
                if json.len() <= 8192 {
                    resp.add_header(header("X-Doc-Preview", &base64_encode(json.as_bytes())));
                }
            }
            resp
        }
        Err(msg) => error_response(400, &msg),
    }
}

/// Body is the images concatenated in order; `sizes` lists each image's byte length.
fn handle_images_to_pdf(
    request: &mut tiny_http::Request,
    query: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let params = parse_query(query);
    let layout = match PageLayout::from_str(params.get("layout").map(String::as_str).unwrap_or("a4")) {
        Ok(l) => l,
        Err(msg) => return error_response(400, &msg),
    };
    let sizes: Result<Vec<usize>, _> = percent_decode(params.get("sizes").map(String::as_str).unwrap_or(""))
        .split(',')
        .map(|s| s.trim().parse::<usize>())
        .collect();
    let sizes = match sizes {
        Ok(s) if !s.is_empty() && s.len() <= MAX_IMAGES && s.iter().all(|&n| n > 0) => s,
        Ok(s) if s.len() > MAX_IMAGES => {
            return error_response(400, &format!("Maksimal {MAX_IMAGES} gambar per PDF."))
        }
        _ => return error_response(400, "Daftar ukuran gambar tidak valid."),
    };

    let body = match read_request_body(request, "gambar") {
        Ok(b) => b,
        Err((code, msg)) => return error_response(code, &msg),
    };
    if sizes.iter().sum::<usize>() != body.len() {
        return error_response(400, "Data gambar tidak lengkap, coba unggah ulang.");
    }

    let mut parts = Vec::with_capacity(sizes.len());
    let mut start = 0;
    for n in sizes {
        parts.push(&body[start..start + n]);
        start += n;
    }

    match images_to_pdf(&parts, layout) {
        Ok(res) => {
            let mut resp = Response::from_data(res.bytes);
            resp.add_header(header("Content-Type", "application/pdf"));
            resp.add_header(header("X-Output-Ext", "pdf"));
            resp.add_header(header("X-Page-Count", &res.page_count.to_string()));
            resp
        }
        Err(msg) => error_response(400, &msg),
    }
}

fn is_true(v: Option<&String>) -> bool {
    v.map(|s| s == "true" || s == "1").unwrap_or(false)
}

fn read_request_body(
    request: &mut tiny_http::Request,
    label: &str,
) -> Result<Vec<u8>, (u16, String)> {
    let mut body = Vec::new();
    let mut limited = request.as_reader().take((MAX_UPLOAD_BYTES + 1) as u64);
    if let Err(e) = limited.read_to_end(&mut body) {
        return Err((400, format!("Gagal membaca data {label}: {e}")));
    }
    if body.is_empty() {
        return Err((400, format!("Tidak ada data {label} yang diterima.")));
    }
    if body.len() > MAX_UPLOAD_BYTES {
        return Err((413, format!("Ukuran {label} melebihi batas 50 MB.")));
    }
    Ok(body)
}

fn error_response(code: u16, msg: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut resp = Response::from_data(msg.as_bytes().to_vec()).with_status_code(StatusCode(code));
    resp.add_header(header("Content-Type", "text/plain; charset=utf-8"));
    resp
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid HTTP header")
}

fn parse_query(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    map
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn open_browser(url: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}
