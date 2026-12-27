//! Pure zero-dependency Chrome DevTools Protocol (CDP) transports:
//! - `--inspect-stdio`: newline-delimited JSON-RPC over stdin/stdout
//! - `--inspect[=HOST:PORT]`: HTTP `/json/version`, `/json` + RFC6455 WebSocket server

use std::io::{self, BufRead, Read, Write};
use std::net::{TcpListener, TcpStream};

const WS_MAGIC_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Format a JSON-RPC error response if the engine dispatch fails.
pub fn cdp_error_json(msg: &str) -> String {
    format!(
        "{{\"error\":{{\"code\":-32000,\"message\":{}}}}}",
        escape_json_str(msg)
    )
}

/// Run newline-delimited CDP JSON-RPC over arbitrary `BufRead` / `Write` streams.
pub fn run_cdp_stdio_io<R, W, F>(reader: &mut R, writer: &mut W, mut dispatch: F) -> io::Result<()>
where
    R: BufRead,
    W: Write,
    F: FnMut(&str) -> Result<String, String>,
{
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match dispatch(trimmed) {
            Ok(json) => json,
            Err(err) => cdp_error_json(&err),
        };
        let single_line = resp.replace('\n', " ").replace('\r', "");
        writeln!(writer, "{single_line}")?;
        writer.flush()?;
    }
    Ok(())
}

/// Run `--inspect-stdio`: reads newline-delimited CDP JSON messages from stdin,
/// dispatches each via `dispatch`, and prints each JSON response line on stdout.
pub fn run_cdp_stdio<F>(dispatch: F) -> io::Result<()>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut r = stdin.lock();
    let mut w = stdout.lock();
    run_cdp_stdio_io(&mut r, &mut w, dispatch)
}

/// Pure-Rust SHA-1 (FIPS 180-4), used exclusively for RFC6455 WebSocket handshake.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

/// Pure-Rust standard Base64 encoder (RFC 4648).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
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

/// Compute RFC6455 `Sec-WebSocket-Accept` from `Sec-WebSocket-Key`.
pub fn compute_ws_accept(sec_ws_key: &str) -> String {
    let mut combined = String::with_capacity(sec_ws_key.len() + WS_MAGIC_GUID.len());
    combined.push_str(sec_ws_key.trim());
    combined.push_str(WS_MAGIC_GUID);
    let digest = sha1(combined.as_bytes());
    base64_encode(&digest)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsFrame {
    pub fin: bool,
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// Read one RFC6455 WebSocket frame from `stream`.
pub fn read_ws_frame<R: Read>(stream: &mut R) -> io::Result<Option<WsFrame>> {
    let mut header = [0u8; 2];
    match stream.read_exact(&mut header) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }

    let fin = (header[0] & 0x80) != 0;
    let opcode = header[0] & 0x0F;
    let masked = (header[1] & 0x80) != 0;
    let len7 = (header[1] & 0x7F) as u64;

    let payload_len: usize = match len7 {
        0..=125 => len7 as usize,
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext)?;
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext)?;
            let raw = u64::from_be_bytes(ext);
            if raw > 16 * 1024 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "WebSocket frame exceeds 16 MiB limit",
                ));
            }
            raw as usize
        }
        _ => unreachable!(),
    };

    let mask_key = if masked {
        let mut m = [0u8; 4];
        stream.read_exact(&mut m)?;
        Some(m)
    } else {
        None
    };

    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        stream.read_exact(&mut payload)?;
    }
    if let Some(mask) = mask_key {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }

    Ok(Some(WsFrame {
        fin,
        opcode,
        payload,
    }))
}

/// Write an unmasked server-to-client RFC6455 WebSocket frame.
pub fn write_ws_frame<W: Write>(stream: &mut W, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let mut header = Vec::with_capacity(10);
    header.push(0x80 | (opcode & 0x0F));
    let len = payload.len();
    if len <= 125 {
        header.push(len as u8);
    } else if len <= 65535 {
        header.push(126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    stream.write_all(&header)?;
    stream.write_all(payload)?;
    stream.flush()
}

fn read_http_request(stream: &mut TcpStream) -> io::Result<Option<String>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 256];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 16384 {
            break;
        }
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

fn send_http_json(stream: &mut TcpStream, status: &str, body: &str) -> io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json; charset=UTF-8\r\n\
         Cache-Control: no-cache\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        body.len()
    );
    stream.write_all(resp.as_bytes())?;
    stream.flush()
}

