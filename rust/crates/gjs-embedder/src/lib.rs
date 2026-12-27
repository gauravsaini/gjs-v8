//! C/C++ Embedder shared library (`libgjs_v8_embed.so`) matching `engine/include/gjs_v8_embed.h`.
//!
//! Enables C and C++ hosts (e.g. GNOME Shell) to instantiate isolated GJS-V8 contexts,
//! register and evaluate scripts and ES modules, define globals, collect CPU profiles
//! (`.syscap` / `.json`), inspect stack traces and memory reports, trigger GC, and query
//! diagnostics across selectable engine backends (`"v8"`, `"spidermonkey"`, `"gjs-legacy"`).

use gjs_engine_abi::raw::GjsMemoryStats;
use gjs_runtime::resolver::{normalize_path, path_to_file_uri};
use gjs_runtime::{read_proc_rss_kb, GjsRuntimeManager, RuntimeOptions, SelectedEngine};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::ptr;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ModuleSourceLocation {
    Resource(String),
    FilePath(PathBuf),
}

struct RegisteredModule {
    canonical_uri: String,
    source: String,
}

/// Opaque embedder context handle owned by the C/C++ caller.
pub struct GjsV8Context {
    manager: GjsRuntimeManager,
    registered_modules: HashMap<String, RegisteredModule>,
    profiler_active: bool,
}

/// Pure function: parse a `resource://`, `file://`, or filesystem path into a canonical URI
/// and typed source location without performing I/O.
fn parse_module_uri(uri: &str) -> Result<(String, ModuleSourceLocation), String> {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return Err("module URI/path must not be empty".to_string());
    }
    if let Some(res_raw) = trimmed.strip_prefix("resource://") {
        let norm = normalize_path(Path::new(res_raw));
        let mut res_path = norm.to_string_lossy().into_owned();
        if !res_path.starts_with('/') {
            res_path.insert(0, '/');
        }
        return Ok((
            format!("resource://{res_path}"),
            ModuleSourceLocation::Resource(res_path),
        ));
    }
    if let Some(file_raw) = trimmed.strip_prefix("file://") {
        let norm = normalize_path(Path::new(file_raw));
        let canon = path_to_file_uri(&norm);
        return Ok((canon, ModuleSourceLocation::FilePath(norm)));
    }
    let norm = normalize_path(Path::new(trimmed));
    let canon = path_to_file_uri(&norm);
    Ok((canon, ModuleSourceLocation::FilePath(norm)))
}

/// Pure function: decide whether profiler output should be written as raw JSON vs `.syscap`.
fn is_json_output_path(path: &str) -> bool {
    let trimmed = path.trim();
    trimmed.len() >= 5 && trimmed[trimmed.len() - 5..].eq_ignore_ascii_case(".json")
}

/// Pure function: format a structured GJS memory report string.
fn format_memory_report(
    where_label: &str,
    engine_name: &str,
    engine_version: &str,
    rss_kb: u64,
    stats: &GjsMemoryStats,
    loaded_namespaces: &[String],
    registered_modules: usize,
) -> String {
    let label = if where_label.trim().is_empty() {
        "(unspecified)"
    } else {
        where_label.trim()
    };
    format!(
        "GJS-V8 Memory Report ({label}):\n\
         \x20 engine: {engine_name} {engine_version}\n\
         \x20 rss_kb: {rss_kb}\n\
         \x20 used_heap_bytes: {}\n\
         \x20 total_heap_bytes: {}\n\
         \x20 external_bytes: {}\n\
         \x20 gc_count: {}\n\
         \x20 live_handles: {}\n\
         \x20 live_native_objects: {}\n\
         \x20 registered_modules: {registered_modules}\n\
         \x20 loaded_gi_namespaces: [{}]",
        stats.used_heap_bytes,
        stats.total_heap_bytes,
        stats.external_bytes,
        stats.gc_count,
        stats.live_handles,
        stats.live_native_objects,
        loaded_namespaces.join(", "),
    )
}

