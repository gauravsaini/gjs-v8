//! Safe, engine-neutral Rust bindings over `engine/include/gjs_engine_abi.h`.
//!
//! Dynamically loads C++ engine adapters (`libgjs_adapter_v8.so`,
//! `libgjs_adapter_spidermonkey.so`, `libgjs_adapter_gjs_legacy.so`) via
//! `dlopen(..., RTLD_NOW | RTLD_LOCAL)` so engines remain strictly isolated.

pub mod raw;

use raw::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::fmt;
use std::os::raw::{c_char, c_int};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{Mutex, OnceLock};

const RTLD_NOW: c_int = 0x00002;
const RTLD_LOCAL: c_int = 0x00000;

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

#[derive(Debug, Clone)]
pub struct EngineInfo {
    pub abi_version: u32,
    pub kind: GjsEngineKind,
    pub caps: u32,
    pub engine_name: String,
    pub engine_version: String,
}

impl EngineInfo {
    pub fn has_value_api(&self) -> bool {
        (self.caps & GJS_CAP_VALUE_API) != 0
    }
    pub fn has_native_gjs_builtins(&self) -> bool {
        (self.caps & GJS_CAP_NATIVE_GJS_BUILTINS) != 0
    }
    pub fn has_profiler(&self) -> bool {
        (self.caps & GJS_CAP_PROFILER) != 0
    }
    pub fn has_debugger(&self) -> bool {
        (self.caps & GJS_CAP_DEBUGGER) != 0
    }
    pub fn has_typed_arrays(&self) -> bool {
        (self.caps & GJS_CAP_TYPED_ARRAYS) != 0
    }
    pub fn has_fast_api(&self) -> bool {
        (self.caps & GJS_CAP_FAST_API) != 0
    }
    pub fn has_cdp_inspector(&self) -> bool {
        (self.caps & GJS_CAP_CDP_INSPECTOR) != 0
    }
    pub fn has_live_cdp_inspector(&self) -> bool {
        (self.caps & GJS_CAP_LIVE_CDP_INSPECTOR) != 0
    }
}

#[derive(Debug, Clone)]
pub struct JsException {
    pub message: String,
    pub stack: String,
    pub filename: String,
    pub line: u32,
    pub column: u32,
}

impl fmt::Display for JsException {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.filename.is_empty() && self.line > 0 {
            write!(f, "{}:{}: {}", self.filename, self.line, self.message)?;
        } else {
            write!(f, "{}", self.message)?;
        }
        if !self.stack.is_empty() {
            write!(f, "\n{}", self.stack)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub enum EngineError {
    AdapterLoad(String),
    AbiMismatch { expected: u32, found: u32 },
    Status(GjsStatus, String),
    CrossEngine(String),
    Exception(JsException),
    Unsupported(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::AdapterLoad(s) => write!(f, "adapter load error: {s}"),
            EngineError::AbiMismatch { expected, found } => {
                write!(f, "ABI version mismatch: expected {expected}, found {found}")
            }
            EngineError::Status(st, msg) => write!(f, "engine status {:?}: {msg}", st),
            EngineError::CrossEngine(msg) => write!(f, "cross-engine boundary violation: {msg}"),
            EngineError::Exception(ex) => write!(f, "{ex}"),
            EngineError::Unsupported(msg) => write!(f, "unsupported: {msg}"),
        }
    }
}

impl std::error::Error for EngineError {}

pub type EngineResult<T> = Result<T, EngineError>;

/// Loaded engine adapter vtable cached for process lifetime (never `dlclose`d so
/// V8 platform / SpiderMonkey atexit hooks remain valid).
pub struct AdapterLibrary {
    _dl_handle: *mut c_void,
    vtable: &'static GjsEngineVTable,
    path: PathBuf,
}

unsafe impl Send for AdapterLibrary {}
unsafe impl Sync for AdapterLibrary {}

static ADAPTER_CACHE: OnceLock<Mutex<HashMap<PathBuf, &'static AdapterLibrary>>> = OnceLock::new();

impl AdapterLibrary {
    pub fn load(path: impl AsRef<Path>) -> EngineResult<&'static AdapterLibrary> {
        let canonical = std::fs::canonicalize(path.as_ref())
            .unwrap_or_else(|_| path.as_ref().to_path_buf());
        let cache = ADAPTER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = cache.lock().unwrap();
        if let Some(&existing) = guard.get(&canonical) {
            return Ok(existing);
        }

        let c_path = CString::new(canonical.to_string_lossy().as_bytes())
            .map_err(|_| EngineError::AdapterLoad("invalid adapter path".into()))?;
        let dl_handle = unsafe { dlopen(c_path.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        if dl_handle.is_null() {
            let err = unsafe {
                let p = dlerror();
                if p.is_null() {
                    "unknown dlopen error".to_string()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            return Err(EngineError::AdapterLoad(format!(
                "dlopen({}) failed: {}",
                canonical.display(),
                err
            )));
        }

        let sym_name = CString::new("gjs_engine_adapter_vtable").unwrap();
        let sym = unsafe { dlsym(dl_handle, sym_name.as_ptr()) };
        if sym.is_null() {
            return Err(EngineError::AdapterLoad(format!(
                "symbol gjs_engine_adapter_vtable missing in {}",
                canonical.display()
            )));
        }

        let entry: GjsEngineAdapterEntryFn = unsafe { std::mem::transmute(sym) };
        let vtable_ptr = unsafe { entry() };
        if vtable_ptr.is_null() {
            return Err(EngineError::AdapterLoad("adapter returned null vtable".into()));
        }
        let vtable: &'static GjsEngineVTable = unsafe { &*vtable_ptr };
        if vtable.abi_version != GJS_ENGINE_ABI_VERSION {
            return Err(EngineError::AbiMismatch {
                expected: GJS_ENGINE_ABI_VERSION,
                found: vtable.abi_version,
            });
        }

        let leaked: &'static AdapterLibrary = Box::leak(Box::new(AdapterLibrary {
            _dl_handle: dl_handle,
            vtable,
            path: canonical.clone(),
        }));
        guard.insert(canonical, leaked);
        Ok(leaked)
    }

    pub fn vtable(&self) -> &'static GjsEngineVTable {
        self.vtable
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn info(&self) -> EngineInfo {
        let mut raw_info = GjsEngineInfo {
            abi_version: 0,
            kind: GjsEngineKind::Unknown,
            caps: 0,
            engine_name: std::ptr::null(),
            engine_version: std::ptr::null(),
        };
        unsafe { (self.vtable.get_engine_info)(&mut raw_info) };
        let name = if raw_info.engine_name.is_null() {
            "unknown".into()
        } else {
            unsafe { CStr::from_ptr(raw_info.engine_name).to_string_lossy().into_owned() }
        };
        let version = if raw_info.engine_version.is_null() {
            "unknown".into()
        } else {
            unsafe { CStr::from_ptr(raw_info.engine_version).to_string_lossy().into_owned() }
        };
        EngineInfo {
            abi_version: raw_info.abi_version,
            kind: raw_info.kind,
            caps: raw_info.caps,
            engine_name: name,
            engine_version: version,
        }
    }
}

struct RuntimeInner {
    adapter: &'static AdapterLibrary,
    raw: *mut GjsEngineRuntime,
}

impl Drop for RuntimeInner {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { (self.adapter.vtable().runtime_destroy)(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }
}

#[derive(Clone)]
pub struct EngineRuntime {
    inner: Rc<RuntimeInner>,
}

static POST_GC_HOOKS: std::sync::OnceLock<std::sync::Mutex<Vec<fn()>>> =
    std::sync::OnceLock::new();

/// Register a callback invoked synchronously immediately after `EngineRuntime::gc()`
/// returns (once the JS engine has exited its GC sweeping / `DisallowJavascriptExecution` scope).
pub fn register_post_gc_hook(hook: fn()) {
    let hooks = POST_GC_HOOKS.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    if let Ok(mut guard) = hooks.lock() {
        if !guard.iter().any(|&h| (h as usize) == (hook as usize)) {
            guard.push(hook);
        }
    }
}

impl EngineRuntime {
    pub fn new(
        adapter: &'static AdapterLibrary,
        max_heap_bytes: usize,
        enable_diagnostics: bool,
    ) -> EngineResult<Self> {
        let cfg = GjsRuntimeConfig {
            max_heap_bytes,
            enable_diagnostics,
        };
        let mut raw_rt: *mut GjsEngineRuntime = std::ptr::null_mut();
        let st = unsafe { (adapter.vtable().runtime_create)(&cfg, &mut raw_rt) };
        if st != GjsStatus::Ok || raw_rt.is_null() {
            return Err(EngineError::Status(st, "runtime_create failed".into()));
        }
        Ok(Self {
            inner: Rc::new(RuntimeInner {
                adapter,
                raw: raw_rt,
            }),
        })
    }

    pub fn info(&self) -> EngineInfo {
        self.inner.adapter.info()
    }

    pub fn adapter(&self) -> &'static AdapterLibrary {
        self.inner.adapter
    }

    pub fn gc(&self, full: bool) -> EngineResult<()> {
        let st = unsafe { (self.inner.adapter.vtable().runtime_gc)(self.inner.raw, full) };
        if st != GjsStatus::Ok {
            return Err(EngineError::Status(st, "runtime_gc failed".into()));
        }
        if let Some(hooks) = POST_GC_HOOKS.get() {
            let snapshot: Vec<fn()> = hooks.lock().map(|g| g.clone()).unwrap_or_default();
            for hook in snapshot {
                hook();
            }
        }
        Ok(())
    }

