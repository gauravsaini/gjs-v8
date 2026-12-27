//! GJS-compatible global built-ins, legacy `imports`, `system`, `gettext`, and timers.

use gjs_engine_abi::raw::GjsValueKind;
use gjs_engine_abi::{EngineContext, EngineResult, JsValue};
use gjs_gi::{schedule_idle_js, schedule_timeout_js, source_remove, GiContextState};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::rc::Rc;

fn format_print_args(args: &[JsValue]) -> String {
    let mut parts = Vec::with_capacity(args.len());
    for a in args {
        let s = match a.kind() {
            GjsValueKind::String => a.as_string().unwrap_or_default(),
            _ => a.to_js_string().unwrap_or_else(|_| "undefined".into()),
        };
        parts.push(s);
    }
    parts.join(" ")
}

/// Install all GJS-compatible global functions and objects (`print`, `printerr`, `log`,
/// `logError`, `console`, `setTimeout`/`clearTimeout`/`setInterval`/`clearInterval`,
/// `queueMicrotask`, `ARGV`, `imports`).
pub fn install_gjs_globals(
    ctx: &EngineContext,
    gi: &GiContextState,
    program_name: &str,
    argv: &[String],
    search_paths: &[PathBuf],
) -> EngineResult<()> {
    let global = ctx.global()?;

    // print(...args) -> stdout with newline
    let print_fn = ctx.make_function("print", |inv| {
        let line = format_print_args(&inv.args);
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
        inv.ctx.undefined()
    })?;
    global.set_property("print", &print_fn)?;

    // printerr(...args) -> stderr with newline
    let printerr_fn = ctx.make_function("printerr", |inv| {
        let line = format_print_args(&inv.args);
        let mut err = io::stderr().lock();
        let _ = writeln!(err, "{line}");
        let _ = err.flush();
        inv.ctx.undefined()
    })?;
    global.set_property("printerr", &printerr_fn)?;

    // log(msg) & logError(err, prefix)
    let log_fn = ctx.make_function("log", |inv| {
        let msg = format_print_args(&inv.args);
        eprintln!("Gjs-Message: {msg}");
        inv.ctx.undefined()
    })?;
    global.set_property("log", &log_fn)?;

    let log_err_fn = ctx.make_function("logError", |inv| {
        let msg = format_print_args(&inv.args);
        eprintln!("Gjs-Error: {msg}");
        inv.ctx.undefined()
    })?;
    global.set_property("logError", &log_err_fn)?;

    // console native stdout/stderr writers (full console object installed below in JS)
    let console_out = ctx.make_function("__gjs_console_out", |inv| {
        let line = format_print_args(&inv.args);
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
        inv.ctx.undefined()
    })?;
    let console_err = ctx.make_function("__gjs_console_err", |inv| {
        let line = format_print_args(&inv.args);
        let mut err = io::stderr().lock();
        let _ = writeln!(err, "{line}");
        let _ = err.flush();
        inv.ctx.undefined()
    })?;
    global.set_property("__gjs_console_out", &console_out)?;
    global.set_property("__gjs_console_err", &console_err)?;
    global.set_property("window", &global)?;

    // ARGV
    let argv_arr = ctx.make_array(argv.len())?;
    for (i, a) in argv.iter().enumerate() {
        let sv = ctx.make_string(a)?;
        argv_arr.array_set(i, &sv)?;
    }
    global.set_property("ARGV", &argv_arr)?;

    // Native timer primitives wrapped below in strict-mode JS for WebIDL spec compliance
    // (`this` checks, `.length`, distinct `clearTimeout`/`clearInterval`, `globalThis` receiver)
    let timer_map: Rc<RefCell<HashMap<u32, u32>>> = Rc::new(RefCell::new(HashMap::new()));
    let next_tid = Rc::new(RefCell::new(1u32));

    {
        let tm = timer_map.clone();
        let nt = next_tid.clone();
        let f_st = ctx.make_function("__gjs_set_timeout", move |inv| {
            if inv.args.is_empty() {
                return inv.ctx.make_i32(0);
            }
            let cb = inv.args[0].clone();
            let delay = inv
                .args
                .get(1)
                .and_then(|v| v.as_f64().ok())
                .unwrap_or(0.0)
                .max(0.0) as u32;
            let extra_args: Vec<JsValue> = if inv.args.len() > 2 {
                inv.args[2..].to_vec()
            } else {
                Vec::new()
            };
            let tid = {
                let mut n = nt.borrow_mut();
                let id = *n;
                *n += 1;
                id
            };
            let tm_inner = tm.clone();
            let wrapped = inv.ctx.make_function("__timeout_once", move |winv| {
                tm_inner.borrow_mut().remove(&tid);
                let refs: Vec<&JsValue> = extra_args.iter().collect();
                let global_recv = winv.ctx.global().ok();
                let _ = winv.ctx.call(&cb, global_recv.as_ref(), &refs);
                winv.ctx.make_bool(false) // SOURCE_REMOVE
            })?;
            let src_id = schedule_timeout_js(inv.ctx, 0, delay, wrapped)?;
            tm.borrow_mut().insert(tid, src_id);
            inv.ctx.make_i32(tid as i32)
        })?;
        global.set_property("__gjs_set_timeout", &f_st)?;
    }

    {
        let tm = timer_map.clone();
        let nt = next_tid.clone();
        let f_si = ctx.make_function("__gjs_set_interval", move |inv| {
            if inv.args.is_empty() {
                return inv.ctx.make_i32(0);
            }
            let cb = inv.args[0].clone();
            let delay = inv
                .args
                .get(1)
                .and_then(|v| v.as_f64().ok())
                .unwrap_or(0.0)
                .max(1.0) as u32;
            let extra_args: Vec<JsValue> = if inv.args.len() > 2 {
                inv.args[2..].to_vec()
            } else {
                Vec::new()
            };
            let tid = {
                let mut n = nt.borrow_mut();
                let id = *n;
                *n += 1;
                id
            };
            let wrapped = inv.ctx.make_function("__interval_tick", move |winv| {
                let refs: Vec<&JsValue> = extra_args.iter().collect();
                let global_recv = winv.ctx.global().ok();
                let _ = winv.ctx.call(&cb, global_recv.as_ref(), &refs);
                winv.ctx.make_bool(true) // SOURCE_CONTINUE
            })?;
            let src_id = schedule_timeout_js(inv.ctx, 0, delay, wrapped)?;
            tm.borrow_mut().insert(tid, src_id);
            inv.ctx.make_i32(tid as i32)
        })?;
        global.set_property("__gjs_set_interval", &f_si)?;
    }

    {
        let tm = timer_map.clone();
        let f_clear = ctx.make_function("__gjs_clear_timer", move |inv| {
            if let Some(a) = inv.args.first() {
                if let Ok(tid) = a.as_f64() {
                    if tid.is_finite() && tid > 0.0 && tid <= u32::MAX as f64 {
                        if let Some(src_id) = tm.borrow_mut().remove(&(tid as u32)) {
                            source_remove(src_id);
                        }
                    }
                }
            }
            inv.ctx.undefined()
        })?;
        global.set_property("__gjs_clear_timer", &f_clear)?;
    }

    let f_qmt = ctx.make_function("queueMicrotask", |inv| {
        if let Some(cb) = inv.args.first() {
            let cb_clone = cb.clone();
            let wrapped = inv.ctx.make_function("__microtask", move |winv| {
                let _ = winv.ctx.call(&cb_clone, None, &[]);
                winv.ctx.make_bool(false)
            })?;
            let _ = schedule_idle_js(inv.ctx, -100, wrapped)?;
        }
        inv.ctx.undefined()
    })?;
    global.set_property("queueMicrotask", &f_qmt)?;

    // Build `system`, `gettext`, and `cairo` objects and legacy `imports` global
    let sys_obj = build_system_module(ctx, gi, program_name, argv)?;
    let gettext_obj = build_gettext_module(ctx)?;
    let cairo_obj = gjs_cairo::build_cairo_module(ctx)?;
    install_text_encoding_globals(ctx)?;
    install_legacy_imports(ctx, gi, &sys_obj, &gettext_obj, &cairo_obj, search_paths)?;

    Ok(())
}