fn load_uri_source(uri: &str) -> Result<(String, String), String> {
    let (canonical_uri, location) = parse_module_uri(uri)?;
    match location {
        ModuleSourceLocation::Resource(res_path) => {
            let source = gjs_gi::lookup_gresource_utf8(&res_path)?;
            Ok((canonical_uri, source))
        }
        ModuleSourceLocation::FilePath(path) => {
            let abs = std::fs::canonicalize(&path).unwrap_or(path);
            let source = std::fs::read_to_string(&abs)
                .map_err(|e| format!("Failed to read '{}': {e}", abs.display()))?;
            Ok((path_to_file_uri(&abs), source))
        }
    }
}

unsafe fn set_out_err(out_err: *mut *mut c_char, msg: &str) {
    if out_err.is_null() {
        return;
    }
    let sanitized = msg.replace('\0', " ");
    let cstr = CString::new(sanitized).unwrap_or_else(|_| CString::new("unknown error").unwrap());
    *out_err = cstr.into_raw();
}

unsafe fn clear_out_err(out_err: *mut *mut c_char) {
    if !out_err.is_null() {
        *out_err = ptr::null_mut();
    }
}

fn set_string_array_on_context(
    ctx_ref: &GjsV8Context,
    array_name: &str,
    values: &[&str],
) -> Result<(), String> {
    let eng_ctx = ctx_ref.manager.context();
    let arr = eng_ctx
        .make_array(values.len())
        .map_err(|e| format!("failed to allocate JS array: {e}"))?;
    for (i, s) in values.iter().enumerate() {
        let js_s = eng_ctx
            .make_string(s)
            .map_err(|e| format!("failed to allocate JS string: {e}"))?;
        arr.array_set(i, &js_s)
            .map_err(|e| format!("failed to populate JS array element {i}: {e}"))?;
    }
    let global = eng_ctx
        .global()
        .map_err(|e| format!("failed to access global object: {e}"))?;
    global
        .set_property(array_name, &arr)
        .map_err(|e| format!("failed to set globalThis.{array_name}: {e}"))?;
    if array_name == "ARGV" {
        if let Ok(imports) = global.get_property("imports") {
            if let Ok(sys) = imports.get_property("system") {
                let _ = sys.set_property("programArgs", &arr);
            }
        }
    }
    Ok(())
}

/// Create a new GJS-V8 runtime context for `engine_name` (`NULL` = default,
/// `"v8"`, `"spidermonkey"`, or `"gjs-legacy"`). Returns `NULL` on failure.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_new(engine_name: *const c_char) -> *mut GjsV8Context {
    gjs_v8_context_new_with_options(engine_name, ptr::null(), 0, ptr::null())
}

/// Create a new GJS-V8 runtime context with explicit search paths and program name.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_new_with_options(
    engine_name: *const c_char,
    search_paths: *const *const c_char,
    n_search_paths: usize,
    program_name: *const c_char,
) -> *mut GjsV8Context {
    let result = catch_unwind(|| {
        let cli_override = if engine_name.is_null() {
            None
        } else {
            let s = CStr::from_ptr(engine_name).to_str().ok()?;
            if s.trim().is_empty() {
                None
            } else {
                Some(s)
            }
        };

        let mut paths: Vec<PathBuf> = Vec::new();
        if !search_paths.is_null() && n_search_paths > 0 {
            let slice = std::slice::from_raw_parts(search_paths, n_search_paths);
            for &p in slice {
                if !p.is_null() {
                    if let Ok(s) = CStr::from_ptr(p).to_str() {
                        if !s.is_empty() {
                            paths.push(PathBuf::from(s));
                        }
                    }
                }
            }
        }

        let prog = if !program_name.is_null() {
            CStr::from_ptr(program_name)
                .to_str()
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or("gjs-v8-embed")
                .to_string()
        } else {
            "gjs-v8-embed".to_string()
        };

        let engine = SelectedEngine::resolve_selection(cli_override).ok()?;
        let opts = RuntimeOptions {
            engine,
            search_paths: paths,
            program_name: prog,
            ..RuntimeOptions::default()
        };
        let manager = GjsRuntimeManager::new(opts).ok()?;
        Some(Box::into_raw(Box::new(GjsV8Context {
            manager,
            registered_modules: HashMap::new(),
            profiler_active: false,
        })))
    });

    match result {
        Ok(Some(ptr)) => ptr,
        _ => ptr::null_mut(),
    }
}

