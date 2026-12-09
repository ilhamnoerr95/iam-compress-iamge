mod image_ops;

use image_ops::{process_image, OutputFormat, ProcessOptions};
use std::collections::HashMap;
use std::io::Read;
use std::process::Command;
use tiny_http::{Header, Method, Response, Server, StatusCode};

const INDEX_HTML: &str = include_str!("index.html");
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
            (Method::Post, "/api/process") => {
                let response = handle_process(&mut request, query);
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

    let format_str = params.get("format").map(String::as_str).unwrap_or("png");
    let output_format = match OutputFormat::from_str(format_str) {
        Ok(f) => f,
        Err(msg) => return error_response(400, &msg),
    };

    let mut body = Vec::new();
    let mut limited = request.as_reader().take((MAX_UPLOAD_BYTES + 1) as u64);
    if let Err(e) = limited.read_to_end(&mut body) {
        return error_response(400, &format!("Failed to read request body: {e}"));
    }
    if body.is_empty() {
        return error_response(400, "No image data received.");
    }
    if body.len() > MAX_UPLOAD_BYTES {
        return error_response(413, "Image exceeds 50 MB limit.");
    }

    let opts = ProcessOptions {
        scale_percent,
        remove_bg,
        bg_tolerance,
        output_format,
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
