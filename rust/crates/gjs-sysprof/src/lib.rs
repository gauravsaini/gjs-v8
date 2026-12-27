//! Real Sysprof `.syscap` binary capture writer backed by `libsysprof-capture-4`.
//!
//! Converts engine CPU profile JSON (Chrome DevTools format emitted by V8 / SpiderMonkey
//! adapters) into native Sysprof `.syscap` capture files containing process frames,
//! jitmap symbol entries, JS marks, and stack samples.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::path::Path;

#[repr(C)]
struct GjsSysprofWriterRaw {
    _private: [u8; 0],
}

#[repr(C)]
struct GjsSysprofInspectSummaryRaw {
    mark_count: u32,
    sample_count: u32,
    jitmap_count: u32,
    process_count: u32,
    total_frames: u32,
    start_time: i64,
    end_time: i64,
    first_mark_group: [c_char; 25],
    first_mark_name: [c_char; 41],
    first_mark_message: [c_char; 256],
}

extern "C" {
    fn gjs_sysprof_now_ns() -> i64;
    fn gjs_sysprof_current_pid() -> i32;
    fn gjs_sysprof_current_tid() -> i32;

    fn gjs_sysprof_writer_open(filename: *const c_char) -> *mut GjsSysprofWriterRaw;
    fn gjs_sysprof_writer_add_process(
        writer: *mut GjsSysprofWriterRaw,
        time_ns: i64,
        pid: i32,
        cmdline: *const c_char,
    ) -> c_int;
    fn gjs_sysprof_writer_add_jitmap(
        writer: *mut GjsSysprofWriterRaw,
        symbol_name: *const c_char,
    ) -> u64;
    fn gjs_sysprof_writer_add_mark(
        writer: *mut GjsSysprofWriterRaw,
        time_ns: i64,
        pid: i32,
        duration_ns: u64,
        group: *const c_char,
        name: *const c_char,
        message: *const c_char,
    ) -> c_int;
    fn gjs_sysprof_writer_add_sample(
        writer: *mut GjsSysprofWriterRaw,
        time_ns: i64,
        pid: i32,
        tid: i32,
        addrs: *const u64,
        n_addrs: u32,
    ) -> c_int;
    fn gjs_sysprof_writer_flush(writer: *mut GjsSysprofWriterRaw) -> c_int;
    fn gjs_sysprof_writer_close(writer: *mut GjsSysprofWriterRaw);

    fn gjs_sysprof_inspect_file(
        filename: *const c_char,
        out_summary: *mut GjsSysprofInspectSummaryRaw,
    ) -> c_int;
}

fn to_cstring(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_else(|_| CString::new("").unwrap())
}

fn cbuf_to_string(buf: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned() }
}

/// Monotonic Sysprof clock timestamp in nanoseconds.
pub fn now_ns() -> i64 {
    unsafe { gjs_sysprof_now_ns() }
}

/// Current OS process ID.
pub fn current_pid() -> i32 {
    unsafe { gjs_sysprof_current_pid() }
}

/// Current OS thread ID.
pub fn current_tid() -> i32 {
    unsafe { gjs_sysprof_current_tid() }
}

/// Safe RAII wrapper around `SysprofCaptureWriter`.
pub struct SysprofWriter {
    raw: *mut GjsSysprofWriterRaw,
}

impl SysprofWriter {
    pub fn open(path: &Path) -> Result<Self, String> {
        let path_str = path.to_string_lossy();
        let cpath = to_cstring(&path_str);
        let raw = unsafe { gjs_sysprof_writer_open(cpath.as_ptr()) };
        if raw.is_null() {
            return Err(format!(
                "sysprof_capture_writer_new failed for '{}'",
                path.display()
            ));
        }
        Ok(Self { raw })
    }