/// Load and evaluate a JS script or `.mjs` module from disk or URI (`file://`, `resource://`).
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_eval_file(
    ctx: *mut GjsV8Context,
    path: *const c_char,
    out_err: *mut *mut c_char,
) -> bool {
    clear_out_err(out_err);
    if ctx.is_null() {
        set_out_err(out_err, "gjs_v8_context_eval_file: ctx is NULL");
        return false;
    }
    if path.is_null() {
        set_out_err(out_err, "gjs_v8_context_eval_file: path is NULL");
        return false;
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &*ctx;
        let path_str = match CStr::from_ptr(path).to_str() {
            Ok(s) => s,
            Err(e) => {
                set_out_err(
                    out_err,
                    &format!("gjs_v8_context_eval_file: invalid UTF-8 path: {e}"),
                );
                return false;
            }
        };
        if path_str.starts_with("resource://") || path_str.starts_with("file://") {
            let (canonical_uri, source) = match load_uri_source(path_str) {
                Ok(v) => v,
                Err(e) => {
                    set_out_err(out_err, &e);
                    return false;
                }
            };
            let res = if canonical_uri.ends_with(".mjs") {
                ctx_ref
                    .manager
                    .context()
                    .eval_module(&source, &canonical_uri)
                    .map(|_| {
                        let _ = ctx_ref.manager.context().drain_microtasks();
                    })
            } else {
                ctx_ref.manager.eval_script(&source, &canonical_uri)
            };
            return match res {
                Ok(()) => true,
                Err(e) => {
                    set_out_err(out_err, &e.to_string());
                    false
                }
            };
        }
        match ctx_ref.manager.eval_file(Path::new(path_str), false) {
            Ok(()) => true,
            Err(e) => {
                set_out_err(out_err, &e.to_string());
                false
            }
        }
    }));

    match result {
        Ok(ok) => ok,
        Err(_) => {
            set_out_err(out_err, "gjs_v8_context_eval_file: internal panic");
            false
        }
    }
}

/// Update `globalThis.ARGV` and `imports.system.programArgs`.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_set_argv(
    ctx: *mut GjsV8Context,
    argv: *const *const c_char,
    argc: usize,
) -> bool {
    gjs_v8_context_define_string_array(
        ctx,
        c"ARGV".as_ptr(),
        argv,
        argc,
        ptr::null_mut(),
    )
}

/// Define a global string array `globalThis[array_name]` directly in the JS context.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_define_string_array(
    ctx: *mut GjsV8Context,
    array_name: *const c_char,
    values: *const *const c_char,
    n_values: usize,
    out_err: *mut *mut c_char,
) -> bool {
    clear_out_err(out_err);
    if ctx.is_null() {
        set_out_err(out_err, "gjs_v8_context_define_string_array: ctx is NULL");
        return false;
    }
    if array_name.is_null() {
        set_out_err(
            out_err,
            "gjs_v8_context_define_string_array: array_name is NULL",
        );
        return false;
    }
    if values.is_null() && n_values > 0 {
        set_out_err(
            out_err,
            "gjs_v8_context_define_string_array: values is NULL with non-zero length",
        );
        return false;
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &*ctx;
        let name_str = match CStr::from_ptr(array_name).to_str() {
            Ok(s) if !s.is_empty() => s,
            Ok(_) => {
                set_out_err(
                    out_err,
                    "gjs_v8_context_define_string_array: array_name is empty",
                );
                return false;
            }
            Err(e) => {
                set_out_err(
                    out_err,
                    &format!("gjs_v8_context_define_string_array: invalid UTF-8 name: {e}"),
                );
                return false;
            }
        };

        let mut rust_vals: Vec<&str> = Vec::with_capacity(n_values);
        if n_values > 0 {
            let slice = std::slice::from_raw_parts(values, n_values);
            for &p in slice {
                let s = if p.is_null() {
                    ""
                } else {
                    CStr::from_ptr(p).to_str().unwrap_or("")
                };
                rust_vals.push(s);
            }
        }

        match set_string_array_on_context(ctx_ref, name_str, &rust_vals) {
            Ok(()) => true,
            Err(e) => {
                set_out_err(out_err, &e);
                false
            }
        }
    }));

    match result {
        Ok(ok) => ok,
        Err(_) => {
            set_out_err(
                out_err,
                "gjs_v8_context_define_string_array: internal panic",
            );
            false
        }
    }
}

