//! Engine-neutral GObject Introspection, GObject, and GLib integration (M2 + M3).
//!
//! Communicates exclusively through `gjs_engine_abi` — zero V8 or SpiderMonkey
//! symbols exist in this crate.

pub mod bridge;

use bridge::*;
use gjs_engine_abi::raw::{GjsStatus, GjsValueHandle, GjsValueKind, GJS_VALUE_HANDLE_INVALID};
use gjs_engine_abi::{EngineContext, EngineError, EngineResult, JsValue, WeakEngineContext};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::os::raw::c_char;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const CLASS_TAG_GOBJECT: u64 = 0x474A53_474F424A;
pub const CLASS_TAG_BOXED: u64 = 0x474A53_424F5845;
pub const CLASS_TAG_GTYPE: u64 = 0x474A53_47545950;
pub const CLASS_TAG_PSPEC: u64 = 0x474A53_50535043;
pub const CLASS_TAG_EXPRESSION: u64 = 0x474A53_45585052;

struct BoxedHolder {
    gtype: u64,
    ptr: *mut c_void,
    owned: bool,
    #[allow(dead_code)]
    keep_buf: Option<Vec<u8>>,
}

#[allow(dead_code)]
enum BridgeKeeper {
    None,
    CStr(CString),
    Bytes(Vec<u8>),
    Strv(Vec<CString>, Vec<*const c_char>),
    List(Vec<GiBridgeVal>, Vec<BridgeKeeper>),
    Hash(Vec<GiBridgeVal>, Vec<BridgeKeeper>),
    BoxedClosure(*mut c_void, u64),
}

impl Drop for BridgeKeeper {
    fn drop(&mut self) {
        if let BridgeKeeper::BoxedClosure(ptr, gtype) = self {
            if !ptr.is_null() && *gtype != 0 {
                unsafe { gi_bridge_boxed_free(*gtype, *ptr) };
                *ptr = std::ptr::null_mut();
            }
        }
    }
}

struct ToggleShared {
    finalized: AtomicBool,
    c_finalized: AtomicBool,
    disposed: AtomicBool,
}

#[derive(Clone)]
struct ToggleRegistryEntry {
    owner_thread: std::thread::ThreadId,
    shared: Arc<ToggleShared>,
    data_ptr: usize,
}

static NEXT_TOGGLE_TOKEN: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(1);
static TOGGLE_REGISTRY: std::sync::OnceLock<std::sync::Mutex<HashMap<usize, ToggleRegistryEntry>>> =
    std::sync::OnceLock::new();

fn toggle_registry() -> &'static std::sync::Mutex<HashMap<usize, ToggleRegistryEntry>> {
    TOGGLE_REGISTRY.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

struct ToggleWrapperData {
    gobj_ptr: *mut c_void,
    toggle_token: usize,
    toggle_handle: Cell<*mut c_void>,
    ctx_weak: WeakEngineContext,
    gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
    weakref_handle: Cell<GjsValueHandle>,
    strong_handle: Cell<GjsValueHandle>,
    shared: Arc<ToggleShared>,
    finalized_warned: Cell<bool>,
    weak_installed: Cell<bool>,
    proxy_installed: Cell<bool>,
    type_label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisposedState {
    Alive,
    Disposed,
    Finalized,
}

fn apply_toggle_transition_on_main_thread(data: &ToggleWrapperData, is_last_ref: bool) {
    if data.shared.finalized.load(Ordering::Acquire) {
        return;
    }
    let Some(ctx) = data.ctx_weak.upgrade() else {
        return;
    };
    if is_last_ref {
        // C dropped its last reference (refcount transitioned 2 -> 1):
        // drop our strong JS root so GC can collect the wrapper when JS has no references.
        let sh = data.strong_handle.replace(GJS_VALUE_HANDLE_INVALID);
        if sh != GJS_VALUE_HANDLE_INVALID {
            unsafe {
                (ctx.vt().value_release)(ctx.raw(), sh);
            }
        }
    } else {
        // C acquired an additional reference (refcount transitioned 1 -> 2):
        // strongly root the JS wrapper so expando properties survive full GC while C owns it!
        if data.strong_handle.get() != GJS_VALUE_HANDLE_INVALID {
            return;
        }
        let wr_h = data.weakref_handle.get();
        if wr_h == GJS_VALUE_HANDLE_INVALID {
            return;
        }
        let Some(gi_rc) = data.gi_weak.upgrade() else {
            return;
        };
        let deref_h = gi_rc.borrow().wr_deref_fn;
        let Some(deref_h) = deref_h else {
            return;
        };
        if let (Ok(deref_fn), Ok(wr_obj)) = (ctx.wrap_retained(deref_h), ctx.wrap_retained(wr_h)) {
            if let Ok(js_obj) = ctx.call(&deref_fn, None, &[&wr_obj]) {
                if matches!(js_obj.kind(), GjsValueKind::Object | GjsValueKind::Function) {
                    data.strong_handle.set(js_obj.into_raw());
                }
            }
        }
    }
}

thread_local! {
    /// Depth counter tracking active GC finalizers on this thread.
    /// Prevents V8/SM re-entrancy (`ctx.call` / JS invocation) from toggle notifications
    /// or `vfunc_dispose` triggered synchronously during GC sweeping.
    static IN_GC_FINALIZER: Cell<usize> = const { Cell::new(0) };
    /// Active GI context on this thread (for C dynamic GObject property callbacks).
    static ACTIVE_GI_CTX: RefCell<Option<(WeakEngineContext, std::rc::Weak<RefCell<GiContextInner>>)>> =
        const { RefCell::new(None) };
    /// JS `this` wrapper currently inside `gi_bridge_gobject_new` (before toggle-ref attachment).
    static CONSTRUCTING_JS_THIS: RefCell<Option<(WeakEngineContext, GjsValueHandle)>> =
        const { RefCell::new(None) };
    /// Re-entrancy guard for dynamic JS property getter/setter hooks.
    static IN_DYN_PROP_JS: Cell<bool> = const { Cell::new(false) };
    /// Deferred GObject toggle-ref detach / unref queue so GC weak callbacks
    /// never invoke JS `vfunc_dispose` inside V8's `DisallowJavascriptExecution` scope.
    /// Keeps `Box<ToggleWrapperData>` alive until AFTER `gi_bridge_gobject_detach_toggle_ref`
    /// completes so concurrent toggle notifications never hit a freed `ToggleWrapperData`.
    static DEFERRED_GOBJECT_TEARDOWNS: RefCell<Vec<Box<ToggleWrapperData>>> =
        const { RefCell::new(Vec::new()) };
    static DEFERRED_DRAIN_SCHEDULED: Cell<bool> = const { Cell::new(false) };
    static IN_GC_TEARDOWN: Cell<bool> = const { Cell::new(false) };
}

struct GcTeardownGuard(bool);
impl GcTeardownGuard {
    fn enter() -> Self {
        let prev = IN_GC_TEARDOWN.with(|c| c.replace(true));
        Self(prev)
    }
}
impl Drop for GcTeardownGuard {
    fn drop(&mut self) {
        IN_GC_TEARDOWN.with(|c| c.set(self.0));
    }
}

/// Drain any GObject toggle-ref teardowns deferred during GC sweeping.
/// Safe to invoke immediately after `ctx.gc()` (e.g. inside `System.gc()`).
pub fn drain_deferred_gobject_teardowns() {
    let _td_guard = GcTeardownGuard::enter();
    loop {
        let batch: Vec<Box<ToggleWrapperData>> = DEFERRED_GOBJECT_TEARDOWNS.with(|q| {
            let mut b = q.borrow_mut();
            std::mem::take(&mut *b)
        });
        if batch.is_empty() {
            break;
        }
        for data in batch {
            let token_ptr = data.toggle_token as *mut c_void;
            if data.shared.c_finalized.load(Ordering::Acquire) {
                if !data.finalized_warned.replace(true) {
                    let msg = format!(
                        "Object 0x{:x} ({}) has been finalized — skipping unref on garbage collection.",
                        data.gobj_ptr as usize,
                        data.type_label
                    );
                    let c_msg = CString::new(msg).unwrap_or_default();
                    unsafe { gi_bridge_log_gjs_critical(c_msg.as_ptr()) };
                }
                let _ = data.toggle_handle.replace(std::ptr::null_mut());
                continue;
            }
            if !data.gobj_ptr.is_null() {
                unsafe { gi_bridge_gobject_clear_finalize_notify(data.gobj_ptr, token_ptr) };
            }
            if data.weak_installed.replace(false)
                && !data.shared.disposed.load(Ordering::Acquire)
                && !data.gobj_ptr.is_null()
            {
                unsafe {
                    gi_bridge_gobject_remove_weak_notify(
                        data.gobj_ptr,
                        gobject_weak_notify,
                        token_ptr,
                    );
                }
            }
            let th = data.toggle_handle.replace(std::ptr::null_mut());
            if !data.gobj_ptr.is_null() {
                unsafe {
                    if !th.is_null() {
                        gi_bridge_gobject_detach_toggle_ref(data.gobj_ptr, th);
                    } else {
                        gi_bridge_gobject_unref(data.gobj_ptr);
                    }
                }
            }
            // `data` drops here AFTER toggle ref and weak ref are both detached.
        }
    }
    // Also report any C-finalized wrappers still pinned by conservative stack scanning during System.gc()
    if let Some((_, gi_weak)) = ACTIVE_GI_CTX.with(|c| c.borrow().clone()) {
        if let Some(gi_inner) = gi_weak.upgrade() {
            if let Ok(inner) = gi_inner.try_borrow() {
                for &data_addr in inner.gobject_wrappers.values() {
                    let data = unsafe { &*(data_addr as *const ToggleWrapperData) };
                    if data.shared.c_finalized.load(Ordering::Acquire) && !data.finalized_warned.replace(true) {
                        let msg = format!(
                            "Object 0x{:x} ({}) has been finalized — skipping unref on garbage collection.",
                            data.gobj_ptr as usize,
                            data.type_label
                        );
                        let c_msg = CString::new(msg).unwrap_or_default();
                        unsafe { gi_bridge_log_gjs_critical(c_msg.as_ptr()) };
                    }
                }
            }
        }
    }
    DEFERRED_DRAIN_SCHEDULED.with(|c| c.set(false));
}

unsafe extern "C" fn deferred_teardown_idle_cb(_ud: *mut c_void) -> bool {
    drain_deferred_gobject_teardowns();
    false
}

unsafe extern "C" fn deferred_teardown_idle_destroy(_ud: *mut c_void) {}

/// Return `"0x..."` hex address of the native `GObject*` backing `val`, or throw TypeError.
pub fn gobject_address_of(ctx: &EngineContext, val: &JsValue) -> EngineResult<String> {
    let ptr = ctx.get_native_ptr(val, CLASS_TAG_GOBJECT).map_err(|_| {
        EngineError::Status(
            GjsStatus::ErrType,
            "Argument to System.addressOfGObject must be a GObject".into(),
        )
    })?;
    Ok(format!("0x{:x}", ptr as usize))
}

unsafe extern "C" fn gobject_weak_notify(ud: *mut c_void, gobj: *mut c_void) {
    if !gobj.is_null() {
        gi_bridge_gobject_mark_disposed(gobj);
    }
    let token = ud as usize;
    if token == 0 {
        return;
    }
    let shared_opt = toggle_registry()
        .lock()
        .ok()
        .and_then(|map| map.get(&token).map(|e| e.shared.clone()));
    if let Some(shared) = shared_opt {
        if !shared.finalized.load(Ordering::Acquire) {
            shared.disposed.store(true, Ordering::Release);
        }
    }
}

unsafe extern "C" fn gobject_finalize_notify(ud: *mut c_void) {
    let token = ud as usize;
    if token == 0 {
        return;
    }
    let entry_opt = toggle_registry()
        .lock()
        .ok()
        .and_then(|map| map.get(&token).cloned());
    let Some(entry) = entry_opt else {
        return;
    };
    if !entry.shared.finalized.load(Ordering::Acquire) {
        entry.shared.c_finalized.store(true, Ordering::Release);
        entry.shared.disposed.store(true, Ordering::Release);
        // Drop strong + weakref JS roots on owner thread so `System.gc()` can collect the finalized wrapper.
        if std::thread::current().id() == entry.owner_thread {
            let data = &*(entry.data_ptr as *const ToggleWrapperData);
            data.weak_installed.set(false);
            if let Some(ctx) = data.ctx_weak.upgrade() {
                let sh = data.strong_handle.replace(GJS_VALUE_HANDLE_INVALID);
                if sh != GJS_VALUE_HANDLE_INVALID {
                    (ctx.vt().value_release)(ctx.raw(), sh);
                }
                let wh = data.weakref_handle.replace(GJS_VALUE_HANDLE_INVALID);
                if wh != GJS_VALUE_HANDLE_INVALID {
                    (ctx.vt().value_release)(ctx.raw(), wh);
                }
            }
        } else {
            struct CrossThreadFinalize {
                data_ptr: usize,
                shared: Arc<ToggleShared>,
            }
            unsafe extern "C" fn idle_finalize(msg_ud: *mut c_void) -> bool {
                if !msg_ud.is_null() {
                    let msg = &*(msg_ud as *const CrossThreadFinalize);
                    if !msg.shared.finalized.load(Ordering::Acquire) {
                        let data = &*(msg.data_ptr as *const ToggleWrapperData);
                        data.weak_installed.set(false);
                        if let Some(ctx) = data.ctx_weak.upgrade() {
                            let sh = data.strong_handle.replace(GJS_VALUE_HANDLE_INVALID);
                            if sh != GJS_VALUE_HANDLE_INVALID {
                                (ctx.vt().value_release)(ctx.raw(), sh);
                            }
                            let wh = data.weakref_handle.replace(GJS_VALUE_HANDLE_INVALID);
                            if wh != GJS_VALUE_HANDLE_INVALID {
                                (ctx.vt().value_release)(ctx.raw(), wh);
                            }
                        }
                    }
                }
                false
            }
            unsafe extern "C" fn idle_finalize_destroy(msg_ud: *mut c_void) {
                if !msg_ud.is_null() {
                    drop(Box::from_raw(msg_ud as *mut CrossThreadFinalize));
                }
            }
            let msg = Box::into_raw(Box::new(CrossThreadFinalize {
                data_ptr: entry.data_ptr,
                shared: entry.shared,
            })) as *mut c_void;
            gi_bridge_main_context_invoke(idle_finalize, msg, idle_finalize_destroy);
        }
    }
}

fn find_js_wrapper_for_dyn_prop(gobj: *mut c_void) -> Option<(EngineContext, GiContextState, JsValue)> {
    let (ctx_weak, gi_weak) = ACTIVE_GI_CTX.with(|c| c.borrow().clone())?;
    let ctx = ctx_weak.upgrade()?;
    let gi_inner = gi_weak.upgrade()?;
    let gi = GiContextState { inner: gi_inner };

    // 1. Check active wrapper table
    let existing = gi.inner.borrow().gobject_wrappers.get(&(gobj as usize)).copied();
    if let Some(data_addr) = existing {
        let data = unsafe { &*(data_addr as *const ToggleWrapperData) };
        if !data.shared.finalized.load(Ordering::Acquire) {
            let sh = data.strong_handle.get();
            if sh != GJS_VALUE_HANDLE_INVALID {
                if let Ok(obj) = ctx.wrap_retained(sh) {
                    return Some((ctx, gi, obj));
                }
            }
            let wh = data.weakref_handle.get();
            if wh != GJS_VALUE_HANDLE_INVALID {
                if let Ok((_, deref_h)) = gi.ensure_toggle_wr_helpers(&ctx) {
                    if let (Ok(deref_fn), Ok(wr_obj)) =
                        (ctx.wrap_retained(deref_h), ctx.wrap_retained(wh))
                    {
                        if let Ok(obj) = ctx.call(&deref_fn, None, &[&wr_obj]) {
                            if matches!(obj.kind(), GjsValueKind::Object | GjsValueKind::Function) {
                                return Some((ctx, gi, obj));
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Fallback: currently constructing JS `this` inside `gi_bridge_gobject_new`
    let ctor_this = CONSTRUCTING_JS_THIS.with(|c| {
        let b = c.borrow();
        if let Some((ref cw, h)) = *b {
            if let Some(c2) = cw.upgrade() {
                if let Ok(obj) = c2.wrap_retained(h) {
                    return Some(obj);
                }
            }
        }
        None
    });
    if let Some(obj) = ctor_this {
        return Some((ctx, gi, obj));
    }

    // 3. Fallback: C-constructed dynamic JS GObject (e.g. Gtk.Builder constructing Gjs_MyObject):
    //    materialize its JS wrapper right now so construct-time `dyn_set_property` calls JS setters.
    if IN_GC_FINALIZER.with(|c| c.get() == 0) && !IN_GC_TEARDOWN.with(|c| c.get()) {
        if let Ok(obj) = gi.wrap_gobject(&ctx, gobj, true) {
            return Some((ctx, gi, obj));
        }
    }
    None
}

fn format_dyn_prop_error(err: &EngineError) -> String {
    match err {
        EngineError::Exception(ex) => {
            if ex.message.starts_with("Error:")
                || ex.message.starts_with("TypeError:")
                || ex.message.starts_with("RangeError:")
                || ex.message.starts_with("ReferenceError:")
                || ex.message.starts_with("SyntaxError:")
            {
                format!("JS ERROR: {}", ex.message)
            } else {
                format!("JS ERROR: Error: {}", ex.message)
            }
        }
        other => format!("JS ERROR: {other}"),
    }
}

unsafe extern "C" fn dyn_prop_get_trampoline(
    gobj: *mut c_void,
    prop_name: *const c_char,
    out_val: *mut GiBridgeVal,
    out_handled: *mut bool,
) -> bool {
    if !out_handled.is_null() {
        *out_handled = false;
    }
    if gobj.is_null() || prop_name.is_null() || IN_DYN_PROP_JS.with(|c| c.get()) {
        return false;
    }
    if IN_GC_FINALIZER.with(|c| c.get() > 0) {
        return false;
    }
    let Some((ctx, gi, js_obj)) = find_js_wrapper_for_dyn_prop(gobj) else {
        return false;
    };
    let kebab = CStr::from_ptr(prop_name).to_string_lossy().into_owned();
    let snake = kebab_to_snake(&kebab);
    let camel = kebab_to_camel(&kebab);

    IN_DYN_PROP_JS.with(|c| c.set(true));
    let helper = ctx.eval_script(
        r#"(function(obj, names, kebab) {
            const symGet = Symbol.for('gjs.user_prop_get.' + kebab);
            let cur = Object.getPrototypeOf(obj);
            while (cur && cur !== Object.prototype) {
                if (cur.hasOwnProperty('_init') && cur.hasOwnProperty('connectObject')) break;
                const savedGet = Object.getOwnPropertyDescriptor(cur, symGet);
                if (savedGet && typeof savedGet.value === 'function') {
                    try {
                        return { handled: true, ok: true, value: savedGet.value.call(obj) };
                    } catch (e) {
                        const msg = (e && e.name && e.message !== undefined)
                            ? `${e.name}: ${e.message}`
                            : String(e);
                        return { handled: true, ok: false, error: msg };
                    }
                }
                for (const n of names) {
                    const desc = Object.getOwnPropertyDescriptor(cur, n);
                    if (desc && typeof desc.get === 'function' && !desc.get.__gjs_gi_accessor) {
                        try {
                            return { handled: true, ok: true, value: desc.get.call(obj) };
                        } catch (e) {
                            const msg = (e && e.name && e.message !== undefined)
                                ? `${e.name}: ${e.message}`
                                : String(e);
                            return { handled: true, ok: false, error: msg };
                        }
                    }
                }
                cur = Object.getPrototypeOf(cur);
            }
            return { handled: false };
        })"#,
        "<gjs-dyn-prop-get>",
    );
    let mut handled = false;
    let mut ok_ret = false;
    if let Ok(hfn) = helper {
        if let Ok(arr) = ctx.make_array(3) {
            let _ = arr.array_set(0, &ctx.make_string(&snake).unwrap_or_else(|_| js_obj.clone()));
            let _ = arr.array_set(1, &ctx.make_string(&camel).unwrap_or_else(|_| js_obj.clone()));
            let _ = arr.array_set(2, &ctx.make_string(&kebab).unwrap_or_else(|_| js_obj.clone()));
            let kebab_js = ctx.make_string(&kebab).unwrap_or_else(|_| js_obj.clone());
            match ctx.call(&hfn, None, &[&js_obj, &arr, &kebab_js]) {
                Ok(res) => {
                    handled = res.get_property("handled").and_then(|v| v.as_bool()).unwrap_or(false);
                    if handled {
                        let is_ok = res.get_property("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                        if is_ok {
                            if let Ok(val) = res.get_property("value") {
                                if !out_val.is_null() {
                                    if let Ok((mut bv, keep)) = gi.js_to_bridge_val(&val) {
                                        if bv.tag == GiBridgeValTag::String && !bv.str_val.is_null() {
                                            bv.str_val = gi_bridge_strdup(bv.str_val);
                                            bv.owned = true;
                                        }
                                        *out_val = bv;
                                        drop(keep);
                                        ok_ret = true;
                                    }
                                }
                            }
                        } else {
                            let err_s = res
                                .get_property("error")
                                .and_then(|v| v.to_js_string())
                                .unwrap_or_else(|_| "Error".into());
                            let c_msg = CString::new(format!("JS ERROR: {err_s}")).unwrap_or_default();
                            gi_bridge_log_gjs_critical(c_msg.as_ptr());
                        }
                    }
                }
                Err(e) => {
                    handled = true;
                    let c_msg = CString::new(format_dyn_prop_error(&e)).unwrap_or_default();
                    gi_bridge_log_gjs_critical(c_msg.as_ptr());
                }
            }
        }
    }
    IN_DYN_PROP_JS.with(|c| c.set(false));
    if !out_handled.is_null() {
        *out_handled = handled;
    }
    ok_ret
}

unsafe extern "C" fn dyn_prop_set_trampoline(
    gobj: *mut c_void,
    prop_name: *const c_char,
    val: *const GiBridgeVal,
    out_handled: *mut bool,
) -> bool {
    if !out_handled.is_null() {
        *out_handled = false;
    }
    if gobj.is_null() || prop_name.is_null() || val.is_null() || IN_DYN_PROP_JS.with(|c| c.get()) {
        return false;
    }
    if IN_GC_FINALIZER.with(|c| c.get() > 0) {
        return false;
    }
    let Some((ctx, gi, js_obj)) = find_js_wrapper_for_dyn_prop(gobj) else {
        return false;
    };
    let kebab = CStr::from_ptr(prop_name).to_string_lossy().into_owned();
    let snake = kebab_to_snake(&kebab);
    let camel = kebab_to_camel(&kebab);
    let Ok(js_val) = gi.bridge_val_to_js(&ctx, &*val) else {
        return false;
    };

    IN_DYN_PROP_JS.with(|c| c.set(true));
    let helper = ctx.eval_script(
        r#"(function(obj, names, val, kebab) {
            const symSet = Symbol.for('gjs.user_prop_set.' + kebab);
            let cur = Object.getPrototypeOf(obj);
            while (cur && cur !== Object.prototype) {
                if (cur.hasOwnProperty('_init') && cur.hasOwnProperty('connectObject')) break;
                const savedSet = Object.getOwnPropertyDescriptor(cur, symSet);
                if (savedSet && typeof savedSet.value === 'function') {
                    try {
                        savedSet.value.call(obj, val);
                        return { handled: true, ok: true };
                    } catch (e) {
                        const msg = (e && e.name && e.message !== undefined)
                            ? `${e.name}: ${e.message}`
                            : String(e);
                        return { handled: true, ok: false, error: msg };
                    }
                }
                for (const n of names) {
                    const desc = Object.getOwnPropertyDescriptor(cur, n);
                    if (desc && typeof desc.set === 'function' && !desc.set.__gjs_gi_accessor) {
                        try {
                            desc.set.call(obj, val);
                            return { handled: true, ok: true };
                        } catch (e) {
                            const msg = (e && e.name && e.message !== undefined)
                                ? `${e.name}: ${e.message}`
                                : String(e);
                            return { handled: true, ok: false, error: msg };
                        }
                    }
                }
                cur = Object.getPrototypeOf(cur);
            }
            return { handled: false };
        })"#,
        "<gjs-dyn-prop-set>",
    );
    let mut handled = false;
    let mut ok_ret = false;
    if let Ok(hfn) = helper {
        if let Ok(arr) = ctx.make_array(3) {
            let _ = arr.array_set(0, &ctx.make_string(&snake).unwrap_or_else(|_| js_obj.clone()));
            let _ = arr.array_set(1, &ctx.make_string(&camel).unwrap_or_else(|_| js_obj.clone()));
            let _ = arr.array_set(2, &ctx.make_string(&kebab).unwrap_or_else(|_| js_obj.clone()));
            let kebab_js = ctx.make_string(&kebab).unwrap_or_else(|_| js_obj.clone());
            match ctx.call(&hfn, None, &[&js_obj, &arr, &js_val, &kebab_js]) {
                Ok(res) => {
                    handled = res.get_property("handled").and_then(|v| v.as_bool()).unwrap_or(false);
                    if handled {
                        let is_ok = res.get_property("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                        if is_ok {
                            ok_ret = true;
                        } else {
                            let err_s = res
                                .get_property("error")
                                .and_then(|v| v.to_js_string())
                                .unwrap_or_else(|_| "Error".into());
                            let c_msg = CString::new(format!("JS ERROR: {err_s}")).unwrap_or_default();
                            gi_bridge_log_gjs_critical(c_msg.as_ptr());
                        }
                    }
                }
                Err(e) => {
                    handled = true;
                    let c_msg = CString::new(format_dyn_prop_error(&e)).unwrap_or_default();
                    gi_bridge_log_gjs_critical(c_msg.as_ptr());
                }
            }
        }
    }
    IN_DYN_PROP_JS.with(|c| c.set(false));
    if !out_handled.is_null() {
        *out_handled = handled;
    }
    ok_ret
}

struct GcFinalizerGuard;
impl GcFinalizerGuard {
    fn enter() -> Self {
        IN_GC_FINALIZER.with(|c| c.set(c.get() + 1));
        Self
    }
}
impl Drop for GcFinalizerGuard {
    fn drop(&mut self) {
        IN_GC_FINALIZER.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

unsafe extern "C" fn gobject_toggle_notify(
    userdata: *mut c_void,
    _gobj: *mut c_void,
    is_last_ref: bool,
) {
    let token = userdata as usize;
    if token == 0 {
        return;
    }
    let entry_opt = toggle_registry()
        .lock()
        .ok()
        .and_then(|map| map.get(&token).cloned());
    let Some(entry) = entry_opt else {
        return;
    };
    if entry.shared.finalized.load(Ordering::Acquire) {
        return;
    }
    let in_gc = IN_GC_FINALIZER.with(|c| c.get() > 0);
    if std::thread::current().id() == entry.owner_thread && !in_gc {
        let data = &*(entry.data_ptr as *const ToggleWrapperData);
        apply_toggle_transition_on_main_thread(data, is_last_ref);
    } else {
        // Cross-thread or mid-GC toggle notification:
        // NEVER invoke JS engine APIs from another thread or inside a GC weak callback;
        // dispatch safely to GLib main context.
        struct CrossThreadToggle {
            data_ptr: usize,
            shared: Arc<ToggleShared>,
            is_last_ref: bool,
        }
        unsafe extern "C" fn idle_apply(ud: *mut c_void) -> bool {
            if !ud.is_null() {
                let msg = &*(ud as *const CrossThreadToggle);
                if !msg.shared.finalized.load(Ordering::Acquire) {
                    let data = &*(msg.data_ptr as *const ToggleWrapperData);
                    apply_toggle_transition_on_main_thread(data, msg.is_last_ref);
                }
            }
            false
        }
        unsafe extern "C" fn idle_destroy(ud: *mut c_void) {
            if !ud.is_null() {
                drop(Box::from_raw(ud as *mut CrossThreadToggle));
            }
        }
        let msg = Box::into_raw(Box::new(CrossThreadToggle {
            data_ptr: entry.data_ptr,
            shared: entry.shared,
            is_last_ref,
        })) as *mut c_void;
        gi_bridge_main_context_invoke(idle_apply, msg, idle_destroy);
    }
}

unsafe extern "C" fn gobject_toggle_finalizer(ptr: *mut c_void, ud: *mut c_void) {
    let _gc_guard = GcFinalizerGuard::enter();
    if ud.is_null() {
        if !ptr.is_null() {
            gi_bridge_gobject_unref(ptr);
        }
        return;
    }
    let data = Box::from_raw(ud as *mut ToggleWrapperData);
    data.shared.finalized.store(true, Ordering::Release);
    if let Ok(mut map) = toggle_registry().lock() {
        map.remove(&data.toggle_token);
    }

    // Remove from per-context wrapper identity map if we are still the active entry for this GObject*.
    if let Some(gi_rc) = data.gi_weak.upgrade() {
        if let Ok(mut inner) = gi_rc.try_borrow_mut() {
            if let Some(&stored_ptr) = inner.gobject_wrappers.get(&(data.gobj_ptr as usize)) {
                if stored_ptr == ud as usize {
                    inner.gobject_wrappers.remove(&(data.gobj_ptr as usize));
                }
            }
        }
    }

    if let Some(ctx) = data.ctx_weak.upgrade() {
        let sh = data.strong_handle.replace(GJS_VALUE_HANDLE_INVALID);
        if sh != GJS_VALUE_HANDLE_INVALID {
            (ctx.vt().value_release)(ctx.raw(), sh);
        }
        let wh = data.weakref_handle.replace(GJS_VALUE_HANDLE_INVALID);
        if wh != GJS_VALUE_HANDLE_INVALID {
            (ctx.vt().value_release)(ctx.raw(), wh);
        }
    }

    // Keep `data` alive in DEFERRED_GOBJECT_TEARDOWNS until toggle ref & weak notify are detached
    // outside V8's `DisallowJavascriptExecution` GC weak callback scope!
    DEFERRED_GOBJECT_TEARDOWNS.with(|q| {
        q.borrow_mut().push(data);
    });
    let need_schedule = DEFERRED_DRAIN_SCHEDULED.with(|c| {
        if !c.get() {
            c.set(true);
            true
        } else {
            false
        }
    });
    if need_schedule {
        gi_bridge_idle_add(
            -100, // G_PRIORITY_HIGH
            deferred_teardown_idle_cb,
            std::ptr::null_mut(),
            deferred_teardown_idle_destroy,
        );
    }
}

unsafe extern "C" fn pspec_finalizer(ptr: *mut c_void, _ud: *mut c_void) {
    if !ptr.is_null() {
        gi_bridge_pspec_unref(ptr);
    }
}

unsafe extern "C" fn expression_finalizer(ptr: *mut c_void, _ud: *mut c_void) {
    if !ptr.is_null() {
        gi_bridge_gtk_expression_unref(ptr);
    }
}

unsafe extern "C" fn boxed_finalizer(ptr: *mut c_void, _ud: *mut c_void) {
    if !ptr.is_null() {
        let holder = Box::from_raw(ptr as *mut BoxedHolder);
        if holder.owned && !holder.ptr.is_null() {
            if holder.gtype != 0 {
                gi_bridge_boxed_free(holder.gtype, holder.ptr);
            } else {
                gi_bridge_free_str(holder.ptr as *mut c_char);
            }
        }
    }
}

/// Public refcount helpers used by `gjs-interop` and GC verification tests.
pub fn gobject_ref(ptr: *mut c_void) {
    unsafe { gi_bridge_gobject_ref(ptr) };
}

pub fn gobject_unref(ptr: *mut c_void) {
    unsafe { gi_bridge_gobject_unref(ptr) };
}

/// Lookup a registered GLib GResource path and decode its bytes as UTF-8.
pub fn lookup_gresource_utf8(resource_path: &str) -> Result<String, String> {
    let c_path = CString::new(resource_path)
        .map_err(|_| format!("Invalid GResource path containing NUL: {resource_path}"))?;
    let mut out_ptr: *mut c_char = std::ptr::null_mut();
    let mut out_len: usize = 0;
    let mut err_ptr: *mut c_char = std::ptr::null_mut();
    let ok = unsafe {
        gi_bridge_resources_lookup_utf8(c_path.as_ptr(), &mut out_ptr, &mut out_len, &mut err_ptr)
    };
    if !ok {
        return Err(unsafe { take_c_err(err_ptr) });
    }
    let slice = unsafe { std::slice::from_raw_parts(out_ptr as *const u8, out_len) };
    let text = String::from_utf8(slice.to_vec())
        .map_err(|e| format!("GResource '{resource_path}' is not valid UTF-8: {e}"));
    unsafe { gi_bridge_free_str(out_ptr) };
    text
}

pub fn gobject_ref_count(ptr: *mut c_void) -> u32 {
    unsafe { gi_bridge_gobject_ref_count(ptr) }
}

pub fn gobject_gtype(ptr: *mut c_void) -> u64 {
    unsafe { gi_bridge_gobject_get_type(ptr) }
}

pub fn source_remove(source_id: u32) -> bool {
    unsafe { gi_bridge_source_remove(source_id) }
}

pub fn main_context_iteration(may_block: bool) -> bool {
    unsafe { gi_bridge_main_context_iteration(may_block) }
}

/// Thread-safely schedule a one-shot callback on GLib's default `GMainContext`
/// at `G_PRIORITY_HIGH`, waking a sleeping `GLib.MainLoop` immediately.
/// Leak-free: the boxed closure is always destroyed by GLib even if the main loop exits first.
pub fn invoke_on_main_context<F: FnOnce() + Send + 'static>(f: F) {
    type BoxedTask = Option<Box<dyn FnOnce() + Send + 'static>>;
    unsafe extern "C" fn trampoline(ud: *mut c_void) {
        if ud.is_null() {
            return;
        }
        let slot = &mut *(ud as *mut BoxedTask);
        if let Some(task) = slot.take() {
            task();
        }
    }
    unsafe extern "C" fn destroy_task(ud: *mut c_void) {
        if !ud.is_null() {
            drop(Box::from_raw(ud as *mut BoxedTask));
        }
    }
    let raw = Box::into_raw(Box::new(Some(Box::new(f) as Box<dyn FnOnce() + Send + 'static>)))
        as *mut c_void;
    unsafe {
        gi_bridge_main_context_invoke_full(Some(trampoline), raw, destroy_task);
    }
}

/// Emit a GLib `G_LOG_LEVEL_WARNING` message in the `"Gjs"` log domain
/// (used e.g. for unhandled promise rejections matching upstream `testPromise.js`).
pub fn emit_gjs_warning(msg: &str) {
    let sanitized = if msg.contains('\0') {
        msg.replace('\0', "\u{FFFD}")
    } else {
        msg.to_string()
    };
    if let Ok(c_msg) = CString::new(sanitized) {
        unsafe { gi_bridge_emit_gjs_warning(c_msg.as_ptr()) };
    }
}

/// Per-context GI cache (loaded namespaces, constructors, and prototypes by GType).
///
/// Stores raw `GjsValueHandle`s (never `JsValue`) so zero `Rc<ContextInner>` cycles can form.
#[derive(Clone, Default)]
pub struct GiContextState {
    inner: Rc<RefCell<GiContextInner>>,
}

#[derive(Default)]
struct GiContextInner {
    namespaces: HashMap<String, GjsValueHandle>,
    gobject_base_proto: Option<GjsValueHandle>,
    class_ctors_by_name: HashMap<String, GjsValueHandle>,
    class_protos_by_gtype: HashMap<u64, GjsValueHandle>,
    struct_ctors_by_name: HashMap<String, GjsValueHandle>,
    struct_protos_by_gtype: HashMap<u64, GjsValueHandle>,
    struct_protos_by_name: HashMap<String, GjsValueHandle>,
    gtype_proto: Option<GjsValueHandle>,
    gtype_objects: HashMap<u64, GjsValueHandle>,
    pspec_ctor: Option<GjsValueHandle>,
    pspec_proto: Option<GjsValueHandle>,
    callable_wrap_fn: Option<GjsValueHandle>,
    main_ctx_yielded_once: bool,
    /// For `GObject.ParamSpec.jsobject` properties: gtype -> Vec<(kebab_name, WeakMap handle)>
    jsobject_props_by_gtype: HashMap<u64, Vec<(String, GjsValueHandle)>>,
    weakref_make_fn: Option<GjsValueHandle>,
    cached_null: Option<GjsValueHandle>,
    loaded_namespace_names: Vec<String>,
    /// Per-context GObject* -> raw `*mut ToggleWrapperData` identity table for toggle refs
    gobject_wrappers: HashMap<usize, usize>,
    wr_new_fn: Option<GjsValueHandle>,
    wr_deref_fn: Option<GjsValueHandle>,
    /// Cached `GLib.Error` constructor, throw trampoline, and error-domain quark -> ErrorEnum ctor
    glib_error_ctor: Option<GjsValueHandle>,
    throw_trampoline_fn: Option<GjsValueHandle>,
    throw_sentinel_fn: Option<GjsValueHandle>,
    vfunc_invoke_fn: Option<GjsValueHandle>,
    error_domain_ctors: HashMap<u32, GjsValueHandle>,
    /// Cached `GObject.Interface` base class constructor
    gobject_iface_ctor: Option<GjsValueHandle>,
    /// Whether GNOME GJS `logError` override has been installed on `globalThis`
    log_error_installed: bool,
}

impl GiContextState {
    pub fn new() -> Self {
        gjs_engine_abi::register_post_gc_hook(drain_deferred_gobject_teardowns);
        Self::default()
    }

    pub fn loaded_namespaces(&self) -> Vec<String> {
        self.inner.borrow().loaded_namespace_names.clone()
    }

    /// Load (or retrieve cached) GI namespace object such as `GLib`, `GObject`, `Gio`, `Gtk`.
    pub fn load_namespace(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        version: Option<&str>,
    ) -> EngineResult<JsValue> {
        if let Some(&h) = self.inner.borrow().namespaces.get(namespace) {
            return ctx.wrap_retained(h);
        }

        // Register dynamic GObject property hooks & GNOME GJS `logError` on first GI load
        ACTIVE_GI_CTX.with(|c| {
            *c.borrow_mut() = Some((ctx.downgrade(), Rc::downgrade(&self.inner)));
        });
        unsafe {
            gi_bridge_set_dyn_prop_hooks(Some(dyn_prop_get_trampoline), Some(dyn_prop_set_trampoline));
        }
        self.ensure_gjs_log_error(ctx);

        let c_ns = CString::new(namespace).unwrap_or_default();
        let c_ver = version.map(|v| CString::new(v).unwrap_or_default());
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        let ok = unsafe {
            gi_bridge_require(
                c_ns.as_ptr(),
                c_ver.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                &mut err_ptr,
            )
        };
        if !ok {
            let msg = unsafe { take_c_err(err_ptr) };
            return Err(EngineError::Status(GjsStatus::ErrModuleNotFound, msg));
        }

        let target_obj = ctx.make_object()?;
        let _ = target_obj.set_property("__name__", &ctx.make_string(namespace)?);

        // Apply GJS compatibility overrides up front
        if namespace == "GLib" {
            self.apply_glib_overrides(ctx, &target_obj)?;
        } else if namespace == "GObject" {
            self.apply_gobject_overrides(ctx, &target_obj)?;
        } else if namespace == "Gio" {
            self.apply_gio_overrides(ctx, &target_obj)?;
        } else if namespace == "Gtk" {
            self.apply_gtk_overrides(ctx, &target_obj)?;
        }

        // Probe platform-specific Unix GIR companions when GLib or Gio loads so
        // `imports.gi.versions.{GLibUnix,GioUnix}` and `gi_repository_find_by_gtype` match GNOME GJS.
        if namespace == "GLib" || namespace == "Gio" {
            let unix_ns = if namespace == "GLib" { "GLibUnix" } else { "GioUnix" };
            let c_uns = CString::new(unix_ns).unwrap_or_default();
            let c_u20 = CString::new("2.0").unwrap_or_default();
            let mut uerr: *mut c_char = std::ptr::null_mut();
            let uok = unsafe { gi_bridge_require(c_uns.as_ptr(), c_u20.as_ptr(), &mut uerr) };
            if !uerr.is_null() {
                unsafe { gi_bridge_free_str(uerr) };
            }
            if uok {
                if let Ok(set_ver) = ctx.eval_script(
                    r#"(function(ns) {
                        if (typeof imports !== 'undefined' && imports.gi && imports.gi.versions && !imports.gi.versions[ns]) {
                            imports.gi.versions[ns] = '2.0';
                        }
                    })"#,
                    "<gjs-unix-gir-version>",
                ) {
                    let _ = ctx.call(&set_ver, None, &[&ctx.make_string(unix_ns)?]);
                }
            }
        }

        // Wrap namespace in a lazy JS Proxy resolving GI symbols on first access
        // (matching GNOME GJS gi/ns.cpp) and caching them directly on target_obj.
        let gi_lazy = self.clone();
        let ns_owned = namespace.to_string();
        let resolve_fn = ctx.make_function("__gjs_gi_resolve_member", move |inv| {
            let sym_name = inv.args[0].to_js_string()?;
            gi_lazy.resolve_namespace_member(inv.ctx, &ns_owned, &sym_name)
        })?;

        let ns_list_owned = namespace.to_string();
        let list_names_fn = ctx.make_function("__gjs_gi_list_members", move |inv| {
            let c_n = CString::new(ns_list_owned.as_str()).unwrap_or_default();
            let count = unsafe { gi_bridge_get_n_infos(c_n.as_ptr()) };
            let mut names: Vec<String> = Vec::with_capacity(count as usize);
            for i in 0..count {
                let mut meta = GiBridgeInfoMeta {
                    name: std::ptr::null_mut(),
                    kind: GiBridgeInfoKind::Unknown,
                    gtype: 0,
                    is_constructor: false,
                    is_method: false,
                };
                if unsafe { gi_bridge_get_info_meta(c_n.as_ptr(), i, &mut meta) } {
                    if !meta.name.is_null() {
                        let s = unsafe { CStr::from_ptr(meta.name).to_string_lossy().into_owned() };
                        if !s.is_empty() && meta.kind != GiBridgeInfoKind::Unknown {
                            names.push(s);
                        }
                    }
                    unsafe { gi_bridge_free_info_meta(&mut meta) };
                }
            }
            let arr = inv.ctx.make_array(names.len())?;
            for (idx, s) in names.iter().enumerate() {
                arr.array_set(idx, &inv.ctx.make_string(s)?)?;
            }
            Ok(arr)
        })?;

        let proxy_factory = ctx.eval_script(
            r#"(function(target, resolve, listNames) {
                let cachedAllNames = null;
                let cachedAllSet = null;
                function ensureAllNames() {
                    if (cachedAllNames === null) {
                        cachedAllNames = listNames();
                        cachedAllSet = new Set(cachedAllNames);
                    }
                    return cachedAllNames;
                }
                return new Proxy(target, {
                    get(t, prop, receiver) {
                        if (typeof prop !== 'string' || prop in t || prop === 'then' || prop === 'toJSON') {
                            return Reflect.get(t, prop, receiver);
                        }
                        const val = resolve(prop);
                        if (val !== undefined) {
                            t[prop] = val;
                        }
                        return val;
                    },
                    ownKeys(t) {
                        const existing = Reflect.ownKeys(t);
                        const all = ensureAllNames();
                        const seen = new Set(existing);
                        const out = existing.slice();
                        for (let i = 0; i < all.length; i++) {
                            const k = all[i];
                            if (!seen.has(k)) {
                                seen.add(k);
                                out.push(k);
                            }
                        }
                        return out;
                    },
                    getOwnPropertyDescriptor(t, prop) {
                        const desc = Reflect.getOwnPropertyDescriptor(t, prop);
                        if (desc !== undefined) return desc;
                        if (typeof prop === 'string') {
                            ensureAllNames();
                            if (cachedAllSet.has(prop)) {
                                const val = resolve(prop);
                                if (val !== undefined) {
                                    t[prop] = val;
                                    return Reflect.getOwnPropertyDescriptor(t, prop);
                                }
                            }
                        }
                        return undefined;
                    }
                });
            })"#,
            "<gjs-gi-ns-proxy>",
        )?;
        let ns_proxy = ctx.call(&proxy_factory, None, &[&target_obj, &resolve_fn, &list_names_fn])?;

        if namespace == "Gio" {
            self.install_gio_dbus_namespace(ctx, &target_obj, &ns_proxy)?;
            self.install_gio_post_proxy_overrides(ctx, &target_obj, &ns_proxy)?;
        } else if namespace == "GLib" {
            self.install_glib_post_proxy_overrides(ctx, &target_obj, &ns_proxy)?;
        }

        {
            let mut inner = self.inner.borrow_mut();
            inner
                .namespaces
                .insert(namespace.to_string(), ns_proxy.clone().into_raw());
            inner.loaded_namespace_names.push(namespace.to_string());
        }

        // Support GNOME GJS `imports.overrides.searchPath` (e.g. testGIMarshalling.js)
        self.apply_searchpath_overrides(ctx, namespace, &ns_proxy);

        Ok(ns_proxy)
    }

    fn ensure_gjs_log_error(&self, ctx: &EngineContext) {
        if self.inner.borrow().log_error_installed {
            return;
        }
        self.inner.borrow_mut().log_error_installed = true;
        let Ok(glob) = ctx.global() else { return };
        let Ok(emit_warn) = ctx.make_function("__gjs_log_error_emit", |inv| {
            let msg = inv
                .args
                .first()
                .and_then(|v| v.to_js_string().ok())
                .unwrap_or_default();
            let c_msg = CString::new(msg).unwrap_or_default();
            unsafe { gi_bridge_log_gjs_warning(c_msg.as_ptr()) };
            inv.ctx.undefined()
        }) else {
            return;
        };
        let Ok(q2s) = ctx.make_function("__gjs_log_error_q2s", |inv| {
            let q = inv.args.first().and_then(|v| v.as_f64().ok()).unwrap_or(0.0) as u32;
            let p = unsafe { gi_bridge_quark_to_string(q) };
            if p.is_null() {
                inv.ctx.null()
            } else {
                let s = unsafe { CStr::from_ptr(p).to_string_lossy() };
                inv.ctx.make_string(&s)
            }
        }) else {
            return;
        };
        let Ok(installer) = ctx.eval_script(
            r#"(function(globalObj, emitWarn, quarkToString) {
                function normalizeStack(rawStack) {
                    if (!rawStack || typeof rawStack !== 'string') return '';
                    const lines = rawStack.split('\n');
                    const out = [];
                    for (const raw of lines) {
                        const line = raw.trim();
                        if (!line) continue;
                        // Skip V8 header line ("Error: ...")
                        if (/^[A-Za-z0-9_.$]+Error\b/.test(line) && !line.includes('@') && !line.startsWith('at ')) {
                            continue;
                        }
                        if (line.includes('<gjs-glib-error>') || line.includes('<gjs-error-enum>') ||
                            line.includes('<gjs-throw-trampoline>') || line.includes('<gjs-install-log-error>')) {
                            continue;
                        }
                        if (line.startsWith('at ')) {
                            const body = line.slice(3).trim();
                            const m = body.match(/^(.+?)\s+\((.+)\)$/);
                            if (m) {
                                out.push(`${m[1]}@${m[2]}`);
                            } else {
                                out.push(`@${body}`);
                            }
                        } else {
                            out.push(line);
                        }
                    }
                    return out.join('\n');
                }

                function formatHeader(err) {
                    if (err && typeof err === 'object') {
                        const name = err.name || 'Error';
                        const msg = err.message !== undefined ? String(err.message) : '';
                        if (typeof err.domain === 'number' && typeof err.code === 'number') {
                            // Domain enum ctor (e.g. Gio.IOErrorEnum) vs raw quark GLib.Error
                            if (name.includes('.') && name !== 'GLib.Error') {
                                return msg ? `${name}: ${msg}` : name;
                            }
                            const qname = quarkToString(err.domain) || name;
                            return msg ? `GLib.Error ${qname}: ${msg}` : `GLib.Error ${qname}`;
                        }
                        return msg ? `${name}: ${msg}` : String(name);
                    }
                    return String(err);
                }

                function formatChain(err, seen, fallbackStack) {
                    if (err === null || err === undefined || typeof err !== 'object') {
                        return String(err);
                    }
                    if (seen.has(err)) {
                        return '';
                    }
                    seen.add(err);
                    let out = formatHeader(err);
                    let st = normalizeStack(err.stack);
                    if (!st && fallbackStack) {
                        st = fallbackStack;
                    }
                    if (st) {
                        out += '\n' + st;
                    }
                    if ('cause' in err && err.cause !== undefined) {
                        const cause = err.cause;
                        if (cause !== null && typeof cause === 'object') {
                            if (!seen.has(cause)) {
                                const sub = formatChain(cause, seen, '');
                                if (sub) {
                                    out += '\nCaused by: ' + sub;
                                }
                            }
                        } else {
                            out += '\nCaused by: ' + String(cause);
                        }
                    }
                    return out;
                }

                globalObj.logError = function logError(err, prefix) {
                    const seen = new Set();
                    let callStack = '';
                    try {
                        const raw = new Error().stack || '';
                        const norm = normalizeStack(raw).split('\n').filter(l => !l.startsWith('logError@'));
                        callStack = norm.join('\n');
                    } catch (_) {}
                    const body = formatChain(err, seen, callStack);
                    const full = (prefix !== undefined && prefix !== null && String(prefix).length > 0)
                        ? `JS ERROR: ${prefix}: ${body}`
                        : `JS ERROR: ${body}`;
                    emitWarn(full);
                };
            })"#,
            "<gjs-install-log-error>",
        ) else {
            return;
        };
        let _ = ctx.call(&installer, None, &[&glob, &emit_warn, &q2s]);
    }

    fn install_gio_post_proxy_overrides(
        &self,
        ctx: &EngineContext,
        target: &JsValue,
        gio_proxy: &JsValue,
    ) -> EngineResult<()> {
        let installer = ctx.eval_script(
            r#"(function(target, Gio) {
                try {
                    const sampleFile = Gio.File.new_for_path('/');
                    if (sampleFile && sampleFile.constructor && sampleFile.constructor.prototype) {
                        target._LocalFilePrototype = sampleFile.constructor.prototype;
                    }
                } catch (_) {}

                if (Gio.InputStream && Gio.InputStream.prototype) {
                    Gio.InputStream.prototype.createSyncIterator = function* createSyncIterator(count) {
                        while (true) {
                            const bytes = this.read_bytes(count, null);
                            if (!bytes || bytes.get_size() === 0)
                                return;
                            yield bytes;
                        }
                    };

                    Gio.InputStream.prototype.createAsyncIterator = async function* createAsyncIterator(
                        count, ioPriority = 0) {
                        const self = this;
                        function next() {
                            return new Promise((resolve, reject) => {
                                self.read_bytes_async(count, ioPriority, null, (_self, res) => {
                                    try {
                                        resolve(self.read_bytes_finish(res));
                                    } catch (err) {
                                        reject(err);
                                    }
                                });
                            });
                        }
                        while (true) {
                            const bytes = await next();
                            if (!bytes || bytes.get_size() === 0)
                                return;
                            yield bytes;
                        }
                    };
                }

                if (Gio.FileEnumerator && Gio.FileEnumerator.prototype) {
                    Gio.FileEnumerator.prototype[Symbol.iterator] = function* FileEnumeratorIterator() {
                        while (true) {
                            try {
                                const info = this.next_file(null);
                                if (info === null)
                                    break;
                                yield info;
                            } catch (err) {
                                this.close(null);
                                throw err;
                            }
                        }
                        this.close(null);
                    };

                    Gio.FileEnumerator.prototype[Symbol.asyncIterator] = async function* AsyncFileEnumeratorIterator() {
                        const self = this;
                        function next() {
                            return new Promise((resolve, reject) => {
                                self.next_files_async(1, 0, null, (_self, res) => {
                                    try {
                                        const files = self.next_files_finish(res);
                                        resolve(!files || files.length === 0 ? null : files[0]);
                                    } catch (err) {
                                        reject(err);
                                    }
                                });
                            });
                        }
                        function close() {
                            return new Promise((resolve, reject) => {
                                self.close_async(0, null, (_self, res) => {
                                    try {
                                        resolve(self.close_finish(res));
                                    } catch (err) {
                                        reject(err);
                                    }
                                });
                            });
                        }
                        while (true) {
                            try {
                                const info = await next();
                                if (info === null)
                                    break;
                                yield info;
                            } catch (err) {
                                await close();
                                throw err;
                            }
                        }
                        await close();
                    };
                }
            })"#,
            "<gjs-gio-post-proxy>",
        )?;
        let _ = ctx.call(&installer, None, &[target, gio_proxy])?;
        Ok(())
    }

    fn install_glib_post_proxy_overrides(
        &self,
        ctx: &EngineContext,
        target: &JsValue,
        glib_proxy: &JsValue,
    ) -> EngineResult<()> {
        let mi_gtype = unsafe { gi_bridge_gtype_match_info() };

        // Native regex match wrappers that keep the NUL-terminated UTF-8 buffer alive inside
        // BoxedHolder.keep_buf for the entire lifetime of GMatchInfo*.
        let make_regex_fn = |full: bool, all: bool| -> EngineResult<JsValue> {
            let gi_r = self.clone();
            let name = match (full, all) {
                (false, false) => "match",
                (true, false) => "match_full",
                (false, true) => "match_all",
                (true, true) => "match_all_full",
            };
            ctx.make_function(name, move |inv| {
                let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                let regex_ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                if inv.args.is_empty() {
                    return Err(EngineError::Status(
                        GjsStatus::ErrInvalidArg,
                        format!("GLib.Regex.{name} requires string argument"),
                    ));
                }
                let raw_str = inv.args[0].to_js_string()?;
                let mut buf = raw_str.into_bytes();
                let byte_len = buf.len() as i64;
                buf.push(0); // NUL terminator; keep_buf keeps this heap allocation pinned
                let str_ptr = buf.as_ptr() as *const c_char;

                let mut out_mi: *mut c_void = std::ptr::null_mut();
                let mut err_ptr: *mut c_char = std::ptr::null_mut();
                let matched = if full {
                    let start_pos = inv.args.get(1).and_then(|v| v.as_f64().ok()).unwrap_or(0.0) as i32;
                    let opts = inv.args.get(2).and_then(|v| v.as_f64().ok()).unwrap_or(0.0) as u32;
                    if all {
                        unsafe {
                            gi_bridge_regex_match_all_full(
                                regex_ptr,
                                str_ptr,
                                byte_len,
                                start_pos,
                                opts,
                                &mut out_mi,
                                &mut err_ptr,
                            )
                        }
                    } else {
                        unsafe {
                            gi_bridge_regex_match_full(
                                regex_ptr,
                                str_ptr,
                                byte_len,
                                start_pos,
                                opts,
                                &mut out_mi,
                                &mut err_ptr,
                            )
                        }
                    }
                } else {
                    let opts = inv.args.get(1).and_then(|v| v.as_f64().ok()).unwrap_or(0.0) as u32;
                    if all {
                        unsafe { gi_bridge_regex_match_all(regex_ptr, str_ptr, opts, &mut out_mi) }
                    } else {
                        unsafe { gi_bridge_regex_match(regex_ptr, str_ptr, opts, &mut out_mi) }
                    }
                };
                if !err_ptr.is_null() {
                    let msg = unsafe { take_c_err(err_ptr) };
                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                }
                let mi_js = if out_mi.is_null() {
                    inv.ctx.null()?
                } else {
                    gi_r.wrap_boxed_with_buf(
                        inv.ctx,
                        mi_gtype,
                        Some("GLib.MatchInfo"),
                        out_mi,
                        true,
                        Some(buf),
                    )?
                };
                let arr = inv.ctx.make_array(2)?;
                arr.array_set(0, &inv.ctx.make_bool(matched)?)?;
                arr.array_set(1, &mi_js)?;
                Ok(arr)
            })
        };

        let f_match = make_regex_fn(false, false)?;
        let f_match_full = make_regex_fn(true, false)?;
        let f_match_all = make_regex_fn(false, true)?;
        let f_match_all_full = make_regex_fn(true, true)?;

        let installer = ctx.eval_script(
            r#"(function(target, GLib, fMatch, fMatchFull, fMatchAll, fMatchAllFull) {
                if (GLib.VariantDict && GLib.VariantDict.prototype) {
                    GLib.VariantDict.prototype.lookup = function lookup(key, variantType = null, deep = false) {
                        if (typeof variantType === 'string') {
                            variantType = new GLib.VariantType(variantType);
                        }
                        const variant = this.lookup_value(key, variantType);
                        if (variant === null) {
                            return null;
                        }
                        return deep ? variant.deepUnpack() : variant.unpack();
                    };
                }

                const origBase64Encode = GLib.base64_encode;
                if (typeof origBase64Encode === 'function') {
                    target.base64_encode = function base64_encode(data) {
                        if (typeof data === 'string') {
                            data = new TextEncoder().encode(data);
                        }
                        return origBase64Encode(data);
                    };
                }

                if (GLib.MatchInfo && GLib.MatchInfo.prototype) {
                    const miProto = GLib.MatchInfo.prototype;
                    miProto.toString = function toString() {
                        return '[object boxed instance wrapper GIName:GjsPrivate.MatchInfo]';
                    };
                    function NonConstructibleMatchInfo() {
                        throw new TypeError('GLib.MatchInfo cannot be constructed directly');
                    }
                    NonConstructibleMatchInfo.prototype = miProto;
                    miProto.constructor = NonConstructibleMatchInfo;
                    if (GLib.MatchInfo.$gtype) {
                        NonConstructibleMatchInfo.$gtype = GLib.MatchInfo.$gtype;
                    }
                    target.MatchInfo = NonConstructibleMatchInfo;
                }

                if (GLib.Regex && GLib.Regex.prototype) {
                    GLib.Regex.prototype.match = fMatch;
                    GLib.Regex.prototype.match_full = fMatchFull;
                    GLib.Regex.prototype.match_all = fMatchAll;
                    GLib.Regex.prototype.match_all_full = fMatchAllFull;
                }
            })"#,
            "<gjs-glib-post-proxy>",
        )?;
        let _ = ctx.call(
            &installer,
            None,
            &[target, glib_proxy, &f_match, &f_match_full, &f_match_all, &f_match_all_full],
        )?;
        Ok(())
    }

    fn apply_searchpath_overrides(&self, ctx: &EngineContext, namespace: &str, ns_proxy: &JsValue) {
        let Ok(glob) = ctx.global() else { return };
        let Ok(imports_obj) = glob.get_property("imports") else { return };
        if imports_obj.kind() != GjsValueKind::Object {
            return;
        }
        let overrides_obj = match imports_obj.get_property("overrides") {
            Ok(v) if v.kind() == GjsValueKind::Object => v,
            _ => {
                if let Ok(ov) = ctx.make_object() {
                    if let Ok(sp) = ctx.make_array(0) {
                        let _ = ov.set_property("searchPath", &sp);
                    }
                    let _ = imports_obj.set_property("overrides", &ov);
                    ov
                } else {
                    return;
                }
            }
        };
        let Ok(sp) = overrides_obj.get_property("searchPath") else { return };
        if sp.kind() != GjsValueKind::Array {
            return;
        }
        let len = sp.array_length().unwrap_or(0);
        for i in 0..len {
            let Ok(entry_v) = sp.array_get(i) else { continue };
            let Ok(dir) = entry_v.to_js_string() else { continue };
            if dir.is_empty() {
                continue;
            }
            let src_opt = if let Some(rest) = dir.strip_prefix("resource://") {
                let res_path = format!(
                    "{}/{namespace}.js",
                    rest.trim_end_matches('/')
                );
                let res_path = if res_path.starts_with('/') {
                    res_path
                } else {
                    format!("/{res_path}")
                };
                lookup_gresource_utf8(&res_path).ok()
            } else {
                let full_path = format!("{}/{namespace}.js", dir.trim_end_matches('/'));
                std::fs::read_to_string(&full_path).ok()
            };
            if let Some(src) = src_opt {
                let wrapped = format!(
                    "(function() {{\n{src}\nif (typeof _init === 'function') return _init;\nreturn null;\n}})()"
                );
                let fname = format!("{dir}/{namespace}.js");
                if let Ok(init_fn) = ctx.eval_script(&wrapped, &fname) {
                    if init_fn.kind() == GjsValueKind::Function {
                        let _ = ctx.call(&init_fn, Some(ns_proxy), &[]);
                    }
                }
                break;
            }
        }
    }

    fn resolve_namespace_member(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        item_name: &str,
    ) -> EngineResult<JsValue> {
        // GLibUnix / GioUnix compatibility fallback (matching GNOME GJS overrides/GLib.js & Gio.js):
        // Forward moved `Unix*` / `unix_*` symbols from GLib/Gio to GLibUnix/GioUnix with warning.
        if (namespace == "GLib" || namespace == "Gio")
            && (item_name.starts_with("Unix") || item_name.starts_with("unix_"))
        {
            let unix_ns = if namespace == "GLib" { "GLibUnix" } else { "GioUnix" };
            let short_name = item_name
                .strip_prefix("Unix")
                .or_else(|| item_name.strip_prefix("unix_"))
                .unwrap_or(item_name);
            let c_uns = CString::new(unix_ns).unwrap_or_default();
            let c_short = CString::new(short_name).unwrap_or_default();
            let mut umeta = GiBridgeInfoMeta {
                name: std::ptr::null_mut(),
                kind: GiBridgeInfoKind::Unknown,
                gtype: 0,
                is_constructor: false,
                is_method: false,
            };
            if unsafe { gi_bridge_find_info_meta(c_uns.as_ptr(), c_short.as_ptr(), &mut umeta) } {
                unsafe { gi_bridge_free_info_meta(&mut umeta) };
                let warn_msg = format!(
                    "{namespace}.{item_name} has been moved to a separate platform-specific library. Please update your code to use {unix_ns}.{short_name} instead."
                );
                let c_warn = CString::new(warn_msg).unwrap_or_default();
                unsafe { gi_bridge_log_gjs_warning(c_warn.as_ptr()) };
                return self.resolve_namespace_member(ctx, unix_ns, short_name);
            }
        }

        let c_ns = CString::new(namespace).unwrap_or_default();
        let c_item = CString::new(item_name).unwrap_or_default();
        let mut meta = GiBridgeInfoMeta {
            name: std::ptr::null_mut(),
            kind: GiBridgeInfoKind::Unknown,
            gtype: 0,
            is_constructor: false,
            is_method: false,
        };
        let got = unsafe { gi_bridge_find_info_meta(c_ns.as_ptr(), c_item.as_ptr(), &mut meta) };
        if !got {
            return ctx.undefined();
        }
        let kind = meta.kind;
        let gtype = meta.gtype;
        unsafe { gi_bridge_free_info_meta(&mut meta) };

        match kind {
            GiBridgeInfoKind::Constant => {
                let mut bval = GiBridgeVal::default();
                if unsafe { gi_bridge_read_constant(c_ns.as_ptr(), c_item.as_ptr(), &mut bval) } {
                    let jsv = self.bridge_val_to_js(ctx, &bval)?;
                    if bval.owned || bval.tag == GiBridgeValTag::Boxed {
                        unsafe { gi_bridge_val_clear(&mut bval) };
                    }
                    Ok(jsv)
                } else {
                    ctx.undefined()
                }
            }
            GiBridgeInfoKind::Enum | GiBridgeInfoKind::Flags => {
                self.build_enum_object(ctx, namespace, item_name, gtype)
            }
            GiBridgeInfoKind::Function => {
                self.make_gi_function(ctx, namespace, None, item_name, false, false)
            }
            GiBridgeInfoKind::Struct | GiBridgeInfoKind::Union => {
                self.build_struct_class(ctx, namespace, item_name, gtype)
            }
            GiBridgeInfoKind::Object => {
                self.build_object_class(ctx, namespace, item_name, gtype, false)
            }
            GiBridgeInfoKind::Interface => {
                self.build_object_class(ctx, namespace, item_name, gtype, true)
            }
            GiBridgeInfoKind::Unknown => ctx.undefined(),
        }
    }

    /// Ensure `GObject.Object` exists and return `GObject.Object.prototype`.
    /// This guarantees `obj instanceof GObject.Object === true` regardless of import order.
    fn ensure_gobject_base_proto(&self, ctx: &EngineContext) -> EngineResult<JsValue> {
        if let Some(h) = self.inner.borrow().gobject_base_proto {
            return ctx.wrap_retained(h);
        }
        // Require GObject 2.0 typelib (cheap no-op if already loaded)
        let c_ns = CString::new("GObject").unwrap();
        let c_ver = CString::new("2.0").unwrap();
        let mut err: *mut c_char = std::ptr::null_mut();
        let _ = unsafe { gi_bridge_require(c_ns.as_ptr(), c_ver.as_ptr(), &mut err) };
        if !err.is_null() {
            unsafe { gi_bridge_free_str(err) };
        }
        let gtype_obj = unsafe { gi_bridge_gtype_object() };
        let ctor = self.build_object_class(ctx, "GObject", "Object", gtype_obj, false)?;
        ctor.get_property("prototype")
    }

    /// Normalize any JS callable (including SpiderMonkey `BoundFunctionObject` from `.bind()`,
    /// callable proxies, etc.) into a direct `GjsValueKind::Function` invocable via `ctx.call`.
    fn normalize_callable(&self, ctx: &EngineContext, val: &JsValue) -> EngineResult<Option<JsValue>> {
        if val.kind() == GjsValueKind::Function {
            return Ok(Some(val.clone()));
        }
        if val.kind() != GjsValueKind::Object {
            return Ok(None);
        }
        let wrap_h = {
            let existing = self.inner.borrow().callable_wrap_fn;
            if let Some(h) = existing {
                h
            } else {
                let f = ctx.eval_script(
                    r#"(function(fn) {
                        if (typeof fn !== 'function') return null;
                        return function(...args) { return fn.apply(this, args); };
                    })"#,
                    "<gjs-callable-wrap>",
                )?;
                let h = f.into_raw();
                self.inner.borrow_mut().callable_wrap_fn = Some(h);
                h
            }
        };
        let wrap_fn = ctx.wrap_retained(wrap_h)?;
        let res = ctx.call(&wrap_fn, None, &[val])?;
        if res.kind() == GjsValueKind::Function {
            Ok(Some(res))
        } else {
            Ok(None)
        }
    }

    /// Return the canonical GType wrapper object for `gtype`, or `null` for `G_TYPE_INVALID` (0).
    fn wrap_gtype(&self, ctx: &EngineContext, gtype: u64) -> EngineResult<JsValue> {
        if gtype == 0 {
            return ctx.null();
        }
        if let Some(&h) = self.inner.borrow().gtype_objects.get(&gtype) {
            return ctx.wrap_retained(h);
        }

        let proto_h = {
            let existing = self.inner.borrow().gtype_proto;
            if let Some(h) = existing {
                h
            } else {
                let p = ctx.eval_script(
                    r#"(function() {
                        function GType() {
                            throw new TypeError('GType cannot be instantiated directly');
                        }
                        GType.prototype.toString = function toString() {
                            return `[object GType for '${this.name}']`;
                        };
                        return GType.prototype;
                    })()"#,
                    "<gjs-gtype-proto>",
                )?;
                let h = p.into_raw();
                self.inner.borrow_mut().gtype_proto = Some(h);
                h
            }
        };
        let proto = ctx.wrap_retained(proto_h)?;

        let obj = unsafe {
            ctx.make_native_object(
                CLASS_TAG_GTYPE,
                gtype as usize as *mut c_void,
                None,
                std::ptr::null_mut(),
            )?
        };
        ctx.set_prototype(&obj, &proto)?;

        let name_ptr = unsafe { gi_bridge_gtype_name(gtype) };
        let name_str = if name_ptr.is_null() {
            "invalid".to_string()
        } else {
            unsafe { CStr::from_ptr(name_ptr).to_string_lossy().into_owned() }
        };
        let name_js = ctx.make_string(&name_str)?;
        let def_name = ctx.eval_script(
            r#"(function(o, n) {
                Object.defineProperty(o, 'name', {
                    value: n,
                    writable: false,
                    configurable: false,
                    enumerable: false,
                });
            })"#,
            "<gjs-gtype-name>",
        )?;
        let _ = ctx.call(&def_name, None, &[&obj, &name_js])?;

        if gtype == unsafe { gi_bridge_gtype_gtype() } {
            if let Ok(ctor) = proto.get_property("constructor") {
                let _ = ctor.set_property("$gtype", &obj);
            }
        }

        self.inner
            .borrow_mut()
            .gtype_objects
            .insert(gtype, obj.clone().into_raw());
        Ok(obj)
    }

    /// Ensure the `GObject.ParamSpec` constructor and prototype exist so
    /// `p instanceof GObject.ParamSpec` works for both native and descriptor ParamSpecs.
    fn ensure_pspec_ctor_and_proto(&self, ctx: &EngineContext) -> EngineResult<(JsValue, JsValue)> {
        {
            let inner = self.inner.borrow();
            if let (Some(ch), Some(ph)) = (inner.pspec_ctor, inner.pspec_proto) {
                return Ok((ctx.wrap_retained(ch)?, ctx.wrap_retained(ph)?));
            }
        }
        let ctor = ctx.eval_script(
            r#"(function ParamSpec() {
                throw new TypeError('GObject.ParamSpec cannot be constructed directly; use GObject.ParamSpec.<type>(...)');
            })"#,
            "<gjs-pspec-ctor>",
        )?;
        let proto = ctor.get_property("prototype")?;
        let install_proto_methods = ctx.eval_script(
            r#"(function(proto) {
                proto.get_name = function get_name() { return this.name; };
                proto.get_nick = function get_nick() { return this.nick; };
                proto.get_blurb = function get_blurb() { return this.blurb; };
                proto.get_default_value = function get_default_value() { return this.default_value; };
                Object.defineProperty(proto, Symbol.toStringTag, {
                    value: 'GObject_ParamSpec',
                    configurable: true,
                });
            })"#,
            "<gjs-pspec-proto>",
        )?;
        let _ = ctx.call(&install_proto_methods, None, &[&proto])?;
        let gt_param = self.wrap_gtype(ctx, unsafe { gi_bridge_gtype_param() })?;
        ctor.set_property("$gtype", &gt_param)?;
        {
            let mut inner = self.inner.borrow_mut();
            inner.pspec_ctor = Some(ctor.clone().into_raw());
            inner.pspec_proto = Some(proto.clone().into_raw());
        }
        Ok((ctor, proto))
    }

    /// Wrap a ref'd C `GParamSpec*` into a JS `GObject.ParamSpec` instance.
    fn wrap_raw_pspec(&self, ctx: &EngineContext, pspec_ptr: *mut c_void) -> EngineResult<JsValue> {
        if pspec_ptr.is_null() {
            return ctx.null();
        }
        let (_, proto) = self.ensure_pspec_ctor_and_proto(ctx)?;
        let obj = unsafe {
            ctx.make_native_object(
                CLASS_TAG_PSPEC,
                pspec_ptr,
                Some(pspec_finalizer),
                std::ptr::null_mut(),
            )?
        };
        ctx.set_prototype(&obj, &proto)?;

        let name = unsafe {
            let p = gi_bridge_pspec_get_name(pspec_ptr);
            if p.is_null() { "" } else { CStr::from_ptr(p).to_str().unwrap_or("") }
        };
        let nick = unsafe {
            let p = gi_bridge_pspec_get_nick(pspec_ptr);
            if p.is_null() { "" } else { CStr::from_ptr(p).to_str().unwrap_or("") }
        };
        let blurb = unsafe {
            let p = gi_bridge_pspec_get_blurb(pspec_ptr);
            if p.is_null() { "" } else { CStr::from_ptr(p).to_str().unwrap_or("") }
        };
        let flags = unsafe { gi_bridge_pspec_get_flags(pspec_ptr) };
        let value_type = unsafe { gi_bridge_pspec_get_value_type(pspec_ptr) };
        let owner_type = unsafe { gi_bridge_pspec_get_owner_type(pspec_ptr) };

        let mut def_bval = GiBridgeVal::default();
        let def_js = if unsafe { gi_bridge_pspec_get_default_value(pspec_ptr, &mut def_bval) } {
            let jv = self.bridge_val_to_js(ctx, &def_bval)?;
            if def_bval.owned || def_bval.tag == GiBridgeValTag::Boxed {
                unsafe { gi_bridge_val_clear(&mut def_bval) };
            }
            jv
        } else {
            ctx.null()?
        };

        let def_props = ctx.eval_script(
            r#"(function(obj, name, nick, blurb, flags, vtype, otype, defVal) {
                const mk = (v) => ({ value: v, writable: false, enumerable: false, configurable: true });
                Object.defineProperties(obj, {
                    name: mk(name),
                    nick: mk(nick),
                    _nick: mk(nick),
                    blurb: mk(blurb),
                    _blurb: mk(blurb),
                    flags: mk(flags),
                    value_type: mk(vtype),
                    owner_type: mk(otype),
                    default_value: mk(defVal),
                });
            })"#,
            "<gjs-wrap-pspec>",
        )?;
        let _ = ctx.call(
            &def_props,
            None,
            &[
                &obj,
                &ctx.make_string(name)?,
                &ctx.make_string(nick)?,
                &ctx.make_string(blurb)?,
                &ctx.make_f64(flags as f64)?,
                &self.wrap_gtype(ctx, value_type)?,
                &self.wrap_gtype(ctx, owner_type)?,
                &def_js,
            ],
        )?;
        Ok(obj)
    }

    fn ensure_toggle_wr_helpers(&self, ctx: &EngineContext) -> EngineResult<(GjsValueHandle, GjsValueHandle)> {
        {
            let inner = self.inner.borrow();
            if let (Some(n), Some(d)) = (inner.wr_new_fn, inner.wr_deref_fn) {
                return Ok((n, d));
            }
        }
        let new_fn = ctx.eval_script("(function(o) { return new WeakRef(o); })", "<gjs-wr-new>")?;
        let deref_fn = ctx.eval_script("(function(w) { return w.deref(); })", "<gjs-wr-deref>")?;
        let nh = new_fn.into_raw();
        let dh = deref_fn.into_raw();
        let mut inner = self.inner.borrow_mut();
        inner.wr_new_fn = Some(nh);
        inner.wr_deref_fn = Some(dh);
        Ok((nh, dh))
    }

    fn attach_toggle_ref_to_wrapper(
        &self,
        ctx: &EngineContext,
        js_obj: &JsValue,
        gobj_ptr: *mut c_void,
        take_existing_ref: bool,
    ) -> EngineResult<()> {
        let (wr_new_h, _) = self.ensure_toggle_wr_helpers(ctx)?;
        let wr_new_fn = ctx.wrap_retained(wr_new_h)?;
        let wr_val = ctx.call(&wr_new_fn, None, &[js_obj])?;

        let gt_for_label = unsafe { gi_bridge_gobject_get_type(gobj_ptr) };
        let type_label = {
            let raw_tname = if gt_for_label != 0 {
                unsafe {
                    let p = gi_bridge_gtype_name(gt_for_label);
                    if p.is_null() { None } else { Some(CStr::from_ptr(p).to_string_lossy().into_owned()) }
                }
            } else {
                None
            };
            let mut ns_p: *mut c_char = std::ptr::null_mut();
            let mut nm_p: *mut c_char = std::ptr::null_mut();
            if gt_for_label != 0
                && unsafe { gi_bridge_find_exact_gtype_info(gt_for_label, &mut ns_p, &mut nm_p) }
            {
                let ns = unsafe { take_c_err(ns_p) };
                let nm = unsafe { take_c_err(nm_p) };
                if !ns.is_empty() && !nm.is_empty() {
                    format!("{ns}.{nm}")
                } else {
                    raw_tname.unwrap_or_else(|| "GObject".into())
                }
            } else {
                raw_tname.unwrap_or_else(|| "GObject".into())
            }
        };

        let already_disposed = unsafe { gi_bridge_gobject_is_disposed(gobj_ptr) };
        let toggle_token = NEXT_TOGGLE_TOKEN.fetch_add(1, Ordering::Relaxed);
        let shared = Arc::new(ToggleShared {
            finalized: AtomicBool::new(false),
            c_finalized: AtomicBool::new(false),
            disposed: AtomicBool::new(already_disposed),
        });
        let owner_thread = std::thread::current().id();
        let data = Box::new(ToggleWrapperData {
            gobj_ptr,
            toggle_token,
            toggle_handle: Cell::new(std::ptr::null_mut()),
            ctx_weak: ctx.downgrade(),
            gi_weak: Rc::downgrade(&self.inner),
            weakref_handle: Cell::new(wr_val.into_raw()),
            strong_handle: Cell::new(GJS_VALUE_HANDLE_INVALID),
            shared: shared.clone(),
            finalized_warned: Cell::new(false),
            weak_installed: Cell::new(false),
            proxy_installed: Cell::new(false),
            type_label,
        });
        let data_raw = Box::into_raw(data);

        // Attach native pointer + finalizer to JS wrapper first
        let set_res = unsafe {
            ctx.set_native_ptr(
                js_obj,
                CLASS_TAG_GOBJECT,
                gobj_ptr,
                Some(gobject_toggle_finalizer),
                data_raw as *mut c_void,
            )
        };
        if let Err(e) = set_res {
            unsafe {
                let d = Box::from_raw(data_raw);
                let wh = d.weakref_handle.replace(GJS_VALUE_HANDLE_INVALID);
                if wh != GJS_VALUE_HANDLE_INVALID {
                    (ctx.vt().value_release)(ctx.raw(), wh);
                }
            }
            return Err(e);
        }

        // Register in per-context identity table
        self.inner
            .borrow_mut()
            .gobject_wrappers
            .insert(gobj_ptr as usize, data_raw as usize);

        // Attach GLib toggle reference BEFORE registering `toggle_token` in TOGGLE_REGISTRY
        // so any re-entrant notify during the ref -> toggle_ref handoff is cleanly ignored.
        let token_ptr = toggle_token as *mut c_void;
        let th = unsafe {
            gi_bridge_gobject_attach_toggle_ref(
                gobj_ptr,
                take_existing_ref,
                gobject_toggle_notify,
                token_ptr,
            )
        };
        if let Ok(mut map) = toggle_registry().lock() {
            map.insert(
                toggle_token,
                ToggleRegistryEntry {
                    owner_thread,
                    shared,
                    data_ptr: data_raw as usize,
                },
            );
        }
        unsafe {
            (*data_raw).toggle_handle.set(th);
            gi_bridge_gobject_add_weak_notify(gobj_ptr, gobject_weak_notify, token_ptr);
            gi_bridge_gobject_set_finalize_notify(
                gobj_ptr,
                gobject_finalize_notify,
                token_ptr,
            );
            (*data_raw).weak_installed.set(true);
        }

        // If C already holds another ref (refcount > 1), strongly root the JS wrapper now!
        let rc = unsafe { gi_bridge_gobject_ref_count(gobj_ptr) };
        if rc > 1 {
            unsafe {
                (*data_raw).strong_handle.set(js_obj.clone().into_raw());
            }
        }
        Ok(())
    }

    fn warn_if_disposed(&self, ptr: *mut c_void, action: &str) -> DisposedState {
        if ptr.is_null() {
            return DisposedState::Alive;
        }
        let entry = self.inner.borrow().gobject_wrappers.get(&(ptr as usize)).copied();
        if let Some(data_addr) = entry {
            let data = unsafe { &*(data_addr as *const ToggleWrapperData) };
            if data.shared.c_finalized.load(Ordering::Acquire) {
                let msg = format!(
                    "Object {} (0x{:x}), has been already finalized — impossible to {}. This might be caused by the object having been destroyed from C code using something such as destroy(), dispose(), or remove() vfuncs.",
                    data.type_label,
                    ptr as usize,
                    action
                );
                let c_msg = CString::new(msg).unwrap_or_default();
                unsafe { gi_bridge_log_gjs_critical(c_msg.as_ptr()) };
                return DisposedState::Finalized;
            }
            if data.shared.disposed.load(Ordering::Acquire) {
                let msg = format!(
                    "Object {} (0x{:x}), has been already disposed — impossible to {}. This might be caused by the object having been destroyed from C code using something such as destroy(), dispose(), or remove() vfuncs.",
                    data.type_label,
                    ptr as usize,
                    action
                );
                let c_msg = CString::new(msg).unwrap_or_default();
                unsafe { gi_bridge_log_gjs_critical(c_msg.as_ptr()) };
                return DisposedState::Disposed;
            }
        }
        DisposedState::Alive
    }

    fn maybe_install_disposed_proxy(&self, ctx: &EngineContext, js_obj: &JsValue, ptr: *mut c_void) {
        if ptr.is_null() {
            return;
        }
        let data_addr_opt = {
            let inner = self.inner.borrow();
            inner.gobject_wrappers.get(&(ptr as usize)).and_then(|&data_addr| {
                let data = unsafe { &*(data_addr as *const ToggleWrapperData) };
                if data.shared.disposed.load(Ordering::Acquire) && !data.proxy_installed.replace(true) {
                    Some(data_addr)
                } else {
                    None
                }
            })
        };
        let Some(_data_addr) = data_addr_opt else {
            return;
        };
        let gi_p = self.clone();
        let ptr_addr = ptr as usize;
        let Ok(log_crit) = ctx.make_function("__gjs_disposed_crit", move |inv| {
            gi_p.warn_if_disposed(ptr_addr as *mut c_void, "set any property on it");
            inv.ctx.undefined()
        }) else {
            return;
        };
        if let Ok(installer) = ctx.eval_script(
            r#"(function(obj, logCritical) {
                const origProto = Object.getPrototypeOf(obj);
                if (!origProto) return;
                const disposedProto = new Proxy(origProto, {
                    set(target, prop, value, receiver) {
                        if (!(prop in target)) {
                            logCritical();
                            return true;
                        }
                        return Reflect.set(target, prop, value, receiver);
                    }
                });
                Object.setPrototypeOf(obj, disposedProto);
            })"#,
            "<gjs-disposed-proxy>",
        ) {
            let _ = ctx.call(&installer, None, &[js_obj, &log_crit]);
        }
    }

    fn construct_gobject_on_this(
        &self,
        ctx: &EngineContext,
        this_val: &JsValue,
        fallback_gtype: u64,
        bag_opt: Option<&JsValue>,
    ) -> EngineResult<()> {
        let mut target_gtype = fallback_gtype;
        if let Ok(ctor_prop) = this_val.get_property("constructor") {
            let has_own_gtype = ctx
                .eval_script(
                    "(function(c) { return !!(c && Object.prototype.hasOwnProperty.call(c, '$gtype')); })",
                    "<gjs-check-own-gtype>",
                )
                .and_then(|f| ctx.call(&f, None, &[&ctor_prop]))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if !has_own_gtype {
                return Err(EngineError::Status(
                    GjsStatus::ErrType,
                    "Tried to construct an object without a GType; are you missing a call to GObject.registerClass()?".into(),
                ));
            }
            if let Some(gt) = extract_gtype_from_js(&ctor_prop) {
                if gt > 0 {
                    target_gtype = gt;
                }
            }
        }
        if target_gtype == 0 {
            target_gtype = unsafe { gi_bridge_gtype_object() };
        }

        let jsobj_props = self
            .inner
            .borrow()
            .jsobject_props_by_gtype
            .get(&target_gtype)
            .cloned();
        let mut jsobj_init: Vec<(GjsValueHandle, JsValue)> = Vec::new();

        let mut c_names: Vec<CString> = Vec::new();
        let mut prop_vals: Vec<GiBridgeVal> = Vec::new();
        let mut keepers: Vec<BridgeKeeper> = Vec::new();
        if let Some(bag) = bag_opt {
            if !bag.is_undefined() && !bag.is_null() {
                let is_plain = bag.kind() == GjsValueKind::Object
                    && ctx.get_native_ptr(bag, CLASS_TAG_GOBJECT).is_err()
                    && ctx.get_native_ptr(bag, CLASS_TAG_BOXED).is_err()
                    && ctx.get_native_ptr(bag, CLASS_TAG_GTYPE).is_err()
                    && ctx.get_native_ptr(bag, CLASS_TAG_PSPEC).is_err()
                    && ctx
                        .eval_script(
                            "(function(o) { const p = Object.getPrototypeOf(o); return p === Object.prototype || p === null; })",
                            "<gjs-check-plain-bag>",
                        )
                        .and_then(|f| ctx.call(&f, None, &[bag]))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                if !is_plain {
                    return Err(EngineError::Status(
                        GjsStatus::ErrType,
                        "Argument to the constructor should be a plain JS object with properties to set".into(),
                    ));
                }
                let keys = ctx.own_keys(bag)?;
                for k in keys {
                    let v = bag.get_property(&k)?;
                    if let Some(ref jps) = jsobj_props {
                        let kebab = to_kebab_case(&k);
                        if let Some((_, map_h)) = jps.iter().find(|(kn, _)| *kn == kebab) {
                            if !matches!(
                                v.kind(),
                                GjsValueKind::Null | GjsValueKind::Object | GjsValueKind::Function | GjsValueKind::Array
                            ) {
                                return Err(EngineError::Status(
                                    GjsStatus::ErrType,
                                    "JSObject expected".into(),
                                ));
                            }
                            jsobj_init.push((*map_h, v));
                            continue;
                        }
                    }
                    let (bv, keep) = self.js_to_bridge_val(&v)?;
                    c_names.push(CString::new(k.as_str()).unwrap_or_default());
                    prop_vals.push(bv);
                    keepers.push(keep);
                }
            }
        }
        let name_ptrs: Vec<*const c_char> = c_names.iter().map(|s| s.as_ptr()).collect();
        let mut err: *mut c_char = std::ptr::null_mut();
        let prev_ctor_this = CONSTRUCTING_JS_THIS.with(|c| {
            c.borrow_mut().replace((ctx.downgrade(), this_val.clone().into_raw()))
        });
        let gobj = unsafe {
            gi_bridge_gobject_new(
                target_gtype,
                if name_ptrs.is_empty() {
                    std::ptr::null()
                } else {
                    name_ptrs.as_ptr()
                },
                if prop_vals.is_empty() {
                    std::ptr::null()
                } else {
                    prop_vals.as_ptr()
                },
                prop_vals.len(),
                &mut err,
            )
        };
        if let Some((cw, h)) = CONSTRUCTING_JS_THIS.with(|c| {
            let old = c.borrow_mut().take();
            *c.borrow_mut() = prev_ctor_this;
            old
        }) {
            if let Some(c2) = cw.upgrade() {
                unsafe { (c2.vt().value_release)(c2.raw(), h) };
            }
        }
        drop(keepers);
        drop(c_names);

        if gobj.is_null() {
            let msg = unsafe { take_c_err(err) };
            return Err(EngineError::Status(GjsStatus::ErrException, msg));
        }

        self.attach_toggle_ref_to_wrapper(ctx, this_val, gobj, true)?;

        for (map_h, val) in jsobj_init {
            if let Ok(map_obj) = ctx.wrap_retained(map_h) {
                if let Ok(set_fn) = map_obj.get_property("set") {
                    let _ = ctx.call(&set_fn, Some(&map_obj), &[this_val, &val]);
                }
            }
        }

        // Invoke optional GNOME GJS `_instance_init()` hook after C GObject initialization
        if let Ok(inst_init) = this_val.get_property("_instance_init") {
            if let Some(callable_ii) = self.normalize_callable(ctx, &inst_init)? {
                ctx.call(&callable_ii, Some(this_val), &[])?;
            }
        }
        Ok(())
    }

    fn install_gobject_base_methods(&self, ctx: &EngineContext, proto: &JsValue) -> EngineResult<()> {
        // _init(params) — constructs the underlying C GObject if not yet initialized
        // (supporting GJS `super._init(params)` in subclasses), or updates properties if already initialized.
        let gi_init = self.clone();
        let init_fn = ctx.make_function("_init", move |inv| {
            if inv.args.len() > 1 {
                let c_msg = CString::new("Too many arguments to GObject._init: expected at most 1").unwrap_or_default();
                unsafe { gi_bridge_emit_gjs_message(c_msg.as_ptr()) };
            }
            if let Ok(ptr) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT) {
                if let Some(bag) = inv.args.first() {
                    if bag.kind() == GjsValueKind::Object {
                        let keys = inv.ctx.own_keys(bag)?;
                        for k in keys {
                            let v = bag.get_property(&k)?;
                            let (bval, _keep) = gi_init.js_to_bridge_val(&v)?;
                            let ck = CString::new(k.as_str()).unwrap_or_default();
                            let mut err: *mut c_char = std::ptr::null_mut();
                            let ok = unsafe {
                                gi_bridge_gobject_set_property(ptr, ck.as_ptr(), &bval, &mut err)
                            };
                            if !ok && !err.is_null() {
                                unsafe { gi_bridge_free_str(err) };
                            }
                        }
                    }
                }
            } else {
                gi_init.construct_gobject_on_this(inv.ctx, &inv.this_val, 0, inv.args.first())?;
            }
            Ok(inv.this_val.clone())
        })?;
        proto.set_property("_init", &init_fn)?;

        // GJS `GObject.Object.prototype.set(params)`, `connectObject(...args)`, and `disconnectObject(obj)`
        let install_modern_helpers = ctx.eval_script(
            r#"(function(proto) {
                proto.set = function set(params) {
                    if (params && typeof params === 'object') {
                        Object.assign(this, params);
                    }
                };

                const tracker = new WeakMap(); // emitter -> WeakMap(owner -> number[])

                proto.connectObject = function connectObject(...args) {
                    if (args.length < 2) {
                        throw new TypeError('connectObject requires at least a signal name and callback');
                    }
                    let owner = this;
                    let end = args.length;
                    const last = args[end - 1];
                    if (last !== null && typeof last === 'object') {
                        owner = last;
                        end -= 1;
                    }
                    let ownerMap = tracker.get(this);
                    if (!ownerMap) {
                        ownerMap = new WeakMap();
                        tracker.set(this, ownerMap);
                    }
                    let ids = ownerMap.get(owner);
                    if (!ids) {
                        ids = [];
                        ownerMap.set(owner, ids);
                    }
                    let i = 0;
                    while (i < end) {
                        const sigName = args[i++];
                        const handler = args[i++];
                        if (typeof sigName !== 'string' || typeof handler !== 'function') {
                            throw new TypeError('connectObject expects (signalName, callback[, flags], ..., targetObj)');
                        }
                        let flags = 0;
                        if (i < end && typeof args[i] === 'number') {
                            flags = args[i++];
                        }
                        const after = (flags & 1) !== 0;
                        const swapped = (flags & 2) !== 0;
                        const fn = swapped
                            ? function(_emitter, ...rest) { return handler.call(owner, ...rest); }
                            : handler;
                        const id = after ? this.connect_after(sigName, fn) : this.connect(sigName, fn);
                        ids.push(id);
                    }
                };

                proto.disconnectObject = function disconnectObject(obj) {
                    const owner = (obj !== undefined && obj !== null) ? obj : this;
                    const ownerMap = tracker.get(this);
                    if (!ownerMap) return;
                    const ids = ownerMap.get(owner);
                    if (!ids) return;
                    for (const id of ids) {
                        this.disconnect(id);
                    }
                    ownerMap.delete(owner);
                };

                const hookUpVfuncSym = Symbol.for('gjs.hook_up_vfunc');
                const gobjProtoSym = Symbol.for('gjs.gobject_prototype');
                Object.defineProperty(proto, hookUpVfuncSym, {
                    value: function hook_up_vfunc(name, func) {
                        if (typeof name !== 'string' || typeof func !== 'function') {
                            throw new TypeError('hook_up_vfunc requires (string, function)');
                        }
                        const key = name.startsWith('vfunc_') ? name : ('vfunc_' + name);
                        Object.defineProperty(this, key, {
                            value: func,
                            writable: true,
                            configurable: true,
                            enumerable: false,
                        });
                    },
                    writable: true,
                    configurable: true,
                    enumerable: false,
                });
                Object.defineProperty(proto, gobjProtoSym, {
                    get() { return this; },
                    configurable: true,
                    enumerable: false,
                });
            })"#,
            "<gjs-gobject-connect-object>",
        )?;
        let _ = ctx.call(&install_modern_helpers, None, &[proto])?;

        let gi_tostr = self.clone();
        let to_string_fn = ctx.make_function("toString", move |inv| {
            if let Ok(ptr) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT) {
                let (state_prefix, label) = {
                    let inner = gi_tostr.inner.borrow();
                    if let Some(&data_addr) = inner.gobject_wrappers.get(&(ptr as usize)) {
                        let data = unsafe { &*(data_addr as *const ToggleWrapperData) };
                        let pfx = if data.shared.c_finalized.load(Ordering::Acquire) {
                            "(FINALIZED) "
                        } else if data.shared.disposed.load(Ordering::Acquire) {
                            "(DISPOSED) "
                        } else {
                            ""
                        };
                        (pfx, data.type_label.clone())
                    } else {
                        let gt = unsafe { gi_bridge_gobject_get_type(ptr) };
                        let tname = unsafe {
                            let p = gi_bridge_gtype_name(gt);
                            if p.is_null() {
                                "GObject".to_string()
                            } else {
                                CStr::from_ptr(p).to_string_lossy().into_owned()
                            }
                        };
                        ("", tname)
                    }
                };
                let kind_key = if label.contains('.') { "GIName" } else { "GType" };
                let ptr_hex = format!("{:x}", ptr as usize);
                let js_hex = format!("{:x}", inv.this_val.raw() as usize);
                return inv.ctx.make_string(&format!(
                    "[object {state_prefix}instance wrapper {kind_key}:{label} jsobj@0x{js_hex} native@0x{ptr_hex}]"
                ));
            }
            inv.ctx.make_string("[object GObject.Object]")
        })?;
        proto.set_property("toString", &to_string_fn)?;

        // connect(signal, callback) & connect_after(signal, callback)
        for (fname, after) in [("connect", false), ("connect_after", true)] {
            let gi_conn = self.clone();
            let f = ctx.make_function(fname, move |inv| {
                let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                if gi_conn.warn_if_disposed(ptr, "connect to any signal on it") != DisposedState::Alive {
                    return inv.ctx.make_i32(0);
                }
                if inv.args.len() < 2 {
                    return Err(EngineError::Status(
                        GjsStatus::ErrInvalidArg,
                        "connect(signalName, callback) requires 2 arguments".into(),
                    ));
                }
                let sig_name = inv.args[0].to_js_string()?;
                let Some(cb_fn) = gi_conn.normalize_callable(inv.ctx, &inv.args[1])? else {
                    return Err(EngineError::Status(
                        GjsStatus::ErrType,
                        "signal callback must be a function".into(),
                    ));
                };
                let id = gi_conn.connect_signal_js(inv.ctx, ptr, &inv.this_val, &sig_name, cb_fn, after)?;
                inv.ctx.make_f64(id as f64)
            })?;
            proto.set_property(fname, &f)?;
        }

        // disconnect(handler_id)
        let gi_disc = self.clone();
        let disc_fn = ctx.make_function("disconnect", move |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            if gi_disc.warn_if_disposed(ptr, "disconnect any signal on it") != DisposedState::Alive {
                return inv.ctx.undefined();
            }
            if let Some(arg) = inv.args.first() {
                let id = arg.as_f64()? as u64;
                unsafe { gi_bridge_signal_disconnect(ptr, id) };
            }
            inv.ctx.undefined()
        })?;
        proto.set_property("disconnect", &disc_fn)?;

        // Wrap connect / connect_after / disconnect with a per-instance WeakMap registry for
        // `GObject.signal_handler_find` & `signal_handlers_*_matched`, plus `connect_object`.
        let wrap_sig_registry = ctx.eval_script(
            r#"(function(proto) {
                const regSym = Symbol.for('gjs.signal_registry');
                let reg = globalThis[regSym];
                if (!reg) {
                    reg = new WeakMap(); // instance -> Array<{ id, signalId, detail, func }>
                    Object.defineProperty(globalThis, regSym, {
                        value: reg,
                        writable: false,
                        enumerable: false,
                        configurable: true,
                    });
                }
                const origConnect = proto.connect;
                const origConnectAfter = proto.connect_after;
                const origDisconnect = proto.disconnect;
                function parseSig(sig) {
                    const s = String(sig);
                    const idx = s.indexOf('::');
                    if (idx >= 0) {
                        return [s.slice(0, idx).replace(/_/g, '-'), s.slice(idx + 2)];
                    }
                    return [s.replace(/_/g, '-'), ''];
                }
                function record(inst, id, sig, cb) {
                    if (!id) return id;
                    const [signalId, detail] = parseSig(sig);
                    let list = reg.get(inst);
                    if (!list) {
                        list = [];
                        reg.set(inst, list);
                    }
                    list.push({ id, signalId, detail, func: cb });
                    return id;
                }
                proto.connect = function connect(sig, cb) {
                    const id = origConnect.call(this, sig, cb);
                    return record(this, id, sig, cb);
                };
                proto.connect_after = function connect_after(sig, cb) {
                    const id = origConnectAfter.call(this, sig, cb);
                    return record(this, id, sig, cb);
                };
                proto.disconnect = function disconnect(id) {
                    const list = reg.get(this);
                    if (list) {
                        const i = list.findIndex(e => e.id === id);
                        if (i >= 0) list.splice(i, 1);
                    }
                    return origDisconnect.call(this, id);
                };

                // GObject.Object.prototype.connect_object(sig, cb, target, flags)
                // Keeps `cb` alive only as long as `target` is alive (WeakMap keyed by `target`)
                // so cyclic `cb.target = target` does not prevent GC of `target`.
                const targetKeep = new WeakMap();
                proto.connect_object = function connect_object(sig, cb, target, flags = 0) {
                    if (typeof cb !== 'function') {
                        throw new TypeError('connect_object callback must be a function');
                    }
                    const after = (flags & 1) !== 0;
                    const swapped = (flags & 2) !== 0;
                    if (!target || (typeof target !== 'object' && typeof target !== 'function')) {
                        return after ? this.connect_after(sig, cb) : this.connect(sig, cb);
                    }
                    let kept = targetKeep.get(target);
                    if (!kept) {
                        kept = [];
                        targetKeep.set(target, kept);
                    }
                    kept.push(cb);
                    const tRef = new WeakRef(target);
                    const cRef = new WeakRef(cb);
                    let id = 0;
                    const wrapper = function(...args) {
                        const t = tRef.deref();
                        const f = cRef.deref();
                        if (!t || !f) {
                            if (id) {
                                try { this.disconnect(id); } catch (_) {}
                            }
                            return undefined;
                        }
                        return swapped ? f.apply(t, args) : f.apply(this, args);
                    };
                    id = after ? this.connect_after(sig, wrapper) : this.connect(sig, wrapper);
                    return id;
                };
            })"#,
            "<gjs-signal-registry>",
        )?;
        let _ = ctx.call(&wrap_sig_registry, None, &[proto])?;

        // GObject.Object.prototype.bind_property_full(sourceProp, target, targetProp, flags, toCb, fromCb)
        let gi_bpf = self.clone();
        let bind_prop_full_fn = ctx.make_function("bind_property_full", move |inv| {
            let src_ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            if inv.args.len() < 4 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "bind_property_full requires at least 4 arguments".into(),
                ));
            }
            let src_prop = inv.args[0].to_js_string()?;
            let tgt_ptr = inv.ctx.get_native_ptr(&inv.args[1], CLASS_TAG_GOBJECT)?;
            let tgt_prop = inv.args[2].to_js_string()?;
            let flags = inv.args[3].as_f64().unwrap_or(0.0) as u32;
            let to_cb_js = inv.args.get(4).filter(|v| v.kind() == GjsValueKind::Function).cloned();
            let from_cb_js = inv.args.get(5).filter(|v| v.kind() == GjsValueKind::Function).cloned();

            let (to_fn, to_ud, to_dest) = gi_bpf.make_bind_transform_cb(inv.ctx, to_cb_js);
            let (from_fn, from_ud, from_dest) = gi_bpf.make_bind_transform_cb(inv.ctx, from_cb_js);
            let c_sp = CString::new(src_prop).unwrap_or_default();
            let c_tp = CString::new(tgt_prop).unwrap_or_default();
            let b_ptr = unsafe {
                gi_bridge_bind_property_full(
                    src_ptr,
                    c_sp.as_ptr(),
                    tgt_ptr,
                    c_tp.as_ptr(),
                    flags,
                    to_fn,
                    to_ud,
                    to_dest,
                    from_fn,
                    from_ud,
                    from_dest,
                )
            };
            if b_ptr.is_null() {
                inv.ctx.null()
            } else {
                gi_bpf.wrap_gobject(inv.ctx, b_ptr, true)
            }
        })?;
        proto.set_property("bind_property_full", &bind_prop_full_fn)?;

        // block_signal_handler / unblock_signal_handler
        let gi_blk = self.clone();
        let block_fn = ctx.make_function("block_signal_handler", move |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            if gi_blk.warn_if_disposed(ptr, "block any signal on it") != DisposedState::Alive {
                return inv.ctx.undefined();
            }
            if let Some(arg) = inv.args.first() {
                let id = arg.as_f64()? as u64;
                unsafe { gi_bridge_signal_block(ptr, id) };
            }
            inv.ctx.undefined()
        })?;
        proto.set_property("block_signal_handler", &block_fn)?;

        let gi_ublk = self.clone();
        let unblock_fn = ctx.make_function("unblock_signal_handler", move |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            if gi_ublk.warn_if_disposed(ptr, "unblock any signal on it") != DisposedState::Alive {
                return inv.ctx.undefined();
            }
            if let Some(arg) = inv.args.first() {
                let id = arg.as_f64()? as u64;
                unsafe { gi_bridge_signal_unblock(ptr, id) };
            }
            inv.ctx.undefined()
        })?;
        proto.set_property("unblock_signal_handler", &unblock_fn)?;

        // emit(signal, ...args)
        let gi_emit = self.clone();
        let emit_fn = ctx.make_function("emit", move |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            if gi_emit.warn_if_disposed(ptr, "emit any signal on it") != DisposedState::Alive {
                return inv.ctx.undefined();
            }
            if inv.args.is_empty() {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "emit(signalName, ...args) requires signal name".into(),
                ));
            }
            let sig_name = inv.args[0].to_js_string()?;
            let c_sig = CString::new(sig_name.as_str()).unwrap_or_default();
            let jsobj_gt = unsafe { gi_bridge_gtype_jsobject() };
            let mut param_gtypes = [0u64; 16];
            let mut n_sig_params = 0usize;
            let mut ret_gtype = 0u64;
            let _ = unsafe {
                gi_bridge_signal_query_types(
                    ptr,
                    c_sig.as_ptr(),
                    param_gtypes.as_mut_ptr(),
                    16,
                    &mut n_sig_params,
                    &mut ret_gtype,
                )
            };
            let n_extra = inv.args.len() - 1;
            let mut bvals_stack = [GiBridgeVal::default(); 16];
            let mut keepers_stack: [BridgeKeeper; 16] = std::array::from_fn(|_| BridgeKeeper::None);
            let use_n = n_extra.min(16);
            for i in 0..use_n {
                let arg = &inv.args[i + 1];
                if i < n_sig_params && param_gtypes[i] == jsobj_gt {
                    match arg.kind() {
                        GjsValueKind::Null => {
                            let mut bv = GiBridgeVal::default();
                            bv.tag = GiBridgeValTag::Pointer;
                            bv.ptr_val = std::ptr::null_mut();
                            bv.gtype_val = jsobj_gt;
                            bvals_stack[i] = bv;
                        }
                        GjsValueKind::Object | GjsValueKind::Function | GjsValueKind::Array => {
                            let mut bv = GiBridgeVal::default();
                            bv.tag = GiBridgeValTag::Pointer;
                            bv.ptr_val = (arg.raw() as usize) as *mut c_void;
                            bv.gtype_val = jsobj_gt;
                            bvals_stack[i] = bv;
                        }
                        _ => {
                            return Err(EngineError::Status(
                                GjsStatus::ErrType,
                                "JSObject expected".into(),
                            ));
                        }
                    }
                    continue;
                }
                let (bv, keep) = gi_emit.js_to_bridge_val(arg)?;
                bvals_stack[i] = bv;
                keepers_stack[i] = keep;
            }
            let mut ret = GiBridgeVal::default();
            let mut err: *mut c_char = std::ptr::null_mut();
            let ok = unsafe {
                gi_bridge_signal_emit(
                    ptr,
                    c_sig.as_ptr(),
                    if use_n == 0 {
                        std::ptr::null()
                    } else {
                        bvals_stack.as_ptr()
                    },
                    use_n,
                    &mut ret,
                    &mut err,
                )
            };
            if !ok {
                drop(keepers_stack);
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            let js_ret = if ret_gtype == jsobj_gt {
                if ret.ptr_val.is_null() {
                    inv.ctx.null()?
                } else {
                    let h = ret.ptr_val as usize as GjsValueHandle;
                    let wrapped = inv.ctx.wrap_retained(h)?;
                    unsafe { (inv.ctx.vt().value_release)(inv.ctx.raw(), h) };
                    wrapped
                }
            } else {
                gi_emit.bridge_val_to_js(inv.ctx, &ret)?
            };
            if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                unsafe { gi_bridge_val_clear(&mut ret) };
            }
            drop(keepers_stack);
            Ok(js_ret)
        })?;
        proto.set_property("emit", &emit_fn)?;

        // get_property(prop_name[, gvalue]) & set_property(prop_name, value)
        // Overrides raw GI g_object_{get,set}_property (which expect a C GValue*)
        // so both direct JS values AND GObject.Value work cleanly without crashing.
        let gi_getp = self.clone();
        let get_prop_fn = ctx.make_function("get_property", move |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            let prop_name = inv
                .args
                .first()
                .ok_or_else(|| {
                    EngineError::Status(
                        GjsStatus::ErrInvalidArg,
                        "get_property(propName[, gvalue]) requires property name".into(),
                    )
                })?
                .to_js_string()?;
            let c_prop = CString::new(prop_name.as_str()).unwrap_or_default();
            if let Some(gv_arg) = inv.args.get(1) {
                if let Ok(hp) = inv.ctx.get_native_ptr(gv_arg, CLASS_TAG_BOXED) {
                    let holder = unsafe { &*(hp as *const BoxedHolder) };
                    if holder.gtype == unsafe { gi_bridge_gtype_value() } && !holder.ptr.is_null() {
                        let mut err: *mut c_char = std::ptr::null_mut();
                        let ok = unsafe {
                            gi_bridge_gobject_get_property_gvalue(
                                ptr,
                                c_prop.as_ptr(),
                                holder.ptr,
                                &mut err,
                            )
                        };
                        if !ok {
                            let msg = unsafe { take_c_err(err) };
                            return Err(EngineError::Status(GjsStatus::ErrException, msg));
                        }
                        return inv.ctx.undefined();
                    }
                }
            }
            let mut bval = GiBridgeVal::default();
            let mut err: *mut c_char = std::ptr::null_mut();
            let ok = unsafe {
                gi_bridge_gobject_get_property(ptr, c_prop.as_ptr(), &mut bval, &mut err)
            };
            if !ok {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            let jsv = gi_getp.bridge_val_to_js(inv.ctx, &bval)?;
            if bval.owned || bval.tag == GiBridgeValTag::Boxed {
                unsafe { gi_bridge_val_clear(&mut bval) };
            }
            Ok(jsv)
        })?;
        proto.set_property("get_property", &get_prop_fn)?;

        let gi_setp = self.clone();
        let set_prop_fn = ctx.make_function("set_property", move |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            if inv.args.len() < 2 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "set_property(propName, value) requires 2 arguments".into(),
                ));
            }
            let prop_name = inv.args[0].to_js_string()?;
            let c_prop = CString::new(prop_name.as_str()).unwrap_or_default();
            let val_arg = &inv.args[1];
            if let Ok(hp) = inv.ctx.get_native_ptr(val_arg, CLASS_TAG_BOXED) {
                let holder = unsafe { &*(hp as *const BoxedHolder) };
                if holder.gtype == unsafe { gi_bridge_gtype_value() } && !holder.ptr.is_null() {
                    let mut err: *mut c_char = std::ptr::null_mut();
                    let ok = unsafe {
                        gi_bridge_gobject_set_property_gvalue(
                            ptr,
                            c_prop.as_ptr(),
                            holder.ptr,
                            &mut err,
                        )
                    };
                    if !ok {
                        let msg = unsafe { take_c_err(err) };
                        return Err(EngineError::Status(GjsStatus::ErrException, msg));
                    }
                    return inv.ctx.undefined();
                }
            }
            let (bval, _keep) = gi_setp.js_to_bridge_val(val_arg)?;
            let mut err: *mut c_char = std::ptr::null_mut();
            let ok = unsafe {
                gi_bridge_gobject_set_property(ptr, c_prop.as_ptr(), &bval, &mut err)
            };
            if !ok {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            inv.ctx.undefined()
        })?;
        proto.set_property("set_property", &set_prop_fn)?;

        // notify(prop_name)
        let notify_fn = ctx.make_function("notify", |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            if let Some(a) = inv.args.first() {
                let prop = a.to_js_string()?;
                let cp = CString::new(prop.as_str()).unwrap_or_default();
                unsafe { gi_bridge_gobject_notify(ptr, cp.as_ptr()) };
            }
            inv.ctx.undefined()
        })?;
        proto.set_property("notify", &notify_fn)?;

        Ok(())
    }

    pub fn wrap_gobject(
        &self,
        ctx: &EngineContext,
        ptr: *mut c_void,
        add_ref: bool,
    ) -> EngineResult<JsValue> {
        if ptr.is_null() {
            return ctx.null();
        }
        let gtype = unsafe { gi_bridge_gobject_get_type(ptr) };
        self.wrap_gobject_with_gtype(ctx, ptr, gtype, add_ref)
    }

    fn wrap_gobject_with_gtype(
        &self,
        ctx: &EngineContext,
        ptr: *mut c_void,
        gtype: u64,
        add_ref: bool,
    ) -> EngineResult<JsValue> {
        if ptr.is_null() {
            return ctx.null();
        }

        // 1. Check per-context wrapper identity cache first so C->JS roundtrips preserve
        //    the exact JS object and all its expando properties (e.g. `widget._tag`).
        let existing_ptr_opt = self.inner.borrow().gobject_wrappers.get(&(ptr as usize)).copied();
        if let Some(data_addr) = existing_ptr_opt {
            let data = unsafe { &*(data_addr as *const ToggleWrapperData) };
            if !data.shared.finalized.load(Ordering::Acquire)
                && !data.shared.c_finalized.load(Ordering::Acquire)
            {
                let sh = data.strong_handle.get();
                if sh != GJS_VALUE_HANDLE_INVALID {
                    if let Ok(existing_obj) = ctx.wrap_retained(sh) {
                        if !add_ref {
                            unsafe { gi_bridge_gobject_unref(ptr) };
                        }
                        return Ok(existing_obj);
                    }
                }
                let wh = data.weakref_handle.get();
                if wh != GJS_VALUE_HANDLE_INVALID {
                    if let Ok((_, deref_h)) = self.ensure_toggle_wr_helpers(ctx) {
                        if let (Ok(deref_fn), Ok(wr_obj)) =
                            (ctx.wrap_retained(deref_h), ctx.wrap_retained(wh))
                        {
                            if let Ok(existing_obj) = ctx.call(&deref_fn, None, &[&wr_obj]) {
                                if matches!(
                                    existing_obj.kind(),
                                    GjsValueKind::Object | GjsValueKind::Function
                                ) {
                                    if !add_ref {
                                        unsafe { gi_bridge_gobject_unref(ptr) };
                                    }
                                    if unsafe { gi_bridge_gobject_ref_count(ptr) } > 1
                                        && data.strong_handle.get() == GJS_VALUE_HANDLE_INVALID
                                    {
                                        data.strong_handle.set(existing_obj.clone().into_raw());
                                    }
                                    return Ok(existing_obj);
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2. Create a new JS wrapper with toggle-ref lifetime management.
        let actual_gtype = if gtype != 0 {
            gtype
        } else {
            unsafe { gi_bridge_gobject_get_type(ptr) }
        };
        let obj = ctx.make_object()?;
        let proto = self.resolve_proto_for_gtype(ctx, actual_gtype)?;
        ctx.set_prototype(&obj, &proto)?;
        self.attach_toggle_ref_to_wrapper(ctx, &obj, ptr, !add_ref)?;
        Ok(obj)
    }

    pub fn unwrap_gobject(&self, ctx: &EngineContext, val: &JsValue) -> EngineResult<*mut c_void> {
        ctx.get_native_ptr(val, CLASS_TAG_GOBJECT)
    }

    fn resolve_proto_for_gtype(&self, ctx: &EngineContext, gtype: u64) -> EngineResult<JsValue> {
        if let Some(&h) = self.inner.borrow().class_protos_by_gtype.get(&gtype) {
            return ctx.wrap_retained(h);
        }
        // Look up GI info (or implemented interface for concrete types like GLocalFile -> Gio.File)
        let mut ns_ptr: *mut c_char = std::ptr::null_mut();
        let mut name_ptr: *mut c_char = std::ptr::null_mut();
        if unsafe { gi_bridge_find_gtype_info(gtype, &mut ns_ptr, &mut name_ptr) } {
            let ns = unsafe { take_c_err(ns_ptr) };
            let name = unsafe { take_c_err(name_ptr) };
            if !ns.is_empty() && !name.is_empty() {
                let c_ns = CString::new(ns.as_str()).unwrap_or_default();
                let c_name = CString::new(name.as_str()).unwrap_or_default();
                let mut meta = GiBridgeInfoMeta {
                    name: std::ptr::null_mut(),
                    kind: GiBridgeInfoKind::Unknown,
                    gtype: 0,
                    is_constructor: false,
                    is_method: false,
                };
                let (canonical_gt, is_iface) = if unsafe {
                    gi_bridge_find_info_meta(c_ns.as_ptr(), c_name.as_ptr(), &mut meta)
                } {
                    let gt = meta.gtype;
                    let is_i = meta.kind == GiBridgeInfoKind::Interface;
                    unsafe { gi_bridge_free_info_meta(&mut meta) };
                    (gt, is_i)
                } else {
                    (gtype, false)
                };
                if let Ok(ctor) = self.build_object_class(ctx, &ns, &name, canonical_gt, is_iface) {
                    if let Ok(canonical_proto) = ctor.get_property("prototype") {
                        if gtype != canonical_gt && gtype != 0 {
                            // Concrete non-introspected class (e.g. GLocalFile implementing Gio.File):
                            // create a distinct subclass constructor/prototype inheriting from `canonical_proto`
                            // so `Gio._LocalFilePrototype` is distinct from `Gio.File.prototype` while
                            // preserving `instanceof`, prototype override inheritance, and shadowing.
                            let concrete_name = unsafe {
                                let p = gi_bridge_gtype_name(gtype);
                                if p.is_null() {
                                    "GjsConcreteGObject".to_string()
                                } else {
                                    CStr::from_ptr(p).to_string_lossy().into_owned()
                                }
                            };
                            let gobj_base_proto = self.ensure_gobject_base_proto(ctx)?;
                            let make_sub = ctx.eval_script(
                                r#"(function(cname, parentProto, gobjBaseProto, isIfaceParent, gtypeObj) {
                                    function ConcreteGObject() {
                                        throw new TypeError(`Cannot instantiate abstract/private GType ${cname}`);
                                    }
                                    Object.defineProperty(ConcreteGObject, 'name', { value: cname, configurable: true });
                                    if (isIfaceParent) {
                                        // Delegate interface methods with per-instance WeakMap overrides and
                                        // class-prototype shadowing/restoration matching GNOME GJS gi/object.cpp.
                                        const fallbackProto = new Proxy(Object.create(gobjBaseProto), {
                                            get(target, prop, receiver) {
                                                if (prop in parentProto) {
                                                    return Reflect.get(parentProto, prop, receiver);
                                                }
                                                return Reflect.get(target, prop, receiver);
                                            },
                                            has(target, prop) {
                                                return (prop in parentProto) || (prop in target);
                                            }
                                        });
                                        Object.setPrototypeOf(ConcreteGObject.prototype, fallbackProto);
                                        const instOverrides = new WeakMap();
                                        for (const prop of Object.getOwnPropertyNames(parentProto)) {
                                            if (prop === 'constructor' || prop === 'toString') continue;
                                            Object.defineProperty(ConcreteGObject.prototype, prop, {
                                                enumerable: true,
                                                configurable: true,
                                                get() {
                                                    if (this !== ConcreteGObject.prototype) {
                                                        const m = instOverrides.get(this);
                                                        if (m && Object.prototype.hasOwnProperty.call(m, prop)) {
                                                            return m[prop];
                                                        }
                                                    }
                                                    return parentProto[prop];
                                                },
                                                set(v) {
                                                    if (this === ConcreteGObject.prototype) {
                                                        Object.defineProperty(ConcreteGObject.prototype, prop, {
                                                            value: v,
                                                            writable: true,
                                                            enumerable: true,
                                                            configurable: true,
                                                        });
                                                        return;
                                                    }
                                                    let m = instOverrides.get(this);
                                                    if (v === parentProto[prop]) {
                                                        if (m) delete m[prop];
                                                    } else {
                                                        if (!m) {
                                                            m = Object.create(null);
                                                            instOverrides.set(this, m);
                                                        }
                                                        m[prop] = v;
                                                    }
                                                }
                                            });
                                        }
                                    } else {
                                        Object.setPrototypeOf(ConcreteGObject.prototype, parentProto);
                                    }
                                    ConcreteGObject.$gtype = gtypeObj;
                                    return ConcreteGObject.prototype;
                                })"#,
                                "<gjs-concrete-subproto>",
                            )?;
                            let gt_val = self.wrap_gtype(ctx, gtype)?;
                            let sub_proto = ctx.call(
                                &make_sub,
                                None,
                                &[
                                    &ctx.make_string(&concrete_name)?,
                                    &canonical_proto,
                                    &gobj_base_proto,
                                    &ctx.make_bool(is_iface)?,
                                    &gt_val,
                                ],
                            )?;
                            self.inner
                                .borrow_mut()
                                .class_protos_by_gtype
                                .insert(gtype, sub_proto.clone().into_raw());
                            let _ = self.install_gtype_property_accessors(ctx, &sub_proto, gtype);
                            return Ok(sub_proto);
                        }
                        self.inner
                            .borrow_mut()
                            .class_protos_by_gtype
                            .insert(gtype, canonical_proto.clone().into_raw());
                        return Ok(canonical_proto);
                    }
                }
            }
        }
        self.ensure_gobject_base_proto(ctx)
    }

    fn ensure_struct_proto(&self, ctx: &EngineContext, ns: &str, name: &str, gtype: u64) -> Option<JsValue> {
        let key = format!("{ns}.{name}");
        if let Some(&h) = self.inner.borrow().struct_protos_by_name.get(&key) {
            return ctx.wrap_retained(h).ok();
        }
        // Ensure namespace typelib is loaded before building struct class
        let c_ns = CString::new(ns).unwrap_or_default();
        let mut err: *mut c_char = std::ptr::null_mut();
        let _ = unsafe { gi_bridge_require(c_ns.as_ptr(), std::ptr::null(), &mut err) };
        if !err.is_null() {
            unsafe { gi_bridge_free_str(err) };
        }
        if let Ok(ctor) = self.build_struct_class(ctx, ns, name, gtype) {
            return ctor.get_property("prototype").ok();
        }
        None
    }

    fn wrap_boxed(
        &self,
        ctx: &EngineContext,
        gtype: u64,
        struct_key: Option<&str>,
        ptr: *mut c_void,
        owned: bool,
    ) -> EngineResult<JsValue> {
        self.wrap_boxed_with_buf(ctx, gtype, struct_key, ptr, owned, None)
    }

    fn wrap_boxed_with_buf(
        &self,
        ctx: &EngineContext,
        gtype: u64,
        struct_key: Option<&str>,
        ptr: *mut c_void,
        owned: bool,
        keep_buf: Option<Vec<u8>>,
    ) -> EngineResult<JsValue> {
        if ptr.is_null() {
            return ctx.null();
        }
        if struct_key == Some("Gdk.Atom") {
            let name_p = unsafe { gi_bridge_gdk_atom_name(ptr) };
            if name_p.is_null() {
                return ctx.null();
            }
            let name = unsafe { take_c_err(name_p) };
            if name == "NONE" || name.is_empty() {
                return ctx.null();
            }
            return ctx.make_string(&name);
        }
        let gtype_none = unsafe { gi_bridge_gtype_none() };
        let gtype_variant = unsafe { gi_bridge_gtype_variant() };
        let gtype_bytes = unsafe { gi_bridge_gtype_bytes() };
        let valid_gtype = if gtype != 0 && gtype != gtype_none {
            gtype
        } else {
            0
        };
        let holder = Box::into_raw(Box::new(BoxedHolder {
            gtype: valid_gtype,
            ptr,
            owned,
            keep_buf,
        })) as *mut c_void;
        let obj = unsafe {
            ctx.make_native_object(
                CLASS_TAG_BOXED,
                holder,
                Some(boxed_finalizer),
                std::ptr::null_mut(),
            )?
        };
        let proto_h = {
            let inner = self.inner.borrow();
            struct_key
                .and_then(|k| inner.struct_protos_by_name.get(k).copied())
                .or_else(|| {
                    if valid_gtype != 0 {
                        inner.struct_protos_by_gtype.get(&valid_gtype).copied()
                    } else {
                        None
                    }
                })
        };
        if let Some(ph) = proto_h {
            if let Ok(p) = ctx.wrap_retained(ph) {
                let _ = ctx.set_prototype(&obj, &p);
            }
        } else if valid_gtype == gtype_variant || struct_key == Some("GLib.Variant") {
            if let Some(p) = self.ensure_struct_proto(ctx, "GLib", "Variant", gtype_variant) {
                let _ = ctx.set_prototype(&obj, &p);
            }
        } else if valid_gtype == gtype_bytes || struct_key == Some("GLib.Bytes") {
            if let Some(p) = self.ensure_struct_proto(ctx, "GLib", "Bytes", gtype_bytes) {
                let _ = ctx.set_prototype(&obj, &p);
            }
        } else if let Some(k) = struct_key {
            if let Some((ns, name)) = k.split_once('.') {
                if let Some(p) = self.ensure_struct_proto(ctx, ns, name, valid_gtype) {
                    let _ = ctx.set_prototype(&obj, &p);
                }
            }
        } else if valid_gtype != 0 {
            let mut ns_p: *mut c_char = std::ptr::null_mut();
            let mut name_p: *mut c_char = std::ptr::null_mut();
            if unsafe { gi_bridge_find_exact_gtype_info(valid_gtype, &mut ns_p, &mut name_p) } {
                let ns = unsafe { take_c_err(ns_p) };
                let name = unsafe { take_c_err(name_p) };
                if !ns.is_empty() && !name.is_empty() {
                    if let Some(p) = self.ensure_struct_proto(ctx, &ns, &name, valid_gtype) {
                        let _ = ctx.set_prototype(&obj, &p);
                    }
                }
            }
        }
        Ok(obj)
    }

    fn make_js_uint8_array(&self, ctx: &EngineContext, bytes: &[u8]) -> EngineResult<JsValue> {
        ctx.make_uint8_array(bytes)
    }

    fn build_struct_class(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        struct_name: &str,
        gtype: u64,
    ) -> EngineResult<JsValue> {
        let full_key = format!("{namespace}.{struct_name}");
        if let Some(&h) = self.inner.borrow().struct_ctors_by_name.get(&full_key) {
            return ctx.wrap_retained(h);
        }

        // Special constructors for GLib.Variant, GLib.Bytes, and GObject.Value
        if namespace == "GLib" && struct_name == "Variant" {
            return self.build_glib_variant_class(ctx);
        }
        if namespace == "GLib" && struct_name == "Bytes" {
            return self.build_glib_bytes_class(ctx);
        }
        if namespace == "GObject" && struct_name == "Value" {
            return self.build_gobject_value_class(ctx);
        }

        let c_ns = CString::new(namespace).unwrap_or_default();
        let c_name = CString::new(struct_name).unwrap_or_default();
        let c_new = CString::new("new").unwrap();
        let compiled_new = unsafe {
            gi_bridge_compile_function(c_ns.as_ptr(), c_name.as_ptr(), c_new.as_ptr())
        } as usize;

        let ns_s = namespace.to_string();
        let name_s = struct_name.to_string();
        let gi = self.clone();

        let ctor = ctx.make_function(struct_name, move |inv| {
            // Check for copy construction (`new Struct(otherOfSameType)`):
            if inv.args.len() == 1 {
                if let Ok(hp) = inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_BOXED) {
                    let holder = unsafe { &*(hp as *const BoxedHolder) };
                    let expected_key = format!("{ns_s}.{name_s}");
                    let same_gtype = gtype != 0 && holder.gtype == gtype;
                    let same_proto = gi
                        .inner
                        .borrow()
                        .struct_protos_by_name
                        .get(&expected_key)
                        .and_then(|&ph| inv.ctx.wrap_retained(ph).ok())
                        .and_then(|p| {
                            inv.ctx
                                .eval_script("(function(o, p) { return Object.getPrototypeOf(o) === p; })", "<gjs-same-proto>")
                                .ok()
                                .and_then(|f| inv.ctx.call(&f, None, &[&inv.args[0], &p]).ok())
                                .and_then(|b| b.as_bool().ok())
                        })
                        .unwrap_or(false);
                    if (same_gtype || same_proto) && !holder.ptr.is_null() {
                        let c_ns2 = CString::new(ns_s.as_str()).unwrap_or_default();
                        let c_owner2 = CString::new(name_s.as_str()).unwrap_or_default();
                        let mut copy_gt = 0u64;
                        let copied = unsafe {
                            gi_bridge_struct_copy(
                                c_ns2.as_ptr(),
                                c_owner2.as_ptr(),
                                holder.ptr,
                                &mut copy_gt,
                            )
                        };
                        if !copied.is_null() {
                            return gi.wrap_boxed(inv.ctx, copy_gt, Some(&expected_key), copied, true);
                        }
                    }
                }
            }

            // Check for GJS boxed-struct property-dict initialization:
            // `new Mtk.Rectangle({ x: 10, y: 20, width: 300, height: 400 })` or `new giCairo.RectangleInt()`.
            // Must run BEFORE positional `new(...)` when a single plain JS object is passed,
            // because structs like `Mtk.Rectangle` also expose positional `mtk_rectangle_new(x, y, w, h)`.
            let is_plain_dict_arg = inv.args.len() == 1
                && inv.args[0].kind() == GjsValueKind::Object
                && inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_GOBJECT).is_err()
                && inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_BOXED).is_err()
                && inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_GTYPE).is_err()
                && inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_PSPEC).is_err()
                && !inv.args[0].has_property("byteLength").unwrap_or(false);

            if is_plain_dict_arg || compiled_new == 0 {
                let c_ns2 = CString::new(ns_s.as_str()).unwrap_or_default();
                let c_owner2 = CString::new(name_s.as_str()).unwrap_or_default();
                let mut alloc_gt = gtype;
                let mut raw_ptr: *mut c_void = std::ptr::null_mut();
                if is_plain_dict_arg
                    && compiled_new != 0
                    && unsafe { gi_bridge_compiled_js_length(compiled_new as *const GiCompiledFunc) } == 0
                {
                    let mut ctor_ret = GiBridgeVal::default();
                    let mut ctor_out = 0usize;
                    let mut ctor_err: *mut c_char = std::ptr::null_mut();
                    let ctor_ok = unsafe {
                        gi_bridge_invoke_compiled(
                            compiled_new as *const GiCompiledFunc,
                            std::ptr::null_mut(),
                            std::ptr::null(),
                            0,
                            std::ptr::null_mut(),
                            0,
                            &mut ctor_out,
                            &mut ctor_ret,
                            &mut ctor_err,
                        )
                    };
                    if !ctor_err.is_null() {
                        unsafe { gi_bridge_free_str(ctor_err) };
                    }
                    if ctor_ok && ctor_ret.tag == GiBridgeValTag::Boxed && !ctor_ret.ptr_val.is_null() {
                        raw_ptr = ctor_ret.ptr_val;
                        if ctor_ret.gtype_val != 0 {
                            alloc_gt = ctor_ret.gtype_val;
                        }
                        if !ctor_ret.str_val.is_null() {
                            unsafe { gi_bridge_free_str(ctor_ret.str_val) };
                        }
                    } else {
                        unsafe { gi_bridge_val_clear(&mut ctor_ret) };
                    }
                }
                if raw_ptr.is_null() {
                    raw_ptr = unsafe {
                        gi_bridge_struct_alloc_zero(c_ns2.as_ptr(), c_owner2.as_ptr(), &mut alloc_gt)
                    };
                }
                if !raw_ptr.is_null() {
                    let skey = format!("{ns_s}.{name_s}");
                    let wrapped = gi.wrap_boxed(inv.ctx, alloc_gt, Some(&skey), raw_ptr, true)?;
                    if let Some(init_bag) = inv.args.first() {
                        if init_bag.kind() == GjsValueKind::Object {
                            let keys = inv.ctx.own_keys(init_bag)?;
                            for k in keys {
                                let v = init_bag.get_property(&k)?;
                                let c_fk = CString::new(k.as_str()).unwrap_or_default();
                                // Check for nested plain-object initialization of an embedded struct field
                                let is_nested_plain = v.kind() == GjsValueKind::Object
                                    && inv.ctx.get_native_ptr(&v, CLASS_TAG_BOXED).is_err()
                                    && inv.ctx.get_native_ptr(&v, CLASS_TAG_GOBJECT).is_err()
                                    && unsafe {
                                        gi_bridge_struct_field_is_embedded_struct(
                                            c_ns2.as_ptr(),
                                            c_owner2.as_ptr(),
                                            c_fk.as_ptr(),
                                        )
                                    };
                                if is_nested_plain {
                                    let mut nested_bv = GiBridgeVal::default();
                                    let mut err: *mut c_char = std::ptr::null_mut();
                                    let ok = unsafe {
                                        gi_bridge_struct_get_field(
                                            c_ns2.as_ptr(),
                                            c_owner2.as_ptr(),
                                            raw_ptr,
                                            c_fk.as_ptr(),
                                            &mut nested_bv,
                                            &mut err,
                                        )
                                    };
                                    if !ok {
                                        let msg = unsafe { take_c_err(err) };
                                        return Err(EngineError::Status(GjsStatus::ErrException, msg));
                                    }
                                    let nested_skey = if !nested_bv.str_val.is_null() {
                                        Some(unsafe { CStr::from_ptr(nested_bv.str_val).to_string_lossy().into_owned() })
                                    } else {
                                        None
                                    };
                                    let nested_js = gi.wrap_boxed(
                                        inv.ctx,
                                        nested_bv.gtype_val,
                                        nested_skey.as_deref(),
                                        nested_bv.ptr_val,
                                        false,
                                    )?;
                                    unsafe { gi_bridge_val_clear(&mut nested_bv) };
                                    for nk in inv.ctx.own_keys(&v)? {
                                        let nv = v.get_property(&nk)?;
                                        nested_js.set_property(&nk, &nv)?;
                                    }
                                } else {
                                    let (bv, keep) = gi.js_to_bridge_val(&v)?;
                                    let mut err: *mut c_char = std::ptr::null_mut();
                                    let ok = unsafe {
                                        gi_bridge_struct_set_field(
                                            c_ns2.as_ptr(),
                                            c_owner2.as_ptr(),
                                            raw_ptr,
                                            c_fk.as_ptr(),
                                            &bv,
                                            &mut err,
                                        )
                                    };
                                    drop(keep);
                                    if !ok {
                                        let msg = unsafe { take_c_err(err) };
                                        return Err(EngineError::Status(
                                            GjsStatus::ErrException,
                                            format!("No field {k} on {ns_s}.{name_s}: {msg}"),
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    return Ok(wrapped);
                }
            }

            let mut bvals_stack = [GiBridgeVal::default(); 16];
            let mut keepers_stack: [BridgeKeeper; 16] = std::array::from_fn(|_| BridgeKeeper::None);
            let n_args = inv.args.len().min(16);
            for i in 0..n_args {
                let (bv, keep) = gi.js_to_bridge_val(&inv.args[i])?;
                bvals_stack[i] = bv;
                keepers_stack[i] = keep;
            }
            let mut ret = GiBridgeVal::default();
            let mut out_cnt = 0usize;
            let mut err: *mut c_char = std::ptr::null_mut();
            let ok = if compiled_new != 0 {
                unsafe {
                    gi_bridge_invoke_compiled(
                        compiled_new as *const GiCompiledFunc,
                        std::ptr::null_mut(),
                        if n_args == 0 {
                            std::ptr::null()
                        } else {
                            bvals_stack.as_ptr()
                        },
                        n_args,
                        std::ptr::null_mut(),
                        0,
                        &mut out_cnt,
                        &mut ret,
                        &mut err,
                    )
                }
            } else {
                let c_ns2 = CString::new(ns_s.as_str()).unwrap_or_default();
                let c_owner2 = CString::new(name_s.as_str()).unwrap_or_default();
                let c_fn2 = CString::new("new").unwrap();
                unsafe {
                    gi_bridge_invoke(
                        c_ns2.as_ptr(),
                        c_owner2.as_ptr(),
                        c_fn2.as_ptr(),
                        std::ptr::null_mut(),
                        if n_args == 0 {
                            std::ptr::null()
                        } else {
                            bvals_stack.as_ptr()
                        },
                        n_args,
                        std::ptr::null_mut(),
                        0,
                        &mut out_cnt,
                        &mut ret,
                        &mut err,
                    )
                }
            };
            if !ok {
                drop(keepers_stack);
                if inv.args.is_empty() {
                    let c_ns2 = CString::new(ns_s.as_str()).unwrap_or_default();
                    let c_owner2 = CString::new(name_s.as_str()).unwrap_or_default();
                    let mut alloc_gt = 0u64;
                    let raw_ptr = unsafe {
                        gi_bridge_struct_alloc_zero(c_ns2.as_ptr(), c_owner2.as_ptr(), &mut alloc_gt)
                    };
                    if !raw_ptr.is_null() {
                        let _ = unsafe { take_c_err(err) };
                        let skey = format!("{ns_s}.{name_s}");
                        return gi.wrap_boxed(inv.ctx, alloc_gt, Some(&skey), raw_ptr, true);
                    }
                }
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            let wrapped = gi.bridge_val_to_js(inv.ctx, &ret)?;
            if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                unsafe { gi_bridge_val_clear(&mut ret) };
            }
            drop(keepers_stack);
            Ok(wrapped)
        })?;

        let proto = ctor.get_property("prototype")?;
        let gtype_none = unsafe { gi_bridge_gtype_none() };
        {
            let mut inner = self.inner.borrow_mut();
            inner
                .struct_ctors_by_name
                .insert(full_key.clone(), ctor.clone().into_raw());
            inner
                .struct_protos_by_name
                .insert(full_key, proto.clone().into_raw());
            if gtype != 0 && gtype != gtype_none {
                inner
                    .struct_protos_by_gtype
                    .insert(gtype, proto.clone().into_raw());
            }
        }
        if gtype != 0 && gtype != gtype_none {
            let gt_val = self.wrap_gtype(ctx, gtype)?;
            ctor.set_property("$gtype", &gt_val)?;
        }

        self.install_struct_gi_methods(ctx, namespace, struct_name, &ctor, &proto, &[])?;
        self.install_struct_gi_fields(ctx, namespace, struct_name, &proto)?;

        // Install GNOME GJS-style `toString()` with `native@0x...` address (unless struct defines its own)
        if !proto.has_property("toString").unwrap_or(false)
            || proto
                .get_property("toString")
                .map(|v| v.kind() != GjsValueKind::Function)
                .unwrap_or(true)
            || true
        {
            let ts_ns = namespace.to_string();
            let ts_name = struct_name.to_string();
            let to_str_fn = ctx.make_function("toString", move |inv| {
                let ptr_hex = if let Ok(hp) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED) {
                    let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                    format!("0x{:x}", ptr as usize)
                } else {
                    "0x0".to_string()
                };
                inv.ctx.make_string(&format!(
                    "[object boxed_instance GIName:{ts_ns}.{ts_name} native@{ptr_hex}]"
                ))
            })?;
            let _ = proto.set_property("toString", &to_str_fn);
        }

        // Special struct overrides
        if namespace == "Gio" && struct_name == "SettingsSchema" {
            let install_ss_guard = ctx.eval_script(
                r#"(function(proto) {
                    const origGetKey = proto.get_key;
                    if (typeof origGetKey === 'function') {
                        proto.get_key = function(name) {
                            if (!this.has_key(name)) {
                                throw new Error(`GSettings key ${name} not found in schema ${this.get_id()}`);
                            }
                            return origGetKey.call(this, name);
                        };
                    }
                })"#,
                "<gjs-gio-settings-schema>",
            )?;
            let _ = ctx.call(&install_ss_guard, None, &[&proto]);
        }
        if namespace == "GLib" && struct_name == "MainContext" {
            let gi_mc = self.clone();
            let iter_fn = ctx.make_function("iteration", move |inv| {
                let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                let mc_ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                let may_block = inv
                    .args
                    .first()
                    .and_then(|v| v.as_bool().ok())
                    .unwrap_or(false);

                // 1. Dispatch any immediately ready GLib source first (preserves high-priority idle order).
                if unsafe { gi_bridge_main_context_iteration_ctx(mc_ptr, false) } {
                    let _ = inv.ctx.drain_microtasks();
                    gi_mc.inner.borrow_mut().main_ctx_yielded_once = false;
                    return inv.ctx.make_bool(true);
                }

                // 2. Drain pending JS microtasks (e.g. Promise chains in testPromise.js).
                let _ = inv.ctx.drain_microtasks();

                if !may_block {
                    return inv.ctx.make_bool(false);
                }

                // 3. If microtasks scheduled a ready GLib source, dispatch it now.
                if unsafe { gi_bridge_main_context_iteration_ctx(mc_ptr, false) } {
                    let _ = inv.ctx.drain_microtasks();
                    gi_mc.inner.borrow_mut().main_ctx_yielded_once = false;
                    return inv.ctx.make_bool(true);
                }

                // 4. Yield once after draining microtasks so `while (res === undefined) ctx.iteration(true)`
                //    exits immediately without waiting on an unrelated timeout (e.g. Jasmine's 2s timer).
                //    On a consecutive empty call, block only if the MainContext actually has pending timers/FDs.
                let already_yielded = {
                    let mut inner = gi_mc.inner.borrow_mut();
                    let prev = inner.main_ctx_yielded_once;
                    inner.main_ctx_yielded_once = !prev;
                    prev
                };
                if !already_yielded {
                    return inv.ctx.make_bool(true);
                }
                if unsafe { gi_bridge_main_context_has_blocking_work(mc_ptr) } {
                    let dispatched = unsafe { gi_bridge_main_context_iteration_ctx(mc_ptr, true) };
                    let _ = inv.ctx.drain_microtasks();
                    return inv.ctx.make_bool(dispatched);
                }
                inv.ctx.make_bool(false)
            })?;
            proto.set_property("iteration", &iter_fn)?;
        } else if namespace == "Gio" {
            self.install_gio_dbus_introspection_fields(ctx, struct_name, &ctor, &proto)?;
        }

        Ok(ctor)
    }

    fn install_struct_gi_methods(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        struct_name: &str,
        ctor: &JsValue,
        proto: &JsValue,
        skip_names: &[&str],
    ) -> EngineResult<()> {
        let mut methods: Vec<(String, bool, bool)> = Vec::new();
        unsafe extern "C" fn visit_m(
            name: *const c_char,
            is_method: bool,
            is_ctor: bool,
            ud: *mut c_void,
        ) {
            let vec = &mut *(ud as *mut Vec<(String, bool, bool)>);
            if !name.is_null() {
                vec.push((
                    CStr::from_ptr(name).to_string_lossy().into_owned(),
                    is_method,
                    is_ctor,
                ));
            }
        }
        let c_ns = CString::new(namespace).unwrap_or_default();
        let c_name = CString::new(struct_name).unwrap_or_default();
        unsafe {
            gi_bridge_struct_list_methods(
                c_ns.as_ptr(),
                c_name.as_ptr(),
                visit_m,
                (&mut methods as *mut Vec<_>) as *mut c_void,
            );
        }

        for (mname, is_method, is_ctor) in methods {
            if skip_names.contains(&mname.as_str()) {
                continue;
            }
            let fn_val = self.make_gi_function(
                ctx,
                namespace,
                Some(struct_name),
                &mname,
                is_method && !is_ctor,
                false,
            )?;
            if is_method && !is_ctor {
                let _ = proto.set_property(&mname, &fn_val);
            } else {
                let _ = ctor.set_property(&mname, &fn_val);
            }
        }
        Ok(())
    }

    fn install_struct_gi_fields(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        struct_name: &str,
        proto: &JsValue,
    ) -> EngineResult<()> {
        let mut fields: Vec<(String, bool, bool)> = Vec::new();
        unsafe extern "C" fn visit_f(
            name: *const c_char,
            readable: bool,
            writable: bool,
            ud: *mut c_void,
        ) {
            let vec = &mut *(ud as *mut Vec<(String, bool, bool)>);
            if !name.is_null() {
                vec.push((
                    CStr::from_ptr(name).to_string_lossy().into_owned(),
                    readable,
                    writable,
                ));
            }
        }
        let c_ns = CString::new(namespace).unwrap_or_default();
        let c_name = CString::new(struct_name).unwrap_or_default();
        unsafe {
            gi_bridge_struct_list_fields(
                c_ns.as_ptr(),
                c_name.as_ptr(),
                visit_f,
                (&mut fields as *mut Vec<_>) as *mut c_void,
            );
        }
        for (fname, readable, writable) in fields {
            if proto.has_property(&fname).unwrap_or(false) {
                continue;
            }
            let ns_g = CString::new(namespace).unwrap_or_default();
            let sn_g = CString::new(struct_name).unwrap_or_default();
            let fn_g = CString::new(fname.as_str()).unwrap_or_default();
            let cache_key_g = format!("__gjs_field_ref_{fname}");
            let gi_g = self.clone();
            let getter = if readable {
                Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                    let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                    let mem = unsafe { (*(hp as *const BoxedHolder)).ptr };
                    let mut out_val = GiBridgeVal::default();
                    let mut err: *mut c_char = std::ptr::null_mut();
                    let ok = unsafe {
                        gi_bridge_struct_get_field(
                            ns_g.as_ptr(),
                            sn_g.as_ptr(),
                            mem,
                            fn_g.as_ptr(),
                            &mut out_val,
                            &mut err,
                        )
                    };
                    if !ok {
                        let msg = unsafe { take_c_err(err) };
                        return Err(EngineError::Status(GjsStatus::ErrException, msg));
                    }
                    // If JS assigned a pointer-to-boxed field directly and the native pointer still matches, return the same JS object (`toBe`)
                    if out_val.tag == GiBridgeValTag::Boxed && !out_val.ptr_val.is_null() {
                        if let Ok(cached) = inv.this_val.get_property(&cache_key_g) {
                            if let Ok(chp) = inv.ctx.get_native_ptr(&cached, CLASS_TAG_BOXED) {
                                let cptr = unsafe { (*(chp as *const BoxedHolder)).ptr };
                                if cptr == out_val.ptr_val {
                                    unsafe { gi_bridge_val_clear(&mut out_val) };
                                    return Ok(cached);
                                }
                            }
                        }
                    }
                    let rv = if out_val.tag == GiBridgeValTag::Boxed && !out_val.owned && !out_val.ptr_val.is_null() {
                        let skey = if !out_val.str_val.is_null() {
                            Some(unsafe { CStr::from_ptr(out_val.str_val).to_string_lossy().into_owned() })
                        } else {
                            None
                        };
                        gi_g.wrap_boxed(inv.ctx, out_val.gtype_val, skey.as_deref(), out_val.ptr_val, false)?
                    } else {
                        gi_g.bridge_val_to_js(inv.ctx, &out_val)?
                    };
                    if out_val.owned || out_val.tag == GiBridgeValTag::Boxed {
                        unsafe { gi_bridge_val_clear(&mut out_val) };
                    }
                    Ok(rv)
                })
            } else {
                None
            };

            let ns_s = CString::new(namespace).unwrap_or_default();
            let sn_s = CString::new(struct_name).unwrap_or_default();
            let fn_s = CString::new(fname.as_str()).unwrap_or_default();
            let cache_key_s = format!("__gjs_field_ref_{fname}");
            let gi_s = self.clone();
            let setter = if writable {
                Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                    let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                    let mem = unsafe { (*(hp as *const BoxedHolder)).ptr };
                    let Some(v) = inv.args.first() else {
                        return inv.ctx.undefined();
                    };
                    // Allow assigning a plain JS object hash to an embedded struct field
                    let is_nested_plain = v.kind() == GjsValueKind::Object
                        && inv.ctx.get_native_ptr(v, CLASS_TAG_BOXED).is_err()
                        && inv.ctx.get_native_ptr(v, CLASS_TAG_GOBJECT).is_err()
                        && unsafe {
                            gi_bridge_struct_field_is_embedded_struct(
                                ns_s.as_ptr(),
                                sn_s.as_ptr(),
                                fn_s.as_ptr(),
                            )
                        };
                    if is_nested_plain {
                        let mut nested_bv = GiBridgeVal::default();
                        let mut err: *mut c_char = std::ptr::null_mut();
                        let ok = unsafe {
                            gi_bridge_struct_get_field(
                                ns_s.as_ptr(),
                                sn_s.as_ptr(),
                                mem,
                                fn_s.as_ptr(),
                                &mut nested_bv,
                                &mut err,
                            )
                        };
                        if !ok {
                            let msg = unsafe { take_c_err(err) };
                            return Err(EngineError::Status(GjsStatus::ErrException, msg));
                        }
                        let nested_skey = if !nested_bv.str_val.is_null() {
                            Some(unsafe { CStr::from_ptr(nested_bv.str_val).to_string_lossy().into_owned() })
                        } else {
                            None
                        };
                        let nested_js = gi_s.wrap_boxed(
                            inv.ctx,
                            nested_bv.gtype_val,
                            nested_skey.as_deref(),
                            nested_bv.ptr_val,
                            false,
                        )?;
                        unsafe { gi_bridge_val_clear(&mut nested_bv) };
                        for nk in inv.ctx.own_keys(v)? {
                            let nv = v.get_property(&nk)?;
                            nested_js.set_property(&nk, &nv)?;
                        }
                        return inv.ctx.undefined();
                    }
                    let (bv, keep) = gi_s.js_to_bridge_val(v)?;
                    let mut err: *mut c_char = std::ptr::null_mut();
                    let ok = unsafe {
                        gi_bridge_struct_set_field(
                            ns_s.as_ptr(),
                            sn_s.as_ptr(),
                            mem,
                            fn_s.as_ptr(),
                            &bv,
                            &mut err,
                        )
                    };
                    drop(keep);
                    if !ok {
                        let msg = unsafe { take_c_err(err) };
                        return Err(EngineError::Status(GjsStatus::ErrException, msg));
                    }
                    if inv.ctx.get_native_ptr(v, CLASS_TAG_BOXED).is_ok() {
                        if let Ok(def_fn) = inv.ctx.eval_script(
                            "(function(o, k, v) { Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: false }); })",
                            "<gjs-field-ref>",
                        ) {
                            if let Ok(ks) = inv.ctx.make_string(&cache_key_s) {
                                let _ = inv.ctx.call(&def_fn, None, &[&inv.this_val, &ks, v]);
                            }
                        }
                    }
                    inv.ctx.undefined()
                })
            } else {
                None
            };

            let _ = ctx.define_accessor(proto, &fname, getter, setter);
        }
        Ok(())
    }

    fn build_gobject_value_class(&self, ctx: &EngineContext) -> EngineResult<JsValue> {
        let full_key = "GObject.Value".to_string();
        if let Some(&h) = self.inner.borrow().struct_ctors_by_name.get(&full_key) {
            return ctx.wrap_retained(h);
        }
        let resolve_gtype_arg = |arg: &JsValue| -> u64 {
            if let Some(gt) = extract_gtype_from_js(arg) {
                if gt > 0 {
                    return gt;
                }
            }
            if arg.kind() == GjsValueKind::Function {
                if let Ok(name) = arg.get_property("name").and_then(|v| v.to_js_string()) {
                    return unsafe {
                        match name.as_str() {
                            "String" => gi_bridge_gtype_string(),
                            "Number" => gi_bridge_gtype_double(),
                            "Boolean" => gi_bridge_gtype_boolean(),
                            "Object" => gi_bridge_gtype_boxed(),
                            _ => 0,
                        }
                    };
                }
            }
            0
        };

        let gtype = unsafe { gi_bridge_gtype_value() };
        let gi = self.clone();
        let ctor = ctx.make_function("Value", move |inv| {
            let ptr = unsafe { gi_bridge_gvalue_new() };
            if let Some(gt_arg) = inv.args.first() {
                let gt = resolve_gtype_arg(gt_arg);
                if gt != 0 {
                    unsafe { gi_bridge_gvalue_init(ptr, gt) };
                    if let Some(val_arg) = inv.args.get(1) {
                        let (bv, keep) = gi.js_to_bridge_val(val_arg)?;
                        let mut err: *mut c_char = std::ptr::null_mut();
                        let ok = unsafe { gi_bridge_gvalue_set(ptr, &bv, &mut err) };
                        drop(keep);
                        if !ok {
                            let _ = unsafe { take_c_err(err) };
                        }
                    }
                }
            }
            gi.wrap_boxed(inv.ctx, gtype, Some("GObject.Value"), ptr, true)
        })?;
        let proto = ctor.get_property("prototype")?;
        {
            let mut inner = self.inner.borrow_mut();
            inner
                .struct_ctors_by_name
                .insert(full_key.clone(), ctor.clone().into_raw());
            inner
                .struct_protos_by_name
                .insert(full_key, proto.clone().into_raw());
            inner
                .struct_protos_by_gtype
                .insert(gtype, proto.clone().into_raw());
        }
        ctor.set_property("$gtype", &self.wrap_gtype(ctx, gtype)?)?;

        let init_fn = ctx.make_function("init", move |inv| {
            let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let gv = unsafe { (*(hp as *const BoxedHolder)).ptr };
            let gt = inv.args.first().map(resolve_gtype_arg).unwrap_or(0);
            if gt == 0 {
                return Err(EngineError::Status(
                    GjsStatus::ErrType,
                    "GObject.Value.init requires a valid GType".into(),
                ));
            }
            unsafe { gi_bridge_gvalue_init(gv, gt) };
            Ok(inv.this_val.clone())
        })?;
        proto.set_property("init", &init_fn)?;

        let init_from_inst_fn = ctx.make_function("init_from_instance", |inv| {
            let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let gv = unsafe { (*(hp as *const BoxedHolder)).ptr };
            let Some(inst) = inv.args.first() else {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "init_from_instance requires an instance".into(),
                ));
            };
            let inst_ptr = if let Ok(p) = inv.ctx.get_native_ptr(inst, CLASS_TAG_GOBJECT) {
                p
            } else if let Ok(hp2) = inv.ctx.get_native_ptr(inst, CLASS_TAG_BOXED) {
                unsafe { (*(hp2 as *const BoxedHolder)).ptr }
            } else {
                return Err(EngineError::Status(
                    GjsStatus::ErrType,
                    "init_from_instance requires a GTypeInstance".into(),
                ));
            };
            unsafe { gi_bridge_gvalue_init_from_instance(gv, inst_ptr) };
            inv.ctx.undefined()
        })?;
        proto.set_property("init_from_instance", &init_from_inst_fn)?;

        let gi_gt = self.clone();
        let g_type_getter = move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
            let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let gv = unsafe { (*(hp as *const BoxedHolder)).ptr };
            let gt = unsafe { gi_bridge_gvalue_get_gtype(gv) };
            if gt == 0 {
                inv.ctx.null()
            } else {
                gi_gt.wrap_gtype(inv.ctx, gt)
            }
        };
        let _ = ctx.define_accessor(
            &proto,
            "g_type",
            Some(g_type_getter),
            None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
        );

        let reset_fn = ctx.make_function("reset", |inv| {
            let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let gv = unsafe { (*(hp as *const BoxedHolder)).ptr };
            unsafe { gi_bridge_gvalue_reset(gv) };
            Ok(inv.this_val.clone())
        })?;
        proto.set_property("reset", &reset_fn)?;

        let unset_fn = ctx.make_function("unset", |inv| {
            let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let gv = unsafe { (*(hp as *const BoxedHolder)).ptr };
            unsafe { gi_bridge_gvalue_unset(gv) };
            inv.ctx.undefined()
        })?;
        proto.set_property("unset", &unset_fn)?;

        let copy_fn = ctx.make_function("copy", |inv| {
            let hp_src = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let src = unsafe { (*(hp_src as *const BoxedHolder)).ptr };
            let Some(dest_arg) = inv.args.first() else {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "GObject.Value.copy requires dest GValue".into(),
                ));
            };
            let hp_dst = inv.ctx.get_native_ptr(dest_arg, CLASS_TAG_BOXED)?;
            let dst = unsafe { (*(hp_dst as *const BoxedHolder)).ptr };
            let mut err: *mut c_char = std::ptr::null_mut();
            if !unsafe { gi_bridge_gvalue_copy(src, dst, &mut err) } {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            inv.ctx.undefined()
        })?;
        proto.set_property("copy", &copy_fn)?;

        let gi_set = self.clone();
        let set_generic = ctx.make_function("__gjs_gvalue_set", move |inv| {
            let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let gv = unsafe { (*(hp as *const BoxedHolder)).ptr };
            let val = inv.args.first().cloned().unwrap_or(inv.ctx.null()?);
            let (bv, keep) = gi_set.js_to_bridge_val(&val)?;
            let mut err: *mut c_char = std::ptr::null_mut();
            let ok = unsafe { gi_bridge_gvalue_set(gv, &bv, &mut err) };
            drop(keep);
            if !ok {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            inv.ctx.undefined()
        })?;

        let gi_get = self.clone();
        let get_generic = ctx.make_function("__gjs_gvalue_get", move |inv| {
            let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let gv = unsafe { (*(hp as *const BoxedHolder)).ptr };
            let mut out = GiBridgeVal::default();
            let mut err: *mut c_char = std::ptr::null_mut();
            if !unsafe { gi_bridge_gvalue_get(gv, &mut out, &mut err) } {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            let rv = gi_get.bridge_val_to_js(inv.ctx, &out)?;
            if out.owned || out.tag == GiBridgeValTag::Boxed {
                unsafe { gi_bridge_val_clear(&mut out) };
            }
            Ok(rv)
        })?;

        for tname in [
            "schar", "char", "uchar", "boolean", "int", "uint", "long", "ulong",
            "int64", "uint64", "float", "double", "string", "enum", "flags",
            "gtype", "param", "variant", "boxed", "object", "instance", "pointer",
        ] {
            proto.set_property(&format!("set_{tname}"), &set_generic)?;
            proto.set_property(&format!("get_{tname}"), &get_generic)?;
        }

        self.install_struct_gi_methods(ctx, "GObject", "Value", &ctor, &proto, &[
            "init", "get_gtype", "reset", "unset", "copy",
            "set_schar", "get_schar", "set_char", "get_char", "set_uchar", "get_uchar",
            "set_boolean", "get_boolean", "set_int", "get_int", "set_uint", "get_uint",
            "set_long", "get_long", "set_ulong", "get_ulong", "set_int64", "get_int64",
            "set_uint64", "get_uint64", "set_float", "get_float", "set_double", "get_double",
            "set_string", "get_string", "set_enum", "get_enum", "set_flags", "get_flags",
            "set_gtype", "get_gtype", "set_param", "get_param", "set_variant", "get_variant",
            "set_boxed", "get_boxed", "set_object", "get_object", "set_instance", "get_instance",
            "set_pointer", "get_pointer",
        ])?;

        Ok(ctor)
    }

    fn ensure_glib_error_ctor(&self, ctx: &EngineContext) -> EngineResult<JsValue> {
        if let Some(h) = self.inner.borrow().glib_error_ctor {
            return ctx.wrap_retained(h);
        }
        let q2s = ctx.make_function("__gjs_quark_to_string", |inv| {
            let q = inv.args.first().and_then(|v| v.as_f64().ok()).unwrap_or(0.0) as u32;
            let p = unsafe { gi_bridge_quark_to_string(q) };
            if p.is_null() {
                inv.ctx.null()
            } else {
                let s = unsafe { CStr::from_ptr(p).to_string_lossy() };
                inv.ctx.make_string(&s)
            }
        })?;
        let make_err_cls = ctx.eval_script(
            r#"(function(quarkToString) {
                function resolveDomain(domain) {
                    if (typeof domain === 'number') return domain | 0;
                    if (domain && typeof domain.quark === 'function') return domain.quark() | 0;
                    return 0;
                }
                class GError extends Error {
                    constructor(domain, code, message) {
                        const d = resolveDomain(domain);
                        if (!d) {
                            throw new Error(`${domain} is not a valid domain`);
                        }
                        super(message !== undefined && message !== null ? String(message) : '');
                        this.domain = d;
                        this.code = Number(code) | 0;
                        this.name = (typeof domain === 'function' && domain.name && domain.name.includes('.'))
                            ? domain.name
                            : (quarkToString(d) || 'GLib.Error');
                    }
                    matches(domain, code) {
                        const d = resolveDomain(domain);
                        return d !== 0 && this.domain === d && this.code === (Number(code) | 0);
                    }
                    toString() {
                        return `${this.name}: ${this.message}`;
                    }
                    static new_literal(domain, code, message) {
                        return new GError(domain, code, message);
                    }
                }
                Object.defineProperty(GError.prototype, '__gjs_is_gerror', { value: true });
                Object.defineProperty(GError, 'name', { value: 'GLib.Error', configurable: true });
                return GError;
            })"#,
            "<gjs-glib-error>",
        )?;
        let ctor = ctx.call(&make_err_cls, None, &[&q2s])?;
        self.inner.borrow_mut().glib_error_ctor = Some(ctor.clone().into_raw());
        Ok(ctor)
    }

    fn ensure_throw_helpers(&self, ctx: &EngineContext) -> EngineResult<(JsValue, JsValue)> {
        {
            let inner = self.inner.borrow();
            if let (Some(th), Some(sh)) = (inner.throw_trampoline_fn, inner.throw_sentinel_fn) {
                return Ok((ctx.wrap_retained(th)?, ctx.wrap_retained(sh)?));
            }
        }
        let pair = ctx.eval_script(
            r#"(function() {
                const THROW_SYM = Symbol('gjs_gi_throw');
                function wrapThrowing(rawFn) {
                    return function(...args) {
                        const res = rawFn.apply(this, args);
                        if (res !== null && typeof res === 'object' && res[THROW_SYM] === true) {
                            throw res.error;
                        }
                        return res;
                    };
                }
                function makeSentinel(err) {
                    return { [THROW_SYM]: true, error: err };
                }
                return [wrapThrowing, makeSentinel];
            })()"#,
            "<gjs-throw-trampoline>",
        )?;
        let wrap_fn = pair.array_get(0)?;
        let sentinel_fn = pair.array_get(1)?;
        let mut inner = self.inner.borrow_mut();
        inner.throw_trampoline_fn = Some(wrap_fn.clone().into_raw());
        inner.throw_sentinel_fn = Some(sentinel_fn.clone().into_raw());
        Ok((wrap_fn, sentinel_fn))
    }

    fn ensure_vfunc_invoke_helper(&self, ctx: &EngineContext) -> EngineResult<JsValue> {
        if let Some(h) = self.inner.borrow().vfunc_invoke_fn {
            return ctx.wrap_retained(h);
        }
        let helper = ctx.eval_script(
            r#"(function(fn, self, args) {
                try {
                    return { ok: true, value: fn.apply(self, args) };
                } catch (e) {
                    if (e && e.__gjs_is_gerror === true) {
                        return {
                            ok: false,
                            isGError: true,
                            domain: (Number(e.domain) >>> 0),
                            code: (Number(e.code) | 0),
                            message: e.message !== undefined && e.message !== null ? String(e.message) : ''
                        };
                    }
                    if (e instanceof TypeError) return { ok: false, message: 'TypeError: ' + String(e.message ?? '') };
                    if (e instanceof ReferenceError) return { ok: false, message: 'ReferenceError: ' + String(e.message ?? '') };
                    if (e instanceof RangeError) return { ok: false, message: 'RangeError: ' + String(e.message ?? '') };
                    if (e instanceof SyntaxError) return { ok: false, message: 'SyntaxError: ' + String(e.message ?? '') };
                    if (e instanceof Error) return { ok: false, message: String(e.message ?? '') };
                    if (e === null) return { ok: false, message: 'null' };
                    if (e === undefined) return { ok: false, message: 'undefined' };
                    if (typeof e === 'string') return { ok: false, message: JSON.stringify(e) };
                    if (typeof e === 'bigint') return { ok: false, message: e.toString() + 'n' };
                    if (typeof e === 'symbol') {
                        return { ok: false, message: 'Symbol(' + (e.description !== undefined ? JSON.stringify(e.description) : '') + ')' };
                    }
                    if (typeof e === 'object') {
                        if (typeof e.name === 'string' && typeof e.message === 'string') {
                            if (e.name === 'TypeError' || e.name === 'ReferenceError' ||
                                e.name === 'RangeError' || e.name === 'SyntaxError') {
                                return { ok: false, message: e.name + ': ' + e.message };
                            }
                            return { ok: false, message: e.message };
                        }
                        return { ok: false, message: Object.prototype.toString.call(e) };
                    }
                    return { ok: false, message: String(e) };
                }
            })"#,
            "<gjs-vfunc-invoke>",
        )?;
        self.inner.borrow_mut().vfunc_invoke_fn = Some(helper.clone().into_raw());
        Ok(helper)
    }

    fn make_gerror_js(
        &self,
        ctx: &EngineContext,
        domain: u32,
        code: i32,
        message: &str,
    ) -> EngineResult<JsValue> {
        let mut domain_ctor_h = self.inner.borrow().error_domain_ctors.get(&domain).copied();
        if domain_ctor_h.is_none() && domain != 0 {
            let mut ns_ptr: *mut c_char = std::ptr::null_mut();
            let mut name_ptr: *mut c_char = std::ptr::null_mut();
            if unsafe { gi_bridge_find_error_domain(domain, &mut ns_ptr, &mut name_ptr) } {
                let ns = unsafe { take_c_err(ns_ptr) };
                let name = unsafe { take_c_err(name_ptr) };
                if !ns.is_empty() && !name.is_empty() {
                    let _ = self.resolve_namespace_member(ctx, &ns, &name);
                    domain_ctor_h = self.inner.borrow().error_domain_ctors.get(&domain).copied();
                }
            }
        }
        if let Some(h) = domain_ctor_h {
            if let Ok(ctor) = ctx.wrap_retained(h) {
                let bag = ctx.make_object()?;
                bag.set_property("code", &ctx.make_i32(code)?)?;
                bag.set_property("message", &ctx.make_string(message)?)?;
                if let Ok(err_obj) = ctx.construct(&ctor, &[&bag]) {
                    return Ok(err_obj);
                }
            }
        }
        let glib_err = self.ensure_glib_error_ctor(ctx)?;
        let d_val = ctx.make_f64(domain as f64)?;
        let c_val = ctx.make_i32(code)?;
        let m_val = ctx.make_string(message)?;
        ctx.construct(&glib_err, &[&d_val, &c_val, &m_val])
    }

    /* ---------------- Full GLib.Variant Class ---------------- */

    fn build_glib_variant_class(&self, ctx: &EngineContext) -> EngineResult<JsValue> {
        let gtype_variant = unsafe { gi_bridge_gtype_variant() };
        let gi = self.clone();

        let ctor = ctx.make_function("Variant", move |inv| {
            if inv.args.len() < 2 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "new GLib.Variant(signature, value) requires 2 arguments".into(),
                ));
            }
            let sig = inv.args[0].to_js_string()?;
            let raw_var = gi.pack_gvariant(inv.ctx, &sig, &inv.args[1])?;
            gi.wrap_boxed(inv.ctx, gtype_variant, Some("GLib.Variant"), raw_var, true)
        })?;

        let proto = ctor.get_property("prototype")?;
        ctor.set_property("$gtype", &self.wrap_gtype(ctx, gtype_variant)?)?;
        let gi_new = self.clone();
        let new_fn = ctx.make_function("new", move |inv| {
            if inv.args.len() < 2 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "GLib.Variant.new(signature, value) requires 2 arguments".into(),
                ));
            }
            let sig = inv.args[0].to_js_string()?;
            let raw_var = gi_new.pack_gvariant(inv.ctx, &sig, &inv.args[1])?;
            gi_new.wrap_boxed(inv.ctx, gtype_variant, Some("GLib.Variant"), raw_var, true)
        })?;
        ctor.set_property("new", &new_fn)?;
        {
            let mut inner = self.inner.borrow_mut();
            inner
                .struct_ctors_by_name
                .insert("GLib.Variant".into(), ctor.clone().into_raw());
            inner
                .struct_protos_by_name
                .insert("GLib.Variant".into(), proto.clone().into_raw());
            inner
                .struct_protos_by_gtype
                .insert(gtype_variant, proto.clone().into_raw());
        }

        // Install GI methods first, skipping the ones we provide custom GJS-compatible overrides for
        self.install_struct_gi_methods(
            ctx,
            "GLib",
            "Variant",
            &ctor,
            &proto,
            &[
                "new_strv",
                "new_variant",
                "get_type_string",
                "equal",
            ],
        )?;

        // Prototype methods: unpack, deepUnpack / deep_unpack, recursiveUnpack / recursive_unpack,
        // get_type_string, equal
        #[derive(Clone, Copy)]
        enum UnpackMode {
            Shallow,
            Deep,
            Recursive,
        }

        fn make_unpack_fn(
            gi_base: &GiContextState,
            ctx: &EngineContext,
            name: &str,
            mode: UnpackMode,
        ) -> EngineResult<JsValue> {
            let gi = gi_base.clone();
            ctx.make_function(name, move |inv| {
                let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                let vptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                if vptr.is_null() {
                    return inv.ctx.null();
                }
                match mode {
                    UnpackMode::Shallow => gi.unpack_gvariant(inv.ctx, vptr, false, false),
                    UnpackMode::Deep => gi.unpack_gvariant(inv.ctx, vptr, true, false),
                    UnpackMode::Recursive => gi.unpack_gvariant(inv.ctx, vptr, true, true),
                }
            })
        }

        let f_unpack = make_unpack_fn(self, ctx, "unpack", UnpackMode::Shallow)?;
        let f_deep = make_unpack_fn(self, ctx, "deepUnpack", UnpackMode::Deep)?;
        let f_rec = make_unpack_fn(self, ctx, "recursiveUnpack", UnpackMode::Recursive)?;
        proto.set_property("unpack", &f_unpack)?;
        proto.set_property("deepUnpack", &f_deep)?;
        proto.set_property("deep_unpack", &f_deep)?;
        proto.set_property("recursiveUnpack", &f_rec)?;
        proto.set_property("recursive_unpack", &f_rec)?;

        let f_type_str = ctx.make_function("get_type_string", |inv| {
            let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let vptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
            let cstr = unsafe { gi_bridge_variant_get_type_string(vptr) };
            let s = if cstr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(cstr).to_string_lossy().into_owned() }
            };
            inv.ctx.make_string(&s)
        })?;
        proto.set_property("get_type_string", &f_type_str)?;

        let f_equal = ctx.make_function("equal", |inv| {
            let hp_a = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let a = unsafe { (*(hp_a as *const BoxedHolder)).ptr };
            let Some(other) = inv.args.first() else {
                return inv.ctx.make_bool(false);
            };
            let Ok(hp_b) = inv.ctx.get_native_ptr(other, CLASS_TAG_BOXED) else {
                return inv.ctx.make_bool(false);
            };
            let b = unsafe { (*(hp_b as *const BoxedHolder)).ptr };
            inv.ctx.make_bool(unsafe { gi_bridge_variant_equal(a, b) })
        })?;
        proto.set_property("equal", &f_equal)?;

        // Static constructors: new_strv, new_variant (and ensure basic static constructors work)
        let gi_strv = self.clone();
        let f_new_strv = ctx.make_function("new_strv", move |inv| {
            let arr = inv.args.first().ok_or_else(|| {
                EngineError::Status(GjsStatus::ErrInvalidArg, "new_strv requires an array".into())
            })?;
            let len = arr.array_length()?;
            let mut cstrs = Vec::with_capacity(len);
            for i in 0..len {
                let s = arr.array_get(i)?.to_js_string()?;
                cstrs.push(CString::new(s).unwrap_or_default());
            }
            let ptrs: Vec<*const c_char> = cstrs.iter().map(|c| c.as_ptr()).collect();
            let vptr = unsafe {
                gi_bridge_variant_new_strv(
                    if ptrs.is_empty() {
                        std::ptr::null()
                    } else {
                        ptrs.as_ptr()
                    },
                    ptrs.len(),
                )
            };
            gi_strv.wrap_boxed(inv.ctx, gtype_variant, Some("GLib.Variant"), vptr, true)
        })?;
        ctor.set_property("new_strv", &f_new_strv)?;

        let gi_var = self.clone();
        let f_new_variant = ctx.make_function("new_variant", move |inv| {
            let inner_v = inv.args.first().ok_or_else(|| {
                EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "new_variant requires a GLib.Variant".into(),
                )
            })?;
            let hp = inv.ctx.get_native_ptr(inner_v, CLASS_TAG_BOXED)?;
            let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
            let mut bv = GiBridgeVal::default();
            bv.tag = GiBridgeValTag::Boxed;
            bv.ptr_val = ptr;
            let mut err: *mut c_char = std::ptr::null_mut();
            let vptr = unsafe { gi_bridge_variant_new_basic(b'v' as c_char, &bv, &mut err) };
            if vptr.is_null() {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            gi_var.wrap_boxed(inv.ctx, gtype_variant, Some("GLib.Variant"), vptr, true)
        })?;
        ctor.set_property("new_variant", &f_new_variant)?;

        Ok(ctor)
    }

    fn pack_gvariant(&self, ctx: &EngineContext, sig: &str, val: &JsValue) -> EngineResult<*mut c_void> {
        let parsed = parse_gvariant_sig(sig)
            .map_err(|m| EngineError::Status(GjsStatus::ErrInvalidArg, m))?;
        match parsed {
            GVariantSig::Basic(ch) => {
                let (bv, _keep) = self.js_to_bridge_val(val)?;
                let mut err: *mut c_char = std::ptr::null_mut();
                let vptr = unsafe { gi_bridge_variant_new_basic(ch as c_char, &bv, &mut err) };
                if vptr.is_null() {
                    let msg = unsafe { take_c_err(err) };
                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                }
                Ok(vptr)
            }
            GVariantSig::Variant => {
                let hp = ctx.get_native_ptr(val, CLASS_TAG_BOXED).map_err(|_| {
                    EngineError::Status(
                        GjsStatus::ErrType,
                        "GVariant 'v' value must be a GLib.Variant".into(),
                    )
                })?;
                let inner_ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                let mut bv = GiBridgeVal::default();
                bv.tag = GiBridgeValTag::Boxed;
                bv.ptr_val = inner_ptr;
                let mut err: *mut c_char = std::ptr::null_mut();
                let vptr = unsafe { gi_bridge_variant_new_basic(b'v' as c_char, &bv, &mut err) };
                if vptr.is_null() {
                    let msg = unsafe { take_c_err(err) };
                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                }
                Ok(vptr)
            }
            GVariantSig::Maybe(child_sig) => {
                let c_sig = CString::new(child_sig).unwrap_or_default();
                let child_ptr = if val.is_null_or_undefined() {
                    std::ptr::null_mut()
                } else {
                    self.pack_gvariant(ctx, child_sig, val)?
                };
                let mut err: *mut c_char = std::ptr::null_mut();
                let vptr =
                    unsafe { gi_bridge_variant_new_maybe(c_sig.as_ptr(), child_ptr, &mut err) };
                if !child_ptr.is_null() {
                    unsafe { gi_bridge_boxed_free(gi_bridge_gtype_variant(), child_ptr) };
                }
                if vptr.is_null() {
                    let msg = unsafe { take_c_err(err) };
                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                }
                Ok(vptr)
            }
            GVariantSig::Array(elem_sig) => {
                let gtype_variant = unsafe { gi_bridge_gtype_variant() };
                if elem_sig == "y" && val.kind() == GjsValueKind::String {
                    let s = val.to_js_string()?;
                    let mut bytes = s.into_bytes();
                    bytes.push(0u8);
                    let mut children: Vec<*mut c_void> = Vec::with_capacity(bytes.len());
                    for b in bytes {
                        let mut bv = GiBridgeVal::default();
                        bv.tag = GiBridgeValTag::Uint64;
                        bv.u64_val = b as u64;
                        let mut err: *mut c_char = std::ptr::null_mut();
                        let cp = unsafe { gi_bridge_variant_new_basic(b'y' as c_char, &bv, &mut err) };
                        if !cp.is_null() {
                            children.push(cp);
                        } else if !err.is_null() {
                            unsafe { gi_bridge_free_str(err) };
                        }
                    }
                    let c_esig = CString::new("y").unwrap_or_default();
                    let mut err: *mut c_char = std::ptr::null_mut();
                    let vptr = unsafe {
                        gi_bridge_variant_new_array(
                            c_esig.as_ptr(),
                            if children.is_empty() { std::ptr::null() } else { children.as_ptr() },
                            children.len(),
                            &mut err,
                        )
                    };
                    for p in children {
                        unsafe { gi_bridge_boxed_free(gtype_variant, p) };
                    }
                    if vptr.is_null() {
                        let msg = unsafe { take_c_err(err) };
                        return Err(EngineError::Status(GjsStatus::ErrException, msg));
                    }
                    return Ok(vptr);
                }
                if elem_sig == "s" && val.kind() == GjsValueKind::Array {
                    let len = val.array_length()?;
                    let mut cstrs = Vec::with_capacity(len);
                    for i in 0..len {
                        let s = val.array_get(i)?.to_js_string()?;
                        cstrs.push(CString::new(s).unwrap_or_default());
                    }
                    let ptrs: Vec<*const c_char> = cstrs.iter().map(|c| c.as_ptr()).collect();
                    let vptr = unsafe {
                        gi_bridge_variant_new_strv(
                            if ptrs.is_empty() {
                                std::ptr::null()
                            } else {
                                ptrs.as_ptr()
                            },
                            ptrs.len(),
                        )
                    };
                    return Ok(vptr);
                }
                let len = if val.kind() == GjsValueKind::Array {
                    val.array_length()?
                } else {
                    val.get_property("length")?.as_f64()? as usize
                };
                let mut children: Vec<*mut c_void> = Vec::with_capacity(len);
                for i in 0..len {
                    let elem = if val.kind() == GjsValueKind::Array {
                        val.array_get(i)?
                    } else {
                        val.get_property(&i.to_string())?
                    };
                    match self.pack_gvariant(ctx, elem_sig, &elem) {
                        Ok(cp) => children.push(cp),
                        Err(e) => {
                            for p in children {
                                unsafe { gi_bridge_boxed_free(gtype_variant, p) };
                            }
                            return Err(e);
                        }
                    }
                }
                let c_esig = CString::new(elem_sig).unwrap_or_default();
                let mut err: *mut c_char = std::ptr::null_mut();
                let vptr = unsafe {
                    gi_bridge_variant_new_array(
                        c_esig.as_ptr(),
                        if children.is_empty() {
                            std::ptr::null()
                        } else {
                            children.as_ptr()
                        },
                        children.len(),
                        &mut err,
                    )
                };
                for p in children {
                    unsafe { gi_bridge_boxed_free(gtype_variant, p) };
                }
                if vptr.is_null() {
                    let msg = unsafe { take_c_err(err) };
                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                }
                Ok(vptr)
            }
            GVariantSig::DictArray {
                entry_sig,
                key_sig,
                val_sig,
            } => {
                let gtype_variant = unsafe { gi_bridge_gtype_variant() };
                let keys = ctx.own_keys(val)?;
                let mut entries: Vec<*mut c_void> = Vec::with_capacity(keys.len());
                for k in keys {
                    let k_js = ctx.make_string(&k)?;
                    let v_js = val.get_property(&k)?;
                    let kv = match self.pack_gvariant(ctx, key_sig, &k_js) {
                        Ok(p) => p,
                        Err(e) => {
                            for p in entries {
                                unsafe { gi_bridge_boxed_free(gtype_variant, p) };
                            }
                            return Err(e);
                        }
                    };
                    let vv = match self.pack_gvariant(ctx, val_sig, &v_js) {
                        Ok(p) => p,
                        Err(e) => {
                            unsafe { gi_bridge_boxed_free(gtype_variant, kv) };
                            for p in entries {
                                unsafe { gi_bridge_boxed_free(gtype_variant, p) };
                            }
                            return Err(e);
                        }
                    };
                    let entry = unsafe { gi_bridge_variant_new_dict_entry(kv, vv) };
                    unsafe {
                        gi_bridge_boxed_free(gtype_variant, kv);
                        gi_bridge_boxed_free(gtype_variant, vv);
                    }
                    entries.push(entry);
                }
                let c_esig = CString::new(entry_sig).unwrap_or_default();
                let mut err: *mut c_char = std::ptr::null_mut();
                let vptr = unsafe {
                    gi_bridge_variant_new_array(
                        c_esig.as_ptr(),
                        if entries.is_empty() {
                            std::ptr::null()
                        } else {
                            entries.as_ptr()
                        },
                        entries.len(),
                        &mut err,
                    )
                };
                for p in entries {
                    unsafe { gi_bridge_boxed_free(gtype_variant, p) };
                }
                if vptr.is_null() {
                    let msg = unsafe { take_c_err(err) };
                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                }
                Ok(vptr)
            }
            GVariantSig::Tuple(elem_sigs) => {
                let gtype_variant = unsafe { gi_bridge_gtype_variant() };
                let arr_len = val.array_length()?;
                if arr_len != elem_sigs.len() {
                    return Err(EngineError::Status(
                        GjsStatus::ErrInvalidArg,
                        format!(
                            "GVariant tuple '{}' expects {} elements, got {}",
                            sig,
                            elem_sigs.len(),
                            arr_len
                        ),
                    ));
                }
                let mut children: Vec<*mut c_void> = Vec::with_capacity(elem_sigs.len());
                for (i, esig) in elem_sigs.iter().enumerate() {
                    let elem = val.array_get(i)?;
                    match self.pack_gvariant(ctx, esig, &elem) {
                        Ok(cp) => children.push(cp),
                        Err(e) => {
                            for p in children {
                                unsafe { gi_bridge_boxed_free(gtype_variant, p) };
                            }
                            return Err(e);
                        }
                    }
                }
                let vptr = unsafe {
                    gi_bridge_variant_new_tuple(
                        if children.is_empty() {
                            std::ptr::null()
                        } else {
                            children.as_ptr()
                        },
                        children.len(),
                    )
                };
                for p in children {
                    unsafe { gi_bridge_boxed_free(gtype_variant, p) };
                }
                Ok(vptr)
            }
            GVariantSig::DictEntry { key_sig, val_sig } => {
                let gtype_variant = unsafe { gi_bridge_gtype_variant() };
                let k_js = val.array_get(0)?;
                let v_js = val.array_get(1)?;
                let kv = self.pack_gvariant(ctx, key_sig, &k_js)?;
                let vv = match self.pack_gvariant(ctx, val_sig, &v_js) {
                    Ok(p) => p,
                    Err(e) => {
                        unsafe { gi_bridge_boxed_free(gtype_variant, kv) };
                        return Err(e);
                    }
                };
                let entry = unsafe { gi_bridge_variant_new_dict_entry(kv, vv) };
                unsafe {
                    gi_bridge_boxed_free(gtype_variant, kv);
                    gi_bridge_boxed_free(gtype_variant, vv);
                }
                Ok(entry)
            }
        }
    }

    fn unpack_gvariant(
        &self,
        ctx: &EngineContext,
        vptr: *mut c_void,
        deep: bool,
        recursive: bool,
    ) -> EngineResult<JsValue> {
        let gtype_variant = unsafe { gi_bridge_gtype_variant() };
        let cls = unsafe { gi_bridge_variant_classify(vptr) } as u8 as char;
        match cls {
            'b' | 'y' | 'n' | 'q' | 'i' | 'u' | 'x' | 't' | 'h' | 'd' | 's' | 'o' | 'g' => {
                let mut bv = GiBridgeVal::default();
                if unsafe { gi_bridge_variant_get_basic(vptr, &mut bv) } {
                    let jsv = self.bridge_val_to_js(ctx, &bv)?;
                    Ok(jsv)
                } else {
                    ctx.undefined()
                }
            }
            'v' => {
                let inner = unsafe { gi_bridge_variant_get_variant(vptr) };
                if inner.is_null() {
                    return ctx.null();
                }
                if recursive {
                    let res = self.unpack_gvariant(ctx, inner, true, true);
                    unsafe { gi_bridge_boxed_free(gtype_variant, inner) };
                    res
                } else {
                    self.wrap_boxed(ctx, gtype_variant, Some("GLib.Variant"), inner, true)
                }
            }
            'm' => {
                let child = unsafe { gi_bridge_variant_get_maybe(vptr) };
                if child.is_null() {
                    return ctx.null();
                }
                if deep {
                    let res = self.unpack_gvariant(ctx, child, true, recursive);
                    unsafe { gi_bridge_boxed_free(gtype_variant, child) };
                    res
                } else {
                    self.wrap_boxed(ctx, gtype_variant, Some("GLib.Variant"), child, true)
                }
            }
            'a' => {
                let n = unsafe { gi_bridge_variant_n_children(vptr) };
                if unsafe { gi_bridge_variant_is_dict_array(vptr) } {
                    let obj = ctx.make_object()?;
                    for i in 0..n {
                        let entry = unsafe { gi_bridge_variant_get_child_value(vptr, i) };
                        let k_var = unsafe { gi_bridge_variant_get_child_value(entry, 0) };
                        let v_var = unsafe { gi_bridge_variant_get_child_value(entry, 1) };
                        let key_js = self.unpack_gvariant(ctx, k_var, false, false)?;
                        let key_str = key_js.to_js_string()?;
                        let val_js = if deep {
                            let res = self.unpack_gvariant(ctx, v_var, true, recursive);
                            unsafe { gi_bridge_boxed_free(gtype_variant, v_var) };
                            res?
                        } else {
                            // Shallow unpack on dict returns { key: GLib.Variant }
                            // (for a{sv}, GJS unwraps the 'v' container once or keeps inner variant)
                            let vcls = unsafe { gi_bridge_variant_classify(v_var) } as u8 as char;
                            if vcls == 'v' {
                                let inner = unsafe { gi_bridge_variant_get_variant(v_var) };
                                unsafe { gi_bridge_boxed_free(gtype_variant, v_var) };
                                self.wrap_boxed(ctx, gtype_variant, Some("GLib.Variant"), inner, true)?
                            } else {
                                self.wrap_boxed(ctx, gtype_variant, Some("GLib.Variant"), v_var, true)?
                            }
                        };
                        unsafe {
                            gi_bridge_boxed_free(gtype_variant, k_var);
                            gi_bridge_boxed_free(gtype_variant, entry);
                        }
                        obj.set_property(&key_str, &val_js)?;
                    }
                    Ok(obj)
                } else {
                    let arr = ctx.make_array(n)?;
                    for i in 0..n {
                        let child = unsafe { gi_bridge_variant_get_child_value(vptr, i) };
                        let elem = if deep {
                            let res = self.unpack_gvariant(ctx, child, true, recursive);
                            unsafe { gi_bridge_boxed_free(gtype_variant, child) };
                            res?
                        } else {
                            self.wrap_boxed(ctx, gtype_variant, Some("GLib.Variant"), child, true)?
                        };
                        arr.array_set(i, &elem)?;
                    }
                    Ok(arr)
                }
            }
            '(' | '{' => {
                let n = unsafe { gi_bridge_variant_n_children(vptr) };
                let arr = ctx.make_array(n)?;
                for i in 0..n {
                    let child = unsafe { gi_bridge_variant_get_child_value(vptr, i) };
                    let elem = if deep {
                        let res = self.unpack_gvariant(ctx, child, true, recursive);
                        unsafe { gi_bridge_boxed_free(gtype_variant, child) };
                        res?
                    } else {
                        self.wrap_boxed(ctx, gtype_variant, Some("GLib.Variant"), child, true)?
                    };
                    arr.array_set(i, &elem)?;
                }
                Ok(arr)
            }
            _ => ctx.undefined(),
        }
    }

    /* ---------------- Full GLib.Bytes Class ---------------- */

    fn build_glib_bytes_class(&self, ctx: &EngineContext) -> EngineResult<JsValue> {
        let gtype_bytes = unsafe { gi_bridge_gtype_bytes() };
        let gi = self.clone();

        let ctor = ctx.make_function("Bytes", move |inv| {
            let bytes: Vec<u8> = if let Some(arg) = inv.args.first() {
                read_js_bytes(arg)?
            } else {
                Vec::new()
            };
            let bptr = unsafe {
                gi_bridge_bytes_new(
                    if bytes.is_empty() {
                        std::ptr::null()
                    } else {
                        bytes.as_ptr()
                    },
                    bytes.len(),
                )
            };
            gi.wrap_boxed(inv.ctx, gtype_bytes, Some("GLib.Bytes"), bptr, true)
        })?;

        let proto = ctor.get_property("prototype")?;
        ctor.set_property("$gtype", &self.wrap_gtype(ctx, gtype_bytes)?)?;
        {
            let mut inner = self.inner.borrow_mut();
            inner
                .struct_ctors_by_name
                .insert("GLib.Bytes".into(), ctor.clone().into_raw());
            inner
                .struct_protos_by_name
                .insert("GLib.Bytes".into(), proto.clone().into_raw());
            inner
                .struct_protos_by_gtype
                .insert(gtype_bytes, proto.clone().into_raw());
        }

        self.install_struct_gi_methods(
            ctx,
            "GLib",
            "Bytes",
            &ctor,
            &proto,
            &["get_size", "get_data", "toArray"],
        )?;

        let f_size = ctx.make_function("get_size", |inv| {
            let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let bptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
            let sz = unsafe { gi_bridge_bytes_get_size(bptr) };
            inv.ctx.make_f64(sz as f64)
        })?;
        proto.set_property("get_size", &f_size)?;

        let gi_arr = self.clone();
        let f_to_array = ctx.make_function("toArray", move |inv| {
            let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
            let bptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
            let mut len = 0usize;
            let data_ptr = unsafe { gi_bridge_bytes_get_data(bptr, &mut len) };
            let slice = if data_ptr.is_null() || len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(data_ptr, len) }
            };
            gi_arr.make_js_uint8_array(inv.ctx, slice)
        })?;
        proto.set_property("toArray", &f_to_array)?;
        proto.set_property("get_data", &f_to_array)?;

        Ok(ctor)
    }

    /// Install field getters on GIO D-Bus introspection structs (`DBusNodeInfo`,
    /// `DBusInterfaceInfo`, `DBusMethodInfo`, `DBusSignalInfo`, `DBusPropertyInfo`, `DBusArgInfo`)
    /// so `Gio.DBusNodeInfo.new_for_xml(xml).interfaces[0]` and `.methods`/`.signals`/`.properties` work.
    fn install_gio_dbus_introspection_fields(
        &self,
        ctx: &EngineContext,
        struct_name: &str,
        ctor: &JsValue,
        proto: &JsValue,
    ) -> EngineResult<()> {
        let get_str_opt = |ctx: &EngineContext, p: *const c_char| -> EngineResult<JsValue> {
            if p.is_null() {
                ctx.null()
            } else {
                let s = unsafe { CStr::from_ptr(p).to_string_lossy() };
                ctx.make_string(&s)
            }
        };

        match struct_name {
            "DBusNodeInfo" => {
                let gi = self.clone();
                let _ = ctx.define_accessor(
                    proto,
                    "interfaces",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        let n = unsafe { gi_bridge_dbus_node_info_n_interfaces(ptr) };
                        let gt = unsafe {
                            let c_gio = CString::new("Gio").unwrap();
                            let c_name = CString::new("DBusInterfaceInfo").unwrap();
                            gi_bridge_struct_get_gtype(c_gio.as_ptr(), c_name.as_ptr())
                        };
                        let arr = inv.ctx.make_array(n)?;
                        for i in 0..n {
                            let item = unsafe { gi_bridge_dbus_node_info_get_interface(ptr, i) };
                            let js_item =
                                gi.wrap_boxed(inv.ctx, gt, Some("Gio.DBusInterfaceInfo"), item, true)?;
                            arr.array_set(i, &js_item)?;
                        }
                        Ok(arr)
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );
            }
            "DBusInterfaceInfo" => {
                let gi_xml = self.clone();
                let f_new_xml = ctx.make_function("new_for_xml", move |inv| {
                    let xml = inv
                        .args
                        .first()
                        .ok_or_else(|| {
                            EngineError::Status(
                                GjsStatus::ErrInvalidArg,
                                "DBusInterfaceInfo.new_for_xml requires XML string".into(),
                            )
                        })?;
                    if xml.kind() != GjsValueKind::String {
                        return Err(EngineError::Status(
                            GjsStatus::ErrType,
                            "DBusInterfaceInfo.new_for_xml expects an XML string".into(),
                        ));
                    }
                    let gio = gi_xml.load_namespace(inv.ctx, "Gio", None)?;
                    let node_cls = gio.get_property("DBusNodeInfo")?;
                    let new_fn = node_cls.get_property("new_for_xml")?;
                    let node_info = inv.ctx.call(&new_fn, Some(&node_cls), &[xml])?;
                    let ifaces = node_info.get_property("interfaces")?;
                    if ifaces.kind() == GjsValueKind::Array && ifaces.array_length()? > 0 {
                        ifaces.array_get(0)
                    } else {
                        Err(EngineError::Status(
                            GjsStatus::ErrException,
                            "D-Bus XML contains no <interface> elements".into(),
                        ))
                    }
                })?;
                ctor.set_property("new_for_xml", &f_new_xml)?;

                let _ = ctx.define_accessor(
                    proto,
                    "name",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        get_str_opt(inv.ctx, unsafe { gi_bridge_dbus_iface_info_get_name(ptr) })
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );

                let gi_m = self.clone();
                let _ = ctx.define_accessor(
                    proto,
                    "methods",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        let n = unsafe { gi_bridge_dbus_iface_info_n_methods(ptr) };
                        let gt = unsafe {
                            let c_gio = CString::new("Gio").unwrap();
                            let c_name = CString::new("DBusMethodInfo").unwrap();
                            gi_bridge_struct_get_gtype(c_gio.as_ptr(), c_name.as_ptr())
                        };
                        let arr = inv.ctx.make_array(n)?;
                        for i in 0..n {
                            let item = unsafe { gi_bridge_dbus_iface_info_get_method(ptr, i) };
                            let js_item =
                                gi_m.wrap_boxed(inv.ctx, gt, Some("Gio.DBusMethodInfo"), item, true)?;
                            arr.array_set(i, &js_item)?;
                        }
                        Ok(arr)
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );

                let gi_s = self.clone();
                let _ = ctx.define_accessor(
                    proto,
                    "signals",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        let n = unsafe { gi_bridge_dbus_iface_info_n_signals(ptr) };
                        let gt = unsafe {
                            let c_gio = CString::new("Gio").unwrap();
                            let c_name = CString::new("DBusSignalInfo").unwrap();
                            gi_bridge_struct_get_gtype(c_gio.as_ptr(), c_name.as_ptr())
                        };
                        let arr = inv.ctx.make_array(n)?;
                        for i in 0..n {
                            let item = unsafe { gi_bridge_dbus_iface_info_get_signal(ptr, i) };
                            let js_item =
                                gi_s.wrap_boxed(inv.ctx, gt, Some("Gio.DBusSignalInfo"), item, true)?;
                            arr.array_set(i, &js_item)?;
                        }
                        Ok(arr)
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );

                let gi_p = self.clone();
                let _ = ctx.define_accessor(
                    proto,
                    "properties",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        let n = unsafe { gi_bridge_dbus_iface_info_n_properties(ptr) };
                        let gt = unsafe {
                            let c_gio = CString::new("Gio").unwrap();
                            let c_name = CString::new("DBusPropertyInfo").unwrap();
                            gi_bridge_struct_get_gtype(c_gio.as_ptr(), c_name.as_ptr())
                        };
                        let arr = inv.ctx.make_array(n)?;
                        for i in 0..n {
                            let item = unsafe { gi_bridge_dbus_iface_info_get_property(ptr, i) };
                            let js_item = gi_p.wrap_boxed(
                                inv.ctx,
                                gt,
                                Some("Gio.DBusPropertyInfo"),
                                item,
                                true,
                            )?;
                            arr.array_set(i, &js_item)?;
                        }
                        Ok(arr)
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );
            }
            "DBusMethodInfo" => {
                let _ = ctx.define_accessor(
                    proto,
                    "name",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        get_str_opt(inv.ctx, unsafe { gi_bridge_dbus_method_info_get_name(ptr) })
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );

                let gi_in = self.clone();
                let _ = ctx.define_accessor(
                    proto,
                    "in_args",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        let n = unsafe { gi_bridge_dbus_method_info_n_in_args(ptr) };
                        let gt = unsafe {
                            let c_gio = CString::new("Gio").unwrap();
                            let c_name = CString::new("DBusArgInfo").unwrap();
                            gi_bridge_struct_get_gtype(c_gio.as_ptr(), c_name.as_ptr())
                        };
                        let arr = inv.ctx.make_array(n)?;
                        for i in 0..n {
                            let item = unsafe { gi_bridge_dbus_method_info_get_in_arg(ptr, i) };
                            let js_item =
                                gi_in.wrap_boxed(inv.ctx, gt, Some("Gio.DBusArgInfo"), item, true)?;
                            arr.array_set(i, &js_item)?;
                        }
                        Ok(arr)
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );

                let gi_out = self.clone();
                let _ = ctx.define_accessor(
                    proto,
                    "out_args",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        let n = unsafe { gi_bridge_dbus_method_info_n_out_args(ptr) };
                        let gt = unsafe {
                            let c_gio = CString::new("Gio").unwrap();
                            let c_name = CString::new("DBusArgInfo").unwrap();
                            gi_bridge_struct_get_gtype(c_gio.as_ptr(), c_name.as_ptr())
                        };
                        let arr = inv.ctx.make_array(n)?;
                        for i in 0..n {
                            let item = unsafe { gi_bridge_dbus_method_info_get_out_arg(ptr, i) };
                            let js_item =
                                gi_out.wrap_boxed(inv.ctx, gt, Some("Gio.DBusArgInfo"), item, true)?;
                            arr.array_set(i, &js_item)?;
                        }
                        Ok(arr)
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );
            }
            "DBusSignalInfo" => {
                let _ = ctx.define_accessor(
                    proto,
                    "name",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        get_str_opt(inv.ctx, unsafe { gi_bridge_dbus_signal_info_get_name(ptr) })
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );

                let gi_a = self.clone();
                let _ = ctx.define_accessor(
                    proto,
                    "args",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        let n = unsafe { gi_bridge_dbus_signal_info_n_args(ptr) };
                        let gt = unsafe {
                            let c_gio = CString::new("Gio").unwrap();
                            let c_name = CString::new("DBusArgInfo").unwrap();
                            gi_bridge_struct_get_gtype(c_gio.as_ptr(), c_name.as_ptr())
                        };
                        let arr = inv.ctx.make_array(n)?;
                        for i in 0..n {
                            let item = unsafe { gi_bridge_dbus_signal_info_get_arg(ptr, i) };
                            let js_item =
                                gi_a.wrap_boxed(inv.ctx, gt, Some("Gio.DBusArgInfo"), item, true)?;
                            arr.array_set(i, &js_item)?;
                        }
                        Ok(arr)
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );
            }
            "DBusPropertyInfo" => {
                let _ = ctx.define_accessor(
                    proto,
                    "name",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        get_str_opt(inv.ctx, unsafe { gi_bridge_dbus_prop_info_get_name(ptr) })
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );
                let _ = ctx.define_accessor(
                    proto,
                    "signature",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        get_str_opt(inv.ctx, unsafe {
                            gi_bridge_dbus_prop_info_get_signature(ptr)
                        })
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );
                let _ = ctx.define_accessor(
                    proto,
                    "flags",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        inv.ctx
                            .make_i32(unsafe { gi_bridge_dbus_prop_info_get_flags(ptr) } as i32)
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );
            }
            "DBusArgInfo" => {
                let _ = ctx.define_accessor(
                    proto,
                    "name",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        get_str_opt(inv.ctx, unsafe { gi_bridge_dbus_arg_info_get_name(ptr) })
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );
                let _ = ctx.define_accessor(
                    proto,
                    "signature",
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let hp = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED)?;
                        let ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
                        get_str_opt(inv.ctx, unsafe {
                            gi_bridge_dbus_arg_info_get_signature(ptr)
                        })
                    }),
                    None::<fn(&gjs_engine_abi::CallbackInvocation<'_>) -> EngineResult<JsValue>>,
                );
            }
            _ => {}
        }
        Ok(())
    }

    fn apply_gtk_overrides(&self, ctx: &EngineContext, gtk: &JsValue) -> EngineResult<()> {
        let gobj = self.load_namespace(ctx, "GObject", None)?;
        for (gtk_key, gobj_key) in [
            ("template", "__gtkTemplate__"),
            ("children", "__gtkChildren__"),
            ("internalChildren", "__gtkInternalChildren__"),
            ("cssName", "__gtkCssName__"),
        ] {
            if let Ok(sym) = gobj.get_property(gobj_key) {
                let _ = gtk.set_property(gtk_key, &sym);
            }
        }
        Ok(())
    }

    fn build_gtk_closure_expression_class(
        &self,
        ctx: &EngineContext,
        gtype: u64,
    ) -> EngineResult<JsValue> {
        let gi = self.clone();
        let ctor = ctx.make_function("ClosureExpression", move |inv| {
            if inv.args.len() < 2 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "new Gtk.ClosureExpression(valueType, callback, params) requires at least 2 arguments".into(),
                ));
            }
            let value_gtype = extract_gtype_from_js(&inv.args[0]).unwrap_or(0);
            let Some(cb_fn) = gi.normalize_callable(inv.ctx, &inv.args[1])? else {
                return Err(EngineError::Status(
                    GjsStatus::ErrType,
                    "Gtk.ClosureExpression callback must be a function".into(),
                ));
            };
            let mut param_ptrs: Vec<*mut c_void> = Vec::new();
            if let Some(params_arg) = inv.args.get(2) {
                if params_arg.kind() == GjsValueKind::Array {
                    let len = params_arg.array_length()?;
                    for i in 0..len {
                        let elem = params_arg.array_get(i)?;
                        if let Ok(p) = inv.ctx.get_native_ptr(&elem, CLASS_TAG_EXPRESSION) {
                            param_ptrs.push(p);
                        }
                    }
                }
            }

            struct ExprCbState {
                ctx_weak: WeakEngineContext,
                gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
                cb_handle: GjsValueHandle,
            }
            impl Drop for ExprCbState {
                fn drop(&mut self) {
                    if let Some(ctx) = self.ctx_weak.upgrade() {
                        unsafe {
                            (ctx.vt().value_release)(ctx.raw(), self.cb_handle);
                        }
                    }
                }
            }
            unsafe extern "C" fn expr_trampoline(
                ud: *mut c_void,
                params: *const GiBridgeVal,
                n_params: u32,
                out_ret: *mut GiBridgeVal,
            ) {
                let state = &*(ud as *const ExprCbState);
                let Some(ctx) = state.ctx_weak.upgrade() else { return; };
                let Some(gi_inner) = state.gi_weak.upgrade() else { return; };
                let gi = GiContextState { inner: gi_inner };
                let Ok(cb_fn) = ctx.wrap_retained(state.cb_handle) else { return; };
                let slice = if params.is_null() || n_params == 0 {
                    &[]
                } else {
                    std::slice::from_raw_parts(params, (n_params as usize).min(16))
                };
                let mut js_args = Vec::with_capacity(slice.len());
                for pv in slice {
                    if let Ok(jv) = gi.bridge_val_to_js(&ctx, pv) {
                        js_args.push(jv);
                    }
                }
                let refs: Vec<&JsValue> = js_args.iter().collect();
                if let Ok(rv) = ctx.call(&cb_fn, None, &refs) {
                    if !out_ret.is_null() && rv.kind() != GjsValueKind::Undefined {
                        if let Ok((mut bv, keep)) = gi.js_to_bridge_val(&rv) {
                            if bv.tag == GiBridgeValTag::String && !bv.str_val.is_null() {
                                bv.str_val = gi_bridge_strdup(bv.str_val);
                                bv.owned = true;
                            }
                            *out_ret = bv;
                            drop(keep);
                        }
                    }
                }
            }
            unsafe extern "C" fn expr_destroy(ud: *mut c_void) {
                if !ud.is_null() {
                    drop(Box::from_raw(ud as *mut ExprCbState));
                }
            }

            let state = Box::into_raw(Box::new(ExprCbState {
                ctx_weak: inv.ctx.downgrade(),
                gi_weak: Rc::downgrade(&gi.inner),
                cb_handle: cb_fn.into_raw(),
            })) as *mut c_void;

            let expr_ptr = unsafe {
                gi_bridge_gtk_closure_expression_new(
                    value_gtype,
                    expr_trampoline,
                    state,
                    expr_destroy,
                    if param_ptrs.is_empty() {
                        std::ptr::null()
                    } else {
                        param_ptrs.as_ptr()
                    },
                    param_ptrs.len(),
                )
            };
            if expr_ptr.is_null() {
                return Err(EngineError::Status(
                    GjsStatus::ErrException,
                    "gtk_closure_expression_new failed".into(),
                ));
            }
            let obj = unsafe {
                inv.ctx.make_native_object(
                    CLASS_TAG_EXPRESSION,
                    expr_ptr,
                    Some(expression_finalizer),
                    std::ptr::null_mut(),
                )?
            };
            if let Some(&ph) = gi.inner.borrow().class_protos_by_gtype.get(&gtype) {
                if let Ok(p) = inv.ctx.wrap_retained(ph) {
                    let _ = inv.ctx.set_prototype(&obj, &p);
                }
            }
            Ok(obj)
        })?;

        let proto = ctor.get_property("prototype")?;
        if gtype != 0 {
            let gt_val = self.wrap_gtype(ctx, gtype)?;
            ctor.set_property("$gtype", &gt_val)?;
        }
        {
            let mut inner = self.inner.borrow_mut();
            inner
                .class_ctors_by_name
                .insert("Gtk.ClosureExpression".into(), ctor.clone().into_raw());
            if gtype != 0 {
                inner
                    .class_protos_by_gtype
                    .insert(gtype, proto.clone().into_raw());
            }
        }
        Ok(ctor)
    }

    /* ---------------- GObject & GInterface Classes ---------------- */

    fn build_object_class(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        obj_name: &str,
        gtype: u64,
        is_interface: bool,
    ) -> EngineResult<JsValue> {
        let full_key = format!("{namespace}.{obj_name}");
        if let Some(&h) = self.inner.borrow().class_ctors_by_name.get(&full_key) {
            return ctx.wrap_retained(h);
        }

        // Special fundamental type: Gtk.ClosureExpression (not a GObject subtype)
        if namespace == "Gtk" && obj_name == "ClosureExpression" {
            return self.build_gtk_closure_expression_class(ctx, gtype);
        }

        let is_root_gobject = namespace == "GObject" && obj_name == "Object";

        // Resolve parent prototype BEFORE creating this class so prototype chains are true GI inheritance
        let parent_proto = if is_root_gobject {
            None
        } else if !is_interface {
            let c_ns = CString::new(namespace).unwrap_or_default();
            let c_name = CString::new(obj_name).unwrap_or_default();
            let mut pns_ptr: *mut c_char = std::ptr::null_mut();
            let mut pname_ptr: *mut c_char = std::ptr::null_mut();
            let mut pgtype: u64 = 0;
            if unsafe {
                gi_bridge_object_get_parent(
                    c_ns.as_ptr(),
                    c_name.as_ptr(),
                    &mut pns_ptr,
                    &mut pname_ptr,
                    &mut pgtype,
                )
            } {
                let pns = unsafe { take_c_err(pns_ptr) };
                let pname = unsafe { take_c_err(pname_ptr) };
                if !pns.is_empty() && !pname.is_empty() {
                    let parent_ctor = self.build_object_class(ctx, &pns, &pname, pgtype, false)?;
                    Some(parent_ctor.get_property("prototype")?)
                } else {
                    Some(self.ensure_gobject_base_proto(ctx)?)
                }
            } else {
                Some(self.ensure_gobject_base_proto(ctx)?)
            }
        } else {
            Some(self.ensure_gobject_base_proto(ctx)?)
        };

        let is_fundamental = gtype != 0
            && !is_interface
            && !is_root_gobject
            && !unsafe { gi_bridge_gtype_is_a(gtype, gi_bridge_gtype_object()) };
        let fund_ns = CString::new(namespace).unwrap_or_default();
        let fund_name = CString::new(obj_name).unwrap_or_default();
        let fund_new_cfn = if is_fundamental {
            let c_new = CString::new("new").unwrap_or_default();
            unsafe { gi_bridge_compile_function(fund_ns.as_ptr(), fund_name.as_ptr(), c_new.as_ptr()) }
        } else {
            std::ptr::null()
        } as usize;

        let gi = self.clone();
        let raw_ctor = ctx.make_function(obj_name, move |inv| {
            if is_fundamental && fund_new_cfn != 0 {
                let n_in = inv.args.len().min(16);
                let mut bvals = [GiBridgeVal::default(); 16];
                let mut keepers: [BridgeKeeper; 16] = std::array::from_fn(|_| BridgeKeeper::None);
                for i in 0..n_in {
                    let (bv, keep) = gi.js_to_bridge_val(&inv.args[i])?;
                    bvals[i] = bv;
                    keepers[i] = keep;
                }
                let mut out_vals = [GiBridgeVal::default(); 4];
                let mut out_count = 0usize;
                let mut ret = GiBridgeVal::default();
                let mut gerr = GiBridgeGError::default();
                let ok = unsafe {
                    gi_bridge_invoke_compiled_ex(
                        fund_new_cfn as *const GiCompiledFunc,
                        std::ptr::null_mut(),
                        bvals.as_ptr(),
                        n_in,
                        out_vals.as_mut_ptr(),
                        out_vals.len(),
                        &mut out_count,
                        &mut ret,
                        &mut gerr,
                    )
                };
                drop(keepers);
                if !ok {
                    let msg = unsafe {
                        if !gerr.message.is_null() {
                            CStr::from_ptr(gerr.message).to_string_lossy().into_owned()
                        } else {
                            "fundamental constructor failed".into()
                        }
                    };
                    unsafe { gi_bridge_gerror_clear(&mut gerr) };
                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                }
                let js_ret = gi.bridge_val_to_js(inv.ctx, &ret)?;
                if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                    unsafe { gi_bridge_val_clear(&mut ret) };
                }
                return Ok(js_ret);
            }
            // Invoke `this._init(...args)` matching GNOME GJS semantics so subclasses can
            // override `_init(params) { super._init(...); }` OR use ES6 `constructor(params) { super(...); }`.
            if let Ok(init_fn) = inv.this_val.get_property("_init") {
                if let Some(callable_init) = gi.normalize_callable(inv.ctx, &init_fn)? {
                    let arg_refs: Vec<&JsValue> = inv.args.iter().collect();
                    inv.ctx.call(&callable_init, Some(&inv.this_val), &arg_refs)?;
                }
            }
            // Fallback: if `_init` was overridden without calling `super._init()`, ensure C GObject exists.
            if inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT).is_err() {
                gi.construct_gobject_on_this(inv.ctx, &inv.this_val, gtype, inv.args.first())?;
            }
            inv.ctx.undefined()
        })?;

        let ctor_display_name = format!("{namespace}_{obj_name}");
        let wrap_ctor_factory = ctx.eval_script(
            r#"(function(rawCtor, ctorName) {
                const fn = function(...args) {
                    if (!new.target) {
                        throw new TypeError(`Constructor called as normal method. Use 'new ${ctorName}()'`);
                    }
                    const ret = rawCtor.apply(this, args);
                    if (ret !== undefined && ret !== null && (typeof ret === 'object' || typeof ret === 'function')) {
                        return ret;
                    }
                    return this;
                };
                Object.defineProperty(fn, 'name', { value: ctorName, configurable: true });
                Object.defineProperty(fn, 'toString', {
                    value: function() { return `function ${ctorName}() {\n    [native code]\n}`; },
                    writable: true,
                    enumerable: false,
                    configurable: true,
                });
                return fn;
            })"#,
            "<gjs-object-ctor-wrap>",
        )?;
        let ctor = ctx.call(
            &wrap_ctor_factory,
            None,
            &[&raw_ctor, &ctx.make_string(&ctor_display_name)?],
        )?;

        let proto = ctor.get_property("prototype")?;
        if is_root_gobject {
            self.install_gobject_base_methods(ctx, &proto)?;
            self.inner.borrow_mut().gobject_base_proto = Some(proto.clone().into_raw());
        } else if let Some(ref pproto) = parent_proto {
            ctx.set_prototype(&proto, pproto)?;
        }

        // Install static `find_property(name)` & `list_properties()` on GObject.Object and subclasses
        // (supports both `GObject.Object.find_property.call(Gio.ThemedIcon, 'name')` and `Gio.ThemedIcon.find_property('name')`).
        if !is_interface {
            let gi_fp = self.clone();
            let find_prop_fn = ctx.make_function("find_property", move |inv| {
                let target_gtype = extract_gtype_from_js(&inv.this_val).unwrap_or(gtype);
                let Some(name_arg) = inv.args.first() else {
                    return inv.ctx.null();
                };
                let prop_name = name_arg.to_js_string()?;
                let c_name = CString::new(prop_name.as_str()).unwrap_or_default();
                let pspec = unsafe { gi_bridge_gobject_find_raw_pspec(target_gtype, c_name.as_ptr()) };
                gi_fp.wrap_raw_pspec(inv.ctx, pspec)
            })?;
            ctor.set_property("find_property", &find_prop_fn)?;

            let gi_lp = self.clone();
            let list_props_fn = ctx.make_function("list_properties", move |inv| {
                let target_gtype = extract_gtype_from_js(&inv.this_val).unwrap_or(gtype);
                let mut raw_specs: *mut *mut c_void = std::ptr::null_mut();
                let n = unsafe { gi_bridge_gobject_list_raw_pspecs(target_gtype, &mut raw_specs) };
                let arr = inv.ctx.make_array(n)?;
                if !raw_specs.is_null() && n > 0 {
                    let slice = unsafe { std::slice::from_raw_parts(raw_specs, n) };
                    for (i, &ps) in slice.iter().enumerate() {
                        let wrapped = gi_lp.wrap_raw_pspec(inv.ctx, ps)?;
                        arr.array_set(i, &wrapped)?;
                    }
                    unsafe { gi_bridge_free_ptr_array(raw_specs as *mut c_void) };
                }
                Ok(arr)
            })?;
            ctor.set_property("list_properties", &list_props_fn)?;
        }

        // Register in cache BEFORE installing methods/properties to prevent cycles
        {
            let mut inner = self.inner.borrow_mut();
            inner
                .class_ctors_by_name
                .insert(full_key, ctor.clone().into_raw());
            if gtype != 0 {
                inner
                    .class_protos_by_gtype
                    .insert(gtype, proto.clone().into_raw());
            }
        }

        if gtype != 0 {
            let gt_val = self.wrap_gtype(ctx, gtype)?;
            ctor.set_property("$gtype", &gt_val)?;
            if is_interface {
                // Expose own enumerable `toString` on GI interface prototypes (matching GNOME GJS)
                // Use gobject_wrappers-first lookup so finalized objects never dereference freed ptr!
                let iface_label = format!("{namespace}.{obj_name}");
                let gi_its = self.clone();
                let iface_to_str = ctx.make_function("toString", move |inv| {
                    if let Ok(ptr) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT) {
                        let (state_prefix, label) = {
                            let inner = gi_its.inner.borrow();
                            if let Some(&data_addr) = inner.gobject_wrappers.get(&(ptr as usize)) {
                                let data = unsafe { &*(data_addr as *const ToggleWrapperData) };
                                let pfx = if data.shared.c_finalized.load(Ordering::Acquire) {
                                    "(FINALIZED) "
                                } else if data.shared.disposed.load(Ordering::Acquire) {
                                    "(DISPOSED) "
                                } else {
                                    ""
                                };
                                (pfx, data.type_label.clone())
                            } else {
                                let gt = unsafe { gi_bridge_gobject_get_type(ptr) };
                                let tname = unsafe {
                                    let p = gi_bridge_gtype_name(gt);
                                    if p.is_null() {
                                        iface_label.clone()
                                    } else {
                                        CStr::from_ptr(p).to_string_lossy().into_owned()
                                    }
                                };
                                ("", tname)
                            }
                        };
                        let kind_key = if label.contains('.') { "GIName" } else { "GType" };
                        return inv.ctx.make_string(&format!(
                            "[object {state_prefix}instance wrapper {kind_key}:{label} jsobj@0x{:x} native@0x{:x}]",
                            inv.this_val.raw() as usize,
                            ptr as usize
                        ));
                    }
                    inv.ctx.make_string(&format!("[object interface prototype GIName:{iface_label}]"))
                })?;
                let _ = proto.set_property("toString", &iface_to_str);

                // Allow `obj instanceof Gio.Action` / `customObj instanceof Gio.ListModel`
                let is_a_fn = ctx.make_function("__gjs_iface_has_instance", move |inv| {
                    let Some(inst) = inv.args.first() else {
                        return inv.ctx.make_bool(false);
                    };
                    let Ok(ptr) = inv.ctx.get_native_ptr(inst, CLASS_TAG_GOBJECT) else {
                        return inv.ctx.make_bool(false);
                    };
                    let inst_gt = unsafe { gi_bridge_gobject_get_type(ptr) };
                    inv.ctx.make_bool(unsafe { gi_bridge_gtype_is_a(inst_gt, gtype) })
                })?;
                let install_has_inst = ctx.eval_script(
                    "(function(ctor, fn) { Object.defineProperty(ctor, Symbol.hasInstance, { value: fn, configurable: true }); })",
                    "<gjs-has-instance>",
                )?;
                let _ = ctx.call(&install_has_inst, None, &[&ctor, &is_a_fn]);
            } else {
                self.install_gtype_property_accessors(ctx, &proto, gtype)?;
            }
        }

        // Install GI methods (instance + static constructors)
        let mut methods: Vec<(String, bool, bool)> = Vec::new();
        unsafe extern "C" fn visit_m(
            name: *const c_char,
            is_method: bool,
            is_ctor: bool,
            ud: *mut c_void,
        ) {
            let vec = &mut *(ud as *mut Vec<(String, bool, bool)>);
            if !name.is_null() {
                vec.push((
                    CStr::from_ptr(name).to_string_lossy().into_owned(),
                    is_method,
                    is_ctor,
                ));
            }
        }
        let c_ns = CString::new(namespace).unwrap_or_default();
        let c_name = CString::new(obj_name).unwrap_or_default();
        unsafe {
            gi_bridge_object_list_methods(
                c_ns.as_ptr(),
                c_name.as_ptr(),
                visit_m,
                (&mut methods as *mut Vec<_>) as *mut c_void,
            );
        }

        for (mname, is_method, is_ctor) in methods {
            if matches!(
                mname.as_str(),
                "connect"
                    | "connect_after"
                    | "disconnect"
                    | "emit"
                    | "notify"
                    | "get_property"
                    | "set_property"
                    | "_init"
                    | "connectObject"
                    | "disconnectObject"
            ) {
                continue;
            }
            let fn_val = self.make_gi_function(
                ctx,
                namespace,
                Some(obj_name),
                &mname,
                is_method && !is_ctor,
                true,
            )?;
            if is_method && !is_ctor {
                let _ = proto.set_property(&mname, &fn_val);
            } else {
                let _ = ctor.set_property(&mname, &fn_val);
            }
        }

        // Install `vfunc_<name>` invokers on `proto` to support parent chaining (`super.vfunc_*`)
        // and direct vfunc invocation against this class's GType vtable.
        let mut vfunc_names: Vec<String> = Vec::new();
        unsafe extern "C" fn visit_vf(name: *const c_char, ud: *mut c_void) {
            let vec = &mut *(ud as *mut Vec<String>);
            if !name.is_null() {
                vec.push(CStr::from_ptr(name).to_string_lossy().into_owned());
            }
        }
        unsafe {
            gi_bridge_object_list_vfuncs(
                c_ns.as_ptr(),
                c_name.as_ptr(),
                visit_vf,
                (&mut vfunc_names as *mut Vec<_>) as *mut c_void,
            );
        }
        for vname in vfunc_names {
            let prop_name = format!("vfunc_{vname}");
            let ns_vf = CString::new(namespace).unwrap_or_default();
            let own_vf = CString::new(obj_name).unwrap_or_default();
            let vn_vf = CString::new(vname.as_str()).unwrap_or_default();
            let gi_vf = self.clone();
            let vf_fn = ctx.make_function(&prop_name, move |inv| {
                let inst_ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                let n_in = inv.args.len().min(16);
                let mut bvals_stack = [GiBridgeVal::default(); 16];
                let mut keepers_stack: [BridgeKeeper; 16] =
                    std::array::from_fn(|_| BridgeKeeper::None);
                for i in 0..n_in {
                    let (bv, keep) = gi_vf.js_to_bridge_val(&inv.args[i])?;
                    bvals_stack[i] = bv;
                    keepers_stack[i] = keep;
                }
                let mut out_vals = [GiBridgeVal::default(); 8];
                let mut out_count = 0usize;
                let mut ret = GiBridgeVal::default();
                let mut gerr = GiBridgeGError::default();
                let ok = unsafe {
                    gi_bridge_invoke_vfunc(
                        ns_vf.as_ptr(),
                        own_vf.as_ptr(),
                        vn_vf.as_ptr(),
                        gtype,
                        inst_ptr,
                        if n_in == 0 {
                            std::ptr::null()
                        } else {
                            bvals_stack.as_ptr()
                        },
                        n_in,
                        out_vals.as_mut_ptr(),
                        out_vals.len(),
                        &mut out_count,
                        &mut ret,
                        &mut gerr,
                    )
                };
                if !ok {
                    drop(keepers_stack);
                    let domain = gerr.domain;
                    let code = gerr.code;
                    let msg = if gerr.message.is_null() {
                        "vfunc invocation failed".to_string()
                    } else {
                        unsafe { CStr::from_ptr(gerr.message).to_string_lossy().into_owned() }
                    };
                    unsafe { gi_bridge_gerror_clear(&mut gerr) };
                    if domain != 0 {
                        let err_js = gi_vf.make_gerror_js(inv.ctx, domain, code, &msg)?;
                        let (_, sentinel_fn) = gi_vf.ensure_throw_helpers(inv.ctx)?;
                        return inv.ctx.call(&sentinel_fn, None, &[&err_js]);
                    }
                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                }
                if out_count > 0 {
                    let has_ret = ret.tag != GiBridgeValTag::Void;
                    let total = out_count + if has_ret { 1 } else { 0 };
                    if total == 1 && !has_ret {
                        let jv = gi_vf.bridge_val_to_js(inv.ctx, &out_vals[0])?;
                        if out_vals[0].owned || out_vals[0].tag == GiBridgeValTag::Boxed {
                            unsafe { gi_bridge_val_clear(&mut out_vals[0]) };
                        }
                        drop(keepers_stack);
                        return Ok(jv);
                    }
                    let arr = inv.ctx.make_array(total)?;
                    let mut idx = 0usize;
                    if has_ret {
                        let rv = gi_vf.bridge_val_to_js(inv.ctx, &ret)?;
                        if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                            unsafe { gi_bridge_val_clear(&mut ret) };
                        }
                        arr.array_set(idx, &rv)?;
                        idx += 1;
                    }
                    for ov in &mut out_vals[..out_count] {
                        let jv = gi_vf.bridge_val_to_js(inv.ctx, ov)?;
                        if ov.owned || ov.tag == GiBridgeValTag::Boxed {
                            unsafe { gi_bridge_val_clear(ov) };
                        }
                        arr.array_set(idx, &jv)?;
                        idx += 1;
                    }
                    drop(keepers_stack);
                    Ok(arr)
                } else {
                    let rv = gi_vf.bridge_val_to_js(inv.ctx, &ret)?;
                    if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                        unsafe { gi_bridge_val_clear(&mut ret) };
                    }
                    drop(keepers_stack);
                    Ok(rv)
                }
            })?;
            let (wrap_fn, _) = self.ensure_throw_helpers(ctx)?;
            let wrapped_vf = ctx.call(&wrap_fn, None, &[&vf_fn])?;
            let _ = proto.set_property(&prop_name, &wrapped_vf);
        }

        // Install introspected GObject instance fields (lower priority than properties & methods)
        if !is_interface {
            let mut obj_fields: Vec<(String, bool, bool)> = Vec::new();
            unsafe extern "C" fn visit_of(
                name: *const c_char,
                readable: bool,
                writable: bool,
                ud: *mut c_void,
            ) {
                let vec = &mut *(ud as *mut Vec<(String, bool, bool)>);
                if !name.is_null() {
                    vec.push((
                        CStr::from_ptr(name).to_string_lossy().into_owned(),
                        readable,
                        writable,
                    ));
                }
            }
            unsafe {
                gi_bridge_object_list_fields(
                    c_ns.as_ptr(),
                    c_name.as_ptr(),
                    visit_of,
                    (&mut obj_fields as *mut Vec<_>) as *mut c_void,
                );
            }
            let has_own_f = ctx.eval_script(
                "(function(o, k) { return Object.prototype.hasOwnProperty.call(o, k); })",
                "<gjs-obj-field-has-own>",
            )?;
            for (fname, _readable, _writable) in obj_fields {
                if matches!(fname.as_str(), "constructor" | "__proto__" | "prototype" | "toString") {
                    continue;
                }
                if let Ok(ks) = ctx.make_string(&fname) {
                    if ctx
                        .call(&has_own_f, None, &[&proto, &ks])
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        continue;
                    }
                }
                let ns_f = CString::new(namespace).unwrap_or_default();
                let obj_f = CString::new(obj_name).unwrap_or_default();
                let fn_f = CString::new(fname.as_str()).unwrap_or_default();
                let gi_f = self.clone();
                let getter = Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                    let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                    if gi_f.warn_if_disposed(ptr, "get any property from it") == DisposedState::Finalized {
                        return inv.ctx.undefined();
                    }
                    let mut out_val = GiBridgeVal::default();
                    let mut err: *mut c_char = std::ptr::null_mut();
                    let ok = unsafe {
                        gi_bridge_object_get_field(
                            ns_f.as_ptr(),
                            obj_f.as_ptr(),
                            ptr,
                            fn_f.as_ptr(),
                            &mut out_val,
                            &mut err,
                        )
                    };
                    if !ok {
                        let msg = unsafe { take_c_err(err) };
                        return Err(EngineError::Status(GjsStatus::ErrException, msg));
                    }
                    let rv = gi_f.bridge_val_to_js(inv.ctx, &out_val)?;
                    if out_val.owned || out_val.tag == GiBridgeValTag::Boxed {
                        unsafe { gi_bridge_val_clear(&mut out_val) };
                    }
                    Ok(rv)
                });
                let fname_ro = fname.clone();
                let setter = Some(move |_inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                    Err(EngineError::Status(
                        GjsStatus::ErrException,
                        format!("TypeError: GObject field {fname_ro} is read-only"),
                    ))
                });
                let _ = ctx.define_accessor(&proto, &fname, getter, setter);
            }
        }

        // GJS per-class prototype overrides (lazy, zero startup cost until class is resolved)
        if is_root_gobject {
            let impl_fn = ctx.make_function("implements", |inv| {
                let Some(cls_gt) = extract_gtype_from_js(&inv.this_val) else {
                    return inv.ctx.make_bool(false);
                };
                let Some(iface_arg) = inv.args.first() else {
                    return inv.ctx.make_bool(false);
                };
                let Some(iface_gt) = extract_gtype_from_js(iface_arg) else {
                    return inv.ctx.make_bool(false);
                };
                inv.ctx.make_bool(unsafe { gi_bridge_gtype_is_a(cls_gt, iface_gt) })
            })?;
            let _ = ctor.set_property("implements", &impl_fn);

            // Install bind_property_full AFTER GI methods so it overrides raw GI g_object_bind_property_full
            let gi_bpf = self.clone();
            let bind_prop_full_fn = ctx.make_function("bind_property_full", move |inv| {
                let src_ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                if inv.args.len() < 4 {
                    return Err(EngineError::Status(
                        GjsStatus::ErrInvalidArg,
                        "bind_property_full requires at least 4 arguments".into(),
                    ));
                }
                let src_prop = inv.args[0].to_js_string()?;
                let tgt_ptr = inv.ctx.get_native_ptr(&inv.args[1], CLASS_TAG_GOBJECT)?;
                let tgt_prop = inv.args[2].to_js_string()?;
                let flags = inv.args[3].as_f64().unwrap_or(0.0) as u32;
                let to_cb_js = inv.args.get(4).filter(|v| v.kind() == GjsValueKind::Function).cloned();
                let from_cb_js = inv.args.get(5).filter(|v| v.kind() == GjsValueKind::Function).cloned();

                let (to_fn, to_ud, to_dest) = gi_bpf.make_bind_transform_cb(inv.ctx, to_cb_js);
                let (from_fn, from_ud, from_dest) = gi_bpf.make_bind_transform_cb(inv.ctx, from_cb_js);
                let c_sp = CString::new(src_prop).unwrap_or_default();
                let c_tp = CString::new(tgt_prop).unwrap_or_default();
                let b_ptr = unsafe {
                    gi_bridge_bind_property_full(
                        src_ptr,
                        c_sp.as_ptr(),
                        tgt_ptr,
                        c_tp.as_ptr(),
                        flags,
                        to_fn,
                        to_ud,
                        to_dest,
                        from_fn,
                        from_ud,
                        from_dest,
                    )
                };
                if b_ptr.is_null() {
                    inv.ctx.null()
                } else {
                    gi_bpf.wrap_gobject(inv.ctx, b_ptr, true)
                }
            })?;
            let _ = proto.set_property("bind_property_full", &bind_prop_full_fn);
        }
        if namespace == "GObject" && obj_name == "BindingGroup" {
            let gi_bg = self.clone();
            let bind_full_fn = ctx.make_function("bind_full", move |inv| {
                let grp_ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                if inv.args.len() < 4 {
                    return Err(EngineError::Status(
                        GjsStatus::ErrInvalidArg,
                        "BindingGroup.bind_full requires at least 4 arguments".into(),
                    ));
                }
                let src_prop = inv.args[0].to_js_string()?;
                let tgt_ptr = inv.ctx.get_native_ptr(&inv.args[1], CLASS_TAG_GOBJECT)?;
                let tgt_prop = inv.args[2].to_js_string()?;
                let flags = inv.args[3].as_f64().unwrap_or(0.0) as u32;
                let to_cb_js = inv.args.get(4).filter(|v| v.kind() == GjsValueKind::Function).cloned();
                let from_cb_js = inv.args.get(5).filter(|v| v.kind() == GjsValueKind::Function).cloned();
                let (to_fn, to_ud, to_dest) = gi_bg.make_bind_transform_cb(inv.ctx, to_cb_js);
                let (from_fn, from_ud, from_dest) = gi_bg.make_bind_transform_cb(inv.ctx, from_cb_js);
                let c_sp = CString::new(src_prop).unwrap_or_default();
                let c_tp = CString::new(tgt_prop).unwrap_or_default();
                unsafe {
                    gi_bridge_binding_group_bind_full(
                        grp_ptr,
                        c_sp.as_ptr(),
                        tgt_ptr,
                        c_tp.as_ptr(),
                        flags,
                        to_fn,
                        to_ud,
                        to_dest,
                        from_fn,
                        from_ud,
                        from_dest,
                    );
                }
                inv.ctx.undefined()
            })?;
            let _ = proto.set_property("bind_full", &bind_full_fn);
        }
        if namespace == "Gio"
            && (obj_name == "ActionMap"
                || obj_name == "SimpleActionGroup"
                || obj_name == "Application")
        {
            let install_am = ctx.eval_script(
                r#"(function(proto, GioNs, GLibNs) {
                    proto.add_action_entries = function add_action_entries(entries) {
                        if (!Array.isArray(entries)) return;
                        for (const entry of entries) {
                            const props = { name: entry.name };
                            if (entry.parameter_type) {
                                if (!GLibNs.VariantType.string_is_valid(entry.parameter_type)) {
                                    throw new Error(`Invalid parameter_type '${entry.parameter_type}'`);
                                }
                                props.parameter_type = new GLibNs.VariantType(entry.parameter_type);
                            }
                            if (entry.state !== undefined) {
                                props.state = GLibNs.Variant.parse(null, entry.state, null, null);
                            }
                            const action = new GioNs.SimpleAction(props);
                            if (typeof entry.activate === 'function') {
                                action.connect('activate', entry.activate.bind(action));
                            }
                            if (typeof entry.change_state === 'function') {
                                action.connect('change-state', entry.change_state.bind(action));
                            }
                            this.add_action(action);
                        }
                    };
                })"#,
                "<gjs-gio-actionmap>",
            )?;
            if let (Ok(gio_ns), Ok(glib_ns)) = (
                self.load_namespace(ctx, "Gio", None),
                self.load_namespace(ctx, "GLib", None),
            ) {
                let _ = ctx.call(&install_am, None, &[&proto, &gio_ns, &glib_ns]);
            }
        }
        if namespace == "Gio" && (obj_name == "ListModel" || obj_name == "ListStore") {
            let install_iter = ctx.eval_script(
                r#"(function(proto) {
                    proto[Symbol.iterator] = function* () {
                        let i = 0;
                        let item;
                        while ((item = this.get_item(i++)) !== null) {
                            yield item;
                        }
                    };
                })"#,
                "<gjs-gio-listmodel-iter>",
            )?;
            let _ = ctx.call(&install_iter, None, &[&proto]);
        }
        if namespace == "Gio" && (obj_name == "File" || obj_name == "FileInfo") {
            let warn_fn = ctx.make_function("__gjs_warn_non_introspectable", |inv| {
                let msg = inv
                    .args
                    .first()
                    .and_then(|v| v.to_js_string().ok())
                    .unwrap_or_default();
                if let Ok(cs) = CString::new(msg) {
                    unsafe { gi_bridge_log_gjs_warning(cs.as_ptr()) };
                }
                inv.ctx.undefined()
            })?;
            let is_file = obj_name == "File";
            let install_set_attr = ctx.eval_script(
                r#"(function(proto, GioNs, warnFn, isFile) {
                    const T = GioNs.FileAttributeType;
                    proto.set_attribute = function set_attribute(attribute, type, value, ...rest) {
                        const clsName = isFile ? 'Gio.File' : 'Gio.FileInfo';
                        warnFn(`${clsName}.set_attribute() is not introspectable. Use the type-specific setter instead.`);
                        if (isFile) {
                            switch (type) {
                                case T.STRING: return this.set_attribute_string(attribute, value, ...rest);
                                case T.BYTE_STRING: return this.set_attribute_byte_string(attribute, value, ...rest);
                                case T.UINT32: return this.set_attribute_uint32(attribute, value, ...rest);
                                case T.INT32: return this.set_attribute_int32(attribute, value, ...rest);
                                case T.UINT64: return this.set_attribute_uint64(attribute, value, ...rest);
                                case T.INT64: return this.set_attribute_int64(attribute, value, ...rest);
                                case T.STRINGV: return this.set_attribute_stringv(attribute, value, ...rest);
                                default:
                                    throw new Error(`Gio.File.set_attribute() is not introspectable for type ${type}`);
                            }
                        } else {
                            switch (type) {
                                case T.INVALID: return this.remove_attribute(attribute);
                                case T.STRING: return this.set_attribute_string(attribute, value);
                                case T.BYTE_STRING: return this.set_attribute_byte_string(attribute, value);
                                case T.BOOLEAN: return this.set_attribute_boolean(attribute, value);
                                case T.UINT32: return this.set_attribute_uint32(attribute, value);
                                case T.INT32: return this.set_attribute_int32(attribute, value);
                                case T.UINT64: return this.set_attribute_uint64(attribute, value);
                                case T.INT64: return this.set_attribute_int64(attribute, value);
                                case T.OBJECT: return this.set_attribute_object(attribute, value);
                                case T.STRINGV: return this.set_attribute_stringv(attribute, value);
                                default:
                                    throw new Error(`Gio.FileInfo.set_attribute() unsupported type ${type}`);
                            }
                        }
                    };
                })"#,
                "<gjs-gio-set-attribute>",
            )?;
            if let Ok(gio_ns) = self.load_namespace(ctx, "Gio", None) {
                let is_file_v = ctx.make_bool(is_file)?;
                let _ = ctx.call(&install_set_attr, None, &[&proto, &gio_ns, &warn_fn, &is_file_v]);
            }
        }
        if namespace == "Gio" && obj_name == "Settings" {
            let install_settings_init = ctx.eval_script(
                r#"(function(proto, GioNs) {
                    const origInit = proto._init;
                    proto._init = function(props) {
                        if (!props || typeof props !== 'object') {
                            throw new Error('Gio.Settings requires a schema or schema_id property');
                        }
                        const schemaId = props.schema_id ?? props.schemaId ?? props['schema-id'] ?? props.schema;
                        const settingsSchema = props.settings_schema ?? props.settingsSchema ?? props['settings-schema'];
                        if (settingsSchema !== undefined && !(settingsSchema instanceof GioNs.SettingsSchema)) {
                            throw new Error('Value of property settings_schema is not of type Gio.SettingsSchema');
                        }
                        if (!schemaId && !settingsSchema) {
                            throw new Error('Gio.Settings requires a schema or schema_id property');
                        }
                        if (schemaId && !settingsSchema) {
                            const src = GioNs.SettingsSchemaSource.get_default();
                            const found = src ? src.lookup(schemaId, true) : null;
                            if (!found) {
                                throw new Error(`GSettings schema ${schemaId} could not be found`);
                            }
                            const schemaPath = found.get_path();
                            const givenPath = props.path;
                            if (!schemaPath && !givenPath) {
                                throw new Error(`Attempting to create schema '${schemaId}' without a path`);
                            }
                            if (schemaPath && givenPath && schemaPath !== givenPath) {
                                throw new Error(`GSettings created for schema '${schemaId}' with conflicting path`);
                            }
                        }
                        return origInit.call(this, props);
                    };
                    function checkKey(self, key) {
                        const schema = self.settings_schema;
                        if (schema && !schema.has_key(key)) {
                            throw new Error(`GSettings key ${key} not found in schema ${schema.get_id()}`);
                        }
                    }
                    const keyMethods = [
                        'reset', 'is_writable', 'get_user_value', 'get_default_value',
                        'get_value', 'set_value',
                        'bind', 'bind_writable', 'bind_with_mapping', 'create_action',
                        'get_boolean', 'set_boolean', 'get_double', 'set_double',
                        'get_enum', 'set_enum', 'get_flags', 'set_flags',
                        'get_int', 'set_int', 'get_int64', 'set_int64',
                        'get_string', 'set_string', 'get_strv', 'set_strv',
                        'get_uint', 'set_uint', 'get_uint64', 'set_uint64',
                    ];
                    for (const m of keyMethods) {
                        const orig = proto[m];
                        if (typeof orig === 'function') {
                            proto[m] = function(key, ...rest) {
                                checkKey(this, key);
                                return orig.call(this, key, ...rest);
                            };
                        }
                    }
                    const origGetChild = proto.get_child;
                    if (typeof origGetChild === 'function') {
                        proto.get_child = function(name) {
                            const schema = this.settings_schema;
                            if (schema && !schema.list_children().includes(name)) {
                                throw new Error(`Child schema '${name}' not found in ${schema.get_id()}`);
                            }
                            return origGetChild.call(this, name);
                        };
                    }
                })"#,
                "<gjs-gio-settings-init>",
            )?;
            if let Ok(gio_ns) = self.load_namespace(ctx, "Gio", None) {
                let _ = ctx.call(&install_settings_init, None, &[&proto, &gio_ns]);
            }
        }
        if namespace == "Gtk" && obj_name == "Widget" {
            let install_iter = ctx.eval_script(
                r#"(function(proto) {
                    if (typeof proto.get_first_child === 'function') {
                        proto[Symbol.iterator] = function* () {
                            for (let c = this.get_first_child(); c; c = c.get_next_sibling()) {
                                yield c;
                            }
                        };
                    }
                })"#,
                "<gjs-gtk-widget-iter>",
            )?;
            let _ = ctx.call(&install_iter, None, &[&proto]);
        } else if namespace == "Gio" && obj_name == "SimpleAction" && ctx.info().has_fast_api() {
            if let Ok(fast_act_null) = ctx.make_fast_void_method(
                "__gjs_activate_null",
                CLASS_TAG_GOBJECT,
                |ptr| unsafe { gi_bridge_gaction_activate_null(ptr, std::ptr::null_mut()) },
            ) {
                if let Ok(slow_act) = proto.get_property("activate") {
                    if let Ok(wrap_act) = ctx.eval_script(
                        r#"(function(proto, fastNull, slowAct) {
                            proto.__gjs_activate_null = fastNull;
                            proto.activate = function activate(parameter) {
                                if (parameter === null || parameter === undefined) {
                                    return this.__gjs_activate_null();
                                }
                                return slowAct.call(this, parameter);
                            };
                        })"#,
                        "<gjs-fast-action-activate>",
                    ) {
                        let _ = ctx.call(&wrap_act, None, &[&proto, &fast_act_null, &slow_act]);
                    }
                }
            }
        } else if namespace == "Gio" && obj_name == "DBusConnection" {
            let gi_own = self.clone();
            let f_own = ctx.make_function("own_name", move |inv| {
                if inv.args.len() < 2 {
                    return Err(EngineError::Status(
                        GjsStatus::ErrInvalidArg,
                        "DBusConnection.own_name(name, flags, acquired, lost) requires at least 2 args".into(),
                    ));
                }
                let conn_ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                let name = inv.args[0].to_js_string()?;
                let flags = inv.args[1].as_f64()? as u32;
                let acquired = match inv.args.get(2) {
                    Some(v) => gi_own.normalize_callable(inv.ctx, v)?,
                    None => None,
                };
                let lost = match inv.args.get(3) {
                    Some(v) => gi_own.normalize_callable(inv.ctx, v)?,
                    None => None,
                };
                let id = gi_own.dbus_own_name_on_connection_js(inv.ctx, conn_ptr, &name, flags, acquired, lost)?;
                inv.ctx.make_f64(id as f64)
            })?;
            let f_unown = ctx.make_function("unown_name", |inv| {
                if let Some(a) = inv.args.first() {
                    let id = a.as_f64()? as u32;
                    unsafe { gi_bridge_dbus_unown_name(id) };
                }
                inv.ctx.undefined()
            })?;
            let _ = proto.set_property("own_name", &f_own);
            let _ = proto.set_property("unown_name", &f_unown);
        } else if namespace == "Gio" && obj_name == "DBusProxy" {
            let glib_ns = self.load_namespace(ctx, "GLib", None)?;
            let gio_ns = self.load_namespace(ctx, "Gio", None)?;
            let install_proxy_ovr = ctx.eval_script(
                r#"(function(DBusProxy, proto, GLib, Gio) {
                    const sigMap = new WeakMap();
                    let nextSigId = 1;

                    proto.connectSignal = function connectSignal(name, callback) {
                        if (typeof callback !== 'function') {
                            throw new TypeError('connectSignal callback must be a function');
                        }
                        let map = sigMap.get(this);
                        if (!map) {
                            map = new Map();
                            sigMap.set(this, map);
                        }
                        const id = nextSigId++;
                        map.set(id, { name, callback });
                        return id;
                    };

                    proto.disconnectSignal = function disconnectSignal(id) {
                        const map = sigMap.get(this);
                        if (map) map.delete(id);
                    };

                    function emitDBusSignal(proxy, senderName, signalName, parameters) {
                        const map = sigMap.get(proxy);
                        if (!map) return;
                        const unpacked = parameters ? parameters.deepUnpack() : [];
                        for (const entry of Array.from(map.values())) {
                            if (entry.name === signalName) {
                                entry.callback(proxy, senderName, unpacked);
                            }
                        }
                    }

                    function proxyInvoker(methodName, sync, inSignature, argArray) {
                        let replyFunc = (_res, exc) => {
                            if (exc !== null && exc !== undefined) {
                                console.warn(`Ignored exception from dbus method ${methodName}: ${exc}`);
                            }
                        };
                        let flags = 0;
                        let cancellable = null;
                        let fdList = null;

                        argArray = Array.prototype.slice.call(argArray);
                        const sigLen = inSignature.length;
                        const maxArgs = sigLen + 4;
                        if (argArray.length < sigLen) {
                            throw new Error(`Not enough arguments passed for method: ${methodName}. Expected ${sigLen}, got ${argArray.length}`);
                        }
                        if (argArray.length > maxArgs) {
                            throw new Error(`Too many arguments passed for method ${methodName}`);
                        }
                        while (argArray.length > sigLen) {
                            const arg = argArray.pop();
                            if (typeof arg === 'function' && !sync) {
                                replyFunc = arg;
                            } else if (typeof arg === 'number') {
                                flags = arg;
                            } else if (Gio.Cancellable && arg instanceof Gio.Cancellable) {
                                cancellable = arg;
                            } else if (Gio.UnixFDList && arg instanceof Gio.UnixFDList) {
                                fdList = arg;
                            } else if (arg !== null && arg !== undefined) {
                                throw new Error(`Invalid extra argument to D-Bus method ${methodName}`);
                            }
                        }

                        const inTypeString = `(${inSignature.join('')})`;
                        const inVariant = new GLib.Variant(inTypeString, argArray);

                        if (sync) {
                            if (fdList) {
                                const [outVariant, outFdList] = this.call_with_unix_fd_list_sync(
                                    methodName, inVariant, flags, -1, fdList, cancellable);
                                return [outVariant.deepUnpack(), outFdList];
                            }
                            const outVariant = this.call_sync(methodName, inVariant, flags, -1, cancellable);
                            return outVariant.deepUnpack();
                        }

                        if (fdList) {
                            return this.call_with_unix_fd_list(
                                methodName, inVariant, flags, -1, fdList, cancellable,
                                (proxy, result) => {
                                    try {
                                        const [outVariant, outFdList] = proxy.call_with_unix_fd_list_finish(result);
                                        replyFunc(outVariant.deepUnpack(), null, outFdList);
                                    } catch (e) {
                                        replyFunc([], e, null);
                                    }
                                });
                        }

                        return this.call(
                            methodName, inVariant, flags, -1, cancellable,
                            (proxy, result) => {
                                try {
                                    const outVariant = proxy.call_finish(result);
                                    replyFunc(outVariant.deepUnpack(), null, null);
                                } catch (e) {
                                    replyFunc([], e, null);
                                }
                            });
                    }

                    function makeProxyMethod(method, sync) {
                        const name = method.name;
                        const inArgs = method.in_args || [];
                        const inSignature = inArgs.map(a => a.signature);
                        return function(...args) {
                            return proxyInvoker.call(this, name, sync, inSignature, args);
                        };
                    }

                    function addDBusConvenience() {
                        if (!this || this.__gjs_dbus_convenience_added) return;
                        const info = this.g_interface_info || this.get_interface_info?.();
                        if (!info) return;
                        this.__gjs_dbus_convenience_added = true;

                        const signals = info.signals || [];
                        if (signals.length > 0) {
                            this.connect('g-signal', emitDBusSignal);
                        }

                        const methods = info.methods || [];
                        for (let i = 0; i < methods.length; i++) {
                            const method = methods[i];
                            const remoteMethod = makeProxyMethod(method, false);
                            this[`${method.name}Remote`] = remoteMethod;
                            this[`${method.name}Sync`] = makeProxyMethod(method, true);
                            this[`${method.name}Async`] = function(...args) {
                                return new Promise((resolve, reject) => {
                                    args.push((result, error, fdList) => {
                                        if (error) reject(error);
                                        else if (fdList) resolve([result, fdList]);
                                        else resolve(result);
                                    });
                                    remoteMethod.call(this, ...args);
                                });
                            };
                        }

                        const properties = info.properties || [];
                        const READABLE = Gio.DBusPropertyInfoFlags ? Gio.DBusPropertyInfoFlags.READABLE : 1;
                        const WRITABLE = Gio.DBusPropertyInfoFlags ? Gio.DBusPropertyInfoFlags.WRITABLE : 2;
                        for (let i = 0; i < properties.length; i++) {
                            const prop = properties[i];
                            const pname = prop.name;
                            const psig = prop.signature;
                            const pflags = prop.flags;
                            const getter = (pflags & READABLE)
                                ? () => {
                                    const v = this.get_cached_property(pname);
                                    return v ? v.deepUnpack() : null;
                                }
                                : () => { throw new Error(`Property ${pname} is not readable`); };
                            const setter = (pflags & WRITABLE)
                                ? (val) => {
                                    const variant = new GLib.Variant(psig, val);
                                    this.set_cached_property(pname, variant);
                                    this.call(
                                        'org.freedesktop.DBus.Properties.Set',
                                        new GLib.Variant('(ssv)', [this.g_interface_name, pname, variant]),
                                        Gio.DBusCallFlags.NONE, -1, null,
                                        (proxy, result) => {
                                            try {
                                                proxy.call_finish(result);
                                            } catch (e) {
                                                console.warn(`Could not set property ${pname}: ${e.message}`);
                                            }
                                        });
                                }
                                : () => { throw new Error(`Property ${pname} is not writable`); };
                            Object.defineProperty(this, pname, {
                                get: getter,
                                set: setter,
                                configurable: false,
                                enumerable: true,
                            });
                        }
                    }

                    function injectMethod(target, name) {
                        const prev = target[name];
                        if (typeof prev !== 'function') return;
                        target[name] = function(...args) {
                            addDBusConvenience.call(this);
                            return prev.apply(this, args);
                        };
                    }

                    function injectStatic(target, name) {
                        const prev = target[name];
                        if (typeof prev !== 'function') return;
                        target[name] = function(...args) {
                            const obj = prev.apply(this, args);
                            if (obj) addDBusConvenience.call(obj);
                            return obj;
                        };
                    }

                    if (typeof Gio._promisify === 'function' && typeof proto.init_async === 'function') {
                        Gio._promisify(proto, 'init_async', 'init_finish');
                    }
                    injectMethod(proto, 'init');
                    injectMethod(proto, 'init_async');
                    injectStatic(DBusProxy, 'new_sync');
                    injectStatic(DBusProxy, 'new_finish');
                    injectStatic(DBusProxy, 'new_for_bus_sync');
                    injectStatic(DBusProxy, 'new_for_bus_finish');

                    DBusProxy.makeProxyWrapper = function makeProxyWrapper(interfaceXml) {
                        const info = (typeof interfaceXml === 'string')
                            ? Gio.DBusInterfaceInfo.new_for_xml(interfaceXml)
                            : interfaceXml;
                        const iname = info.name;
                        function wrapper(bus, name, object, asyncCallback, cancellable,
                            flags = Gio.DBusProxyFlags.NONE) {
                            const obj = new DBusProxy({
                                g_connection: bus,
                                g_interface_name: iname,
                                g_interface_info: info,
                                g_name: name,
                                g_flags: flags,
                                g_object_path: object,
                            });
                            const canc = cancellable || null;
                            if (asyncCallback) {
                                obj.init_async(GLib.PRIORITY_DEFAULT, canc).then(
                                    () => asyncCallback(obj, null),
                                    (e) => asyncCallback(null, e)
                                );
                            } else {
                                obj.init(canc);
                            }
                            return obj;
                        }
                        wrapper.newAsync = function newAsync(bus, name, object, cancellable,
                            flags = Gio.DBusProxyFlags.NONE) {
                            const obj = new DBusProxy({
                                g_connection: bus,
                                g_interface_name: iname,
                                g_interface_info: info,
                                g_name: name,
                                g_flags: flags,
                                g_object_path: object,
                            });
                            return obj.init_async(GLib.PRIORITY_DEFAULT, cancellable ?? null).then(() => obj);
                        };
                        return wrapper;
                    };
                })"#,
                "<gjs-gio-dbus-proxy>",
            )?;
            let _ = ctx.call(&install_proxy_ovr, None, &[&ctor, &proto, &glib_ns, &gio_ns])?;
        }

        Ok(ctor)
    }

    /// Install fast direct `GParamSpec*` property accessors onto `proto`.
    /// Caches the `GParamSpec*` pointer once per property so hot-path get/set
    /// skips `CString::new`, `canonicalize_prop_name`, and `g_object_class_find_property`.
    fn install_gtype_property_accessors(
        &self,
        ctx: &EngineContext,
        proto: &JsValue,
        gtype: u64,
    ) -> EngineResult<()> {
        let mut props: Vec<(String, bool, bool)> = Vec::new();
        unsafe extern "C" fn visit_p(
            name: *const c_char,
            readable: bool,
            writable: bool,
            ud: *mut c_void,
        ) {
            let vec = &mut *(ud as *mut Vec<(String, bool, bool)>);
            if !name.is_null() {
                vec.push((
                    CStr::from_ptr(name).to_string_lossy().into_owned(),
                    readable,
                    writable,
                ));
            }
        }
        unsafe {
            gi_bridge_object_list_properties(
                gtype,
                visit_p,
                (&mut props as *mut Vec<_>) as *mut c_void,
            );
        }

        let has_fast_api = ctx.info().has_fast_api();
        let t_bool = unsafe { gi_bridge_gtype_boolean() };
        let t_int = unsafe { gi_bridge_gtype_int() };
        let t_double = unsafe { gi_bridge_gtype_double() };

        let has_own_fn = ctx.eval_script(
            "(function(o, k) { return Object.prototype.hasOwnProperty.call(o, k); })",
            "<gjs-has-own-prop>",
        )?;
        let mark_accessor_fn = ctx.eval_script(
            r#"(function(o, k) {
                const d = Object.getOwnPropertyDescriptor(o, k);
                if (d) {
                    if (typeof d.get === 'function') d.get.__gjs_gi_accessor = true;
                    if (typeof d.set === 'function') d.set.__gjs_gi_accessor = true;
                }
            })"#,
            "<gjs-mark-gi-accessor>",
        )?;

        for (kebab, readable, writable) in props {
            if !readable && !writable {
                continue;
            }
            let c_kebab = CString::new(kebab.as_str()).unwrap_or_default();
            let pspec_ptr = unsafe { gi_bridge_gobject_find_pspec(gtype, c_kebab.as_ptr()) };
            let pspec_addr = pspec_ptr as usize;
            if pspec_addr == 0 {
                continue;
            }
            let val_type = if has_fast_api {
                unsafe { gi_bridge_pspec_value_type(pspec_ptr) }
            } else {
                0
            };
            let raw_ps = unsafe { gi_bridge_gobject_find_raw_pspec(gtype, c_kebab.as_ptr()) };
            let ps_flags = if !raw_ps.is_null() {
                let fl = unsafe { gi_bridge_pspec_get_flags(raw_ps) };
                unsafe { gi_bridge_pspec_unref(raw_ps) };
                fl
            } else {
                0
            };
            let is_deprecated = (ps_flags & (1u32 << 31)) != 0;
            let deprecated_msg: Option<CString> = if is_deprecated {
                let owner_name = unsafe {
                    let p = gi_bridge_gtype_name(gtype);
                    if p.is_null() {
                        "GObject".to_string()
                    } else {
                        CStr::from_ptr(p).to_string_lossy().into_owned()
                    }
                };
                Some(
                    CString::new(format!("GObject property {owner_name}.{kebab} is deprecated"))
                        .unwrap_or_default(),
                )
            } else {
                None
            };

            let (gi_getter_name, gi_setter_name): (Option<String>, Option<String>) = unsafe {
                let mut gp: *mut c_char = std::ptr::null_mut();
                let mut sp: *mut c_char = std::ptr::null_mut();
                if gi_bridge_gobject_prop_accessors(gtype, c_kebab.as_ptr(), &mut gp, &mut sp) {
                    let gn = if gp.is_null() { None } else { Some(take_c_err(gp)) };
                    let sn = if sp.is_null() { None } else { Some(take_c_err(sp)) };
                    (gn, sn)
                } else {
                    (None, None)
                }
            };
            let has_gi_accessor_fn = gi_getter_name.is_some() || gi_setter_name.is_some();

            let snake = kebab_to_snake(&kebab);
            let camel = kebab_to_camel(&kebab);
            let mut aliases = vec![kebab.clone()];
            if snake != kebab {
                aliases.push(snake.clone());
            }
            if camel != kebab && camel != snake {
                aliases.push(camel);
            }

            for alias in aliases {
                if matches!(alias.as_str(), "constructor" | "__proto__" | "prototype") {
                    continue;
                }
                if let Ok(al_js) = ctx.make_string(&alias) {
                    if ctx
                        .call(&has_own_fn, None, &[proto, &al_js])
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        continue;
                    }
                }

                // ABI v3 zero-handle direct C fast accessors for bool / i32 / f64 properties!
                if has_fast_api
                    && writable
                    && !is_deprecated
                    && !has_gi_accessor_fn
                    && (val_type == t_bool || val_type == t_int || val_type == t_double)
                {
                    let c_alias = CString::new(alias.as_str()).unwrap_or_default();
                    let st = unsafe {
                        if val_type == t_bool {
                            (ctx.vt().object_define_fast_bool_accessor)(
                                ctx.raw(),
                                proto.raw(),
                                c_alias.as_ptr(),
                                CLASS_TAG_GOBJECT,
                                if readable { Some(gi_bridge_gobject_get_bool_fast) } else { None },
                                if writable { Some(gi_bridge_gobject_set_bool_fast) } else { None },
                                pspec_ptr,
                                None,
                            )
                        } else if val_type == t_int {
                            (ctx.vt().object_define_fast_i32_accessor)(
                                ctx.raw(),
                                proto.raw(),
                                c_alias.as_ptr(),
                                CLASS_TAG_GOBJECT,
                                if readable { Some(gi_bridge_gobject_get_i32_fast) } else { None },
                                if writable { Some(gi_bridge_gobject_set_i32_fast) } else { None },
                                pspec_ptr,
                                None,
                            )
                        } else {
                            (ctx.vt().object_define_fast_f64_accessor)(
                                ctx.raw(),
                                proto.raw(),
                                c_alias.as_ptr(),
                                CLASS_TAG_GOBJECT,
                                if readable { Some(gi_bridge_gobject_get_f64_fast) } else { None },
                                if writable { Some(gi_bridge_gobject_set_f64_fast) } else { None },
                                pspec_ptr,
                                None,
                            )
                        }
                    };
                    if st == GjsStatus::Ok {
                        if let Ok(al_js) = ctx.make_string(&alias) {
                            let _ = ctx.call(&mark_accessor_fn, None, &[proto, &al_js]);
                        }
                        continue;
                    }
                }

                let gi_g = self.clone();
                let dep_g = deprecated_msg.clone();
                let g_method = gi_getter_name
                    .as_ref()
                    .filter(|gn| gn.as_str() != alias.as_str())
                    .cloned();
                let getter = if readable {
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                        if let Some(ref dmsg) = dep_g {
                            unsafe { gi_bridge_log_gjs_warning(dmsg.as_ptr()) };
                        }
                        if gi_g.warn_if_disposed(ptr, "get any property from it") == DisposedState::Finalized {
                            return inv.ctx.undefined();
                        }
                        if let Some(ref gm) = g_method {
                            if let Ok(mfn) = inv.this_val.get_property(gm) {
                                if mfn.kind() == GjsValueKind::Function {
                                    return inv.ctx.call(&mfn, Some(&inv.this_val), &[]);
                                }
                            }
                        }
                        let mut bval = GiBridgeVal::default();
                        let mut err: *mut c_char = std::ptr::null_mut();
                        let ok = unsafe {
                            gi_bridge_gobject_get_property_pspec(
                                ptr,
                                pspec_addr as *mut c_void,
                                &mut bval,
                                &mut err,
                            )
                        };
                        if !ok {
                            let msg = unsafe { take_c_err(err) };
                            return Err(EngineError::Status(GjsStatus::ErrException, msg));
                        }
                        let jsv = gi_g.bridge_val_to_js(inv.ctx, &bval)?;
                        if bval.owned || bval.tag == GiBridgeValTag::Boxed {
                            unsafe { gi_bridge_val_clear(&mut bval) };
                        }
                        Ok(jsv)
                    })
                } else {
                    None
                };

                let gi_s = self.clone();
                let dep_s = deprecated_msg.clone();
                let prop_s = alias.clone();
                let setter = Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                    let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                    if !writable {
                        return Err(EngineError::Status(
                            GjsStatus::ErrException,
                            format!("TypeError: Property {prop_s} is not writable"),
                        ));
                    }
                    if let Some(ref dmsg) = dep_s {
                        unsafe { gi_bridge_log_gjs_warning(dmsg.as_ptr()) };
                    }
                    if gi_s.warn_if_disposed(ptr, "set any property on it") == DisposedState::Finalized {
                        return inv.ctx.undefined();
                    }
                    let val = inv.args.first().ok_or_else(|| {
                        EngineError::Status(GjsStatus::ErrInvalidArg, "missing setter value".into())
                    })?;
                    let (bval, _keep) = gi_s.js_to_bridge_val(val)?;
                    let mut err: *mut c_char = std::ptr::null_mut();
                    let ok = unsafe {
                        gi_bridge_gobject_set_property_pspec(
                            ptr,
                            pspec_addr as *mut c_void,
                            &bval,
                            &mut err,
                        )
                    };
                    if !ok {
                        let msg = unsafe { take_c_err(err) };
                        return Err(EngineError::Status(GjsStatus::ErrException, msg));
                    }
                    inv.ctx.undefined()
                });

                if getter.is_some() || setter.is_some() {
                    let _ = ctx.define_accessor(proto, &alias, getter, setter);
                    if let Ok(al_js) = ctx.make_string(&alias) {
                        let _ = ctx.call(&mark_accessor_fn, None, &[proto, &al_js]);
                    }
                }
            }
        }
        Ok(())
    }

    fn make_gi_function(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        owner: Option<&str>,
        func_name: &str,
        is_method: bool,
        is_gobject_owner: bool,
    ) -> EngineResult<JsValue> {
        let c_ns = CString::new(namespace).unwrap_or_default();
        let c_owner = owner.map(|s| CString::new(s).unwrap_or_default());
        let c_fn = CString::new(func_name).unwrap_or_default();

        // ABI v3 V8 Fast API (`v8::CFunction`) & zero-handle SpiderMonkey fast path
        // for zero-arg non-throwing INT64 GLib leaf functions (e.g. GLib.get_monotonic_time, GLib.get_real_time)
        if namespace == "GLib" && !is_method && owner.is_none() && ctx.info().has_fast_api() {
            if let Some(raw_fn) = unsafe { gi_bridge_get_fast_i64_0_fn_ptr(c_ns.as_ptr(), c_fn.as_ptr()) } {
                let safe_fn: extern "C" fn() -> i64 = unsafe { std::mem::transmute(raw_fn) };
                if let Ok(fast_val) = ctx.make_fast_i64_0(func_name, safe_fn) {
                    return Ok(fast_val);
                }
            }
        }

        // Precompile & cache GI function descriptor ONCE at wrapper creation time!
        let cfn_ptr = unsafe {
            gi_bridge_compile_function(
                c_ns.as_ptr(),
                c_owner.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                c_fn.as_ptr(),
            )
        };
        let cfn_addr = cfn_ptr as usize;
        let has_out = unsafe { gi_bridge_compiled_has_out_args(cfn_ptr) };
        let has_async = unsafe { gi_bridge_compiled_has_async_cb(cfn_ptr) };
        let has_complex = unsafe { gi_bridge_compiled_has_callbacks(cfn_ptr) };
        let throws = unsafe { gi_bridge_compiled_throws(cfn_ptr) };
        let js_len = unsafe { gi_bridge_compiled_js_length(cfn_ptr) };
        let js_sym_name: String = unsafe {
            let sym = gi_bridge_compiled_symbol(cfn_ptr);
            if sym.is_null() {
                func_name.to_string()
            } else {
                CStr::from_ptr(sym).to_string_lossy().into_owned()
            }
        };
        let needs_mainloop_drain = (namespace == "GLib" && owner == Some("MainLoop") && func_name == "run")
            || ((namespace == "Gio" || namespace == "Gtk") && owner == Some("Application") && func_name == "run");

        let set_fn_meta = |ctx: &EngineContext, f: &JsValue, sname: &str, flen: u8| {
            if let Ok(setter) = ctx.eval_script(
                "(function(fn, n, l) { try { Object.defineProperty(fn, 'name', { value: n, configurable: true }); Object.defineProperty(fn, 'length', { value: l, configurable: true }); } catch (_) {} })",
                "<gjs-fn-meta>",
            ) {
                let _ = ctx.call(&setter, None, &[f, &ctx.make_string(sname).unwrap_or_else(|_| f.clone()), &ctx.make_i32(flen as i32).unwrap_or_else(|_| f.clone())]);
            }
        };

        // ABI v3 zero-handle fast void method for 0-arg non-throwing void GObject methods
        // (skip `destroy` and `run_dispose` so disposed prototype proxy installs immediately on return)
        if is_method
            && is_gobject_owner
            && !has_out
            && !has_async
            && !has_complex
            && !throws
            && !needs_mainloop_drain
            && func_name != "destroy"
            && func_name != "run_dispose"
            && ctx.info().has_fast_api()
        {
            if let Some(ref c_own) = c_owner {
                let raw_fn = unsafe {
                    gi_bridge_get_fast_void_method_0_fn_ptr(c_ns.as_ptr(), c_own.as_ptr(), c_fn.as_ptr())
                };
                if !raw_fn.is_null() {
                    let fn_addr = raw_fn as usize;
                    if let Ok(fast_m) = ctx.make_fast_void_method(&js_sym_name, CLASS_TAG_GOBJECT, move |ptr| unsafe {
                        gi_bridge_invoke_fast_void_method_0(ptr, fn_addr as *mut c_void);
                    }) {
                        set_fn_meta(ctx, &fast_m, &js_sym_name, js_len);
                        return Ok(fast_m);
                    }
                }
            }
        }

        let fn_display = func_name.to_string();
        let owner_gtype: u64 = if is_method {
            if let Some(ref c_own) = c_owner {
                unsafe { gi_bridge_get_owner_gtype(c_ns.as_ptr(), c_own.as_ptr()) }
            } else {
                0
            }
        } else {
            0
        };
        let gi = self.clone();

        // Fast-path closure for simple non-throwing methods (no out args, no async cb, no complex/callbacks, no mainloop drain)
        // Avoids zero-initializing 2KB of stack arrays on hot calls like `act.activate(null)`.
        if is_method && !has_out && !has_async && !has_complex && !throws && !needs_mainloop_drain && cfn_addr != 0 {
            let fast_method = ctx.make_function(&js_sym_name, move |inv| {
                let cfn = cfn_addr as *const GiCompiledFunc;
                let instance_ptr = if is_gobject_owner {
                    let Ok(p) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT) else {
                        return Err(EngineError::Status(
                            GjsStatus::ErrException,
                            format!("TypeError: method {fn_display} called on non-GObject receiver"),
                        ));
                    };
                    let disp = gi.warn_if_disposed(p, "access it");
                    if disp == DisposedState::Alive && owner_gtype != 0 {
                        let actual_gt = unsafe { gi_bridge_gobject_get_type(p) };
                        if !unsafe { gi_bridge_gtype_is_a(actual_gt, owner_gtype) } {
                            return Err(EngineError::Status(
                                GjsStatus::ErrException,
                                format!("TypeError: method {fn_display} called on GObject of wrong type"),
                            ));
                        }
                    }
                    p
                } else {
                    let Ok(hp) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED) else {
                        return Err(EngineError::Status(
                            GjsStatus::ErrException,
                            format!("TypeError: method {fn_display} called on non-GBoxed receiver"),
                        ));
                    };
                    let holder = unsafe { &*(hp as *const BoxedHolder) };
                    if owner_gtype != 0
                        && holder.gtype != 0
                        && holder.gtype != owner_gtype
                        && !unsafe { gi_bridge_gtype_is_a(holder.gtype, owner_gtype) }
                    {
                        return Err(EngineError::Status(
                            GjsStatus::ErrException,
                            format!("TypeError: method {fn_display} called on GBoxed of wrong type"),
                        ));
                    }
                    holder.ptr
                };

                let n_in = inv.args.len();
                let mut ret = GiBridgeVal::default();
                let mut err: *mut c_char = std::ptr::null_mut();

                // Keep BridgeKeeper input buffers alive until AFTER bridge_val_to_js
                // finishes reading `ret` (e.g. GLib.dgettext returns borrowed input `const char*`).
                let mut keep0 = BridgeKeeper::None;
                let mut keepers_stack: [BridgeKeeper; 16] =
                    std::array::from_fn(|_| BridgeKeeper::None);

                let ok = if n_in == 0 {
                    unsafe {
                        gi_bridge_invoke_compiled(
                            cfn,
                            instance_ptr,
                            std::ptr::null(),
                            0,
                            std::ptr::null_mut(),
                            0,
                            std::ptr::null_mut(),
                            &mut ret,
                            &mut err,
                        )
                    }
                } else if n_in == 1 {
                    let (bv0, k0) = gi.js_to_bridge_val(&inv.args[0])?;
                    keep0 = k0;
                    unsafe {
                        gi_bridge_invoke_compiled(
                            cfn,
                            instance_ptr,
                            &bv0,
                            1,
                            std::ptr::null_mut(),
                            0,
                            std::ptr::null_mut(),
                            &mut ret,
                            &mut err,
                        )
                    }
                } else {
                    let use_n = n_in.min(16);
                    let mut bvals_stack = [GiBridgeVal::default(); 16];
                    for i in 0..use_n {
                        let (bv, keep) = gi.js_to_bridge_val(&inv.args[i])?;
                        bvals_stack[i] = bv;
                        keepers_stack[i] = keep;
                    }
                    unsafe {
                        gi_bridge_invoke_compiled(
                            cfn,
                            instance_ptr,
                            bvals_stack.as_ptr(),
                            use_n,
                            std::ptr::null_mut(),
                            0,
                            std::ptr::null_mut(),
                            &mut ret,
                            &mut err,
                        )
                    }
                };

                if is_gobject_owner {
                    gi.maybe_install_disposed_proxy(inv.ctx, &inv.this_val, instance_ptr);
                }
                if !ok {
                    drop(keep0);
                    drop(keepers_stack);
                    let msg = unsafe { take_c_err(err) };
                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                }
                if ret.tag == GiBridgeValTag::Void {
                    drop(keep0);
                    drop(keepers_stack);
                    return inv.ctx.undefined();
                }
                let rv = gi.bridge_val_to_js(inv.ctx, &ret)?;
                if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                    unsafe { gi_bridge_val_clear(&mut ret) };
                }
                drop(keep0);
                drop(keepers_stack);
                Ok(rv)
            })?;
            set_fn_meta(ctx, &fast_method, &js_sym_name, js_len);
            return Ok(fast_method);
        }

        let raw_fn = ctx.make_function(&js_sym_name, move |inv| {
            if cfn_addr == 0 {
                return Err(EngineError::Status(
                    GjsStatus::ErrException,
                    format!("GI function not found: {fn_display}"),
                ));
            }
            let cfn = cfn_addr as *const GiCompiledFunc;

            // Ultra-fast path: 0-arg static function with no out args (e.g. GLib.get_monotonic_time())
            if !is_method && inv.args.is_empty() && !has_out && !throws && !needs_mainloop_drain {
                let mut ret = GiBridgeVal::default();
                let mut err: *mut c_char = std::ptr::null_mut();
                let ok = unsafe {
                    gi_bridge_invoke_compiled(
                        cfn,
                        std::ptr::null_mut(),
                        std::ptr::null(),
                        0,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        &mut ret,
                        &mut err,
                    )
                };
                if !ok {
                    let msg = unsafe { take_c_err(err) };
                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                }
                let rv = gi.bridge_val_to_js(inv.ctx, &ret)?;
                if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                    unsafe { gi_bridge_val_clear(&mut ret) };
                }
                return Ok(rv);
            }

            let instance_ptr = if is_method {
                if is_gobject_owner {
                    let Ok(p) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT) else {
                        return Err(EngineError::Status(
                            GjsStatus::ErrException,
                            format!("TypeError: method {fn_display} called on non-GObject receiver"),
                        ));
                    };
                    let disp = gi.warn_if_disposed(p, "access it");
                    if disp == DisposedState::Alive && owner_gtype != 0 {
                        let actual_gt = unsafe { gi_bridge_gobject_get_type(p) };
                        if !unsafe { gi_bridge_gtype_is_a(actual_gt, owner_gtype) } {
                            return Err(EngineError::Status(
                                GjsStatus::ErrException,
                                format!("TypeError: method {fn_display} called on GObject of wrong type"),
                            ));
                        }
                    }
                    p
                } else {
                    let Ok(hp) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED) else {
                        return Err(EngineError::Status(
                            GjsStatus::ErrException,
                            format!("TypeError: method {fn_display} called on non-GBoxed receiver"),
                        ));
                    };
                    let holder = unsafe { &*(hp as *const BoxedHolder) };
                    if owner_gtype != 0
                        && holder.gtype != 0
                        && holder.gtype != owner_gtype
                        && !unsafe { gi_bridge_gtype_is_a(holder.gtype, owner_gtype) }
                    {
                        return Err(EngineError::Status(
                            GjsStatus::ErrException,
                            format!("TypeError: method {fn_display} called on GBoxed of wrong type"),
                        ));
                    }
                    holder.ptr
                }
            } else {
                std::ptr::null_mut()
            };

            let mut bvals_stack = [GiBridgeVal::default(); 16];
            let mut keepers_stack: [BridgeKeeper; 16] = std::array::from_fn(|_| BridgeKeeper::None);
            let n_in = inv.args.len().min(16);
            for i in 0..n_in {
                let a = &inv.args[i];
                if has_complex && unsafe { gi_bridge_compiled_arg_is_callback(cfn, i) } {
                    if let Some(cb_fn) = gi.normalize_callable(inv.ctx, a)? {
                        let cb_ptr = gi.make_generic_cb(inv.ctx, cb_fn);
                        let mut bv = GiBridgeVal::default();
                        bv.tag = GiBridgeValTag::Callback;
                        bv.ptr_val = cb_ptr;
                        bvals_stack[i] = bv;
                        continue;
                    }
                }
                if has_async {
                    if let Some(cb_fn) = gi.normalize_callable(inv.ctx, a)? {
                        let cb_ptr = gi.make_async_ready_cb(inv.ctx, cb_fn);
                        let mut bv = GiBridgeVal::default();
                        bv.tag = GiBridgeValTag::AsyncCb;
                        bv.ptr_val = cb_ptr;
                        bvals_stack[i] = bv;
                        continue;
                    }
                }
                if has_complex && unsafe { gi_bridge_compiled_arg_is_closure(cfn, i) } {
                    if let Some(cb_fn) = gi.normalize_callable(inv.ctx, a)? {
                        let closure_ptr = gi.make_gclosure(inv.ctx, cb_fn);
                        let c_gcl = CString::new("GClosure").unwrap_or_default();
                        let cl_gt = unsafe { gi_bridge_gtype_from_name(c_gcl.as_ptr()) };
                        let mut bv = GiBridgeVal::default();
                        bv.tag = GiBridgeValTag::Boxed;
                        bv.ptr_val = closure_ptr;
                        bv.gtype_val = cl_gt;
                        bvals_stack[i] = bv;
                        keepers_stack[i] = BridgeKeeper::BoxedClosure(closure_ptr, cl_gt);
                        continue;
                    }
                }
                if has_complex {
                    let ckind = unsafe { gi_bridge_compiled_arg_container_kind(cfn, i) };
                    if ckind == 1 && a.kind() == GjsValueKind::Array {
                        let (bv, keep) = gi.js_array_to_bridge_list(a)?;
                        bvals_stack[i] = bv;
                        keepers_stack[i] = keep;
                        continue;
                    } else if ckind == 2 && a.kind() == GjsValueKind::Object {
                        let (bv, keep) = gi.js_object_to_bridge_hash(inv.ctx, a)?;
                        bvals_stack[i] = bv;
                        keepers_stack[i] = keep;
                        continue;
                    } else if ckind == 3 {
                        match a.kind() {
                            GjsValueKind::Null | GjsValueKind::Undefined => {
                                let mut bv = GiBridgeVal::default();
                                bv.tag = GiBridgeValTag::Null;
                                bvals_stack[i] = bv;
                                continue;
                            }
                            GjsValueKind::Array => {
                                let len = a.array_length()?;
                                let mut cstrs = Vec::with_capacity(len);
                                let mut ptrs: Vec<*const c_char> = Vec::with_capacity(len + 1);
                                for idx in 0..len {
                                    let elem = a.array_get(idx)?;
                                    match elem.kind() {
                                        GjsValueKind::String => {
                                            let s = elem.as_string()?;
                                            let cs = CString::new(s).unwrap_or_default();
                                            ptrs.push(cs.as_ptr());
                                            cstrs.push(cs);
                                        }
                                        GjsValueKind::Null => {
                                            ptrs.push(std::ptr::null());
                                        }
                                        _ => {
                                            return Err(EngineError::Status(
                                                GjsStatus::ErrException,
                                                "TypeError: Expected string element in strv array".into(),
                                            ));
                                        }
                                    }
                                }
                                ptrs.push(std::ptr::null());
                                let mut bv = GiBridgeVal::default();
                                bv.tag = GiBridgeValTag::Strv;
                                bv.ptr_val = ptrs.as_ptr() as *mut c_void;
                                bv.len = len;
                                bvals_stack[i] = bv;
                                keepers_stack[i] = BridgeKeeper::Strv(cstrs, ptrs);
                                continue;
                            }
                            _ => {
                                return Err(EngineError::Status(
                                    GjsStatus::ErrException,
                                    "TypeError: Expected array of strings for strv parameter".into(),
                                ));
                            }
                        }
                    } else if ckind == 4 {
                        match a.kind() {
                            GjsValueKind::Null | GjsValueKind::Undefined => {
                                let mut bv = GiBridgeVal::default();
                                bv.tag = GiBridgeValTag::Null;
                                bvals_stack[i] = bv;
                                continue;
                            }
                            GjsValueKind::Array => {
                                let len = a.array_length()?;
                                let mut items = Vec::with_capacity(len);
                                let mut keeps = Vec::with_capacity(len);
                                for idx in 0..len {
                                    let elem = a.array_get(idx)?;
                                    let (ebv, ek) = gi.js_to_bridge_val(&elem)?;
                                    if ebv.tag != GiBridgeValTag::GType {
                                        return Err(EngineError::Status(
                                            GjsStatus::ErrException,
                                            "TypeError: Expected GType element in GType array".into(),
                                        ));
                                    }
                                    items.push(ebv);
                                    keeps.push(ek);
                                }
                                let mut bv = GiBridgeVal::default();
                                bv.tag = GiBridgeValTag::List;
                                bv.ptr_val = if items.is_empty() {
                                    std::ptr::null_mut()
                                } else {
                                    items.as_ptr() as *mut c_void
                                };
                                bv.len = len;
                                bvals_stack[i] = bv;
                                keepers_stack[i] = BridgeKeeper::List(items, keeps);
                                continue;
                            }
                            _ => {
                                return Err(EngineError::Status(
                                    GjsStatus::ErrException,
                                    "TypeError: Expected array of GType".into(),
                                ));
                            }
                        }
                    }
                }
                let (bv, keep) = gi.js_to_bridge_val(a)?;
                bvals_stack[i] = bv;
                keepers_stack[i] = keep;
            }

            if needs_mainloop_drain {
                // Schedule a high-priority idle callback so pending Promise microtasks
                // drain as soon as GLib.MainLoop.run / Gio.Application.run starts.
                struct DrainState {
                    ctx_weak: WeakEngineContext,
                }
                unsafe extern "C" fn drain_trampoline(ud: *mut c_void) -> bool {
                    let st = &*(ud as *const DrainState);
                    if let Some(ctx) = st.ctx_weak.upgrade() {
                        let _ = ctx.drain_microtasks();
                    }
                    false
                }
                unsafe extern "C" fn drain_destroy(ud: *mut c_void) {
                    if !ud.is_null() {
                        drop(Box::from_raw(ud as *mut DrainState));
                    }
                }
                let ds = Box::into_raw(Box::new(DrainState {
                    ctx_weak: inv.ctx.downgrade(),
                })) as *mut c_void;
                unsafe {
                    gi_bridge_idle_add(-100, drain_trampoline, ds, drain_destroy);
                }
            }

            let mut out_vals = [GiBridgeVal::default(); 8];
            let mut out_count = 0usize;
            let mut ret = GiBridgeVal::default();
            let mut gerr = GiBridgeGError::default();

            let ok = unsafe {
                gi_bridge_invoke_compiled_ex(
                    cfn,
                    instance_ptr,
                    if n_in == 0 {
                        std::ptr::null()
                    } else {
                        bvals_stack.as_ptr()
                    },
                    n_in,
                    if has_out {
                        out_vals.as_mut_ptr()
                    } else {
                        std::ptr::null_mut()
                    },
                    if has_out { out_vals.len() } else { 0 },
                    if has_out {
                        &mut out_count
                    } else {
                        std::ptr::null_mut()
                    },
                    &mut ret,
                    &mut gerr,
                )
            };
            if is_method && is_gobject_owner {
                gi.maybe_install_disposed_proxy(inv.ctx, &inv.this_val, instance_ptr);
            }
            if !ok {
                drop(keepers_stack);
                let domain = gerr.domain;
                let code = gerr.code;
                let msg = if gerr.message.is_null() {
                    "GI invocation failed".to_string()
                } else {
                    unsafe { CStr::from_ptr(gerr.message).to_string_lossy().into_owned() }
                };
                unsafe { gi_bridge_gerror_clear(&mut gerr) };
                if throws && domain != 0 && domain != unsafe { gi_bridge_js_error_quark() } {
                    let err_js = gi.make_gerror_js(inv.ctx, domain, code, &msg)?;
                    let (_, sentinel_fn) = gi.ensure_throw_helpers(inv.ctx)?;
                    return inv.ctx.call(&sentinel_fn, None, &[&err_js]);
                }
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }

            if out_count > 0 {
                let has_ret = ret.tag != GiBridgeValTag::Void;
                let total = out_count + if has_ret { 1 } else { 0 };
                if total == 1 && !has_ret {
                    // Single out param with void return -> return scalar directly (GNOME GJS convention)
                    let jv = gi.bridge_val_to_js(inv.ctx, &out_vals[0])?;
                    if out_vals[0].owned || out_vals[0].tag == GiBridgeValTag::Boxed {
                        unsafe { gi_bridge_val_clear(&mut out_vals[0]) };
                    }
                    drop(keepers_stack);
                    return Ok(jv);
                }
                let arr = inv.ctx.make_array(total)?;
                let mut idx = 0usize;
                if has_ret {
                    let rv = gi.bridge_val_to_js(inv.ctx, &ret)?;
                    if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                        unsafe { gi_bridge_val_clear(&mut ret) };
                    }
                    arr.array_set(idx, &rv)?;
                    idx += 1;
                }
                for ov in &mut out_vals[..out_count] {
                    let jv = gi.bridge_val_to_js(inv.ctx, ov)?;
                    if ov.owned || ov.tag == GiBridgeValTag::Boxed {
                        unsafe { gi_bridge_val_clear(ov) };
                    }
                    arr.array_set(idx, &jv)?;
                    idx += 1;
                }
                drop(keepers_stack);
                Ok(arr)
            } else {
                let rv = gi.bridge_val_to_js(inv.ctx, &ret)?;
                if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                    unsafe { gi_bridge_val_clear(&mut ret) };
                }
                drop(keepers_stack);
                Ok(rv)
            }
        })?;

        let final_fn = if throws {
            let (wrap_fn, _) = self.ensure_throw_helpers(ctx)?;
            ctx.call(&wrap_fn, None, &[&raw_fn])?
        } else {
            raw_fn
        };
        set_fn_meta(ctx, &final_fn, &js_sym_name, js_len);
        Ok(final_fn)
    }

    fn make_bind_transform_cb(
        &self,
        ctx: &EngineContext,
        cb_opt: Option<JsValue>,
    ) -> (Option<GiBridgeBindTransformFn>, *mut c_void, Option<GiBridgeDestroyFn>) {
        let Some(cb_fn) = cb_opt else {
            return (None, std::ptr::null_mut(), None);
        };
        struct BindCbState {
            ctx_weak: WeakEngineContext,
            gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
            cb_handle: GjsValueHandle,
        }
        impl Drop for BindCbState {
            fn drop(&mut self) {
                if let Some(ctx) = self.ctx_weak.upgrade() {
                    unsafe {
                        (ctx.vt().value_release)(ctx.raw(), self.cb_handle);
                    }
                }
            }
        }
        unsafe extern "C" fn bind_trampoline(
            ud: *mut c_void,
            binding_ptr: *mut c_void,
            from_val: *const GiBridgeVal,
            out_to_val: *mut GiBridgeVal,
        ) -> bool {
            if ud.is_null() || from_val.is_null() || out_to_val.is_null() {
                return false;
            }
            let st = &*(ud as *const BindCbState);
            let Some(ctx) = st.ctx_weak.upgrade() else {
                return false;
            };
            let Some(gi_inner) = st.gi_weak.upgrade() else {
                return false;
            };
            let gi = GiContextState { inner: gi_inner };
            let Ok(cb_js) = ctx.wrap_retained(st.cb_handle) else {
                return false;
            };
            let binding_js = gi
                .wrap_gobject(&ctx, binding_ptr, true)
                .unwrap_or_else(|_| ctx.null().unwrap());
            let Ok(from_js) = gi.bridge_val_to_js(&ctx, &*from_val) else {
                return false;
            };
            let Ok(res) = ctx.call(&cb_js, None, &[&binding_js, &from_js]) else {
                return false;
            };
            let _ = ctx.drain_microtasks();
            if res.kind() == GjsValueKind::Array && res.array_length().unwrap_or(0) >= 2 {
                let ok_flag = res
                    .array_get(0)
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !ok_flag {
                    return false;
                }
                if let Ok(to_js) = res.array_get(1) {
                    if let Ok((mut bv, keep)) = gi.js_to_bridge_val(&to_js) {
                        if bv.tag == GiBridgeValTag::String && !bv.str_val.is_null() {
                            bv.str_val = gi_bridge_strdup(bv.str_val);
                            bv.owned = true;
                        }
                        *out_to_val = bv;
                        drop(keep);
                        return true;
                    }
                }
            }
            false
        }
        unsafe extern "C" fn bind_destroy(ud: *mut c_void) {
            if !ud.is_null() {
                drop(Box::from_raw(ud as *mut BindCbState));
            }
        }
        let ud = Box::into_raw(Box::new(BindCbState {
            ctx_weak: ctx.downgrade(),
            gi_weak: Rc::downgrade(&self.inner),
            cb_handle: cb_fn.into_raw(),
        })) as *mut c_void;
        (Some(bind_trampoline), ud, Some(bind_destroy))
    }

    fn make_async_ready_cb(&self, ctx: &EngineContext, cb_fn: JsValue) -> *mut c_void {
        struct AsyncCbState {
            ctx_weak: WeakEngineContext,
            gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
            cb_handle: GjsValueHandle,
        }
        impl Drop for AsyncCbState {
            fn drop(&mut self) {
                if let Some(ctx) = self.ctx_weak.upgrade() {
                    unsafe {
                        (ctx.vt().value_release)(ctx.raw(), self.cb_handle);
                    }
                }
            }
        }
        unsafe extern "C" fn async_trampoline(
            ud: *mut c_void,
            source_obj: *mut c_void,
            async_res: *mut c_void,
        ) {
            let state = &*(ud as *const AsyncCbState);
            let Some(ctx) = state.ctx_weak.upgrade() else {
                return;
            };
            let Some(gi_inner) = state.gi_weak.upgrade() else {
                return;
            };
            let gi = GiContextState { inner: gi_inner };
            let Ok(cb_fn) = ctx.wrap_retained(state.cb_handle) else {
                return;
            };
            let Ok(src_js) = gi.wrap_gobject(&ctx, source_obj, true) else {
                return;
            };
            let Ok(res_js) = gi.wrap_gobject(&ctx, async_res, true) else {
                return;
            };
            if let Err(e) = ctx.call(&cb_fn, None, &[&src_js, &res_js]) {
                eprintln!("Gjs-GI GIO async callback error: {e}");
            }
            let _ = ctx.drain_microtasks();
        }
        unsafe extern "C" fn async_destroy(ud: *mut c_void) {
            if !ud.is_null() {
                drop(Box::from_raw(ud as *mut AsyncCbState));
            }
        }

        let state = Box::into_raw(Box::new(AsyncCbState {
            ctx_weak: ctx.downgrade(),
            gi_weak: Rc::downgrade(&self.inner),
            cb_handle: cb_fn.into_raw(),
        })) as *mut c_void;
        unsafe { gi_bridge_make_async_cb(async_trampoline, state, async_destroy) }
    }

    fn make_gclosure(&self, ctx: &EngineContext, cb_fn: JsValue) -> *mut c_void {
        struct ClosureCbState {
            ctx_weak: WeakEngineContext,
            gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
            cb_handle: GjsValueHandle,
        }
        impl Drop for ClosureCbState {
            fn drop(&mut self) {
                if let Some(ctx) = self.ctx_weak.upgrade() {
                    unsafe {
                        (ctx.vt().value_release)(ctx.raw(), self.cb_handle);
                    }
                }
            }
        }
        unsafe extern "C" fn closure_trampoline(
            ud: *mut c_void,
            params: *const GiBridgeVal,
            n_params: u32,
            out_ret: *mut GiBridgeVal,
        ) {
            let state = &*(ud as *const ClosureCbState);
            let Some(ctx) = state.ctx_weak.upgrade() else {
                return;
            };
            let Some(gi_inner) = state.gi_weak.upgrade() else {
                return;
            };
            let gi = GiContextState { inner: gi_inner };
            let Ok(cb_fn) = ctx.wrap_retained(state.cb_handle) else {
                return;
            };
            let slice = if params.is_null() || n_params == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(params, (n_params as usize).min(16))
            };
            let mut js_args = Vec::with_capacity(slice.len());
            for pv in slice {
                if let Ok(jv) = gi.bridge_val_to_js(&ctx, pv) {
                    js_args.push(jv);
                }
            }
            let refs: Vec<&JsValue> = js_args.iter().collect();
            if let Ok(rv) = ctx.call(&cb_fn, None, &refs) {
                let _ = ctx.drain_microtasks();
                if !out_ret.is_null() && rv.kind() != GjsValueKind::Undefined {
                    if let Ok((mut bv, keep)) = gi.js_to_bridge_val(&rv) {
                        if bv.tag == GiBridgeValTag::String && !bv.str_val.is_null() {
                            bv.str_val = gi_bridge_strdup(bv.str_val);
                            bv.owned = true;
                        }
                        *out_ret = bv;
                        drop(keep);
                    }
                }
            } else if let Some(ex) = ctx.take_exception() {
                eprintln!("Gjs-GI GClosure callback error: {ex}");
            }
        }
        unsafe extern "C" fn closure_destroy(ud: *mut c_void) {
            if !ud.is_null() {
                drop(Box::from_raw(ud as *mut ClosureCbState));
            }
        }
        let state = Box::into_raw(Box::new(ClosureCbState {
            ctx_weak: ctx.downgrade(),
            gi_weak: Rc::downgrade(&self.inner),
            cb_handle: cb_fn.into_raw(),
        })) as *mut c_void;
        unsafe { gi_bridge_closure_new(closure_trampoline, state, closure_destroy) }
    }

    fn make_generic_cb(&self, ctx: &EngineContext, cb_fn: JsValue) -> *mut c_void {
        struct GenericCbState {
            ctx_weak: WeakEngineContext,
            gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
            cb_handle: GjsValueHandle,
        }
        impl Drop for GenericCbState {
            fn drop(&mut self) {
                if let Some(ctx) = self.ctx_weak.upgrade() {
                    unsafe {
                        (ctx.vt().value_release)(ctx.raw(), self.cb_handle);
                    }
                }
            }
        }
        unsafe extern "C" fn generic_trampoline(
            ud: *mut c_void,
            _instance_ptr: *mut c_void,
            args: *const GiBridgeVal,
            n_args: usize,
            out_ret: *mut GiBridgeVal,
            out_vals: *mut GiBridgeVal,
            max_out: usize,
            out_count: *mut usize,
            out_gerr: *mut GiBridgeGError,
        ) -> bool {
            if !out_count.is_null() {
                *out_count = 0;
            }
            if ud.is_null() {
                return false;
            }
            let st = &*(ud as *const GenericCbState);
            let Some(ctx) = st.ctx_weak.upgrade() else {
                return false;
            };
            let Some(gi_inner) = st.gi_weak.upgrade() else {
                return false;
            };
            let gi = GiContextState { inner: gi_inner };
            let Ok(cb_fn) = ctx.wrap_retained(st.cb_handle) else {
                return false;
            };
            let mut js_args = Vec::with_capacity(n_args);
            if !args.is_null() && n_args > 0 {
                let slice = std::slice::from_raw_parts(args, n_args);
                for bv in slice {
                    let converted = if bv.tag == GiBridgeValTag::Boxed && !bv.owned && !bv.ptr_val.is_null() {
                        let skey = if !bv.str_val.is_null() {
                            Some(CStr::from_ptr(bv.str_val).to_string_lossy().into_owned())
                        } else {
                            None
                        };
                        gi.wrap_boxed(&ctx, bv.gtype_val, skey.as_deref(), bv.ptr_val, false)
                    } else {
                        gi.bridge_val_to_js(&ctx, bv)
                    };
                    match converted {
                        Ok(v) => js_args.push(v),
                        Err(_) => {
                            if let Ok(u) = ctx.undefined() {
                                js_args.push(u);
                            }
                        }
                    }
                }
            }
            let arg_refs: Vec<&JsValue> = js_args.iter().collect();
            match ctx.call(&cb_fn, None, &arg_refs) {
                Ok(res) => {
                    let _ = ctx.drain_microtasks();
                    if !out_vals.is_null() && max_out > 0 && res.kind() == GjsValueKind::Array {
                        let len = res.array_length().unwrap_or(0).min(max_out);
                        for i in 0..len {
                            if let Ok(elem) = res.array_get(i) {
                                if let Ok((mut bv, keep)) = gi.js_to_bridge_val(&elem) {
                                    if bv.tag == GiBridgeValTag::String && !bv.str_val.is_null() {
                                        bv.str_val = gi_bridge_strdup(bv.str_val);
                                        bv.owned = true;
                                    }
                                    *out_vals.add(i) = bv;
                                    drop(keep);
                                }
                            }
                        }
                        if !out_count.is_null() {
                            *out_count = len;
                        }
                    } else if !out_ret.is_null() && !res.is_undefined() {
                        if let Ok((mut bv, keep)) = gi.js_to_bridge_val(&res) {
                            if bv.tag == GiBridgeValTag::String && !bv.str_val.is_null() {
                                bv.str_val = gi_bridge_strdup(bv.str_val);
                                bv.owned = true;
                            }
                            *out_ret = bv;
                            drop(keep);
                        }
                    }
                    true
                }
                Err(err) => {
                    if !out_gerr.is_null() {
                        let msg = match &err {
                            EngineError::Exception(ex) => ex.message.clone(),
                            other => other.to_string(),
                        };
                        let c_msg = CString::new(msg).unwrap_or_default();
                        (*out_gerr).message = gi_bridge_strdup(c_msg.as_ptr());
                    }
                    false
                }
            }
        }
        unsafe extern "C" fn generic_destroy(ud: *mut c_void) {
            if !ud.is_null() {
                drop(Box::from_raw(ud as *mut GenericCbState));
            }
        }
        let state = Box::into_raw(Box::new(GenericCbState {
            ctx_weak: ctx.downgrade(),
            gi_weak: Rc::downgrade(&self.inner),
            cb_handle: cb_fn.into_raw(),
        })) as *mut c_void;
        unsafe { gi_bridge_make_generic_cb(generic_trampoline, state, generic_destroy) }
    }

    fn js_array_to_bridge_list(&self, arr: &JsValue) -> EngineResult<(GiBridgeVal, BridgeKeeper)> {
        let len = arr.array_length()?;
        let mut items = Vec::with_capacity(len);
        let mut keepers = Vec::with_capacity(len);
        for i in 0..len {
            let elem = arr.array_get(i)?;
            let (bv, k) = self.js_to_bridge_val(&elem)?;
            items.push(bv);
            keepers.push(k);
        }
        let mut bv = GiBridgeVal::default();
        bv.tag = GiBridgeValTag::List;
        bv.ptr_val = if items.is_empty() {
            std::ptr::null_mut()
        } else {
            items.as_ptr() as *mut c_void
        };
        bv.len = items.len();
        Ok((bv, BridgeKeeper::List(items, keepers)))
    }

    fn js_object_to_bridge_hash(
        &self,
        ctx: &EngineContext,
        obj: &JsValue,
    ) -> EngineResult<(GiBridgeVal, BridgeKeeper)> {
        let keys = ctx.own_keys(obj)?;
        let mut pairs = Vec::with_capacity(keys.len() * 2);
        let mut keepers = Vec::with_capacity(keys.len() * 2);
        for k in &keys {
            let ks = ctx.make_string(k)?;
            let (kbv, kk) = self.js_to_bridge_val(&ks)?;
            let v = obj.get_property(k)?;
            let (vbv, vk) = self.js_to_bridge_val(&v)?;
            pairs.push(kbv);
            pairs.push(vbv);
            keepers.push(kk);
            keepers.push(vk);
        }
        let mut bv = GiBridgeVal::default();
        bv.tag = GiBridgeValTag::Hash;
        bv.ptr_val = if pairs.is_empty() {
            std::ptr::null_mut()
        } else {
            pairs.as_ptr() as *mut c_void
        };
        bv.len = keys.len();
        Ok((bv, BridgeKeeper::Hash(pairs, keepers)))
    }

    fn apply_glib_overrides(&self, ctx: &EngineContext, glib: &JsValue) -> EngineResult<()> {
        let glib_err_ctor = self.ensure_glib_error_ctor(ctx)?;
        glib.set_property("Error", &glib_err_ctor)?;

        // Non-introspectable GLib string function overrides (matches upstream GJS overrides/GLib.js)
        let f_stpcpy = ctx.make_function("stpcpy", |_inv| {
            Err(EngineError::Status(
                GjsStatus::ErrException,
                "GLib.stpcpy is not introspectable".into(),
            ))
        })?;
        glib.set_property("stpcpy", &f_stpcpy)?;

        let warn_fn = ctx.make_function("__gjs_warn_not_introspectable", |inv| {
            let name = inv
                .args
                .first()
                .and_then(|v| v.to_js_string().ok())
                .unwrap_or_default();
            emit_gjs_warning(&format!(
                "GLib.{name} is not introspectable; use JS String methods instead"
            ));
            inv.ctx.undefined()
        })?;
        let install_glib_str_ov = ctx.eval_script(
            r#"(function(GLib, warn) {
                GLib.strstr_len = function(haystack, len, needle) {
                    warn('strstr_len');
                    const sub = len < 0 ? String(haystack) : String(haystack).slice(0, len);
                    const idx = sub.indexOf(String(needle));
                    return idx === -1 ? null : String(haystack).slice(idx);
                };
                GLib.strrstr = function(haystack, needle) {
                    warn('strrstr');
                    const idx = String(haystack).lastIndexOf(String(needle));
                    return idx === -1 ? null : String(haystack).slice(idx);
                };
                GLib.strrstr_len = function(haystack, len, needle) {
                    warn('strrstr_len');
                    const sub = len < 0 ? String(haystack) : String(haystack).slice(0, len);
                    const idx = sub.lastIndexOf(String(needle));
                    return idx === -1 ? null : String(haystack).slice(idx);
                };
                GLib.strup = function(s) { warn('strup'); return String(s).toUpperCase(); };
                GLib.strdown = function(s) { warn('strdown'); return String(s).toLowerCase(); };
                GLib.strreverse = function(s) { warn('strreverse'); return Array.from(String(s)).reverse().join(''); };
                GLib.ascii_dtostr = function(_buf, bufLen, d) {
                    warn('ascii_dtostr');
                    const s = String(d);
                    return bufLen > 0 && s.length > bufLen ? s.slice(0, bufLen) : s;
                };
                GLib.ascii_formatd = function() {
                    throw new Error('GLib.ascii_formatd is not introspectable');
                };
                GLib.strchug = function(s) { warn('strchug'); return String(s).trimStart(); };
                GLib.strchomp = function(s) { warn('strchomp'); return String(s).trimEnd(); };
                GLib.strstrip = function(s) { warn('strstrip'); return String(s).trim(); };
                GLib.strdelimit = function(s, delimiters, newDelim) {
                    warn('strdelimit');
                    const delims = delimiters === null || delimiters === undefined ? '_-|> <.' : String(delimiters);
                    const repl = typeof newDelim === 'number' ? String.fromCharCode(newDelim) : String(newDelim)[0] || '';
                    return Array.from(String(s)).map(c => delims.includes(c) ? repl : c).join('');
                };
                GLib.strcanon = function(s, validChars, subst) {
                    warn('strcanon');
                    const valid = String(validChars);
                    const repl = typeof subst === 'number' ? String.fromCharCode(subst) : String(subst)[0] || '';
                    return Array.from(String(s)).map(c => valid.includes(c) ? c : repl).join('');
                };
                GLib.MAXINT64_BIGINT = 9223372036854775807n;
                GLib.MININT64_BIGINT = -9223372036854775808n;
                GLib.MAXUINT64_BIGINT = 18446744073709551615n;
            })"#,
            "<gjs-glib-str-overrides>",
        )?;
        let _ = ctx.call(&install_glib_str_ov, None, &[glib, &warn_fn])?;

        let f_timeout = ctx.make_function("timeout_add", |inv| {
            if inv.args.len() < 3 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "GLib.timeout_add(priority, interval, callback) requires 3 arguments".into(),
                ));
            }
            let priority = inv.args[0].as_i32()?;
            let interval = inv.args[1].as_f64()? as u32;
            let cb = inv.args[2].clone();
            let id = schedule_timeout_js(inv.ctx, priority, interval, cb)?;
            inv.ctx.make_f64(id as f64)
        })?;
        glib.set_property("timeout_add", &f_timeout)?;

        let f_timeout_sec = ctx.make_function("timeout_add_seconds", |inv| {
            if inv.args.len() < 3 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "GLib.timeout_add_seconds(priority, interval, callback) requires 3 arguments"
                        .into(),
                ));
            }
            let priority = inv.args[0].as_i32()?;
            let interval = inv.args[1].as_f64()? as u32;
            let cb = inv.args[2].clone();
            let id = schedule_timeout_seconds_js(inv.ctx, priority, interval, cb)?;
            inv.ctx.make_f64(id as f64)
        })?;
        glib.set_property("timeout_add_seconds", &f_timeout_sec)?;

        let f_idle = ctx.make_function("idle_add", |inv| {
            if inv.args.len() < 2 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "GLib.idle_add(priority, callback) requires 2 arguments".into(),
                ));
            }
            let priority = inv.args[0].as_i32()?;
            let cb = inv.args[1].clone();
            let id = schedule_idle_js(inv.ctx, priority, cb)?;
            inv.ctx.make_f64(id as f64)
        })?;
        glib.set_property("idle_add", &f_idle)?;

        let f_remove = ctx.make_function("source_remove", |inv| {
            let id = inv
                .args
                .first()
                .ok_or_else(|| {
                    EngineError::Status(GjsStatus::ErrInvalidArg, "source_remove requires id".into())
                })?
                .as_f64()? as u32;
            inv.ctx.make_bool(source_remove(id))
        })?;
        glib.set_property("source_remove", &f_remove)?;

        glib.set_property("SOURCE_CONTINUE", &ctx.make_bool(true)?)?;
        glib.set_property("SOURCE_REMOVE", &ctx.make_bool(false)?)?;

        // GLib.LogWriterOutput enum
        let lwo = ctx.make_object()?;
        lwo.set_property("HANDLED", &ctx.make_i32(1)?)?;
        lwo.set_property("UNHANDLED", &ctx.make_i32(0)?)?;
        glib.set_property("LogWriterOutput", &lwo)?;

        // GLib.log_structured(domain, level, fields)
        let f_log_structured = ctx.make_function("log_structured", |inv| {
            if inv.args.len() < 3 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "GLib.log_structured(domain, level, fields) requires 3 arguments".into(),
                ));
            }
            let domain = if inv.args[0].is_null_or_undefined() {
                None
            } else {
                Some(inv.args[0].to_js_string()?)
            };
            let level = inv.args[1].as_f64()? as u32;
            let fields_obj = &inv.args[2];
            if fields_obj.kind() != GjsValueKind::Object {
                return Err(EngineError::Status(
                    GjsStatus::ErrType,
                    "GLib.log_structured fields must be an object".into(),
                ));
            }

            enum LogFieldBuf {
                Str(CString),
                Bytes(Vec<u8>),
            }

            let mut key_cstrs: Vec<CString> = Vec::new();
            let mut val_bufs: Vec<LogFieldBuf> = Vec::new();
            let mut has_domain = false;
            let mut has_priority = false;

            let keys = inv.ctx.own_keys(fields_obj)?;
            for k in keys {
                if k == "GLIB_DOMAIN" {
                    has_domain = true;
                } else if k == "PRIORITY" {
                    has_priority = true;
                }
                let v = fields_obj.get_property(&k)?;
                let buf = match v.kind() {
                    GjsValueKind::String => {
                        let s = v.as_string()?;
                        LogFieldBuf::Str(CString::new(s).unwrap_or_default())
                    }
                    GjsValueKind::Uint8Array => LogFieldBuf::Bytes(v.as_uint8_array()?),
                    GjsValueKind::Object => {
                        if let Ok(hp) = inv.ctx.get_native_ptr(&v, CLASS_TAG_BOXED) {
                            let holder = unsafe { &*(hp as *const BoxedHolder) };
                            if holder.gtype == unsafe { gi_bridge_gtype_variant() }
                                && !holder.ptr.is_null()
                            {
                                let cls = unsafe { gi_bridge_variant_classify(holder.ptr) } as u8 as char;
                                if cls == 's' {
                                    let mut bv = GiBridgeVal::default();
                                    let s = if unsafe { gi_bridge_variant_get_basic(holder.ptr, &mut bv) }
                                        && !bv.str_val.is_null()
                                    {
                                        unsafe { CStr::from_ptr(bv.str_val).to_string_lossy().into_owned() }
                                    } else {
                                        String::new()
                                    };
                                    LogFieldBuf::Str(CString::new(s).unwrap_or_default())
                                } else {
                                    // Unpack 'ay' or print variant as string
                                    let tstr = unsafe { gi_bridge_variant_get_type_string(holder.ptr) };
                                    let is_ay = !tstr.is_null()
                                        && unsafe { CStr::from_ptr(tstr).to_bytes() } == b"ay";
                                    if is_ay {
                                        let n = unsafe { gi_bridge_variant_n_children(holder.ptr) };
                                        let mut bytes = Vec::with_capacity(n);
                                        let gtv = unsafe { gi_bridge_gtype_variant() };
                                        for i in 0..n {
                                            let ch = unsafe { gi_bridge_variant_get_child_value(holder.ptr, i) };
                                            let mut bv = GiBridgeVal::default();
                                            if unsafe { gi_bridge_variant_get_basic(ch, &mut bv) } {
                                                bytes.push(bv.u64_val as u8);
                                            }
                                            unsafe { gi_bridge_boxed_free(gtv, ch) };
                                        }
                                        LogFieldBuf::Bytes(bytes)
                                    } else {
                                        let printed = v
                                            .get_property("print")
                                            .and_then(|f| {
                                                let t = inv.ctx.make_bool(false)?;
                                                inv.ctx.call(&f, Some(&v), &[&t])
                                            })
                                            .and_then(|s| s.to_js_string())
                                            .unwrap_or_default();
                                        LogFieldBuf::Str(CString::new(printed).unwrap_or_default())
                                    }
                                }
                            } else if v.has_property("byteLength").unwrap_or(false) {
                                LogFieldBuf::Bytes(read_js_bytes(&v)?)
                            } else {
                                return Err(EngineError::Status(
                                    GjsStatus::ErrType,
                                    format!("Unsupported log_structured value for field '{k}'"),
                                ));
                            }
                        } else if v.has_property("byteLength").unwrap_or(false) {
                            LogFieldBuf::Bytes(read_js_bytes(&v)?)
                        } else {
                            return Err(EngineError::Status(
                                GjsStatus::ErrType,
                                format!("Unsupported log_structured value for field '{k}'"),
                            ));
                        }
                    }
                    _ => {
                        return Err(EngineError::Status(
                            GjsStatus::ErrType,
                            format!("Unsupported log_structured value for field '{k}'"),
                        ));
                    }
                };
                key_cstrs.push(CString::new(k).unwrap_or_default());
                val_bufs.push(buf);
            }

            if !has_domain {
                if let Some(dom) = domain {
                    key_cstrs.push(CString::new("GLIB_DOMAIN").unwrap());
                    val_bufs.push(LogFieldBuf::Str(CString::new(dom).unwrap_or_default()));
                }
            }
            if !has_priority {
                let prio = if (level & (1 << 2)) != 0 {
                    "3" // ERROR
                } else if (level & (1 << 3)) != 0 {
                    "4" // CRITICAL
                } else if (level & (1 << 4)) != 0 {
                    "4" // WARNING
                } else if (level & (1 << 5)) != 0 {
                    "5" // MESSAGE
                } else if (level & (1 << 6)) != 0 {
                    "6" // INFO
                } else {
                    "7" // DEBUG
                };
                key_cstrs.push(CString::new("PRIORITY").unwrap());
                val_bufs.push(LogFieldBuf::Str(CString::new(prio).unwrap()));
            }

            let mut c_fields: Vec<GiBridgeLogField> = Vec::with_capacity(key_cstrs.len());
            for (kc, vb) in key_cstrs.iter().zip(val_bufs.iter()) {
                match vb {
                    LogFieldBuf::Str(cs) => c_fields.push(GiBridgeLogField {
                        key: kc.as_ptr(),
                        data: cs.as_ptr() as *const u8,
                        len: cs.as_bytes().len(),
                        is_string: true,
                    }),
                    LogFieldBuf::Bytes(bytes) => c_fields.push(GiBridgeLogField {
                        key: kc.as_ptr(),
                        data: if bytes.is_empty() {
                            std::ptr::null()
                        } else {
                            bytes.as_ptr()
                        },
                        len: bytes.len(),
                        is_string: false,
                    }),
                }
            }

            unsafe {
                gi_bridge_log_structured(level, c_fields.as_ptr(), c_fields.len());
            }
            drop(key_cstrs);
            drop(val_bufs);
            inv.ctx.undefined()
        })?;
        glib.set_property("log_structured", &f_log_structured)?;

        // GLib.log_set_writer_func(writer_func) & GLib.log_set_writer_default()
        let gi_lw = self.clone();
        let f_log_writer = ctx.make_function("log_set_writer_func", move |inv| {
            let Some(arg) = inv.args.first() else {
                unsafe { gi_bridge_log_set_writer_default() };
                return inv.ctx.undefined();
            };
            if arg.is_null_or_undefined() {
                unsafe { gi_bridge_log_set_writer_default() };
                return inv.ctx.undefined();
            }
            let Some(cb_fn) = gi_lw.normalize_callable(inv.ctx, arg)? else {
                return Err(EngineError::Status(
                    GjsStatus::ErrType,
                    "GLib.log_set_writer_func expects a function or null".into(),
                ));
            };

            struct LogWriterState {
                ctx_weak: WeakEngineContext,
                cb_handle: GjsValueHandle,
            }
            impl Drop for LogWriterState {
                fn drop(&mut self) {
                    if let Some(ctx) = self.ctx_weak.upgrade() {
                        unsafe {
                            (ctx.vt().value_release)(ctx.raw(), self.cb_handle);
                        }
                    }
                }
            }

            unsafe extern "C" fn writer_trampoline(
                ud: *mut c_void,
                log_level: u32,
                fields: *const GiBridgeLogField,
                n_fields: usize,
            ) -> i32 {
                let state = &*(ud as *const LogWriterState);
                let Some(ctx) = state.ctx_weak.upgrade() else {
                    return 0; // G_LOG_WRITER_UNHANDLED
                };
                let Ok(cb_fn) = ctx.wrap_retained(state.cb_handle) else {
                    return 0;
                };
                let Ok(fields_obj) = ctx.make_object() else {
                    return 0;
                };
                if !fields.is_null() && n_fields > 0 {
                    let slice = std::slice::from_raw_parts(fields, n_fields);
                    for f in slice {
                        if f.key.is_null() {
                            continue;
                        }
                        let key = CStr::from_ptr(f.key).to_string_lossy();
                        let val_js = if f.data.is_null() && f.len == 0 && !f.is_string {
                            ctx.null()
                        } else {
                            let bytes = if f.data.is_null() || f.len == 0 {
                                &[]
                            } else {
                                std::slice::from_raw_parts(f.data, f.len)
                            };
                            ctx.make_uint8_array(bytes)
                        };
                        if let Ok(jv) = val_js {
                            let _ = fields_obj.set_property(&key, &jv);
                        }
                    }
                }
                let Ok(level_js) = ctx.make_f64(log_level as f64) else {
                    return 0;
                };
                match ctx.call(&cb_fn, None, &[&level_js, &fields_obj]) {
                    Ok(rv) => rv.as_i32().unwrap_or_else(|_| rv.as_f64().unwrap_or(0.0) as i32),
                    Err(_) => 0,
                }
            }

            unsafe extern "C" fn writer_destroy(ud: *mut c_void) {
                if !ud.is_null() {
                    drop(Box::from_raw(ud as *mut LogWriterState));
                }
            }

            let state = Box::into_raw(Box::new(LogWriterState {
                ctx_weak: inv.ctx.downgrade(),
                cb_handle: cb_fn.into_raw(),
            })) as *mut c_void;
            unsafe {
                gi_bridge_log_set_writer_func(Some(writer_trampoline), state, writer_destroy);
            }
            inv.ctx.undefined()
        })?;
        glib.set_property("log_set_writer_func", &f_log_writer)?;

        let f_log_default = ctx.make_function("log_set_writer_default", |inv| {
            unsafe { gi_bridge_log_set_writer_default() };
            inv.ctx.undefined()
        })?;
        glib.set_property("log_set_writer_default", &f_log_default)?;

        Ok(())
    }

    fn apply_gio_overrides(&self, ctx: &EngineContext, gio: &JsValue) -> EngineResult<()> {
        // Install GNOME GJS-compatible `Gio._promisify(proto, asyncMethod, finishMethod)`
        let promisify_fn = ctx.eval_script(
            r#"(function _promisify(proto, asyncFunc, finishFunc) {
                if (!proto || proto[asyncFunc] === undefined) {
                    throw new Error(`${proto} has no method named ${asyncFunc}`);
                }
                if (finishFunc === undefined) {
                    if (asyncFunc.endsWith('_begin') || asyncFunc.endsWith('_async')) {
                        finishFunc = `${asyncFunc.slice(0, asyncFunc.lastIndexOf('_'))}_finish`;
                    } else {
                        finishFunc = `${asyncFunc}_finish`;
                    }
                }
                if (proto[finishFunc] === undefined) {
                    throw new Error(`${proto} has no method named ${finishFunc}`);
                }
                const original = proto[asyncFunc];
                if (original._promisified) return;
                const wrapped = function(...args) {
                    if (args.length > 0 && typeof args[args.length - 1] === 'function') {
                        return original.apply(this, args);
                    }
                    return new Promise((resolve, reject) => {
                        original.call(this, ...args, (source, res) => {
                            try {
                                let result = (source !== null && source !== undefined)
                                    ? source[finishFunc](res)
                                    : proto[finishFunc](res);
                                if (Array.isArray(result) && result.length > 1 && result[0] === true) {
                                    result.shift();
                                }
                                if (Array.isArray(result) && result.length === 1) {
                                    result = result[0];
                                }
                                resolve(result);
                            } catch (e) {
                                reject(e);
                            }
                        });
                    });
                };
                wrapped._promisified = true;
                proto[asyncFunc] = wrapped;
            })"#,
            "<gjs-gio-promisify>",
        )?;
        gio.set_property("_promisify", &promisify_fn)?;

        // Platform-specific GioUnix moved types: emit GNOME GJS deprecation warning
        // when accessed via `Gio.DesktopAppInfo` on modern GLib (>= 2.80).
        let gi_unix = self.clone();
        let desktop_getter = ctx.make_function("get_DesktopAppInfo", move |inv| {
            let warn_msg = CString::new(
                "Gio.DesktopAppInfo has been moved to a separate platform-specific library. Please update your code to use GioUnix.DesktopAppInfo instead.",
            )
            .unwrap();
            unsafe { gi_bridge_log_gjs_warning(warn_msg.as_ptr()) };
            if let Ok(gio_unix_ns) = gi_unix.load_namespace(inv.ctx, "GioUnix", Some("2.0")) {
                if let Ok(cls) = gio_unix_ns.get_property("DesktopAppInfo") {
                    if !matches!(cls.kind(), GjsValueKind::Undefined | GjsValueKind::Null) {
                        return Ok(cls);
                    }
                }
            }
            gi_unix.resolve_namespace_member(inv.ctx, "Gio", "DesktopAppInfo")
        })?;
        let def_prop = ctx.eval_script(
            "(function(obj, name, getter) { Object.defineProperty(obj, name, { configurable: true, enumerable: true, get: getter }); })",
            "<gjs-gio-unix-compat>",
        )?;
        let _ = ctx.call(
            &def_prop,
            None,
            &[gio, &ctx.make_string("DesktopAppInfo")?, &desktop_getter],
        );

        // Native GIO D-Bus bus_own_name / bus_own_name_on_connection / bus_unown_name bridges
        let gi_own = self.clone();
        let f_bus_own = ctx.make_function("bus_own_name", move |inv| {
            if inv.args.len() < 3 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "Gio.bus_own_name(busType, name, flags, busAcquired, nameAcquired, nameLost) requires at least 3 args".into(),
                ));
            }
            let bus_type = inv.args[0].as_i32()?;
            let name = inv.args[1].to_js_string()?;
            let flags = inv.args[2].as_f64()? as u32;
            let bus_acq = match inv.args.get(3) {
                Some(v) => gi_own.normalize_callable(inv.ctx, v)?,
                None => None,
            };
            let name_acq = match inv.args.get(4) {
                Some(v) => gi_own.normalize_callable(inv.ctx, v)?,
                None => None,
            };
            let name_lost = match inv.args.get(5) {
                Some(v) => gi_own.normalize_callable(inv.ctx, v)?,
                None => None,
            };
            let id = gi_own.dbus_own_name_js(inv.ctx, bus_type, &name, flags, bus_acq, name_acq, name_lost)?;
            inv.ctx.make_f64(id as f64)
        })?;
        gio.set_property("bus_own_name", &f_bus_own)?;

        let gi_own_conn = self.clone();
        let f_bus_own_conn = ctx.make_function("bus_own_name_on_connection", move |inv| {
            if inv.args.len() < 3 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "Gio.bus_own_name_on_connection(conn, name, flags, nameAcquired, nameLost) requires at least 3 args".into(),
                ));
            }
            let conn_ptr = inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_GOBJECT)?;
            let name = inv.args[1].to_js_string()?;
            let flags = inv.args[2].as_f64()? as u32;
            let name_acq = match inv.args.get(3) {
                Some(v) => gi_own_conn.normalize_callable(inv.ctx, v)?,
                None => None,
            };
            let name_lost = match inv.args.get(4) {
                Some(v) => gi_own_conn.normalize_callable(inv.ctx, v)?,
                None => None,
            };
            let id = gi_own_conn.dbus_own_name_on_connection_js(inv.ctx, conn_ptr, &name, flags, name_acq, name_lost)?;
            inv.ctx.make_f64(id as f64)
        })?;
        gio.set_property("bus_own_name_on_connection", &f_bus_own_conn)?;

        let f_bus_unown = ctx.make_function("bus_unown_name", |inv| {
            if let Some(a) = inv.args.first() {
                let id = a.as_f64()? as u32;
                unsafe { gi_bridge_dbus_unown_name(id) };
            }
            inv.ctx.undefined()
        })?;
        gio.set_property("bus_unown_name", &f_bus_unown)?;

        Ok(())
    }

    fn install_gio_dbus_namespace(
        &self,
        ctx: &EngineContext,
        target: &JsValue,
        gio_proxy: &JsValue,
    ) -> EngineResult<()> {
        let installer = ctx.eval_script(
            r#"(function(target, Gio) {
                const dbus = {
                    get: (...args) => Gio.bus_get(...args),
                    get_finish: (...args) => Gio.bus_get_finish(...args),
                    get_sync: (...args) => Gio.bus_get_sync(...args),
                    own_name: (...args) => Gio.bus_own_name(...args),
                    own_name_on_connection: (...args) => Gio.bus_own_name_on_connection(...args),
                    unown_name: (...args) => Gio.bus_unown_name(...args),
                    watch_name: (...args) => Gio.bus_watch_name(...args),
                    watch_name_on_connection: (...args) => Gio.bus_watch_name_on_connection(...args),
                    unwatch_name: (...args) => Gio.bus_unwatch_name(...args),
                };
                Object.defineProperties(dbus, {
                    session: {
                        get() {
                            return Gio.bus_get_sync(Gio.BusType.SESSION, null);
                        },
                        enumerable: false,
                        configurable: true,
                    },
                    system: {
                        get() {
                            return Gio.bus_get_sync(Gio.BusType.SYSTEM, null);
                        },
                        enumerable: false,
                        configurable: true,
                    },
                });
                target.DBus = dbus;
            })"#,
            "<gjs-gio-dbus-override>",
        )?;
        let _ = ctx.call(&installer, None, &[target, gio_proxy])?;

        // Install `Gio.DBusExportedObject` + `Gio.DBusExportedObject.wrapJSObject(interfaceXml, jsObj)`
        // backed by our native `GjsV8DBusImpl` (`GDBusInterfaceSkeleton` subclass).
        let glib_ns = self.load_namespace(ctx, "GLib", None)?;
        let skel_ctor = gio_proxy.get_property("DBusInterfaceSkeleton")?;
        let skel_proto = skel_ctor.get_property("prototype")?;

        let impl_gtype = unsafe { gi_bridge_dbus_impl_get_type() };
        let gi_new_impl = self.clone();
        let make_impl_fn = ctx.make_function("__gjs_dbus_impl_new", move |inv| {
            let info_arg = inv.args.first().ok_or_else(|| {
                EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "DBusExportedObject requires DBusInterfaceInfo".into(),
                )
            })?;
            let hp = inv.ctx.get_native_ptr(info_arg, CLASS_TAG_BOXED)?;
            let info_ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
            let raw_impl = unsafe { gi_bridge_dbus_impl_new(info_ptr) };
            if raw_impl.is_null() {
                return Err(EngineError::Status(
                    GjsStatus::ErrException,
                    "failed to instantiate DBusExportedObject".into(),
                ));
            }
            // gi_bridge_dbus_impl_new returns an owned ref (g_object_new on GObject)
            gi_new_impl.wrap_gobject_with_gtype(inv.ctx, raw_impl, impl_gtype, false)
        })?;

        let f_emit_sig = ctx.make_function("emit_signal", |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            let sig_name = inv
                .args
                .first()
                .ok_or_else(|| {
                    EngineError::Status(
                        GjsStatus::ErrInvalidArg,
                        "emit_signal(name, variant) requires signal name".into(),
                    )
                })?
                .to_js_string()?;
            let c_sig = CString::new(sig_name).unwrap_or_default();
            let var_ptr = if let Some(v) = inv.args.get(1) {
                if v.is_null_or_undefined() {
                    std::ptr::null_mut()
                } else {
                    let hp = inv.ctx.get_native_ptr(v, CLASS_TAG_BOXED)?;
                    unsafe { (*(hp as *const BoxedHolder)).ptr }
                }
            } else {
                std::ptr::null_mut()
            };
            unsafe { gi_bridge_dbus_impl_emit_signal(ptr, c_sig.as_ptr(), var_ptr) };
            inv.ctx.undefined()
        })?;

        let f_emit_prop = ctx.make_function("emit_property_changed", |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            let prop_name = inv
                .args
                .first()
                .ok_or_else(|| {
                    EngineError::Status(
                        GjsStatus::ErrInvalidArg,
                        "emit_property_changed(name, variant) requires property name".into(),
                    )
                })?
                .to_js_string()?;
            let c_prop = CString::new(prop_name).unwrap_or_default();
            let var_ptr = if let Some(v) = inv.args.get(1) {
                if v.is_null_or_undefined() {
                    std::ptr::null_mut()
                } else {
                    let hp = inv.ctx.get_native_ptr(v, CLASS_TAG_BOXED)?;
                    unsafe { (*(hp as *const BoxedHolder)).ptr }
                }
            } else {
                std::ptr::null_mut()
            };
            unsafe { gi_bridge_dbus_impl_emit_property_changed(ptr, c_prop.as_ptr(), var_ptr) };
            inv.ctx.undefined()
        })?;

        let impl_proto = ctx.make_object()?;
        ctx.set_prototype(&impl_proto, &skel_proto)?;
        impl_proto.set_property("emit_signal", &f_emit_sig)?;
        impl_proto.set_property("emit_property_changed", &f_emit_prop)?;
        self.inner
            .borrow_mut()
            .class_protos_by_gtype
            .insert(impl_gtype, impl_proto.clone().into_raw());

        let impl_gtype_js = self.wrap_gtype(ctx, impl_gtype)?;
        let install_exported = ctx.eval_script(
            r#"(function(target, Gio, GLib, implProto, implGType, makeImpl) {
                function DBusExportedObject(params) {
                    const info = params && (params.g_interface_info || params['g-interface-info']);
                    return makeImpl(info);
                }
                DBusExportedObject.prototype = implProto;
                implProto.constructor = DBusExportedObject;
                DBusExportedObject.$gtype = implGType;

                function makeOutSignature(outArgs) {
                    let sig = '(';
                    for (let i = 0; i < outArgs.length; i++) {
                        sig += outArgs[i].signature;
                    }
                    return sig + ')';
                }

                function handleMethodCall(info, jsObj, methodName, parameters, invocation) {
                    if (typeof jsObj[methodName] === 'function') {
                        let retval;
                        try {
                            const unpacked = parameters ? parameters.deepUnpack() : [];
                            retval = jsObj[methodName](...unpacked);
                        } catch (e) {
                            const errName = (e && e.name && e.name.includes('.'))
                                ? e.name
                                : `org.gnome.gjs.JSError.${(e && e.name) || 'Error'}`;
                            invocation.return_dbus_error(errName, (e && e.message) ? String(e.message) : String(e));
                            return;
                        }
                        if (retval === undefined) {
                            retval = new GLib.Variant('()', []);
                        }
                        try {
                            if (!(retval instanceof GLib.Variant)) {
                                const methodInfo = info.lookup_method(methodName);
                                const outArgs = (methodInfo && methodInfo.out_args) ? methodInfo.out_args : [];
                                const outSig = makeOutSignature(outArgs);
                                if (outArgs.length === 1) {
                                    retval = [retval];
                                } else if (outArgs.length === 0 && !Array.isArray(retval)) {
                                    retval = [];
                                }
                                retval = new GLib.Variant(outSig, retval);
                            }
                            invocation.return_value(retval);
                        } catch (e) {
                            invocation.return_dbus_error(
                                'org.gnome.gjs.JSError.ValueError',
                                `Service implementation returned an incorrect value type: ${e}`
                            );
                        }
                    } else if (typeof jsObj[`${methodName}Async`] === 'function') {
                        const unpacked = parameters ? parameters.deepUnpack() : [];
                        jsObj[`${methodName}Async`](unpacked, invocation);
                    } else {
                        invocation.return_dbus_error(
                            'org.freedesktop.DBus.Error.UnknownMethod',
                            `Method ${methodName} is not implemented`
                        );
                    }
                }

                function handlePropertyGet(info, jsObj, propertyName) {
                    const propInfo = info.lookup_property(propertyName);
                    const jsval = jsObj[propertyName];
                    if (jsval instanceof GLib.Variant) {
                        return jsval;
                    }
                    if (jsval !== undefined && propInfo) {
                        return new GLib.Variant(propInfo.signature, jsval);
                    }
                    return null;
                }

                function handlePropertySet(jsObj, propertyName, newValue) {
                    jsObj[propertyName] = newValue ? newValue.deepUnpack() : null;
                }

                DBusExportedObject.wrapJSObject = function wrapJSObject(interfaceXml, jsObj) {
                    const info = (typeof interfaceXml === 'string')
                        ? Gio.DBusInterfaceInfo.new_for_xml(interfaceXml)
                        : interfaceXml;
                    if (typeof info.cache_build === 'function') {
                        info.cache_build();
                    }
                    const impl = makeImpl(info);
                    impl.connect('handle-method-call', (_self, methodName, parameters, invocation) => {
                        handleMethodCall(info, jsObj, methodName, parameters, invocation);
                    });
                    impl.connect('handle-property-get', (_self, propertyName) => {
                        return handlePropertyGet(info, jsObj, propertyName);
                    });
                    impl.connect('handle-property-set', (_self, propertyName, value) => {
                        handlePropertySet(jsObj, propertyName, value);
                    });
                    return impl;
                };

                target.DBusExportedObject = DBusExportedObject;
            })"#,
            "<gjs-gio-dbus-exported>",
        )?;
        let _ = ctx.call(
            &install_exported,
            None,
            &[
                target,
                gio_proxy,
                &glib_ns,
                &impl_proto,
                &impl_gtype_js,
                &make_impl_fn,
            ],
        )?;
        Ok(())
    }

    fn dbus_own_name_js(
        &self,
        ctx: &EngineContext,
        bus_type: i32,
        name: &str,
        flags: u32,
        bus_acquired: Option<JsValue>,
        name_acquired: Option<JsValue>,
        name_lost: Option<JsValue>,
    ) -> EngineResult<u32> {
        struct BusNameCbState {
            ctx_weak: WeakEngineContext,
            gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
            bus_acq_h: GjsValueHandle,
            name_acq_h: GjsValueHandle,
            name_lost_h: GjsValueHandle,
        }
        impl Drop for BusNameCbState {
            fn drop(&mut self) {
                if let Some(ctx) = self.ctx_weak.upgrade() {
                    unsafe {
                        for h in [self.bus_acq_h, self.name_acq_h, self.name_lost_h] {
                            if h != GJS_VALUE_HANDLE_INVALID {
                                (ctx.vt().value_release)(ctx.raw(), h);
                            }
                        }
                    }
                }
            }
        }
        unsafe fn invoke_bus_cb(state: &BusNameCbState, h: GjsValueHandle, conn: *mut c_void, name: *const c_char) {
            if h == GJS_VALUE_HANDLE_INVALID {
                return;
            }
            let Some(ctx) = state.ctx_weak.upgrade() else { return; };
            let Some(gi_inner) = state.gi_weak.upgrade() else { return; };
            let gi = GiContextState { inner: gi_inner };
            let Ok(cb_fn) = ctx.wrap_retained(h) else { return; };
            let Ok(conn_js) = gi.wrap_gobject(&ctx, conn, true) else { return; };
            let name_s = if name.is_null() {
                String::new()
            } else {
                CStr::from_ptr(name).to_string_lossy().into_owned()
            };
            let Ok(name_js) = ctx.make_string(&name_s) else { return; };
            if let Err(e) = ctx.call(&cb_fn, None, &[&conn_js, &name_js]) {
                eprintln!("Gjs-GI DBus own_name callback error: {e}");
            }
            let _ = ctx.drain_microtasks();
        }
        unsafe extern "C" fn on_bus_acq(ud: *mut c_void, conn: *mut c_void, name: *const c_char) {
            invoke_bus_cb(&*(ud as *const BusNameCbState), (*(ud as *const BusNameCbState)).bus_acq_h, conn, name);
        }
        unsafe extern "C" fn on_name_acq(ud: *mut c_void, conn: *mut c_void, name: *const c_char) {
            invoke_bus_cb(&*(ud as *const BusNameCbState), (*(ud as *const BusNameCbState)).name_acq_h, conn, name);
        }
        unsafe extern "C" fn on_name_lost(ud: *mut c_void, conn: *mut c_void, name: *const c_char) {
            invoke_bus_cb(&*(ud as *const BusNameCbState), (*(ud as *const BusNameCbState)).name_lost_h, conn, name);
        }
        unsafe extern "C" fn on_destroy(ud: *mut c_void) {
            if !ud.is_null() {
                drop(Box::from_raw(ud as *mut BusNameCbState));
            }
        }

        let has_bus = bus_acquired.is_some();
        let has_acq = name_acquired.is_some();
        let has_lost = name_lost.is_some();
        let state = Box::into_raw(Box::new(BusNameCbState {
            ctx_weak: ctx.downgrade(),
            gi_weak: Rc::downgrade(&self.inner),
            bus_acq_h: bus_acquired.map_or(GJS_VALUE_HANDLE_INVALID, |v| v.into_raw()),
            name_acq_h: name_acquired.map_or(GJS_VALUE_HANDLE_INVALID, |v| v.into_raw()),
            name_lost_h: name_lost.map_or(GJS_VALUE_HANDLE_INVALID, |v| v.into_raw()),
        })) as *mut c_void;
        let c_name = CString::new(name).unwrap_or_default();
        Ok(unsafe {
            gi_bridge_dbus_own_name(
                bus_type,
                c_name.as_ptr(),
                flags,
                if has_bus { Some(on_bus_acq) } else { None },
                if has_acq { Some(on_name_acq) } else { None },
                if has_lost { Some(on_name_lost) } else { None },
                state,
                on_destroy,
            )
        })
    }

    fn dbus_own_name_on_connection_js(
        &self,
        ctx: &EngineContext,
        conn_ptr: *mut c_void,
        name: &str,
        flags: u32,
        name_acquired: Option<JsValue>,
        name_lost: Option<JsValue>,
    ) -> EngineResult<u32> {
        struct ConnNameCbState {
            ctx_weak: WeakEngineContext,
            gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
            name_acq_h: GjsValueHandle,
            name_lost_h: GjsValueHandle,
        }
        impl Drop for ConnNameCbState {
            fn drop(&mut self) {
                if let Some(ctx) = self.ctx_weak.upgrade() {
                    unsafe {
                        for h in [self.name_acq_h, self.name_lost_h] {
                            if h != GJS_VALUE_HANDLE_INVALID {
                                (ctx.vt().value_release)(ctx.raw(), h);
                            }
                        }
                    }
                }
            }
        }
        unsafe fn invoke_cb(state: &ConnNameCbState, h: GjsValueHandle, conn: *mut c_void, name: *const c_char) {
            if h == GJS_VALUE_HANDLE_INVALID { return; }
            let Some(ctx) = state.ctx_weak.upgrade() else { return; };
            let Some(gi_inner) = state.gi_weak.upgrade() else { return; };
            let gi = GiContextState { inner: gi_inner };
            let Ok(cb_fn) = ctx.wrap_retained(h) else { return; };
            let Ok(conn_js) = gi.wrap_gobject(&ctx, conn, true) else { return; };
            let name_s = if name.is_null() { String::new() } else { CStr::from_ptr(name).to_string_lossy().into_owned() };
            let Ok(name_js) = ctx.make_string(&name_s) else { return; };
            if let Err(e) = ctx.call(&cb_fn, None, &[&conn_js, &name_js]) {
                eprintln!("Gjs-GI DBus own_name_on_connection callback error: {e}");
            }
            let _ = ctx.drain_microtasks();
        }
        unsafe extern "C" fn on_name_acq(ud: *mut c_void, conn: *mut c_void, name: *const c_char) {
            invoke_cb(&*(ud as *const ConnNameCbState), (*(ud as *const ConnNameCbState)).name_acq_h, conn, name);
        }
        unsafe extern "C" fn on_name_lost(ud: *mut c_void, conn: *mut c_void, name: *const c_char) {
            invoke_cb(&*(ud as *const ConnNameCbState), (*(ud as *const ConnNameCbState)).name_lost_h, conn, name);
        }
        unsafe extern "C" fn on_destroy(ud: *mut c_void) {
            if !ud.is_null() {
                drop(Box::from_raw(ud as *mut ConnNameCbState));
            }
        }

        let has_acq = name_acquired.is_some();
        let has_lost = name_lost.is_some();
        let state = Box::into_raw(Box::new(ConnNameCbState {
            ctx_weak: ctx.downgrade(),
            gi_weak: Rc::downgrade(&self.inner),
            name_acq_h: name_acquired.map_or(GJS_VALUE_HANDLE_INVALID, |v| v.into_raw()),
            name_lost_h: name_lost.map_or(GJS_VALUE_HANDLE_INVALID, |v| v.into_raw()),
        })) as *mut c_void;
        let c_name = CString::new(name).unwrap_or_default();
        Ok(unsafe {
            gi_bridge_dbus_own_name_on_connection(
                conn_ptr,
                c_name.as_ptr(),
                flags,
                if has_acq { Some(on_name_acq) } else { None },
                if has_lost { Some(on_name_lost) } else { None },
                state,
                on_destroy,
            )
        })
    }

    fn apply_gobject_overrides(&self, ctx: &EngineContext, gobj: &JsValue) -> EngineResult<()> {
        // Ensure GObject.Object is eagerly materialized on `gobj` so GObject.Class
        // (and GObject.Object.find_property / list_properties) always see it directly.
        let gobject_ctor =
            self.build_object_class(ctx, "GObject", "Object", unsafe { gi_bridge_gtype_object() }, false)?;
        gobj.set_property("Object", &gobject_ctor)?;

        // Fundamental & standard GTypes as canonical wrapped GType objects
        let fundamental_types: &[(&str, u64)] = unsafe {
            &[
                ("TYPE_INVALID", gi_bridge_gtype_invalid()),
                ("TYPE_NONE", gi_bridge_gtype_none()),
                ("TYPE_INTERFACE", gi_bridge_gtype_interface()),
                ("TYPE_CHAR", gi_bridge_gtype_char()),
                ("TYPE_UCHAR", gi_bridge_gtype_uchar()),
                ("TYPE_BOOLEAN", gi_bridge_gtype_boolean()),
                ("TYPE_INT", gi_bridge_gtype_int()),
                ("TYPE_UINT", gi_bridge_gtype_uint()),
                ("TYPE_LONG", gi_bridge_gtype_long()),
                ("TYPE_ULONG", gi_bridge_gtype_ulong()),
                ("TYPE_INT64", gi_bridge_gtype_int64()),
                ("TYPE_UINT64", gi_bridge_gtype_uint64()),
                ("TYPE_ENUM", gi_bridge_gtype_enum()),
                ("TYPE_FLAGS", gi_bridge_gtype_flags()),
                ("TYPE_FLOAT", gi_bridge_gtype_float()),
                ("TYPE_DOUBLE", gi_bridge_gtype_double()),
                ("TYPE_STRING", gi_bridge_gtype_string()),
                ("TYPE_POINTER", gi_bridge_gtype_pointer()),
                ("TYPE_BOXED", gi_bridge_gtype_boxed()),
                ("TYPE_PARAM", gi_bridge_gtype_param()),
                ("TYPE_OBJECT", gi_bridge_gtype_object()),
                ("TYPE_GTYPE", gi_bridge_gtype_gtype()),
                ("TYPE_VARIANT", gi_bridge_gtype_variant()),
                ("TYPE_STRV", gi_bridge_gtype_strv()),
                ("TYPE_JSOBJECT", gi_bridge_gtype_jsobject()),
            ]
        };
        for &(name, gt) in fundamental_types {
            gobj.set_property(name, &self.wrap_gtype(ctx, gt)?)?;
        }
        if let Ok(install_builtin_gtypes) = ctx.eval_script(
            r#"(function(GObject) {
                String.$gtype = GObject.TYPE_STRING;
                Number.$gtype = GObject.TYPE_DOUBLE;
                Boolean.$gtype = GObject.TYPE_BOOLEAN;
                Object.$gtype = GObject.TYPE_BOXED;
            })"#,
            "<gjs-builtin-gtypes>",
        ) {
            let _ = ctx.call(&install_builtin_gtypes, None, &[gobj]);
        }

        let gi_sh_warn = self.clone();
        let warn_disp_sig = ctx.make_function("__gjs_warn_disposed_sig", move |inv| {
            if let (Some(inst), Some(act)) = (inv.args.first(), inv.args.get(1)) {
                if let Ok(ptr) = inv.ctx.get_native_ptr(inst, CLASS_TAG_GOBJECT) {
                    let act_s = act.to_js_string().unwrap_or_else(|_| "access signals on it".into());
                    let st = gi_sh_warn.warn_if_disposed(ptr, &act_s);
                    return inv.ctx.make_bool(st != DisposedState::Alive);
                }
            }
            inv.ctx.make_bool(false)
        })?;
        let install_sig_matchers = ctx.eval_script(
            r#"(function(GObject, warnDisposed) {
                const regSym = Symbol.for('gjs.signal_registry');
                function getList(inst) {
                    const reg = globalThis[regSym];
                    return reg ? reg.get(inst) : null;
                }
                function matches(entry, spec) {
                    if (!spec || typeof spec !== 'object') return false;
                    if (spec.signalId !== undefined) {
                        const want = String(spec.signalId).replace(/_/g, '-');
                        if (entry.signalId !== want) return false;
                    }
                    if (spec.detail !== undefined) {
                        if (entry.detail !== String(spec.detail)) return false;
                    }
                    if (spec.func !== undefined) {
                        if (entry.func !== spec.func) return false;
                    }
                    return true;
                }
                GObject.signal_handler_find = function signal_handler_find(inst, spec) {
                    if (warnDisposed(inst, 'find any signal on it')) return 0;
                    const list = getList(inst);
                    if (!list) return 0;
                    for (const e of list) {
                        if (matches(e, spec)) return e.id;
                    }
                    return 0;
                };
                GObject.signal_handlers_block_matched = function signal_handlers_block_matched(inst, spec) {
                    if (warnDisposed(inst, 'block any signal on it')) return 0;
                    const list = getList(inst);
                    if (!list) return 0;
                    let n = 0;
                    for (const e of list.slice()) {
                        if (matches(e, spec)) {
                            inst.block_signal_handler(e.id);
                            n++;
                        }
                    }
                    return n;
                };
                GObject.signal_handlers_unblock_matched = function signal_handlers_unblock_matched(inst, spec) {
                    if (warnDisposed(inst, 'unblock any signal on it')) return 0;
                    const list = getList(inst);
                    if (!list) return 0;
                    let n = 0;
                    for (const e of list.slice()) {
                        if (matches(e, spec)) {
                            inst.unblock_signal_handler(e.id);
                            n++;
                        }
                    }
                    return n;
                };
                GObject.signal_handlers_disconnect_matched = function signal_handlers_disconnect_matched(inst, spec) {
                    if (warnDisposed(inst, 'disconnect any signal on it')) return 0;
                    const list = getList(inst);
                    if (!list) return 0;
                    let n = 0;
                    for (const e of list.slice()) {
                        if (matches(e, spec)) {
                            inst.disconnect(e.id);
                            n++;
                        }
                    }
                    return n;
                };
                GObject.signal_handlers_block_by_func = function signal_handlers_block_by_func(inst, func) {
                    return GObject.signal_handlers_block_matched(inst, { func });
                };
                GObject.signal_handlers_unblock_by_func = function signal_handlers_unblock_by_func(inst, func) {
                    return GObject.signal_handlers_unblock_matched(inst, { func });
                };
                GObject.signal_handlers_disconnect_by_func = function signal_handlers_disconnect_by_func(inst, func) {
                    return GObject.signal_handlers_disconnect_matched(inst, { func });
                };
                GObject.signal_handlers_disconnect_by_data = function signal_handlers_disconnect_by_data() {
                    throw new Error('GObject.signal_handlers_disconnect_by_data is not supported in GJS');
                };
                GObject.gtypeNameBasedOnJSPath = false;
            })"#,
            "<gjs-signal-matchers>",
        )?;
        let _ = ctx.call(&install_sig_matchers, None, &[gobj, &warn_disp_sig])?;

        // Standard GJS GObject fundamental type aliases (e.g. GObject.VoidType, GObject.Int, etc.)
        let gobj_aliases: &[(&str, u64)] = unsafe {
            &[
                ("VoidType", gi_bridge_gtype_none()),
                ("Char", gi_bridge_gtype_char()),
                ("UChar", gi_bridge_gtype_uchar()),
                ("Int", gi_bridge_gtype_int()),
                ("UInt", gi_bridge_gtype_uint()),
                ("Long", gi_bridge_gtype_long()),
                ("ULong", gi_bridge_gtype_ulong()),
                ("Int64", gi_bridge_gtype_int64()),
                ("UInt64", gi_bridge_gtype_uint64()),
                ("Float", gi_bridge_gtype_float()),
                ("Double", gi_bridge_gtype_double()),
                ("Boolean", gi_bridge_gtype_boolean()),
                ("String", gi_bridge_gtype_string()),
                ("GType", gi_bridge_gtype_gtype()),
            ]
        };
        for &(aname, agt) in gobj_aliases {
            let alias_obj = ctx.make_object()?;
            alias_obj.set_property("$gtype", &self.wrap_gtype(ctx, agt)?)?;
            gobj.set_property(aname, &alias_obj)?;
        }

        // GObject.AccumulatorType enum
        let acc_type = ctx.make_object()?;
        acc_type.set_property("NONE", &ctx.make_i32(0)?)?;
        acc_type.set_property("FIRST_WINS", &ctx.make_i32(1)?)?;
        acc_type.set_property("TRUE_HANDLED", &ctx.make_i32(2)?)?;
        gobj.set_property("AccumulatorType", &acc_type)?;

        // GObject.Interface base class for `class MyIface extends GObject.Interface`
        let iface_base = ctx.eval_script(
            r#"(class Interface {
                constructor() {
                    throw new TypeError('Cannot instantiate GObject.Interface directly');
                }
            })"#,
            "<gjs-gobject-interface>",
        )?;
        let gt_iface = self.wrap_gtype(ctx, unsafe { gi_bridge_gtype_interface() })?;
        iface_base.set_property("$gtype", &gt_iface)?;
        self.inner.borrow_mut().gobject_iface_ctor = Some(iface_base.clone().into_raw());
        gobj.set_property("Interface", &iface_base)?;

        // GObject.type_from_name & GObject.type_name helpers
        let gi_tfn = self.clone();
        let f_type_from_name = ctx.make_function("type_from_name", move |inv| {
            let Some(name_v) = inv.args.first() else {
                return gi_tfn.wrap_gtype(inv.ctx, 0);
            };
            let s = name_v.to_js_string()?;
            let cs = CString::new(s.as_str()).unwrap_or_default();
            let gt = unsafe { gi_bridge_gtype_from_name(cs.as_ptr()) };
            gi_tfn.wrap_gtype(inv.ctx, gt)
        })?;
        gobj.set_property("type_from_name", &f_type_from_name)?;

        let f_type_name = ctx.make_function("type_name", |inv| {
            let Some(gt_v) = inv.args.first() else {
                return inv.ctx.null();
            };
            let gt = extract_gtype_from_js(gt_v).unwrap_or(0);
            let p = unsafe { gi_bridge_gtype_name(gt) };
            if p.is_null() {
                inv.ctx.null()
            } else {
                let s = unsafe { CStr::from_ptr(p).to_string_lossy() };
                inv.ctx.make_string(&s)
            }
        })?;
        gobj.set_property("type_name", &f_type_name)?;

        // Signal handler utility functions
        let f_is_conn = ctx.make_function("signal_handler_is_connected", |inv| {
            if inv.args.len() < 2 {
                return inv.ctx.make_bool(false);
            }
            let Ok(ptr) = inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_GOBJECT) else {
                return inv.ctx.make_bool(false);
            };
            let id = inv.args[1].as_f64()? as u64;
            inv.ctx
                .make_bool(unsafe { gi_bridge_signal_handler_is_connected(ptr, id) })
        })?;
        gobj.set_property("signal_handler_is_connected", &f_is_conn)?;

        let f_disc = ctx.make_function("signal_handler_disconnect", |inv| {
            if inv.args.len() >= 2 {
                if let Ok(ptr) = inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_GOBJECT) {
                    let id = inv.args[1].as_f64()? as u64;
                    unsafe { gi_bridge_signal_disconnect(ptr, id) };
                }
            }
            inv.ctx.undefined()
        })?;
        gobj.set_property("signal_handler_disconnect", &f_disc)?;

        let f_block = ctx.make_function("signal_handler_block", |inv| {
            if inv.args.len() >= 2 {
                if let Ok(ptr) = inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_GOBJECT) {
                    let id = inv.args[1].as_f64()? as u64;
                    unsafe { gi_bridge_signal_block(ptr, id) };
                }
            }
            inv.ctx.undefined()
        })?;
        gobj.set_property("signal_handler_block", &f_block)?;

        let f_unblock = ctx.make_function("signal_handler_unblock", |inv| {
            if inv.args.len() >= 2 {
                if let Ok(ptr) = inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_GOBJECT) {
                    let id = inv.args[1].as_f64()? as u64;
                    unsafe { gi_bridge_signal_unblock(ptr, id) };
                }
            }
            inv.ctx.undefined()
        })?;
        gobj.set_property("signal_handler_unblock", &f_unblock)?;

        // GObject.source_set_closure(source, callback)
        let gi_sc = self.clone();
        let f_source_closure = ctx.make_function("source_set_closure", move |inv| {
            if inv.args.len() < 2 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "GObject.source_set_closure(source, callback) requires 2 arguments".into(),
                ));
            }
            let hp = inv.ctx.get_native_ptr(&inv.args[0], CLASS_TAG_BOXED)?;
            let src_ptr = unsafe { (*(hp as *const BoxedHolder)).ptr };
            if src_ptr.is_null() {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "GObject.source_set_closure: source is null".into(),
                ));
            }
            let Some(cb) = gi_sc.normalize_callable(inv.ctx, &inv.args[1])? else {
                return Err(EngineError::Status(
                    GjsStatus::ErrType,
                    "GObject.source_set_closure: callback must be a function".into(),
                ));
            };
            let state = Box::into_raw(Box::new(SourceCbState {
                ctx_weak: inv.ctx.downgrade(),
                cb_handle: cb.into_raw(),
            })) as *mut c_void;
            let ok = unsafe {
                gi_bridge_source_set_closure(
                    src_ptr,
                    source_cb_trampoline,
                    state,
                    source_cb_destroy,
                )
            };
            if !ok {
                return Err(EngineError::Status(
                    GjsStatus::ErrException,
                    "g_source_set_closure failed".into(),
                ));
            }
            inv.ctx.undefined()
        })?;
        gobj.set_property("source_set_closure", &f_source_closure)?;

        // ParamSpec constructor + static helpers: int, uint, int64, uint64, boolean, float, double,
        // string, object, boxed, jsobject, enum, flags, variant, param
        let (ps, ps_proto) = self.ensure_pspec_ctor_and_proto(ctx)?;
        let ps_proto_h = ps_proto.into_raw();

        for (fname, gt_fn) in [
            ("char", gi_bridge_gtype_char as unsafe extern "C" fn() -> u64),
            ("uchar", gi_bridge_gtype_uchar as unsafe extern "C" fn() -> u64),
            ("int", gi_bridge_gtype_int as unsafe extern "C" fn() -> u64),
            ("uint", gi_bridge_gtype_uint as unsafe extern "C" fn() -> u64),
            ("long", gi_bridge_gtype_long as unsafe extern "C" fn() -> u64),
            ("ulong", gi_bridge_gtype_ulong as unsafe extern "C" fn() -> u64),
            ("int64", gi_bridge_gtype_int64 as unsafe extern "C" fn() -> u64),
            ("uint64", gi_bridge_gtype_uint64 as unsafe extern "C" fn() -> u64),
            ("float", gi_bridge_gtype_float as unsafe extern "C" fn() -> u64),
            ("double", gi_bridge_gtype_double as unsafe extern "C" fn() -> u64),
        ] {
            let gi_ps = self.clone();
            let f = ctx.make_function(fname, move |inv| {
                let obj = make_pspec_descriptor(&gi_ps, inv, unsafe { gt_fn() })?;
                if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                    let _ = inv.ctx.set_prototype(&obj, &p);
                }
                Ok(obj)
            })?;
            ps.set_property(fname, &f)?;
        }

        let gi_unichar = self.clone();
        let ps_unichar = ctx.make_function("unichar", move |inv| {
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 5 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
                obj.set_property("default_value", &inv.args[4])?;
            }
            obj.set_property(
                "value_type",
                &gi_unichar.wrap_gtype(inv.ctx, unsafe { gi_bridge_gtype_uint() })?,
            )?;
            Ok(obj)
        })?;
        ps.set_property("unichar", &ps_unichar)?;

        let gi_gtype_ps = self.clone();
        let ps_gtype = ctx.make_function("gtype", move |inv| {
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 5 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
                let is_a_gt = extract_gtype_from_js(&inv.args[4]).unwrap_or(0);
                let gt_obj = gi_gtype_ps.wrap_gtype(inv.ctx, is_a_gt)?;
                obj.set_property("is_a_type", &gt_obj)?;
                obj.set_property("default_value", &gt_obj)?;
            }
            obj.set_property(
                "value_type",
                &gi_gtype_ps.wrap_gtype(inv.ctx, unsafe { gi_bridge_gtype_gtype() })?,
            )?;
            Ok(obj)
        })?;
        ps.set_property("gtype", &ps_gtype)?;

        let gi_ovr = self.clone();
        let ps_override = ctx.make_function("override", move |inv| {
            if inv.args.len() < 2 {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "GObject.ParamSpec.override requires (name, targetClass)".into(),
                ));
            }
            let pname = inv.args[0].to_js_string()?;
            let target_gt = extract_gtype_from_js(&inv.args[1]).unwrap_or(0);
            let c_pname = CString::new(pname.as_str()).unwrap_or_default();
            let raw_ps = if target_gt != 0 {
                unsafe { gi_bridge_gobject_find_raw_pspec(target_gt, c_pname.as_ptr()) }
            } else {
                std::ptr::null_mut()
            };
            if raw_ps.is_null() {
                return Err(EngineError::Status(
                    GjsStatus::ErrException,
                    format!("No property '{pname}' to override on target type"),
                ));
            }
            let vt = unsafe { gi_bridge_pspec_get_value_type(raw_ps) };
            let fl = unsafe { gi_bridge_pspec_get_flags(raw_ps) };
            let mut def_bval = GiBridgeVal::default();
            let def_js = if unsafe { gi_bridge_pspec_get_default_value(raw_ps, &mut def_bval) } {
                let jv = gi_ovr.bridge_val_to_js(inv.ctx, &def_bval)?;
                if def_bval.owned || def_bval.tag == GiBridgeValTag::Boxed {
                    unsafe { gi_bridge_val_clear(&mut def_bval) };
                }
                jv
            } else {
                inv.ctx.null()?
            };
            unsafe { gi_bridge_pspec_unref(raw_ps) };

            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            obj.set_property("name", &inv.args[0])?;
            obj.set_property("nick", &inv.args[0])?;
            obj.set_property("_nick", &inv.args[0])?;
            obj.set_property("blurb", &inv.ctx.make_string("")?)?;
            obj.set_property("_blurb", &inv.ctx.make_string("")?)?;
            obj.set_property("flags", &inv.ctx.make_f64(fl as f64)?)?;
            obj.set_property("default_value", &def_js)?;
            obj.set_property("__override_target", &inv.args[1])?;
            obj.set_property("__is_override", &inv.ctx.make_bool(true)?)?;
            obj.set_property("value_type", &gi_ovr.wrap_gtype(inv.ctx, vt)?)?;
            Ok(obj)
        })?;
        ps.set_property("override", &ps_override)?;

        let gi_bool = self.clone();
        let ps_bool = ctx.make_function("boolean", move |inv| {
            if inv.args.len() >= 5 {
                let c_name = CString::new(inv.args[0].to_js_string().unwrap_or_default()).ok();
                let c_nick = CString::new(inv.args[1].to_js_string().unwrap_or_default()).ok();
                let c_blurb = CString::new(inv.args[2].to_js_string().unwrap_or_default()).ok();
                let flags = inv.args[3].as_f64().unwrap_or(0.0) as u32;
                let def_val = inv.args[4].as_bool().unwrap_or(false);
                if let Some(cn) = c_name {
                    let raw_ps = unsafe {
                        gi_bridge_pspec_new_boolean(
                            cn.as_ptr(),
                            c_nick.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                            c_blurb.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                            def_val,
                            flags,
                        )
                    };
                    if !raw_ps.is_null() {
                        return gi_bool.wrap_raw_pspec(inv.ctx, raw_ps);
                    }
                }
            }
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 5 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
                obj.set_property("default_value", &inv.args[4])?;
            }
            obj.set_property(
                "value_type",
                &gi_bool.wrap_gtype(inv.ctx, unsafe { gi_bridge_gtype_boolean() })?,
            )?;
            Ok(obj)
        })?;
        ps.set_property("boolean", &ps_bool)?;

        let gi_str = self.clone();
        let ps_str = ctx.make_function("string", move |inv| {
            let mut raw_ps: *mut c_void = std::ptr::null_mut();
            if inv.args.len() >= 5 {
                let c_name = CString::new(inv.args[0].to_js_string().unwrap_or_default()).ok();
                let c_nick = CString::new(inv.args[1].to_js_string().unwrap_or_default()).ok();
                let c_blurb = CString::new(inv.args[2].to_js_string().unwrap_or_default()).ok();
                let c_def = if matches!(inv.args[4].kind(), GjsValueKind::Null | GjsValueKind::Undefined) {
                    None
                } else {
                    CString::new(inv.args[4].to_js_string().unwrap_or_default()).ok()
                };
                let flags = inv.args[3].as_f64().unwrap_or(0.0) as u32;
                if let Some(cn) = c_name {
                    raw_ps = unsafe {
                        gi_bridge_pspec_new_string(
                            cn.as_ptr(),
                            c_nick.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                            c_blurb.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                            c_def.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                            flags,
                        )
                    };
                }
            }
            if !raw_ps.is_null() {
                return gi_str.wrap_raw_pspec(inv.ctx, raw_ps);
            }
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 5 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
                obj.set_property("default_value", &inv.args[4])?;
            }
            obj.set_property(
                "value_type",
                &gi_str.wrap_gtype(inv.ctx, unsafe { gi_bridge_gtype_string() })?,
            )?;
            Ok(obj)
        })?;
        ps.set_property("string", &ps_str)?;

        let gi_obj = self.clone();
        let ps_obj = ctx.make_function("object", move |inv| {
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 4 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            let vt = if let Some(t) = inv.args.get(4) {
                extract_gtype_from_js(t).unwrap_or_else(|| unsafe { gi_bridge_gtype_object() })
            } else {
                unsafe { gi_bridge_gtype_object() }
            };
            obj.set_property("value_type", &gi_obj.wrap_gtype(inv.ctx, vt)?)?;
            obj.set_property("default_value", &inv.ctx.null()?)?;
            Ok(obj)
        })?;
        ps.set_property("object", &ps_obj)?;

        let gi_box = self.clone();
        let ps_boxed = ctx.make_function("boxed", move |inv| {
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 4 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            let vt = inv
                .args
                .get(4)
                .and_then(extract_gtype_from_js)
                .unwrap_or(0);
            obj.set_property("value_type", &gi_box.wrap_gtype(inv.ctx, vt)?)?;
            obj.set_property("default_value", &inv.ctx.null()?)?;
            Ok(obj)
        })?;
        ps.set_property("boxed", &ps_boxed)?;

        let gi_jso = self.clone();
        let ps_jsobject = ctx.make_function("jsobject", move |inv| {
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 4 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            obj.set_property(
                "value_type",
                &gi_jso.wrap_gtype(inv.ctx, unsafe { gi_bridge_gtype_pointer() })?,
            )?;
            obj.set_property("__is_jsobject", &inv.ctx.make_bool(true)?)?;
            obj.set_property("default_value", &inv.ctx.null()?)?;
            Ok(obj)
        })?;
        ps.set_property("jsobject", &ps_jsobject)?;

        let gi_en = self.clone();
        let ps_enum = ctx.make_function("enum", move |inv| {
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 6 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
                let mut vt = extract_gtype_from_js(&inv.args[4]).unwrap_or(0);
                if vt == 0 {
                    vt = unsafe { gi_bridge_gtype_int() };
                }
                obj.set_property("value_type", &gi_en.wrap_gtype(inv.ctx, vt)?)?;
                obj.set_property("default_value", &inv.args[5])?;
                obj.set_property("min", &inv.ctx.make_f64(i32::MIN as f64)?)?;
                obj.set_property("max", &inv.ctx.make_f64(i32::MAX as f64)?)?;
            }
            Ok(obj)
        })?;
        ps.set_property("enum", &ps_enum)?;

        let gi_fl = self.clone();
        let ps_flags = ctx.make_function("flags", move |inv| {
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 6 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
                let mut vt = extract_gtype_from_js(&inv.args[4]).unwrap_or(0);
                if vt == 0 {
                    vt = unsafe { gi_bridge_gtype_uint() };
                }
                obj.set_property("value_type", &gi_fl.wrap_gtype(inv.ctx, vt)?)?;
                obj.set_property("default_value", &inv.args[5])?;
                obj.set_property("min", &inv.ctx.make_f64(0.0)?)?;
                obj.set_property("max", &inv.ctx.make_f64(u32::MAX as f64)?)?;
            }
            Ok(obj)
        })?;
        ps.set_property("flags", &ps_flags)?;

        let gi_var = self.clone();
        let ps_variant = ctx.make_function("variant", move |inv| {
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 4 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            if let Some(def) = inv.args.get(5) {
                obj.set_property("default_value", def)?;
            } else {
                obj.set_property("default_value", &inv.ctx.null()?)?;
            }
            obj.set_property(
                "value_type",
                &gi_var.wrap_gtype(inv.ctx, unsafe { gi_bridge_gtype_variant() })?,
            )?;
            Ok(obj)
        })?;
        ps.set_property("variant", &ps_variant)?;

        let gi_param = self.clone();
        let ps_param = ctx.make_function("param", move |inv| {
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 4 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("_nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("_blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            let vt = inv
                .args
                .get(4)
                .and_then(extract_gtype_from_js)
                .unwrap_or_else(|| unsafe { gi_bridge_gtype_param() });
            obj.set_property("value_type", &gi_param.wrap_gtype(inv.ctx, vt)?)?;
            obj.set_property("default_value", &inv.ctx.null()?)?;
            Ok(obj)
        })?;
        ps.set_property("param", &ps_param)?;

        gobj.set_property("ParamSpec", &ps)?;

        // GObject.registerClass([metaInfo], klass)
        let gi_reg = self.clone();
        let reg_fn = ctx.make_function("registerClass", move |inv| {
            let (meta_opt, klass) = if inv.args.len() >= 2 {
                (Some(inv.args[0].clone()), inv.args[1].clone())
            } else if inv.args.len() == 1 {
                (None, inv.args[0].clone())
            } else {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "GObject.registerClass requires a class".into(),
                ));
            };

            let raw_name = klass
                .get_property("name")
                .and_then(|v| v.to_js_string())
                .unwrap_or_else(|_| "GjsAnonymousSubclass".into());
            let sanitized_name: String = raw_name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '+' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            static ANON_GTYPE_SEQ: std::sync::atomic::AtomicUsize =
                std::sync::atomic::AtomicUsize::new(1);
            let mut type_name = if sanitized_name.is_empty() {
                let id = ANON_GTYPE_SEQ.fetch_add(1, Ordering::Relaxed);
                format!("Gjs_AnonymousSubclass_{id}")
            } else {
                format!("Gjs_{sanitized_name}")
            };

            // Determine parent GType from direct superclass (must have own `$gtype` and derive
            // from GObject.Object or GObject.Interface, matching GNOME GJS `registerClass`).
            let gtype_interface = unsafe { gi_bridge_gtype_interface() };
            let gtype_object = unsafe { gi_bridge_gtype_object() };
            let mut parent_gtype = 0u64;
            if let Ok(parent_ctor) = inv.ctx.get_prototype(&klass) {
                let has_own_gt = inv
                    .ctx
                    .eval_script(
                        "(function(c) { return !!(c && Object.prototype.hasOwnProperty.call(c, '$gtype')); })",
                        "<gjs-reg-parent-gt>",
                    )
                    .and_then(|f| inv.ctx.call(&f, None, &[&parent_ctor]))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if has_own_gt {
                    if let Some(gt) = extract_gtype_from_js(&parent_ctor) {
                        if gt == gtype_interface
                            || unsafe { gi_bridge_gtype_is_a(gt, gtype_object) }
                        {
                            parent_gtype = gt;
                        }
                    }
                }
            }
            if parent_gtype == 0 {
                let ptr_hex = format!("0x{:x}", klass.raw() as usize);
                return Err(EngineError::Status(
                    GjsStatus::ErrType,
                    format!("Object {ptr_hex} is not a subclass of GObject_Object, it's a Object"),
                ));
            }
            let is_ginterface = parent_gtype == gtype_interface;

            let mut type_flags: u32 = 0;
            let mut prop_c_strings: Vec<(CString, CString, CString, Option<CString>)> = Vec::new();
            let mut prop_defs: Vec<GiBridgePropDef> = Vec::new();
            let mut jsobj_specs: Vec<(String, bool, bool)> = Vec::new();
            let mut auto_prop_meta: Vec<(String, u32, bool, JsValue)> = Vec::new();
            let mut sig_c_names: Vec<CString> = Vec::new();
            let mut sig_param_vecs: Vec<Vec<u64>> = Vec::new();
            let mut sig_defs: Vec<GiBridgeSignalDef> = Vec::new();
            let mut iface_gtypes: Vec<u64> = Vec::new();
            let mut req_gtypes: Vec<u64> = Vec::new();
            let mut iface_ctors: Vec<JsValue> = Vec::new();
            let mut css_name_cstr: Option<CString> = None;
            let mut tmpl_res_cstr: Option<CString> = None;
            let mut tmpl_bytes_vec: Option<Vec<u8>> = None;
            let mut child_names: Vec<String> = Vec::new();
            let mut internal_child_names: Vec<String> = Vec::new();

            if let Some(meta) = meta_opt {
                if let Ok(tf) = meta.get_property("GTypeFlags") {
                    if let Ok(v) = tf.as_f64() {
                        type_flags = v as u32;
                    }
                }
                if let Ok(tn) = meta.get_property("GTypeName") {
                    if tn.kind() == GjsValueKind::String {
                        let raw_tn = tn.as_string()?;
                        let sanitized: String = raw_tn
                            .chars()
                            .map(|c| {
                                if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '+' {
                                    c
                                } else {
                                    '_'
                                }
                            })
                            .collect();
                        if sanitized != raw_tn {
                            emit_gjs_warning(&format!(
                                "RangeError: Provided GType name '{raw_tn}' is not valid; automatically sanitized to '{sanitized}'"
                            ));
                        }
                        type_name = sanitized;
                    }
                }
                if let Ok(cn) = meta.get_property("CssName") {
                    if cn.kind() == GjsValueKind::String {
                        let s = cn.as_string()?;
                        if !s.is_empty() {
                            css_name_cstr = Some(CString::new(s).unwrap_or_default());
                        }
                    }
                }
                if let Ok(tmpl_v) = meta.get_property("Template") {
                    match tmpl_v.kind() {
                        GjsValueKind::String => {
                            let s = tmpl_v.as_string()?;
                            if let Some(rest) = s.strip_prefix("resource://") {
                                let res_path = if rest.starts_with('/') {
                                    rest.to_string()
                                } else {
                                    format!("/{rest}")
                                };
                                tmpl_res_cstr = Some(CString::new(res_path).unwrap_or_default());
                            } else if s.starts_with("file://") {
                                let c_uri = CString::new(s.as_str()).unwrap_or_default();
                                let mut ferr: *mut c_char = std::ptr::null_mut();
                                let path_ptr = unsafe {
                                    gi_bridge_filename_from_uri(c_uri.as_ptr(), &mut ferr)
                                };
                                if path_ptr.is_null() {
                                    let msg = unsafe { take_c_err(ferr) };
                                    return Err(EngineError::Status(GjsStatus::ErrException, msg));
                                }
                                let path_str = unsafe {
                                    let st = CStr::from_ptr(path_ptr).to_string_lossy().into_owned();
                                    gi_bridge_free_str(path_ptr);
                                    st
                                };
                                let bytes = std::fs::read(&path_str).map_err(|e| {
                                    EngineError::Status(
                                        GjsStatus::ErrException,
                                        format!("Failed to read Gtk.Template file '{path_str}': {e}"),
                                    )
                                })?;
                                tmpl_bytes_vec = Some(bytes);
                            } else if !s.is_empty() {
                                tmpl_bytes_vec = Some(s.into_bytes());
                            }
                        }
                        GjsValueKind::Uint8Array => {
                            tmpl_bytes_vec = Some(tmpl_v.as_uint8_array()?);
                        }
                        GjsValueKind::Object => {
                            if let Ok(hp) = inv.ctx.get_native_ptr(&tmpl_v, CLASS_TAG_BOXED) {
                                let holder = unsafe { &*(hp as *const BoxedHolder) };
                                if holder.gtype == unsafe { gi_bridge_gtype_bytes() }
                                    && !holder.ptr.is_null()
                                {
                                    let mut len = 0usize;
                                    let data_ptr =
                                        unsafe { gi_bridge_bytes_get_data(holder.ptr, &mut len) };
                                    if !data_ptr.is_null() && len > 0 {
                                        let slice =
                                            unsafe { std::slice::from_raw_parts(data_ptr, len) };
                                        tmpl_bytes_vec = Some(slice.to_vec());
                                    }
                                }
                            } else if tmpl_v.has_property("byteLength").unwrap_or(false) {
                                tmpl_bytes_vec = Some(read_js_bytes(&tmpl_v)?);
                            }
                        }
                        _ => {}
                    }
                }
                if let Ok(ch_arr) = meta.get_property("Children") {
                    if ch_arr.kind() == GjsValueKind::Array {
                        let len = ch_arr.array_length()?;
                        for i in 0..len {
                            let s = ch_arr.array_get(i)?.to_js_string()?;
                            if !s.is_empty() {
                                child_names.push(s);
                            }
                        }
                    }
                }
                if let Ok(ich_arr) = meta.get_property("InternalChildren") {
                    if ich_arr.kind() == GjsValueKind::Array {
                        let len = ich_arr.array_length()?;
                        for i in 0..len {
                            let s = ich_arr.array_get(i)?.to_js_string()?;
                            if !s.is_empty() {
                                internal_child_names.push(s);
                            }
                        }
                    }
                }
                if let Ok(impls) = meta.get_property("Implements") {
                    if impls.kind() == GjsValueKind::Array {
                        let len = impls.array_length()?;
                        for i in 0..len {
                            let elem = impls.array_get(i)?;
                            if let Some(gt) = extract_gtype_from_js(&elem) {
                                if gt > 0 {
                                    iface_gtypes.push(gt);
                                    iface_ctors.push(elem);
                                }
                            }
                        }
                    }
                }
                if let Ok(reqs) = meta.get_property("Requires") {
                    if reqs.kind() == GjsValueKind::Array {
                        let len = reqs.array_length()?;
                        for i in 0..len {
                            let elem = reqs.array_get(i)?;
                            if let Some(gt) = extract_gtype_from_js(&elem) {
                                if gt > 0 {
                                    req_gtypes.push(gt);
                                }
                            }
                        }
                    }
                }
                if let Ok(props_obj) = meta.get_property("Properties") {
                    if props_obj.kind() == GjsValueKind::Object {
                        let keys = inv.ctx.own_keys(&props_obj)?;
                        for k in keys {
                            let spec = props_obj.get_property(&k)?;
                            if spec.kind() != GjsValueKind::Object {
                                continue;
                            }
                            let pname = spec
                                .get_property("name")
                                .and_then(|v| v.as_string())
                                .unwrap_or(k);
                            let nick = spec
                                .get_property("nick")
                                .and_then(|v| v.as_string())
                                .unwrap_or_else(|_| pname.clone());
                            let blurb = spec
                                .get_property("blurb")
                                .and_then(|v| v.as_string())
                                .unwrap_or_default();
                            let vtype = spec
                                .get_property("value_type")
                                .ok()
                                .and_then(|v| extract_gtype_from_js(&v))
                                .unwrap_or_else(|| unsafe { gi_bridge_gtype_int() });
                            let flags = spec
                                .get_property("flags")
                                .and_then(|v| v.as_f64())
                                .unwrap_or(3.0) as u32;
                            let is_jsobj = spec
                                .get_property("__is_jsobject")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            let kebab_name = to_kebab_case(&pname);
                            if is_jsobj {
                                let readable = (flags & 1) != 0;
                                let writable = (flags & 2) != 0 && (flags & 8) == 0;
                                jsobj_specs.push((kebab_name.clone(), readable, writable));
                            } else {
                                let def_for_auto = spec
                                    .get_property("default_value")
                                    .unwrap_or_else(|_| inv.ctx.null().unwrap());
                                auto_prop_meta.push((kebab_name, flags, is_jsobj, def_for_auto));
                            }
                            let js_to_i64_for_gtype = |val_opt: Option<&JsValue>, gt: u64, fallback: i64| -> i64 {
                                let Some(v) = val_opt else { return fallback };
                                let is_u64 = gt == unsafe { gi_bridge_gtype_uint64() }
                                    || gt == unsafe { gi_bridge_gtype_ulong() }
                                    || gt == unsafe { gi_bridge_gtype_uint() };
                                if let Ok(f) = v.as_f64() {
                                    if is_u64 {
                                        if f >= 18446744073709551616.0 {
                                            return u64::MAX as i64;
                                        }
                                        return (f.max(0.0) as u64) as i64;
                                    }
                                    if f >= 9223372036854775808.0 {
                                        return i64::MAX;
                                    }
                                    if f <= -9223372036854775808.0 {
                                        return i64::MIN;
                                    }
                                    return f as i64;
                                }
                                if let Ok(s) = v.to_js_string() {
                                    if is_u64 {
                                        if let Ok(u) = s.trim().parse::<u64>() {
                                            return u as i64;
                                        }
                                    } else if let Ok(i) = s.trim().parse::<i64>() {
                                        return i;
                                    }
                                }
                                fallback
                            };
                            let min_v = spec.get_property("min").ok();
                            let max_v = spec.get_property("max").ok();
                            let def_v = spec.get_property("default_value").ok();
                            let min_f = min_v.as_ref().and_then(|v| v.as_f64().ok()).unwrap_or(0.0);
                            let max_f = max_v.as_ref().and_then(|v| v.as_f64().ok()).unwrap_or(100.0);
                            let min_i64 = js_to_i64_for_gtype(min_v.as_ref(), vtype, 0);
                            let max_i64 = js_to_i64_for_gtype(max_v.as_ref(), vtype, 100);
                            let def_i64 = js_to_i64_for_gtype(def_v.as_ref(), vtype, 0);
                            let def_f64 = def_v.as_ref().and_then(|v| v.as_f64().ok()).unwrap_or(0.0);
                            let def_bool = def_v.as_ref().and_then(|v| v.as_bool().ok()).unwrap_or(false);
                            let def_str = def_v
                                .as_ref()
                                .filter(|v| v.kind() == GjsValueKind::String)
                                .and_then(|v| v.as_string().ok())
                                .map(|s| CString::new(s).unwrap_or_default());

                            prop_c_strings.push((
                                CString::new(pname).unwrap_or_default(),
                                CString::new(nick).unwrap_or_default(),
                                CString::new(blurb).unwrap_or_default(),
                                def_str,
                            ));
                            prop_defs.push(GiBridgePropDef {
                                name: std::ptr::null(),
                                nick: std::ptr::null(),
                                blurb: std::ptr::null(),
                                value_gtype: vtype,
                                flags,
                                min_i64,
                                max_i64,
                                default_i64: def_i64,
                                min_f64: min_f,
                                max_f64: max_f,
                                default_f64: def_f64,
                                default_bool: def_bool,
                                default_str: std::ptr::null(),
                            });
                        }
                    }
                }
                if let Ok(sigs_obj) = meta.get_property("Signals") {
                    if sigs_obj.kind() == GjsValueKind::Object {
                        struct ClassHandlerState {
                            ctx_weak: WeakEngineContext,
                            gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
                            method_name: String,
                        }
                        unsafe extern "C" fn class_handler_trampoline(
                            ud: *mut c_void,
                            params: *const GiBridgeVal,
                            n_params: usize,
                            out_ret: *mut GiBridgeVal,
                        ) {
                            if ud.is_null() || params.is_null() || n_params == 0 {
                                return;
                            }
                            let st = &*(ud as *const ClassHandlerState);
                            let Some(ctx) = st.ctx_weak.upgrade() else { return };
                            let Some(gi_inner) = st.gi_weak.upgrade() else { return };
                            let gi = GiContextState { inner: gi_inner };
                            let slice = std::slice::from_raw_parts(params, n_params);
                            let Ok(this_js) = gi.bridge_val_to_js(&ctx, &slice[0]) else { return };
                            let Ok(method_val) = this_js.get_property(&st.method_name) else { return };
                            let Ok(Some(callable)) = gi.normalize_callable(&ctx, &method_val) else { return };
                            let mut js_args = Vec::with_capacity(n_params.saturating_sub(1));
                            for bv in &slice[1..] {
                                if let Ok(v) = gi.bridge_val_to_js(&ctx, bv) {
                                    js_args.push(v);
                                }
                            }
                            let arg_refs: Vec<&JsValue> = js_args.iter().collect();
                            if let Ok(res) = ctx.call(&callable, Some(&this_js), &arg_refs) {
                                let _ = ctx.drain_microtasks();
                                if !out_ret.is_null() && !res.is_undefined() {
                                    let expected_gt = (*out_ret).gtype_val;
                                    let jsobj_gt = gi_bridge_gtype_jsobject();
                                    if expected_gt == jsobj_gt {
                                        if res.is_null() {
                                            (*out_ret).tag = GiBridgeValTag::Pointer;
                                            (*out_ret).ptr_val = std::ptr::null_mut();
                                        } else if matches!(
                                            res.kind(),
                                            GjsValueKind::Object | GjsValueKind::Function | GjsValueKind::Array
                                        ) {
                                            (*out_ret).tag = GiBridgeValTag::Pointer;
                                            (*out_ret).ptr_val = (res.into_raw() as usize) as *mut c_void;
                                        }
                                    } else if let Ok((mut bv, keep)) = gi.js_to_bridge_val(&res) {
                                        if bv.tag == GiBridgeValTag::String && !bv.str_val.is_null() {
                                            bv.str_val = gi_bridge_strdup(bv.str_val);
                                            bv.owned = true;
                                        }
                                        *out_ret = bv;
                                        drop(keep);
                                    }
                                }
                            }
                        }
                        unsafe extern "C" fn class_handler_destroy(ud: *mut c_void) {
                            if !ud.is_null() {
                                drop(Box::from_raw(ud as *mut ClassHandlerState));
                            }
                        }

                        let keys = inv.ctx.own_keys(&sigs_obj)?;
                        for k in keys {
                            let sdesc = sigs_obj.get_property(&k)?;
                            let mut ptypes = Vec::new();
                            let mut rtype = unsafe { gi_bridge_gtype_none() };
                            let mut sflags: u32 = 0;
                            let mut saccum: u32 = 0;
                            if sdesc.kind() == GjsValueKind::Object {
                                if let Ok(pt_arr) = sdesc.get_property("param_types") {
                                    if pt_arr.kind() == GjsValueKind::Array {
                                        let len = pt_arr.array_length()?;
                                        for i in 0..len {
                                            let elem = pt_arr.array_get(i)?;
                                            let gt = extract_gtype_from_js(&elem).unwrap_or(0);
                                            ptypes.push(gt);
                                        }
                                    }
                                }
                                if let Ok(rt_v) = sdesc.get_property("return_type") {
                                    if let Some(gt) = extract_gtype_from_js(&rt_v) {
                                        rtype = gt;
                                    }
                                }
                                if let Ok(fl_v) = sdesc.get_property("flags") {
                                    if let Ok(f) = fl_v.as_f64() {
                                        sflags = f as u32;
                                    }
                                }
                                if let Ok(ac_v) = sdesc.get_property("accumulator") {
                                    if let Ok(a) = ac_v.as_f64() {
                                        saccum = a as u32;
                                    }
                                }
                            }
                            let method_name = format!("on_{}", k.replace('-', "_"));
                            let ch_ud = Box::into_raw(Box::new(ClassHandlerState {
                                ctx_weak: inv.ctx.downgrade(),
                                gi_weak: Rc::downgrade(&gi_reg.inner),
                                method_name,
                            })) as *mut c_void;
                            sig_c_names.push(CString::new(k).unwrap_or_default());
                            sig_param_vecs.push(ptypes);
                            sig_defs.push(GiBridgeSignalDef {
                                name: std::ptr::null(),
                                return_gtype: rtype,
                                param_gtypes: std::ptr::null(),
                                n_params: 0,
                                flags: sflags,
                                accumulator: saccum,
                                class_handler: class_handler_trampoline as *mut c_void,
                                class_userdata: ch_ud,
                                class_destroy: class_handler_destroy as *mut c_void,
                            });
                        }
                    }
                }
            }

            // Wire up CString pointers now that vectors will not reallocate
            for (def, (cn, cnick, cblurb, cdef)) in prop_defs.iter_mut().zip(prop_c_strings.iter()) {
                def.name = cn.as_ptr();
                def.nick = cnick.as_ptr();
                def.blurb = cblurb.as_ptr();
                def.default_str = cdef.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
            }
            for ((def, cn), pv) in sig_defs
                .iter_mut()
                .zip(sig_c_names.iter())
                .zip(sig_param_vecs.iter())
            {
                def.name = cn.as_ptr();
                def.param_gtypes = if pv.is_empty() {
                    std::ptr::null()
                } else {
                    pv.as_ptr()
                };
                def.n_params = pv.len() as u32;
            }

            let child_cstrs: Vec<CString> = child_names
                .iter()
                .map(|s| CString::new(s.as_str()).unwrap_or_default())
                .collect();
            let child_ptrs: Vec<*const c_char> = child_cstrs.iter().map(|s| s.as_ptr()).collect();
            let ichild_cstrs: Vec<CString> = internal_child_names
                .iter()
                .map(|s| CString::new(s.as_str()).unwrap_or_default())
                .collect();
            let ichild_ptrs: Vec<*const c_char> = ichild_cstrs.iter().map(|s| s.as_ptr()).collect();

            let has_tmpl_def = css_name_cstr.is_some()
                || tmpl_res_cstr.is_some()
                || tmpl_bytes_vec.is_some()
                || !child_ptrs.is_empty()
                || !ichild_ptrs.is_empty();
            let tmpl_def = GiBridgeTemplateDef {
                css_name: css_name_cstr.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                template_resource: tmpl_res_cstr.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                template_bytes: tmpl_bytes_vec
                    .as_ref()
                    .filter(|v| !v.is_empty())
                    .map_or(std::ptr::null(), |v| v.as_ptr()),
                template_len: tmpl_bytes_vec.as_ref().map_or(0, |v| v.len()),
                children: if child_ptrs.is_empty() {
                    std::ptr::null()
                } else {
                    child_ptrs.as_ptr()
                },
                n_children: child_ptrs.len(),
                internal_children: if ichild_ptrs.is_empty() {
                    std::ptr::null()
                } else {
                    ichild_ptrs.as_ptr()
                },
                n_internal_children: ichild_ptrs.len(),
            };

            // Scan `klass.prototype` for `vfunc_*` overrides to wire libffi closures into
            // GObjectClass / implemented GInterface vtables.
            struct VFuncCbState {
                ctx_weak: WeakEngineContext,
                gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
                prop_name: String,
                fn_handle: GjsValueHandle,
            }
            impl Drop for VFuncCbState {
                fn drop(&mut self) {
                    if let Some(ctx) = self.ctx_weak.upgrade() {
                        unsafe {
                            (ctx.vt().value_release)(ctx.raw(), self.fn_handle);
                        }
                    }
                }
            }
            unsafe extern "C" fn vfunc_trampoline(
                ud: *mut c_void,
                instance_ptr: *mut c_void,
                args: *const GiBridgeVal,
                n_args: usize,
                out_ret: *mut GiBridgeVal,
                out_vals: *mut GiBridgeVal,
                max_out: usize,
                out_count: *mut usize,
                out_gerr: *mut GiBridgeGError,
            ) -> bool {
                if !out_count.is_null() {
                    *out_count = 0;
                }
                if ud.is_null() {
                    return false;
                }
                let st = &*(ud as *const VFuncCbState);
                if IN_GC_FINALIZER.with(|c| c.get() > 0) || IN_GC_TEARDOWN.with(|c| c.get()) {
                    let vname = st.prop_name.strip_prefix("vfunc_").unwrap_or(&st.prop_name);
                    let msg = format!(
                        "Calling vfunc during garbage collection is not allowed — offending callback was {vname}()"
                    );
                    let c_msg = CString::new(msg).unwrap_or_default();
                    gi_bridge_log_gjs_critical(c_msg.as_ptr());
                    return false;
                }
                let Some(ctx) = st.ctx_weak.upgrade() else {
                    return false;
                };
                let Some(gi_inner) = st.gi_weak.upgrade() else {
                    return false;
                };
                let gi = GiContextState { inner: gi_inner };
                let Ok(this_js) = gi.wrap_gobject(&ctx, instance_ptr, true) else {
                    return false;
                };
                // Prefer dynamic prototype lookup (`this.vfunc_foo`) so JS subclass chains work,
                // falling back to the registered closure handle.
                let fn_js = this_js
                    .get_property(&st.prop_name)
                    .ok()
                    .and_then(|v| gi.normalize_callable(&ctx, &v).ok().flatten())
                    .or_else(|| ctx.wrap_retained(st.fn_handle).ok());
                let Some(fn_js) = fn_js else {
                    return false;
                };
                let mut js_args = Vec::with_capacity(n_args);
                if !args.is_null() && n_args > 0 {
                    let slice = std::slice::from_raw_parts(args, n_args);
                    for bv in slice {
                        match gi.bridge_val_to_js(&ctx, bv) {
                            Ok(v) => js_args.push(v),
                            Err(_) => {
                                if let Ok(u) = ctx.undefined() {
                                    js_args.push(u);
                                }
                            }
                        }
                    }
                }
                let js_args_arr = match ctx.make_array(js_args.len()) {
                    Ok(a) => {
                        for (idx, a_val) in js_args.iter().enumerate() {
                            let _ = a.array_set(idx, a_val);
                        }
                        a
                    }
                    Err(_) => return false,
                };
                let invoke_res = gi
                    .ensure_vfunc_invoke_helper(&ctx)
                    .and_then(|helper| ctx.call(&helper, None, &[&fn_js, &this_js, &js_args_arr]));
                match invoke_res {
                    Ok(outcome) => {
                        let _ = ctx.drain_microtasks();
                        let is_ok = outcome
                            .get_property("ok")
                            .ok()
                            .and_then(|v| v.as_bool().ok())
                            .unwrap_or(false);
                        if !is_ok {
                            if !out_gerr.is_null() {
                                let is_gerr = outcome
                                    .get_property("isGError")
                                    .ok()
                                    .and_then(|v| v.as_bool().ok())
                                    .unwrap_or(false);
                                let msg = outcome
                                    .get_property("message")
                                    .ok()
                                    .and_then(|v| v.to_js_string().ok())
                                    .unwrap_or_else(|| "JS vfunc error".into());
                                let c_msg = CString::new(msg).unwrap_or_default();
                                if is_gerr {
                                    (*out_gerr).domain = outcome
                                        .get_property("domain")
                                        .ok()
                                        .and_then(|v| v.as_f64().ok())
                                        .unwrap_or(0.0) as u32;
                                    (*out_gerr).code = outcome
                                        .get_property("code")
                                        .ok()
                                        .and_then(|v| v.as_f64().ok())
                                        .unwrap_or(0.0) as i32;
                                } else {
                                    (*out_gerr).domain = 0;
                                    (*out_gerr).code = 0;
                                }
                                (*out_gerr).message = gi_bridge_strdup(c_msg.as_ptr());
                            }
                            return false;
                        }
                        let Ok(res) = outcome.get_property("value") else {
                            return true;
                        };
                        if !out_vals.is_null() && max_out > 0 && res.kind() == GjsValueKind::Array {
                            let len = res.array_length().unwrap_or(0).min(max_out);
                            for i in 0..len {
                                if let Ok(elem) = res.array_get(i) {
                                    if let Ok((mut bv, keep)) = gi.js_to_bridge_val(&elem) {
                                        if bv.tag == GiBridgeValTag::String && !bv.str_val.is_null() {
                                            bv.str_val = gi_bridge_strdup(bv.str_val);
                                            bv.owned = true;
                                        }
                                        *out_vals.add(i) = bv;
                                        drop(keep);
                                    }
                                }
                            }
                            if !out_count.is_null() {
                                *out_count = len;
                            }
                        } else if !out_ret.is_null() && !res.is_undefined() {
                            if let Ok((mut bv, keep)) = gi.js_to_bridge_val(&res) {
                                // Promote borrowed CString to GLib-owned strdup so C trampoline
                                // safely owns it after `keep` drops!
                                if bv.tag == GiBridgeValTag::String && !bv.str_val.is_null() {
                                    bv.str_val = gi_bridge_strdup(bv.str_val);
                                    bv.owned = true;
                                }
                                *out_ret = bv;
                                drop(keep);
                            }
                        }
                        true
                    }
                    Err(err) => {
                        if !out_gerr.is_null() {
                            let msg = match &err {
                                EngineError::Exception(ex) => ex.message.clone(),
                                other => other.to_string(),
                            };
                            let c_msg = CString::new(msg).unwrap_or_default();
                            (*out_gerr).domain = 0;
                            (*out_gerr).code = 0;
                            (*out_gerr).message = gi_bridge_strdup(c_msg.as_ptr());
                        }
                        false
                    }
                }
            }
            unsafe extern "C" fn vfunc_destroy(ud: *mut c_void) {
                if !ud.is_null() {
                    drop(Box::from_raw(ud as *mut VFuncCbState));
                }
            }

            let mut vfunc_c_names: Vec<CString> = Vec::new();
            let mut vfunc_defs: Vec<GiBridgeVFuncDef> = Vec::new();
            if !is_ginterface {
                let get_names = inv.ctx.eval_script(
                    "(function(o) { return Object.getOwnPropertyNames(o); })",
                    "<gjs-vfunc-own-names>",
                )?;
                // Validate static `vfunc_*` definitions on `klass` (must exist AND be static)
                if let Ok(static_names_arr) = inv.ctx.call(&get_names, None, &[&klass]) {
                    let slen = static_names_arr.array_length().unwrap_or(0);
                    for idx in 0..slen {
                        let Ok(kv) = static_names_arr.array_get(idx) else { continue };
                        let Ok(k) = kv.as_string() else { continue };
                        if let Some(vname) = k.strip_prefix("vfunc_") {
                            if vname.is_empty() {
                                continue;
                            }
                            let c_vn = CString::new(vname).unwrap_or_default();
                            let mut exists = false;
                            let mut is_static = false;
                            unsafe {
                                gi_bridge_gtype_is_vfunc_static(
                                    parent_gtype,
                                    if iface_gtypes.is_empty() { std::ptr::null() } else { iface_gtypes.as_ptr() },
                                    iface_gtypes.len(),
                                    c_vn.as_ptr(),
                                    &mut exists,
                                    &mut is_static,
                                );
                            }
                            if !exists {
                                return Err(EngineError::Status(
                                    GjsStatus::ErrException,
                                    format!("Could not find definition of virtual function {vname}"),
                                ));
                            }
                            if !is_static {
                                return Err(EngineError::Status(
                                    GjsStatus::ErrException,
                                    format!("Found static definition of non-static virtual function vfunc_{vname}"),
                                ));
                            }
                        }
                    }
                }
                if let Ok(proto) = klass.get_property("prototype") {
                    // Use Object.getOwnPropertyNames(proto) because ES6 class methods are non-enumerable!
                    if let Ok(names_arr) = inv.ctx.call(&get_names, None, &[&proto]) {
                        let len = names_arr.array_length().unwrap_or(0);
                        for idx in 0..len {
                            let Ok(kv) = names_arr.array_get(idx) else { continue };
                            let Ok(k) = kv.as_string() else { continue };
                            if let Some(vname) = k.strip_prefix("vfunc_") {
                                if vname.is_empty() {
                                    continue;
                                }
                                let c_vn = CString::new(vname).unwrap_or_default();
                                let mut exists = false;
                                let mut is_static = false;
                                unsafe {
                                    gi_bridge_gtype_is_vfunc_static(
                                        parent_gtype,
                                        if iface_gtypes.is_empty() { std::ptr::null() } else { iface_gtypes.as_ptr() },
                                        iface_gtypes.len(),
                                        c_vn.as_ptr(),
                                        &mut exists,
                                        &mut is_static,
                                    );
                                }
                                if exists && is_static {
                                    return Err(EngineError::Status(
                                        GjsStatus::ErrException,
                                        format!("Found non-static definition of static virtual function vfunc_{vname}"),
                                    ));
                                }
                                if let Ok(val) = proto.get_property(&k) {
                                    if let Ok(Some(callable)) = gi_reg.normalize_callable(inv.ctx, &val) {
                                        let state = Box::into_raw(Box::new(VFuncCbState {
                                            ctx_weak: inv.ctx.downgrade(),
                                            gi_weak: Rc::downgrade(&gi_reg.inner),
                                            prop_name: k.clone(),
                                            fn_handle: callable.into_raw(),
                                        })) as *mut c_void;
                                        vfunc_c_names.push(CString::new(vname).unwrap_or_default());
                                        vfunc_defs.push(GiBridgeVFuncDef {
                                            name: std::ptr::null(),
                                            cb: vfunc_trampoline,
                                            userdata: state,
                                            destroy_cb: vfunc_destroy,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
            for (vd, cn) in vfunc_defs.iter_mut().zip(vfunc_c_names.iter()) {
                vd.name = cn.as_ptr();
            }

            // Validate interface prerequisites (`Requires`) and ordering (matching GNOME GJS),
            // plus `Gio.AsyncInitable` requiring `vfunc_async_init`.
            if !is_ginterface && !iface_gtypes.is_empty() {
                let c_async_init = CString::new("GAsyncInitable").unwrap_or_default();
                let async_initable_gt = unsafe { gi_bridge_gtype_from_name(c_async_init.as_ptr()) };
                for (idx, &iface_gt) in iface_gtypes.iter().enumerate() {
                    let mut prereqs_ptr: *mut u64 = std::ptr::null_mut();
                    let n_prereqs =
                        unsafe { gi_bridge_interface_prerequisites(iface_gt, &mut prereqs_ptr) };
                    if !prereqs_ptr.is_null() && n_prereqs > 0 {
                        let prereqs = unsafe { std::slice::from_raw_parts(prereqs_ptr, n_prereqs) };
                        let mut missing_req: Option<u64> = None;
                        for &req_gt in prereqs {
                            let ok_parent = unsafe { gi_bridge_gtype_is_a(parent_gtype, req_gt) };
                            let ok_prev = iface_gtypes[..idx]
                                .iter()
                                .any(|&prev_gt| unsafe { gi_bridge_gtype_is_a(prev_gt, req_gt) });
                            if !ok_parent && !ok_prev {
                                missing_req = Some(req_gt);
                                break;
                            }
                        }
                        unsafe { gi_bridge_free_ptr_array(prereqs_ptr as *mut c_void) };
                        if let Some(req_gt) = missing_req {
                            let iname = unsafe {
                                let p = gi_bridge_gtype_name(iface_gt);
                                if p.is_null() { "Interface" } else { CStr::from_ptr(p).to_str().unwrap_or("Interface") }
                            };
                            let rname = unsafe {
                                let p = gi_bridge_gtype_name(req_gt);
                                if p.is_null() { "Prerequisite" } else { CStr::from_ptr(p).to_str().unwrap_or("Prerequisite") }
                            };
                            return Err(EngineError::Status(
                                GjsStatus::ErrException,
                                format!("Interface {iname} requires {rname} to be implemented first"),
                            ));
                        }
                    }
                    if async_initable_gt != 0 && iface_gt == async_initable_gt {
                        let has_vfunc = klass
                            .get_property("prototype")
                            .and_then(|p| p.get_property("vfunc_async_init"))
                            .map(|v| v.kind() == GjsValueKind::Function)
                            .unwrap_or(false);
                        if !has_vfunc {
                            return Err(EngineError::Status(
                                GjsStatus::ErrException,
                                "Gio.AsyncInitable requires implementing vfunc_async_init".into(),
                            ));
                        }
                    }
                }
            }

            let c_tname = CString::new(type_name.as_str()).unwrap_or_default();
            let mut err: *mut c_char = std::ptr::null_mut();
            let gtype = if is_ginterface {
                unsafe {
                    gi_bridge_register_ginterface(
                        c_tname.as_ptr(),
                        if req_gtypes.is_empty() {
                            std::ptr::null()
                        } else {
                            req_gtypes.as_ptr()
                        },
                        req_gtypes.len(),
                        if prop_defs.is_empty() {
                            std::ptr::null()
                        } else {
                            prop_defs.as_ptr()
                        },
                        prop_defs.len(),
                        if sig_defs.is_empty() {
                            std::ptr::null()
                        } else {
                            sig_defs.as_ptr()
                        },
                        sig_defs.len(),
                        &mut err,
                    )
                }
            } else {
                unsafe {
                    gi_bridge_register_gtype_vfuncs(
                        c_tname.as_ptr(),
                        parent_gtype,
                        type_flags,
                        if prop_defs.is_empty() {
                            std::ptr::null()
                        } else {
                            prop_defs.as_ptr()
                        },
                        prop_defs.len(),
                        if sig_defs.is_empty() {
                            std::ptr::null()
                        } else {
                            sig_defs.as_ptr()
                        },
                        sig_defs.len(),
                        if iface_gtypes.is_empty() {
                            std::ptr::null()
                        } else {
                            iface_gtypes.as_ptr()
                        },
                        iface_gtypes.len(),
                        if has_tmpl_def {
                            &tmpl_def
                        } else {
                            std::ptr::null()
                        },
                        if vfunc_defs.is_empty() {
                            std::ptr::null()
                        } else {
                            vfunc_defs.as_ptr()
                        },
                        vfunc_defs.len(),
                        &mut err,
                    )
                }
            };
            drop(vfunc_c_names);
            drop(child_cstrs);
            drop(ichild_cstrs);
            drop(css_name_cstr);
            drop(tmpl_res_cstr);
            drop(tmpl_bytes_vec);
            if gtype == 0 {
                let msg = unsafe { take_c_err(err) };
                if let Ok(err_ctor) = inv.ctx.eval_script("(function(m) { return new Error(m); })", "<gjs-reg-err>") {
                    if let Ok(err_obj) = inv.ctx.call(&err_ctor, None, &[&inv.ctx.make_string(&msg)?]) {
                        let (_, sentinel_fn) = gi_reg.ensure_throw_helpers(inv.ctx)?;
                        return inv.ctx.call(&sentinel_fn, None, &[&err_obj]);
                    }
                }
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }

            klass.set_property("$gtype", &gi_reg.wrap_gtype(inv.ctx, gtype)?)?;
            if is_ginterface {
                let is_a_fn = inv.ctx.make_function("__gjs_dyn_iface_has_instance", move |inv2| {
                    let Some(inst) = inv2.args.first() else {
                        return inv2.ctx.make_bool(false);
                    };
                    let Ok(ptr) = inv2.ctx.get_native_ptr(inst, CLASS_TAG_GOBJECT) else {
                        return inv2.ctx.make_bool(false);
                    };
                    let inst_gt = unsafe { gi_bridge_gobject_get_type(ptr) };
                    inv2.ctx
                        .make_bool(unsafe { gi_bridge_gtype_is_a(inst_gt, gtype) })
                })?;
                let install_hi = inv.ctx.eval_script(
                    "(function(ctor, fn) { Object.defineProperty(ctor, Symbol.hasInstance, { value: fn, configurable: true }); })",
                    "<gjs-dyn-iface-hi>",
                )?;
                let _ = inv.ctx.call(&install_hi, None, &[&klass, &is_a_fn]);
            }
            let gi_fp = gi_reg.clone();
            let find_prop_fn = inv.ctx.make_function("find_property", move |inv2| {
                let target_gtype = extract_gtype_from_js(&inv2.this_val).unwrap_or(gtype);
                let Some(name_arg) = inv2.args.first() else {
                    return inv2.ctx.null();
                };
                let prop_name = name_arg.to_js_string()?;
                let c_name = CString::new(prop_name.as_str()).unwrap_or_default();
                let pspec = unsafe { gi_bridge_gobject_find_raw_pspec(target_gtype, c_name.as_ptr()) };
                gi_fp.wrap_raw_pspec(inv2.ctx, pspec)
            })?;
            let _ = klass.set_property("find_property", &find_prop_fn);
            let gi_lp = gi_reg.clone();
            let list_props_fn = inv.ctx.make_function("list_properties", move |inv2| {
                let target_gtype = extract_gtype_from_js(&inv2.this_val).unwrap_or(gtype);
                let mut raw_specs: *mut *mut c_void = std::ptr::null_mut();
                let n = unsafe { gi_bridge_gobject_list_raw_pspecs(target_gtype, &mut raw_specs) };
                let arr = inv2.ctx.make_array(n)?;
                if !raw_specs.is_null() && n > 0 {
                    let slice = unsafe { std::slice::from_raw_parts(raw_specs, n) };
                    for (i, &ps) in slice.iter().enumerate() {
                        let wrapped = gi_lp.wrap_raw_pspec(inv2.ctx, ps)?;
                        arr.array_set(i, &wrapped)?;
                    }
                    unsafe { gi_bridge_free_ptr_array(raw_specs as *mut c_void) };
                }
                Ok(arr)
            })?;
            let _ = klass.set_property("list_properties", &list_props_fn);
            if let Ok(proto) = klass.get_property("prototype") {
                if is_ginterface {
                    // Expose JS interface prototype methods as static functions on the interface class
                    // (GNOME GJS supports `AGObjectInterface.optionalG.call(this)` chaining!).
                    let expose_iface_methods = inv.ctx.eval_script(
                        r#"(function(ifaceCtor, iproto) {
                            for (const key of Object.getOwnPropertyNames(iproto)) {
                                if (key === 'constructor') continue;
                                const desc = Object.getOwnPropertyDescriptor(iproto, key);
                                if (desc && typeof desc.value === 'function' && !(key in ifaceCtor)) {
                                    Object.defineProperty(ifaceCtor, key, {
                                        value: desc.value,
                                        writable: true,
                                        configurable: true,
                                    });
                                }
                            }
                        })"#,
                        "<gjs-expose-iface-methods>",
                    )?;
                    let _ = inv.ctx.call(&expose_iface_methods, None, &[&klass, &proto]);
                } else {
                    gi_reg
                        .inner
                        .borrow_mut()
                        .class_protos_by_gtype
                        .insert(gtype, proto.clone().into_raw());

                    // Normalize JS-defined & auto-generated property accessors across snake/camel/kebab aliases
                    // BEFORE `install_gtype_property_accessors` runs.
                    if !auto_prop_meta.is_empty() {
                        let norm_props_fn = inv.ctx.eval_script(
                            r#"(function(proto, kebab, snake, camel, flags, defaultVal) {
                                const readable = (flags & 1) !== 0;
                                const writable = (flags & 2) !== 0;
                                const constructOnly = (flags & 8) !== 0;
                                const aliases = [kebab];
                                if (snake !== kebab) aliases.push(snake);
                                if (camel !== kebab && camel !== snake) aliases.push(camel);

                                let userGet = null;
                                let userSet = null;
                                for (const a of aliases) {
                                    const d = Object.getOwnPropertyDescriptor(proto, a);
                                    if (d) {
                                        if (typeof d.get === 'function' && !d.get.__gjs_gi_accessor && !userGet) {
                                            userGet = d.get;
                                        }
                                        if (typeof d.set === 'function' && !d.set.__gjs_gi_accessor && !userSet) {
                                            userSet = d.set;
                                        }
                                    }
                                }
                                if (userGet) {
                                    Object.defineProperty(proto, Symbol.for('gjs.user_prop_get.' + kebab), {
                                        value: userGet,
                                        writable: true,
                                        configurable: true,
                                        enumerable: false,
                                    });
                                }
                                if (userSet) {
                                    Object.defineProperty(proto, Symbol.for('gjs.user_prop_set.' + kebab), {
                                        value: userSet,
                                        writable: true,
                                        configurable: true,
                                        enumerable: false,
                                    });
                                }

                                let finalGet = null;
                                let finalSet = null;

                                if (userGet || userSet) {
                                    // User defined at least one accessor -> copy across all aliases & enforce rules
                                    if (userGet) {
                                        finalGet = userGet;
                                    } else if (readable) {
                                        finalGet = function() {
                                            throw new Error(`Property '${kebab}' has no getter defined`);
                                        };
                                        finalGet.__gjs_gi_accessor = true;
                                    }
                                    if (constructOnly) {
                                        finalSet = function() {
                                            // CONSTRUCT_ONLY: ignore post-construction JS writes (construct-time
                                            // sets invoke the saved userSet via dyn_prop_set_trampoline).
                                        };
                                        finalSet.__gjs_gi_accessor = true;
                                    } else if (userSet) {
                                        finalSet = userSet;
                                    } else if (writable) {
                                        finalSet = function() {
                                            throw new Error(`Property '${kebab}' has no setter defined`);
                                        };
                                        finalSet.__gjs_gi_accessor = true;
                                    }
                                } else {
                                    // Neither getter nor setter defined by user
                                    if (readable && !writable) {
                                        finalGet = function() {
                                            throw new Error(`Readonly property '${kebab}' has no getter defined`);
                                        };
                                        finalGet.__gjs_gi_accessor = true;
                                    } else if (writable && !readable) {
                                        finalSet = function() {
                                            throw new Error(`Writeonly property '${kebab}' has no setter defined`);
                                        };
                                        finalSet.__gjs_gi_accessor = true;
                                    } else if (readable && writable) {
                                        // Auto-generated READWRITE accessors backed by C GObject property storage
                                        // with change-only notify tracking via WeakMap.
                                        const lastVals = new WeakMap();
                                        finalGet = function() {
                                            const v = this.get_property(kebab);
                                            return v === undefined ? defaultVal : v;
                                        };
                                        finalGet.__gjs_gi_accessor = true;
                                        if (constructOnly) {
                                            finalSet = function() {};
                                            finalSet.__gjs_gi_accessor = true;
                                        } else {
                                            finalSet = function(v) {
                                                if (lastVals.has(this) && lastVals.get(this) === v) {
                                                    return;
                                                }
                                                lastVals.set(this, v);
                                                this.set_property(kebab, v);
                                            };
                                            finalSet.__gjs_gi_accessor = true;
                                        }
                                    }
                                }

                                if (finalGet || finalSet) {
                                    const desc = { configurable: true, enumerable: true };
                                    if (finalGet) desc.get = finalGet;
                                    if (finalSet) desc.set = finalSet;
                                    for (const a of aliases) {
                                        Object.defineProperty(proto, a, desc);
                                    }
                                }
                            })"#,
                            "<gjs-normalize-dyn-props>",
                        )?;
                        for (kebab, flags, _is_jsobj, def_val) in auto_prop_meta {
                            let snake = kebab_to_snake(&kebab);
                            let camel = kebab_to_camel(&kebab);
                            let _ = inv.ctx.call(
                                &norm_props_fn,
                                None,
                                &[
                                    &proto,
                                    &inv.ctx.make_string(&kebab)?,
                                    &inv.ctx.make_string(&snake)?,
                                    &inv.ctx.make_string(&camel)?,
                                    &inv.ctx.make_f64(flags as f64)?,
                                    &def_val,
                                ],
                            );
                        }
                    }

                    gi_reg.install_gtype_property_accessors(inv.ctx, &proto, gtype)?;

                    // Copy methods AND static methods from implemented interfaces in REVERSE order
                    // so the last interface in `Implements: [A, B]` takes precedence (matching GJS).
                    if !iface_ctors.is_empty() {
                        let copy_iface_methods = inv.ctx.eval_script(
                            r#"(function(targetCtor, targetProto, ifaceCtor) {
                                const iproto = ifaceCtor && ifaceCtor.prototype;
                                if (iproto) {
                                    for (const key of Reflect.ownKeys(iproto)) {
                                        if (key === 'constructor' || key === '_init') continue;
                                        if (!(key in targetProto)) {
                                            const desc = Object.getOwnPropertyDescriptor(iproto, key);
                                            if (desc) Object.defineProperty(targetProto, key, desc);
                                        }
                                    }
                                }
                                if (ifaceCtor) {
                                    for (const key of Object.getOwnPropertyNames(ifaceCtor)) {
                                        if (key === 'prototype' || key === 'name' || key === 'length' || key === '$gtype' || key === 'toString') continue;
                                        if (!(key in targetCtor)) {
                                            const desc = Object.getOwnPropertyDescriptor(ifaceCtor, key);
                                            if (desc && typeof desc.value === 'function') {
                                                Object.defineProperty(targetCtor, key, desc);
                                            }
                                        }
                                    }
                                }
                            })"#,
                            "<gjs-copy-iface-methods>",
                        )?;
                        for ict in iface_ctors.iter().rev() {
                            let _ = inv.ctx.call(&copy_iface_methods, None, &[&klass, &proto, ict]);
                        }
                    }
                }

                // Bind lazy caching getters for Gtk.Template `Children` and `InternalChildren`
                // on `klass.prototype` so BOTH JS-constructed (`new PipelineGroup()`) AND
                // GtkBuilder-constructed nested template widgets (`<object class="PipelineChooseRow">`)
                // expose `this.<child>` and `this._<internal_child>` identically to GNOME GJS.
                if !child_names.is_empty() || !internal_child_names.is_empty() {
                    let gi_tc = gi_reg.clone();
                    let get_tc_fn = inv.ctx.make_function("__gjs_get_template_child", move |inv2| {
                        let widget_ptr = inv2.ctx.get_native_ptr(&inv2.this_val, CLASS_TAG_GOBJECT)?;
                        let cname = inv2
                            .args
                            .first()
                            .ok_or_else(|| {
                                EngineError::Status(
                                    GjsStatus::ErrInvalidArg,
                                    "missing template child name".into(),
                                )
                            })?
                            .to_js_string()?;
                        let c_cname = CString::new(cname.as_str()).unwrap_or_default();
                        let child_ptr = unsafe {
                            gi_bridge_widget_get_template_child(widget_ptr, gtype, c_cname.as_ptr())
                        };
                        if child_ptr.is_null() {
                            inv2.ctx.null()
                        } else {
                            gi_tc.wrap_gobject(inv2.ctx, child_ptr, true)
                        }
                    })?;
                    let bind_tc = inv.ctx.eval_script(
                        r#"(function(proto, getChild, childName, propName) {
                            Object.defineProperty(proto, propName, {
                                configurable: true,
                                enumerable: true,
                                get() {
                                    const val = getChild.call(this, childName);
                                    Object.defineProperty(this, propName, {
                                        value: val,
                                        writable: true,
                                        configurable: true,
                                        enumerable: true,
                                    });
                                    return val;
                                },
                                set(v) {
                                    Object.defineProperty(this, propName, {
                                        value: v,
                                        writable: true,
                                        configurable: true,
                                        enumerable: true,
                                    });
                                },
                            });
                        })"#,
                        "<gjs-gtk-template-child>",
                    )?;
                    for cname in &child_names {
                        let prop_name = cname.replace('-', "_");
                        let _ = inv.ctx.call(
                            &bind_tc,
                            None,
                            &[
                                &proto,
                                &get_tc_fn,
                                &inv.ctx.make_string(cname)?,
                                &inv.ctx.make_string(&prop_name)?,
                            ],
                        );
                    }
                    for cname in &internal_child_names {
                        let prop_name = format!("_{}", cname.replace('-', "_"));
                        let _ = inv.ctx.call(
                            &bind_tc,
                            None,
                            &[
                                &proto,
                                &get_tc_fn,
                                &inv.ctx.make_string(cname)?,
                                &inv.ctx.make_string(&prop_name)?,
                            ],
                        );
                    }
                }

                // Override jsobject properties with WeakMap-backed JS accessors (zero cycles, GC-traced)
                if !jsobj_specs.is_empty() {
                    let install_jsobj = inv.ctx.eval_script(
                        r#"(function(proto, aliases, kebab, readable, writable) {
                            const map = new WeakMap();
                            const desc = { configurable: true, enumerable: true };
                            if (readable) {
                                desc.get = function() { return map.has(this) ? map.get(this) : null; };
                                desc.get.__gjs_gi_accessor = true;
                            }
                            if (writable) {
                                desc.set = function(v) {
                                    if (v !== null && typeof v !== 'object' && typeof v !== 'function') {
                                        throw new TypeError('JSObject expected');
                                    }
                                    map.set(this, v);
                                    try { this.notify(kebab); } catch (_) {}
                                };
                                desc.set.__gjs_gi_accessor = true;
                            }
                            for (const a of aliases) {
                                Object.defineProperty(proto, a, desc);
                            }
                            return map;
                        })"#,
                        "<gjs-jsobject-prop>",
                    )?;
                    let mut stored = Vec::with_capacity(jsobj_specs.len());
                    for (kebab, readable, writable) in jsobj_specs {
                        let snake = kebab_to_snake(&kebab);
                        let camel = kebab_to_camel(&kebab);
                        let mut aliases = vec![kebab.clone()];
                        if snake != kebab {
                            aliases.push(snake.clone());
                        }
                        if camel != kebab && camel != snake {
                            aliases.push(camel);
                        }
                        let arr = inv.ctx.make_array(aliases.len())?;
                        for (i, a) in aliases.iter().enumerate() {
                            arr.array_set(i, &inv.ctx.make_string(a)?)?;
                        }
                        let map_val = inv.ctx.call(
                            &install_jsobj,
                            None,
                            &[
                                &proto,
                                &arr,
                                &inv.ctx.make_string(&kebab)?,
                                &inv.ctx.make_bool(readable)?,
                                &inv.ctx.make_bool(writable)?,
                            ],
                        )?;
                        stored.push((kebab, map_val.into_raw()));
                    }
                    gi_reg
                        .inner
                        .borrow_mut()
                        .jsobject_props_by_gtype
                        .insert(gtype, stored);
                }
            }
            Ok(klass)
        })?;
        let (wrap_reg_fn, _) = self.ensure_throw_helpers(ctx)?;
        let reg_fn = ctx.call(&wrap_reg_fn, None, &[&reg_fn])?;
        gobj.set_property("registerClass", &reg_fn)?;

        // Install GNOME 45–49 GObject helpers: GObject.NotImplementedError and static-symbol
        // metadata keys (`[GObject.GTypeName]`, `[GObject.properties]`, `[GObject.signals]`,
        // `[GObject.interfaces]`, `[GObject.requires]`, `[GObject.GTypeFlags]`).
        let gobj_meta_fn = ctx.eval_script(
            r#"(function(GObject, nativeRegisterClass) {
                class NotImplementedError extends Error {
                    constructor(message = 'Not implemented') {
                        super(message);
                        this.name = 'NotImplementedError';
                    }
                }
                GObject.NotImplementedError = NotImplementedError;

                const symGTypeName = Symbol('GTypeName');
                const symGTypeFlags = Symbol('GTypeFlags');
                const symProperties = Symbol('properties');
                const symSignals = Symbol('signals');
                const symInterfaces = Symbol('interfaces');
                const symRequires = Symbol('requires');
                const symGtkTemplate = Symbol('GTK widget template');
                const symGtkChildren = Symbol('GTK widget template children');
                const symGtkInternalChildren = Symbol('GTK widget template internal children');
                const symGtkCssName = Symbol('GTK widget CSS name');

                GObject.GTypeName = symGTypeName;
                GObject.GTypeFlags = symGTypeFlags;
                GObject.properties = symProperties;
                GObject.signals = symSignals;
                GObject.interfaces = symInterfaces;
                GObject.requires = symRequires;
                GObject.__gtkTemplate__ = symGtkTemplate;
                GObject.__gtkChildren__ = symGtkChildren;
                GObject.__gtkInternalChildren__ = symGtkInternalChildren;
                GObject.__gtkCssName__ = symGtkCssName;

                GObject.registerClass = function registerClass(metaOrClass, maybeClass) {
                    let meta = null;
                    let klass = null;
                    if (arguments.length >= 2) {
                        meta = metaOrClass ? Object.assign({}, metaOrClass) : {};
                        klass = maybeClass;
                    } else {
                        klass = metaOrClass;
                    }
                    if (klass && (typeof klass === 'function' || typeof klass === 'object')) {
                        const own = (sym) => Object.prototype.hasOwnProperty.call(klass, sym);
                        const hasSymMeta =
                            own(symGTypeName) ||
                            own(symGTypeFlags) ||
                            own(symProperties) ||
                            own(symSignals) ||
                            own(symInterfaces) ||
                            own(symRequires) ||
                            own(symGtkTemplate) ||
                            own(symGtkChildren) ||
                            own(symGtkInternalChildren) ||
                            own(symGtkCssName);
                        if (hasSymMeta) {
                            if (!meta) meta = {};
                            if (meta.GTypeName === undefined && own(symGTypeName))
                                meta.GTypeName = klass[symGTypeName];
                            if (meta.GTypeFlags === undefined && own(symGTypeFlags))
                                meta.GTypeFlags = klass[symGTypeFlags];
                            if (meta.Properties === undefined && own(symProperties))
                                meta.Properties = klass[symProperties];
                            if (meta.Signals === undefined && own(symSignals))
                                meta.Signals = klass[symSignals];
                            if (meta.Implements === undefined && own(symInterfaces))
                                meta.Implements = klass[symInterfaces];
                            if (meta.Requires === undefined && own(symRequires))
                                meta.Requires = klass[symRequires];
                            if (meta.Template === undefined && own(symGtkTemplate))
                                meta.Template = klass[symGtkTemplate];
                            if (meta.Children === undefined && own(symGtkChildren))
                                meta.Children = klass[symGtkChildren];
                            if (meta.InternalChildren === undefined && own(symGtkInternalChildren))
                                meta.InternalChildren = klass[symGtkInternalChildren];
                            if (meta.CssName === undefined && own(symGtkCssName))
                                meta.CssName = klass[symGtkCssName];
                        }
                        if (GObject.gtypeNameBasedOnJSPath && (!meta || meta.GTypeName === undefined)) {
                            const stack = String(new Error().stack || '');
                            let pathPart = '';
                            for (const line of stack.split('\n')) {
                                if (line.includes('<gjs-')) continue;
                                const matches = Array.from(line.matchAll(/file:\/\/([^:),\s]+)/g));
                                if (matches.length > 0) {
                                    const rawPath = matches[matches.length - 1][1];
                                    let p = rawPath.replace(/\.m?js$/, '');
                                    const parts = p.split('/').filter(Boolean);
                                    const tail = parts.slice(-2).join('_');
                                    pathPart = tail.replace(/[^a-zA-Z0-9+_-]/g, '_');
                                    break;
                                }
                            }
                            if (pathPart) {
                                if (!meta) meta = {};
                                const cname = (klass.name || 'AnonymousSubclass').replace(/[^a-zA-Z0-9+_-]/g, '_');
                                meta.GTypeName = `Gjs_${pathPart}_${cname}`;
                            }
                        }
                    }
                    return meta ? nativeRegisterClass(meta, klass) : nativeRegisterClass(klass);
                };

                // Legacy `new GObject.Class({ Name, Extends, Properties, Signals, Implements, Abstract, _init, ... })`
                // compatibility wrapper delegating to `GObject.registerClass` (used by Vitals & GNOME 45-49 extensions).
                GObject.Class = function GObjectClass(params) {
                    if (!params || typeof params !== 'object') {
                        throw new TypeError('GObject.Class requires a class descriptor object');
                    }
                    if (!params.Name) {
                        throw new TypeError("Classes require an explicit 'Name' parameter.");
                    }
                    const Parent = params.Extends || GObject.Object;
                    const sanitizedGType = 'Gjs_' + String(params.Name).replace(/[^a-zA-Z0-9+_-]/g, '_');
                    const isAbstract = Boolean(params.Abstract);

                    class LegacyGObjectSubclass extends Parent {
                        constructor(...args) {
                            if (isAbstract && new.target === LegacyGObjectSubclass) {
                                throw new TypeError(`Cannot instantiate abstract class ${params.Name}`);
                            }
                            super(...args);
                        }
                    }

                    Object.defineProperty(LegacyGObjectSubclass, 'name', {
                        value: String(params.Name),
                        writable: false,
                        configurable: true,
                    });
                    LegacyGObjectSubclass.__super__ = Parent;

                    const reserved = new Set([
                        'Name', 'Extends', 'Properties', 'Signals', 'Implements',
                        'Requires', 'Abstract', 'GTypeName', 'GTypeFlags',
                        'CssName', 'Template', 'Children', 'InternalChildren',
                    ]);

                    function wrapParentMethod(key, fn) {
                        return function(...args) {
                            const prevParent = this.parent;
                            this.parent = function(...pargs) {
                                const superFn = Parent.prototype[key];
                                if (typeof superFn !== 'function') {
                                    throw new TypeError(`The method '${String(key)}' is not on the superclass`);
                                }
                                return superFn.apply(this, pargs);
                            };
                            try {
                                return fn.apply(this, args);
                            } finally {
                                if (prevParent === undefined) {
                                    delete this.parent;
                                } else {
                                    this.parent = prevParent;
                                }
                            }
                        };
                    }

                    const keys = [
                        ...Object.getOwnPropertyNames(params),
                        ...Object.getOwnPropertySymbols(params),
                    ];
                    for (const key of keys) {
                        if (typeof key === 'string' && reserved.has(key)) continue;
                        const desc = Object.getOwnPropertyDescriptor(params, key);
                        if (!desc) continue;
                        if (typeof desc.value === 'function') {
                            desc.value = wrapParentMethod(key, desc.value);
                        }
                        Object.defineProperty(LegacyGObjectSubclass.prototype, key, desc);
                    }

                    const meta = { GTypeName: params.GTypeName || sanitizedGType };
                    if (params.Properties) meta.Properties = params.Properties;
                    if (params.Signals) meta.Signals = params.Signals;
                    if (params.Implements) meta.Implements = params.Implements;

                    return GObject.registerClass(meta, LegacyGObjectSubclass);
                };
            })"#,
            "<gi-gobject-meta>",
        )?;
        let _ = ctx.call(&gobj_meta_fn, None, &[gobj, &reg_fn])?;

        Ok(())
    }

    fn ensure_weakref_helpers(&self, ctx: &EngineContext) -> EngineResult<(GjsValueHandle, GjsValueHandle)> {
        {
            let inner = self.inner.borrow();
            if let (Some(w), Some(n)) = (inner.weakref_make_fn, inner.cached_null) {
                return Ok((w, n));
            }
        }
        // Fused WeakRef emitter wrapper: eliminates the second C->JS roundtrip per signal emission
        // while keeping zero strong-ref cycles between GObject GClosure and JS wrapper.
        let wrap_fn = ctx.eval_script(
            r#"(function(cb, emitter) {
                const wr = new WeakRef(emitter);
                return function(p1, p2, p3) {
                    const self = wr.deref();
                    switch (arguments.length) {
                        case 0: return cb(self);
                        case 1: return cb(self, p1);
                        case 2: return cb(self, p1, p2);
                        case 3: return cb(self, p1, p2, p3);
                        default: return cb(self, ...arguments);
                    }
                };
            })"#,
            "<gjs-sig-wrap>",
        )?;
        let null_v = ctx.null()?;
        let wh = wrap_fn.into_raw();
        let nh = null_v.into_raw();
        let mut inner = self.inner.borrow_mut();
        inner.weakref_make_fn = Some(wh);
        inner.cached_null = Some(nh);
        Ok((wh, nh))
    }

    fn connect_signal_js(
        &self,
        ctx: &EngineContext,
        gobj: *mut c_void,
        emitter_js: &JsValue,
        signal_name: &str,
        cb_fn: JsValue,
        after: bool,
    ) -> EngineResult<u64> {
        struct SignalCbState {
            ctx_weak: WeakEngineContext,
            gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
            cb_handle: GjsValueHandle,
            wrapped_cb_handle: GjsValueHandle,
            emitter_ptr: *mut c_void,
            cached_null_h: GjsValueHandle,
        }

        impl Drop for SignalCbState {
            fn drop(&mut self) {
                if let Some(ctx) = self.ctx_weak.upgrade() {
                    unsafe {
                        (ctx.vt().value_release)(ctx.raw(), self.cb_handle);
                        if self.wrapped_cb_handle != GJS_VALUE_HANDLE_INVALID {
                            (ctx.vt().value_release)(ctx.raw(), self.wrapped_cb_handle);
                        }
                    }
                }
            }
        }

        unsafe extern "C" fn sig_trampoline(
            ud: *mut c_void,
            params: *const GiBridgeVal,
            n_params: u32,
            out_ret: *mut GiBridgeVal,
        ) {
            let state = &*(ud as *const SignalCbState);
            let Some(ctx) = state.ctx_weak.upgrade() else {
                return;
            };
            let Some(gi_inner) = state.gi_weak.upgrade() else {
                return;
            };
            let gi = GiContextState { inner: gi_inner };
            let slice = if params.is_null() || n_params == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(params, (n_params as usize).min(16))
            };
            let vt = ctx.vt();
            let raw_ctx = ctx.raw();

            let use_fused = state.wrapped_cb_handle != GJS_VALUE_HANDLE_INVALID
                && !slice.is_empty()
                && slice[0].tag == GiBridgeValTag::GObject
                && slice[0].ptr_val == state.emitter_ptr;

            let call_fn = if use_fused {
                state.wrapped_cb_handle
            } else {
                state.cb_handle
            };
            let param_slice = if use_fused { &slice[1..] } else { slice };

            let mut raw_handles = [GJS_VALUE_HANDLE_INVALID; 16];
            let mut owned_handles = [GJS_VALUE_HANDLE_INVALID; 16];
            let mut argc = 0usize;
            let mut n_owned = 0usize;

            for pv in param_slice {
                if pv.tag == GiBridgeValTag::Null && state.cached_null_h != GJS_VALUE_HANDLE_INVALID {
                    raw_handles[argc] = state.cached_null_h;
                    argc += 1;
                    continue;
                }
                let converted = if pv.tag == GiBridgeValTag::Boxed && pv.len == 1 && !pv.ptr_val.is_null() {
                    let skey = if !pv.str_val.is_null() {
                        Some(CStr::from_ptr(pv.str_val).to_string_lossy().into_owned())
                    } else {
                        None
                    };
                    gi.wrap_boxed(&ctx, pv.gtype_val, skey.as_deref(), pv.ptr_val, false)
                } else {
                    gi.bridge_val_to_js(&ctx, pv)
                };
                if let Ok(jv) = converted {
                    let h = jv.into_raw();
                    raw_handles[argc] = h;
                    owned_handles[n_owned] = h;
                    n_owned += 1;
                    argc += 1;
                }
            }

            let want_ret = !out_ret.is_null();
            let mut out_h = GJS_VALUE_HANDLE_INVALID;
            let st = (vt.value_call)(
                raw_ctx,
                call_fn,
                GJS_VALUE_HANDLE_INVALID,
                argc,
                if argc == 0 {
                    std::ptr::null()
                } else {
                    raw_handles.as_ptr()
                },
                if want_ret { &mut out_h } else { std::ptr::null_mut() },
            );
            for h in &owned_handles[..n_owned] {
                (vt.value_release)(raw_ctx, *h);
            }

            if st == GjsStatus::Ok {
                let _ = ctx.drain_microtasks();
                if want_ret && out_h != GJS_VALUE_HANDLE_INVALID {
                    let jsobj_gt = gi_bridge_gtype_jsobject();
                    let expected_ret_gt = (*out_ret).gtype_val;
                    let kind = (vt.value_typeof)(raw_ctx, out_h);
                    if expected_ret_gt == jsobj_gt {
                        match kind {
                            GjsValueKind::Undefined | GjsValueKind::Null => {
                                (*out_ret).tag = GiBridgeValTag::Null;
                                (*out_ret).ptr_val = std::ptr::null_mut();
                                (vt.value_release)(raw_ctx, out_h);
                            }
                            GjsValueKind::Object | GjsValueKind::Function | GjsValueKind::Array => {
                                // Hand retained handle ownership to `emit` caller!
                                (*out_ret).tag = GiBridgeValTag::Pointer;
                                (*out_ret).ptr_val = (out_h as usize) as *mut c_void;
                                (*out_ret).gtype_val = jsobj_gt;
                            }
                            _ => {
                                let c_msg = CString::new("JSObject expected for signal return value")
                                    .unwrap_or_default();
                                gi_bridge_log_gjs_warning(c_msg.as_ptr());
                                (*out_ret).tag = GiBridgeValTag::Null;
                                (*out_ret).ptr_val = std::ptr::null_mut();
                                (vt.value_release)(raw_ctx, out_h);
                            }
                        }
                    } else {
                        if kind != GjsValueKind::Undefined {
                            if let Ok(rv) = ctx.wrap_retained(out_h) {
                                if let Ok((mut bv, keep)) = gi.js_to_bridge_val(&rv) {
                                    if bv.tag == GiBridgeValTag::String && !bv.str_val.is_null() {
                                        bv.str_val = gi_bridge_strdup(bv.str_val);
                                        bv.owned = true;
                                    }
                                    *out_ret = bv;
                                    drop(keep);
                                }
                            }
                        }
                        (vt.value_release)(raw_ctx, out_h);
                    }
                }
            } else if let Some(ex) = ctx.take_exception() {
                eprintln!("Gjs-GI signal callback error: {ex}");
            }
        }

        unsafe extern "C" fn sig_destroy(ud: *mut c_void) {
            if !ud.is_null() {
                drop(Box::from_raw(ud as *mut SignalCbState));
            }
        }

        let cb_raw = cb_fn.into_raw();
        let (wrapped_cb_handle, cached_null_h) = match self.ensure_weakref_helpers(ctx) {
            Ok((wrap_h, null_h)) => {
                let mut wcb_h = GJS_VALUE_HANDLE_INVALID;
                let args = [cb_raw, emitter_js.raw()];
                let st = unsafe {
                    (ctx.vt().value_call)(
                        ctx.raw(),
                        wrap_h,
                        GJS_VALUE_HANDLE_INVALID,
                        2,
                        args.as_ptr(),
                        &mut wcb_h,
                    )
                };
                if st == GjsStatus::Ok {
                    (wcb_h, null_h)
                } else {
                    (GJS_VALUE_HANDLE_INVALID, null_h)
                }
            }
            Err(_) => (GJS_VALUE_HANDLE_INVALID, GJS_VALUE_HANDLE_INVALID),
        };

        let state = Box::new(SignalCbState {
            ctx_weak: ctx.downgrade(),
            gi_weak: Rc::downgrade(&self.inner),
            cb_handle: cb_raw,
            wrapped_cb_handle,
            emitter_ptr: gobj,
            cached_null_h,
        });
        let raw_state = Box::into_raw(state) as *mut c_void;
        let c_sig = CString::new(signal_name).unwrap_or_default();
        let mut err: *mut c_char = std::ptr::null_mut();
        let id = unsafe {
            gi_bridge_signal_connect(
                gobj,
                c_sig.as_ptr(),
                after,
                sig_trampoline,
                raw_state,
                sig_destroy,
                &mut err,
            )
        };
        if id == 0 {
            unsafe { drop(Box::from_raw(raw_state as *mut SignalCbState)) };
            let msg = unsafe { take_c_err(err) };
            return Err(EngineError::Status(GjsStatus::ErrException, msg));
        }
        Ok(id)
    }

    fn bridge_val_to_js(&self, ctx: &EngineContext, v: &GiBridgeVal) -> EngineResult<JsValue> {
        match v.tag {
            GiBridgeValTag::Void => ctx.undefined(),
            GiBridgeValTag::Null => ctx.null(),
            GiBridgeValTag::Bool => ctx.make_bool(v.i64_val != 0),
            GiBridgeValTag::Int64 => {
                if v.i64_val >= i32::MIN as i64 && v.i64_val <= i32::MAX as i64 {
                    ctx.make_i32(v.i64_val as i32)
                } else {
                    ctx.make_f64(v.i64_val as f64)
                }
            }
            GiBridgeValTag::Uint64 => {
                if v.u64_val <= i32::MAX as u64 {
                    ctx.make_i32(v.u64_val as i32)
                } else {
                    ctx.make_f64(v.u64_val as f64)
                }
            }
            GiBridgeValTag::Double => ctx.make_f64(v.f64_val),
            GiBridgeValTag::GType => self.wrap_gtype(ctx, v.gtype_val),
            GiBridgeValTag::String => {
                if v.str_val.is_null() {
                    ctx.null()
                } else {
                    let s = unsafe { CStr::from_ptr(v.str_val).to_string_lossy() };
                    ctx.make_string(&s)
                }
            }
            GiBridgeValTag::GObject => {
                // Acquire a fresh ref for the JS wrapper; caller frees its own GiBridgeVal if owned.
                self.wrap_gobject_with_gtype(ctx, v.ptr_val, v.gtype_val, true)
            }
            GiBridgeValTag::Boxed => {
                let skey = if !v.str_val.is_null() {
                    Some(unsafe { CStr::from_ptr(v.str_val).to_string_lossy().into_owned() })
                } else {
                    None
                };
                let gtype_none = unsafe { gi_bridge_gtype_none() };
                let (ptr, owned) =
                    if v.gtype_val != 0 && v.gtype_val != gtype_none && !v.ptr_val.is_null() {
                        let copied = unsafe { gi_bridge_boxed_copy(v.gtype_val, v.ptr_val) };
                        (copied, true)
                    } else {
                        (v.ptr_val, false)
                    };
                self.wrap_boxed(ctx, v.gtype_val, skey.as_deref(), ptr, owned)
            }
            GiBridgeValTag::Strv => {
                if v.ptr_val.is_null() {
                    return ctx.make_array(0);
                }
                let mut items = Vec::new();
                let mut cur = v.ptr_val as *const *const c_char;
                unsafe {
                    while !(*cur).is_null() {
                        items.push(CStr::from_ptr(*cur).to_string_lossy().into_owned());
                        cur = cur.add(1);
                    }
                }
                let arr = ctx.make_array(items.len())?;
                for (i, s) in items.iter().enumerate() {
                    let sv = ctx.make_string(s)?;
                    arr.array_set(i, &sv)?;
                }
                Ok(arr)
            }
            GiBridgeValTag::Bytes => {
                let slice = if v.ptr_val.is_null() || v.len == 0 {
                    &[]
                } else {
                    unsafe { std::slice::from_raw_parts(v.ptr_val as *const u8, v.len) }
                };
                self.make_js_uint8_array(ctx, slice)
            }
            GiBridgeValTag::List => {
                let arr = ctx.make_array(v.len)?;
                if !v.ptr_val.is_null() && v.len > 0 {
                    let items = unsafe { std::slice::from_raw_parts(v.ptr_val as *const GiBridgeVal, v.len) };
                    for (i, item) in items.iter().enumerate() {
                        let jv = self.bridge_val_to_js(ctx, item)?;
                        arr.array_set(i, &jv)?;
                    }
                }
                Ok(arr)
            }
            GiBridgeValTag::Hash => {
                let obj = ctx.make_object()?;
                if !v.ptr_val.is_null() && v.len > 0 {
                    let pairs = unsafe { std::slice::from_raw_parts(v.ptr_val as *const GiBridgeVal, v.len * 2) };
                    for i in 0..v.len {
                        let k_js = self.bridge_val_to_js(ctx, &pairs[i * 2])?;
                        let v_js = self.bridge_val_to_js(ctx, &pairs[i * 2 + 1])?;
                        if let Ok(k_str) = k_js.to_js_string() {
                            let _ = obj.set_property(&k_str, &v_js);
                        }
                    }
                }
                Ok(obj)
            }
            GiBridgeValTag::PSpec => {
                if v.ptr_val.is_null() {
                    ctx.null()
                } else {
                    unsafe { gi_bridge_pspec_ref(v.ptr_val) };
                    self.wrap_raw_pspec(ctx, v.ptr_val)
                }
            }
            GiBridgeValTag::GError => {
                let domain = (v.u64_val >> 32) as u32;
                let code = (v.u64_val & 0xFFFF_FFFF) as u32 as i32;
                let msg = if v.str_val.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(v.str_val).to_string_lossy().into_owned() }
                };
                self.make_gerror_js(ctx, domain, code, &msg)
            }
            GiBridgeValTag::Pointer | GiBridgeValTag::AsyncCb | GiBridgeValTag::Callback => {
                if v.ptr_val.is_null() {
                    ctx.null()
                } else if v.tag == GiBridgeValTag::Pointer
                    && v.gtype_val == unsafe { gi_bridge_gtype_jsobject() }
                {
                    ctx.wrap_retained(v.ptr_val as usize as GjsValueHandle)
                } else {
                    ctx.make_f64((v.ptr_val as usize) as f64)
                }
            }
        }
    }

    fn js_to_bridge_val(&self, v: &JsValue) -> EngineResult<(GiBridgeVal, BridgeKeeper)> {
        let ctx = v.context();
        let mut bv = GiBridgeVal::default();
        match v.kind() {
            GjsValueKind::Undefined => {
                bv.tag = GiBridgeValTag::Void;
                Ok((bv, BridgeKeeper::None))
            }
            GjsValueKind::Invalid => {
                // JS BigInt values surface as GjsValueKind::Invalid in the C ABI v4 enum;
                // convert via to_js_string() to preserve full 64-bit signed & unsigned precision!
                if let Ok(s) = v.to_js_string() {
                    let trimmed = s.trim();
                    if let Ok(i) = trimmed.parse::<i64>() {
                        bv.tag = GiBridgeValTag::Int64;
                        bv.i64_val = i;
                        bv.len = 1;
                        return Ok((bv, BridgeKeeper::None));
                    }
                    if let Ok(u) = trimmed.parse::<u64>() {
                        bv.tag = GiBridgeValTag::Uint64;
                        bv.u64_val = u;
                        bv.len = 1;
                        return Ok((bv, BridgeKeeper::None));
                    }
                    if trimmed.starts_with('-')
                        && trimmed.len() > 1
                        && trimmed[1..].bytes().all(|b| b.is_ascii_digit())
                    {
                        bv.tag = GiBridgeValTag::Double;
                        bv.f64_val = -1e30;
                        bv.len = 1;
                        return Ok((bv, BridgeKeeper::None));
                    }
                    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                        bv.tag = GiBridgeValTag::Double;
                        bv.f64_val = 1e30;
                        bv.len = 1;
                        return Ok((bv, BridgeKeeper::None));
                    }
                }
                bv.tag = GiBridgeValTag::Void;
                Ok((bv, BridgeKeeper::None))
            }
            GjsValueKind::Null => {
                bv.tag = GiBridgeValTag::Null;
                Ok((bv, BridgeKeeper::None))
            }
            GjsValueKind::Bool => {
                bv.tag = GiBridgeValTag::Bool;
                bv.i64_val = if v.as_bool()? { 1 } else { 0 };
                Ok((bv, BridgeKeeper::None))
            }
            GjsValueKind::Int32 => {
                bv.tag = GiBridgeValTag::Int64;
                bv.i64_val = v.as_i32()? as i64;
                Ok((bv, BridgeKeeper::None))
            }
            GjsValueKind::Double => {
                bv.tag = GiBridgeValTag::Double;
                bv.f64_val = v.as_f64()?;
                Ok((bv, BridgeKeeper::None))
            }
            GjsValueKind::String => {
                let s = v.as_string()?;
                let len = s.len();
                let cs = CString::new(s).unwrap_or_default();
                bv.tag = GiBridgeValTag::String;
                bv.str_val = cs.as_ptr() as *mut c_char;
                bv.len = len;
                Ok((bv, BridgeKeeper::CStr(cs)))
            }
            GjsValueKind::Uint8Array => {
                let bytes = v.as_uint8_array()?;
                bv.tag = GiBridgeValTag::Bytes;
                bv.ptr_val = if bytes.is_empty() {
                    std::ptr::null_mut()
                } else {
                    bytes.as_ptr() as *mut c_void
                };
                bv.len = bytes.len();
                Ok((bv, BridgeKeeper::Bytes(bytes)))
            }
            GjsValueKind::Array => {
                let len = v.array_length()?;
                if len == 0 {
                    let ptrs: Vec<*const c_char> = vec![std::ptr::null()];
                    bv.tag = GiBridgeValTag::Strv;
                    bv.ptr_val = ptrs.as_ptr() as *mut c_void;
                    bv.len = 0;
                    return Ok((bv, BridgeKeeper::Strv(Vec::new(), ptrs)));
                }
                let first = v.array_get(0)?;
                if matches!(first.kind(), GjsValueKind::Int32 | GjsValueKind::Double) {
                    let mut bytes = Vec::with_capacity(len);
                    for i in 0..len {
                        let n = v.array_get(i)?.as_f64()? as u8;
                        bytes.push(n);
                    }
                    bv.tag = GiBridgeValTag::Bytes;
                    bv.ptr_val = bytes.as_ptr() as *mut c_void;
                    bv.len = bytes.len();
                    Ok((bv, BridgeKeeper::Bytes(bytes)))
                } else {
                    let mut cstrs = Vec::with_capacity(len);
                    for i in 0..len {
                        let s = v.array_get(i)?.to_js_string()?;
                        cstrs.push(CString::new(s).unwrap_or_default());
                    }
                    let mut ptrs: Vec<*const c_char> = cstrs.iter().map(|c| c.as_ptr()).collect();
                    ptrs.push(std::ptr::null());
                    bv.tag = GiBridgeValTag::Strv;
                    bv.ptr_val = ptrs.as_ptr() as *mut c_void;
                    bv.len = len;
                    Ok((bv, BridgeKeeper::Strv(cstrs, ptrs)))
                }
            }
            GjsValueKind::Object | GjsValueKind::Function | GjsValueKind::Error => {
                if let Ok(gt_ptr) = ctx.get_native_ptr(v, CLASS_TAG_GTYPE) {
                    bv.tag = GiBridgeValTag::GType;
                    bv.gtype_val = gt_ptr as usize as u64;
                    Ok((bv, BridgeKeeper::None))
                } else if let Ok(ptr) = ctx.get_native_ptr(v, CLASS_TAG_GOBJECT) {
                    let st = self.warn_if_disposed(ptr, "pass it to a function");
                    bv.tag = GiBridgeValTag::GObject;
                    bv.ptr_val = if st == DisposedState::Finalized {
                        std::ptr::null_mut()
                    } else {
                        ptr
                    };
                    bv.gtype_val = if st == DisposedState::Finalized {
                        0
                    } else {
                        unsafe { gi_bridge_gobject_get_type(ptr) }
                    };
                    Ok((bv, BridgeKeeper::None))
                } else if let Ok(ps_ptr) = ctx.get_native_ptr(v, CLASS_TAG_PSPEC) {
                    bv.tag = GiBridgeValTag::PSpec;
                    bv.ptr_val = ps_ptr;
                    Ok((bv, BridgeKeeper::None))
                } else if let Ok(expr_ptr) = ctx.get_native_ptr(v, CLASS_TAG_EXPRESSION) {
                    bv.tag = GiBridgeValTag::Pointer;
                    bv.ptr_val = expr_ptr;
                    Ok((bv, BridgeKeeper::None))
                } else if let Ok(hp) = ctx.get_native_ptr(v, CLASS_TAG_BOXED) {
                    let holder = unsafe { &*(hp as *const BoxedHolder) };
                    bv.tag = GiBridgeValTag::Boxed;
                    bv.ptr_val = holder.ptr;
                    bv.gtype_val = holder.gtype;
                    Ok((bv, BridgeKeeper::None))
                } else if v.has_property("byteLength").unwrap_or(false) {
                    // TypedArray / Uint8Array
                    let bytes = read_js_bytes(v)?;
                    bv.tag = GiBridgeValTag::Bytes;
                    bv.ptr_val = if bytes.is_empty() {
                        std::ptr::null_mut()
                    } else {
                        bytes.as_ptr() as *mut c_void
                    };
                    bv.len = bytes.len();
                    Ok((bv, BridgeKeeper::Bytes(bytes)))
                } else if v
                    .get_property("__gjs_is_gerror")
                    .ok()
                    .and_then(|b| b.as_bool().ok())
                    == Some(true)
                {
                    let domain = v
                        .get_property("domain")
                        .ok()
                        .and_then(|d| d.as_f64().ok())
                        .unwrap_or(0.0) as u32;
                    let code = v
                        .get_property("code")
                        .ok()
                        .and_then(|c| c.as_f64().ok())
                        .unwrap_or(0.0) as i32;
                    let msg = v
                        .get_property("message")
                        .ok()
                        .and_then(|m| m.to_js_string().ok())
                        .unwrap_or_default();
                    let len = msg.len();
                    let cs = CString::new(msg).unwrap_or_default();
                    bv.tag = GiBridgeValTag::GError;
                    bv.u64_val = ((domain as u64) << 32) | ((code as u32) as u64);
                    bv.str_val = cs.as_ptr() as *mut c_char;
                    bv.len = len;
                    Ok((bv, BridgeKeeper::CStr(cs)))
                } else if let Ok(gt) = v.get_property("$gtype") {
                    if let Some(gt_u64) = extract_gtype_from_js(&gt) {
                        bv.tag = GiBridgeValTag::GType;
                        bv.gtype_val = gt_u64;
                        Ok((bv, BridgeKeeper::None))
                    } else if v.kind() == GjsValueKind::Function {
                        if let Ok(name) = v.get_property("name").and_then(|nv| nv.to_js_string()) {
                            let mapped = unsafe {
                                match name.as_str() {
                                    "String" => gi_bridge_gtype_string(),
                                    "Number" => gi_bridge_gtype_double(),
                                    "Boolean" => gi_bridge_gtype_boolean(),
                                    "Object" => gi_bridge_gtype_boxed(),
                                    _ => 0,
                                }
                            };
                            if mapped != 0 {
                                bv.tag = GiBridgeValTag::GType;
                                bv.gtype_val = mapped;
                                return Ok((bv, BridgeKeeper::None));
                            }
                        }
                        bv.tag = GiBridgeValTag::Null;
                        Ok((bv, BridgeKeeper::None))
                    } else {
                        bv.tag = GiBridgeValTag::Null;
                        Ok((bv, BridgeKeeper::None))
                    }
                } else {
                    bv.tag = GiBridgeValTag::Null;
                    Ok((bv, BridgeKeeper::None))
                }
            }
            _ => {
                bv.tag = GiBridgeValTag::Null;
                Ok((bv, BridgeKeeper::None))
            }
        }
    }
    fn build_enum_object(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        name: &str,
        gtype: u64,
    ) -> EngineResult<JsValue> {
        let c_ns = CString::new(namespace).unwrap_or_default();
        let c_name = CString::new(name).unwrap_or_default();
        let err_quark = unsafe { gi_bridge_enum_error_quark(c_ns.as_ptr(), c_name.as_ptr()) };

        let obj = if err_quark != 0 {
            let glib_err = self.ensure_glib_error_ctor(ctx)?;
            let make_err_enum = ctx.eval_script(
                r#"(function(GError, fullName, quark) {
                    class ErrorEnum extends GError {
                        constructor(props) {
                            const code = props && typeof props === 'object' ? (props.code ?? 0) : 0;
                            const message = props && typeof props === 'object' ? (props.message ?? '') : '';
                            super(quark, code, message);
                            this.name = fullName;
                        }
                        static quark() {
                            return quark;
                        }
                        static valueOf() {
                            return quark;
                        }
                        static [Symbol.hasInstance](inst) {
                            return (inst instanceof GError) && inst.domain === quark;
                        }
                    }
                    Object.defineProperty(ErrorEnum, 'name', { value: fullName, configurable: true });
                    return ErrorEnum;
                })"#,
                "<gjs-error-enum>",
            )?;
            let full_name = format!("{namespace}.{name}");
            let ctor = ctx.call(
                &make_err_enum,
                None,
                &[&glib_err, &ctx.make_string(&full_name)?, &ctx.make_f64(err_quark as f64)?],
            )?;
            self.inner
                .borrow_mut()
                .error_domain_ctors
                .insert(err_quark, ctor.clone().into_raw());
            ctor
        } else {
            ctx.make_object()?
        };

        let mut members: Vec<(String, i64)> = Vec::new();
        unsafe extern "C" fn visit_e(member: *const c_char, val: i64, ud: *mut c_void) {
            let vec = &mut *(ud as *mut Vec<(String, i64)>);
            if !member.is_null() {
                vec.push((CStr::from_ptr(member).to_string_lossy().into_owned(), val));
            }
        }
        unsafe {
            gi_bridge_enum_values(
                c_ns.as_ptr(),
                c_name.as_ptr(),
                visit_e,
                (&mut members as *mut Vec<_>) as *mut c_void,
            );
        }
        for (k, v) in members {
            let jv = if v >= i32::MIN as i64 && v <= i32::MAX as i64 {
                ctx.make_i32(v as i32)?
            } else {
                ctx.make_f64(v as f64)?
            };
            let _ = obj.set_property(&k, &jv);
        }
        let gtype_none = unsafe { gi_bridge_gtype_none() };
        if gtype != 0 && gtype != gtype_none {
            let _ = obj.set_property("$gtype", &self.wrap_gtype(ctx, gtype)?);
        }
        // Attach static methods defined on GI enum/flags types (e.g. Regress.FooEnumType.method)
        let mut enum_methods: Vec<String> = Vec::new();
        unsafe extern "C" fn visit_em(
            mname: *const c_char,
            _is_method: bool,
            _is_ctor: bool,
            ud: *mut c_void,
        ) {
            let vec = &mut *(ud as *mut Vec<String>);
            if !mname.is_null() {
                vec.push(CStr::from_ptr(mname).to_string_lossy().into_owned());
            }
        }
        unsafe {
            gi_bridge_enum_list_methods(
                c_ns.as_ptr(),
                c_name.as_ptr(),
                visit_em,
                (&mut enum_methods as *mut Vec<String>) as *mut c_void,
            );
        }
        for mname in enum_methods {
            if let Ok(fn_val) = self.make_gi_function(ctx, namespace, Some(name), &mname, false, false) {
                let _ = obj.set_property(&mname, &fn_val);
            }
        }
        Ok(obj)
    }
}

fn read_js_bytes(v: &JsValue) -> EngineResult<Vec<u8>> {
    match v.kind() {
        GjsValueKind::Uint8Array => v.as_uint8_array(),
        GjsValueKind::String => Ok(v.as_string()?.into_bytes()),
        GjsValueKind::Array => {
            let len = v.array_length()?;
            let mut out = Vec::with_capacity(len);
            for i in 0..len {
                out.push(v.array_get(i)?.as_f64()? as u8);
            }
            Ok(out)
        }
        GjsValueKind::Object => {
            let len = if let Ok(bl) = v.get_property("byteLength") {
                if let Ok(n) = bl.as_f64() {
                    n as usize
                } else {
                    v.get_property("length")?.as_f64()? as usize
                }
            } else {
                v.get_property("length")?.as_f64()? as usize
            };
            let mut out = Vec::with_capacity(len);
            for i in 0..len {
                let elem = v.get_property(&i.to_string())?;
                out.push(elem.as_f64()? as u8);
            }
            Ok(out)
        }
        GjsValueKind::Null | GjsValueKind::Undefined => Ok(Vec::new()),
        _ => Err(EngineError::Status(
            GjsStatus::ErrType,
            "expected Array, Uint8Array, or string of bytes".into(),
        )),
    }
}

fn extract_gtype_from_js(v: &JsValue) -> Option<u64> {
    let ctx = v.context();
    if let Ok(gt_ptr) = ctx.get_native_ptr(v, CLASS_TAG_GTYPE) {
        let gt = gt_ptr as usize as u64;
        if gt > 0 {
            return Some(gt);
        }
    }
    if let Ok(gt) = v.get_property("$gtype") {
        if let Ok(gt_ptr) = ctx.get_native_ptr(&gt, CLASS_TAG_GTYPE) {
            let n = gt_ptr as usize as u64;
            if n > 0 {
                return Some(n);
            }
        }
        if let Ok(f) = gt.as_f64() {
            if f > 0.0 {
                return Some(f as u64);
            }
        }
    }
    v.as_f64().ok().filter(|&f| f > 0.0).map(|f| f as u64)
}

fn make_pspec_descriptor(
    gi: &GiContextState,
    inv: &gjs_engine_abi::CallbackInvocation<'_>,
    value_gtype: u64,
) -> EngineResult<JsValue> {
    let obj = inv.ctx.make_object()?;
    if inv.args.len() >= 7 {
        obj.set_property("name", &inv.args[0])?;
        obj.set_property("nick", &inv.args[1])?;
        obj.set_property("_nick", &inv.args[1])?;
        obj.set_property("blurb", &inv.args[2])?;
        obj.set_property("_blurb", &inv.args[2])?;
        obj.set_property("flags", &inv.args[3])?;
        obj.set_property("min", &inv.args[4])?;
        obj.set_property("max", &inv.args[5])?;
        obj.set_property("default_value", &inv.args[6])?;
    }
    obj.set_property("value_type", &gi.wrap_gtype(inv.ctx, value_gtype)?)?;
    Ok(obj)
}

fn normalize_callable_stateless(ctx: &EngineContext, val: &JsValue) -> EngineResult<Option<JsValue>> {
    if val.kind() == GjsValueKind::Function {
        return Ok(Some(val.clone()));
    }
    if val.kind() != GjsValueKind::Object {
        return Ok(None);
    }
    let wrap_fn = ctx.eval_script(
        r#"(function(fn) {
            if (typeof fn !== 'function') return null;
            return function(...args) { return fn.apply(this, args); };
        })"#,
        "<gjs-callable-wrap-stateless>",
    )?;
    let res = ctx.call(&wrap_fn, None, &[val])?;
    if res.kind() == GjsValueKind::Function {
        Ok(Some(res))
    } else {
        Ok(None)
    }
}

/* ---------------- GLib Timer / Idle JS Callback Scheduling ---------------- */

struct SourceCbState {
    ctx_weak: WeakEngineContext,
    cb_handle: GjsValueHandle,
}

impl Drop for SourceCbState {
    fn drop(&mut self) {
        if let Some(ctx) = self.ctx_weak.upgrade() {
            unsafe {
                (ctx.vt().value_release)(ctx.raw(), self.cb_handle);
            }
        }
    }
}

unsafe extern "C" fn source_cb_trampoline(ud: *mut c_void) -> bool {
    let state = &*(ud as *const SourceCbState);
    let Some(ctx) = state.ctx_weak.upgrade() else {
        return false;
    };
    // Drain pending JS Promise microtasks BEFORE firing any GLib macrotask source
    // (matches GNOME GJS microtask checkpoint ordering across all GSource priorities).
    let _ = ctx.drain_microtasks();
    let Ok(cb_fn) = ctx.wrap_retained(state.cb_handle) else {
        return false;
    };
    match ctx.call(&cb_fn, None, &[]) {
        Ok(rv) => {
            let _ = ctx.drain_microtasks();
            if rv.is_null_or_undefined() {
                false
            } else {
                rv.as_bool().unwrap_or(false)
            }
        }
        Err(e) => {
            eprintln!("Gjs-GI GLib source callback error: {e}");
            false
        }
    }
}

unsafe extern "C" fn source_cb_destroy(ud: *mut c_void) {
    if !ud.is_null() {
        drop(Box::from_raw(ud as *mut SourceCbState));
    }
}

pub fn schedule_timeout_js(
    ctx: &EngineContext,
    priority: i32,
    interval_ms: u32,
    cb_fn: JsValue,
) -> EngineResult<u32> {
    let Some(cb_fn) = normalize_callable_stateless(ctx, &cb_fn)? else {
        return Err(EngineError::Status(
            GjsStatus::ErrType,
            "timer callback must be a function".into(),
        ));
    };
    let state = Box::into_raw(Box::new(SourceCbState {
        ctx_weak: ctx.downgrade(),
        cb_handle: cb_fn.into_raw(),
    })) as *mut c_void;
    Ok(unsafe {
        gi_bridge_timeout_add(
            priority,
            interval_ms,
            source_cb_trampoline,
            state,
            source_cb_destroy,
        )
    })
}

pub fn schedule_timeout_seconds_js(
    ctx: &EngineContext,
    priority: i32,
    interval_sec: u32,
    cb_fn: JsValue,
) -> EngineResult<u32> {
    let Some(cb_fn) = normalize_callable_stateless(ctx, &cb_fn)? else {
        return Err(EngineError::Status(
            GjsStatus::ErrType,
            "timer callback must be a function".into(),
        ));
    };
    let state = Box::into_raw(Box::new(SourceCbState {
        ctx_weak: ctx.downgrade(),
        cb_handle: cb_fn.into_raw(),
    })) as *mut c_void;
    Ok(unsafe {
        gi_bridge_timeout_add_seconds(
            priority,
            interval_sec,
            source_cb_trampoline,
            state,
            source_cb_destroy,
        )
    })
}

pub fn schedule_idle_js(
    ctx: &EngineContext,
    priority: i32,
    cb_fn: JsValue,
) -> EngineResult<u32> {
    let Some(cb_fn) = normalize_callable_stateless(ctx, &cb_fn)? else {
        return Err(EngineError::Status(
            GjsStatus::ErrType,
            "idle callback must be a function".into(),
        ));
    };
    let state = Box::into_raw(Box::new(SourceCbState {
        ctx_weak: ctx.downgrade(),
        cb_handle: cb_fn.into_raw(),
    })) as *mut c_void;
    Ok(unsafe { gi_bridge_idle_add(priority, source_cb_trampoline, state, source_cb_destroy) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gjs_engine_abi::{AdapterLibrary, EngineRuntime};
    use std::path::PathBuf;

    fn adapter_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../build/adapters")
            .join(name)
    }

    fn run_gi_integration_suite(so_name: &str, suffix: &str) {
        let lib = AdapterLibrary::load(adapter_path(so_name)).unwrap();
        let rt = EngineRuntime::new(lib, 0, true).unwrap();
        let ctx = rt.create_context().unwrap();
        let gi = GiContextState::new();

        let glib = gi.load_namespace(&ctx, "GLib", Some("2.0")).unwrap();
        let gobj = gi.load_namespace(&ctx, "GObject", Some("2.0")).unwrap();
        let gio = gi.load_namespace(&ctx, "Gio", Some("2.0")).unwrap();
        let glob = ctx.global().unwrap();
        glob.set_property("GLib", &glib).unwrap();
        glob.set_property("GObject", &gobj).unwrap();
        glob.set_property("Gio", &gio).unwrap();

        // 1. GLib constants, MainLoop, timeout_add, idle_add, Promise microtask draining
        let script = r#"
            const log = [];
            if (GLib.MAJOR_VERSION < 2) throw new Error('bad GLib version');
            const loop = new GLib.MainLoop(null, false);
            GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
                log.push('idle');
                Promise.resolve().then(() => log.push('microtask'));
                return GLib.SOURCE_REMOVE;
            });
            GLib.timeout_add(GLib.PRIORITY_DEFAULT, 10, () => {
                log.push('timer');
                loop.quit();
                return GLib.SOURCE_REMOVE;
            });
            loop.run();
            log.join(',');
        "#;
        let out = ctx.eval_script(script, "glib_loop.js").unwrap();
        assert_eq!(out.as_string().unwrap(), "idle,microtask,timer");

        // 2. Gio.SimpleAction properties + notify::enabled + instanceof prototype chain + signal_handler_is_connected
        let prop_script = r#"
            const events = [];
            const act = new Gio.SimpleAction({ name: 'save', enabled: true });
            if (!(act instanceof Gio.SimpleAction)) throw new Error('not SimpleAction');
            if (!(act instanceof GObject.Object)) throw new Error('not GObject.Object');
            if (!(act instanceof Gio.Action)) throw new Error('not Gio.Action');
            if (act.name !== 'save' || act.enabled !== true) throw new Error('init props failed');
            const hid = act.connect('notify::enabled', () => {
                events.push('enabled=' + act.enabled);
            });
            if (!GObject.signal_handler_is_connected(act, hid)) throw new Error('expected connected');
            act.enabled = false;
            act.disconnect(hid);
            if (GObject.signal_handler_is_connected(act, hid)) throw new Error('expected disconnected');
            act.enabled = true;
            events.join(',');
        "#;
        let out2 = ctx.eval_script(prop_script, "gobject_props.js").unwrap();
        assert_eq!(out2.as_string().unwrap(), "enabled=false");

        // 3. Full GLib.Variant + stateful Gio.SimpleAction + change-state signal
        let variant_script = r#"
            const vs = new GLib.Variant('s', 'hello');
            const vb = new GLib.Variant('b', true);
            const vi = new GLib.Variant('i', -42);
            const vu = new GLib.Variant('u', 42);
            const vx = new GLib.Variant('x', 123456);
            const vt = new GLib.Variant('t', 654321);
            const vd = new GLib.Variant('d', 3.5);
            const vas = new GLib.Variant('as', ['a', 'b', 'c']);
            const vass = new GLib.Variant('a{ss}', { k1: 'v1', k2: 'v2' });
            const vasv = new GLib.Variant('a{sv}', {
                msg: new GLib.Variant('s', 'hi'),
                num: new GLib.Variant('i', 99),
            });
            const vtup = new GLib.Variant('(si)', ['pair', 7]);
            const vnest = new GLib.Variant('v', new GLib.Variant('s', 'wrapped'));

            if (vs.unpack() !== 'hello' || vs.get_type_string() !== 's') throw new Error('s failed');
            if (vb.unpack() !== true) throw new Error('b failed');
            if (vi.unpack() !== -42 || vu.unpack() !== 42) throw new Error('i/u failed');
            if (vx.unpack() !== 123456 || vt.unpack() !== 654321) throw new Error('x/t failed');
            if (vd.unpack() !== 3.5) throw new Error('d failed');
            if (vas.deepUnpack().join(',') !== 'a,b,c') throw new Error('as failed');
            if (vass.deepUnpack().k2 !== 'v2') throw new Error('a{ss} failed');
            if (!(vasv.deepUnpack().msg instanceof GLib.Variant)) throw new Error('a{sv} deepUnpack must preserve Variant');
            if (vasv.deepUnpack().msg.unpack() !== 'hi') throw new Error('a{sv} deepUnpack inner failed');
            const rec = vasv.recursiveUnpack();
            if (rec.msg !== 'hi' || rec.num !== 99) throw new Error('a{sv} recursiveUnpack failed');
            if (vtup.deepUnpack()[0] !== 'pair' || vtup.deepUnpack()[1] !== 7) throw new Error('(si) failed');
            if (!(vnest.unpack() instanceof GLib.Variant)) throw new Error('v unpack failed');
            if (vnest.recursiveUnpack() !== 'wrapped') throw new Error('v recursiveUnpack failed');
            if (!vs.equal(GLib.Variant.new_string('hello'))) throw new Error('equal/new_string failed');
            if (GLib.Variant.new_boolean(false).unpack() !== false) throw new Error('new_boolean failed');
            if (GLib.Variant.new_int32(-5).unpack() !== -5) throw new Error('new_int32 failed');
            if (GLib.Variant.new_uint32(5).unpack() !== 5) throw new Error('new_uint32 failed');
            if (GLib.Variant.new_double(2.25).unpack() !== 2.25) throw new Error('new_double failed');
            if (GLib.Variant.new_strv(['x', 'y']).deepUnpack().join(':') !== 'x:y') throw new Error('new_strv failed');
            if (GLib.Variant.new_variant(vs).recursiveUnpack() !== 'hello') throw new Error('new_variant failed');

            // Stateful Gio.SimpleAction.new_stateful + change-state signal
            const sact = Gio.SimpleAction.new_stateful(
                'theme',
                new GLib.VariantType('s'),
                new GLib.Variant('s', 'light')
            );
            if (sact.state.unpack() !== 'light') throw new Error('initial state failed');
            let seenState = '';
            sact.connect('change-state', (a, val) => {
                seenState = val.unpack();
                a.set_state(val);
            });
            sact.change_state(new GLib.Variant('s', 'dark'));
            if (seenState !== 'dark' || sact.state.unpack() !== 'dark') throw new Error('change-state failed');

            // Also test constructor bag with state Variant
            const sact2 = new Gio.SimpleAction({ name: 'mode', state: new GLib.Variant('i', 3) });
            if (sact2.state.unpack() !== 3) throw new Error('ctor bag state failed');
            'variant-ok';
        "#;
        let out_v = ctx.eval_script(variant_script, "glib_variant.js").unwrap();
        assert_eq!(out_v.as_string().unwrap(), "variant-ok");

        // 4. GLib.Bytes + GIO Async (callback & Gio._promisify)
        let async_script = r#"
            const b = new GLib.Bytes([72, 101, 108, 108, 111]);
            if (b.get_size() !== 5) throw new Error('bytes size mismatch');
            const arr = b.toArray();
            if (!(arr instanceof Uint8Array) || arr.length !== 5 || arr[0] !== 72 || arr[4] !== 111) {
                throw new Error('bytes toArray mismatch');
            }
            const data = b.get_data();
            if (data.length !== 5 || data[1] !== 101) throw new Error('bytes get_data mismatch');

            // Raw callback GIO async
            const aloop = new GLib.MainLoop(null, false);
            const f = Gio.File.new_for_path('/etc/hostname');
            if (!(f instanceof Gio.File)) throw new Error('file not instanceof Gio.File');
            let cbResult = '';
            f.load_contents_async(null, (source, res) => {
                const [ok, contents, etag] = source.load_contents_finish(res);
                if (ok !== true || !(contents instanceof Uint8Array) || contents.length === 0) {
                    throw new Error('raw load_contents_finish bad result');
                }
                cbResult = 'raw:' + contents.length + ':' + typeof etag;
                aloop.quit();
            });
            aloop.run();
            if (!cbResult.startsWith('raw:')) throw new Error('raw async did not fire');

            // Promisified GIO async + error rejection
            Gio._promisify(Gio.File.prototype, 'load_contents_async', 'load_contents_finish');
            let promResult = '';
            let errCaught = false;
            const aloop2 = new GLib.MainLoop(null, false);
            (async () => {
                const [contents, etag] = await f.load_contents_async(null);
                if (!(contents instanceof Uint8Array) || contents.length === 0) {
                    throw new Error('promisified contents invalid');
                }
                promResult = 'prom:' + contents.length + ':' + typeof etag;
                const missing = Gio.File.new_for_path('/nonexistent_gjs_v8_probe_file_12345');
                try {
                    await missing.load_contents_async(null);
                } catch (e) {
                    errCaught = true;
                }
                aloop2.quit();
            })();
            aloop2.run();
            if (!promResult.startsWith('prom:') || !errCaught) {
                throw new Error('promisify failed: ' + promResult + ' err=' + errCaught);
            }
            'async-ok';
        "#;
        let out_a = ctx.eval_script(async_script, "gio_async.js").unwrap();
        assert_eq!(out_a.as_string().unwrap(), "async-ok");

        // 5. GObject.registerClass: Implements, ParamSpec.{jsobject,enum,flags}, CONSTRUCT/CONSTRUCT_ONLY, Signals
        let sub_script = format!(
            r#"
            const MyCounter = GObject.registerClass({{
                GTypeName: 'GjsV8TestCounter_{suffix}',
                Implements: [Gio.ListModel],
                Properties: {{
                    'count': GObject.ParamSpec.int('count', 'Count', 'Counter',
                        GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT, 0, 100, 5),
                    'fixed-id': GObject.ParamSpec.int('fixed-id', 'Fixed ID', 'Construct-only ID',
                        GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT_ONLY, 0, 1000, 1),
                    'payload': GObject.ParamSpec.jsobject('payload', 'Payload', 'JS object',
                        GObject.ParamFlags.READWRITE),
                    'app-flags': GObject.ParamSpec.flags('app-flags', 'Flags', 'App flags',
                        GObject.ParamFlags.READWRITE, Gio.ApplicationFlags, 0),
                    'bus-type': GObject.ParamSpec.enum('bus-type', 'Bus', 'Bus type',
                        GObject.ParamFlags.READWRITE, Gio.BusType, Gio.BusType.SESSION),
                }},
                Signals: {{
                    'bumped': {{ param_types: [GObject.TYPE_INT] }},
                }},
            }}, class MyCounter extends GObject.Object {{
                bump(delta) {{
                    this.count = this.count + delta;
                    this.emit('bumped', this.count);
                }}
            }});
            const c = new MyCounter({{ count: 10, fixed_id: 77, payload: {{ tag: 'init' }} }});
            if (!(c instanceof MyCounter)) throw new Error('not MyCounter');
            if (!(c instanceof GObject.Object)) throw new Error('not GObject.Object');
            if (!(c instanceof Gio.ListModel)) throw new Error('Implements Gio.ListModel failed');
            if (c.fixedId !== 77) throw new Error('CONSTRUCT_ONLY init failed');
            c.fixedId = 999; // non-strict ignored; construct-only has no setter
            if (c.fixedId !== 77) throw new Error('CONSTRUCT_ONLY should remain 77');
            if (c.payload.tag !== 'init') throw new Error('jsobject init failed');
            let payloadNotified = false;
            c.connect('notify::payload', () => {{ payloadNotified = true; }});
            c.payload = {{ tag: 'updated', n: 42 }};
            if (!payloadNotified || c.payload.n !== 42) throw new Error('jsobject notify/set failed');
            c.appFlags = Gio.ApplicationFlags.NON_UNIQUE;
            if (c.appFlags !== Gio.ApplicationFlags.NON_UNIQUE) throw new Error('flags prop failed');
            c.busType = Gio.BusType.SYSTEM;
            if (c.busType !== Gio.BusType.SYSTEM) throw new Error('enum prop failed');
            let seen = 0;
            c.connect('bumped', (_obj, val) => {{ seen = val; }});
            c.bump(7);
            c.count * 1000 + seen;
            "#
        );
        let out3 = ctx.eval_script(&sub_script, "gobject_subclass.js").unwrap();
        assert_eq!(out3.as_i32().unwrap(), 17017);

        // 6. Gio.Application (activate, hold, release, run([]))
        let app_script = format!(
            r#"
            const app = new Gio.Application({{
                application_id: 'org.gjs.TestApp{suffix}',
                flags: Gio.ApplicationFlags.NON_UNIQUE,
            }});
            let activated = false;
            app.connect('activate', () => {{
                activated = true;
                app.hold();
                GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {{
                    app.release();
                    return GLib.SOURCE_REMOVE;
                }});
            }});
            const rc = app.run([]);
            if (rc !== 0 || !activated) throw new Error('Gio.Application failed rc=' + rc);
            'app-ok';
            "#
        );
        let out_app = ctx.eval_script(&app_script, "gio_app.js").unwrap();
        assert_eq!(out_app.as_string().unwrap(), "app-ok");

        // 7. M8 Modern GObject helpers: bind_property (SYNC_CREATE | BIDIRECTIONAL + unbind),
        //    connectObject / disconnectObject, and _init / super._init subclassing
        let m8_gobj_script = format!(
            r#"
            (() => {{
                const Bindable = GObject.registerClass({{
                    GTypeName: 'GjsV8Bindable_{suffix}',
                    Properties: {{
                        'value': GObject.ParamSpec.int('value', 'Value', 'Int value',
                            GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT, 0, 1000, 10),
                        'text': GObject.ParamSpec.string('text', 'Text', 'String text',
                            GObject.ParamFlags.READWRITE, ''),
                    }},
                    Signals: {{
                        'ping': {{ param_types: [GObject.TYPE_INT] }},
                    }},
                }}, class Bindable extends GObject.Object {{
                    _init(params = {{}}) {{
                        super._init(params);
                        this.inited = true;
                    }}
                }});
                const objA = new Bindable({{ value: 42, text: 'hello' }});
                const objB = new Bindable({{ value: 0, text: '' }});
                if (!objA.inited || objA.value !== 42 || objA.text !== 'hello') throw new Error('_init failed');
                const binding = objA.bind_property(
                    'value',
                    objB,
                    'value',
                    GObject.BindingFlags.SYNC_CREATE | GObject.BindingFlags.BIDIRECTIONAL
                );
                if (!(binding instanceof GObject.Binding)) throw new Error('expected GObject.Binding');
                if (objB.value !== 42) throw new Error('SYNC_CREATE failed: ' + objB.value);
                objA.value = 100;
                if (objB.value !== 100) throw new Error('forward bind failed: ' + objB.value);
                objB.value = 250;
                if (objA.value !== 250) throw new Error('bidirectional bind failed: ' + objA.value);
                binding.unbind();
                objA.value = 300;
                if (objB.value !== 250) throw new Error('unbind failed: ' + objB.value);

                // connectObject / disconnectObject
                const owner = {{ tag: 'owner' }};
                const clog = [];
                objA.connectObject(
                    'ping', (_obj, n) => clog.push('p:' + n),
                    'notify::text', () => clog.push('t:' + objA.text),
                    owner
                );
                objA.emit('ping', 7);
                objA.text = 'world';
                objA.disconnectObject(owner);
                objA.emit('ping', 8);
                objA.text = 'ignored';
                if (clog.join(',') !== 'p:7,t:world') throw new Error('connectObject log: ' + clog.join(','));
                return 'm8-gobj-ok';
            }})();
            "#
        );
        let out_m8_gobj = ctx.eval_script(&m8_gobj_script, "m8_gobj.js").unwrap();
        assert_eq!(out_m8_gobj.as_string().unwrap(), "m8-gobj-ok");

        // 8. Headless Gtk 4.0 namespace loading + live GTK 4 widgets when display is available
        let gtk = gi.load_namespace(&ctx, "Gtk", Some("4.0")).unwrap();
        glob.set_property("Gtk", &gtk).unwrap();
        let gtk_script = r#"
            if (Gtk.MAJOR_VERSION !== 4) throw new Error('expected Gtk 4, got ' + Gtk.MAJOR_VERSION);
            if (!Gtk.Widget.$gtype || Gtk.Widget.$gtype.name !== 'GtkWidget') {
                throw new Error('Gtk.Widget.$gtype invalid: ' + Gtk.Widget.$gtype);
            }
            if (Gtk.Widget.$gtype.toString() !== "[object GType for 'GtkWidget']") {
                throw new Error('Gtk.Widget.$gtype.toString() invalid');
            }
            'gtk4-ok';
        "#;
        let out_gtk = ctx.eval_script(gtk_script, "gtk4_headless.js").unwrap();
        assert_eq!(out_gtk.as_string().unwrap(), "gtk4-ok");

        if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
            let live_gtk_script = format!(
                r#"
                (() => {{
                    Gtk.init();
                    const box = new Gtk.Box({{ orientation: Gtk.Orientation.VERTICAL, spacing: 6 }});
                    const label = new Gtk.Label({{ label: 'initial' }});
                    const btn = new Gtk.Button({{ label: 'Click' }});
                    box.append(label);
                    box.append(btn);
                    if (box.get_first_child() === null || box.get_last_child() === null) {{
                        throw new Error('box children missing');
                    }}
                    if (label.get_next_sibling() === null || btn.get_parent() === null) {{
                        throw new Error('widget tree navigation failed');
                    }}
                    const iterChildren = [...box];
                    if (iterChildren.length !== 2) throw new Error('Symbol.iterator expected 2 children');

                    let clicks = 0;
                    btn.connect('clicked', () => {{
                        clicks++;
                        label.set_label('clicked:' + clicks);
                    }});
                    btn.emit('clicked');
                    btn.activate();
                    if (clicks < 1 || label.get_label() !== 'clicked:' + clicks) {{
                        throw new Error('button click failed: ' + clicks + ' ' + label.get_label());
                    }}

                    // GObject.registerClass subclassing Gtk.Box with super._init AND constructor
                    const CustomBoxInit = GObject.registerClass({{
                        GTypeName: 'GjsV8CustomBoxInit_{suffix}',
                    }}, class CustomBoxInit extends Gtk.Box {{
                        _init(params = {{}}) {{
                            super._init({{ orientation: Gtk.Orientation.VERTICAL, spacing: 4, ...params }});
                            this._lbl = new Gtk.Label({{ label: 'from-init' }});
                            this.append(this._lbl);
                        }}
                    }});
                    const cb1 = new CustomBoxInit({{ spacing: 10 }});
                    if (!(cb1 instanceof CustomBoxInit) || !(cb1 instanceof Gtk.Box) || !(cb1 instanceof Gtk.Widget)) {{
                        throw new Error('CustomBoxInit instanceof failed');
                    }}
                    if (cb1.spacing !== 10 || cb1.get_first_child().get_label() !== 'from-init') {{
                        throw new Error('CustomBoxInit props/child failed');
                    }}

                    const CustomBoxCtor = GObject.registerClass({{
                        GTypeName: 'GjsV8CustomBoxCtor_{suffix}',
                    }}, class CustomBoxCtor extends Gtk.Box {{
                        constructor(params = {{}}) {{
                            super({{ orientation: Gtk.Orientation.HORIZONTAL, spacing: 12, ...params }});
                            this.append(new Gtk.Label({{ label: 'from-ctor' }}));
                        }}
                    }});
                    const cb2 = new CustomBoxCtor();
                    if (cb2.spacing !== 12 || cb2.get_first_child().get_label() !== 'from-ctor') {{
                        throw new Error('CustomBoxCtor failed');
                    }}

                    // Gtk.Template + Children + InternalChildren + CssName + Gtk.ClosureExpression
                    const TmplBox = GObject.registerClass({{
                        GTypeName: 'GjsV8TmplBox_{suffix}',
                        CssName: 'gjs-v8-tmpl-box',
                        Template: `<?xml version="1.0" encoding="UTF-8"?>
                            <interface>
                                <template class="GjsV8TmplBox_{suffix}" parent="GtkBox">
                                    <child>
                                        <object class="GtkLabel" id="pub-label">
                                            <property name="label">hello-tmpl</property>
                                        </object>
                                    </child>
                                    <child>
                                        <object class="GtkDropDown" id="priv_dropdown"/>
                                    </child>
                                </template>
                            </interface>`,
                        Children: ['pub-label'],
                        InternalChildren: ['priv_dropdown'],
                    }}, class TmplBox extends Gtk.Box {{}});
                    const tb = new TmplBox();
                    if (!tb.pub_label || tb.pub_label.get_label() !== 'hello-tmpl') {{
                        throw new Error('Template Children binding failed');
                    }}
                    if (!tb._priv_dropdown || !(tb._priv_dropdown instanceof Gtk.DropDown)) {{
                        throw new Error('Template InternalChildren binding failed');
                    }}
                    const expr = new Gtk.ClosureExpression(
                        GObject.TYPE_STRING,
                        (item) => 'fmt:' + item.get_string(),
                        []
                    );
                    tb._priv_dropdown.expression = expr;
                    tb._priv_dropdown.set_model(Gtk.StringList.new(['alpha', 'beta']));

                    // Gtk.Application + Gtk.ApplicationWindow + win.set_child(box) + destroy (GInitiallyUnowned!)
                    const gtkApp = new Gtk.Application({{
                        application_id: 'org.gjs.LiveGtkTest{suffix}',
                        flags: Gio.ApplicationFlags.NON_UNIQUE,
                    }});
                    let winOk = false;
                    gtkApp.connect('activate', () => {{
                        const win = new Gtk.ApplicationWindow({{ application: gtkApp, title: 'Live GTK4' }});
                        win.set_child(box);
                        winOk = (win.title === 'Live GTK4' && win.get_child() instanceof Gtk.Box);
                        win.destroy();
                        gtkApp.quit();
                    }});
                    const rc = gtkApp.run([]);
                    if (rc !== 0 || !winOk) throw new Error('Gtk.ApplicationWindow failed rc=' + rc);
                    return 'gtk4-live-ok';
                }})();
                "#
            );
            let out_live_gtk = ctx.eval_script(&live_gtk_script, "gtk4_live.js").unwrap();
            assert_eq!(out_live_gtk.as_string().unwrap(), "gtk4-live-ok");
            rt.gc(true).unwrap();
        }

        // 9. Gio.DBus overrides + live D-Bus session RPC & own_name/unown_name when session bus is active
        let dbus_check = r#"
            if (typeof Gio.DBus !== 'object' || typeof Gio.DBus.own_name !== 'function' || typeof Gio.DBus.unown_name !== 'function') {
                throw new Error('Gio.DBus override missing');
            }
            'dbus-override-ok';
        "#;
        let out_dbus_ovr = ctx.eval_script(dbus_check, "dbus_ovr.js").unwrap();
        assert_eq!(out_dbus_ovr.as_string().unwrap(), "dbus-override-ok");

        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            let live_dbus_script = format!(
                r#"
                (() => {{
                    const bus = Gio.DBus.session;
                    if (!(bus instanceof Gio.DBusConnection)) throw new Error('session not DBusConnection');
                    const uniq = bus.get_unique_name();
                    if (typeof uniq !== 'string' || !uniq.startsWith(':')) throw new Error('bad unique name: ' + uniq);

                    const idVar = bus.call_sync(
                        'org.freedesktop.DBus',
                        '/org/freedesktop/DBus',
                        'org.freedesktop.DBus',
                        'GetId',
                        null,
                        new GLib.VariantType('(s)'),
                        Gio.DBusCallFlags.NONE,
                        -1,
                        null
                    );
                    const [busId] = idVar.deepUnpack();
                    if (typeof busId !== 'string' || busId.length < 8) throw new Error('bad busId: ' + busId);

                    const namesVar = bus.call_sync(
                        'org.freedesktop.DBus',
                        '/org/freedesktop/DBus',
                        'org.freedesktop.DBus',
                        'ListNames',
                        null,
                        new GLib.VariantType('(as)'),
                        Gio.DBusCallFlags.NONE,
                        -1,
                        null
                    );
                    const [names] = namesVar.deepUnpack();
                    if (!Array.isArray(names) || !names.includes('org.freedesktop.DBus')) {{
                        throw new Error('ListNames missing org.freedesktop.DBus');
                    }}

                    const hasVar = bus.call_sync(
                        'org.freedesktop.DBus',
                        '/org/freedesktop/DBus',
                        'org.freedesktop.DBus',
                        'NameHasOwner',
                        new GLib.Variant('(s)', ['org.freedesktop.DBus']),
                        new GLib.VariantType('(b)'),
                        Gio.DBusCallFlags.NONE,
                        -1,
                        null
                    );
                    if (hasVar.deepUnpack()[0] !== true) throw new Error('NameHasOwner expected true');

                    // Test Gio.DBus.own_name / unown_name
                    const dloop = new GLib.MainLoop(null, false);
                    let acquiredName = '';
                    const ownId = Gio.DBus.own_name(
                        Gio.BusType.SESSION,
                        'org.gjs.v8.TestOwnName.{suffix}',
                        Gio.BusNameOwnerFlags.NONE,
                        null,
                        (_conn, nm) => {{
                            acquiredName = nm;
                            dloop.quit();
                        }},
                        () => {{
                            dloop.quit();
                        }}
                    );
                    GLib.timeout_add(GLib.PRIORITY_DEFAULT, 2000, () => {{ dloop.quit(); return GLib.SOURCE_REMOVE; }});
                    dloop.run();
                    Gio.DBus.unown_name(ownId);
                    if (acquiredName !== 'org.gjs.v8.TestOwnName.{suffix}') {{
                        throw new Error('own_name failed: ' + acquiredName);
                    }}

                    // Test Gio.DBusProxy.makeProxyWrapper sync call against org.freedesktop.DBus
                    const dbusIfaceXml = `
                        <node>
                            <interface name="org.freedesktop.DBus">
                                <method name="GetId">
                                    <arg name="id" type="s" direction="out"/>
                                </method>
                                <method name="NameHasOwner">
                                    <arg name="name" type="s" direction="in"/>
                                    <arg name="has_owner" type="b" direction="out"/>
                                </method>
                            </interface>
                        </node>
                    `;
                    const DBusDaemonProxy = Gio.DBusProxy.makeProxyWrapper(dbusIfaceXml);
                    const daemonProxy = new DBusDaemonProxy(
                        bus,
                        'org.freedesktop.DBus',
                        '/org/freedesktop/DBus'
                    );
                    const [proxyBusId] = daemonProxy.GetIdSync();
                    if (proxyBusId !== busId) throw new Error('GetIdSync mismatch: ' + proxyBusId);
                    const [hasDbus] = daemonProxy.NameHasOwnerSync('org.freedesktop.DBus');
                    if (hasDbus !== true) throw new Error('NameHasOwnerSync failed');

                    // Test Gio.DBusExportedObject.wrapJSObject + Gio.DBusProxy.makeProxyWrapper
                    // in-process async round-trip (Remote, Async, Properties, Signals)
                    const ifaceXml = `
                        <node>
                            <interface name="org.gjs.v8.TestIface.{suffix}">
                                <method name="Add">
                                    <arg name="a" type="i" direction="in"/>
                                    <arg name="b" type="i" direction="in"/>
                                    <arg name="sum" type="i" direction="out"/>
                                </method>
                                <signal name="Pinged">
                                    <arg name="msg" type="s"/>
                                </signal>
                                <property name="Label" type="s" access="readwrite"/>
                            </interface>
                        </node>
                    `;
                    const service = {{
                        Label: 'initial-label',
                        Add(a, b) {{
                            return a + b;
                        }},
                    }};
                    const exported = Gio.DBusExportedObject.wrapJSObject(ifaceXml, service);
                    const objPath = '/org/gjs/v8/TestObj/{suffix}';
                    exported.export(bus, objPath);

                    const TestProxy = Gio.DBusProxy.makeProxyWrapper(ifaceXml);
                    const rloop = new GLib.MainLoop(null, false);
                    let remoteSum = 0;
                    let asyncSum = 0;
                    let cachedLabel = '';
                    let sigMsg = '';
                    let proxyErr = null;

                    new TestProxy(bus, bus.get_unique_name(), objPath, (proxy, initErr) => {{
                        if (initErr) {{
                            proxyErr = initErr;
                            rloop.quit();
                            return;
                        }}
                        cachedLabel = proxy.Label;
                        const sigId = proxy.connectSignal('Pinged', (_p, _sender, [msg]) => {{
                            sigMsg = msg;
                        }});
                        proxy.AddRemote(100, 23, (res, err) => {{
                            if (err) {{
                                proxyErr = err;
                                rloop.quit();
                                return;
                            }}
                            remoteSum = res[0];
                            exported.emit_signal('Pinged', new GLib.Variant('(s)', ['pong-ok']));
                            proxy.AddAsync(300, 45).then(([val]) => {{
                                asyncSum = val;
                                proxy.disconnectSignal(sigId);
                                rloop.quit();
                            }}, (e) => {{
                                proxyErr = e;
                                rloop.quit();
                            }});
                        }});
                    }});
                    GLib.timeout_add(GLib.PRIORITY_DEFAULT, 4000, () => {{ rloop.quit(); return GLib.SOURCE_REMOVE; }});
                    rloop.run();

                    exported.unexport();
                    if (proxyErr) throw new Error('DBus proxy error: ' + proxyErr);
                    if (cachedLabel !== 'initial-label' || remoteSum !== 123 || asyncSum !== 345 || sigMsg !== 'pong-ok') {{
                        throw new Error(`DBus proxy roundtrip failed: label=${{cachedLabel}} remote=${{remoteSum}} async=${{asyncSum}} sig=${{sigMsg}}`);
                    }}

                    return 'dbus-live-ok';
                }})();
                "#
            );
            let out_dbus = ctx.eval_script(&live_dbus_script, "dbus_live.js").unwrap();
            assert_eq!(out_dbus.as_string().unwrap(), "dbus-live-ok");
        }

        // 10. GType wrapper, GParamSpec (find_property / list_properties), GObject.Class,
        //     dgettext borrowed string safety, GObject.Object.{get,set}_property, bound callbacks
        let gnome49_script = format!(
            r#"
            (() => {{
                // GType wrapper checks (matching testGTypeClass.js)
                if (GObject.TYPE_NONE.name !== 'void') throw new Error('TYPE_NONE.name');
                if (GObject.TYPE_STRING.name !== 'gchararray') throw new Error('TYPE_STRING.name');
                try {{ GObject.TYPE_STRING.name = 'mutated'; }} catch (_e) {{}}
                if (GObject.TYPE_STRING.name !== 'gchararray') throw new Error('TYPE_STRING.name writable');
                try {{ delete GObject.TYPE_STRING.name; }} catch (_e) {{}}
                if (GObject.TYPE_STRING.name !== 'gchararray') throw new Error('TYPE_STRING.name deletable');
                if (GObject.TYPE_NONE.toString() !== "[object GType for 'void']") throw new Error('TYPE_NONE.toString');
                if (GObject.TYPE_STRING.toString() !== "[object GType for 'gchararray']") throw new Error('TYPE_STRING.toString');
                if (GObject.type_from_name('NonexistentType') !== null) throw new Error('NonexistentType not null');
                if (GObject.type_parent(GObject.TYPE_STRING) !== null) throw new Error('type_parent(STRING) not null');

                // GParamSpec find_property & list_properties
                const p1 = GObject.Object.find_property.call(Gio.ThemedIcon, 'name');
                const p2 = GObject.Object.find_property.call(Gio.SimpleAction, 'enabled');
                if (!(p1 instanceof GObject.ParamSpec) || !(p2 instanceof GObject.ParamSpec)) {{
                    throw new Error('ParamSpec instanceof failed');
                }}
                if (p1.name !== 'name' || p2.name !== 'enabled' || p2.default_value !== true) {{
                    throw new Error('ParamSpec fields mismatch');
                }}
                if (p2.value_type.name !== 'gboolean') throw new Error('ParamSpec value_type mismatch');
                const list = Gio.SimpleAction.list_properties();
                if (!Array.isArray(list) || list.length === 0 || !(list[0] instanceof GObject.ParamSpec)) {{
                    throw new Error('list_properties failed');
                }}

                // GObject.Class legacy wrapper (Vitals pattern)
                const LegacyCls = new GObject.Class({{
                    Name: 'TestLegacy.Widget_{suffix}',
                    Properties: {{
                        'label': GObject.ParamSpec.string('label', 'Label', 'Label text',
                            GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT, 'def'),
                    }},
                    Signals: {{
                        'changed': {{}},
                    }},
                    _init(tag, params) {{
                        this._tag = tag;
                        this.parent(params);
                    }},
                    describe() {{
                        return `${{this._tag}}:${{this.label}}`;
                    }},
                }});
                const lobj = new LegacyCls('vitals', {{ label: 'cpu' }});
                if (!(lobj instanceof LegacyCls) || !(lobj instanceof GObject.Object)) {{
                    throw new Error('GObject.Class instanceof failed');
                }}
                if (lobj.describe() !== 'vitals:cpu') throw new Error('GObject.Class _init/props failed');
                let boundFired = 0;
                const receiver = {{
                    onChanged() {{ boundFired += 1; }},
                }};
                lobj.connect('changed', receiver.onChanged.bind(receiver));
                lobj.emit('changed');
                if (boundFired !== 1) throw new Error('bound signal callback failed');

                // GObject.Object.prototype.get_property / set_property with JS values
                lobj.set_property('label', 'mem');
                if (lobj.get_property('label') !== 'mem') throw new Error('set_property/get_property failed');

                // GLib.dgettext borrowed input string safety (caffeine UAF regression)
                for (let i = 0; i < 64; i++) {{
                    const msg = 'Automatically enable when an app enters fullscreen mode #' + i;
                    const tr = GLib.dgettext('nonexistent-gjs-v8-domain', msg);
                    if (tr !== msg) throw new Error('dgettext corrupted string: ' + tr);
                }}

                // GLib.MainContext.prototype.iteration microtask drain
                const mloop = GLib.MainLoop.new(null, false);
                let resolved = null;
                Promise.resolve(10).then(x => x + 5).then(v => {{ resolved = v; }});
                let iters = 0;
                while (resolved === null && iters < 10) {{
                    mloop.get_context().iteration(true);
                    iters++;
                }}
                if (resolved !== 15) throw new Error('MainContext.iteration microtask drain failed: ' + resolved);

                return 'gnome49-ok';
            }})();
            "#
        );
        let out_g49 = ctx.eval_script(&gnome49_script, "gnome49.js").unwrap();
        assert_eq!(out_g49.as_string().unwrap(), "gnome49-ok");

        // 11. GLib.log_structured, GLib.log_set_writer_func, GLib.log_set_writer_default & emit_gjs_warning
        let log_script = r#"
            (() => {
                const seen = [];
                GLib.log_set_writer_func((level, fields) => {
                    seen.push({ level, fields });
                    return GLib.LogWriterOutput.HANDLED;
                });
                GLib.log_structured('Gjs-Test', GLib.LogLevelFlags.LEVEL_MESSAGE, {
                    MESSAGE: 'hello structured',
                    CUSTOM_BYTES: new Uint8Array([1, 2, 3, 4]),
                });
                GLib.log_set_writer_default();

                if (seen.length !== 1) throw new Error('expected 1 log entry, got ' + seen.length);
                const entry = seen[0];
                if (entry.level !== GLib.LogLevelFlags.LEVEL_MESSAGE) throw new Error('wrong level');
                const msgBytes = entry.fields.MESSAGE;
                if (!(msgBytes instanceof Uint8Array)) throw new Error('MESSAGE not Uint8Array');
                const msgStr = Array.from(msgBytes).map(b => String.fromCharCode(b)).join('');
                if (msgStr !== 'hello structured') throw new Error('wrong MESSAGE: ' + msgStr);
                const cb = entry.fields.CUSTOM_BYTES;
                if (!(cb instanceof Uint8Array) || cb.length !== 4 || cb[0] !== 1 || cb[3] !== 4) {
                    throw new Error('wrong CUSTOM_BYTES');
                }
                return 'log-writer-ok';
            })();
        "#;
        let out_log = ctx.eval_script(log_script, "glib_log_writer.js").unwrap();
        assert_eq!(out_log.as_string().unwrap(), "log-writer-ok");

        // Verify emit_gjs_warning routes through G_LOG_LEVEL_WARNING in "Gjs" domain
        let warn_capture = r#"
            globalThis.__gjsWarnSeen = [];
            GLib.log_set_writer_func((level, fields) => {
                const dec = (u8) => u8 ? Array.from(u8).map(b => String.fromCharCode(b)).join('') : '';
                globalThis.__gjsWarnSeen.push({
                    level,
                    domain: dec(fields.GLIB_DOMAIN),
                    message: dec(fields.MESSAGE),
                });
                return GLib.LogWriterOutput.HANDLED;
            });
        "#;
        ctx.eval_script(warn_capture, "warn_cap.js").unwrap();
        emit_gjs_warning("Unhandled promise rejection: boom");
        let warn_verify = r#"
            GLib.log_set_writer_default();
            const w = globalThis.__gjsWarnSeen.find(x => x.domain === 'Gjs');
            if (!w || w.level !== GLib.LogLevelFlags.LEVEL_WARNING || !w.message.includes('Unhandled promise rejection: boom')) {
                throw new Error('emit_gjs_warning not captured: ' + JSON.stringify(globalThis.__gjsWarnSeen));
            }
            'warn-ok';
        "#;
        let out_warn = ctx.eval_script(warn_verify, "warn_verify.js").unwrap();
        assert_eq!(out_warn.as_string().unwrap(), "warn-ok");

        // 8. Pillar 2: Toggle-ref expando GC survival & zero-leak finalization
        {
            let setup_script = r#"
                (() => {
                    const store = new Gio.ListStore({ item_type: Gio.SimpleAction.$gtype });
                    let rawItem = null;
                    (() => {
                        const item = new Gio.SimpleAction({ name: 'toggle-expando-test' });
                        item._tag = 'survives-gc';
                        item._nested = { count: 42 };
                        store.append(item);
                        rawItem = item;
                    })();
                    globalThis.__toggleStore = store;
                    return rawItem;
                })();
            "#;
            let raw_ptr: *mut c_void;
            {
                let item_js = ctx.eval_script(setup_script, "toggle_setup.js").unwrap();
                raw_ptr = gi.unwrap_gobject(&ctx, &item_js).unwrap();
                // JS toggle ref (1) + Gio.ListStore ref (1) == 2
                assert_eq!(gobject_ref_count(raw_ptr), 2);
            }
            // Drop all JS references to `item` and run full GC twice.
            // Because C (Gio.ListStore) holds refcount > 1, toggle-ref MUST keep the JS wrapper rooted!
            rt.gc(true).unwrap();
            rt.gc(true).unwrap();
            assert_eq!(
                gobject_ref_count(raw_ptr),
                2,
                "[{suffix}] toggle-ref wrapper must remain rooted while C container holds ref"
            );

            // Retrieve from C container and prove expando properties survived full GC!
            let check_script = r#"
                (() => {
                    const retrieved = globalThis.__toggleStore.get_item(0);
                    if (!retrieved) throw new Error('store.get_item(0) returned null');
                    if (retrieved._tag !== 'survives-gc') {
                        throw new Error('expando _tag lost across GC: ' + retrieved._tag);
                    }
                    if (!retrieved._nested || retrieved._nested.count !== 42) {
                        throw new Error('nested expando lost across GC');
                    }
                    return 'expando-survived-gc';
                })();
            "#;
            let survived = ctx.eval_script(check_script, "toggle_check.js").unwrap();
            assert_eq!(survived.as_string().unwrap(), "expando-survived-gc");

            // Track actual C GObject finalization via g_object_add_weak_pointer.
            let mut weak_slot: *mut c_void = std::ptr::null_mut();
            unsafe { gi_bridge_gobject_add_weak_pointer(raw_ptr, &mut weak_slot) };
            assert!(!weak_slot.is_null());

            // Remove item from C container -> C drops ref (2 -> 1), toggle_notify unroots JS wrapper!
            ctx.eval_script(
                "globalThis.__toggleStore.remove_all(); delete globalThis.__toggleStore;",
                "toggle_remove.js",
            )
            .unwrap();
            assert_eq!(
                gobject_ref_count(raw_ptr),
                1,
                "[{suffix}] after container removal only JS toggle ref should remain"
            );

            // Full GC must collect the unrooted JS wrapper and finalize the C GObject (refcount 1 -> 0)!
            rt.gc(true).unwrap();
            rt.gc(true).unwrap();
            assert!(
                weak_slot.is_null(),
                "[{suffix}] GObject leaked: weak pointer was not cleared after removal + GC"
            );
        }

        // 8b. Pillar 1: GObject vfunc_* interface override & parent chaining (`super.vfunc_*`)
        let vfunc_script = format!(
            r#"
            (() => {{
                const BaseModel = GObject.registerClass({{
                    GTypeName: 'TestVFuncBaseModel_{suffix}',
                    Implements: [Gio.ListModel],
                }}, class BaseModel extends GObject.Object {{
                    _init() {{
                        super._init();
                        this._items = [
                            new Gio.SimpleAction({{ name: 'alpha' }}),
                            new Gio.SimpleAction({{ name: 'beta' }}),
                        ];
                    }}
                    vfunc_get_item_type() {{
                        return Gio.SimpleAction.$gtype;
                    }}
                    vfunc_get_n_items() {{
                        return this._items.length;
                    }}
                    vfunc_get_item(pos) {{
                        return pos < this._items.length ? this._items[pos] : null;
                    }}
                }});

                const SubModel = GObject.registerClass({{
                    GTypeName: 'TestVFuncSubModel_{suffix}',
                    Implements: [Gio.ListModel],
                }}, class SubModel extends BaseModel {{
                    _init() {{
                        super._init();
                        this._extra = new Gio.SimpleAction({{ name: 'gamma' }});
                        this._parentCalls = 0;
                    }}
                    vfunc_get_n_items() {{
                        this._parentCalls += 1;
                        return super.vfunc_get_n_items() + 1;
                    }}
                    vfunc_get_item(pos) {{
                        const baseCount = super.vfunc_get_n_items();
                        if (pos === baseCount) return this._extra;
                        return super.vfunc_get_item(pos);
                    }}
                }});

                const m = new SubModel();
                if (m.get_item_type().name !== Gio.SimpleAction.$gtype.name) {{
                    throw new Error('vfunc_get_item_type mismatch: ' + m.get_item_type().name);
                }}
                if (m.get_n_items() !== 3) {{
                    throw new Error('vfunc_get_n_items parent-chaining mismatch: ' + m.get_n_items());
                }}
                if (m._parentCalls < 1) {{
                    throw new Error('SubModel.vfunc_get_n_items was not invoked via C vtable');
                }}
                const names = [];
                for (const item of m) {{
                    names.push(item.name);
                }}
                if (names.join(',') !== 'alpha,beta,gamma') {{
                    throw new Error('vfunc_get_item / iterator mismatch: ' + names.join(','));
                }}
                return 'vfunc-ok';
            }})();
            "#
        );
        let out_vfunc = ctx.eval_script(&vfunc_script, "vfunc_test.js").unwrap();
        assert_eq!(out_vfunc.as_string().unwrap(), "vfunc-ok");

        // 8c. Pillar 3: GError.matches(domain, code), GObject.Value full types & struct dict-init
        let pillar3_script = r#"
            (() => {
                // Real GError thrown from GIO C call
                let caught = null;
                try {
                    Gio.File.new_for_path('/nonexistent-gjs-v8-target2-file-99999').read(null);
                } catch (e) {
                    caught = e;
                }
                if (!caught) throw new Error('Expected Gio.File.read to throw GError');
                if (!(caught instanceof GLib.Error)) throw new Error('caught is not instanceof GLib.Error');
                if (!(caught instanceof Gio.IOErrorEnum)) throw new Error('caught is not instanceof Gio.IOErrorEnum');
                if (!caught.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.NOT_FOUND)) {
                    throw new Error('caught.matches(IOErrorEnum, NOT_FOUND) returned false');
                }
                if (caught.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.FAILED)) {
                    throw new Error('caught.matches(IOErrorEnum, FAILED) unexpectedly returned true');
                }
                const manual = GLib.Error.new_literal(Gio.IOErrorEnum, Gio.IOErrorEnum.TIMED_OUT, 'timed out');
                if (!manual.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.TIMED_OUT) || manual.message !== 'timed out') {
                    throw new Error('GLib.Error.new_literal failed');
                }

                // GObject.Value full types (int, string, object, param, copy)
                const vi = new GObject.Value();
                vi.init(GObject.TYPE_INT);
                vi.set_int(12345);
                if (vi.get_int() !== 12345) throw new Error('GValue int mismatch');
                const viCopy = new GObject.Value();
                viCopy.init(GObject.TYPE_INT);
                vi.copy(viCopy);
                if (viCopy.get_int() !== 12345) throw new Error('GValue copy mismatch');

                const vs = new GObject.Value();
                vs.init(GObject.TYPE_STRING);
                vs.set_string('hello-gvalue');
                if (vs.get_string() !== 'hello-gvalue') throw new Error('GValue string mismatch');

                const vp = new GObject.Value();
                vp.init(GObject.TYPE_PARAM);
                const ps = GObject.ParamSpec.string('test-key', 'Key', 'Blurb', GObject.ParamFlags.READWRITE, 'def');
                vp.set_param(ps);
                const gotPs = vp.get_param();
                if (!gotPs || gotPs.name !== 'test-key') throw new Error('GValue param mismatch');

                // Boxed struct property-dict constructor & field accessors
                const tv = new GLib.TimeVal({ tv_sec: 1700000000, tv_usec: 123456 });
                if (tv.tv_sec !== 1700000000 || tv.tv_usec !== 123456) {
                    throw new Error(`TimeVal dict-init mismatch: sec=${tv.tv_sec} usec=${tv.tv_usec}`);
                }

                return 'pillar3-ok';
            })();
        "#;
        let out_p3 = ctx.eval_script(pillar3_script, "pillar3_test.js").unwrap();
        assert_eq!(out_p3.as_string().unwrap(), "pillar3-ok");

        // 9. Micro-timing sanity check for M3 GI hot paths
        let perf_script = r#"
            (() => {
                const t0 = GLib.get_monotonic_time();
                let s = 0;
                for (let i = 0; i < 10000; i++) s += GLib.get_monotonic_time() & 1;
                const fn_ms = (GLib.get_monotonic_time() - t0) / 1000.0;

                const pact = new Gio.SimpleAction({ name: 'perf', enabled: true });
                const t1 = GLib.get_monotonic_time();
                let c = 0;
                for (let i = 0; i < 10000; i++) {
                    pact.enabled = (i & 1) === 0;
                    if (pact.enabled) c++;
                }
                const prop_ms = (GLib.get_monotonic_time() - t1) / 1000.0;

                let hits = 0;
                pact.enabled = true;
                const shid = pact.connect('activate', () => { hits++; });
                const t2 = GLib.get_monotonic_time();
                for (let i = 0; i < 5000; i++) pact.activate(null);
                const sig_ms = (GLib.get_monotonic_time() - t2) / 1000.0;
                pact.disconnect(shid);
                if (c !== 5000 || hits !== 5000) throw new Error('perf counters wrong');
                return JSON.stringify({ fn_ms, prop_ms, sig_ms });
            })();
        "#;
        let perf_out = ctx.eval_script(perf_script, "perf_check.js").unwrap();
        eprintln!("[{suffix}] M3 micro-timing: {}", perf_out.as_string().unwrap());
    }

    #[test]
    fn gi_integration_on_v8() {
        run_gi_integration_suite("libgjs_adapter_v8.so", "V8");
    }

    #[test]
    fn gi_integration_on_spidermonkey() {
        run_gi_integration_suite("libgjs_adapter_spidermonkey.so", "SM");
    }
}
