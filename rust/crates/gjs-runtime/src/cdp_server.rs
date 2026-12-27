//! Pure zero-dependency Chrome DevTools Protocol (CDP) transports:
//! - `--inspect-stdio`: newline-delimited JSON-RPC over stdin/stdout
//! - `--inspect[=HOST:PORT]` / `--inspect-brk[=HOST:PORT]`: concurrent HTTP `/json/version`,
//!   `/json`, `/json/list` + full-duplex multi-frame RFC6455 WebSocket live inspector server

use crate::manager::GjsRuntimeManager;
use gjs_engine_abi::raw::{GjsEngineContext, GjsInspectorCallbacks};
use gjs_engine_abi::{EngineContext, RawInspectorInterruptHandle};
use std::cell::UnsafeCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::{self, BufRead, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::raw::c_char;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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

/// Pure helper: parse `--inspect` / `--inspect-brk` value into a `HOST:PORT` bind address.
pub fn parse_inspect_addr(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        "127.0.0.1:9229".to_string()
    } else if !trimmed.contains(':') {
        format!("127.0.0.1:{trimmed}")
    } else {
        trimmed.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequestHead {
    pub method: String,
    pub path: String,
    pub is_ws_upgrade: bool,
    pub ws_key: Option<String>,
}

/// Pure helper: parse HTTP/1.1 request line and WebSocket upgrade headers.
pub fn parse_http_request_head(req: &str) -> HttpRequestHead {
    let mut lines = req.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();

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

    HttpRequestHead {
        method,
        path,
        is_ws_upgrade,
        ws_key,
    }
}

/// Pure helper: format `/json/version` response payload.
pub fn format_json_version(bound_addr: &str, engine_name: &str, engine_version: &str) -> String {
    let ws_url = format!("ws://{bound_addr}/gjs-v8");
    format!(
        "{{\"Browser\":{},\"Protocol-Version\":\"1.3\",\"V8-Version\":{},\"webSocketDebuggerUrl\":{}}}",
        escape_json_str(&format!("gjs-v8/0.3.0 ({engine_name})")),
        escape_json_str(engine_version),
        escape_json_str(&ws_url)
    )
}

/// Pure helper: format `/json` and `/json/list` response payload.
pub fn format_json_list(bound_addr: &str, target_title: &str, target_url: &str) -> String {
    let ws_url = format!("ws://{bound_addr}/gjs-v8");
    let frontend_url = format!("devtools://devtools/bundled/js_app.html?ws={bound_addr}/gjs-v8");
    format!(
        "[{{\"description\":\"gjs-v8 inspector target\",\"devtoolsFrontendUrl\":{},\"id\":\"gjs-v8\",\"title\":{},\"type\":\"node\",\"url\":{},\"webSocketDebuggerUrl\":{}}}]",
        escape_json_str(&frontend_url),
        escape_json_str(target_title),
        escape_json_str(target_url),
        escape_json_str(&ws_url)
    )
}

/// Pure helper: format RFC6455 HTTP 101 WebSocket handshake response.
pub fn format_ws_handshake_response(sec_ws_key: &str) -> String {
    let accept = compute_ws_accept(sec_ws_key);
    format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         \r\n"
    )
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
    let head = parse_http_request_head(&req);

    if head.is_ws_upgrade {
        if let Some(key) = head.ws_key {
            let handshake = format_ws_handshake_response(&key);
            stream.write_all(handshake.as_bytes())?;
            stream.flush()?;

            let mut fragmented_text: Vec<u8> = Vec::new();
            let mut in_text_fragment = false;

            while let Some(frame) = read_ws_frame(&mut stream)? {
                match frame.opcode {
                    0x1 => {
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
                        let _ = write_ws_frame(&mut stream, 0x8, &[]);
                        break;
                    }
                    0x9 => {
                        write_ws_frame(&mut stream, 0xA, &frame.payload)?;
                    }
                    0xA => {}
                    _ => {}
                }
            }
            return Ok(());
        }
    }

    if head.method == "GET" && head.path == "/json/version" {
        let body = format_json_version(bound_addr, engine_name, engine_version);
        return send_http_json(&mut stream, "200 OK", &body);
    }

    if head.method == "GET" && (head.path == "/json" || head.path == "/json/list") {
        let body = format_json_list(bound_addr, "gjs-v8", "file:///gjs-v8");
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

/* ---------------- Full-Duplex Multi-Frame Live CDP Inspector Server ---------------- */

enum IncomingEvent {
    Message(String),
    ClientConnected(u64),
    ClientDisconnected(u64),
}

struct LiveCdpState {
    bound_addr: String,
    engine_name: String,
    engine_version: String,
    target_title: String,
    target_url: String,

    writer: Mutex<Option<(u64, TcpStream)>>,
    next_gen: AtomicU64,
    queue: Mutex<VecDeque<IncomingEvent>>,
    condvar: Condvar,

    connected: AtomicBool,
    waiting_for_debugger: AtomicBool,
    paused_waiting: AtomicBool,
    session_needs_reset: AtomicBool,
    shutting_down: AtomicBool,
    wakeup_pending: AtomicBool,
    in_drain: AtomicBool,

    interrupt_target: Mutex<Option<RawInspectorInterruptHandle>>,
    /// Heap-allocated `EngineContext` clone, ONLY dereferenced on the JS main thread,
    /// cleared and freed during `LiveCdpServer::shutdown` after all background threads join.
    main_ctx: AtomicPtr<EngineContext>,
    /// Last UTF-8 message handed to C++ `wait_for_message_cb` (JS main thread only).
    last_wait_buf: UnsafeCell<String>,
    reader_threads: Mutex<Vec<JoinHandle<()>>>,
}

unsafe impl Send for LiveCdpState {}
unsafe impl Sync for LiveCdpState {}

struct PauseFlagGuard<'a>(&'a AtomicBool);
impl<'a> PauseFlagGuard<'a> {
    fn new(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::Release);
        Self(flag)
    }
}
impl Drop for PauseFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct DrainGuard<'a>(&'a AtomicBool);
impl Drop for DrainGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn schedule_main_thread_wakeup(state: &Arc<LiveCdpState>) {
    if state.shutting_down.load(Ordering::Acquire) {
        return;
    }
    if state
        .wakeup_pending
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    // 1. Wake running V8 JS via thread-safe `v8::Isolate::RequestInterrupt`.
    if let Ok(guard) = state.interrupt_target.lock() {
        if let Some(handle) = *guard {
            let ud = Arc::as_ptr(state) as *mut c_void;
            unsafe {
                let _ = handle.request_interrupt(Some(rust_interrupt_drain_cb), ud);
            }
        }
    }