/// Return a newly allocated UTF-8 engine version string (free with `gjs_v8_free_str`).
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_engine_version(ctx: *mut GjsV8Context) -> *mut c_char {
    if ctx.is_null() {
        return ptr::null_mut();
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &*ctx;
        let info = ctx_ref.manager.info();
        let ver = format!("{} {}", info.engine_name, info.engine_version).replace('\0', " ");
        CString::new(ver).ok().map(CString::into_raw)
    }));
    match result {
        Ok(Some(p)) => p,
        _ => ptr::null_mut(),
    }
}

/// Evaluate a JavaScript script string in `ctx`. Returns `true` on success; on error
/// writes a newly allocated error string to `*out_err` (free with `gjs_v8_free_str`).
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_eval(
    ctx: *mut GjsV8Context,
    script: *const c_char,
    len: usize,
    filename: *const c_char,
    out_err: *mut *mut c_char,
) -> bool {
    clear_out_err(out_err);
    if ctx.is_null() {
        set_out_err(out_err, "gjs_v8_context_eval: ctx is NULL");
        return false;
    }
    if script.is_null() && len > 0 {
        set_out_err(
            out_err,
            "gjs_v8_context_eval: script is NULL with non-zero length",
        );
        return false;
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &*ctx;
        let bytes = if len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(script as *const u8, len)
        };
        let source = match std::str::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => {
                set_out_err(out_err, &format!("gjs_v8_context_eval: invalid UTF-8: {e}"));
                return false;
            }
        };
        let fname = if filename.is_null() {
            "<embed>"
        } else {
            CStr::from_ptr(filename).to_str().unwrap_or("<embed>")
        };
        match ctx_ref.manager.eval_script(source, fname) {
            Ok(()) => true,
            Err(e) => {
                set_out_err(out_err, &e.to_string());
                false
            }
        }
    }));

    match result {
        Ok(ok) => ok,
        Err(_) => {
            set_out_err(out_err, "gjs_v8_context_eval: internal panic");
            false
        }
    }
}

/// Load and evaluate an ES module at `path` (supports disk paths, `file://`, and `resource://`).
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_eval_module_file(
    ctx: *mut GjsV8Context,
    path: *const c_char,
    out_err: *mut *mut c_char,
) -> bool {
    clear_out_err(out_err);
    if ctx.is_null() {
        set_out_err(out_err, "gjs_v8_context_eval_module_file: ctx is NULL");
        return false;
    }
    if path.is_null() {
        set_out_err(out_err, "gjs_v8_context_eval_module_file: path is NULL");
        return false;
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &*ctx;
        let path_str = match CStr::from_ptr(path).to_str() {
            Ok(s) => s,
            Err(e) => {
                set_out_err(
                    out_err,
                    &format!("gjs_v8_context_eval_module_file: invalid UTF-8 path: {e}"),
                );
                return false;
            }
        };
        if path_str.starts_with("resource://") || path_str.starts_with("file://") {
            let (canonical_uri, source) = match load_uri_source(path_str) {
                Ok(v) => v,
                Err(e) => {
                    set_out_err(out_err, &e);
                    return false;
                }
            };
            return match ctx_ref
                .manager
                .context()
                .eval_module(&source, &canonical_uri)
            {
                Ok(_) => {
                    let _ = ctx_ref.manager.context().drain_microtasks();
                    true
                }
                Err(e) => {
                    set_out_err(out_err, &e.to_string());
                    false
                }
            };
        }
        match ctx_ref.manager.eval_file(Path::new(path_str), true) {
            Ok(()) => true,
            Err(e) => {
                set_out_err(out_err, &e.to_string());
                false
            }
        }
    }));

    match result {
        Ok(ok) => ok,
        Err(_) => {
            set_out_err(out_err, "gjs_v8_context_eval_module_file: internal panic");
            false
        }
    }
}

