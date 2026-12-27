//! Rust Runtime Manager: engine selection, adapter loading, module resolution, and diagnostics.

use crate::builtins::{
    build_gettext_module, build_system_module, get_console_module, install_gjs_globals,
    tag_gi_namespace,
};
use crate::resolver::{path_to_file_uri, resolve_specifier, ResolvedTarget};
use gjs_engine_abi::raw::GjsEngineKind;
use gjs_engine_abi::{
    AdapterLibrary, EngineContext, EngineError, EngineInfo, EngineResult, EngineRuntime,
    ResolvedModuleSpec,
};
use gjs_gi::GiContextState;
use std::env;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectedEngine {
    V8,
    SpiderMonkey,
    GjsLegacy,
}

impl SelectedEngine {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "v8" | "google-v8" => Some(SelectedEngine::V8),
            "spidermonkey" | "sm" | "mozjs" => Some(SelectedEngine::SpiderMonkey),
            "gjs-legacy" | "legacy" | "gjs" => Some(SelectedEngine::GjsLegacy),
            _ => None,
        }
    }

    pub fn compile_time_default() -> Self {
        #[cfg(feature = "default-spidermonkey")]
        {
            return SelectedEngine::SpiderMonkey;
        }
        #[cfg(all(not(feature = "default-spidermonkey"), feature = "default-gjs-legacy"))]
        {
            return SelectedEngine::GjsLegacy;
        }
        #[cfg(all(
            not(feature = "default-spidermonkey"),
            not(feature = "default-gjs-legacy")
        ))]
        {
            SelectedEngine::V8
        }
    }

    pub fn resolve_selection(cli_override: Option<&str>) -> Result<Self, String> {
        if let Some(s) = cli_override {
            return Self::parse(s).ok_or_else(|| {
                format!("Unknown engine '{s}'. Expected one of: v8, spidermonkey, gjs-legacy")
            });
        }
        if let Ok(env_val) = env::var("GJS_ENGINE") {
            if !env_val.trim().is_empty() {
                return Self::parse(env_val.trim()).ok_or_else(|| {
                    format!(
                        "Unknown GJS_ENGINE='{env_val}'. Expected one of: v8, spidermonkey, gjs-legacy"
                    )
                });
            }
        }
        Ok(Self::compile_time_default())
    }

    pub fn adapter_filename(&self) -> &'static str {
        match self {
            SelectedEngine::V8 => "libgjs_adapter_v8.so",
            SelectedEngine::SpiderMonkey => "libgjs_adapter_spidermonkey.so",
            SelectedEngine::GjsLegacy => "libgjs_adapter_gjs_legacy.so",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            SelectedEngine::V8 => "v8",
            SelectedEngine::SpiderMonkey => "spidermonkey",
            SelectedEngine::GjsLegacy => "gjs-legacy",
        }
    }
}

/// Locate the shared adapter library across env override, build tree, or installed prefix.
pub fn find_adapter_path(engine: SelectedEngine) -> EngineResult<PathBuf> {
    let fname = engine.adapter_filename();
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(dir) = env::var("GJS_ADAPTER_DIR") {
        candidates.push(PathBuf::from(dir).join(fname));
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // Installed layout: <prefix>/bin/gjs-v8 -> <prefix>/lib/gjs-v8/adapters/
            candidates.push(exe_dir.join("../lib/gjs-v8/adapters").join(fname));
            // Cargo target layout: <repo>/target/{debug,release}/gjs-v8 -> <repo>/build/adapters/
            candidates.push(exe_dir.join("../../build/adapters").join(fname));
            candidates.push(exe_dir.join("../../../build/adapters").join(fname));
        }
    }
    candidates.push(PathBuf::from("build/adapters").join(fname));
    candidates.push(PathBuf::from("/mnt/sdc2/gjs-v8/build/adapters").join(fname));
    candidates.push(PathBuf::from("/usr/local/lib/gjs-v8/adapters").join(fname));

    for c in &candidates {
        if c.is_file() {
            return Ok(c.clone());
        }
    }
    Err(EngineError::AdapterLoad(format!(
        "Could not find adapter '{}' in any search path (checked {} candidates; set GJS_ADAPTER_DIR to override)",
        fname,
        candidates.len()
    )))
}

#[derive(Debug, Clone)]
pub struct RuntimeOptions {
    pub engine: SelectedEngine,
    pub max_heap_bytes: usize,
    pub enable_diagnostics: bool,
    pub search_paths: Vec<PathBuf>,
    pub program_name: String,
    pub argv: Vec<String>,
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            engine: SelectedEngine::compile_time_default(),
            max_heap_bytes: 0,
            enable_diagnostics: false,
            search_paths: Vec::new(),
            program_name: "gjs-v8".into(),
            argv: Vec::new(),
        }
    }
}

pub struct GjsRuntimeManager {
    selected: SelectedEngine,
    adapter_path: PathBuf,
    runtime: EngineRuntime,
    context: EngineContext,
    gi: GiContextState,
    search_paths: Vec<PathBuf>,
}