    pub fn add_process(&mut self, time_ns: i64, pid: i32, cmdline: &str) -> Result<(), String> {
        let ccmd = to_cstring(cmdline);
        let ok = unsafe { gjs_sysprof_writer_add_process(self.raw, time_ns, pid, ccmd.as_ptr()) };
        if ok != 0 {
            Ok(())
        } else {
            Err("sysprof_capture_writer_add_process failed".into())
        }
    }

    pub fn add_jitmap(&mut self, symbol_name: &str) -> u64 {
        let csym = to_cstring(symbol_name);
        unsafe { gjs_sysprof_writer_add_jitmap(self.raw, csym.as_ptr()) }
    }

    pub fn add_mark(
        &mut self,
        time_ns: i64,
        pid: i32,
        duration_ns: u64,
        group: &str,
        name: &str,
        message: &str,
    ) -> Result<(), String> {
        let cgroup = to_cstring(group);
        let cname = to_cstring(name);
        let cmsg = to_cstring(message);
        let ok = unsafe {
            gjs_sysprof_writer_add_mark(
                self.raw,
                time_ns,
                pid,
                duration_ns,
                cgroup.as_ptr(),
                cname.as_ptr(),
                cmsg.as_ptr(),
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err("sysprof_capture_writer_add_mark failed".into())
        }
    }

    pub fn add_sample(
        &mut self,
        time_ns: i64,
        pid: i32,
        tid: i32,
        addrs: &[u64],
    ) -> Result<(), String> {
        let ok = unsafe {
            gjs_sysprof_writer_add_sample(
                self.raw,
                time_ns,
                pid,
                tid,
                addrs.as_ptr(),
                addrs.len() as u32,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err("sysprof_capture_writer_add_sample failed".into())
        }
    }

    pub fn flush(&mut self) -> Result<(), String> {
        let ok = unsafe { gjs_sysprof_writer_flush(self.raw) };
        if ok != 0 {
            Ok(())
        } else {
            Err("sysprof_capture_writer_flush failed".into())
        }
    }
}

impl Drop for SysprofWriter {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                gjs_sysprof_writer_close(self.raw);
            }
            self.raw = std::ptr::null_mut();
        }
    }
}

/// Summary read back from an on-disk `.syscap` file via `sysprof_capture_reader_new`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyscapSummary {
    pub mark_count: u32,
    pub sample_count: u32,
    pub jitmap_count: u32,
    pub process_count: u32,
    pub total_frames: u32,
    pub start_time: i64,
    pub end_time: i64,
    pub first_mark_group: String,
    pub first_mark_name: String,
    pub first_mark_message: String,
}

/// Open a `.syscap` file using `libsysprof-capture-4` (`sysprof_capture_reader_new`)
/// and read back its frame counts and first mark metadata.
pub fn inspect_syscap(path: &Path) -> Result<SyscapSummary, String> {
    let cpath = to_cstring(&path.to_string_lossy());
    let mut raw = GjsSysprofInspectSummaryRaw {
        mark_count: 0,
        sample_count: 0,
        jitmap_count: 0,
        process_count: 0,
        total_frames: 0,
        start_time: 0,
        end_time: 0,
        first_mark_group: [0; 25],
        first_mark_name: [0; 41],
        first_mark_message: [0; 256],
    };
    let ok = unsafe { gjs_sysprof_inspect_file(cpath.as_ptr(), &mut raw) };
    if ok == 0 {
        return Err(format!(
            "sysprof_capture_reader_new failed to read '{}'",
            path.display()
        ));
    }
    Ok(SyscapSummary {
        mark_count: raw.mark_count,
        sample_count: raw.sample_count,
        jitmap_count: raw.jitmap_count,
        process_count: raw.process_count,
        total_frames: raw.total_frames,
        start_time: raw.start_time,
        end_time: raw.end_time,
        first_mark_group: cbuf_to_string(&raw.first_mark_group),
        first_mark_name: cbuf_to_string(&raw.first_mark_name),
        first_mark_message: cbuf_to_string(&raw.first_mark_message),
    })
}