    // 2. Wake sleeping GLib MainLoop via thread-safe `g_main_context_invoke_full`.
    let state_for_glib = Arc::clone(state);
    gjs_gi::invoke_on_main_context(move || {
        drain_pending_events(&state_for_glib);
    });
}

unsafe extern "C" fn rust_interrupt_drain_cb(_ctx: *mut GjsEngineContext, userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    let state = &*(userdata as *const LiveCdpState);
    drain_pending_events_ref(state);
}

fn drain_pending_events(state: &Arc<LiveCdpState>) {
    drain_pending_events_ref(state.as_ref());
}

fn drain_pending_events_ref(state: &LiveCdpState) {
    if state.shutting_down.load(Ordering::Acquire) {
        return;
    }
    if state
        .in_drain
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let _guard = DrainGuard(&state.in_drain);

    let ctx_ptr = state.main_ctx.load(Ordering::Acquire);
    if ctx_ptr.is_null() {
        return;
    }
    // SAFETY: `drain_pending_events_ref` runs exclusively on the JS main thread
    // while `LiveCdpServer` keeps `main_ctx` alive (freed only after all threads join).
    let ctx = unsafe { &*ctx_ptr };

    // Clear wakeup flag BEFORE reading the queue so any event arriving concurrently
    // schedules a fresh wakeup with zero lost signals.
    state.wakeup_pending.store(false, Ordering::Release);

    loop {
        if state.shutting_down.load(Ordering::Acquire) {
            break;
        }
        let next = {
            let mut q = state.queue.lock().unwrap();
            q.pop_front()
        };
        let Some(ev) = next else {
            break;
        };
        match ev {
            IncomingEvent::ClientConnected(_gen) => {
                if state.session_needs_reset.swap(false, Ordering::AcqRel) {
                    let wait = state.waiting_for_debugger.load(Ordering::Acquire);
                    let _ = ctx.inspector_reset_session(wait);
                }
            }
            IncomingEvent::ClientDisconnected(_gen) => {
                state.session_needs_reset.store(false, Ordering::Release);
                let wait = state.waiting_for_debugger.load(Ordering::Acquire);
                let _ = ctx.inspector_reset_session(wait);
            }
            IncomingEvent::Message(msg) => {
                if state.session_needs_reset.swap(false, Ordering::AcqRel) {
                    let wait = state.waiting_for_debugger.load(Ordering::Acquire);
                    let _ = ctx.inspector_reset_session(wait);
                }
                let _ = ctx.inspector_dispatch_message(&msg);
            }
        }
    }
}