impl GjsRuntimeManager {
    pub fn new(opts: RuntimeOptions) -> EngineResult<Self> {
        let adapter_path = find_adapter_path(opts.engine)?;
        let adapter = AdapterLibrary::load(&adapter_path)?;
        let runtime = EngineRuntime::new(adapter, opts.max_heap_bytes, opts.enable_diagnostics)?;
        let context = runtime.create_context()?;
        let gi = GiContextState::new();

        let info = adapter.info();
        if info.has_value_api() {
            install_gjs_globals(
                &context,
                &gi,
                &opts.program_name,
                &opts.argv,
                &opts.search_paths,
            )?;

            // Wire ABI v4 unhandled promise rejection hook to emit upstream GJS warning via GLib.
            let _ = context.set_unhandled_rejection_handler(|reason, stack| {
                let msg = format_unhandled_rejection_warning(reason, stack);
                gjs_gi::emit_gjs_warning(&msg);
            });

            let gi_res = gi.clone();
            let sp_res = opts.search_paths.clone();
            let prog_res = opts.program_name.clone();
            let argv_res = opts.argv.clone();

            context.set_module_resolver(move |_ctx, referrer, specifier| {
                match resolve_specifier(referrer, specifier, &sp_res) {
                    Ok(ResolvedTarget::GiNamespace { name, version }) => {
                        let canon = match &version {
                            Some(v) => format!("gi://{name}?version={v}"),
                            None => format!("gi://{name}"),
                        };
                        let gi_eval = gi_res.clone();
                        ResolvedModuleSpec::Synthetic {
                            canonical_specifier: canon,
                            export_names: vec!["default".into()],
                            evaluator: Box::new(move |ctx, _| {
                                let ns_obj = gi_eval.load_namespace(ctx, &name, version.as_deref())?;
                                let _ = tag_gi_namespace(ctx, &ns_obj, &name);
                                if name == "cairo" {
                                    // Match upstream GJS `overrides/cairo.js`: merge built-in
                                    // cairo bindings (`ImageSurface`, `Context`, `Format`, ...)
                                    // onto the `gi://cairo` GIR namespace object.
                                    if let Ok(cairo_mod) = ctx
                                        .global()
                                        .and_then(|g| g.get_property("imports"))
                                        .and_then(|imp| imp.get_property("cairo"))
                                    {
                                        for key in ["Format", "ImageSurface", "Context"] {
                                            if let Ok(val) = cairo_mod.get_property(key) {
                                                let _ = ns_obj.set_property(key, &val);
                                            }
                                        }
                                    }
                                }
                                Ok(vec![("default".into(), ns_obj)])
                            }),
                        }
                    }
                    Ok(ResolvedTarget::BuiltinSystem) => {
                        let gi_eval = gi_res.clone();
                        let p = prog_res.clone();
                        let a = argv_res.clone();
                        ResolvedModuleSpec::Synthetic {
                            canonical_specifier: "system".into(),
                            export_names: vec![
                                "default".into(),
                                "version".into(),
                                "programInvocationName".into(),
                                "programArgs".into(),
                                "gc".into(),
                                "exit".into(),
                                "addressOf".into(),
                                "addressOfGObject".into(),
                                "engineInfo".into(),
                            ],
                            evaluator: Box::new(move |ctx, _| {
                                let sys = build_system_module(ctx, &gi_eval, &p, &a)?;
                                Ok(vec![
                                    ("default".into(), sys.clone()),
                                    ("version".into(), sys.get_property("version")?),
                                    ("programInvocationName".into(), sys.get_property("programInvocationName")?),
                                    ("programArgs".into(), sys.get_property("programArgs")?),
                                    ("gc".into(), sys.get_property("gc")?),
                                    ("exit".into(), sys.get_property("exit")?),
                                    ("addressOf".into(), sys.get_property("addressOf")?),
                                    ("addressOfGObject".into(), sys.get_property("addressOfGObject")?),
                                    ("engineInfo".into(), sys.get_property("engineInfo")?),
                                ])
                            }),
                        }
                    }
                    Ok(ResolvedTarget::BuiltinGettext) => ResolvedModuleSpec::Synthetic {
                        canonical_specifier: "gettext".into(),
                        export_names: vec![
                            "default".into(),
                            "gettext".into(),
                            "dgettext".into(),
                            "dcgettext".into(),
                            "ngettext".into(),
                            "dngettext".into(),
                            "pgettext".into(),
                            "dpgettext".into(),
                            "bindtextdomain".into(),
                            "textdomain".into(),
                            "setlocale".into(),
                            "LocaleCategory".into(),
                        ],
                        evaluator: Box::new(move |ctx, _| {
                            let gt = build_gettext_module(ctx)?;
                            Ok(vec![
                                ("default".into(), gt.clone()),
                                ("gettext".into(), gt.get_property("gettext")?),
                                ("dgettext".into(), gt.get_property("dgettext")?),
                                ("dcgettext".into(), gt.get_property("dcgettext")?),
                                ("ngettext".into(), gt.get_property("ngettext")?),
                                ("dngettext".into(), gt.get_property("dngettext")?),
                                ("pgettext".into(), gt.get_property("pgettext")?),
                                ("dpgettext".into(), gt.get_property("dpgettext")?),
                                ("bindtextdomain".into(), gt.get_property("bindtextdomain")?),
                                ("textdomain".into(), gt.get_property("textdomain")?),
                                ("setlocale".into(), gt.get_property("setlocale")?),
                                ("LocaleCategory".into(), gt.get_property("LocaleCategory")?),
                            ])
                        }),
                    },
                    Ok(ResolvedTarget::BuiltinCairo) => ResolvedModuleSpec::Synthetic {
                        canonical_specifier: "cairo".into(),
                        export_names: vec![
                            "default".into(),
                            "Format".into(),
                            "ImageSurface".into(),
                            "Context".into(),
                        ],
                        evaluator: Box::new(move |ctx, _| {
                            // Reuse `imports.cairo` if already installed so `Cairo === imports.cairo`
                            let cairo = ctx
                                .global()
                                .and_then(|g| g.get_property("imports"))
                                .and_then(|imp| imp.get_property("cairo"))
                                .or_else(|_| gjs_cairo::build_cairo_module(ctx))?;
                            Ok(vec![
                                ("default".into(), cairo.clone()),
                                ("Format".into(), cairo.get_property("Format")?),
                                ("ImageSurface".into(), cairo.get_property("ImageSurface")?),
                                ("Context".into(), cairo.get_property("Context")?),
                            ])
                        }),
                    },
                    Ok(ResolvedTarget::BuiltinConsole) => ResolvedModuleSpec::Synthetic {
                        canonical_specifier: "console".into(),
                        export_names: vec![
                            "default".into(),
                            "getConsoleLogDomain".into(),
                            "setConsoleLogDomain".into(),
                            "DEFAULT_LOG_DOMAIN".into(),
                        ],
                        evaluator: Box::new(move |ctx, _| {
                            // Look up lazily from ctx so resolver closure never captures a JsValue
                            // (which would create a ContextInner -> resolver -> JsValue -> Rc<ContextInner> cycle).
                            let cmod = get_console_module(ctx)?;
                            Ok(vec![
                                ("default".into(), cmod.clone()),
                                (
                                    "getConsoleLogDomain".into(),
                                    cmod.get_property("getConsoleLogDomain")?,
                                ),
                                (
                                    "setConsoleLogDomain".into(),
                                    cmod.get_property("setConsoleLogDomain")?,
                                ),
                                (
                                    "DEFAULT_LOG_DOMAIN".into(),
                                    cmod.get_property("DEFAULT_LOG_DOMAIN")?,
                                ),
                            ])
                        }),
                    },
                    Ok(ResolvedTarget::ResourceModule {
                        canonical_uri,
                        resource_path,
                    }) => match gjs_gi::lookup_gresource_utf8(&resource_path) {
                        Ok(source) => ResolvedModuleSpec::Source {
                            canonical_specifier: canonical_uri,
                            source,
                        },
                        Err(_) => ResolvedModuleSpec::NotFound,
                    },
                    Ok(ResolvedTarget::FileModule {
                        canonical_uri,
                        path,
                    }) => match std::fs::read_to_string(&path) {
                        Ok(source) => ResolvedModuleSpec::Source {
                            canonical_specifier: canonical_uri,
                            source,
                        },
                        Err(_) => ResolvedModuleSpec::NotFound,
                    },
                    Err(_) => ResolvedModuleSpec::NotFound,
                }
            })?;
        }

        Ok(Self {
            selected: opts.engine,
            adapter_path,
            runtime,
            context,
            gi,
            search_paths: opts.search_paths,
        })
    }