/// Handle a single accepted TCP client connection (HTTP `/json*` or RFC6455 WebSocket CDP).
pub fn handle_cdp_connection<F>(
    mut stream: TcpStream,
    bound_addr: &str,
    engine_name: &str,
    engine_version: &str,
    dispatch: &mut F,
) -> io::Result<()>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let Some(req) = read_http_request(&mut stream)? else {
        return Ok(());
    };
    let mut lines = req.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");

    let mut ws_key: Option<String> = None;
    let mut is_ws_upgrade = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let k_lower = k.trim().to_ascii_lowercase();
            let v_trim = v.trim();
            if k_lower == "upgrade" && v_trim.eq_ignore_ascii_case("websocket") {
                is_ws_upgrade = true;
            } else if k_lower == "sec-websocket-key" {
                ws_key = Some(v_trim.to_string());
            }
        }
    }

    if is_ws_upgrade {
        if let Some(key) = ws_key {
            let accept = compute_ws_accept(&key);
            let handshake = format!(
                "HTTP/1.1 101 Switching Protocols\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\
                 \r\n"
            );
            stream.write_all(handshake.as_bytes())?;
            stream.flush()?;

            let mut fragmented_text: Vec<u8> = Vec::new();
            let mut in_text_fragment = false;

            while let Some(frame) = read_ws_frame(&mut stream)? {
                match frame.opcode {
                    0x1 => {
                        // Text frame
                        if frame.fin {
                            let msg = String::from_utf8_lossy(&frame.payload);
                            let reply = match dispatch(msg.trim()) {
                                Ok(json) => json,
                                Err(err) => cdp_error_json(&err),
                            };
                            write_ws_frame(&mut stream, 0x1, reply.as_bytes())?;
                        } else {
                            fragmented_text.clear();
                            fragmented_text.extend_from_slice(&frame.payload);
                            in_text_fragment = true;
                        }
                    }
                    0x0 if in_text_fragment => {
                        fragmented_text.extend_from_slice(&frame.payload);
                        if frame.fin {
                            let msg = String::from_utf8_lossy(&fragmented_text);
                            let reply = match dispatch(msg.trim()) {
                                Ok(json) => json,
                                Err(err) => cdp_error_json(&err),
                            };
                            write_ws_frame(&mut stream, 0x1, reply.as_bytes())?;
                            fragmented_text.clear();
                            in_text_fragment = false;
                        }
                    }
                    0x8 => {
                        // Close
                        let _ = write_ws_frame(&mut stream, 0x8, &[]);
                        break;
                    }
                    0x9 => {
                        // Ping -> Pong
                        write_ws_frame(&mut stream, 0xA, &frame.payload)?;
                    }
                    0xA => {
                        // Pong -> ignore
                    }
                    _ => {}
                }
            }
            return Ok(());
        }
    }

    let ws_url = format!("ws://{bound_addr}/gjs-v8");
    if method == "GET" && path == "/json/version" {
        let body = format!(
            "{{\"Browser\":{},\"Protocol-Version\":\"1.3\",\"V8-Version\":{},\"webSocketDebuggerUrl\":{}}}",
            escape_json_str(&format!("gjs-v8/0.3.0 ({engine_name})")),
            escape_json_str(engine_version),
            escape_json_str(&ws_url)
        );
        return send_http_json(&mut stream, "200 OK", &body);
    }

    if method == "GET" && (path == "/json" || path == "/json/list") {
        let body = format!(
            "[{{\"description\":\"gjs-v8 inspector target\",\"devtoolsFrontendUrl\":\"devtools://devtools/bundled/js_app.html?ws={bound_addr}/gjs-v8\",\"id\":\"gjs-v8\",\"title\":\"gjs-v8\",\"type\":\"node\",\"url\":\"file:///gjs-v8\",\"webSocketDebuggerUrl\":{}}}]",
            escape_json_str(&ws_url)
        );
        return send_http_json(&mut stream, "200 OK", &body);
    }

    send_http_json(&mut stream, "404 Not Found", "{\"error\":\"Not Found\"}")
}