unsafe extern "C" fn live_send_message_cb(
    message_json: *const c_char,
    len: usize,
    userdata: *mut c_void,
) {
    if userdata.is_null() || message_json.is_null() || len == 0 {
        return;
    }
    let state = &*(userdata as *const LiveCdpState);
    let bytes = std::slice::from_raw_parts(message_json as *const u8, len);
    if let Ok(mut guard) = state.writer.lock() {
        if let Some((_, ref mut stream)) = *guard {
            let _ = write_ws_frame(stream, 0x1, bytes);
        }
    }
}

unsafe extern "C" fn live_wait_for_message_cb(
    out_msg: *mut *const c_char,
    out_len: *mut usize,
    userdata: *mut c_void,
) -> bool {
    if out_msg.is_null() || out_len.is_null() || userdata.is_null() {
        return false;
    }
    *out_msg = std::ptr::null();
    *out_len = 0;

    let state = &*(userdata as *const LiveCdpState);
    let _pause_guard = PauseFlagGuard::new(&state.paused_waiting);

    let mut q = state.queue.lock().unwrap();
    loop {
        if state.shutting_down.load(Ordering::Acquire) {
            return false;
        }
        if let Some(ev) = q.pop_front() {
            match ev {
                IncomingEvent::Message(msg) => {
                    let slot = &mut *state.last_wait_buf.get();
                    *slot = msg;
                    *out_msg = slot.as_ptr() as *const c_char;
                    *out_len = slot.len();
                    return true;
                }
                IncomingEvent::ClientConnected(_) => {
                    continue;
                }
                IncomingEvent::ClientDisconnected(_) => {
                    // Client disconnected while paused: auto-resume V8 and mark session for reset.
                    state.session_needs_reset.store(true, Ordering::Release);
                    return false;
                }
            }
        }
        if !state.connected.load(Ordering::Acquire) {
            state.session_needs_reset.store(true, Ordering::Release);
            return false;
        }
        q = state.condvar.wait(q).unwrap();
    }
}

unsafe extern "C" fn live_run_if_waiting_cb(userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    let state = &*(userdata as *const LiveCdpState);
    state.waiting_for_debugger.store(false, Ordering::Release);
    state.condvar.notify_all();
}

fn run_ws_reader_thread(mut read_stream: TcpStream, my_gen: u64, state: Arc<LiveCdpState>) {
    let mut fragmented_text: Vec<u8> = Vec::new();
    let mut in_text_fragment = false;

    loop {
        if state.shutting_down.load(Ordering::Acquire) {
            break;
        }
        let frame = match read_ws_frame(&mut read_stream) {
            Ok(Some(f)) => f,
            Ok(None) | Err(_) => break,
        };
        match frame.opcode {
            0x1 => {
                if frame.fin {
                    let msg = String::from_utf8_lossy(&frame.payload).trim().to_string();
                    if !msg.is_empty() {
                        push_incoming_message(&state, msg);
                    }
                } else {
                    fragmented_text.clear();
                    fragmented_text.extend_from_slice(&frame.payload);
                    in_text_fragment = true;
                }
            }
            0x0 if in_text_fragment => {
                fragmented_text.extend_from_slice(&frame.payload);
                if frame.fin {
                    let msg = String::from_utf8_lossy(&fragmented_text).trim().to_string();
                    fragmented_text.clear();
                    in_text_fragment = false;
                    if !msg.is_empty() {
                        push_incoming_message(&state, msg);
                    }
                }
            }
            0x8 => {
                if let Ok(mut w) = state.writer.lock() {
                    if let Some((g, ref mut stream)) = *w {
                        if g == my_gen {
                            let _ = write_ws_frame(stream, 0x8, &[]);
                        }
                    }
                }
                break;
            }
            0x9 => {
                if let Ok(mut w) = state.writer.lock() {
                    if let Some((g, ref mut stream)) = *w {
                        if g == my_gen {
                            let _ = write_ws_frame(stream, 0xA, &frame.payload);
                        }
                    }
                }
            }
            0xA => {}
            _ => {}
        }
    }

    // Clear writer if it still belongs to this connection generation.
    let mut became_disconnected = false;
    if let Ok(mut w) = state.writer.lock() {
        if let Some((g, _)) = *w {
            if g == my_gen {
                if let Some((_, s)) = w.take() {
                    let _ = s.shutdown(Shutdown::Both);
                }
                state.connected.store(false, Ordering::Release);
                became_disconnected = true;
            }
        }
    }
    if became_disconnected {
        {
            let mut q = state.queue.lock().unwrap();
            q.push_back(IncomingEvent::ClientDisconnected(my_gen));
        }
        state.condvar.notify_all();
        if !state.paused_waiting.load(Ordering::Acquire)
            && !state.waiting_for_debugger.load(Ordering::Acquire)
        {
            schedule_main_thread_wakeup(&state);
        }
    }
}