    pub fn info(&self) -> EngineInfo {
        self.runtime.info()
    }

    pub fn selected_engine(&self) -> SelectedEngine {
        self.selected
    }

    pub fn context(&self) -> &EngineContext {
        &self.context
    }

    pub fn runtime(&self) -> &EngineRuntime {
        &self.runtime
    }

    pub fn gi(&self) -> &GiContextState {
        &self.gi
    }

    pub fn eval_script(&self, source: &str, filename: &str) -> EngineResult<()> {
        let _ = self.context.eval_script(source, filename)?;
        let _ = self.context.drain_microtasks();
        Ok(())
    }

    /// Evaluate a line in interactive REPL mode and return a formatted printable result
    /// (returns `Ok(None)` when the expression evaluates to `undefined`).
    pub fn eval_repl_line(&self, line: &str, line_no: usize) -> EngineResult<Option<String>> {
        let filename = format!("<repl:{line_no}>");
        let val = self.context.eval_script(line, &filename)?;
        let _ = self.context.drain_microtasks();
        if val.is_undefined() {
            return Ok(None);
        }
        Ok(Some(format_repl_value(&self.context, &val)))
    }

    /// Start the engine CPU profiler via ABI v2 (`profiler_start`).
    pub fn profiler_start(&self, title: &str) -> EngineResult<()> {
        self.runtime.profiler_start(title)
    }

    /// Stop the engine CPU profiler via ABI v2 (`profiler_stop`) and return profile JSON.
    pub fn profiler_stop(&self) -> EngineResult<String> {
        self.runtime.profiler_stop()
    }

    /// Inspect a JS expression via ABI v2 `debugger_eval_inspect`, returning structured JSON.
    pub fn debugger_eval_inspect(&self, expr: &str) -> EngineResult<String> {
        let out = self.context.debugger_eval_inspect(expr)?;
        let _ = self.context.drain_microtasks();
        Ok(out)
    }

    /// Dispatch a Chrome DevTools Protocol (CDP) JSON-RPC message via ABI v3 `inspector_cdp_dispatch`.
    pub fn inspector_cdp_dispatch(&self, request_json: &str) -> EngineResult<String> {
        let out = self.context.inspector_cdp_dispatch(request_json)?;
        let _ = self.context.drain_microtasks();
        Ok(out)
    }

    /// Return current JS stack trace JSON via ABI v2 `debugger_get_stack`
    /// (falls back to JS `new Error().stack` only if unsupported by the backend).
    pub fn get_stack_trace(&self) -> String {
        if self.info().has_debugger() {
            if let Ok(json) = self.context.debugger_get_stack() {
                return json;
            }
        }
        match self.context.eval_script("(new Error()).stack || ''", "<debugger-bt>") {
            Ok(v) => v.to_js_string().unwrap_or_default(),
            Err(_) => String::new(),
        }
    }