/// Install standard GJS `TextEncoder` and `TextDecoder` on `globalThis`.
fn install_text_encoding_globals(ctx: &EngineContext) -> EngineResult<()> {
    ctx.eval_script(
        r#"
        (function() {
            const UTF8_LABELS = new Set([
                'utf-8', 'utf8', 'unicode-1-1-utf-8', 'unicode11utf8',
                'unicode20utf8', 'x-unicode20utf8'
            ]);
            const LATIN1_LABELS = new Set([
                'latin1', 'iso-8859-1', 'iso8859-1', 'iso88591',
                'ascii', 'us-ascii', 'windows-1252', 'cp1252'
            ]);

            function encodeUtf8Bytes(input) {
                if (input === undefined) return new Uint8Array(0);
                const str = String(input);
                const out = [];
                for (let i = 0; i < str.length; i++) {
                    let cp = str.charCodeAt(i);
                    if (cp < 0x80) {
                        out.push(cp);
                    } else if (cp < 0x800) {
                        out.push(0xC0 | (cp >> 6), 0x80 | (cp & 0x3F));
                    } else if (cp >= 0xD800 && cp <= 0xDBFF) {
                        if (i + 1 < str.length) {
                            const lo = str.charCodeAt(i + 1);
                            if (lo >= 0xDC00 && lo <= 0xDFFF) {
                                i++;
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                out.push(
                                    0xF0 | (cp >> 18),
                                    0x80 | ((cp >> 12) & 0x3F),
                                    0x80 | ((cp >> 6) & 0x3F),
                                    0x80 | (cp & 0x3F)
                                );
                                continue;
                            }
                        }
                        out.push(0xEF, 0xBF, 0xBD);
                    } else if (cp >= 0xDC00 && cp <= 0xDFFF) {
                        out.push(0xEF, 0xBF, 0xBD);
                    } else {
                        out.push(
                            0xE0 | (cp >> 12),
                            0x80 | ((cp >> 6) & 0x3F),
                            0x80 | (cp & 0x3F)
                        );
                    }
                }
                return new Uint8Array(out);
            }

            function toUint8View(input) {
                if (input === undefined || input === null) {
                    return new Uint8Array(0);
                }
                if (input instanceof Uint8Array) {
                    return input;
                }
                if (typeof ArrayBuffer !== 'undefined') {
                    if (ArrayBuffer.isView(input)) {
                        return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
                    }
                    if (input instanceof ArrayBuffer) {
                        return new Uint8Array(input);
                    }
                }
                if (Array.isArray(input) || (typeof input === 'object' && typeof input.length === 'number')) {
                    return Uint8Array.from(input);
                }
                throw new TypeError('TextDecoder.decode argument must be a Uint8Array, ArrayBufferView, ArrayBuffer, or numeric array');
            }

            function decodeUtf8Bytes(bytes, fatal, ignoreBOM) {
                let i = 0;
                const len = bytes.length;
                if (!ignoreBOM && len >= 3 && bytes[0] === 0xEF && bytes[1] === 0xBB && bytes[2] === 0xBF) {
                    i = 3;
                }
                const chunks = [];
                let buf = '';
                const flush = () => {
                    if (buf.length > 0) {
                        chunks.push(buf);
                        buf = '';
                    }
                };
                const fail = () => {
                    if (fatal) {
                        throw new TypeError('The encoded data was not valid for encoding utf-8');
                    }
                    buf += '\uFFFD';
                };
                while (i < len) {
                    const b0 = bytes[i++];
                    if (b0 < 0x80) {
                        buf += String.fromCharCode(b0);
                    } else if (b0 >= 0xC2 && b0 <= 0xDF) {
                        if (i >= len) { fail(); break; }
                        const b1 = bytes[i];
                        if ((b1 & 0xC0) !== 0x80) { fail(); continue; }
                        i++;
                        buf += String.fromCharCode(((b0 & 0x1F) << 6) | (b1 & 0x3F));
                    } else if (b0 >= 0xE0 && b0 <= 0xEF) {
                        if (i + 1 >= len) { fail(); break; }
                        const b1 = bytes[i];
                        const b2 = bytes[i + 1];
                        const validB1 = (b0 === 0xE0) ? (b1 >= 0xA0 && b1 <= 0xBF)
                                      : (b0 === 0xED) ? (b1 >= 0x80 && b1 <= 0x9F)
                                      : ((b1 & 0xC0) === 0x80);
                        if (!validB1 || (b2 & 0xC0) !== 0x80) { fail(); continue; }
                        i += 2;
                        const cp = ((b0 & 0x0F) << 12) | ((b1 & 0x3F) << 6) | (b2 & 0x3F);
                        buf += String.fromCharCode(cp);
                    } else if (b0 >= 0xF0 && b0 <= 0xF4) {
                        if (i + 2 >= len) { fail(); break; }
                        const b1 = bytes[i];
                        const b2 = bytes[i + 1];
                        const b3 = bytes[i + 2];
                        const validB1 = (b0 === 0xF0) ? (b1 >= 0x90 && b1 <= 0xBF)
                                      : (b0 === 0xF4) ? (b1 >= 0x80 && b1 <= 0x8F)
                                      : ((b1 & 0xC0) === 0x80);
                        if (!validB1 || (b2 & 0xC0) !== 0x80 || (b3 & 0xC0) !== 0x80) { fail(); continue; }
                        i += 3;
                        const cp = (((b0 & 0x07) << 18) | ((b1 & 0x3F) << 12) | ((b2 & 0x3F) << 6) | (b3 & 0x3F)) - 0x10000;
                        buf += String.fromCharCode(0xD800 + (cp >> 10), 0xDC00 + (cp & 0x3FF));
                    } else {
                        fail();
                    }
                    if (buf.length >= 4096) flush();
                }
                flush();
                return chunks.join('');
            }

            class TextEncoder {
                get encoding() {
                    return 'utf-8';
                }
                encode(input = '') {
                    return encodeUtf8Bytes(input);
                }
                encodeInto(source, destination) {
                    if (!(destination instanceof Uint8Array)) {
                        throw new TypeError('destination must be a Uint8Array');
                    }
                    const str = String(source);
                    let read = 0;
                    let written = 0;
                    while (read < str.length) {
                        let cp = str.charCodeAt(read);
                        let units = 1;
                        if (cp >= 0xD800 && cp <= 0xDBFF && read + 1 < str.length) {
                            const lo = str.charCodeAt(read + 1);
                            if (lo >= 0xDC00 && lo <= 0xDFFF) {
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                units = 2;
                            } else {
                                cp = 0xFFFD;
                            }
                        } else if (cp >= 0xD800 && cp <= 0xDFFF) {
                            cp = 0xFFFD;
                        }
                        const need = cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
                        if (written + need > destination.length) break;
                        if (need === 1) {
                            destination[written++] = cp;
                        } else if (need === 2) {
                            destination[written++] = 0xC0 | (cp >> 6);
                            destination[written++] = 0x80 | (cp & 0x3F);
                        } else if (need === 3) {
                            destination[written++] = 0xE0 | (cp >> 12);
                            destination[written++] = 0x80 | ((cp >> 6) & 0x3F);
                            destination[written++] = 0x80 | (cp & 0x3F);
                        } else {
                            destination[written++] = 0xF0 | (cp >> 18);
                            destination[written++] = 0x80 | ((cp >> 12) & 0x3F);
                            destination[written++] = 0x80 | ((cp >> 6) & 0x3F);
                            destination[written++] = 0x80 | (cp & 0x3F);
                        }
                        read += units;
                    }
                    return { read, written };
                }
            }

            class TextDecoder {
                constructor(label = 'utf-8', options = {}) {
                    const norm = String(label === undefined ? 'utf-8' : label).trim().toLowerCase();
                    if (UTF8_LABELS.has(norm)) {
                        this._encoding = 'utf-8';
                    } else if (LATIN1_LABELS.has(norm)) {
                        this._encoding = 'windows-1252';
                    } else {
                        throw new RangeError(`The encoding label provided ('${label}') is invalid.`);
                    }
                    this._fatal = Boolean(options && options.fatal);
                    this._ignoreBOM = Boolean(options && options.ignoreBOM);
                }
                get encoding() { return this._encoding; }
                get fatal() { return this._fatal; }
                get ignoreBOM() { return this._ignoreBOM; }
                decode(input, _options) {
                    const bytes = toUint8View(input);
                    if (this._encoding === 'windows-1252') {
                        let s = '';
                        for (let i = 0; i < bytes.length; i++) {
                            s += String.fromCharCode(bytes[i]);
                        }
                        return s;
                    }
                    return decodeUtf8Bytes(bytes, this._fatal, this._ignoreBOM);
                }
            }

            globalThis.TextEncoder = TextEncoder;
            globalThis.TextDecoder = TextDecoder;
        })();
        "#,
        "<gjs-bootstrap-text-encoding>",
    )?;
    Ok(())
}