/// Parsed CPU profile node from engine profiler JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuProfileNode {
    pub id: u32,
    pub function_name: String,
    pub url: String,
    pub line_number: i32,
    pub hit_count: u32,
    pub children: Vec<u32>,
}

/// Parsed Chrome DevTools style CPU profile emitted by V8 / SpiderMonkey adapters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuProfile {
    pub title: String,
    pub engine: String,
    pub start_time_us: i64,
    pub end_time_us: i64,
    pub nodes: Vec<CpuProfileNode>,
    pub samples: Vec<u32>,
    pub time_deltas_us: Vec<i64>,
}

/// Report returned after writing a `.syscap` capture from profile JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyscapWriteReport {
    pub marks_written: u32,
    pub samples_written: u32,
    pub jitmap_symbols: u32,
}

/// Minimal zero-dependency JSON AST for parsing engine CPU profile JSON.
#[derive(Debug, Clone)]
enum JsonVal {
    Null,
    Bool,
    Num(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(HashMap<String, JsonVal>),
}

impl JsonVal {
    fn as_obj(&self) -> Option<&HashMap<String, JsonVal>> {
        match self {
            JsonVal::Obj(m) => Some(m),
            _ => None,
        }
    }
    fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(v) => Some(v),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s),
            _ => None,
        }
    }
    fn as_i64(&self) -> Option<i64> {
        match self {
            JsonVal::Num(n) => Some(*n as i64),
            _ => None,
        }
    }
    fn as_u32(&self) -> Option<u32> {
        match self {
            JsonVal::Num(n) if *n >= 0.0 => Some(*n as u32),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonVal, String> {
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonVal::Str),
            Some(b't') => self.expect_lit(b"true").map(|_| JsonVal::Bool),
            Some(b'f') => self.expect_lit(b"false").map(|_| JsonVal::Bool),
            Some(b'n') => self.expect_lit(b"null").map(|_| JsonVal::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number().map(JsonVal::Num),
            Some(c) => Err(format!(
                "unexpected JSON char '{}' at byte {}",
                c as char, self.pos
            )),
            None => Err("unexpected end of JSON".into()),
        }
    }

    fn expect_lit(&mut self, lit: &[u8]) -> Result<(), String> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(format!("expected literal at byte {}", self.pos))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(format!("expected '\"' at byte {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                if self.pos >= self.bytes.len() {
                    return Err("unterminated escape sequence".into());
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err("incomplete \\u escape".into());
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            .map_err(|_| "invalid utf8 in \\u escape")?;
                        let code = u32::from_str_radix(hex, 16)
                            .map_err(|_| "invalid hex in \\u escape")?;
                        self.pos += 4;
                        out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                    }
                    other => out.push(other as char),
                }
            } else if b < 0x80 {
                out.push(b as char);
            } else {
                // Multi-byte UTF-8 sequence
                let start = self.pos - 1;
                while self.pos < self.bytes.len() && (self.bytes[self.pos] & 0xC0) == 0x80 {
                    self.pos += 1;
                }
                let s = std::str::from_utf8(&self.bytes[start..self.pos])
                    .unwrap_or("\u{FFFD}");
                out.push_str(s);
            }
        }
        Err("unterminated JSON string".into())
    }

    fn parse_number(&mut self) -> Result<f64, String> {
        self.skip_ws();
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-' => self.pos += 1,
                _ => break,
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number utf8")?;
        s.parse::<f64>()
            .map_err(|e| format!("invalid JSON number '{s}': {e}"))
    }

    fn parse_array(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        self.pos += 1; // '['
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Arr(items));
        }
        loop {
            items.push(self.parse_value()?);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(items));
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        self.pos += 1; // '{'
        let mut map = HashMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Obj(map));
        }
        loop {
            let key = self.parse_string()?;
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at byte {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(map));
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }
}