    pub fn eval_file(&self, path: &Path, as_module: bool) -> EngineResult<()> {
        let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let src = std::fs::read_to_string(&abs).map_err(|e| {
            EngineError::AdapterLoad(format!("Failed to read '{}': {}", abs.display(), e))
        })?;
        if as_module || abs.extension().and_then(|e| e.to_str()) == Some("mjs") {
            let uri = path_to_file_uri(&abs);
            let _ = self.context.eval_module(&src, &uri)?;
            let _ = self.context.drain_microtasks();
        } else {
            let _ = self.context.eval_script(&src, &abs.to_string_lossy())?;
            let _ = self.context.drain_microtasks();
        }
        Ok(())
    }

    pub fn eval_module_code(&self, source: &str, base_dir: &Path) -> EngineResult<()> {
        let uri = path_to_file_uri(&base_dir.join("<command-line>.mjs"));
        let _ = self.context.eval_module(source, &uri)?;
        let _ = self.context.drain_microtasks();
        Ok(())
    }

    pub fn diagnostics_report(&self) -> String {
        let info = self.info();
        let stats = self.runtime.memory_stats().unwrap_or_default();
        let rss_kb = read_proc_rss_kb().unwrap_or(0);
        let kind_str = match info.kind {
            GjsEngineKind::V8 => "v8",
            GjsEngineKind::SpiderMonkey => "spidermonkey",
            GjsEngineKind::GjsLegacy => "gjs-legacy",
            GjsEngineKind::Unknown => "unknown",
        };
        format!(
            "[gjs-v8 diagnostics]\n\
             selected_engine: {}\n\
             adapter_kind: {}\n\
             engine_name: {}\n\
             engine_version: {}\n\
             abi_version: {}\n\
             capabilities: 0x{:x}\n\
             adapter_path: {}\n\
             rss_kb: {}\n\
             used_heap_bytes: {}\n\
             total_heap_bytes: {}\n\
             gc_count: {}\n\
             live_handles: {}\n\
             live_native_objects: {}\n\
             loaded_gi_namespaces: [{}]\n\
             search_paths: {}",
            self.selected.as_str(),
            kind_str,
            info.engine_name,
            info.engine_version,
            info.abi_version,
            info.caps,
            self.adapter_path.display(),
            rss_kb,
            stats.used_heap_bytes,
            stats.total_heap_bytes,
            stats.gc_count,
            stats.live_handles,
            stats.live_native_objects,
            self.gi.loaded_namespaces().join(", "),
            self.search_paths.len(),
        )
    }
}

/// Pure function: format an unhandled promise rejection warning matching upstream GJS 1.86.0.
pub fn format_unhandled_rejection_warning(reason: &str, stack: &str) -> String {
    let prefix = "Unhandled promise rejection. To suppress this warning, add an error handler \
                  to your promise chain with .catch() or a try-catch block around your await \
                  expression.";
    let trimmed_stack = stack.trim();
    let trimmed_reason = reason.trim();
    if !trimmed_stack.is_empty() {
        if !trimmed_reason.is_empty() && !trimmed_stack.contains(trimmed_reason) {
            format!("{prefix} Stack trace of the failed promise:\n{trimmed_reason}\n{trimmed_stack}")
        } else {
            format!("{prefix} Stack trace of the failed promise:\n{trimmed_stack}")
        }
    } else if !trimmed_reason.is_empty() {
        format!("{prefix}\n{trimmed_reason}")
    } else {
        format!("{prefix} Unfortunately there is no stack trace of the failed promise.")
    }
}

pub fn format_repl_value(ctx: &EngineContext, val: &gjs_engine_abi::JsValue) -> String {
    use gjs_engine_abi::raw::GjsValueKind;
    match val.kind() {
        GjsValueKind::Undefined => "undefined".into(),
        GjsValueKind::Null => "null".into(),
        GjsValueKind::String => {
            let s = val.as_string().unwrap_or_default();
            format!("{s:?}")
        }
        GjsValueKind::Bool | GjsValueKind::Int32 | GjsValueKind::Double => {
            val.to_js_string().unwrap_or_else(|_| "undefined".into())
        }
        GjsValueKind::Function => "[Function]".into(),
        GjsValueKind::Uint8Array => {
            if let Ok(bytes) = val.as_uint8_array() {
                let preview: Vec<String> = bytes.iter().take(16).map(|b| b.to_string()).collect();
                let suffix = if bytes.len() > 16 { ", ..." } else { "" };
                format!("Uint8Array({}) [ {}{} ]", bytes.len(), preview.join(", "), suffix)
            } else {
                "Uint8Array".into()
            }
        }
        GjsValueKind::Object | GjsValueKind::Array | GjsValueKind::Promise | GjsValueKind::Error => {
            if let Ok(global) = ctx.global() {
                if let Ok(json) = global.get_property("JSON") {
                    if let Ok(stringify) = json.get_property("stringify") {
                        if let Ok(out) = ctx.call(&stringify, Some(&json), &[val]) {
                            if let Ok(s) = out.as_string() {
                                return s;
                            }
                        }
                    }
                }
            }
            val.to_js_string().unwrap_or_else(|_| "[Object]".into())
        }
        GjsValueKind::Invalid => "undefined".into(),
    }
}

