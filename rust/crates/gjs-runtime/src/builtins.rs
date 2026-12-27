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

    // console.{log,info,warn,error,debug}
    let console = ctx.make_object()?;
    let clog = ctx.make_function("log", |inv| {
        println!("{}", format_print_args(&inv.args));
        inv.ctx.undefined()
    })?;
    let cerr = ctx.make_function("error", |inv| {
        eprintln!("{}", format_print_args(&inv.args));
        inv.ctx.undefined()
    })?;
    console.set_property("log", &clog)?;
    console.set_property("info", &clog)?;
    console.set_property("debug", &clog)?;
    console.set_property("warn", &cerr)?;
    console.set_property("error", &cerr)?;
    global.set_property("console", &console)?;

    // ARGV
    let argv_arr = ctx.make_array(argv.len())?;
    for (i, a) in argv.iter().enumerate() {
        let sv = ctx.make_string(a)?;
        argv_arr.array_set(i, &sv)?;
    }
    global.set_property("ARGV", &argv_arr)?;

    // setTimeout / clearTimeout / setInterval / clearInterval / queueMicrotask backed by GLib
    let timer_map: Rc<RefCell<HashMap<u32, u32>>> = Rc::new(RefCell::new(HashMap::new()));
    let next_tid = Rc::new(RefCell::new(1u32));

    {
        let tm = timer_map.clone();
        let nt = next_tid.clone();
        let f_st = ctx.make_function("setTimeout", move |inv| {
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
                let _ = winv.ctx.call(&cb, None, &refs);
                winv.ctx.make_bool(false) // SOURCE_REMOVE
            })?;
            let src_id = schedule_timeout_js(inv.ctx, 0, delay, wrapped)?;
            tm.borrow_mut().insert(tid, src_id);
            inv.ctx.make_i32(tid as i32)
        })?;
        global.set_property("setTimeout", &f_st)?;
    }

    {
        let tm = timer_map.clone();
        let nt = next_tid.clone();
        let f_si = ctx.make_function("setInterval", move |inv| {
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
            let tid = {
                let mut n = nt.borrow_mut();
                let id = *n;
                *n += 1;
                id
            };
            let wrapped = inv.ctx.make_function("__interval_tick", move |winv| {
                let _ = winv.ctx.call(&cb, None, &[]);
                winv.ctx.make_bool(true) // SOURCE_CONTINUE
            })?;
            let src_id = schedule_timeout_js(inv.ctx, 0, delay, wrapped)?;
            tm.borrow_mut().insert(tid, src_id);
            inv.ctx.make_i32(tid as i32)
        })?;
        global.set_property("setInterval", &f_si)?;
    }

    {
        let tm = timer_map.clone();
        let f_clear = ctx.make_function("clearTimeout", move |inv| {
            if let Some(a) = inv.args.first() {
                if let Ok(tid) = a.as_f64() {
                    if let Some(src_id) = tm.borrow_mut().remove(&(tid as u32)) {
                        source_remove(src_id);
                    }
                }
            }
            inv.ctx.undefined()
        })?;
        global.set_property("clearTimeout", &f_clear)?;
        global.set_property("clearInterval", &f_clear)?;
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
    gt.set_property("gettext", &identity)?;
    gt.set_property("dgettext", &ctx.make_function("dgettext", |inv| {
        Ok(inv.args.get(1).cloned().unwrap_or(inv.ctx.make_string("")?))
    })?)?;
    gt.set_property("ngettext", &ngettext)?;
    gt.set_property("bindtextdomain", &noop)?;
    gt.set_property("textdomain", &noop)?;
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
            const versions = Object.create(null);
            const cache = Object.create(null);
            imports.gi = new Proxy({ versions }, {
                get(target, prop) {
                    if (prop === 'versions') return versions;
                    if (typeof prop !== 'string' || prop.startsWith('_') || prop === 'then') {
                        return target[prop];
                    }
                    if (!(prop in cache)) {
                        cache[prop] = globalThis.__gjs_internal_load_gi(prop, versions[prop]);
                    }
                    return cache[prop];
                }
            });
            imports.format = {
                vprintf(fmt, args) {
                    let i = 0;
                    return fmt.replace(/%[sdif%]/g, m => (m === '%%' ? '%' : String(args[i++])));
                },
                format(...args) { return imports.format.vprintf(this, args); }
            };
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
        })();
        "#,
        "<gjs-bootstrap-imports>",
    )?;

    Ok(())
}
