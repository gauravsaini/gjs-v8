//! C/C++ Embedder shared library (`libgjs_v8_embed.so`) matching `engine/include/gjs_v8_embed.h`.
//!
//! Enables C and C++ hosts (e.g. GNOME Shell) to instantiate isolated GJS-V8 contexts,
//! evaluate scripts and ES modules, trigger GC, and query diagnostics across selectable
//! engine backends (`"v8"`, `"spidermonkey"`, `"gjs-legacy"`).

use gjs_runtime::{GjsRuntimeManager, RuntimeOptions, SelectedEngine};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::ptr;

/// Opaque embedder context handle owned by the C/C++ caller.
pub struct GjsV8Context {
    manager: GjsRuntimeManager,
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

/// Create a new GJS-V8 runtime context for `engine_name` (`NULL` = default,
/// `"v8"`, `"spidermonkey"`, or `"gjs-legacy"`). Returns `NULL` on failure.
#[no_mangle]
pub unsafe extern "C" fn gjs_v8_context_new(engine_name: *const c_char) -> *mut GjsV8Context {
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

        let engine = SelectedEngine::resolve_selection(cli_override).ok()?;
        let opts = RuntimeOptions {
            engine,
            program_name: "gjs-v8-embed".into(),
            ..RuntimeOptions::default()
        };
        let manager = GjsRuntimeManager::new(opts).ok()?;
        Some(Box::into_raw(Box::new(GjsV8Context { manager })))
    });

    match result {
        Ok(Some(ptr)) => ptr,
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
        set_out_err(out_err, "gjs_v8_context_eval: script is NULL with non-zero length");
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

/// Load and evaluate an ES module file at `path`. Returns `true` on success; on error
/// writes a newly allocated error string to `*out_err` (free with `gjs_v8_free_str`).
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