/// Bind and run the pure-Rust HTTP + RFC6455 WebSocket CDP inspector server on `addr`
/// (e.g. `"127.0.0.1:9229"`).
pub fn run_cdp_tcp_server<F>(
    addr: &str,
    engine_name: &str,
    engine_version: &str,
    mut dispatch: F,
) -> io::Result<()>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let listener = TcpListener::bind(addr)?;
    let bound_addr = listener.local_addr()?.to_string();
    eprintln!("Debugger listening on ws://{bound_addr}/gjs-v8");
    eprintln!("Inspector HTTP metadata: http://{bound_addr}/json/version");

    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                if let Err(e) = handle_cdp_connection(
                    stream,
                    &bound_addr,
                    engine_name,
                    engine_version,
                    &mut dispatch,
                ) {
                    eprintln!("gjs-v8 inspector connection error: {e}");
                }
            }
            Err(e) => {
                eprintln!("gjs-v8 inspector accept error: {e}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::thread;

    #[test]
    fn rfc6455_websocket_accept_vector() {
        // Exact test vector from RFC 6455 Section 1.3
        let accept = compute_ws_accept("dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn cdp_stdio_roundtrip() {
        let input = "{\"id\":1,\"method\":\"Runtime.evaluate\"}\n\n{\"id\":2,\"method\":\"bad\"}\n";
        let mut reader = Cursor::new(input.as_bytes());
        let mut output: Vec<u8> = Vec::new();
        run_cdp_stdio_io(&mut reader, &mut output, |msg| {
            if msg.contains("\"bad\"") {
                Err("unknown method".into())
            } else {
                Ok("{\"id\":1,\"result\":{\"value\":42}}".into())
            }
        })
        .unwrap();
        let out_str = String::from_utf8(output).unwrap();
        let lines: Vec<&str> = out_str.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "{\"id\":1,\"result\":{\"value\":42}}");
        assert!(lines[1].contains("unknown method"));
    }

    #[test]
    fn ws_masked_frame_decode_and_server_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let addr_str = addr.to_string();

        let server = thread::spawn(move || {
            let mut dispatch = |msg: &str| -> Result<String, String> {
                Ok(format!("{{\"echo\":{}}}", msg))
            };
            // Serve 3 sequential connections: /json/version, /json, and WebSocket
            for _ in 0..3 {
                let (stream, _) = listener.accept().unwrap();
                handle_cdp_connection(stream, &addr_str, "V8", "13.0", &mut dispatch).unwrap();
            }
        });

        // 1. GET /json/version
        {
            let mut c = TcpStream::connect(addr).unwrap();
            c.write_all(b"GET /json/version HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let mut resp = String::new();
            c.read_to_string(&mut resp).unwrap();
            assert!(resp.contains("200 OK"), "resp={resp}");
            assert!(resp.contains("webSocketDebuggerUrl"), "resp={resp}");
        }

        // 2. GET /json
        {
            let mut c = TcpStream::connect(addr).unwrap();
            c.write_all(b"GET /json HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let mut resp = String::new();
            c.read_to_string(&mut resp).unwrap();
            assert!(resp.contains("200 OK"), "resp={resp}");
            assert!(resp.contains("\"type\":\"node\""), "resp={resp}");
        }

        // 3. WebSocket upgrade + masked text frame + close
        {
            let mut c = TcpStream::connect(addr).unwrap();
            c.write_all(
                b"GET /gjs-v8 HTTP/1.1\r\n\
                  Host: localhost\r\n\
                  Upgrade: websocket\r\n\
                  Connection: Upgrade\r\n\
                  Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                  Sec-WebSocket-Version: 13\r\n\r\n",
            )
            .unwrap();
            let mut hs = [0u8; 256];
            let n = c.read(&mut hs).unwrap();
            let hs_str = String::from_utf8_lossy(&hs[..n]);
            assert!(hs_str.contains("101 Switching Protocols"), "hs={hs_str}");
            assert!(
                hs_str.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
                "hs={hs_str}"
            );

            // Send masked client text frame: {"id":7}
            let payload = b"{\"id\":7}";
            let mask = [0x12u8, 0x34, 0x56, 0x78];
            let mut frame = vec![0x81u8, 0x80 | (payload.len() as u8)];
            frame.extend_from_slice(&mask);
            for (i, &b) in payload.iter().enumerate() {
                frame.push(b ^ mask[i % 4]);
            }
            c.write_all(&frame).unwrap();
            c.flush().unwrap();

            let reply = read_ws_frame(&mut c).unwrap().unwrap();
            assert_eq!(reply.opcode, 0x1);
            assert_eq!(
                String::from_utf8(reply.payload).unwrap(),
                "{\"echo\":{\"id\":7}}"
            );

            // Send masked close frame
            c.write_all(&[0x88, 0x80, 0, 0, 0, 0]).unwrap();
        }

        server.join().unwrap();
    }
}
