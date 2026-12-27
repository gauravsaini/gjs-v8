//! Rust Runtime Manager: engine selection, adapter loading, module resolution, and diagnostics.

use crate::builtins::{build_gettext_module, build_system_module, install_gjs_globals};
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
                            "ngettext".into(),
                            "bindtextdomain".into(),
                            "textdomain".into(),
                        ],
                        evaluator: Box::new(move |ctx, _| {
                            let gt = build_gettext_module(ctx)?;
                            Ok(vec![
                                ("default".into(), gt.clone()),
                                ("gettext".into(), gt.get_property("gettext")?),
                                ("dgettext".into(), gt.get_property("dgettext")?),
                                ("ngettext".into(), gt.get_property("ngettext")?),
                                ("bindtextdomain".into(), gt.get_property("bindtextdomain")?),
                                ("textdomain".into(), gt.get_property("textdomain")?),
                            ])
                        }),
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