pub fn read_proc_rss_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let num = rest.split_whitespace().next()?;
            return num.parse::<u64>().ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_m2_builtins_and_cairo(engine: SelectedEngine) {
        let mgr = GjsRuntimeManager::new(RuntimeOptions {
            engine,
            program_name: "test-m2".into(),
            ..RuntimeOptions::default()
        })
        .expect("init runtime manager");

        // Test TextEncoder, TextDecoder, imports.byteArray, and imports.cairo
        mgr.eval_script(
            r#"
            const te = new TextEncoder();
            if (te.encoding !== 'utf-8') throw new Error('encoding');
            const sample = 'Hello café π 🚀';
            const bytes = te.encode(sample);
            if (!(bytes instanceof Uint8Array)) throw new Error('not Uint8Array');

            const td = new TextDecoder('utf-8');
            if (td.decode(bytes) !== sample) throw new Error('TextDecoder Uint8Array mismatch');
            if (td.decode(Array.from(bytes)) !== sample) throw new Error('TextDecoder Array mismatch');

            const ba = imports.byteArray;
            const b2 = ba.fromString(sample);
            if (!(b2 instanceof Uint8Array)) throw new Error('byteArray.fromString type');
            if (ba.toString(b2) !== sample) throw new Error('byteArray.toString mismatch');
            if (ba.toString(Array.from(b2)) !== sample) throw new Error('byteArray.toString array mismatch');

            const surf = new imports.cairo.ImageSurface(imports.cairo.Format.ARGB32, 10, 10);
            const cr = new imports.cairo.Context(surf);
            cr.setSourceRGB(1, 0, 0);
            cr.paint();
            surf.flush();
            const px = surf.getPixelRGBA(5, 5);
            if (px[0] !== 255 || px[1] !== 0 || px[2] !== 0 || px[3] !== 255) {
                throw new Error('bad legacy cairo pixel: ' + JSON.stringify(px));
            }
            "#,
            "m2_builtins.js",
        )
        .expect("eval m2_builtins");

        // Test ESM `import Cairo from 'cairo'` and named imports
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        mgr.eval_module_code(
            r#"
            import Cairo, { Format, ImageSurface, Context } from 'cairo';
            if (Cairo !== imports.cairo) throw new Error('Cairo !== imports.cairo');
            if (Format.ARGB32 !== 0) throw new Error('Format.ARGB32');
            const s = new ImageSurface(Format.ARGB32, 12, 12);
            const c = new Context(s);
            c.setSourceRGBA(0, 0, 1, 1);
            c.rectangle(0, 0, 12, 12);
            c.fill();
            s.flush();
            const px = s.getPixelRGBA(6, 6);
            if (px[0] !== 0 || px[1] !== 0 || px[2] !== 255 || px[3] !== 255) {
                throw new Error('bad esm cairo pixel: ' + JSON.stringify(px));
            }
            "#,
            &cwd,
        )
        .expect("eval cairo esm");

        // Test REPL evaluation helper
        assert_eq!(mgr.eval_repl_line("20 + 22", 1).unwrap(), Some("42".into()));
        assert_eq!(
            mgr.eval_repl_line("'hello'", 2).unwrap(),
            Some("\"hello\"".into())
        );
        assert_eq!(mgr.eval_repl_line("let _x = 1;", 3).unwrap(), None);

        // Test ABI v2 CPU profiler & debugger inspection
        assert!(mgr.info().has_profiler(), "expected profiler capability");
        assert!(mgr.info().has_debugger(), "expected debugger capability");
        mgr.profiler_start("unit-test").expect("profiler_start");
        mgr.eval_script(
            "let sum = 0; for (let i = 0; i < 5000; i++) sum += i; sum;",
            "prof_work.js",
        )
        .expect("eval profiled work");
        let prof_json = mgr.profiler_stop().expect("profiler_stop");
        assert!(
            prof_json.contains("\"nodes\""),
            "expected 'nodes' in profile JSON: {prof_json}"
        );

        // End-to-end Sysprof .syscap binary capture conversion + sysprof_capture_reader_new check
        let syscap_path = std::env::temp_dir().join(format!(
            "gjs_runtime_m8_{}_{}.syscap",
            gjs_sysprof::current_pid(),
            engine.as_str()
        ));
        let _ = std::fs::remove_file(&syscap_path);
        let syscap_report = gjs_sysprof::write_profile_json_to_syscap(&prof_json, &syscap_path)
            .expect("write_profile_json_to_syscap");
        assert!(syscap_report.marks_written >= 1);
        assert!(syscap_report.samples_written >= 1);
        let summary = gjs_sysprof::inspect_syscap(&syscap_path)
            .expect("inspect_syscap on live engine profile");
        assert_eq!(summary.mark_count, syscap_report.marks_written);
        assert_eq!(summary.sample_count, syscap_report.samples_written);
        assert_eq!(summary.first_mark_group, "GJS-V8");
        assert_eq!(summary.first_mark_name, "Profile");
        let _ = std::fs::remove_file(&syscap_path);

        let inspect_json = mgr
            .debugger_eval_inspect("({ a: 1, b: 'ok' })")
            .expect("debugger_eval_inspect");
        assert!(!inspect_json.is_empty(), "expected non-empty debugger inspect JSON");
        let stack_json = mgr.get_stack_trace();
        assert!(!stack_json.is_empty(), "expected non-empty stack trace");

        // Test ABI v3 real CDP inspector dispatch (v8_inspector / SpiderMonkey CDP)
        assert!(mgr.info().has_cdp_inspector(), "expected CDP inspector capability");
        let cdp_en = mgr
            .inspector_cdp_dispatch(r#"{"id":1,"method":"Runtime.enable"}"#)
            .expect("CDP Runtime.enable");
        assert!(cdp_en.contains("\"id\":1"), "unexpected CDP Runtime.enable: {cdp_en}");
        let cdp_dbg = mgr
            .inspector_cdp_dispatch(r#"{"id":2,"method":"Debugger.enable"}"#)
            .expect("CDP Debugger.enable");
        assert!(cdp_dbg.contains("\"id\":2"), "unexpected CDP Debugger.enable: {cdp_dbg}");
        let cdp_eval = mgr
            .inspector_cdp_dispatch(
                r#"{"id":3,"method":"Runtime.evaluate","params":{"expression":"21 * 2"}}"#,
            )
            .expect("CDP Runtime.evaluate");
        assert!(
            cdp_eval.contains("42"),
            "expected 42 in CDP Runtime.evaluate response: {cdp_eval}"
        );

        // Test M8 GJS legacy modules (`imports.signals`, `imports.mainloop`, `imports.lang`,
        // `imports.package`, `imports.format`), `globalThis.window`, and `console.*`
        mgr.eval_script(
            r#"
            if (globalThis.window !== globalThis) throw new Error('window !== globalThis');
            if (window.globalThis !== globalThis) throw new Error('window.globalThis !== globalThis');
            if (console.toString() !== '[object console]') throw new Error('console toStringTag');

            // console.{assert,time,timeLog,timeEnd,count,countReset,dir}
            console.assert(true, 'should not fail');
            console.time('m8-timer');
            console.timeLog('m8-timer');
            console.timeEnd('m8-timer');
            console.count('m8-cnt');
            console.count('m8-cnt');
            console.countReset('m8-cnt');
            console.dir({ k: 1 });

            // imports.signals (upstream semantics: connect, connectAfter, disconnect, disconnectAll, emit, signalHandlerIsConnected)
            const Signals = imports.signals;
            class MyEmitter {}
            Signals.addSignalMethods(MyEmitter.prototype);
            const em = new MyEmitter();
            const log = [];
            const idAfter = em.connectAfter('evt', (self, v) => {
                if (self !== em) throw new Error('wrong emitter in connectAfter');
                log.push('after:' + v);
            });
            const id1 = em.connect('evt', (self, v) => {
                if (self !== em) throw new Error('wrong emitter');
                log.push('first:' + v);
            });
            if (!em.signalHandlerIsConnected(id1)) throw new Error('id1 should be connected');
            em.emit('evt', 42);
            if (log.join(',') !== 'first:42,after:42') throw new Error('bad signal order: ' + log.join(','));
            em.disconnect(id1);
            if (em.signalHandlerIsConnected(id1)) throw new Error('id1 should be disconnected');
            em.disconnectAll();
            if (em.signalHandlerIsConnected(idAfter)) throw new Error('idAfter should be disconnected');
            em.emit('evt', 99);
            if (log.length !== 2) throw new Error('emitted after disconnectAll');

            // Stop propagation when handler returns true
            const stopped = [];
            em.connect('stop', () => { stopped.push(1); return true; });
            em.connect('stop', () => { stopped.push(2); });
            em.emit('stop');
            if (stopped.join(',') !== '1') throw new Error('signal stop failed');

            // imports.lang (bind, Class, Interface)
            const Lang = imports.lang;
            const ctxObj = { base: 10 };
            const bound = Lang.bind(ctxObj, function(a, b) { return this.base + a + b; }, 5);
            if (bound(3) !== 18) throw new Error('Lang.bind failed');

            const LegacyFoo = new Lang.Class({
                Name: 'LegacyFoo',
                Implements: [Signals.WithSignals],
                _init(val) { this.val = val; },
                getVal() { return this.val; }
            });
            const lf = new LegacyFoo(7);
            if (lf.getVal() !== 7) throw new Error('Lang.Class failed');
            let lfGot = 0;
            lf.connect('bump', (_s, d) => { lfGot += d; });
            lf.emit('bump', 3);
            if (lfGot !== 3) throw new Error('Lang.Class WithSignals failed');

            // imports.format (upstream vprintf positional/padding/hex/precision)
            String.prototype.format = imports.format.format;
            if ('%2$s %1$s'.format('A', 'B') !== 'B A') throw new Error('format positional');
            if ('%04d %x %.2f'.format(7, 42, 0.125) !== '0007 2a 0.13') throw new Error('format specs');

            // imports.package
            const Pkg = imports.package;
            Pkg.init({ name: 'org.gjs.Test', version: '0.3.0', prefix: '/usr' });
            if (globalThis.pkg !== Pkg || Pkg.version !== '0.3.0') throw new Error('imports.package.init');
            if (!Pkg.checkSymbol('GLib', '2.0', 'MainLoop')) throw new Error('package.checkSymbol');

            // imports.mainloop (run, quit, idle_add, timeout_add, source_remove)
            const Mainloop = imports.mainloop;
            let mlTicks = 0;
            const cancelMe = Mainloop.timeout_add(5000, () => {
                throw new Error('canceled mainloop timer fired');
            });
            Mainloop.source_remove(cancelMe);
            Mainloop.idle_add(() => {
                mlTicks += 1;
                return false;
            });
            Mainloop.timeout_add(5, () => {
                mlTicks += 10;
                Mainloop.quit('m8-loop');
                return false;
            });
            Mainloop.run('m8-loop');
            if (mlTicks !== 11) throw new Error('mainloop ticks mismatch: ' + mlTicks);
            "#,
            "m8_legacy_modules.js",
        )
        .expect("eval m8 legacy modules");
    }

    #[test]
    fn m2_builtins_and_cairo_v8() {
        run_m2_builtins_and_cairo(SelectedEngine::V8);
    }

    #[test]
    fn m2_builtins_and_cairo_spidermonkey() {
        run_m2_builtins_and_cairo(SelectedEngine::SpiderMonkey);
    }

    fn run_console_and_package_parity(engine: SelectedEngine) {
        let mgr = GjsRuntimeManager::new(RuntimeOptions {
            engine,
            program_name: "/usr/share/gnome-shell/org.gnome.Extensions".into(),
            ..RuntimeOptions::default()
        })
        .expect("init runtime manager");

        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        mgr.eval_module_code(
            r#"
            import GLib from 'gi://GLib';
            import ConsoleMod, {
                DEFAULT_LOG_DOMAIN,
                getConsoleLogDomain,
                setConsoleLogDomain,
            } from 'console';

            if (DEFAULT_LOG_DOMAIN !== 'Gjs-Console') {
                throw new Error('bad DEFAULT_LOG_DOMAIN: ' + DEFAULT_LOG_DOMAIN);
            }
            if (ConsoleMod.DEFAULT_LOG_DOMAIN !== 'Gjs-Console') {
                throw new Error('bad default.DEFAULT_LOG_DOMAIN');
            }
            if (getConsoleLogDomain() !== 'Gjs-Console') {
                throw new Error('bad initial domain: ' + getConsoleLogDomain());
            }
            if (console.toString() !== '[object console]') {
                throw new Error('bad console tag: ' + console.toString());
            }
            if (GLib[Symbol.toStringTag] !== 'GIRepositoryNamespace' || GLib.__name__ !== 'GLib') {
                throw new Error('bad GLib namespace tag/name');
            }

            // Capture structured log dispatches using a temporary shim if GLib.log_structured
            // is not yet present on GLib, or temporarily wrap it.
            const records = [];
            const origLogStructured = GLib.log_structured;
            GLib.log_structured = (domain, level, fields) => {
                records.push({ domain, level, fields });
            };
            try {
                console.log('a %s %d %i %f %c%% end', 'str', 10, 26, 3.5, 'css');
                if (records.length !== 1) throw new Error('expected 1 log record');
                if (records[0].domain !== 'Gjs-Console') throw new Error('bad domain');
                if (records[0].level !== GLib.LogLevelFlags.LEVEL_MESSAGE) throw new Error('bad log level');
                if (records[0].fields.MESSAGE !== 'a str 10 26 3.5 % end') {
                    throw new Error('bad formatted msg: ' + JSON.stringify(records[0].fields.MESSAGE));
                }

                // %o, %O, GLib, Object.create(null), custom ctor, symbol -> NaN, missing substitution
                records.length = 0;
                function CustomBox() {}
                console.log(new CustomBox());
                console.log(Object.create(null));
                console.log(GLib);
                console.log('err %O', new Error('x'));
                console.log('err %o', new Error('x'));
                console.log('sym %i %f', Symbol('s'), Symbol('s'));
                console.log('missing %s');
                if (records[0].fields.MESSAGE !== 'CustomBox {}') throw new Error('CustomBox: ' + records[0].fields.MESSAGE);
                if (records[1].fields.MESSAGE !== '{}') throw new Error('null proto: ' + records[1].fields.MESSAGE);
                if (records[2].fields.MESSAGE !== '[GIRepositoryNamespace GLib]') throw new Error('GLib: ' + records[2].fields.MESSAGE);
                if (records[3].fields.MESSAGE !== 'err {}') throw new Error('%O Error: ' + records[3].fields.MESSAGE);
                if (!/^err Error: x\n/.test(records[4].fields.MESSAGE)) throw new Error('%o Error: ' + records[4].fields.MESSAGE);
                if (records[5].fields.MESSAGE !== 'sym NaN NaN') throw new Error('sym: ' + records[5].fields.MESSAGE);
                if (records[6].fields.MESSAGE !== 'missing %s') throw new Error('missing: ' + records[6].fields.MESSAGE);

                // setConsoleLogDomain / group / clear / count / countReset / assert / trace / time
                records.length = 0;
                setConsoleLogDomain('Custom-Domain');
                if (getConsoleLogDomain() !== 'Custom-Domain') throw new Error('domain update failed');
                console.group('grp');
                console.log('nested');
                console.groupEnd();
                console.groupCollapsed('grp2');
                console.clear();
                console.log('after-clear');
                if (records[0].domain !== 'Custom-Domain') throw new Error('custom domain not used');
                if (records[1].fields.MESSAGE !== '  nested') throw new Error('bad indent: ' + records[1].fields.MESSAGE);
                if (records[3].fields.MESSAGE !== 'after-clear') throw new Error('clear did not reset indent');

                records.length = 0;
                console.assert(true, 'nope');
                if (records.length !== 0) throw new Error('assert(true) should not log');
                console.assert(false);
                console.assert(false, 'boom');
                if (records[0].level !== GLib.LogLevelFlags.LEVEL_CRITICAL || records[0].fields.MESSAGE !== 'Assertion failed') {
                    throw new Error('assert(false) mismatch: ' + JSON.stringify(records[0]));
                }
                if (records[1].fields.MESSAGE !== 'Assertion failed: boom') {
                    throw new Error('assert(false, msg) mismatch: ' + JSON.stringify(records[1]));
                }
                if (!records[0].fields.CODE_FILE) throw new Error('missing CODE_FILE on assert');

                records.length = 0;
                console.count('c1');
                console.count('c1');
                console.countReset('c1');
                console.countReset('missing-c');
                if (records[0].fields.MESSAGE !== 'c1: 1' || records[1].fields.MESSAGE !== 'c1: 2') {
                    throw new Error('count mismatch');
                }
                if (records[2].level !== GLib.LogLevelFlags.LEVEL_WARNING) {
                    throw new Error('countReset missing should warn');
                }

                records.length = 0;
                console.time('t1');
                if (records.length !== 0) throw new Error('time should not log');
                console.timeLog('t1');
                console.timeEnd('t1');
                console.timeLog('t1');
                if (!/^t1: .*ms$/.test(records[0].fields.MESSAGE)) throw new Error('timeLog format');
                if (!/^t1: .*ms$/.test(records[1].fields.MESSAGE)) throw new Error('timeEnd format');
                if (records[2].level !== GLib.LogLevelFlags.LEVEL_WARNING ||
                    records[2].fields.MESSAGE !== "No time log found for label: 't1'.") {
                    throw new Error('missing timeLog warning mismatch: ' + JSON.stringify(records[2]));
                }

                records.length = 0;
                console.trace('tr');
                if (records[0].level !== GLib.LogLevelFlags.LEVEL_MESSAGE) throw new Error('trace level');
                if (!records[0].fields.CODE_FILE || !records[0].fields.CODE_LINE) {
                    throw new Error('trace missing CODE_FILE/CODE_LINE: ' + JSON.stringify(records[0].fields));
                }
                const traceLines = records[0].fields.MESSAGE.split('\n').filter(Boolean);
                if (traceLines[0] !== 'tr' || traceLines.length < 2) {
                    throw new Error('trace output bad: ' + records[0].fields.MESSAGE);
                }
                if (!/^[\w./<]*@.*:\d+:\d+/.test(traceLines[1])) {
                    throw new Error('trace frame bad: ' + traceLines[1]);
                }

                records.length = 0;
                console.dir({ a: 1 });
                console.dirxml('xml');
                console.table(['title', 1, 2]);
                if (records.length !== 3) throw new Error('dir/dirxml/table count');
                if (!records[2].fields.MESSAGE.includes('title')) throw new Error('table missing title');
            } finally {
                setConsoleLogDomain(DEFAULT_LOG_DOMAIN);
                if (origLogStructured === undefined) {
                    delete GLib.log_structured;
                } else {
                    GLib.log_structured = origLogStructured;
                }
            }

            // Test imports.package.init with .src.gresource loading + initSubmodule + requireSymbol
            const Pkg = imports.package;
            Pkg.init({
                name: 'gnome-shell',
                version: '49.0',
                prefix: '/usr',
                libdir: '/usr/lib',
            });
            const hasExtRes = GLib.file_test(
                '/usr/share/gnome-shell/org.gnome.Extensions.src.gresource',
                GLib.FileTest.EXISTS
            );
            if (hasExtRes) {
                if (Pkg.moduledir !== 'resource:///org/gnome/Extensions/js') {
                    throw new Error('expected resource moduledir, got: ' + Pkg.moduledir);
                }
            } else if (Pkg.moduledir !== '/usr/share/gnome-shell') {
                throw new Error('unexpected fallback moduledir: ' + Pkg.moduledir);
            }
            if (typeof Pkg.initSubmodule !== 'function') throw new Error('missing initSubmodule');
            Pkg.initSubmodule('dummy');
            Pkg.requireSymbol('GLib', '2.0', 'MainLoop');
            if (!Pkg.checkSymbol('GLib', '2.0', 'MainLoop')) throw new Error('checkSymbol failed');
            if (Pkg.checkSymbol('GLib', '2.0', 'DefinitelyNonExistentSymbol123')) {
                throw new Error('checkSymbol false positive');
            }
            "#,
            &cwd,
        )
        .expect("eval console and package parity module");
    }

    #[test]
    fn console_and_package_parity_v8() {
        run_console_and_package_parity(SelectedEngine::V8);
    }

    #[test]
    fn formats_unhandled_rejection_warning_purely() {
        let with_stack = format_unhandled_rejection_warning("Error: boom", "@test.js:1:1");
        assert!(with_stack.starts_with(
            "Unhandled promise rejection. To suppress this warning, add an error handler"
        ));
        assert!(with_stack.contains("Error: boom"));
        assert!(with_stack.contains("@test.js:1:1"));

        let no_stack = format_unhandled_rejection_warning("", "");
        assert!(no_stack.contains("Unfortunately there is no stack trace of the failed promise."));
    }

    #[test]
    fn console_and_package_parity_spidermonkey() {
        run_console_and_package_parity(SelectedEngine::SpiderMonkey);
    }

    fn run_sequential_runtime_drop_no_cycle(engine: SelectedEngine) {
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        for round in 0..2 {
            let mgr = GjsRuntimeManager::new(RuntimeOptions {
                engine,
                program_name: format!("drop-test-{round}"),
                ..RuntimeOptions::default()
            })
            .expect("init runtime manager");
            mgr.eval_module_code(
                r#"
                import { DEFAULT_LOG_DOMAIN, getConsoleLogDomain } from 'console';
                if (getConsoleLogDomain() !== DEFAULT_LOG_DOMAIN) {
                    throw new Error('domain mismatch');
                }
                "#,
                &cwd,
            )
            .expect("eval console module");
            drop(mgr);
        }
    }

    #[test]
    fn sequential_runtime_drop_no_cycle_v8() {
        run_sequential_runtime_drop_no_cycle(SelectedEngine::V8);
    }

    #[test]
    fn sequential_runtime_drop_no_cycle_spidermonkey() {
        run_sequential_runtime_drop_no_cycle(SelectedEngine::SpiderMonkey);
    }
}