/// Register an ES module under `identifier` backed by `uri` (`file://`, `resource://`, or path).
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_register_module(
    ctx: *mut GjsV8Context,
    identifier: *const c_char,
    uri: *const c_char,
    out_err: *mut *mut c_char,
) -> bool {
    clear_out_err(out_err);
    if ctx.is_null() {
        set_out_err(out_err, "gjs_v8_context_register_module: ctx is NULL");
        return false;
    }
    if identifier.is_null() || uri.is_null() {
        set_out_err(
            out_err,
            "gjs_v8_context_register_module: identifier or uri is NULL",
        );
        return false;
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &mut *ctx;
        let id_str = match CStr::from_ptr(identifier).to_str() {
            Ok(s) if !s.is_empty() => s,
            Ok(_) => {
                set_out_err(
                    out_err,
                    "gjs_v8_context_register_module: identifier is empty",
                );
                return false;
            }
            Err(e) => {
                set_out_err(
                    out_err,
                    &format!("gjs_v8_context_register_module: invalid UTF-8 identifier: {e}"),
                );
                return false;
            }
        };
        let uri_str = match CStr::from_ptr(uri).to_str() {
            Ok(s) if !s.is_empty() => s,
            Ok(_) => {
                set_out_err(out_err, "gjs_v8_context_register_module: uri is empty");
                return false;
            }
            Err(e) => {
                set_out_err(
                    out_err,
                    &format!("gjs_v8_context_register_module: invalid UTF-8 uri: {e}"),
                );
                return false;
            }
        };

        if ctx_ref.registered_modules.contains_key(id_str) {
            set_out_err(
                out_err,
                &format!("Module '{id_str}' is already registered"),
            );
            return false;
        }

        let (canonical_uri, source) = match load_uri_source(uri_str) {
            Ok(v) => v,
            Err(e) => {
                set_out_err(out_err, &e);
                return false;
            }
        };

        ctx_ref.registered_modules.insert(
            id_str.to_string(),
            RegisteredModule {
                canonical_uri,
                source,
            },
        );
        true
    }));

    match result {
        Ok(ok) => ok,
        Err(_) => {
            set_out_err(out_err, "gjs_v8_context_register_module: internal panic");
            false
        }
    }
}

/// Evaluate an ES module previously registered via `gjs_v8_context_register_module`.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_eval_module(
    ctx: *mut GjsV8Context,
    identifier: *const c_char,
    out_err: *mut *mut c_char,
) -> bool {
    clear_out_err(out_err);
    if ctx.is_null() {
        set_out_err(out_err, "gjs_v8_context_eval_module: ctx is NULL");
        return false;
    }
    if identifier.is_null() {
        set_out_err(out_err, "gjs_v8_context_eval_module: identifier is NULL");
        return false;
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &*ctx;
        let id_str = match CStr::from_ptr(identifier).to_str() {
            Ok(s) if !s.is_empty() => s,
            Ok(_) => {
                set_out_err(out_err, "gjs_v8_context_eval_module: identifier is empty");
                return false;
            }
            Err(e) => {
                set_out_err(
                    out_err,
                    &format!("gjs_v8_context_eval_module: invalid UTF-8 identifier: {e}"),
                );
                return false;
            }
        };

        let Some(reg) = ctx_ref.registered_modules.get(id_str) else {
            set_out_err(out_err, &format!("Module '{id_str}' is not registered"));
            return false;
        };
        let canonical_uri = reg.canonical_uri.clone();
        let source = reg.source.clone();

        match ctx_ref
            .manager
            .context()
            .eval_module(&source, &canonical_uri)
        {
            Ok(_) => {
                let _ = ctx_ref.manager.context().drain_microtasks();
                true
            }
            Err(e) => {
                set_out_err(out_err, &e.to_string());
                false
            }
        }
    }));

    match result {
        Ok(ok) => ok,
        Err(_) => {
            set_out_err(out_err, "gjs_v8_context_eval_module: internal panic");
            false
        }
    }
}