fn push_incoming_message(state: &Arc<LiveCdpState>, msg: String) {
    {
        let mut q = state.queue.lock().unwrap();
        q.push_back(IncomingEvent::Message(msg));
    }
    state.condvar.notify_all();
    if !state.paused_waiting.load(Ordering::Acquire)
        && !state.waiting_for_debugger.load(Ordering::Acquire)
    {
        schedule_main_thread_wakeup(state);
    }
}

fn run_accept_loop(listener: TcpListener, state: Arc<LiveCdpState>) {
    for incoming in listener.incoming() {
        if state.shutting_down.load(Ordering::Acquire) {
            break;
        }
        let Ok(mut stream) = incoming else {
            continue;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let Ok(Some(req)) = read_http_request(&mut stream) else {
            continue;
        };
        if state.shutting_down.load(Ordering::Acquire) {
            break;
        }

        let head = parse_http_request_head(&req);
        if head.is_ws_upgrade {
            if let Some(key) = head.ws_key {
                let handshake = format_ws_handshake_response(&key);
                if stream.write_all(handshake.as_bytes()).is_err() || stream.flush().is_err() {
                    continue;
                }
                let _ = stream.set_read_timeout(None);
                let _ = stream.set_nodelay(true);

                let Ok(read_stream) = stream.try_clone() else {
                    continue;
                };
                let _ = read_stream.set_read_timeout(None);

                let my_gen = state.next_gen.fetch_add(1, Ordering::AcqRel) + 1;
                {
                    let mut w = state.writer.lock().unwrap();
                    if let Some((_, old_stream)) = w.take() {
                        let _ = old_stream.shutdown(Shutdown::Both);
                    }
                    *w = Some((my_gen, stream));
                }
                state.connected.store(true, Ordering::Release);
                {
                    let mut q = state.queue.lock().unwrap();
                    q.push_back(IncomingEvent::ClientConnected(my_gen));
                }
                state.condvar.notify_all();
                if !state.paused_waiting.load(Ordering::Acquire)
                    && !state.waiting_for_debugger.load(Ordering::Acquire)
                {
                    schedule_main_thread_wakeup(&state);
                }

                let reader_state = Arc::clone(&state);
                let handle = thread::spawn(move || {
                    run_ws_reader_thread(read_stream, my_gen, reader_state);
                });
                if let Ok(mut threads) = state.reader_threads.lock() {
                    threads.push(handle);
                }
                continue;
            }
        }

        if head.method == "GET" && head.path == "/json/version" {
            let body = format_json_version(
                &state.bound_addr,
                &state.engine_name,
                &state.engine_version,
            );
            let _ = send_http_json(&mut stream, "200 OK", &body);
        } else if head.method == "GET" && (head.path == "/json" || head.path == "/json/list") {
            let body = format_json_list(&state.bound_addr, &state.target_title, &state.target_url);
            let _ = send_http_json(&mut stream, "200 OK", &body);
        } else {
            let _ = send_http_json(&mut stream, "404 Not Found", "{\"error\":\"Not Found\"}");
        }
    }
}

/// Live bidirectional Chrome DevTools Protocol server bound to a running `GjsRuntimeManager`.
pub struct LiveCdpServer {
    state: Arc<LiveCdpState>,
    accept_thread: Option<JoinHandle<()>>,
    stopped: bool,
}

impl LiveCdpServer {
    pub fn start(
        mgr: &GjsRuntimeManager,
        addr: &str,
        break_on_start: bool,
        target_title: &str,
        target_url: &str,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        let bound_addr = listener.local_addr()?.to_string();
        let info = mgr.info();

        let boxed_ctx = Box::into_raw(Box::new(mgr.context().clone()));
        let interrupt_handle = mgr.context().inspector_raw_interrupt_handle();

        let state = Arc::new(LiveCdpState {
            bound_addr: bound_addr.clone(),
            engine_name: info.engine_name,
            engine_version: info.engine_version,
            target_title: target_title.to_string(),
            target_url: target_url.to_string(),
            writer: Mutex::new(None),
            next_gen: AtomicU64::new(0),
            queue: Mutex::new(VecDeque::new()),
            condvar: Condvar::new(),
            connected: AtomicBool::new(false),
            waiting_for_debugger: AtomicBool::new(break_on_start),
            paused_waiting: AtomicBool::new(false),
            session_needs_reset: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            wakeup_pending: AtomicBool::new(false),
            in_drain: AtomicBool::new(false),
            interrupt_target: Mutex::new(Some(interrupt_handle)),
            main_ctx: AtomicPtr::new(boxed_ctx),
            last_wait_buf: UnsafeCell::new(String::new()),
            reader_threads: Mutex::new(Vec::new()),
        });

        let cbs = GjsInspectorCallbacks {
            send_message: Some(live_send_message_cb),
            wait_for_message: Some(live_wait_for_message_cb),
            run_if_waiting_for_debugger: Some(live_run_if_waiting_cb),
            userdata: Arc::as_ptr(&state) as *mut c_void,
        };

        if let Err(e) = mgr.context().inspector_attach_raw(&cbs, break_on_start) {
            state.main_ctx.store(std::ptr::null_mut(), Ordering::Release);
            unsafe { drop(Box::from_raw(boxed_ctx)) };
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("inspector_attach failed: {e}"),
            ));
        }

        eprintln!("Debugger listening on ws://{bound_addr}/gjs-v8");
        eprintln!("Inspector HTTP metadata: http://{bound_addr}/json/version");
        let _ = io::stderr().flush();

        let accept_state = Arc::clone(&state);
        let accept_thread = thread::spawn(move || {
            run_accept_loop(listener, accept_state);
        });

        Ok(Self {
            state,
            accept_thread: Some(accept_thread),
            stopped: false,
        })
    }

    pub fn bound_addr(&self) -> &str {
        &self.state.bound_addr
    }

    /// Block on the JS main thread until a DevTools client connects and sends
    /// `Runtime.runIfWaitingForDebugger` (used for `--inspect-brk`).
    pub fn wait_for_debugger_start(&self) {
        self.state
            .waiting_for_debugger
            .store(true, Ordering::Release);
        while self.state.waiting_for_debugger.load(Ordering::Acquire)
            && !self.state.shutting_down.load(Ordering::Acquire)
        {
            let ev = {
                let mut q = self.state.queue.lock().unwrap();
                while q.is_empty()
                    && self.state.waiting_for_debugger.load(Ordering::Acquire)
                    && !self.state.shutting_down.load(Ordering::Acquire)
                {
                    q = self.state.condvar.wait(q).unwrap();
                }
                q.pop_front()
            };
            let Some(ev) = ev else {
                continue;
            };
            let ctx_ptr = self.state.main_ctx.load(Ordering::Acquire);
            if ctx_ptr.is_null() {
                break;
            }
            let ctx = unsafe { &*ctx_ptr };
            match ev {
                IncomingEvent::ClientConnected(_) => {
                    if self
                        .state
                        .session_needs_reset
                        .swap(false, Ordering::AcqRel)
                    {
                        let _ = ctx.inspector_reset_session(true);
                    }
                }
                IncomingEvent::ClientDisconnected(_) => {
                    self.state
                        .session_needs_reset
                        .store(false, Ordering::Release);
                    let _ = ctx.inspector_reset_session(true);
                }
                IncomingEvent::Message(msg) => {
                    let _ = ctx.inspector_dispatch_message(&msg);
                }
            }
        }
        self.state
            .waiting_for_debugger
            .store(false, Ordering::Release);
    }

    /// If a DevTools client is still connected after the target script finishes,
    /// keep serving CDP commands on the main thread until the client disconnects.
    /// Exits immediately if no client is connected.
    pub fn wait_for_disconnect_if_connected(&self) {
        drain_pending_events(&self.state);
        if !self.state.connected.load(Ordering::Acquire) {
            return;
        }
        eprintln!("Waiting for the debugger to disconnect...");
        let _ = io::stderr().flush();
        while self.state.connected.load(Ordering::Acquire)
            && !self.state.shutting_down.load(Ordering::Acquire)
        {
            {
                let mut q = self.state.queue.lock().unwrap();
                while q.is_empty()
                    && self.state.connected.load(Ordering::Acquire)
                    && !self.state.shutting_down.load(Ordering::Acquire)
                {
                    q = self.state.condvar.wait(q).unwrap();
                }
            }
            drain_pending_events(&self.state);
        }
    }

    /// Run an indefinite main-thread CDP dispatch loop (used when `--inspect` is started
    /// without a script or `-c` expression).
    pub fn run_forever(&self) {
        while !self.state.shutting_down.load(Ordering::Acquire) {
            {
                let mut q = self.state.queue.lock().unwrap();
                while q.is_empty() && !self.state.shutting_down.load(Ordering::Acquire) {
                    q = self.state.condvar.wait(q).unwrap();
                }
            }
            drain_pending_events(&self.state);
        }
    }

    /// Explicitly shut down background threads and detach the inspector before `mgr` drops.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.state.shutting_down.store(true, Ordering::Release);
        self.state
            .waiting_for_debugger
            .store(false, Ordering::Release);

        // 1. Disarm background interrupt requests first.
        if let Ok(mut tgt) = self.state.interrupt_target.lock() {
            *tgt = None;
        }

        // 2. Close any active WebSocket cleanly.
        if let Ok(mut w) = self.state.writer.lock() {
            if let Some((_, mut stream)) = w.take() {
                let _ = write_ws_frame(&mut stream, 0x8, &[]);
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
        self.state.connected.store(false, Ordering::Release);
        self.state.condvar.notify_all();

        // 3. Wake blocking TcpListener::accept() via loopback connect and join accept thread.
        let _ = TcpStream::connect(&self.state.bound_addr);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }

        // 4. Join all WebSocket reader threads so zero background threads remain.
        let readers = {
            let mut guard = self.state.reader_threads.lock().unwrap();
            std::mem::take(&mut *guard)
        };
        for h in readers {
            let _ = h.join();
        }

        // 5. Detach V8 inspector and free the cloned EngineContext handle on the main thread.
        let ctx_ptr = self
            .state
            .main_ctx
            .swap(std::ptr::null_mut(), Ordering::AcqRel);
        if !ctx_ptr.is_null() {
            let ctx = unsafe { Box::from_raw(ctx_ptr) };
            ctx.inspector_detach();
            drop(ctx);
        }
    }
}