    pub fn memory_stats(&self) -> EngineResult<GjsMemoryStats> {
        let mut stats = GjsMemoryStats::default();
        let st =
            unsafe { (self.inner.adapter.vtable().runtime_memory_stats)(self.inner.raw, &mut stats) };
        if st != GjsStatus::Ok {
            return Err(EngineError::Status(st, "runtime_memory_stats failed".into()));
        }
        Ok(stats)
    }

    pub fn profiler_start(&self, title: &str) -> EngineResult<()> {
        let c_title = CString::new(title).unwrap_or_default();
        let st = unsafe {
            (self.inner.adapter.vtable().profiler_start)(self.inner.raw, c_title.as_ptr())
        };
        match st {
            GjsStatus::Ok => Ok(()),
            GjsStatus::ErrUnsupported => Err(EngineError::Unsupported("profiler_start".into())),
            other => Err(EngineError::Status(other, "profiler_start failed".into())),
        }
    }

    pub fn profiler_stop(&self) -> EngineResult<String> {
        let mut out = GjsOwnedString {
            data: std::ptr::null_mut(),
            len: 0,
        };
        let st =
            unsafe { (self.inner.adapter.vtable().profiler_stop)(self.inner.raw, &mut out) };
        match st {
            GjsStatus::Ok => Ok(take_owned_string(self.inner.adapter.vtable(), out)),
            GjsStatus::ErrUnsupported => Err(EngineError::Unsupported("profiler_stop".into())),
            other => Err(EngineError::Status(other, "profiler_stop failed".into())),
        }
    }

    pub fn create_context(&self) -> EngineResult<EngineContext> {
        let mut raw_ctx: *mut GjsEngineContext = std::ptr::null_mut();
        let st = unsafe {
            (self.inner.adapter.vtable().context_create)(self.inner.raw, &mut raw_ctx)
        };
        if st != GjsStatus::Ok || raw_ctx.is_null() {
            return Err(EngineError::Status(st, "context_create failed".into()));
        }
        let inner = Rc::new(ContextInner {
            runtime: self.inner.clone(),
            raw: raw_ctx,
            alive: Cell::new(true),
            inspector_attached: Cell::new(false),
            resolver_box: RefCell::new(None),
            rejection_box: RefCell::new(None),
        });
        Ok(EngineContext { inner })
    }
}

pub enum ResolvedModuleSpec {
    NotFound,
    Source {
        canonical_specifier: String,
        source: String,
    },
    Synthetic {
        canonical_specifier: String,
        export_names: Vec<String>,
        evaluator: Box<dyn Fn(&EngineContext, &str) -> EngineResult<Vec<(String, JsValue)>>>,
    },
}

type ModuleResolverFn = Box<dyn Fn(&EngineContext, Option<&str>, &str) -> ResolvedModuleSpec>;
type UnhandledRejectionFn = Box<dyn Fn(&str, &str)>;

struct ModuleResolverState {
    ctx_weak: Weak<ContextInner>,
    resolver: ModuleResolverFn,
    synthetic_evaluators: RefCell<Vec<Box<SyntheticEvalState>>>,
}

struct SyntheticEvalState {
    ctx_weak: Weak<ContextInner>,
    evaluator: Box<dyn Fn(&EngineContext, &str) -> EngineResult<Vec<(String, JsValue)>>>,
}

struct RejectionHandlerState {
    handler: UnhandledRejectionFn,
}

struct ContextInner {
    runtime: Rc<RuntimeInner>,
    raw: *mut GjsEngineContext,
    alive: Cell<bool>,
    inspector_attached: Cell<bool>,
    resolver_box: RefCell<Option<Box<ModuleResolverState>>>,
    rejection_box: RefCell<Option<Box<RejectionHandlerState>>>,
}

impl Drop for ContextInner {
    fn drop(&mut self) {
        self.alive.set(false);
        self.inspector_attached.set(false);
        if !self.raw.is_null() {
            unsafe { (self.runtime.adapter.vtable().context_destroy)(self.raw) };
            self.raw = std::ptr::null_mut();
        }
        self.resolver_box.borrow_mut().take();
        self.rejection_box.borrow_mut().take();
    }
}

/// Thread-safe handle allowing a background thread (e.g. WebSocket reader) to
/// request a V8 isolate interrupt on the owning context.
///
/// SAFETY CONTRACT: Caller must invalidate and drop all uses (and join any
/// background threads using this handle) BEFORE calling `inspector_detach` or
/// dropping the owning `EngineContext`.
#[derive(Clone, Copy)]
pub struct RawInspectorInterruptHandle {
    vtable: &'static GjsEngineVTable,
    raw_ctx: *mut GjsEngineContext,
}

unsafe impl Send for RawInspectorInterruptHandle {}
unsafe impl Sync for RawInspectorInterruptHandle {}

impl RawInspectorInterruptHandle {
    pub unsafe fn request_interrupt(
        &self,
        cb: GjsInspectorInterruptCallback,
        userdata: *mut c_void,
    ) -> GjsStatus {
        (self.vtable.inspector_request_interrupt)(self.raw_ctx, cb, userdata)
    }
}

#[derive(Clone)]
pub struct EngineContext {
    inner: Rc<ContextInner>,
}

#[derive(Clone)]
pub struct WeakEngineContext {
    inner: Weak<ContextInner>,
}

impl WeakEngineContext {
    pub fn upgrade(&self) -> Option<EngineContext> {
        self.inner.upgrade().map(|inner| EngineContext { inner })
    }
}

fn take_owned_string(vt: &GjsEngineVTable, s: GjsOwnedString) -> String {
    if s.data.is_null() {
        return String::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(s.data as *const u8, s.len) };
    let out = String::from_utf8_lossy(slice).into_owned();
    unsafe { (vt.free_string)(s) };
    out
}

fn take_owned_bytes(vt: &GjsEngineVTable, b: GjsOwnedBytes) -> Vec<u8> {
    if b.data.is_null() || b.len == 0 {
        if !b.data.is_null() {
            unsafe { (vt.free_bytes)(b) };
        }
        return Vec::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(b.data, b.len) };
    let out = slice.to_vec();
    unsafe { (vt.free_bytes)(b) };
    out
}

pub struct CallbackInvocation<'a> {
    pub ctx: &'a EngineContext,
    pub this_val: JsValue,
    pub args: Vec<JsValue>,
    pub is_construct: bool,
}

