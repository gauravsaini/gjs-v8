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
    let inspector_active = ctx.make_function("__gjs_inspector_active", |inv| {
        inv.ctx.make_bool(inv.ctx.is_inspector_attached())
    })?;
    global.set_property("__gjs_console_out", &console_out)?;
    global.set_property("__gjs_console_err", &console_err)?;
    global.set_property("__gjs_inspector_active", &inspector_active)?;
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
    install_console_globals(ctx)?;

    Ok(())
}

/// Retrieve the synthetic `'console'` ES module exports object installed by
/// `install_console_globals` without capturing any `JsValue` in a Rust closure
/// (avoiding `ContextInner -> resolver -> JsValue -> Rc<ContextInner>` cycles).
pub(crate) fn get_console_module(ctx: &EngineContext) -> EngineResult<JsValue> {
    ctx.global()?
        .get_property("imports")?
        .get_property("__console_module__")
}

/// Ensure a GI namespace object exposes non-enumerable `[Symbol.toStringTag] = 'GIRepositoryNamespace'`
/// and `__name__ = name` (matching upstream GJS so `console.log(GLib)` formats as
/// `[GIRepositoryNamespace GLib]` and `GLib.toString()` returns `[object GIRepositoryNamespace]`).
pub(crate) fn tag_gi_namespace(
    ctx: &EngineContext,
    ns: &JsValue,
    name: &str,
) -> EngineResult<()> {
    let tagger = ctx.eval_script(
        r#"(function(ns, name) {
            if (!ns || (typeof ns !== 'object' && typeof ns !== 'function')) return;
            if (ns.__name__ === undefined) {
                try {
                    Object.defineProperty(ns, '__name__', {
                        value: name,
                        writable: false,
                        enumerable: false,
                        configurable: true,
                    });
                } catch (_e) {}
            }
            if (ns[Symbol.toStringTag] === undefined) {
                try {
                    Object.defineProperty(ns, Symbol.toStringTag, {
                        value: 'GIRepositoryNamespace',
                        writable: false,
                        enumerable: false,
                        configurable: true,
                    });
                } catch (_e) {}
            }
        })"#,
        "<gjs-tag-gi-namespace>",
    )?;
    let name_val = ctx.make_string(name)?;
    let _ = ctx.call(&tagger, None, &[ns, &name_val])?;
    Ok(())
}