/// Build the GJS `system` module (`import system from 'system'` / `imports.system`).
pub fn build_system_module(
    ctx: &EngineContext,
    gi: &GiContextState,
    program_name: &str,
    argv: &[String],
) -> EngineResult<JsValue> {
    let sys = ctx.make_object()?;
    // Compatible GJS numeric version (1.86.0 -> 18600)
    sys.set_property("version", &ctx.make_i32(18600)?)?;
    sys.set_property("programInvocationName", &ctx.make_string(program_name)?)?;
    sys.set_property("programPath", &ctx.make_string(program_name)?)?;

    let args_arr = ctx.make_array(argv.len())?;
    for (i, a) in argv.iter().enumerate() {
        args_arr.array_set(i, &ctx.make_string(a)?)?;
    }
    sys.set_property("programArgs", &args_arr)?;

    let gc_fn = ctx.make_function("gc", |inv| {
        inv.ctx.gc(true)?;
        inv.ctx.undefined()
    })?;
    sys.set_property("gc", &gc_fn)?;

    let exit_fn = ctx.make_function("exit", |inv| {
        let code = inv
            .args
            .first()
            .and_then(|v| v.as_i32().ok())
            .unwrap_or(0);
        std::process::exit(code);
    })?;
    sys.set_property("exit", &exit_fn)?;

    let addr_fn = ctx.make_function("addressOf", |inv| {
        let h = inv.args.first().map(|v| v.raw()).unwrap_or(0);
        inv.ctx.make_string(&format!("0x{h:016x}"))
    })?;
    sys.set_property("addressOf", &addr_fn)?;

    let gi_diag = gi.clone();
    let diag_fn = ctx.make_function("engineInfo", move |inv| {
        let info = inv.ctx.info();
        let stats = inv.ctx.memory_stats().unwrap_or_default();
        let obj = inv.ctx.make_object()?;
        obj.set_property("name", &inv.ctx.make_string(&info.engine_name)?)?;
        obj.set_property("version", &inv.ctx.make_string(&info.engine_version)?)?;
        obj.set_property("abiVersion", &inv.ctx.make_i32(info.abi_version as i32)?)?;
        obj.set_property("gcCount", &inv.ctx.make_f64(stats.gc_count as f64)?)?;
        obj.set_property("usedHeapBytes", &inv.ctx.make_f64(stats.used_heap_bytes as f64)?)?;
        let ns_list = gi_diag.loaded_namespaces();
        let ns_arr = inv.ctx.make_array(ns_list.len())?;
        for (i, n) in ns_list.iter().enumerate() {
            ns_arr.array_set(i, &inv.ctx.make_string(n)?)?;
        }
        obj.set_property("loadedGiNamespaces", &ns_arr)?;
        Ok(obj)
    })?;
    sys.set_property("engineInfo", &diag_fn)?;

    Ok(sys)
}