/// Return a newly allocated UTF-8 stack trace string for `ctx`.
/// Caller must free the returned string with `gjs_v8_free_str`.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_get_stack_trace(ctx: *mut GjsV8Context) -> *mut c_char {
    if ctx.is_null() {
        return ptr::null_mut();
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &*ctx;
        let stack = ctx_ref.manager.get_stack_trace().replace('\0', " ");
        CString::new(stack).ok().map(CString::into_raw)
    }));
    match result {
        Ok(Some(p)) => p,
        _ => ptr::null_mut(),
    }
}

/// Return a newly allocated UTF-8 memory report string for `ctx`.
/// Caller must free the returned string with `gjs_v8_free_str`.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_memory_report(
    ctx: *mut GjsV8Context,
    where_label: *const c_char,
) -> *mut c_char {
    if ctx.is_null() {
        return ptr::null_mut();
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &*ctx;
        let label = if where_label.is_null() {
            ""
        } else {
            CStr::from_ptr(where_label).to_str().unwrap_or("")
        };
        let info = ctx_ref.manager.info();
        let stats = ctx_ref.manager.runtime().memory_stats().unwrap_or_default();
        let rss_kb = read_proc_rss_kb().unwrap_or(0);
        let namespaces = ctx_ref.manager.gi().loaded_namespaces();
        let report = format_memory_report(
            label,
            &info.engine_name,
            &info.engine_version,
            rss_kb,
            &stats,
            &namespaces,
            ctx_ref.registered_modules.len(),
        )
        .replace('\0', " ");
        CString::new(report).ok().map(CString::into_raw)
    }));
    match result {
        Ok(Some(p)) => p,
        _ => ptr::null_mut(),
    }
}

/// Start the CPU profiler on `ctx`.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_profiler_start(
    ctx: *mut GjsV8Context,
    title: *const c_char,
    out_err: *mut *mut c_char,
) -> bool {
    clear_out_err(out_err);
    if ctx.is_null() {
        set_out_err(out_err, "gjs_v8_context_profiler_start: ctx is NULL");
        return false;
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &mut *ctx;
        if ctx_ref.profiler_active {
            return true;
        }
        let title_str = if title.is_null() {
            "gjs-v8-profile"
        } else {
            match CStr::from_ptr(title).to_str() {
                Ok(s) if !s.trim().is_empty() => s,
                _ => "gjs-v8-profile",
            }
        };
        match ctx_ref.manager.profiler_start(title_str) {
            Ok(()) => {
                ctx_ref.profiler_active = true;
                true
            }
            Err(e) => {
                set_out_err(out_err, &e.to_string());
                false
            }
        }
    }));

    match result {
        Ok(ok) => ok,
        Err(_) => {
            set_out_err(out_err, "gjs_v8_context_profiler_start: internal panic");
            false
        }
    }
}