impl Drop for LiveCdpServer {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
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

    #[test]
    fn pure_cdp_protocol_helpers() {
        assert_eq!(parse_inspect_addr(""), "127.0.0.1:9229");
        assert_eq!(parse_inspect_addr("9230"), "127.0.0.1:9230");
        assert_eq!(parse_inspect_addr("0"), "127.0.0.1:0");
        assert_eq!(parse_inspect_addr("0.0.0.0:9229"), "0.0.0.0:9229");

        let req = "GET /gjs-v8 HTTP/1.1\r\nHost: localhost\r\nUpgrade: WebSocket\r\nSec-WebSocket-Key: abc==\r\n\r\n";
        let head = parse_http_request_head(req);
        assert_eq!(head.method, "GET");
        assert_eq!(head.path, "/gjs-v8");
        assert!(head.is_ws_upgrade);
        assert_eq!(head.ws_key.as_deref(), Some("abc=="));

        let ver = format_json_version("127.0.0.1:9229", "Google V8", "11.3");
        assert!(ver.contains("\"Protocol-Version\":\"1.3\""));
        assert!(ver.contains("ws://127.0.0.1:9229/gjs-v8"));

        let list = format_json_list("127.0.0.1:9229", "app.mjs", "file:///app.mjs");
        assert!(list.contains("\"title\":\"app.mjs\""));
        assert!(list.contains("\"url\":\"file:///app.mjs\""));
        assert!(list.contains("ws://127.0.0.1:9229/gjs-v8"));

        let hs = format_ws_handshake_response("dGhlIHNhbXBsZSBub25jZQ==");
        assert!(hs.starts_with("HTTP/1.1 101 Switching Protocols\r\n"));
        assert!(hs.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
    }
}