/// Build the GJS `gettext` module (`import * as Gettext from 'gettext'`).
pub fn build_gettext_module(ctx: &EngineContext) -> EngineResult<JsValue> {
    let gt = ctx.make_object()?;
    let identity = ctx.make_function("gettext", |inv| {
        if let Some(a) = inv.args.first() {
            Ok(a.clone())
        } else {
            inv.ctx.make_string("")
        }
    })?;
    let ngettext = ctx.make_function("ngettext", |inv| {
        let n = inv.args.get(2).and_then(|v| v.as_i32().ok()).unwrap_or(1);
        if n == 1 {
            Ok(inv.args.first().cloned().unwrap_or(inv.ctx.make_string("")?))
        } else {
            Ok(inv.args.get(1).cloned().unwrap_or(inv.ctx.make_string("")?))
        }
    })?;
    let noop = ctx.make_function("noop", |inv| inv.ctx.undefined())?;
    let setlocale_fn = ctx.make_function("setlocale", |inv| {
        if let Some(loc) = inv.args.get(1) {
            if let Ok(s) = loc.as_string() {
                if !s.is_empty() {
                    return inv.ctx.make_string(&s);
                }
            }
        }
        let cur = std::env::var("LC_ALL")
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_else(|_| "C".into());
        inv.ctx.make_string(&cur)
    })?;
    let locale_cat = ctx.make_object()?;
    locale_cat.set_property("CTYPE", &ctx.make_i32(0)?)?;
    locale_cat.set_property("NUMERIC", &ctx.make_i32(1)?)?;
    locale_cat.set_property("TIME", &ctx.make_i32(2)?)?;
    locale_cat.set_property("COLLATE", &ctx.make_i32(3)?)?;
    locale_cat.set_property("MONETARY", &ctx.make_i32(4)?)?;
    locale_cat.set_property("MESSAGES", &ctx.make_i32(5)?)?;
    locale_cat.set_property("ALL", &ctx.make_i32(6)?)?;

    gt.set_property("gettext", &identity)?;
    gt.set_property("dgettext", &ctx.make_function("dgettext", |inv| {
        Ok(inv.args.get(1).cloned().unwrap_or(inv.ctx.make_string("")?))
    })?)?;
    gt.set_property("dcgettext", &ctx.make_function("dcgettext", |inv| {
        Ok(inv.args.get(1).cloned().unwrap_or(inv.ctx.make_string("")?))
    })?)?;
    gt.set_property("ngettext", &ngettext)?;
    gt.set_property("dngettext", &ctx.make_function("dngettext", |inv| {
        let n = inv.args.get(3).and_then(|v| v.as_i32().ok()).unwrap_or(1);
        if n == 1 {
            Ok(inv.args.get(1).cloned().unwrap_or(inv.ctx.make_string("")?))
        } else {
            Ok(inv.args.get(2).cloned().unwrap_or(inv.ctx.make_string("")?))
        }
    })?)?;
    gt.set_property("pgettext", &ctx.make_function("pgettext", |inv| {
        Ok(inv.args.get(1).cloned().unwrap_or(inv.ctx.make_string("")?))
    })?)?;
    gt.set_property("dpgettext", &ctx.make_function("dpgettext", |inv| {
        Ok(inv.args.get(2).cloned().unwrap_or(inv.ctx.make_string("")?))
    })?)?;
    gt.set_property("bindtextdomain", &noop)?;
    gt.set_property("textdomain", &noop)?;
    gt.set_property("setlocale", &setlocale_fn)?;
    gt.set_property("LocaleCategory", &locale_cat)?;
    Ok(gt)
}