/// Stop the CPU profiler on `ctx` and write `.syscap` (default) or `.json` to `output_path`.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_profiler_stop_to_file(
    ctx: *mut GjsV8Context,
    output_path: *const c_char,
    out_err: *mut *mut c_char,
) -> bool {
    clear_out_err(out_err);
    if ctx.is_null() {
        set_out_err(
            out_err,
            "gjs_v8_context_profiler_stop_to_file: ctx is NULL",
        );
        return false;
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &mut *ctx;
        if !ctx_ref.profiler_active {
            set_out_err(
                out_err,
                "gjs_v8_context_profiler_stop_to_file: profiler is not active",
            );
            return false;
        }
        ctx_ref.profiler_active = false;

        let prof_json = match ctx_ref.manager.profiler_stop() {
            Ok(j) => j,
            Err(e) => {
                set_out_err(out_err, &e.to_string());
                return false;
            }
        };

        if output_path.is_null() {
            return true;
        }
        let path_str = match CStr::from_ptr(output_path).to_str() {
            Ok(s) => s.trim(),
            Err(e) => {
                set_out_err(
                    out_err,
                    &format!("gjs_v8_context_profiler_stop_to_file: invalid UTF-8 path: {e}"),
                );
                return false;
            }
        };
        if path_str.is_empty() {
            return true;
        }

        if is_json_output_path(path_str) {
            match std::fs::write(path_str, prof_json.as_bytes()) {
                Ok(()) => true,
                Err(e) => {
                    set_out_err(
                        out_err,
                        &format!("Failed to write profile JSON '{path_str}': {e}"),
                    );
                    false
                }
            }
        } else {
            match gjs_sysprof::write_profile_json_to_syscap(&prof_json, Path::new(path_str)) {
                Ok(_) => true,
                Err(e) => {
                    set_out_err(out_err, &e);
                    false
                }
            }
        }
    }));

    match result {
        Ok(ok) => ok,
        Err(_) => {
            set_out_err(
                out_err,
                "gjs_v8_context_profiler_stop_to_file: internal panic",
            );
            false
        }
    }
}

/// Trigger a full garbage collection cycle in `ctx`.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_gc(ctx: *mut GjsV8Context) {
    if ctx.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &*ctx;
        let _ = ctx_ref.manager.runtime().gc(true);
    }));
}

/// Return a newly allocated diagnostics report string for `ctx`.
/// Caller must free the returned string with `gjs_v8_free_str`.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_diagnostics(ctx: *mut GjsV8Context) -> *mut c_char {
    if ctx.is_null() {
        return ptr::null_mut();
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx_ref = &*ctx;
        let report = ctx_ref.manager.diagnostics_report().replace('\0', " ");
        CString::new(report).ok().map(CString::into_raw)
    }));
    match result {
        Ok(Some(p)) => p,
        _ => ptr::null_mut(),
    }
}

/// Free a string returned by `gjs_v8_context_*` APIs (`out_err` or diagnostics).
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_free_str(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s));
    }
}

/// Destroy `ctx` and release its JS engine runtime and resources.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_destroy(ctx: *mut GjsV8Context) {
    if !ctx.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(Box::from_raw(ctx));
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_module_uris_purely() {
        let (canon, loc) =
            parse_module_uri("resource:///org/gnome/shell/ui/init.js").expect("resource uri");
        assert_eq!(canon, "resource:///org/gnome/shell/ui/init.js");
        assert_eq!(
            loc,
            ModuleSourceLocation::Resource("/org/gnome/shell/ui/init.js".to_string())
        );

        let (canon_f, loc_f) = parse_module_uri("file:///tmp/a/../b.mjs").expect("file uri");
        assert_eq!(canon_f, "file:///tmp/b.mjs");
        assert_eq!(loc_f, ModuleSourceLocation::FilePath(PathBuf::from("/tmp/b.mjs")));

        assert!(parse_module_uri("   ").is_err());
    }

    #[test]
    fn detects_json_vs_syscap_output_purely() {
        assert!(is_json_output_path("/tmp/out.json"));
        assert!(is_json_output_path("/tmp/OUT.JSON"));
        assert!(!is_json_output_path("/tmp/out.syscap"));
        assert!(!is_json_output_path("/tmp/json"));
    }

    #[test]
    fn formats_memory_report_purely() {
        let stats = GjsMemoryStats {
            used_heap_bytes: 1024,
            total_heap_bytes: 4096,
            external_bytes: 512,
            gc_count: 3,
            live_handles: 2,
            live_native_objects: 5,
        };
        let rep = format_memory_report(
            "checkpoint-1",
            "V8",
            "11.3",
            2048,
            &stats,
            &["GLib".to_string(), "Gio".to_string()],
            4,
        );
        assert!(rep.contains("checkpoint-1"));
        assert!(rep.contains("V8 11.3"));
        assert!(rep.contains("used_heap_bytes: 1024"));
        assert!(rep.contains("registered_modules: 4"));
        assert!(rep.contains("loaded_gi_namespaces: [GLib, Gio]"));
    }
}