struct RustCallbackState {
    ctx_weak: Weak<ContextInner>,
    func: Box<dyn Fn(&CallbackInvocation<'_>) -> EngineResult<JsValue>>,
}

unsafe extern "C" fn rust_callback_trampoline(
    args_ptr: *const GjsCallbackArgs,
    out_result: *mut GjsValueHandle,
) -> GjsStatus {
    if args_ptr.is_null() {
        return GjsStatus::ErrInvalidArg;
    }
    let args = &*args_ptr;
    let state = &*(args.userdata as *const RustCallbackState);
    let Some(inner) = state.ctx_weak.upgrade() else {
        return GjsStatus::ErrInternal;
    };
    let ctx = EngineContext { inner };

    // Retain borrowed handles so JsValue Drop releases our retain cleanly.
    let this_val = if args.this_val != GJS_VALUE_HANDLE_INVALID {
        let _ = (ctx.vt().value_retain)(ctx.raw(), args.this_val);
        JsValue {
            ctx: ctx.inner.clone(),
            handle: args.this_val,
        }
    } else {
        ctx.undefined().unwrap_or(JsValue {
            ctx: ctx.inner.clone(),
            handle: GJS_VALUE_HANDLE_INVALID,
        })
    };

    let mut rust_args = Vec::with_capacity(args.argc);
    if !args.argv.is_null() {
        let slice = std::slice::from_raw_parts(args.argv, args.argc);
        for &h in slice {
            let _ = (ctx.vt().value_retain)(ctx.raw(), h);
            rust_args.push(JsValue {
                ctx: ctx.inner.clone(),
                handle: h,
            });
        }
    }

    let inv = CallbackInvocation {
        ctx: &ctx,
        this_val,
        args: rust_args,
        is_construct: args.is_construct,
    };

    match (state.func)(&inv) {
        Ok(val) => {
            if !out_result.is_null() {
                *out_result = val.into_raw();
            }
            GjsStatus::Ok
        }
        Err(err) => {
            let raw_msg = match &err {
                EngineError::Exception(ex) => ex.message.as_str(),
                EngineError::Status(GjsStatus::ErrException, m) => m.as_str(),
                _ => "",
            };
            let (kind, msg) = if let Some(rest) = raw_msg.strip_prefix("TypeError: ") {
                (GjsErrorKind::Type, rest.to_string())
            } else if let Some(rest) = raw_msg.strip_prefix("ReferenceError: ") {
                (GjsErrorKind::Reference, rest.to_string())
            } else if let Some(rest) = raw_msg.strip_prefix("RangeError: ") {
                (GjsErrorKind::Range, rest.to_string())
            } else if let Some(rest) = raw_msg.strip_prefix("SyntaxError: ") {
                (GjsErrorKind::Syntax, rest.to_string())
            } else {
                let m = match &err {
                    EngineError::Exception(ex) => ex.message.clone(),
                    other => other.to_string(),
                };
                (GjsErrorKind::Generic, m)
            };
            ctx.throw_error(kind, &msg);
            GjsStatus::ErrException
        }
    }
}

unsafe extern "C" fn rust_callback_drop(ptr: *mut c_void, _ud: *mut c_void) {
    if !ptr.is_null() {
        drop(Box::from_raw(ptr as *mut RustCallbackState));
    }
}

unsafe extern "C" fn release_rust_resolved_module(m: *mut GjsResolvedModule) {
    if m.is_null() {
        return;
    }
    let rm = &mut *m;
    if !rm.canonical_specifier.is_null() {
        drop(CString::from_raw(rm.canonical_specifier));
        rm.canonical_specifier = std::ptr::null_mut();
    }
    if !rm.source_utf8.is_null() {
        drop(CString::from_raw(rm.source_utf8));
        rm.source_utf8 = std::ptr::null_mut();
    }
    if !rm.export_names.is_null() {
        let slice = std::slice::from_raw_parts_mut(rm.export_names, rm.export_count);
        for p in slice.iter_mut() {
            if !p.is_null() {
                drop(CString::from_raw(*p));
                *p = std::ptr::null_mut();
            }
        }
        drop(Vec::from_raw_parts(
            rm.export_names,
            rm.export_count,
            rm.export_count,
        ));
        rm.export_names = std::ptr::null_mut();
        rm.export_count = 0;
    }
}

unsafe extern "C" fn synthetic_eval_trampoline(
    _ctx: *mut GjsEngineContext,
    canonical: *const c_char,
    set_export: GjsSyntheticExportSetter,
    setter_ctx: *mut c_void,
    userdata: *mut c_void,
) -> GjsStatus {
    let state = &*(userdata as *const SyntheticEvalState);
    let Some(inner) = state.ctx_weak.upgrade() else {
        return GjsStatus::ErrInternal;
    };
    let ctx = EngineContext { inner };
    let canon_str = if canonical.is_null() {
        ""
    } else {
        CStr::from_ptr(canonical).to_str().unwrap_or("")
    };
    let Some(setter) = set_export else {
        return GjsStatus::ErrInvalidArg;
    };

    match (state.evaluator)(&ctx, canon_str) {
        Ok(exports) => {
            for (name, val) in exports {
                let Ok(cname) = CString::new(name) else {
                    return GjsStatus::ErrInvalidArg;
                };
                let st = setter(ctx.raw(), cname.as_ptr(), val.raw(), setter_ctx);
                if st != GjsStatus::Ok {
                    return st;
                }
            }
            GjsStatus::Ok
        }
        Err(err) => {
            ctx.throw_error(GjsErrorKind::Generic, &err.to_string());
            GjsStatus::ErrException
        }
    }
}

unsafe extern "C" fn module_resolve_trampoline(
    _ctx: *mut GjsEngineContext,
    referrer: *const c_char,
    specifier: *const c_char,
    out: *mut GjsResolvedModule,
    userdata: *mut c_void,
) -> GjsStatus {
    if out.is_null() || userdata.is_null() {
        return GjsStatus::ErrInvalidArg;
    }
    let state = &*(userdata as *const ModuleResolverState);
    let Some(inner) = state.ctx_weak.upgrade() else {
        return GjsStatus::ErrInternal;
    };
    let ctx = EngineContext { inner };

    let ref_str = if referrer.is_null() {
        None
    } else {
        CStr::from_ptr(referrer).to_str().ok()
    };
    let spec_str = if specifier.is_null() {
        ""
    } else {
        CStr::from_ptr(specifier).to_str().unwrap_or("")
    };

    match (state.resolver)(&ctx, ref_str, spec_str) {
        ResolvedModuleSpec::NotFound => {
            (*out).kind = GjsModuleResolutionKind::NotFound;
            GjsStatus::ErrModuleNotFound
        }
        ResolvedModuleSpec::Source {
            canonical_specifier,
            source,
        } => {
            let c_canon = CString::new(canonical_specifier).unwrap_or_default();
            let src_len = source.len();
            let c_src = CString::new(source).unwrap_or_default();
            (*out).kind = GjsModuleResolutionKind::Source;
            (*out).canonical_specifier = c_canon.into_raw();
            (*out).source_utf8 = c_src.into_raw();
            (*out).source_len = src_len;
            (*out).export_names = std::ptr::null_mut();
            (*out).export_count = 0;
            (*out).synthetic_eval = None;
            (*out).synthetic_userdata = std::ptr::null_mut();
            (*out).release_fn = Some(release_rust_resolved_module);
            GjsStatus::Ok
        }
        ResolvedModuleSpec::Synthetic {
            canonical_specifier,
            export_names,
            evaluator,
        } => {
            let c_canon = CString::new(canonical_specifier).unwrap_or_default();
            let mut ptrs: Vec<*mut c_char> = export_names
                .into_iter()
                .map(|n| CString::new(n).unwrap_or_default().into_raw())
                .collect();
            ptrs.shrink_to_fit();
            let count = ptrs.len();
            let raw_ptrs = ptrs.as_mut_ptr();
            std::mem::forget(ptrs);

            let eval_box = Box::new(SyntheticEvalState {
                ctx_weak: state.ctx_weak.clone(),
                evaluator,
            });
            let eval_ptr = (&*eval_box as *const SyntheticEvalState) as *mut c_void;
            state.synthetic_evaluators.borrow_mut().push(eval_box);

            (*out).kind = GjsModuleResolutionKind::Synthetic;
            (*out).canonical_specifier = c_canon.into_raw();
            (*out).source_utf8 = std::ptr::null_mut();
            (*out).source_len = 0;
            (*out).export_names = raw_ptrs;
            (*out).export_count = count;
            (*out).synthetic_eval = Some(synthetic_eval_trampoline);
            (*out).synthetic_userdata = eval_ptr;
            (*out).release_fn = Some(release_rust_resolved_module);
            GjsStatus::Ok
        }
    }
}

unsafe extern "C" fn rejection_handler_trampoline(
    _ctx: *mut GjsEngineContext,
    reason_utf8: *const c_char,
    stack_utf8: *const c_char,
    userdata: *mut c_void,
) {
    if userdata.is_null() {
        return;
    }
    let state = &*(userdata as *const RejectionHandlerState);
    let reason = if reason_utf8.is_null() {
        std::borrow::Cow::Borrowed("")
    } else {
        CStr::from_ptr(reason_utf8).to_string_lossy()
    };
    let stack = if stack_utf8.is_null() {
        std::borrow::Cow::Borrowed("")
    } else {
        CStr::from_ptr(stack_utf8).to_string_lossy()
    };
    (state.handler)(reason.as_ref(), stack.as_ref());
}

impl EngineContext {
    #[inline]
    pub fn raw(&self) -> *mut GjsEngineContext {
        self.inner.raw
    }

    #[inline]
    pub fn vt(&self) -> &'static GjsEngineVTable {
        self.inner.runtime.adapter.vtable()
    }

    pub fn downgrade(&self) -> WeakEngineContext {
        WeakEngineContext {
            inner: Rc::downgrade(&self.inner),
        }
    }

    pub fn info(&self) -> EngineInfo {
        self.inner.runtime.adapter.info()
    }

    pub fn runtime(&self) -> EngineRuntime {
        EngineRuntime {
            inner: self.inner.runtime.clone(),
        }
    }

    pub fn gc(&self, full: bool) -> EngineResult<()> {
        self.runtime().gc(full)
    }

    pub fn memory_stats(&self) -> EngineResult<GjsMemoryStats> {
        self.runtime().memory_stats()
    }

    fn check_status(&self, st: GjsStatus, op: &str) -> EngineResult<()> {
        match st {
            GjsStatus::Ok => Ok(()),
            GjsStatus::ErrException => {
                if let Some(ex) = self.take_exception() {
                    Err(EngineError::Exception(ex))
                } else {
                    Err(EngineError::Status(st, op.into()))
                }
            }
            GjsStatus::ErrCrossEngine => Err(EngineError::CrossEngine(op.into())),
            GjsStatus::ErrUnsupported => Err(EngineError::Unsupported(op.into())),
            other => Err(EngineError::Status(other, op.into())),
        }
    }

    fn wrap(&self, h: GjsValueHandle) -> JsValue {
        JsValue {
            ctx: self.inner.clone(),
            handle: h,
        }
    }

    pub fn wrap_retained(&self, h: GjsValueHandle) -> EngineResult<JsValue> {
        let st = unsafe { (self.vt().value_retain)(self.raw(), h) };
        self.check_status(st, "value_retain")?;
        Ok(self.wrap(h))
    }