/// Pure function parsing engine CPU profile JSON into a typed `CpuProfile`.
pub fn parse_cpu_profile_json(json: &str) -> Result<CpuProfile, String> {
    let mut parser = JsonParser::new(json);
    let root = parser.parse_value()?;
    let obj = root
        .as_obj()
        .ok_or_else(|| "profile JSON root must be an object".to_string())?;

    let title = obj
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("gjs-v8")
        .to_string();
    let engine = obj
        .get("engine")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let start_time_us = obj.get("startTime").and_then(|v| v.as_i64()).unwrap_or(0);
    let end_time_us = obj
        .get("endTime")
        .and_then(|v| v.as_i64())
        .unwrap_or(start_time_us);

    let mut nodes = Vec::new();
    if let Some(arr) = obj.get("nodes").and_then(|v| v.as_arr()) {
        for item in arr {
            if let Some(nobj) = item.as_obj() {
                let id = nobj.get("id").and_then(|v| v.as_u32()).unwrap_or(0);
                let hit_count = nobj.get("hitCount").and_then(|v| v.as_u32()).unwrap_or(0);
                let (function_name, url, line_number) =
                    if let Some(cf) = nobj.get("callFrame").and_then(|v| v.as_obj()) {
                        (
                            cf.get("functionName")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            cf.get("url")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            cf.get("lineNumber")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(-1) as i32,
                        )
                    } else {
                        (String::new(), String::new(), -1)
                    };
                let mut children = Vec::new();
                if let Some(carr) = nobj.get("children").and_then(|v| v.as_arr()) {
                    for c in carr {
                        if let Some(cid) = c.as_u32() {
                            children.push(cid);
                        }
                    }
                }
                nodes.push(CpuProfileNode {
                    id,
                    function_name,
                    url,
                    line_number,
                    hit_count,
                    children,
                });
            }
        }
    }

    let mut samples = Vec::new();
    if let Some(arr) = obj.get("samples").and_then(|v| v.as_arr()) {
        for item in arr {
            if let Some(sid) = item.as_u32() {
                samples.push(sid);
            }
        }
    }

    let mut time_deltas_us = Vec::new();
    if let Some(arr) = obj.get("timeDeltas").and_then(|v| v.as_arr()) {
        for item in arr {
            if let Some(dt) = item.as_i64() {
                time_deltas_us.push(dt.max(0));
            }
        }
    }

    Ok(CpuProfile {
        title,
        engine,
        start_time_us,
        end_time_us,
        nodes,
        samples,
        time_deltas_us,
    })
}

fn format_node_symbol(node: &CpuProfileNode) -> String {
    let fname = if node.function_name.is_empty() {
        "(anonymous)"
    } else {
        node.function_name.as_str()
    };
    if node.url.is_empty() {
        fname.to_string()
    } else if node.line_number >= 0 {
        format!("{fname} ({}:{})", node.url, node.line_number + 1)
    } else {
        format!("{fname} ({})", node.url)
    }
}