fn install_legacy_imports(
    ctx: &EngineContext,
    gi: &GiContextState,
    sys_obj: &JsValue,
    gettext_obj: &JsValue,
    cairo_obj: &JsValue,
    search_paths: &[PathBuf],
) -> EngineResult<()> {
    let global = ctx.global()?;
    let imports = ctx.make_object()?;
    imports.set_property("system", sys_obj)?;
    imports.set_property("gettext", gettext_obj)?;
    imports.set_property("cairo", cairo_obj)?;

    let sp = ctx.make_array(search_paths.len())?;
    for (i, p) in search_paths.iter().enumerate() {
        sp.array_set(i, &ctx.make_string(&p.to_string_lossy())?)?;
    }
    imports.set_property("searchPath", &sp)?;

    // Install internal GI loader hook and wrap `imports.gi` in a JS Proxy so ANY
    // `imports.gi.<Namespace>` works lazily (and respects `imports.gi.versions.<NS>`).
    let gi_loader = gi.clone();
    let load_ns_fn = ctx.make_function("__gjs_load_gi_ns", move |inv| {
        let ns = inv.args[0].to_js_string()?;
        let ver = inv
            .args
            .get(1)
            .filter(|v| v.kind() == GjsValueKind::String)
            .and_then(|v| v.as_string().ok());
        gi_loader.load_namespace(inv.ctx, &ns, ver.as_deref())
    })?;
    global.set_property("__gjs_internal_load_gi", &load_ns_fn)?;
    global.set_property("imports", &imports)?;

    ctx.eval_script(
        r#"
        (function() {
            'use strict';
            // Ensure globalThis.window === globalThis
            globalThis.window = globalThis;

            // --- Spec-compliant timers (setTimeout/clearTimeout/setInterval/clearInterval) ---
            const _nativeSetTimeout = globalThis.__gjs_set_timeout;
            const _nativeSetInterval = globalThis.__gjs_set_interval;
            const _nativeClearTimer = globalThis.__gjs_clear_timer;
            delete globalThis.__gjs_set_timeout;
            delete globalThis.__gjs_set_interval;
            delete globalThis.__gjs_clear_timer;

            function _checkTimerThis(receiver) {
                if (receiver !== undefined && receiver !== null && receiver !== globalThis) {
                    throw new TypeError('Illegal invocation');
                }
            }

            function setTimeout(callback, timeout = 0, ...args) {
                _checkTimerThis(this);
                if (typeof callback !== 'function') {
                    throw new TypeError('Callback must be a function');
                }
                const delay = Number(timeout) || 0;
                return _nativeSetTimeout(() => callback.apply(globalThis, args), delay);
            }

            function setInterval(callback, timeout = 0, ...args) {
                _checkTimerThis(this);
                if (typeof callback !== 'function') {
                    throw new TypeError('Callback must be a function');
                }
                const delay = Number(timeout) || 0;
                return _nativeSetInterval(() => callback.apply(globalThis, args), delay);
            }

            function clearTimeout(id = undefined) {
                _checkTimerThis(this);
                if (id !== undefined && id !== null) {
                    _nativeClearTimer(Number(id));
                }
            }

            function clearInterval(id = undefined) {
                _checkTimerThis(this);
                if (id !== undefined && id !== null) {
                    _nativeClearTimer(Number(id));
                }
            }

            globalThis.setTimeout = setTimeout;
            globalThis.setInterval = setInterval;
            globalThis.clearTimeout = clearTimeout;
            globalThis.clearInterval = clearInterval;

            // --- Console (GJS / WHATWG compatible) ---
            const _consoleOut = globalThis.__gjs_console_out;
            const _consoleErr = globalThis.__gjs_console_err;
            delete globalThis.__gjs_console_out;
            delete globalThis.__gjs_console_err;

            const _timers = new Map();
            const _counts = new Map();
            let _groupIndent = 0;

            function _nowMs() {
                if (typeof performance !== 'undefined' && typeof performance.now === 'function') {
                    return performance.now();
                }
                return Date.now();
            }

            function _formatObj(val, generic) {
                if (val === null) return 'null';
                if (val === undefined) return 'undefined';
                const t = typeof val;
                if (t === 'string') return val;
                if (t === 'number' || t === 'boolean' || t === 'bigint' || t === 'symbol') {
                    return String(val);
                }
                if (t === 'function') {
                    return val.name ? `[Function: ${val.name}]` : '[Function]';
                }
                if (!generic && val instanceof Error) {
                    return val.stack ? `${val.name}: ${val.message}\n${val.stack}` : `${val.name}: ${val.message}`;
                }
                if (val[Symbol.toStringTag] && val.__name__) {
                    return `[${val[Symbol.toStringTag]} ${val.__name__}]`;
                }
                try {
                    const keys = Object.keys(val);
                    const ctorName = val.constructor && val.constructor.name && val.constructor.name !== 'Object'
                        ? `${val.constructor.name} `
                        : '';
                    if (Array.isArray(val)) {
                        return JSON.stringify(val);
                    }
                    if (keys.length === 0) {
                        return `${ctorName}{}`;
                    }
                    return `${ctorName}${JSON.stringify(val)}`;
                } catch (_e) {
                    return String(val);
                }
            }

            function _formatConsoleArgs(args) {
                if (args.length === 0) return '';
                const first = args[0];
                if (typeof first === 'string' && args.length > 1 && /%[sdifoOc]/.test(first)) {
                    let idx = 1;
                    const formatted = first.replace(/%([sdifoOc%])/g, (match, spec) => {
                        if (spec === '%') return '%';
                        if (idx >= args.length) return match;
                        const arg = args[idx++];
                        switch (spec) {
                        case 's': return String(arg);
                        case 'd':
                        case 'i': return String(parseInt(arg, 10));
                        case 'f': return String(parseFloat(arg));
                        case 'o': return _formatObj(arg, false);
                        case 'O': return _formatObj(arg, true);
                        case 'c': return '';
                        default: return match;
                        }
                    });
                    const rest = args.slice(idx).map(a => _formatObj(a, false));
                    return rest.length ? `${formatted} ${rest.join(' ')}` : formatted;
                }
                return args.map(a => _formatObj(a, false)).join(' ');
            }

            function _indentPrefix() {
                return _groupIndent > 0 ? '  '.repeat(_groupIndent) : '';
            }

            const consoleObj = {
                [Symbol.toStringTag]: 'console',
                log(...args) {
                    _consoleOut(_indentPrefix() + _formatConsoleArgs(args));
                },
                info(...args) {
                    _consoleOut(_indentPrefix() + _formatConsoleArgs(args));
                },
                debug(...args) {
                    _consoleOut(_indentPrefix() + _formatConsoleArgs(args));
                },
                warn(...args) {
                    _consoleErr(_indentPrefix() + _formatConsoleArgs(args));
                },
                error(...args) {
                    _consoleErr(_indentPrefix() + _formatConsoleArgs(args));
                },
                assert(condition, ...args) {
                    if (condition) return;
                    if (args.length === 0) {
                        _consoleErr(_indentPrefix() + 'Assertion failed');
                    } else {
                        _consoleErr(_indentPrefix() + _formatConsoleArgs(args));
                    }
                },
                time(label = 'default') {
                    const key = String(label);
                    if (_timers.has(key)) {
                        _consoleErr(_indentPrefix() + `Timer '${key}' already exists`);
                        return;
                    }
                    _timers.set(key, _nowMs());
                },
                timeLog(label = 'default', ...args) {
                    const key = String(label);
                    if (!_timers.has(key)) {
                        _consoleErr(_indentPrefix() + `No time log found for label: '${key}'.`);
                        return;
                    }
                    const elapsed = (_nowMs() - _timers.get(key)).toFixed(3);
                    const suffix = args.length ? ' ' + _formatConsoleArgs(args) : '';
                    _consoleOut(_indentPrefix() + `${key}: ${elapsed}ms${suffix}`);
                },
                timeEnd(label = 'default') {
                    const key = String(label);
                    if (!_timers.has(key)) {
                        _consoleErr(_indentPrefix() + `No time log found for label: '${key}'.`);
                        return;
                    }
                    const elapsed = (_nowMs() - _timers.get(key)).toFixed(3);
                    _timers.delete(key);
                    _consoleOut(_indentPrefix() + `${key}: ${elapsed}ms`);
                },
                count(label = 'default') {
                    const key = String(label);
                    const next = (_counts.get(key) || 0) + 1;
                    _counts.set(key, next);
                    _consoleOut(_indentPrefix() + `${key}: ${next}`);
                },
                countReset(label = 'default') {
                    const key = String(label);
                    _counts.delete(key);
                },
                dir(item) {
                    _consoleOut(_indentPrefix() + _formatObj(item, true));
                },
                trace(...args) {
                    const msg = args.length ? _formatConsoleArgs(args) : 'Trace';
                    const stack = (new Error()).stack || '';
                    _consoleOut(_indentPrefix() + `${msg}\n${stack}`);
                },
                group(...args) {
                    if (args.length) {
                        _consoleOut(_indentPrefix() + _formatConsoleArgs(args));
                    }
                    _groupIndent++;
                },
                groupCollapsed(...args) {
                    this.group(...args);
                },
                groupEnd() {
                    if (_groupIndent > 0) _groupIndent--;
                },
                clear() {
                    _groupIndent = 0;
                },
                table(tabularData) {
                    _consoleOut(_indentPrefix() + _formatObj(tabularData, false));
                },
            };
            globalThis.console = consoleObj;

            // --- imports.gi Proxy ---
            const versions = Object.create(null);
            const cache = Object.create(null);
            imports.gi = new Proxy({ versions }, {
                get(target, prop) {
                    if (prop === 'versions') return versions;
                    if (typeof prop !== 'string' || prop.startsWith('_') || prop === 'then') {
                        return target[prop];
                    }
                    if (!(prop in cache)) {
                        const loaded = globalThis.__gjs_internal_load_gi(prop, versions[prop]);
                        if (prop === 'cairo' && loaded && imports.cairo) {
                            for (const k of Object.keys(imports.cairo)) {
                                loaded[k] = imports.cairo[k];
                            }
                        }
                        cache[prop] = loaded;
                    }
                    return cache[prop];
                }
            });

            // --- imports.format (upstream GJS vprintf semantics) ---
            let _numberFormatter = null;
            function vprintf(string, args) {
                let i = 0;
                let usePos = false;
                return String(string).replace(
                    /%(?:([1-9][0-9]*)\$)?(I+)?([0-9]+)?(?:\.([0-9]+))?(.)/g,
                    function (str, posGroup, flagsGroup, widthGroup, precisionGroup, genericGroup) {
                        if (precisionGroup !== '' && precisionGroup !== undefined && genericGroup !== 'f') {
                            throw new Error("Precision can only be specified for 'f'");
                        }
                        const hasAlternativeIntFlag = flagsGroup && flagsGroup.indexOf('I') !== -1;
                        if (hasAlternativeIntFlag && genericGroup !== 'd') {
                            throw new Error("Alternative output digits can only be specified for 'd'");
                        }
                        const pos = parseInt(posGroup, 10) || 0;
                        if (!usePos && i === 0) {
                            usePos = pos > 0;
                        }
                        if ((usePos && pos === 0) || (!usePos && pos > 0)) {
                            throw new Error('Numbered and unnumbered conversion specifications cannot be mixed');
                        }
                        const fillChar = widthGroup && widthGroup[0] === '0' ? '0' : ' ';
                        const width = parseInt(widthGroup, 10) || 0;
                        function fillWidth(s, c, w) {
                            const fill = c.repeat(w);
                            return fill.slice(s.length) + s;
                        }
                        function getArg() {
                            return usePos ? args[pos - 1] : args[i++];
                        }
                        let s = '';
                        switch (genericGroup) {
                        case '%':
                            return '%';
                        case 's':
                            s = String(getArg());
                            break;
                        case 'd': {
                            const intV = parseInt(getArg(), 10);
                            if (hasAlternativeIntFlag) {
                                _numberFormatter = _numberFormatter || new Intl.NumberFormat();
                                s = _numberFormatter.format(intV);
                            } else {
                                s = intV.toString();
                            }
                            break;
                        }
                        case 'x':
                            s = parseInt(getArg(), 10).toString(16);
                            break;
                        case 'f':
                            if (precisionGroup === '' || precisionGroup === undefined) {
                                s = parseFloat(getArg()).toString();
                            } else {
                                s = parseFloat(getArg()).toFixed(parseInt(precisionGroup, 10));
                            }
                            break;
                        default:
                            throw new Error(`Unsupported conversion character %${genericGroup}`);
                        }
                        return fillWidth(s, fillChar, width);
                    }
                );
            }
            imports.format = {
                vprintf,
                format(...args) { return vprintf(this, args); },
                printf(fmt, ...args) { print(vprintf(fmt, args)); },
            };

            // --- imports.byteArray ---
            imports.byteArray = {
                fromString(str, encoding = 'utf-8') {
                    const s = String(str);
                    const enc = String(encoding || 'utf-8').trim().toLowerCase();
                    if (enc === 'utf-8' || enc === 'utf8') {
                        return new globalThis.TextEncoder().encode(s);
                    }
                    const out = new Uint8Array(s.length);
                    for (let i = 0; i < s.length; i++) {
                        out[i] = s.charCodeAt(i) & 0xFF;
                    }
                    return out;
                },
                toString(bytes, encoding = 'utf-8') {
                    if (bytes === undefined || bytes === null) return '';
                    const decoder = new globalThis.TextDecoder(encoding || 'utf-8');
                    return decoder.decode(bytes);
                },
                fromArray(arr) {
                    return Uint8Array.from(arr);
                }
            };

            // --- imports.lang (bind, Class, Interface, property helpers) ---
            function _getPropertyDescriptor(obj, property) {
                if (!obj) return undefined;
                if (Object.prototype.hasOwnProperty.call(obj, property)) {
                    return Object.getOwnPropertyDescriptor(obj, property);
                }
                return _getPropertyDescriptor(Object.getPrototypeOf(obj), property);
            }

            function _copyProperty(source, dest, property) {
                const descriptor = _getPropertyDescriptor(source, property);
                if (descriptor) {
                    Object.defineProperty(dest, property, descriptor);
                }
            }

            function LangInterface(params) {
                const iface = function () {
                    throw new TypeError(`Cannot instantiate interface ${params.Name || 'Anonymous'}`);
                };
                Object.defineProperty(iface, 'name', {
                    value: params.Name || 'Interface',
                    configurable: true,
                });
                iface.$gtype = null;
                iface._interfaceMethods = Object.create(null);
                for (const key of Object.keys(params)) {
                    if (key === 'Name' || key === 'Requires' || key === 'Signals' || key === 'Properties') {
                        continue;
                    }
                    iface._interfaceMethods[key] = Object.getOwnPropertyDescriptor(params, key);
                }
                return iface;
            }

            function LangClass(params) {
                if (!params || !params.Name) {
                    throw new TypeError("Classes require an explicit 'Name' parameter.");
                }
                const parentClass = params.Extends || null;
                const ctor = function (...args) {
                    if (typeof this._init === 'function') {
                        this._init(...args);
                    }
                };
                if (parentClass) {
                    ctor.prototype = Object.create(parentClass.prototype);
                    ctor.prototype.constructor = ctor;
                }
                ctor.$super = parentClass;
                ctor.prototype.__name__ = params.Name;

                // Mix in Implemented interfaces
                if (Array.isArray(params.Implements)) {
                    for (const iface of params.Implements) {
                        const methods = iface && iface._interfaceMethods;
                        if (methods) {
                            for (const key of Object.keys(methods)) {
                                Object.defineProperty(ctor.prototype, key, methods[key]);
                            }
                        }
                    }
                }

                // Define class methods and properties with `this.parent(...)` support
                for (const key of Object.keys(params)) {
                    if (key === 'Name' || key === 'Extends' || key === 'Implements' || key === 'Abstract') {
                        continue;
                    }
                    const desc = Object.getOwnPropertyDescriptor(params, key);
                    if (desc && typeof desc.value === 'function' && parentClass) {
                        const fn = desc.value;
                        const wrapped = function (...args) {
                            const prevParent = this.parent;
                            const superMethod = parentClass.prototype[key];
                            this.parent = typeof superMethod === 'function'
                                ? (...pargs) => superMethod.apply(this, pargs)
                                : undefined;
                            try {
                                return fn.apply(this, args);
                            } finally {
                                this.parent = prevParent;
                            }
                        };
                        Object.defineProperty(ctor.prototype, key, {
                            value: wrapped,
                            writable: true,
                            enumerable: false,
                            configurable: true,
                        });
                    } else if (desc) {
                        Object.defineProperty(ctor.prototype, key, desc);
                    }
                }

                return ctor;
            }

            imports.lang = {
                Class: LangClass,
                Interface: LangInterface,
                countProperties(obj) {
                    let count = 0;
                    for (const _p in obj) count += 1;
                    return count;
                },
                copyProperties(source, dest) {
                    for (const prop in source) _copyProperty(source, dest, prop);
                },
                copyPublicProperties(source, dest) {
                    for (const prop in source) {
                        if (typeof prop === 'string' && prop.startsWith('_')) continue;
                        _copyProperty(source, dest, prop);
                    }
                },
                bind(obj, callback, ...bindArguments) {
                    if (typeof obj !== 'object') {
                        throw new Error(`first argument to Lang.bind() must be an object, not ${typeof obj}`);
                    }
                    if (typeof callback !== 'function') {
                        throw new Error(`second argument to Lang.bind() must be a function, not ${typeof callback}`);
                    }
                    if (arguments.length === 2) {
                        return callback.bind(obj);
                    }
                    const me = obj;
                    return function (...args) {
                        return callback.apply(me, args.concat(bindArguments));
                    };
                },
            };

            // --- imports.signals / imports._signals (exact upstream GJS semantics) ---
            function _connectFull(name, callback, after) {
                if (typeof callback !== 'function') {
                    throw new Error('When connecting signal must give a callback that is a function');
                }
                if (this._signalConnections === undefined) {
                    this._signalConnections = Object.create(null);
                    this._signalConnectionsByName = Object.create(null);
                    this._nextConnectionId = 1;
                }
                const id = this._nextConnectionId;
                this._nextConnectionId += 1;

                this._signalConnections[id] = { name, callback, after };

                const connectionsByName = this._signalConnectionsByName[name] ?? [];
                if (!connectionsByName.length) {
                    this._signalConnectionsByName[name] = connectionsByName;
                }
                connectionsByName.push(id);
                return id;
            }

            function _connect(name, callback) {
                return _connectFull.call(this, name, callback, false);
            }

            function _connectAfter(name, callback) {
                return _connectFull.call(this, name, callback, true);
            }

            function _disconnect(id) {
                const connection = this._signalConnections?.[id];
                if (!connection) {
                    throw new Error(`No signal connection ${id} found`);
                }
                if (connection.disconnected) {
                    throw new Error(`Signal handler id ${id} already disconnected`);
                }
                connection.disconnected = true;
                delete this._signalConnections[id];

                const ids = this._signalConnectionsByName[connection.name];
                if (!ids) return;
                const idx = ids.indexOf(id);
                if (idx !== -1) ids.splice(idx, 1);
                if (ids.length === 0) {
                    delete this._signalConnectionsByName[connection.name];
                }
            }

            function _signalHandlerIsConnected(id) {
                const connection = this._signalConnections?.[id];
                return !!connection && !connection.disconnected;
            }

            function _disconnectAll() {
                Object.values(this._signalConnections ?? {}).forEach(c => (c.disconnected = true));
                delete this._signalConnections;
                delete this._signalConnectionsByName;
            }

            function _callSignalHandlers(handlers, argArray) {
                for (const handler of handlers) {
                    if (handler.disconnected) continue;
                    try {
                        const ret = handler.callback.apply(null, argArray);
                        if (ret === true) return true;
                    } catch (e) {
                        logError(e, `Exception in callback for signal: ${handler.name}`);
                    }
                }
                return false;
            }

            function _emit(name, ...args) {
                const connections = this._signalConnectionsByName?.[name];
                if (!connections) return;
                const handlers = connections.map(id => this._signalConnections[id]);
                const argArray = [this, ...args];
                const afterHandlers = [];
                const beforeHandlers = handlers.filter(c => {
                    if (!c.after) return true;
                    afterHandlers.push(c);
                    return false;
                });
                if (!_callSignalHandlers(beforeHandlers, argArray)) {
                    _callSignalHandlers(afterHandlers, argArray);
                }
            }

            function _addSignalMethod(proto, functionName, func) {
                if (proto[functionName] && proto[functionName] !== func) {
                    log(`WARNING: addSignalMethods is replacing existing ${proto} ${functionName} method`);
                }
                proto[functionName] = func;
            }

            function addSignalMethods(proto) {
                _addSignalMethod(proto, 'connect', _connect);
                _addSignalMethod(proto, 'connectAfter', _connectAfter);
                _addSignalMethod(proto, 'disconnect', _disconnect);
                _addSignalMethod(proto, 'emit', _emit);
                _addSignalMethod(proto, 'signalHandlerIsConnected', _signalHandlerIsConnected);
                _addSignalMethod(proto, 'disconnectAll', _disconnectAll);
            }

            const WithSignals = new LangInterface({
                Name: 'WithSignals',
                connect: _connect,
                connectAfter: _connectAfter,
                disconnect: _disconnect,
                emit: _emit,
                signalHandlerIsConnected: _signalHandlerIsConnected,
                disconnectAll: _disconnectAll,
            });

            imports._signals = {
                _connect,
                _connectAfter,
                _disconnect,
                _emit,
                _signalHandlerIsConnected,
                _disconnectAll,
                addSignalMethods,
            };
            imports.signals = {
                _connect,
                _connectAfter,
                _disconnect,
                _emit,
                _signalHandlerIsConnected,
                _disconnectAll,
                addSignalMethods,
                WithSignals,
            };

            // --- imports.mainloop (backed by GLib.MainLoop map) ---
            const _mainLoops = Object.create(null);
            const _runningLoops = new WeakSet();
            imports.mainloop = {
                _mainLoops,
                run(name) {
                    const GLib = imports.gi.GLib;
                    const key = name === undefined ? '' : String(name);
                    if (!_mainLoops[key]) {
                        _mainLoops[key] = new GLib.MainLoop(null, false);
                    }
                    const loop = _mainLoops[key];
                    _runningLoops.add(loop);
                    try {
                        loop.run();
                    } finally {
                        _runningLoops.delete(loop);
                    }
                },
                quit(name) {
                    const key = name === undefined ? '' : String(name);
                    if (!_mainLoops[key]) {
                        throw new Error('No main loop with this id');
                    }
                    const loop = _mainLoops[key];
                    _mainLoops[key] = null;
                    const running = typeof loop.is_running === 'function'
                        ? loop.is_running()
                        : _runningLoops.has(loop);
                    if (!running) {
                        throw new Error('Main loop was stopped already');
                    }
                    _runningLoops.delete(loop);
                    loop.quit();
                },
                idle_add(handler, priority) {
                    const GLib = imports.gi.GLib;
                    const prio = priority !== undefined ? priority : GLib.PRIORITY_DEFAULT_IDLE;
                    return GLib.idle_add(prio, handler);
                },
                timeout_add(timeout, handler, priority) {
                    const GLib = imports.gi.GLib;
                    const prio = priority !== undefined ? priority : GLib.PRIORITY_DEFAULT;
                    return GLib.timeout_add(prio, timeout, handler);
                },
                timeout_add_seconds(timeout, handler, priority) {
                    const GLib = imports.gi.GLib;
                    const prio = priority !== undefined ? priority : GLib.PRIORITY_DEFAULT;
                    if (typeof GLib.timeout_add_seconds === 'function') {
                        return GLib.timeout_add_seconds(prio, timeout, handler);
                    }
                    return GLib.timeout_add(prio, timeout * 1000, handler);
                },
                source_remove(id) {
                    const GLib = imports.gi.GLib;
                    return GLib.source_remove(id);
                },
            };

            // --- imports.package (minimal upstream GJS application helpers) ---
            const pkgMod = {
                name: '',
                version: '',
                prefix: '',
                datadir: '',
                libdir: '',
                pkgdatadir: '',
                pkglibdir: '',
                moduledir: '',
                localedir: '',
                init(params = {}) {
                    globalThis.pkg = pkgMod;
                    pkgMod.name = params.name || imports.system.programInvocationName || 'gjs-v8';
                    pkgMod.version = params.version || '0.0.0';
                    pkgMod.prefix = params.prefix || '/usr/local';
                    pkgMod.libdir = params.libdir || `${pkgMod.prefix}/lib`;
                    pkgMod.datadir = `${pkgMod.prefix}/share`;
                    pkgMod.pkgdatadir = `${pkgMod.datadir}/${pkgMod.name}`;
                    pkgMod.pkglibdir = `${pkgMod.libdir}/${pkgMod.name}`;
                    pkgMod.moduledir = pkgMod.pkgdatadir;
                    pkgMod.localedir = `${pkgMod.datadir}/locale`;
                },
                initFormat() {
                    String.prototype.format = imports.format.format;
                },
                initGettext() {
                    const gt = imports.gettext;
                    gt.bindtextdomain(pkgMod.name, pkgMod.localedir);
                    gt.textdomain(pkgMod.name);
                    globalThis._ = gt.gettext;
                    globalThis.C_ = gt.pgettext;
                    globalThis.N_ = s => s;
                    globalThis.ngettext = gt.ngettext;
                },
                require(libs) {
                    if (!libs || typeof libs !== 'object') return;
                    for (const [lib, ver] of Object.entries(libs)) {
                        if (ver) imports.gi.versions[lib] = ver;
                        const _loaded = imports.gi[lib];
                        if (!_loaded) {
                            throw new Error(`Unsatisfied dependency: ${lib} ${ver}`);
                        }
                    }
                },
                checkSymbol(lib, ver, symbol) {
                    try {
                        if (ver) imports.gi.versions[lib] = ver;
                        const ns = imports.gi[lib];
                        if (!ns) return false;
                        if (!symbol) return true;
                        let cur = ns;
                        for (const part of String(symbol).split('.')) {
                            if (cur == null) return false;
                            cur = cur[part];
                            if (cur === undefined) return false;
                        }
                        return cur !== undefined;
                    } catch (_e) {
                        return false;
                    }
                },
                requireSymbol(lib, ver, symbol) {
                    if (!pkgMod.checkSymbol(lib, ver, symbol)) {
                        throw new Error(`Unsatisfied dependency: ${lib} ${ver} (${symbol})`);
                    }
                },
                run(moduleObj) {
                    if (moduleObj && typeof moduleObj.main === 'function') {
                        return moduleObj.main([imports.system.programInvocationName, ...ARGV]);
                    }
                    return 0;
                },
                start(params) {
                    pkgMod.init(params);
                    return 0;
                },
            };
            imports.package = pkgMod;

            // Expose gettext.domain(name) convenience helper matching upstream GJS
            imports.gettext.domain = function (domainName) {
                return {
                    gettext: msg => imports.gettext.dgettext(domainName, msg),
                    ngettext: (msg, plural, n) => imports.gettext.dngettext(domainName, msg, plural, n),
                    pgettext: (ctx, msg) => imports.gettext.dpgettext(domainName, ctx, msg),
                };
            };
        })();
        "#,
        "<gjs-bootstrap-imports>",
    )?;

    Ok(())
}