    pub fn global(&self) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (self.vt().context_global)(self.raw(), &mut h) };
        self.check_status(st, "context_global")?;
        Ok(self.wrap(h))
    }

    pub fn undefined(&self) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (self.vt().value_make_undefined)(self.raw(), &mut h) };
        self.check_status(st, "value_make_undefined")?;
        Ok(self.wrap(h))
    }

    pub fn null(&self) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (self.vt().value_make_null)(self.raw(), &mut h) };
        self.check_status(st, "value_make_null")?;
        Ok(self.wrap(h))
    }

    pub fn make_bool(&self, v: bool) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (self.vt().value_make_bool)(self.raw(), v, &mut h) };
        self.check_status(st, "value_make_bool")?;
        Ok(self.wrap(h))
    }

    pub fn make_i32(&self, v: i32) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (self.vt().value_make_i32)(self.raw(), v, &mut h) };
        self.check_status(st, "value_make_i32")?;
        Ok(self.wrap(h))
    }

    pub fn make_f64(&self, v: f64) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (self.vt().value_make_f64)(self.raw(), v, &mut h) };
        self.check_status(st, "value_make_f64")?;
        Ok(self.wrap(h))
    }

    pub fn make_string(&self, s: &str) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe {
            (self.vt().value_make_string)(self.raw(), s.as_ptr() as *const c_char, s.len(), &mut h)
        };
        self.check_status(st, "value_make_string")?;
        Ok(self.wrap(h))
    }

    pub fn make_object(&self) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (self.vt().value_make_object)(self.raw(), &mut h) };
        self.check_status(st, "value_make_object")?;
        Ok(self.wrap(h))
    }

    pub unsafe fn make_native_object(
        &self,
        class_tag: u64,
        native_ptr: *mut c_void,
        finalizer: GjsFinalizerCallback,
        finalizer_userdata: *mut c_void,
    ) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = (self.vt().value_make_native_object)(
            self.raw(),
            class_tag,
            native_ptr,
            finalizer,
            finalizer_userdata,
            &mut h,
        );
        self.check_status(st, "value_make_native_object")?;
        Ok(self.wrap(h))
    }

    pub unsafe fn set_native_ptr(
        &self,
        obj: &JsValue,
        class_tag: u64,
        native_ptr: *mut c_void,
        finalizer: GjsFinalizerCallback,
        finalizer_userdata: *mut c_void,
    ) -> EngineResult<()> {
        let st = (self.vt().value_set_native_ptr)(
            self.raw(),
            obj.raw(),
            class_tag,
            native_ptr,
            finalizer,
            finalizer_userdata,
        );
        self.check_status(st, "value_set_native_ptr")
    }

    pub fn get_native_ptr(&self, obj: &JsValue, expected_class_tag: u64) -> EngineResult<*mut c_void> {
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let st = unsafe {
            (self.vt().value_get_native_ptr)(self.raw(), obj.raw(), expected_class_tag, &mut ptr)
        };
        self.check_status(st, "value_get_native_ptr")?;
        Ok(ptr)
    }

    pub fn make_array(&self, len: usize) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (self.vt().value_make_array)(self.raw(), len, &mut h) };
        self.check_status(st, "value_make_array")?;
        Ok(self.wrap(h))
    }

    pub fn make_uint8_array(&self, bytes: &[u8]) -> EngineResult<JsValue> {
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let ptr = if bytes.is_empty() {
            std::ptr::null()
        } else {
            bytes.as_ptr()
        };
        let st = unsafe { (self.vt().value_make_uint8_array)(self.raw(), ptr, bytes.len(), &mut h) };
        self.check_status(st, "value_make_uint8_array")?;
        Ok(self.wrap(h))
    }

    pub fn instanceof(&self, obj: &JsValue, ctor: &JsValue) -> EngineResult<bool> {
        let mut out = false;
        let st = unsafe {
            (self.vt().value_instanceof)(self.raw(), obj.raw(), ctor.raw(), &mut out)
        };
        self.check_status(st, "value_instanceof")?;
        Ok(out)
    }

    pub fn profiler_start(&self, title: &str) -> EngineResult<()> {
        self.runtime().profiler_start(title)
    }

    pub fn profiler_stop(&self) -> EngineResult<String> {
        self.runtime().profiler_stop()
    }

    pub fn debugger_eval_inspect(&self, expr: &str) -> EngineResult<String> {
        let mut out = GjsOwnedString {
            data: std::ptr::null_mut(),
            len: 0,
        };
        let st = unsafe {
            (self.vt().debugger_eval_inspect)(
                self.raw(),
                expr.as_ptr() as *const c_char,
                expr.len(),
                &mut out,
            )
        };
        self.check_status(st, "debugger_eval_inspect")?;
        Ok(take_owned_string(self.vt(), out))
    }

    pub fn debugger_get_stack(&self) -> EngineResult<String> {
        let mut out = GjsOwnedString {
            data: std::ptr::null_mut(),
            len: 0,
        };
        let st = unsafe { (self.vt().debugger_get_stack)(self.raw(), &mut out) };
        self.check_status(st, "debugger_get_stack")?;
        Ok(take_owned_string(self.vt(), out))
    }

    pub fn make_fast_i64_0(
        &self,
        name: &str,
        func: extern "C" fn() -> i64,
    ) -> EngineResult<JsValue> {
        let c_name = CString::new(name).unwrap_or_default();
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe {
            (self.vt().value_make_fast_i64_0)(self.raw(), c_name.as_ptr(), Some(func), &mut h)
        };
        self.check_status(st, "value_make_fast_i64_0")?;
        Ok(self.wrap(h))
    }

    pub fn define_fast_bool_accessor<G, S>(
        &self,
        obj: &JsValue,
        key: &str,
        class_tag: u64,
        getter: Option<G>,
        setter: Option<S>,
    ) -> EngineResult<()>
    where
        G: Fn(*mut c_void) -> bool + 'static,
        S: Fn(*mut c_void, bool) + 'static,
    {
        struct FastBoolPair {
            getter: Option<Box<dyn Fn(*mut c_void) -> bool>>,
            setter: Option<Box<dyn Fn(*mut c_void, bool)>>,
        }
        unsafe extern "C" fn get_trampoline(native_ptr: *mut c_void, ud: *mut c_void) -> bool {
            let pair = &*(ud as *const FastBoolPair);
            pair.getter.as_ref().map_or(false, |g| g(native_ptr))
        }
        unsafe extern "C" fn set_trampoline(
            native_ptr: *mut c_void,
            value: bool,
            ud: *mut c_void,
        ) {
            let pair = &*(ud as *const FastBoolPair);
            if let Some(ref s) = pair.setter {
                s(native_ptr, value);
            }
        }
        unsafe extern "C" fn drop_pair(ptr: *mut c_void, _ud: *mut c_void) {
            if !ptr.is_null() {
                drop(Box::from_raw(ptr as *mut FastBoolPair));
            }
        }

        let has_g = getter.is_some();
        let has_s = setter.is_some();
        let pair = Box::new(FastBoolPair {
            getter: getter.map(|f| Box::new(f) as _),
            setter: setter.map(|f| Box::new(f) as _),
        });
        let raw_pair = Box::into_raw(pair) as *mut c_void;
        let c_key = CString::new(key).unwrap_or_default();
        let st = unsafe {
            (self.vt().object_define_fast_bool_accessor)(
                self.raw(),
                obj.raw(),
                c_key.as_ptr(),
                class_tag,
                if has_g { Some(get_trampoline) } else { None },
                if has_s { Some(set_trampoline) } else { None },
                raw_pair,
                Some(drop_pair),
            )
        };
        if st != GjsStatus::Ok {
            unsafe { drop(Box::from_raw(raw_pair as *mut FastBoolPair)) };
            self.check_status(st, "object_define_fast_bool_accessor")?;
        }
        Ok(())
    }

    pub fn define_fast_i32_accessor<G, S>(
        &self,
        obj: &JsValue,
        key: &str,
        class_tag: u64,
        getter: Option<G>,
        setter: Option<S>,
    ) -> EngineResult<()>
    where
        G: Fn(*mut c_void) -> i32 + 'static,
        S: Fn(*mut c_void, i32) + 'static,
    {
        struct FastI32Pair {
            getter: Option<Box<dyn Fn(*mut c_void) -> i32>>,
            setter: Option<Box<dyn Fn(*mut c_void, i32)>>,
        }
        unsafe extern "C" fn get_trampoline(native_ptr: *mut c_void, ud: *mut c_void) -> i32 {
            let pair = &*(ud as *const FastI32Pair);
            pair.getter.as_ref().map_or(0, |g| g(native_ptr))
        }
        unsafe extern "C" fn set_trampoline(
            native_ptr: *mut c_void,
            value: i32,
            ud: *mut c_void,
        ) {
            let pair = &*(ud as *const FastI32Pair);
            if let Some(ref s) = pair.setter {
                s(native_ptr, value);
            }
        }
        unsafe extern "C" fn drop_pair(ptr: *mut c_void, _ud: *mut c_void) {
            if !ptr.is_null() {
                drop(Box::from_raw(ptr as *mut FastI32Pair));
            }
        }

        let has_g = getter.is_some();
        let has_s = setter.is_some();
        let pair = Box::new(FastI32Pair {
            getter: getter.map(|f| Box::new(f) as _),
            setter: setter.map(|f| Box::new(f) as _),
        });
        let raw_pair = Box::into_raw(pair) as *mut c_void;
        let c_key = CString::new(key).unwrap_or_default();
        let st = unsafe {
            (self.vt().object_define_fast_i32_accessor)(
                self.raw(),
                obj.raw(),
                c_key.as_ptr(),
                class_tag,
                if has_g { Some(get_trampoline) } else { None },
                if has_s { Some(set_trampoline) } else { None },
                raw_pair,
                Some(drop_pair),
            )
        };
        if st != GjsStatus::Ok {
            unsafe { drop(Box::from_raw(raw_pair as *mut FastI32Pair)) };
            self.check_status(st, "object_define_fast_i32_accessor")?;
        }
        Ok(())
    }

    pub fn define_fast_f64_accessor<G, S>(
        &self,
        obj: &JsValue,
        key: &str,
        class_tag: u64,
        getter: Option<G>,
        setter: Option<S>,
    ) -> EngineResult<()>
    where
        G: Fn(*mut c_void) -> f64 + 'static,
        S: Fn(*mut c_void, f64) + 'static,
    {
        struct FastF64Pair {
            getter: Option<Box<dyn Fn(*mut c_void) -> f64>>,
            setter: Option<Box<dyn Fn(*mut c_void, f64)>>,
        }
        unsafe extern "C" fn get_trampoline(native_ptr: *mut c_void, ud: *mut c_void) -> f64 {
            let pair = &*(ud as *const FastF64Pair);
            pair.getter.as_ref().map_or(0.0, |g| g(native_ptr))
        }
        unsafe extern "C" fn set_trampoline(
            native_ptr: *mut c_void,
            value: f64,
            ud: *mut c_void,
        ) {
            let pair = &*(ud as *const FastF64Pair);
            if let Some(ref s) = pair.setter {
                s(native_ptr, value);
            }
        }
        unsafe extern "C" fn drop_pair(ptr: *mut c_void, _ud: *mut c_void) {
            if !ptr.is_null() {
                drop(Box::from_raw(ptr as *mut FastF64Pair));
            }
        }

        let has_g = getter.is_some();
        let has_s = setter.is_some();
        let pair = Box::new(FastF64Pair {
            getter: getter.map(|f| Box::new(f) as _),
            setter: setter.map(|f| Box::new(f) as _),
        });
        let raw_pair = Box::into_raw(pair) as *mut c_void;
        let c_key = CString::new(key).unwrap_or_default();
        let st = unsafe {
            (self.vt().object_define_fast_f64_accessor)(
                self.raw(),
                obj.raw(),
                c_key.as_ptr(),
                class_tag,
                if has_g { Some(get_trampoline) } else { None },
                if has_s { Some(set_trampoline) } else { None },
                raw_pair,
                Some(drop_pair),
            )
        };
        if st != GjsStatus::Ok {
            unsafe { drop(Box::from_raw(raw_pair as *mut FastF64Pair)) };
            self.check_status(st, "object_define_fast_f64_accessor")?;
        }
        Ok(())
    }

    pub fn make_fast_void_method<F>(
        &self,
        name: &str,
        class_tag: u64,
        func: F,
    ) -> EngineResult<JsValue>
    where
        F: Fn(*mut c_void) + 'static,
    {
        struct FastVoidState {
            func: Box<dyn Fn(*mut c_void)>,
        }
        unsafe extern "C" fn trampoline(native_ptr: *mut c_void, ud: *mut c_void) {
            let state = &*(ud as *const FastVoidState);
            (state.func)(native_ptr);
        }
        unsafe extern "C" fn drop_state(ptr: *mut c_void, _ud: *mut c_void) {
            if !ptr.is_null() {
                drop(Box::from_raw(ptr as *mut FastVoidState));
            }
        }

        let c_name = CString::new(name).unwrap_or_default();
        let state = Box::new(FastVoidState {
            func: Box::new(func),
        });
        let raw_state = Box::into_raw(state) as *mut c_void;
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe {
            (self.vt().value_make_fast_void_method)(
                self.raw(),
                c_name.as_ptr(),
                class_tag,
                Some(trampoline),
                raw_state,
                Some(drop_state),
                &mut h,
            )
        };
        if st != GjsStatus::Ok {
            unsafe { drop(Box::from_raw(raw_state as *mut FastVoidState)) };
            self.check_status(st, "value_make_fast_void_method")?;
        }
        Ok(self.wrap(h))
    }

    pub fn inspector_cdp_dispatch(&self, request_json: &str) -> EngineResult<String> {
        let mut out = GjsOwnedString {
            data: std::ptr::null_mut(),
            len: 0,
        };
        let st = unsafe {
            (self.vt().inspector_cdp_dispatch)(
                self.raw(),
                request_json.as_ptr() as *const c_char,
                request_json.len(),
                &mut out,
            )
        };
        self.check_status(st, "inspector_cdp_dispatch")?;
        Ok(take_owned_string(self.vt(), out))
    }

    pub fn is_inspector_attached(&self) -> bool {
        self.inner.inspector_attached.get()
    }

    pub fn inspector_attach_raw(
        &self,
        callbacks: &GjsInspectorCallbacks,
        wait_for_debugger: bool,
    ) -> EngineResult<()> {
        let st = unsafe {
            (self.vt().inspector_attach)(self.raw(), callbacks as *const _, wait_for_debugger)
        };
        self.check_status(st, "inspector_attach")?;
        self.inner.inspector_attached.set(true);
        Ok(())
    }

    pub fn inspector_detach(&self) {
        self.inner.inspector_attached.set(false);
        unsafe { (self.vt().inspector_detach)(self.raw()) };
    }

    pub fn inspector_dispatch_message(&self, message_json: &str) -> EngineResult<()> {
        let st = unsafe {
            (self.vt().inspector_dispatch_message)(
                self.raw(),
                message_json.as_ptr() as *const c_char,
                message_json.len(),
            )
        };
        self.check_status(st, "inspector_dispatch_message")
    }

    pub fn inspector_reset_session(&self, wait_for_debugger: bool) -> EngineResult<()> {
        let st = unsafe { (self.vt().inspector_reset_session)(self.raw(), wait_for_debugger) };
        self.check_status(st, "inspector_reset_session")
    }

    pub fn inspector_schedule_pause(&self, reason: &str) -> EngineResult<()> {
        let c_reason = CString::new(reason).unwrap_or_default();
        let st = unsafe { (self.vt().inspector_schedule_pause)(self.raw(), c_reason.as_ptr()) };
        self.check_status(st, "inspector_schedule_pause")
    }

    pub fn inspector_raw_interrupt_handle(&self) -> RawInspectorInterruptHandle {
        RawInspectorInterruptHandle {
            vtable: self.inner.runtime.adapter.vtable(),
            raw_ctx: self.raw(),
        }
    }

    pub fn make_function<F>(&self, name: &str, f: F) -> EngineResult<JsValue>
    where
        F: Fn(&CallbackInvocation<'_>) -> EngineResult<JsValue> + 'static,
    {
        let c_name = CString::new(name).unwrap_or_default();
        let state = Box::new(RustCallbackState {
            ctx_weak: Rc::downgrade(&self.inner),
            func: Box::new(f),
        });
        let raw_state = Box::into_raw(state) as *mut c_void;
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe {
            (self.vt().value_make_function)(
                self.raw(),
                c_name.as_ptr(),
                Some(rust_callback_trampoline),
                raw_state,
                Some(rust_callback_drop),
                &mut h,
            )
        };
        if st != GjsStatus::Ok {
            unsafe { drop(Box::from_raw(raw_state as *mut RustCallbackState)) };
            self.check_status(st, "value_make_function")?;
        }
        Ok(self.wrap(h))
    }

    pub fn define_accessor<G, S>(
        &self,
        obj: &JsValue,
        key: &str,
        getter: Option<G>,
        setter: Option<S>,
    ) -> EngineResult<()>
    where
        G: Fn(&CallbackInvocation<'_>) -> EngineResult<JsValue> + 'static,
        S: Fn(&CallbackInvocation<'_>) -> EngineResult<JsValue> + 'static,
    {
        // Wrap getter/setter cleanly using Object.defineProperty or direct adapter accessor
        // Since adapter takes one userdata for both getter & setter, compose into one struct!
        struct AccessorPair {
            ctx_weak: Weak<ContextInner>,
            getter: Option<Box<dyn Fn(&CallbackInvocation<'_>) -> EngineResult<JsValue>>>,
            setter: Option<Box<dyn Fn(&CallbackInvocation<'_>) -> EngineResult<JsValue>>>,
        }
        unsafe extern "C" fn get_trampoline(
            args_ptr: *const GjsCallbackArgs,
            out_result: *mut GjsValueHandle,
        ) -> GjsStatus {
            let args = &*args_ptr;
            let pair = &*(args.userdata as *const AccessorPair);
            let Some(ref g) = pair.getter else {
                return GjsStatus::Ok;
            };
            let Some(inner) = pair.ctx_weak.upgrade() else {
                return GjsStatus::ErrInternal;
            };
            let ctx = EngineContext { inner };
            let _ = (ctx.vt().value_retain)(ctx.raw(), args.this_val);
            let inv = CallbackInvocation {
                ctx: &ctx,
                this_val: JsValue {
                    ctx: ctx.inner.clone(),
                    handle: args.this_val,
                },
                args: Vec::new(),
                is_construct: false,
            };
            match g(&inv) {
                Ok(v) => {
                    if !out_result.is_null() {
                        *out_result = v.into_raw();
                    }
                    GjsStatus::Ok
                }
                Err(e) => {
                    ctx.throw_error(GjsErrorKind::Generic, &e.to_string());
                    GjsStatus::ErrException
                }
            }
        }
        unsafe extern "C" fn set_trampoline(
            args_ptr: *const GjsCallbackArgs,
            _out_result: *mut GjsValueHandle,
        ) -> GjsStatus {
            let args = &*args_ptr;
            let pair = &*(args.userdata as *const AccessorPair);
            let Some(ref s) = pair.setter else {
                return GjsStatus::Ok;
            };
            let Some(inner) = pair.ctx_weak.upgrade() else {
                return GjsStatus::ErrInternal;
            };
            let ctx = EngineContext { inner };
            let _ = (ctx.vt().value_retain)(ctx.raw(), args.this_val);
            let mut rust_args = Vec::with_capacity(args.argc);
            if !args.argv.is_null() {
                for &h in std::slice::from_raw_parts(args.argv, args.argc) {
                    let _ = (ctx.vt().value_retain)(ctx.raw(), h);
                    rust_args.push(JsValue {
                        ctx: ctx.inner.clone(),
                        handle: h,
                    });
                }
            }
            let inv = CallbackInvocation {
                ctx: &ctx,
                this_val: JsValue {
                    ctx: ctx.inner.clone(),
                    handle: args.this_val,
                },
                args: rust_args,
                is_construct: false,
            };
            match s(&inv) {
                Ok(_) => GjsStatus::Ok,
                Err(e) => {
                    ctx.throw_error(GjsErrorKind::Generic, &e.to_string());
                    GjsStatus::ErrException
                }
            }
        }
        unsafe extern "C" fn pair_drop(ptr: *mut c_void, _ud: *mut c_void) {
            if !ptr.is_null() {
                drop(Box::from_raw(ptr as *mut AccessorPair));
            }
        }

        let has_g = getter.is_some();
        let has_s = setter.is_some();
        let pair = Box::new(AccessorPair {
            ctx_weak: Rc::downgrade(&self.inner),
            getter: getter.map(|f| Box::new(f) as _),
            setter: setter.map(|f| Box::new(f) as _),
        });
        let raw_pair = Box::into_raw(pair) as *mut c_void;
        let c_key = CString::new(key).unwrap_or_default();
        let st = unsafe {
            (self.vt().object_define_accessor)(
                self.raw(),
                obj.raw(),
                c_key.as_ptr(),
                if has_g { Some(get_trampoline) } else { None },
                if has_s { Some(set_trampoline) } else { None },
                raw_pair,
                Some(pair_drop),
            )
        };
        if st != GjsStatus::Ok {
            unsafe { drop(Box::from_raw(raw_pair as *mut AccessorPair)) };
            self.check_status(st, "object_define_accessor")?;
        }
        Ok(())
    }

    pub fn eval_script(&self, source: &str, filename: &str) -> EngineResult<JsValue> {
        let c_file = CString::new(filename).unwrap_or_default();
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe {
            (self.vt().eval_script)(
                self.raw(),
                source.as_ptr() as *const c_char,
                source.len(),
                c_file.as_ptr(),
                if self.info().has_value_api() {
                    &mut h
                } else {
                    std::ptr::null_mut()
                },
            )
        };
        self.check_status(st, "eval_script")?;
        Ok(self.wrap(h))
    }

    pub fn set_module_resolver<F>(&self, resolver: F) -> EngineResult<()>
    where
        F: Fn(&EngineContext, Option<&str>, &str) -> ResolvedModuleSpec + 'static,
    {
        let boxed = Box::new(ModuleResolverState {
            ctx_weak: Rc::downgrade(&self.inner),
            resolver: Box::new(resolver),
            synthetic_evaluators: RefCell::new(Vec::new()),
        });
        let raw_ptr = (&*boxed as *const ModuleResolverState) as *mut c_void;
        *self.inner.resolver_box.borrow_mut() = Some(boxed);
        let st = unsafe {
            (self.vt().set_module_resolver)(self.raw(), Some(module_resolve_trampoline), raw_ptr)
        };
        self.check_status(st, "set_module_resolver")
    }

    pub fn eval_module(&self, source: &str, specifier: &str) -> EngineResult<JsValue> {
        let c_spec = CString::new(specifier).unwrap_or_default();
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe {
            (self.vt().eval_module)(
                self.raw(),
                source.as_ptr() as *const c_char,
                source.len(),
                c_spec.as_ptr(),
                if self.info().has_value_api() {
                    &mut h
                } else {
                    std::ptr::null_mut()
                },
            )
        };
        self.check_status(st, "eval_module")?;
        Ok(self.wrap(h))
    }

    pub fn promise_new(&self) -> EngineResult<(JsValue, JsValue, JsValue)> {
        let (mut p, mut res, mut rej) = (0, 0, 0);
        let st = unsafe { (self.vt().promise_new)(self.raw(), &mut p, &mut res, &mut rej) };
        self.check_status(st, "promise_new")?;
        Ok((self.wrap(p), self.wrap(res), self.wrap(rej)))
    }

    pub fn drain_microtasks(&self) -> EngineResult<()> {
        let st = unsafe { (self.vt().drain_microtasks)(self.raw()) };
        self.check_status(st, "drain_microtasks")
    }

    pub fn set_unhandled_rejection_handler<F: Fn(&str, &str) + 'static>(
        &self,
        handler: F,
    ) -> EngineResult<()> {
        let boxed = Box::new(RejectionHandlerState {
            handler: Box::new(handler),
        });
        let raw_ptr = (&*boxed as *const RejectionHandlerState) as *mut c_void;
        let st = unsafe {
            (self.vt().context_set_unhandled_rejection_callback)(
                self.raw(),
                Some(rejection_handler_trampoline),
                raw_ptr,
            )
        };
        if st != GjsStatus::Ok {
            drop(boxed);
            return self.check_status(st, "context_set_unhandled_rejection_callback");
        }
        *self.inner.rejection_box.borrow_mut() = Some(boxed);
        Ok(())
    }

    pub fn has_exception(&self) -> bool {
        unsafe { (self.vt().has_exception)(self.raw()) }
    }

    pub fn take_exception(&self) -> Option<JsException> {
        if !self.has_exception() {
            return None;
        }
        let mut info = GjsExceptionInfo {
            message: GjsOwnedString {
                data: std::ptr::null_mut(),
                len: 0,
            },
            stack: GjsOwnedString {
                data: std::ptr::null_mut(),
                len: 0,
            },
            filename: GjsOwnedString {
                data: std::ptr::null_mut(),
                len: 0,
            },
            line: 0,
            column: 0,
        };
        let st = unsafe { (self.vt().take_exception)(self.raw(), &mut info) };
        if st != GjsStatus::Ok {
            return None;
        }
        let vt = self.vt();
        Some(JsException {
            message: take_owned_string(vt, info.message),
            stack: take_owned_string(vt, info.stack),
            filename: take_owned_string(vt, info.filename),
            line: info.line,
            column: info.column,
        })
    }

    pub fn throw_error(&self, kind: GjsErrorKind, message: &str) {
        let c_msg = CString::new(message).unwrap_or_default();
        unsafe { (self.vt().throw_error)(self.raw(), kind, c_msg.as_ptr()) };
    }

    pub fn call(
        &self,
        func: &JsValue,
        recv: Option<&JsValue>,
        args: &[&JsValue],
    ) -> EngineResult<JsValue> {
        let raw_args: Vec<GjsValueHandle> = args.iter().map(|v| v.raw()).collect();
        let recv_h = recv.map(|r| r.raw()).unwrap_or(GJS_VALUE_HANDLE_INVALID);
        let mut out_h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe {
            (self.vt().value_call)(
                self.raw(),
                func.raw(),
                recv_h,
                raw_args.len(),
                if raw_args.is_empty() {
                    std::ptr::null()
                } else {
                    raw_args.as_ptr()
                },
                &mut out_h,
            )
        };
        self.check_status(st, "value_call")?;
        Ok(self.wrap(out_h))
    }

    pub fn construct(&self, ctor: &JsValue, args: &[&JsValue]) -> EngineResult<JsValue> {
        let raw_args: Vec<GjsValueHandle> = args.iter().map(|v| v.raw()).collect();
        let mut out_h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe {
            (self.vt().value_construct)(
                self.raw(),
                ctor.raw(),
                raw_args.len(),
                if raw_args.is_empty() {
                    std::ptr::null()
                } else {
                    raw_args.as_ptr()
                },
                &mut out_h,
            )
        };
        self.check_status(st, "value_construct")?;
        Ok(self.wrap(out_h))
    }

    pub fn get_property(&self, obj: &JsValue, key: &str) -> EngineResult<JsValue> {
        let c_key = CString::new(key).unwrap_or_default();
        let mut out_h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe {
            (self.vt().object_get_property)(self.raw(), obj.raw(), c_key.as_ptr(), &mut out_h)
        };
        self.check_status(st, "object_get_property")?;
        Ok(self.wrap(out_h))
    }

    pub fn set_property(&self, obj: &JsValue, key: &str, val: &JsValue) -> EngineResult<()> {
        let c_key = CString::new(key).unwrap_or_default();
        let st = unsafe {
            (self.vt().object_set_property)(self.raw(), obj.raw(), c_key.as_ptr(), val.raw())
        };
        self.check_status(st, "object_set_property")
    }

    pub fn has_property(&self, obj: &JsValue, key: &str) -> EngineResult<bool> {
        let c_key = CString::new(key).unwrap_or_default();
        let mut out = false;
        let st = unsafe {
            (self.vt().object_has_property)(self.raw(), obj.raw(), c_key.as_ptr(), &mut out)
        };
        self.check_status(st, "object_has_property")?;
        Ok(out)
    }

    pub fn own_keys(&self, obj: &JsValue) -> EngineResult<Vec<String>> {
        let mut arr_h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (self.vt().object_get_own_keys)(self.raw(), obj.raw(), &mut arr_h) };
        self.check_status(st, "object_get_own_keys")?;
        let arr = self.wrap(arr_h);
        let len = arr.array_length()?;
        let mut keys = Vec::with_capacity(len);
        for i in 0..len {
            let k = arr.array_get(i)?;
            keys.push(k.to_js_string()?);
        }
        Ok(keys)
    }

    pub fn set_prototype(&self, obj: &JsValue, proto: &JsValue) -> EngineResult<()> {
        let st = unsafe { (self.vt().object_set_prototype)(self.raw(), obj.raw(), proto.raw()) };
        self.check_status(st, "object_set_prototype")
    }

    pub fn get_prototype(&self, obj: &JsValue) -> EngineResult<JsValue> {
        let mut out_h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (self.vt().object_get_prototype)(self.raw(), obj.raw(), &mut out_h) };
        self.check_status(st, "object_get_prototype")?;
        Ok(self.wrap(out_h))
    }
}

pub struct JsValue {
    ctx: Rc<ContextInner>,
    handle: GjsValueHandle,
}

impl Clone for JsValue {
    fn clone(&self) -> Self {
        if self.ctx.alive.get() && self.handle != GJS_VALUE_HANDLE_INVALID {
            unsafe {
                let _ = (self.ctx.runtime.adapter.vtable().value_retain)(self.ctx.raw, self.handle);
            }
        }
        Self {
            ctx: self.ctx.clone(),
            handle: self.handle,
        }
    }
}

impl Drop for JsValue {
    fn drop(&mut self) {
        if self.ctx.alive.get() && self.handle != GJS_VALUE_HANDLE_INVALID {
            unsafe {
                (self.ctx.runtime.adapter.vtable().value_release)(self.ctx.raw, self.handle);
            }
        }
        self.handle = GJS_VALUE_HANDLE_INVALID;
    }
}

impl JsValue {
    #[inline]
    pub fn raw(&self) -> GjsValueHandle {
        self.handle
    }

    pub fn into_raw(mut self) -> GjsValueHandle {
        let h = self.handle;
        self.handle = GJS_VALUE_HANDLE_INVALID;
        h
    }

    pub fn context(&self) -> EngineContext {
        EngineContext {
            inner: self.ctx.clone(),
        }
    }

    pub fn kind(&self) -> GjsValueKind {
        if !self.ctx.alive.get() || self.handle == GJS_VALUE_HANDLE_INVALID {
            return GjsValueKind::Invalid;
        }
        unsafe { (self.ctx.runtime.adapter.vtable().value_typeof)(self.ctx.raw, self.handle) }
    }

    pub fn is_undefined(&self) -> bool {
        self.kind() == GjsValueKind::Undefined
    }

    pub fn is_null(&self) -> bool {
        self.kind() == GjsValueKind::Null
    }

    pub fn is_null_or_undefined(&self) -> bool {
        matches!(self.kind(), GjsValueKind::Undefined | GjsValueKind::Null)
    }

    pub fn is_uint8_array(&self) -> bool {
        self.kind() == GjsValueKind::Uint8Array
    }

    pub fn as_uint8_array(&self) -> EngineResult<Vec<u8>> {
        let ctx = self.context();
        let mut out = GjsOwnedBytes {
            data: std::ptr::null_mut(),
            len: 0,
        };
        let st = unsafe { (ctx.vt().value_get_uint8_array)(ctx.raw(), self.handle, &mut out) };
        ctx.check_status(st, "value_get_uint8_array")?;
        Ok(take_owned_bytes(ctx.vt(), out))
    }

    pub fn instanceof(&self, ctor: &JsValue) -> EngineResult<bool> {
        self.context().instanceof(self, ctor)
    }

    pub fn as_bool(&self) -> EngineResult<bool> {
        let ctx = self.context();
        let mut out = false;
        let st = unsafe { (ctx.vt().value_get_bool)(ctx.raw(), self.handle, &mut out) };
        ctx.check_status(st, "value_get_bool")?;
        Ok(out)
    }

    pub fn as_i32(&self) -> EngineResult<i32> {
        let ctx = self.context();
        let mut out = 0;
        let st = unsafe { (ctx.vt().value_get_i32)(ctx.raw(), self.handle, &mut out) };
        ctx.check_status(st, "value_get_i32")?;
        Ok(out)
    }

    pub fn as_f64(&self) -> EngineResult<f64> {
        let ctx = self.context();
        let mut out = 0.0;
        let st = unsafe { (ctx.vt().value_get_f64)(ctx.raw(), self.handle, &mut out) };
        ctx.check_status(st, "value_get_f64")?;
        Ok(out)
    }

    pub fn as_string(&self) -> EngineResult<String> {
        let ctx = self.context();
        let mut out = GjsOwnedString {
            data: std::ptr::null_mut(),
            len: 0,
        };
        let st = unsafe { (ctx.vt().value_get_string)(ctx.raw(), self.handle, &mut out) };
        ctx.check_status(st, "value_get_string")?;
        Ok(take_owned_string(ctx.vt(), out))
    }

    pub fn to_js_string(&self) -> EngineResult<String> {
        let ctx = self.context();
        let mut out = GjsOwnedString {
            data: std::ptr::null_mut(),
            len: 0,
        };
        let st = unsafe { (ctx.vt().value_to_string)(ctx.raw(), self.handle, &mut out) };
        ctx.check_status(st, "value_to_string")?;
        Ok(take_owned_string(ctx.vt(), out))
    }

    pub fn array_length(&self) -> EngineResult<usize> {
        let ctx = self.context();
        let mut len = 0;
        let st = unsafe { (ctx.vt().array_length)(ctx.raw(), self.handle, &mut len) };
        ctx.check_status(st, "array_length")?;
        Ok(len)
    }

    pub fn array_get(&self, idx: usize) -> EngineResult<JsValue> {
        let ctx = self.context();
        let mut h = GJS_VALUE_HANDLE_INVALID;
        let st = unsafe { (ctx.vt().array_get)(ctx.raw(), self.handle, idx, &mut h) };
        ctx.check_status(st, "array_get")?;
        Ok(ctx.wrap(h))
    }

    pub fn array_set(&self, idx: usize, val: &JsValue) -> EngineResult<()> {
        let ctx = self.context();
        let st = unsafe { (ctx.vt().array_set)(ctx.raw(), self.handle, idx, val.raw()) };
        ctx.check_status(st, "array_set")
    }

    pub fn get_property(&self, key: &str) -> EngineResult<JsValue> {
        self.context().get_property(self, key)
    }

    pub fn set_property(&self, key: &str, val: &JsValue) -> EngineResult<()> {
        self.context().set_property(self, key, val)
    }

    pub fn has_property(&self, key: &str) -> EngineResult<bool> {
        self.context().has_property(self, key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../build/adapters")
            .join(name)
    }

    fn run_smoke_on(so_name: &str) {
        let lib = AdapterLibrary::load(adapter_path(so_name)).expect("load adapter");
        let rt = EngineRuntime::new(lib, 0, true).expect("create runtime");
        let ctx = rt.create_context().expect("create context");

        let glob = ctx.global().expect("global");
        let mul = ctx
            .make_function("mul", |inv| {
                let a = inv.args[0].as_i32()?;
                let b = inv.args[1].as_i32()?;
                inv.ctx.make_i32(a * b)
            })
            .expect("make_function");
        glob.set_property("mul", &mul).expect("set mul");

        let res = ctx.eval_script("mul(6, 7)", "smoke.js").expect("eval");
        assert_eq!(res.as_i32().expect("i32"), 42);

        ctx.set_module_resolver(|_ctx, _ref, spec| {
            if spec == "gi://Demo" {
                ResolvedModuleSpec::Synthetic {
                    canonical_specifier: "gi://Demo".into(),
                    export_names: vec!["default".into()],
                    evaluator: Box::new(|ctx, _| {
                        let o = ctx.make_object()?;
                        let v = ctx.make_i32(99)?;
                        o.set_property("magic", &v)?;
                        Ok(vec![("default".into(), o)])
                    }),
                }
            } else {
                ResolvedModuleSpec::NotFound
            }
        })
        .expect("set_module_resolver");

        ctx.eval_module(
            "import Demo from 'gi://Demo'; globalThis.got = Demo.magic;",
            "file:///test.mjs",
        )
        .expect("eval_module");
        let got = ctx.eval_script("globalThis.got", "check.js").expect("check");
        assert_eq!(got.as_i32().unwrap(), 99);

        // ABI v2: Capabilities
        let info = ctx.info();
        assert_eq!(info.abi_version, GJS_ENGINE_ABI_VERSION);
        assert!(info.has_profiler());
        assert!(info.has_debugger());
        assert!(info.has_typed_arrays());
        assert!(info.has_fast_api());
        assert!(info.has_cdp_inspector());

        // ABI v3: Fast i64 0-arg call (V8 Fast API / SM direct JSNative)
        static FAST_CALLS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        extern "C" fn rust_fast_tick() -> i64 {
            FAST_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
        }
        FAST_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
        let fast_fn = ctx
            .make_fast_i64_0("fastTick", rust_fast_tick)
            .expect("make_fast_i64_0");
        glob.set_property("fastTick", &fast_fn).unwrap();
        let fast_res = ctx
            .eval_script(
                "function runFast() { let last = 0; for (let i = 0; i < 20000; i++) last = fastTick(); return last; } runFast();",
                "fast_rust.js",
            )
            .expect("eval fastTick");
        assert_eq!(fast_res.as_f64().unwrap() as i64, 20000);
        assert_eq!(
            FAST_CALLS.load(std::sync::atomic::Ordering::Relaxed),
            20000
        );

        // ABI v3: Fast bool / i32 / f64 accessors & fast void method
        #[repr(C)]
        struct FastNative {
            flag: bool,
            count: i32,
            ratio: f64,
            pings: i32,
        }
        const FAST_TAG: u64 = 0xFA57_0001;
        let native_box = Box::new(FastNative {
            flag: false,
            count: 10,
            ratio: 1.5,
            pings: 0,
        });
        let raw_native = Box::into_raw(native_box) as *mut c_void;
        unsafe extern "C" fn drop_fast_native(ptr: *mut c_void, _ud: *mut c_void) {
            if !ptr.is_null() {
                drop(Box::from_raw(ptr as *mut FastNative));
            }
        }
        let fast_obj = unsafe {
            ctx.make_native_object(FAST_TAG, raw_native, Some(drop_fast_native), std::ptr::null_mut())
                .expect("make_native_object")
        };
        ctx.define_fast_bool_accessor(
            &fast_obj,
            "flag",
            FAST_TAG,
            Some(|p| unsafe { (*(p as *const FastNative)).flag }),
            Some(|p, v| unsafe { (*(p as *mut FastNative)).flag = v }),
        )
        .expect("define_fast_bool_accessor");
        ctx.define_fast_i32_accessor(
            &fast_obj,
            "count",
            FAST_TAG,
            Some(|p| unsafe { (*(p as *const FastNative)).count }),
            Some(|p, v| unsafe { (*(p as *mut FastNative)).count = v }),
        )
        .expect("define_fast_i32_accessor");
        ctx.define_fast_f64_accessor(
            &fast_obj,
            "ratio",
            FAST_TAG,
            Some(|p| unsafe { (*(p as *const FastNative)).ratio }),
            Some(|p, v| unsafe { (*(p as *mut FastNative)).ratio = v }),
        )
        .expect("define_fast_f64_accessor");
        let ping_fn = ctx
            .make_fast_void_method("ping", FAST_TAG, |p| unsafe {
                (*(p as *mut FastNative)).pings += 1;
            })
            .expect("make_fast_void_method");
        fast_obj.set_property("ping", &ping_fn).unwrap();
        glob.set_property("fastObj", &fast_obj).unwrap();

        let fast_prop_res = ctx
            .eval_script(
                "fastObj.flag = true; fastObj.count = fastObj.count + 32; fastObj.ratio = fastObj.ratio * 2.0; \
                 for (let i = 0; i < 1000; i++) fastObj.ping(); \
                 fastObj.flag && fastObj.count === 42 && Math.abs(fastObj.ratio - 3.0) < 1e-9;",
                "fast_props.js",
            )
            .expect("eval fast props");
        assert!(fast_prop_res.as_bool().unwrap());
        assert_eq!(unsafe { (*(raw_native as *const FastNative)).pings }, 1000);

        // ABI v3: CDP Inspector dispatch
        let cdp_rt = ctx
            .inspector_cdp_dispatch(r#"{"id":1,"method":"Runtime.enable"}"#)
            .expect("cdp Runtime.enable");
        assert!(cdp_rt.contains("\"id\":1"));
        let cdp_dbg = ctx
            .inspector_cdp_dispatch(r#"{"id":2,"method":"Debugger.enable"}"#)
            .expect("cdp Debugger.enable");
        assert!(cdp_dbg.contains("\"id\":2"));
        assert!(cdp_dbg.contains("debuggerId"));
        let cdp_eval = ctx
            .inspector_cdp_dispatch(
                r#"{"id":3,"method":"Runtime.evaluate","params":{"expression":"6 * 7"}}"#,
            )
            .expect("cdp Runtime.evaluate");
        assert!(cdp_eval.contains("\"id\":3"));
        assert!(cdp_eval.contains("42"));
        let cdp_gc = ctx
            .inspector_cdp_dispatch(r#"{"id":4,"method":"HeapProfiler.collectGarbage"}"#)
            .expect("cdp collectGarbage");
        assert!(cdp_gc.contains("\"id\":4"));

        drop(fast_prop_res);
        drop(ping_fn);
        drop(fast_obj);
        drop(fast_res);
        drop(fast_fn);

        // ABI v2: Uint8Array round-trip
        let payload = vec![0u8, 1, 42, 128, 255];
        let u8_val = ctx.make_uint8_array(&payload).expect("make_uint8_array");
        assert_eq!(u8_val.kind(), GjsValueKind::Uint8Array);
        assert!(u8_val.is_uint8_array());
        assert_eq!(u8_val.as_uint8_array().expect("as_uint8_array"), payload);

        // ABI v2: instanceof
        ctx.eval_script(
            "globalThis._B = class {}; globalThis._S = class extends _B {}; globalThis._i = new _S();",
            "inst.js",
        )
        .expect("eval instanceof setup");
        let g = ctx.global().unwrap();
        let b = g.get_property("_B").unwrap();
        let s = g.get_property("_S").unwrap();
        let inst = g.get_property("_i").unwrap();
        assert!(inst.instanceof(&s).expect("inst instanceof S"));
        assert!(inst.instanceof(&b).expect("inst instanceof B"));
        assert!(!ctx.make_object().unwrap().instanceof(&b).unwrap());

        // ABI v2: CPU profiler JSON
        rt.profiler_start("rust-abi-test").expect("profiler_start");
        ctx.eval_script(
            "function spin(){ let x = 0; for (let i = 0; i < 50000; i++) x += i; return x; } spin();",
            "spin.js",
        )
        .expect("spin");
        let prof_json = rt.profiler_stop().expect("profiler_stop");
        assert!(prof_json.contains("\"nodes\""));
        assert!(prof_json.contains("\"startTime\""));
        assert!(prof_json.contains("\"endTime\""));
        assert!(prof_json.contains("\"samples\""));

        // ABI v2: Debugger eval_inspect & get_stack
        let inspect = ctx
            .debugger_eval_inspect("({ ok: true, n: 7 })")
            .expect("debugger_eval_inspect");
        assert!(inspect.contains("\"type\":\"object\""));
        assert!(inspect.contains("\"ok\""));

        let stack_fn = ctx
            .make_function("rustCaptureStack", |inv| {
                let s = inv.ctx.debugger_get_stack()?;
                inv.ctx.make_string(&s)
            })
            .expect("make stack_fn");
        g.set_property("rustCaptureStack", &stack_fn).unwrap();
        let stack_res = ctx
            .eval_script("function alpha(){ return rustCaptureStack(); } alpha();", "st.js")
            .expect("eval stack");
        let stack_json = stack_res.as_string().unwrap();
        assert!(stack_json.contains("\"frames\""));
        assert!(stack_json.contains("alpha"));

        drop(stack_res);
        drop(stack_fn);
        drop(inst);
        drop(s);
        drop(b);
        drop(g);
        drop(u8_val);
        drop(got);
        drop(res);
        drop(mul);
        drop(glob);
        let stats = rt.memory_stats().expect("memory_stats");
        assert_eq!(stats.live_handles, 0);
    }

    #[test]
    fn rust_abi_v8_smoke() {
        run_smoke_on("libgjs_adapter_v8.so");
    }

    #[test]
    fn rust_abi_spidermonkey_smoke() {
        run_smoke_on("libgjs_adapter_spidermonkey.so");
    }

    #[test]
    fn rust_abi_unhandled_rejection_v8() {
        run_unhandled_rejection_on("libgjs_adapter_v8.so");
    }

    #[test]
    fn rust_abi_unhandled_rejection_spidermonkey() {
        run_unhandled_rejection_on("libgjs_adapter_spidermonkey.so");
    }

    fn run_unhandled_rejection_on(so_name: &str) {
        let lib = AdapterLibrary::load(adapter_path(so_name)).expect("load adapter");
        let rt = EngineRuntime::new(lib, 0, true).expect("create runtime");
        let ctx = rt.create_context().expect("create context");

        let seen: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let seen_cb = seen.clone();
        ctx.set_unhandled_rejection_handler(move |reason, stack| {
            seen_cb.borrow_mut().push((reason.to_string(), stack.to_string()));
        })
        .expect("set_unhandled_rejection_handler");

        // 1. Handled rejection (both immediate .catch and async try/catch) must NOT fire
        ctx.eval_script(
            "const p = Promise.reject(new Error('handled-rust'));\n\
             p.catch(() => {});\n\
             (async () => {\n\
               await Promise.resolve('ok');\n\
               const r = new Promise((_, rej) => rej('caught-in-async'));\n\
               try { await r; } catch (_) {}\n\
             })();",
            "handled_rust.js",
        )
        .expect("eval handled");
        ctx.drain_microtasks().expect("drain handled");
        assert!(
            seen.borrow().is_empty(),
            "handled rejection must not fire callback, got: {:?}",
            seen.borrow()
        );

        // 2. Unhandled rejection must fire exactly once with reason & stack
        ctx.eval_script(
            "(async () => {\n\
               await Promise.resolve('step1');\n\
               await Promise.reject(new Error('boom-unhandled-rust'));\n\
             })().then(() => {}).catch();",
            "unhandled_rust.js",
        )
        .expect("eval unhandled");
        ctx.drain_microtasks().expect("drain unhandled");
        {
            let records = seen.borrow();
            assert_eq!(
                records.len(),
                1,
                "unhandled rejection must fire exactly once, got: {:?}",
                *records
            );
            assert!(
                records[0].0.contains("boom-unhandled-rust"),
                "unexpected reason: {}",
                records[0].0
            );
            assert!(
                !records[0].1.is_empty(),
                "expected non-empty stack trace for Error rejection"
            );
        }

        // 3. Subsequent drain_microtasks must NOT fire again
        ctx.drain_microtasks().expect("second drain");
        assert_eq!(seen.borrow().len(), 1);

        let stats = rt.memory_stats().expect("memory_stats");
        assert_eq!(stats.live_handles, 0);
    }

    #[test]
    fn rust_abi_cross_engine_handle_rejected() {
        let v8 = AdapterLibrary::load(adapter_path("libgjs_adapter_v8.so")).unwrap();
        let sm = AdapterLibrary::load(adapter_path("libgjs_adapter_spidermonkey.so")).unwrap();
        let rt_v8 = EngineRuntime::new(v8, 0, false).unwrap();
        let rt_sm = EngineRuntime::new(sm, 0, false).unwrap();
        let ctx_v8 = rt_v8.create_context().unwrap();
        let ctx_sm = rt_sm.create_context().unwrap();

        let v8_val = ctx_v8.make_i32(123).unwrap();
        let err = ctx_sm
            .get_property(&ctx_sm.global().unwrap(), "x")
            .and_then(|_| ctx_sm.set_property(&ctx_sm.global().unwrap(), "x", &v8_val));
        assert!(matches!(err, Err(EngineError::CrossEngine(_))));
    }
}