fn truncate_str(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Convert engine CPU profile JSON into a real binary Sysprof `.syscap` capture file.
pub fn write_profile_json_to_syscap(
    profile_json: &str,
    out_path: &Path,
) -> Result<SyscapWriteReport, String> {
    let profile = parse_cpu_profile_json(profile_json)?;
    write_cpu_profile_to_syscap(&profile, out_path)
}

/// Convert a parsed `CpuProfile` into a real binary Sysprof `.syscap` capture file.
pub fn write_cpu_profile_to_syscap(
    profile: &CpuProfile,
    out_path: &Path,
) -> Result<SyscapWriteReport, String> {
    let mut writer = SysprofWriter::open(out_path)?;
    let pid = current_pid();
    let tid = current_tid();
    let total_dur_ns: u64 = if profile.end_time_us > profile.start_time_us {
        ((profile.end_time_us - profile.start_time_us) as u64).saturating_mul(1_000)
    } else {
        1_000_000
    };
    let end_ns = now_ns();
    let base_ns = end_ns.saturating_sub(total_dur_ns as i64);

    let cmdline = format!("gjs-v8 ({}: {})", profile.engine, profile.title);
    writer.add_process(base_ns, pid, &cmdline)?;

    // Build parent index from node children and register every node symbol in the jitmap.
    let mut parent_of: HashMap<u32, u32> = HashMap::new();
    let mut addr_of: HashMap<u32, u64> = HashMap::new();
    let mut jitmap_symbols = 0u32;

    for node in &profile.nodes {
        for &child_id in &node.children {
            parent_of.insert(child_id, node.id);
        }
        let sym = format_node_symbol(node);
        let addr = writer.add_jitmap(&sym);
        if addr != 0 {
            addr_of.insert(node.id, addr);
            jitmap_symbols += 1;
        }
    }

    // Write session summary mark.
    let mut marks_written = 0u32;
    let summary_msg = format!(
        "engine={} title={} nodes={} samples={}",
        profile.engine,
        profile.title,
        profile.nodes.len(),
        profile.samples.len()
    );
    writer.add_mark(base_ns, pid, total_dur_ns, "GJS-V8", "Profile", &summary_msg)?;
    marks_written += 1;

    // Emit JS function marks for active nodes (nodes with hits first, fallback to top nodes).
    let mut active_nodes: Vec<&CpuProfileNode> = profile
        .nodes
        .iter()
        .filter(|n| n.hit_count > 0 && !n.function_name.starts_with("(root)"))
        .collect();
    if active_nodes.is_empty() {
        active_nodes = profile
            .nodes
            .iter()
            .filter(|n| !n.function_name.is_empty())
            .take(16)
            .collect();
    } else {
        active_nodes.sort_by(|a, b| b.hit_count.cmp(&a.hit_count));
        active_nodes.truncate(64);
    }

    let total_hits: u64 = active_nodes
        .iter()
        .map(|n| u64::from(n.hit_count))
        .sum::<u64>()
        .max(1);
    let mut mark_cursor_ns = base_ns;
    for node in active_nodes {
        let name = if node.function_name.is_empty() {
            "(anonymous)"
        } else {
            truncate_str(&node.function_name, 38)
        };
        let dur_ns = if node.hit_count > 0 {
            (total_dur_ns.saturating_mul(u64::from(node.hit_count)) / total_hits).max(1_000)
        } else {
            1_000
        };
        let msg = if node.url.is_empty() {
            format!("hits={}", node.hit_count)
        } else {
            format!(
                "{}:{} hits={}",
                node.url,
                node.line_number.saturating_add(1),
                node.hit_count
            )
        };
        writer.add_mark(mark_cursor_ns, pid, dur_ns, "JS", name, &msg)?;
        marks_written += 1;
        mark_cursor_ns = mark_cursor_ns.saturating_add(dur_ns as i64);
    }

    // Emit stack samples reconstructed from each sampled node up to the root.
    let mut samples_written = 0u32;
    let mut sample_ts_ns = base_ns;
    let mut stack_buf: Vec<u64> = Vec::with_capacity(32);

    if !profile.samples.is_empty() {
        for (idx, &node_id) in profile.samples.iter().enumerate() {
            let delta_ns = profile
                .time_deltas_us
                .get(idx)
                .copied()
                .unwrap_or(100)
                .saturating_mul(1_000);
            sample_ts_ns = sample_ts_ns.saturating_add(delta_ns);

            stack_buf.clear();
            let mut cur = node_id;
            let mut depth = 0usize;
            while depth < 128 {
                if let Some(&addr) = addr_of.get(&cur) {
                    stack_buf.push(addr);
                }
                match parent_of.get(&cur) {
                    Some(&parent_id) if parent_id != cur => {
                        cur = parent_id;
                        depth += 1;
                    }
                    _ => break,
                }
            }
            if !stack_buf.is_empty() {
                writer.add_sample(sample_ts_ns, pid, tid, &stack_buf)?;
                samples_written += 1;
            }
        }
    } else if let Some(&first_addr) = addr_of.values().next() {
        // Ensure even ultra-short scripts produce a valid sample frame.
        writer.add_sample(base_ns, pid, tid, &[first_addr])?;
        samples_written += 1;
    }

    writer.flush()?;
    drop(writer);

    Ok(SyscapWriteReport {
        marks_written,
        samples_written,
        jitmap_symbols,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_syscap_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir();
        dir.join(format!("gjs_sysprof_test_{}_{}.syscap", current_pid(), tag))
    }

    #[test]
    fn write_and_read_back_syscap_marks_and_samples() {
        let sample_json = r#"{
            "title": "unit-test.mjs",
            "engine": "v8",
            "startTime": 1000000,
            "endTime": 1025000,
            "nodes": [
                {
                    "id": 1,
                    "callFrame": {"functionName": "(root)", "scriptId": "0", "url": "", "lineNumber": -1, "columnNumber": -1},
                    "hitCount": 0,
                    "children": [2]
                },
                {
                    "id": 2,
                    "callFrame": {"functionName": "computeLoop", "scriptId": "1", "url": "file:///tmp/unit-test.mjs", "lineNumber": 11, "columnNumber": 0},
                    "hitCount": 4,
                    "children": [3]
                },
                {
                    "id": 3,
                    "callFrame": {"functionName": "hotKernel", "scriptId": "1", "url": "file:///tmp/unit-test.mjs", "lineNumber": 24, "columnNumber": 4},
                    "hitCount": 12
                }
            ],
            "samples": [2, 3, 3, 2],
            "timeDeltas": [1000, 5000, 6000, 4000]
        }"#;

        let path = temp_syscap_path("profile_conv");
        let _ = std::fs::remove_file(&path);

        let report = write_profile_json_to_syscap(sample_json, &path)
            .expect("write_profile_json_to_syscap should succeed");
        assert!(report.marks_written >= 3, "expected session + 2 JS marks");
        assert_eq!(report.samples_written, 4);
        assert_eq!(report.jitmap_symbols, 3);

        // Verify the binary file opens and reads back cleanly via sysprof_capture_reader_new.
        let summary = inspect_syscap(&path).expect("inspect_syscap should read generated .syscap");
        assert!(summary.total_frames >= 8, "summary={summary:?}");
        assert_eq!(summary.process_count, 1);
        assert_eq!(summary.mark_count, report.marks_written);
        assert_eq!(summary.sample_count, 4);
        assert!(summary.jitmap_count >= 3);
        assert_eq!(summary.first_mark_group, "GJS-V8");
        assert_eq!(summary.first_mark_name, "Profile");
        assert!(
            summary.first_mark_message.contains("engine=v8"),
            "unexpected mark message: {}",
            summary.first_mark_message
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn direct_writer_and_reader_roundtrip() {
        let path = temp_syscap_path("direct");
        let _ = std::fs::remove_file(&path);

        {
            let mut w = SysprofWriter::open(&path).expect("open writer");
            let t0 = now_ns();
            let pid = current_pid();
            let tid = current_tid();
            w.add_process(t0, pid, "gjs-v8-direct-test").unwrap();
            let a1 = w.add_jitmap("main (app.mjs:1)");
            let a2 = w.add_jitmap("renderFrame (app.mjs:42)");
            assert_ne!(a1, 0);
            assert_ne!(a2, 0);
            w.add_mark(t0, pid, 500_000, "GJS-V8", "Frame", "frame=1")
                .unwrap();
            w.add_sample(t0 + 100_000, pid, tid, &[a2, a1]).unwrap();
            w.flush().unwrap();
        }

        let summary = inspect_syscap(&path).expect("inspect direct .syscap");
        assert_eq!(summary.process_count, 1);
        assert_eq!(summary.mark_count, 1);
        assert_eq!(summary.sample_count, 1);
        assert!(summary.jitmap_count >= 2);
        assert_eq!(summary.first_mark_group, "GJS-V8");
        assert_eq!(summary.first_mark_name, "Frame");
        assert_eq!(summary.first_mark_message, "frame=1");

        let _ = std::fs::remove_file(&path);
    }
}