/// Install WHATWG / upstream GJS 1.86.0 `globalThis.console` in its own bootstrap
/// script (`<gjs-bootstrap-console>`) and attach the `'console'` ES module exports
/// object non-enumerably on `imports.__console_module__`.
fn install_console_globals(ctx: &EngineContext) -> EngineResult<()> {
    let _ = ctx.eval_script(
        r#"
        (function() {
            'use strict';

            // On V8, format Error.stack in SpiderMonkey/GJS `func@file:line:col` style
            // so upstream GJS console.trace / stack frame extractors behave identically
            // across V8 and SpiderMonkey.
            if (typeof Error.captureStackTrace === 'function' && !Error.prepareStackTrace) {
                Error.prepareStackTrace = function (_err, sites) {
                    return sites.map(site => {
                        let fn = site.getFunctionName() || '';
                        if (fn === '<anonymous>' || fn.endsWith('.<anonymous>')) {
                            fn = '';
                        } else {
                            fn = fn.replace(/[^A-Za-z0-9_./<]/g, '');
                        }
                        const file = (typeof site.getScriptNameOrSourceURL === 'function' && site.getScriptNameOrSourceURL())
                            || site.getFileName()
                            || '<unknown>';
                        const line = site.getLineNumber() || 0;
                        const col = site.getColumnNumber() || 0;
                        return `${fn}@${file}:${line}:${col}`;
                    }).join('\n') + '\n';
                };
            }

            const _nativeConsole = (typeof globalThis.console === 'object' && globalThis.console !== null)
                ? globalThis.console
                : null;
            const _consoleOut = globalThis.__gjs_console_out;
            const _consoleErr = globalThis.__gjs_console_err;
            const _isInspectorActive = globalThis.__gjs_inspector_active;
            delete globalThis.__gjs_console_out;
            delete globalThis.__gjs_console_err;
            delete globalThis.__gjs_inspector_active;

            function _emitInspectorConsole(method, args) {
                if (_nativeConsole && typeof _isInspectorActive === 'function' && _isInspectorActive()) {
                    const fn = _nativeConsole[method];
                    if (typeof fn === 'function') {
                        try {
                            fn.apply(_nativeConsole, args);
                        } catch (_e) {}
                    }
                }
            }

            const DEFAULT_LOG_DOMAIN = 'Gjs-Console';

            const FALLBACK_LEVEL_CRITICAL = 1 << 3;
            const FALLBACK_LEVEL_WARNING = 1 << 4;
            const FALLBACK_LEVEL_MESSAGE = 1 << 5;
            const FALLBACK_LEVEL_INFO = 1 << 6;
            const FALLBACK_LEVEL_DEBUG = 1 << 7;

            const specifierTest = /%(d|i|s|f|o|O|c|%)/;

            function _getGLib() {
                try {
                    return globalThis.imports && globalThis.imports.gi && globalThis.imports.gi.GLib;
                } catch (_e) {
                    return null;
                }
            }

            function _nowMicros() {
                const GLib = _getGLib();
                if (GLib && typeof GLib.get_monotonic_time === 'function') {
                    return GLib.get_monotonic_time();
                }
                if (typeof performance !== 'undefined' && typeof performance.now === 'function') {
                    return performance.now() * 1000;
                }
                return Date.now() * 1000;
            }

            function _safeJsonStringify(item) {
                try {
                    const out = JSON.stringify(item, null, 4);
                    return out === undefined ? String(item) : out;
                } catch (_e) {
                    return String(item);
                }
            }

            function formatGenerically(item) {
                return _safeJsonStringify(item);
            }

            function formatOptimally(item) {
                const GLib = _getGLib();
                if (item instanceof Error || (GLib && GLib.Error && item instanceof GLib.Error)) {
                    return `${item.toString()}${item.stack ? '\n' : ''}${item.stack
                        ? item.stack
                            .split('\n')
                            .map(line => line.padStart(2, ' '))
                            .join('\n')
                        : ''}`;
                }

                if (typeof item === 'object' && item !== null) {
                    if (item[Symbol.toStringTag] === 'GIRepositoryNamespace') {
                        return `[${item[Symbol.toStringTag]} ${item.__name__}]`;
                    }
                    const ctorName = item.constructor && item.constructor.name;
                    if (ctorName && ctorName !== 'Object') {
                        return `${ctorName} ${_safeJsonStringify(item)}`;
                    }
                }
                return _safeJsonStringify(item);
            }

            class Console {
                #groupIndentation = '';
                #countLabels = Object.create(null);
                #timeLabels = Object.create(null);
                #logDomain = DEFAULT_LOG_DOMAIN;

                get [Symbol.toStringTag]() {
                    return 'Console';
                }

                assert(condition, ...data) {
                    if (condition)
                        return;

                    _emitInspectorConsole('assert', [false, ...data]);

                    const message = 'Assertion failed';

                    if (data.length === 0) {
                        data.push(message);
                    } else if (typeof data[0] !== 'string') {
                        data.unshift(message);
                    } else {
                        const first = data.shift();
                        data.unshift(`${message}: ${first}`);
                    }
                    this.#logger('assert', data);
                }

                clear() {
                    _emitInspectorConsole('clear', []);
                    this.#groupIndentation = '';
                    try {
                        const GjsPrivate = globalThis.imports && globalThis.imports.gi && globalThis.imports.gi.GjsPrivate;
                        if (GjsPrivate && typeof GjsPrivate.clear_terminal === 'function') {
                            GjsPrivate.clear_terminal();
                        }
                    } catch (_e) {
                        // GjsPrivate typelib may not be present; indentation is still reset.
                    }
                }

                debug(...data) {
                    _emitInspectorConsole('debug', data);
                    this.#logger('debug', data);
                }

                error(...data) {
                    _emitInspectorConsole('error', data);
                    this.#logger('error', data);
                }

                info(...data) {
                    _emitInspectorConsole('info', data);
                    this.#logger('info', data);
                }

                log(...data) {
                    _emitInspectorConsole('log', data);
                    this.#logger('log', data);
                }

                table(tabularData, _properties) {
                    this.log(tabularData);
                }

                trace(...data) {
                    _emitInspectorConsole('trace', data);
                    if (data.length === 0)
                        data = ['Trace'];
                    this.#logger('trace', data);
                }

                warn(...data) {
                    _emitInspectorConsole('warn', data);
                    this.#logger('warn', data);
                }

                dir(item, options) {
                    _emitInspectorConsole('dir', [item]);
                    const object = formatGenerically(item);
                    this.#printer('dir', [object], options);
                }

                dirxml(...data) {
                    this.log(...data);
                }

                count(label = 'default') {
                    _emitInspectorConsole('count', [label]);
                    const key = String(label);
                    this.#countLabels[key] = (this.#countLabels[key] ?? 0) + 1;
                    const concat = `${key}: ${this.#countLabels[key]}`;
                    this.#logger('count', [concat]);
                }

                countReset(label = 'default') {
                    _emitInspectorConsole('countReset', [label]);
                    const key = String(label);
                    const count = this.#countLabels[key];
                    if (typeof count !== 'number') {
                        this.#printer('reportWarning', [`No count found for label: '${key}'.`]);
                    } else {
                        this.#countLabels[key] = 0;
                    }
                }

                group(...data) {
                    _emitInspectorConsole('group', data);
                    this.#logger('group', data);
                    this.#groupIndentation += '  ';
                }

                groupCollapsed(...data) {
                    this.group(...data);
                }

                groupEnd() {
                    _emitInspectorConsole('groupEnd', []);
                    this.#groupIndentation = this.#groupIndentation.slice(0, -2);
                }

                time(label = 'default') {
                    _emitInspectorConsole('time', [label]);
                    const key = String(label);
                    this.#timeLabels[key] = _nowMicros();
                }

                timeLog(label = 'default', ...data) {
                    _emitInspectorConsole('timeLog', [label, ...data]);
                    const key = String(label);
                    const startTime = this.#timeLabels[key];
                    if (typeof startTime !== 'number') {
                        this.#printer('reportWarning', [
                            `No time log found for label: '${key}'.`,
                        ]);
                    } else {
                        const durationMs = (_nowMicros() - startTime) / 1000;
                        const concat = `${key}: ${durationMs.toFixed(3)} ms`;
                        data.unshift(concat);
                        this.#printer('timeLog', data);
                    }
                }

                timeEnd(label = 'default') {
                    _emitInspectorConsole('timeEnd', [label]);
                    const key = String(label);
                    const startTime = this.#timeLabels[key];
                    if (typeof startTime !== 'number') {
                        this.#printer('reportWarning', [
                            `No time log found for label: '${key}'.`,
                        ]);
                    } else {
                        delete this.#timeLabels[key];
                        const durationMs = (_nowMicros() - startTime) / 1000;
                        const concat = `${key}: ${durationMs.toFixed(3)} ms`;
                        this.#printer('timeEnd', [concat]);
                    }
                }

                profile(_label) {}
                profileEnd(_label) {}
                timeStamp(_label) {}

                setLogDomain(logDomain) {
                    this.#logDomain = String(logDomain);
                }

                get logDomain() {
                    return this.#logDomain;
                }

                #logger(logLevel, args) {
                    if (args.length === 0)
                        return;

                    const [first, ...rest] = args;

                    if (rest.length === 0) {
                        this.#printer(logLevel, [first]);
                        return undefined;
                    }

                    if (typeof first !== 'string' || !specifierTest.test(first)) {
                        this.#printer(logLevel, args);
                        return undefined;
                    }

                    this.#printer(logLevel, this.#formatter([first, ...rest]));
                    return undefined;
                }

                #formatter(args) {
                    const target = args[0];
                    let idx = 1;
                    let out = '';
                    let i = 0;

                    while (i < target.length) {
                        if (target[i] === '%' && i + 1 < target.length) {
                            const spec = target[i + 1];
                            if (spec === '%') {
                                out += '%';
                                i += 2;
                                continue;
                            }
                            if (idx < args.length && (
                                spec === 's' || spec === 'd' || spec === 'i' ||
                                spec === 'f' || spec === 'o' || spec === 'O' ||
                                spec === 'c'
                            )) {
                                const current = args[idx++];
                                switch (spec) {
                                case 's':
                                    out += String(current);
                                    break;
                                case 'd':
                                case 'i':
                                    out += String(typeof current === 'symbol'
                                        ? Number.NaN
                                        : parseInt(current, 10));
                                    break;
                                case 'f':
                                    out += String(typeof current === 'symbol'
                                        ? Number.NaN
                                        : parseFloat(current));
                                    break;
                                case 'o':
                                    out += formatOptimally(current);
                                    break;
                                case 'O':
                                    out += formatGenerically(current);
                                    break;
                                case 'c':
                                    break;
                                }
                                i += 2;
                                continue;
                            }
                        }
                        out += target[i++];
                    }

                    return [out, ...args.slice(idx)];
                }

                #printer(logLevel, args, options) {
                    const GLib = _getGLib();
                    const flags = (GLib && GLib.LogLevelFlags) || {
                        LEVEL_CRITICAL: FALLBACK_LEVEL_CRITICAL,
                        LEVEL_WARNING: FALLBACK_LEVEL_WARNING,
                        LEVEL_MESSAGE: FALLBACK_LEVEL_MESSAGE,
                        LEVEL_INFO: FALLBACK_LEVEL_INFO,
                        LEVEL_DEBUG: FALLBACK_LEVEL_DEBUG,
                    };

                    let severity;
                    switch (logLevel) {
                    case 'log':
                    case 'dir':
                    case 'dirxml':
                    case 'trace':
                    case 'group':
                    case 'groupCollapsed':
                    case 'timeLog':
                    case 'timeEnd':
                        severity = flags.LEVEL_MESSAGE;
                        break;
                    case 'debug':
                        severity = flags.LEVEL_DEBUG;
                        break;
                    case 'count':
                    case 'info':
                        severity = flags.LEVEL_INFO;
                        break;
                    case 'warn':
                    case 'countReset':
                    case 'reportWarning':
                        severity = flags.LEVEL_WARNING;
                        break;
                    case 'error':
                    case 'assert':
                        severity = flags.LEVEL_CRITICAL;
                        break;
                    default:
                        severity = flags.LEVEL_MESSAGE;
                    }

                    const output = args
                        .map(a => {
                            if (a === null)
                                return 'null';
                            else if (typeof a === 'object')
                                return formatOptimally(a);
                            else if (typeof a === 'function')
                                return a.toString();
                            else if (typeof a === 'undefined')
                                return 'undefined';
                            else if (typeof a === 'bigint')
                                return `${a}n`;
                            else
                                return String(a);
                        })
                        .join(' ');

                    let formattedOutput = this.#groupIndentation + output;
                    const extraFields = {};

                    let stackTrace = options && options.stackTrace;
                    if (!stackTrace &&
                        (logLevel === 'trace' || severity <= flags.LEVEL_WARNING)) {
                        const rawStack = new Error().stack || '';
                        const matchFile = rawStack.match(/^[^@]*@(.*):\d+:\d+$/m);
                        const currentFile = matchFile ? matchFile[1] : null;
                        if (currentFile) {
                            const index = rawStack.lastIndexOf(currentFile) + currentFile.length;
                            stackTrace = rawStack.substring(index).split('\n');
                            // Remove the remainder of the first line
                            stackTrace.shift();
                            while (stackTrace.length > 0 && stackTrace[stackTrace.length - 1] === '') {
                                stackTrace.pop();
                            }
                        } else {
                            stackTrace = [];
                        }
                    }

                    if (logLevel === 'trace') {
                        if (stackTrace && stackTrace.length) {
                            formattedOutput += `\n${stackTrace.map(s =>
                                `${this.#groupIndentation}${s}`).join('\n')}`;
                        } else {
                            formattedOutput += `\n${this.#groupIndentation}No trace available`;
                        }
                    }

                    if (stackTrace && stackTrace.length) {
                        const [stackLine] = stackTrace;
                        const match = stackLine.match(/^([^@]*)@(.*):(\d+):\d+$/);
                        if (match) {
                            const [, func, file, line] = match;
                            if (func)
                                extraFields.CODE_FUNC = func;
                            if (file)
                                extraFields.CODE_FILE = file;
                            if (line)
                                extraFields.CODE_LINE = line;
                        }
                    }

                    if (GLib && typeof GLib.log_structured === 'function') {
                        GLib.log_structured(this.#logDomain, severity, {
                            MESSAGE: formattedOutput,
                            ...extraFields,
                            ...(options && options.fields ? options.fields : {}),
                        });
                    } else if (severity <= flags.LEVEL_WARNING) {
                        _consoleErr(formattedOutput);
                    } else {
                        _consoleOut(formattedOutput);
                    }
                }
            }

            const consoleInstance = new Console();

            function setConsoleLogDomain(domain) {
                consoleInstance.setLogDomain(domain);
            }

            function getConsoleLogDomain() {
                return consoleInstance.logDomain;
            }

            const globalConsole = Object.create({});
            const propertyNames = Object.getOwnPropertyNames(Console.prototype);
            const propertyDescriptors = Object.getOwnPropertyDescriptors(Console.prototype);
            for (const key of propertyNames) {
                if (key === 'constructor' || key === 'setLogDomain')
                    continue;
                const descriptor = propertyDescriptors[key];
                if (typeof descriptor.value !== 'function')
                    continue;
                Object.defineProperty(globalConsole, key, {
                    ...descriptor,
                    value: descriptor.value.bind(consoleInstance),
                });
            }
            Object.defineProperties(globalConsole, {
                [Symbol.toStringTag]: {
                    configurable: false,
                    enumerable: true,
                    get() {
                        return 'console';
                    },
                },
            });
            Object.freeze(globalConsole);

            Object.defineProperty(globalThis, 'console', {
                configurable: false,
                enumerable: true,
                writable: false,
                value: globalConsole,
            });

            const consoleModuleExports = Object.freeze({
                getConsoleLogDomain,
                setConsoleLogDomain,
                DEFAULT_LOG_DOMAIN,
            });
            Object.defineProperty(globalThis.imports, '__console_module__', {
                configurable: true,
                enumerable: false,
                writable: false,
                value: consoleModuleExports,
            });
        })();
        "#,
        "<gjs-bootstrap-console>",
    )?;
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
        let _ = inv.ctx.drain_microtasks();
        inv.ctx.gc(true)?;
        gjs_gi::drain_deferred_gobject_teardowns();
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

    let addr_fn = ctx.eval_script(
        r#"(function() {
            const ids = new WeakMap();
            let nextId = 0x10000001;
            return function addressOf(obj) {
                if (obj === null || (typeof obj !== 'object' && typeof obj !== 'function')) {
                    return '0x0';
                }
                let id = ids.get(obj);
                if (id === undefined) {
                    id = nextId++;
                    ids.set(obj, id);
                }
                return '0x' + id.toString(16);
            };
        })()"#,
        "<gjs-system-address-of>",
    )?;
    sys.set_property("addressOf", &addr_fn)?;

    let addr_gobj_fn = ctx.make_function("addressOfGObject", |inv| {
        let Some(val) = inv.args.first() else {
            return Err(gjs_engine_abi::EngineError::Status(
                gjs_engine_abi::raw::GjsStatus::ErrType,
                "System.addressOfGObject requires a GObject argument".into(),
            ));
        };
        let addr = gjs_gi::gobject_address_of(inv.ctx, val)?;
        inv.ctx.make_string(&addr)
    })?;
    sys.set_property("addressOfGObject", &addr_gobj_fn)?;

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

            // Polyfill Reflect.parse (SpiderMonkey extension) and Error.isError (ES2026)
            if (typeof Reflect.parse !== 'function') {
                Reflect.parse = function parse(src) {
                    new Function(String(src));
                    return { type: 'Program', body: [] };
                };
            }
            if (typeof Error.isError !== 'function') {
                Error.isError = function isError(v) {
                    return v instanceof Error || Object.prototype.toString.call(v) === '[object Error]';
                };
            }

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
                        if (loaded && (typeof loaded === 'object' || typeof loaded === 'function')) {
                            if (loaded.__name__ === undefined) {
                                try {
                                    Object.defineProperty(loaded, '__name__', {
                                        value: prop,
                                        writable: false,
                                        enumerable: false,
                                        configurable: true,
                                    });
                                } catch (_e) {}
                            }
                            if (loaded[Symbol.toStringTag] === undefined) {
                                try {
                                    Object.defineProperty(loaded, Symbol.toStringTag, {
                                        value: 'GIRepositoryNamespace',
                                        writable: false,
                                        enumerable: false,
                                        configurable: true,
                                    });
                                } catch (_e) {}
                            }
                        }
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

            // --- imports.package (upstream GJS 1.86.0 application packaging helpers) ---
            let _pkgname = '';
            let _pkgBase = '';
            let _submoduledir = '';

            function _pkgBuildFilename(parts) {
                const GLib = imports.gi.GLib;
                if (GLib && typeof GLib.build_filenamev === 'function') {
                    return GLib.build_filenamev(parts);
                }
                return parts.filter(Boolean).join('/').replace(/\/+/g, '/');
            }

            function _pkgFindEffectiveEntryPointName() {
                const GLib = imports.gi.GLib;
                let entryPoint = imports.system.programInvocationName || 'gjs-v8';
                if (GLib && typeof GLib.file_test === 'function' && typeof GLib.file_read_link === 'function') {
                    let hops = 0;
                    while (hops < 40 && GLib.file_test(entryPoint, GLib.FileTest.IS_SYMLINK)) {
                        const target = GLib.file_read_link(entryPoint);
                        if (!target) break;
                        if (target.startsWith('/')) {
                            entryPoint = target;
                        } else {
                            const dir = typeof GLib.path_get_dirname === 'function'
                                ? GLib.path_get_dirname(entryPoint)
                                : '.';
                            entryPoint = _pkgBuildFilename([dir, target]);
                        }
                        hops += 1;
                    }
                }
                if (GLib && typeof GLib.path_get_basename === 'function') {
                    return GLib.path_get_basename(entryPoint);
                }
                const slash = entryPoint.lastIndexOf('/');
                return slash >= 0 ? entryPoint.slice(slash + 1) : entryPoint;
            }

            function _pkgRunningFromMesonSource() {
                const GLib = imports.gi.GLib;
                if (!GLib || typeof GLib.getenv !== 'function') return false;
                return Boolean(GLib.getenv('MESON_BUILD_ROOT') && GLib.getenv('MESON_SOURCE_ROOT'));
            }

            function _pkgRunningFromSource(entryName) {
                try {
                    const Gio = imports.gi.Gio;
                    const binary = Gio.File.new_for_path(imports.system.programInvocationName || '');
                    const sourceBinary = Gio.File.new_for_path(`./src/${entryName}`);
                    return binary.equal(sourceBinary);
                } catch (_e) {
                    return false;
                }
            }

            function _pkgLoadAndRegisterResource(filePath) {
                const GLib = imports.gi.GLib;
                const Gio = imports.gi.Gio;
                if (GLib && typeof GLib.file_test === 'function') {
                    if (!GLib.file_test(filePath, GLib.FileTest.EXISTS)) {
                        return false;
                    }
                }
                const resource = Gio.Resource.load(filePath);
                if (!resource) return false;
                if (typeof resource._register === 'function') {
                    resource._register();
                } else if (typeof Gio.resources_register === 'function') {
                    Gio.resources_register(resource);
                }
                return true;
            }

            function _pkgLoadSrcResource(dirPath, baseName) {
                if (!baseName) return null;
                const resFile = _pkgBuildFilename([dirPath, `${baseName}.src.gresource`]);
                if (!_pkgLoadAndRegisterResource(resFile)) {
                    return null;
                }
                return `resource:///${String(baseName).replaceAll('.', '/')}/js`;
            }

            function _pkgPrependGiPaths(girpath, libpath) {
                try {
                    if (!imports.gi.versions.GIRepository) {
                        imports.gi.versions.GIRepository = '3.0';
                    }
                    const GIRepository = imports.gi.GIRepository;
                    const Repo = GIRepository && GIRepository.Repository;
                    if (!Repo) return;
                    const giRepo = typeof Repo.dup_default === 'function'
                        ? Repo.dup_default()
                        : (typeof Repo.get_default === 'function' ? Repo.get_default() : null);
                    if (giRepo) {
                        if (girpath && typeof giRepo.prepend_search_path === 'function') {
                            giRepo.prepend_search_path(girpath);
                        }
                        if (libpath && typeof giRepo.prepend_library_path === 'function') {
                            giRepo.prepend_library_path(libpath);
                        }
                    } else {
                        if (girpath && typeof Repo.prepend_search_path === 'function') {
                            Repo.prepend_search_path(girpath);
                        }
                        if (libpath && typeof Repo.prepend_library_path === 'function') {
                            Repo.prepend_library_path(libpath);
                        }
                    }
                } catch (_e) {
                    // GIRepository 3.0 typelib is optional in minimal environments.
                }
            }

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
                    const GLib = imports.gi.GLib;
                    globalThis.pkg = pkgMod;
                    _pkgname = params.name || imports.system.programInvocationName || 'gjs-v8';
                    pkgMod.name = _pkgFindEffectiveEntryPointName();
                    pkgMod.version = params.version || '0.0.0';

                    try {
                        if (GLib && typeof GLib.set_prgname === 'function') {
                            GLib.set_prgname(pkgMod.name);
                        }
                    } catch (_e) {}

                    pkgMod.prefix = params.prefix || '/usr/local';
                    pkgMod.libdir = params.libdir || _pkgBuildFilename([pkgMod.prefix, 'lib']);
                    pkgMod.datadir = _pkgBuildFilename([pkgMod.prefix, 'share']);

                    let libpath;
                    let girpath;

                    if (_pkgRunningFromMesonSource()) {
                        log('Running from Meson, using local files');
                        const bld = GLib.getenv('MESON_BUILD_ROOT');
                        pkgMod.pkglibdir = libpath = girpath = _pkgBuildFilename([bld, 'lib']);
                        pkgMod.pkgdatadir = _pkgBuildFilename([bld, 'data']);
                        pkgMod.localedir = _pkgBuildFilename([bld, 'po']);
                        _submoduledir = _pkgBuildFilename([bld, 'subprojects']);

                        try {
                            GLib.setenv('GSETTINGS_SCHEMA_DIR', pkgMod.pkgdatadir, true);
                        } catch (_e) {}

                        const bldPath = _pkgBuildFilename([bld, 'src']);
                        let resUri = null;
                        try {
                            resUri = _pkgLoadSrcResource(bldPath, pkgMod.name);
                        } catch (_e) {}
                        if (resUri) {
                            pkgMod.moduledir = resUri;
                        } else {
                            try {
                                resUri = _pkgLoadSrcResource(bldPath, _pkgname);
                            } catch (_e) {}
                            if (resUri) {
                                pkgMod.moduledir = resUri;
                                pkgMod.name = _pkgname;
                            } else {
                                const src = GLib.getenv('MESON_SOURCE_ROOT');
                                pkgMod.moduledir = _pkgBuildFilename([src, 'src']);
                            }
                        }
                    } else if (_pkgRunningFromSource(pkgMod.name)) {
                        log('Running from source tree, using local files');
                        _pkgBase = GLib.get_current_dir();
                        _submoduledir = _pkgBase;
                        pkgMod.pkglibdir = _pkgBuildFilename([_pkgBase, 'lib']);
                        libpath = _pkgBuildFilename([pkgMod.pkglibdir, '.libs']);
                        girpath = pkgMod.pkglibdir;
                        pkgMod.pkgdatadir = _pkgBuildFilename([_pkgBase, 'data']);
                        pkgMod.localedir = _pkgBuildFilename([_pkgBase, 'po']);
                        pkgMod.moduledir = _pkgBuildFilename([_pkgBase, 'src']);

                        try {
                            GLib.setenv('GSETTINGS_SCHEMA_DIR', pkgMod.pkgdatadir, true);
                        } catch (_e) {}
                    } else {
                        _pkgBase = pkgMod.prefix;
                        pkgMod.pkglibdir = _pkgBuildFilename([pkgMod.libdir, _pkgname]);
                        libpath = pkgMod.pkglibdir;
                        girpath = _pkgBuildFilename([pkgMod.pkglibdir, 'girepository-1.0']);
                        pkgMod.pkgdatadir = _pkgBuildFilename([pkgMod.datadir, _pkgname]);
                        pkgMod.localedir = _pkgBuildFilename([pkgMod.datadir, 'locale']);

                        let resUri = null;
                        try {
                            resUri = _pkgLoadSrcResource(pkgMod.pkgdatadir, pkgMod.name);
                        } catch (_e) {}
                        if (resUri) {
                            pkgMod.moduledir = resUri;
                        } else {
                            try {
                                resUri = _pkgLoadSrcResource(pkgMod.pkgdatadir, _pkgname);
                            } catch (_e) {}
                            if (resUri) {
                                pkgMod.moduledir = resUri;
                                pkgMod.name = _pkgname;
                            } else {
                                pkgMod.moduledir = pkgMod.pkgdatadir;
                            }
                        }
                    }

                    imports.searchPath.unshift(pkgMod.moduledir);
                    _pkgPrependGiPaths(girpath, libpath);

                    // Register optional data GResource (<name>.data.gresource or <_pkgname>.data.gresource)
                    let dataLoaded = false;
                    try {
                        dataLoaded = _pkgLoadAndRegisterResource(
                            _pkgBuildFilename([pkgMod.pkgdatadir, `${pkgMod.name}.data.gresource`])
                        );
                    } catch (_e) {}
                    if (!dataLoaded && _pkgname && _pkgname !== pkgMod.name) {
                        try {
                            _pkgLoadAndRegisterResource(
                                _pkgBuildFilename([pkgMod.pkgdatadir, `${_pkgname}.data.gresource`])
                            );
                        } catch (_e) {}
                    }
                },
                initFormat() {
                    String.prototype.format = imports.format.format;
                },
                initGettext() {
                    const gt = imports.gettext;
                    const domain = _pkgname || pkgMod.name;
                    gt.bindtextdomain(domain, pkgMod.localedir);
                    gt.textdomain(domain);
                    globalThis._ = gt.gettext;
                    globalThis.C_ = gt.pgettext;
                    globalThis.N_ = s => s;
                    globalThis.ngettext = gt.ngettext;
                },
                initSubmodule(moduleName) {
                    if (_pkgRunningFromMesonSource() || _pkgRunningFromSource(pkgMod.name)) {
                        const submoduledir = _pkgBuildFilename([_submoduledir, moduleName]);
                        const libpath = _pkgRunningFromMesonSource()
                            ? submoduledir
                            : _pkgBuildFilename([submoduledir, '.libs']);
                        _pkgPrependGiPaths(submoduledir, libpath);
                    }
                },
                require(libs) {
                    if (!libs || typeof libs !== 'object') return;
                    for (const l in libs) {
                        pkgMod.requireSymbol(l, libs[l]);
                    }
                },
                checkSymbol(lib, ver, symbol) {
                    let Lib = null;
                    if (ver)
                        imports.gi.versions[lib] = ver;
                    try {
                        Lib = imports.gi[lib];
                    } catch (_e) {
                        return false;
                    }
                    if (!Lib)
                        return false;
                    if (!symbol)
                        return true;

                    const [klass, sym] = String(symbol).split('.');
                    if (klass === symbol)
                        return typeof Lib[symbol] !== 'undefined';

                    const obj = Lib[klass];
                    if (typeof obj === 'undefined')
                        return false;

                    if (typeof obj[sym] !== 'undefined' ||
                        (obj.prototype && typeof obj.prototype[sym] !== 'undefined'))
                        return true;

                    // GObject property lookup
                    try {
                        const GObject = imports.gi.GObject;
                        let pspec = null;
                        if (obj.$gtype && GObject) {
                            if (GObject.type_is_a(obj.$gtype, GObject.TYPE_INTERFACE)) {
                                const iface = GObject.type_default_interface_get(obj.$gtype);
                                pspec = GObject.Object.interface_find_property(iface, sym);
                            } else if (GObject.type_is_a(obj.$gtype, GObject.TYPE_OBJECT)) {
                                pspec = GObject.Object.find_property.call(obj.$gtype, sym);
                            }
                        }
                        return pspec !== null;
                    } catch (_e) {
                        return false;
                    }
                },
                requireSymbol(lib, ver, symbol) {
                    if (!pkgMod.checkSymbol(lib, ver, symbol)) {
                        if (symbol)
                            printerr(`Unsatisfied dependency: No ${symbol} in ${lib}`);
                        else
                            printerr(`Unsatisfied dependency: ${lib}`);
                        imports.system.exit(1);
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
                    if (imports.main) {
                        return pkgMod.run(imports.main);
                    }
                    return 0;
                },
            };
            imports.package = pkgMod;

            // --- imports.tweener (legacy GJS animation helpers used by GNOME Shell extensions) ---
            const tweenerEquations = {
                linear: (t, b, c, d) => c * t / d + b,
                easeNone: (t, b, c, d) => c * t / d + b,
                easeInQuad: (t, b, c, d) => c * (t /= d) * t + b,
                easeOutQuad: (t, b, c, d) => -c * (t /= d) * (t - 2) + b,
                easeInOutQuad: (t, b, c, d) => ((t /= d / 2) < 1) ? c / 2 * t * t + b : -c / 2 * ((--t) * (t - 2) - 1) + b,
                easeInCubic: (t, b, c, d) => c * (t /= d) * t * t + b,
                easeOutCubic: (t, b, c, d) => c * ((t = t / d - 1) * t * t + 1) + b,
                easeInOutCubic: (t, b, c, d) => ((t /= d / 2) < 1) ? c / 2 * t * t * t + b : c / 2 * ((t -= 2) * t * t + 2) + b,
                easeInSine: (t, b, c, d) => -c * Math.cos(t / d * (Math.PI / 2)) + c + b,
                easeOutSine: (t, b, c, d) => c * Math.sin(t / d * (Math.PI / 2)) + b,
                easeInOutSine: (t, b, c, d) => -c / 2 * (Math.cos(Math.PI * t / d) - 1) + b,
            };
            const _activeTweens = [];
            const _specialProps = Object.create(null);
            const _specialModifiers = Object.create(null);
            const _specialSplitters = Object.create(null);
            const tweenerCore = {
                registerSpecialProperty(name, getFn, setFn, params, preProcess) {
                    _specialProps[name] = { getValue: getFn, setValue: setFn, parameters: params, preProcess };
                },
                registerSpecialPropertyModifier(name, modifyFn, getFn) {
                    _specialModifiers[name] = { modifyValues: modifyFn, getValue: getFn };
                },
                registerSpecialPropertySplitter(name, splitFn, params) {
                    _specialSplitters[name] = { splitValues: splitFn, parameters: params };
                },
                addTween(scope, params) {
                    if (!scope || !params) return false;
                    const entry = { scope, params, paused: false };
                    _activeTweens.push(entry);
                    const timeSec = Number(params.time || 0);
                    const reserved = new Set([
                        'time', 'delay', 'transition', 'transitionParams',
                        'onStart', 'onStartParams', 'onStartScope',
                        'onUpdate', 'onUpdateParams', 'onUpdateScope',
                        'onComplete', 'onCompleteParams', 'onCompleteScope',
                        'onOverwrite', 'onOverwriteParams', 'onOverwriteScope', 'rounded',
                    ]);
                    if (typeof params.onStart === 'function') {
                        params.onStart.apply(params.onStartScope || scope, params.onStartParams || []);
                    }
                    const finish = () => {
                        const idx = _activeTweens.indexOf(entry);
                        if (idx >= 0) _activeTweens.splice(idx, 1);
                        for (const k of Object.keys(params)) {
                            if (reserved.has(k)) continue;
                            if (_specialProps[k] && typeof _specialProps[k].setValue === 'function') {
                                _specialProps[k].setValue(scope, params[k], _specialProps[k].parameters);
                            } else {
                                scope[k] = params[k];
                            }
                        }
                        if (typeof params.onUpdate === 'function') {
                            params.onUpdate.apply(params.onUpdateScope || scope, params.onUpdateParams || []);
                        }
                        if (typeof params.onComplete === 'function') {
                            params.onComplete.apply(params.onCompleteScope || scope, params.onCompleteParams || []);
                        }
                    };
                    if (timeSec <= 0) {
                        finish();
                    } else {
                        const ms = Math.max(1, Math.round(timeSec * 1000));
                        entry._timer = imports.gi.GLib.timeout_add(imports.gi.GLib.PRIORITY_DEFAULT, ms, () => {
                            if (!entry.paused) finish();
                            return imports.gi.GLib.SOURCE_REMOVE;
                        });
                    }
                    return true;
                },
                removeTweens(scope) {
                    let removed = false;
                    for (let i = _activeTweens.length - 1; i >= 0; i--) {
                        if (_activeTweens[i].scope === scope) {
                            if (_activeTweens[i]._timer) {
                                imports.gi.GLib.source_remove(_activeTweens[i]._timer);
                            }
                            _activeTweens.splice(i, 1);
                            removed = true;
                        }
                    }
                    return removed;
                },
                removeAllTweens() {
                    for (const t of _activeTweens) {
                        if (t._timer) imports.gi.GLib.source_remove(t._timer);
                    }
                    _activeTweens.length = 0;
                    return true;
                },
                pauseTweens(scope) {
                    let paused = false;
                    for (const t of _activeTweens) {
                        if (t.scope === scope) { t.paused = true; paused = true; }
                    }
                    return paused;
                },
                resumeTweens(scope) {
                    let resumed = false;
                    for (const t of _activeTweens) {
                        if (t.scope === scope) { t.paused = false; resumed = true; }
                    }
                    return resumed;
                },
                pauseAllTweens() { _activeTweens.forEach(t => { t.paused = true; }); return true; },
                resumeAllTweens() { _activeTweens.forEach(t => { t.paused = false; }); return true; },
                getTweenCount(scope) { return _activeTweens.filter(t => t.scope === scope).length; },
                isTweening(scope) { return _activeTweens.some(t => t.scope === scope); },
            };
            imports.tweener = {
                tweener: tweenerCore,
                equations: tweenerEquations,
                tweenList: { makePropertiesChain: (o) => o },
            };

            // --- imports._gi (internal GJS GI hook symbols used by GNOME Shell InjectionManager) ---
            const _giGObjectProtoSym = Symbol.for('gjs.gobject_prototype');
            const _giHookUpVfuncSym = Symbol.for('gjs.hook_up_vfunc');
            const _giSignalFindSym = Symbol.for('gjs.signal_find');
            imports._gi = {
                gobject_prototype_symbol: _giGObjectProtoSym,
                hook_up_vfunc_symbol: _giHookUpVfuncSym,
                signal_find_symbol: _giSignalFindSym,
                register_type(parent, name, interfaces, properties) {
                    const GObject = imports.gi.GObject;
                    return GObject.registerClass({
                        GTypeName: name,
                        Implements: interfaces || [],
                        Properties: properties || {},
                    }, class extends parent {});
                },
                register_interface(name, requires, properties) {
                    const GObject = imports.gi.GObject;
                    return GObject.registerClass({
                        GTypeName: name,
                        Requires: requires || [],
                        Properties: properties || {},
                    }, class extends GObject.Interface {});
                },
                override_property(proto, name, pspec) {
                    if (proto && name && pspec) {
                        proto[name] = pspec;
                    }
                },
            };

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
