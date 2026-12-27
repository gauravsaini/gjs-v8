//! Engine-neutral GObject Introspection, GObject, and GLib integration (M2 + M3).
//!
//! Communicates exclusively through `gjs_engine_abi` — zero V8 or SpiderMonkey
//! symbols exist in this crate.

pub mod bridge;

use bridge::*;
use gjs_engine_abi::raw::{GjsStatus, GjsValueHandle, GjsValueKind, GJS_VALUE_HANDLE_INVALID};
use gjs_engine_abi::{EngineContext, EngineError, EngineResult, JsValue, WeakEngineContext};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::os::raw::c_char;
use std::rc::Rc;

pub const CLASS_TAG_GOBJECT: u64 = 0x474A53_474F424A;
pub const CLASS_TAG_BOXED: u64 = 0x474A53_424F5845;

struct BoxedHolder {
    gtype: u64,
    ptr: *mut c_void,
    owned: bool,
}

#[allow(dead_code)]
enum BridgeKeeper {
    None,
    CStr(CString),
    Bytes(Vec<u8>),
    Strv(Vec<CString>, Vec<*const c_char>),
}

unsafe extern "C" fn gobject_finalizer(ptr: *mut c_void, _ud: *mut c_void) {
    if !ptr.is_null() {
        gi_bridge_gobject_unref(ptr);
    }
}

unsafe extern "C" fn boxed_finalizer(ptr: *mut c_void, _ud: *mut c_void) {
    if !ptr.is_null() {
        let holder = Box::from_raw(ptr as *mut BoxedHolder);
        if holder.owned && !holder.ptr.is_null() && holder.gtype != 0 {
            gi_bridge_boxed_free(holder.gtype, holder.ptr);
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
    /// For `GObject.ParamSpec.jsobject` properties: gtype -> Vec<(kebab_name, WeakMap handle)>
    jsobject_props_by_gtype: HashMap<u64, Vec<(String, GjsValueHandle)>>,
    weakref_make_fn: Option<GjsValueHandle>,
    weakref_deref_fn: Option<GjsValueHandle>,
    loaded_namespace_names: Vec<String>,
}

impl GiContextState {
    pub fn new() -> Self {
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

        // Apply GJS compatibility overrides up front
        if namespace == "GLib" {
            self.apply_glib_overrides(ctx, &target_obj)?;
        } else if namespace == "GObject" {
            self.apply_gobject_overrides(ctx, &target_obj)?;
        } else if namespace == "Gio" {
            self.apply_gio_overrides(ctx, &target_obj)?;
        }

        // Wrap namespace in a lazy JS Proxy resolving GI symbols on first access
        // (matching GNOME GJS gi/ns.cpp) and caching them directly on target_obj.
        let gi_lazy = self.clone();
        let ns_owned = namespace.to_string();
        let resolve_fn = ctx.make_function("__gjs_gi_resolve_member", move |inv| {
            let sym_name = inv.args[0].to_js_string()?;
            gi_lazy.resolve_namespace_member(inv.ctx, &ns_owned, &sym_name)
        })?;

        let proxy_factory = ctx.eval_script(
            r#"(function(target, resolve) {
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
                    }
                });
            })"#,
            "<gjs-gi-ns-proxy>",
        )?;
        let ns_proxy = ctx.call(&proxy_factory, None, &[&target_obj, &resolve_fn])?;

        {
            let mut inner = self.inner.borrow_mut();
            inner
                .namespaces
                .insert(namespace.to_string(), ns_proxy.clone().into_raw());
            inner.loaded_namespace_names.push(namespace.to_string());
        }

        Ok(ns_proxy)
    }

    fn resolve_namespace_member(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        item_name: &str,
    ) -> EngineResult<JsValue> {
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
                build_enum_object(ctx, namespace, item_name, gtype)
            }
            GiBridgeInfoKind::Function => {
                self.make_gi_function(ctx, namespace, None, item_name, false)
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

    fn install_gobject_base_methods(&self, ctx: &EngineContext, proto: &JsValue) -> EngineResult<()> {
        // _init(params)
        let gi_init = self.clone();
        let init_fn = ctx.make_function("_init", move |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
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
            inv.ctx.undefined()
        })?;
        proto.set_property("_init", &init_fn)?;

        // connect(signal, callback) & connect_after(signal, callback)
        for (fname, after) in [("connect", false), ("connect_after", true)] {
            let gi_conn = self.clone();
            let f = ctx.make_function(fname, move |inv| {
                let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                if inv.args.len() < 2 {
                    return Err(EngineError::Status(
                        GjsStatus::ErrInvalidArg,
                        "connect(signalName, callback) requires 2 arguments".into(),
                    ));
                }
                let sig_name = inv.args[0].to_js_string()?;
                let cb_fn = inv.args[1].clone();
                if cb_fn.kind() != GjsValueKind::Function {
                    return Err(EngineError::Status(
                        GjsStatus::ErrType,
                        "signal callback must be a function".into(),
                    ));
                }
                let id = gi_conn.connect_signal_js(inv.ctx, ptr, &inv.this_val, &sig_name, cb_fn, after)?;
                inv.ctx.make_f64(id as f64)
            })?;
            proto.set_property(fname, &f)?;
        }

        // disconnect(handler_id)
        let disc_fn = ctx.make_function("disconnect", |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            if let Some(arg) = inv.args.first() {
                let id = arg.as_f64()? as u64;
                unsafe { gi_bridge_signal_disconnect(ptr, id) };
            }
            inv.ctx.undefined()
        })?;
        proto.set_property("disconnect", &disc_fn)?;

        // block_signal_handler / unblock_signal_handler
        let block_fn = ctx.make_function("block_signal_handler", |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
            if let Some(arg) = inv.args.first() {
                let id = arg.as_f64()? as u64;
                unsafe { gi_bridge_signal_block(ptr, id) };
            }
            inv.ctx.undefined()
        })?;
        proto.set_property("block_signal_handler", &block_fn)?;

        let unblock_fn = ctx.make_function("unblock_signal_handler", |inv| {
            let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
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
            if inv.args.is_empty() {
                return Err(EngineError::Status(
                    GjsStatus::ErrInvalidArg,
                    "emit(signalName, ...args) requires signal name".into(),
                ));
            }
            let sig_name = inv.args[0].to_js_string()?;
            let c_sig = CString::new(sig_name.as_str()).unwrap_or_default();
            let n_extra = inv.args.len() - 1;
            let mut bvals_stack = [GiBridgeVal::default(); 16];
            let mut keepers_stack: [BridgeKeeper; 16] = std::array::from_fn(|_| BridgeKeeper::None);
            let use_n = n_extra.min(16);
            for i in 0..use_n {
                let (bv, keep) = gi_emit.js_to_bridge_val(&inv.args[i + 1])?;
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
            drop(keepers_stack);
            if !ok {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            let js_ret = gi_emit.bridge_val_to_js(inv.ctx, &ret)?;
            if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                unsafe { gi_bridge_val_clear(&mut ret) };
            }
            Ok(js_ret)
        })?;
        proto.set_property("emit", &emit_fn)?;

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
        if add_ref {
            unsafe { gi_bridge_gobject_ref_sink(ptr) };
        }
        let actual_gtype = if gtype != 0 {
            gtype
        } else {
            unsafe { gi_bridge_gobject_get_type(ptr) }
        };
        let obj = unsafe {
            ctx.make_native_object(
                CLASS_TAG_GOBJECT,
                ptr,
                Some(gobject_finalizer),
                std::ptr::null_mut(),
            )?
        };
        let proto = self.resolve_proto_for_gtype(ctx, actual_gtype)?;
        ctx.set_prototype(&obj, &proto)?;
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
                    if let Ok(proto) = ctor.get_property("prototype") {
                        // Also cache concrete non-introspected GType (e.g. GLocalFile) -> Gio.File.prototype
                        self.inner
                            .borrow_mut()
                            .class_protos_by_gtype
                            .insert(gtype, proto.clone().into_raw());
                        return Ok(proto);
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
        if ptr.is_null() {
            return ctx.null();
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

        // Special constructors for GLib.Variant and GLib.Bytes
        if namespace == "GLib" && struct_name == "Variant" {
            return self.build_glib_variant_class(ctx);
        }
        if namespace == "GLib" && struct_name == "Bytes" {
            return self.build_glib_bytes_class(ctx);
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
            drop(keepers_stack);
            if !ok {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            let wrapped = gi.bridge_val_to_js(inv.ctx, &ret)?;
            if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                unsafe { gi_bridge_val_clear(&mut ret) };
            }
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
            let gt_val = ctx.make_f64(gtype as f64)?;
            ctor.set_property("$gtype", &gt_val)?;
        }

        self.install_struct_gi_methods(ctx, namespace, struct_name, &ctor, &proto, &[])?;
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
            )?;
            if is_method && !is_ctor {
                let _ = proto.set_property(&mname, &fn_val);
            } else {
                let _ = ctor.set_property(&mname, &fn_val);
            }
        }
        Ok(())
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
        ctor.set_property("$gtype", &ctx.make_f64(gtype_variant as f64)?)?;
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
        ctor.set_property("$gtype", &ctx.make_f64(gtype_bytes as f64)?)?;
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

        let gi = self.clone();
        let ctor = ctx.make_function(obj_name, move |inv| {
            // Determine target GType: prefer `this.constructor.$gtype` (supports GObject.registerClass subclasses)
            let mut target_gtype = gtype;
            if let Ok(ctor_prop) = inv.this_val.get_property("constructor") {
                if let Ok(gt_v) = ctor_prop.get_property("$gtype") {
                    if let Ok(gt_f) = gt_v.as_f64() {
                        if gt_f > 0.0 {
                            target_gtype = gt_f as u64;
                        }
                    }
                }
            }
            if target_gtype == 0 {
                target_gtype = unsafe { gi_bridge_gtype_object() };
            }

            // Collect construct properties from optional property bag arg[0]
            let jsobj_props = gi
                .inner
                .borrow()
                .jsobject_props_by_gtype
                .get(&target_gtype)
                .cloned();
            let mut jsobj_init: Vec<(GjsValueHandle, JsValue)> = Vec::new();

            let mut c_names: Vec<CString> = Vec::new();
            let mut prop_vals: Vec<GiBridgeVal> = Vec::new();
            let mut keepers: Vec<BridgeKeeper> = Vec::new();
            if let Some(bag) = inv.args.first() {
                if bag.kind() == GjsValueKind::Object {
                    let keys = inv.ctx.own_keys(bag)?;
                    for k in keys {
                        let v = bag.get_property(&k)?;
                        if let Some(ref jps) = jsobj_props {
                            let kebab = to_kebab_case(&k);
                            if let Some((_, map_h)) = jps.iter().find(|(kn, _)| *kn == kebab) {
                                jsobj_init.push((*map_h, v));
                                continue;
                            }
                        }
                        let (bv, keep) = gi.js_to_bridge_val(&v)?;
                        c_names.push(CString::new(k.as_str()).unwrap_or_default());
                        prop_vals.push(bv);
                        keepers.push(keep);
                    }
                }
            }
            let name_ptrs: Vec<*const c_char> = c_names.iter().map(|s| s.as_ptr()).collect();
            let mut err: *mut c_char = std::ptr::null_mut();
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
            drop(keepers);
            drop(c_names);

            if gobj.is_null() {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }

            unsafe {
                inv.ctx.set_native_ptr(
                    &inv.this_val,
                    CLASS_TAG_GOBJECT,
                    gobj,
                    Some(gobject_finalizer),
                    std::ptr::null_mut(),
                )?;
            }

            // Store construct-time jsobject property values into their WeakMaps
            for (map_h, val) in jsobj_init {
                if let Ok(map_obj) = inv.ctx.wrap_retained(map_h) {
                    if let Ok(set_fn) = map_obj.get_property("set") {
                        let _ = inv.ctx.call(&set_fn, Some(&map_obj), &[&inv.this_val, &val]);
                    }
                }
            }

            inv.ctx.undefined()
        })?;

        let proto = ctor.get_property("prototype")?;
        if is_root_gobject {
            self.install_gobject_base_methods(ctx, &proto)?;
            self.inner.borrow_mut().gobject_base_proto = Some(proto.clone().into_raw());
        } else if let Some(ref pproto) = parent_proto {
            ctx.set_prototype(&proto, pproto)?;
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
            let gt_val = ctx.make_f64(gtype as f64)?;
            ctor.set_property("$gtype", &gt_val)?;
            if is_interface {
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
                "connect" | "connect_after" | "disconnect" | "emit" | "notify" | "_init"
            ) {
                continue;
            }
            let fn_val = self.make_gi_function(
                ctx,
                namespace,
                Some(obj_name),
                &mname,
                is_method && !is_ctor,
            )?;
            if is_method && !is_ctor {
                let _ = proto.set_property(&mname, &fn_val);
            } else {
                let _ = ctor.set_property(&mname, &fn_val);
            }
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

        for (kebab, readable, writable) in props {
            let c_kebab = CString::new(kebab.as_str()).unwrap_or_default();
            let pspec_addr = unsafe { gi_bridge_gobject_find_pspec(gtype, c_kebab.as_ptr()) } as usize;
            if pspec_addr == 0 {
                continue;
            }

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
                let gi_g = self.clone();
                let getter = if readable {
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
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
                let setter = if writable {
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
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
                    })
                } else {
                    None
                };

                if getter.is_some() || setter.is_some() {
                    let _ = ctx.define_accessor(proto, &alias, getter, setter);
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
    ) -> EngineResult<JsValue> {
        let c_ns = CString::new(namespace).unwrap_or_default();
        let c_owner = owner.map(|s| CString::new(s).unwrap_or_default());
        let c_fn = CString::new(func_name).unwrap_or_default();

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
        let needs_mainloop_drain = (namespace == "GLib" && owner == Some("MainLoop") && func_name == "run")
            || (namespace == "Gio" && owner == Some("Application") && func_name == "run");

        let fn_display = func_name.to_string();
        let gi = self.clone();

        ctx.make_function(func_name, move |inv| {
            if cfn_addr == 0 {
                return Err(EngineError::Status(
                    GjsStatus::ErrException,
                    format!("GI function not found: {fn_display}"),
                ));
            }
            let cfn = cfn_addr as *const GiCompiledFunc;

            // Ultra-fast path: 0-arg static function with no out args (e.g. GLib.get_monotonic_time())
            if !is_method && inv.args.is_empty() && !has_out && !needs_mainloop_drain {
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
                if let Ok(p) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT) {
                    p
                } else if let Ok(hp) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED) {
                    unsafe { (*(hp as *const BoxedHolder)).ptr }
                } else {
                    return Err(EngineError::Status(
                        GjsStatus::ErrType,
                        format!("method {} called on non-native receiver", fn_display),
                    ));
                }
            } else {
                std::ptr::null_mut()
            };

            let mut bvals_stack = [GiBridgeVal::default(); 16];
            let mut keepers_stack: [BridgeKeeper; 16] = std::array::from_fn(|_| BridgeKeeper::None);
            let n_in = inv.args.len().min(16);
            for i in 0..n_in {
                let a = &inv.args[i];
                if has_async && a.kind() == GjsValueKind::Function {
                    let cb_ptr = gi.make_async_ready_cb(inv.ctx, a.clone());
                    let mut bv = GiBridgeVal::default();
                    bv.tag = GiBridgeValTag::AsyncCb;
                    bv.ptr_val = cb_ptr;
                    bvals_stack[i] = bv;
                } else {
                    let (bv, keep) = gi.js_to_bridge_val(a)?;
                    bvals_stack[i] = bv;
                    keepers_stack[i] = keep;
                }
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
            let mut err: *mut c_char = std::ptr::null_mut();

            let ok = unsafe {
                gi_bridge_invoke_compiled(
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
                    &mut err,
                )
            };
            drop(keepers_stack);
            if !ok {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }

            if out_count > 0 {
                let has_ret = ret.tag != GiBridgeValTag::Void;
                let total = out_count + if has_ret { 1 } else { 0 };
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
                Ok(arr)
            } else {
                let rv = gi.bridge_val_to_js(inv.ctx, &ret)?;
                if ret.owned || ret.tag == GiBridgeValTag::Boxed {
                    unsafe { gi_bridge_val_clear(&mut ret) };
                }
                Ok(rv)
            }
        })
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

    fn apply_glib_overrides(&self, ctx: &EngineContext, glib: &JsValue) -> EngineResult<()> {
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
        Ok(())
    }

    fn apply_gobject_overrides(&self, ctx: &EngineContext, gobj: &JsValue) -> EngineResult<()> {
        // Fundamental GTypes
        gobj.set_property("TYPE_NONE", &ctx.make_f64(unsafe { gi_bridge_gtype_none() } as f64)?)?;
        gobj.set_property("TYPE_BOOLEAN", &ctx.make_f64(unsafe { gi_bridge_gtype_boolean() } as f64)?)?;
        gobj.set_property("TYPE_INT", &ctx.make_f64(unsafe { gi_bridge_gtype_int() } as f64)?)?;
        gobj.set_property("TYPE_UINT", &ctx.make_f64(unsafe { gi_bridge_gtype_uint() } as f64)?)?;
        gobj.set_property("TYPE_INT64", &ctx.make_f64(unsafe { gi_bridge_gtype_int64() } as f64)?)?;
        gobj.set_property("TYPE_UINT64", &ctx.make_f64(unsafe { gi_bridge_gtype_uint64() } as f64)?)?;
        gobj.set_property("TYPE_DOUBLE", &ctx.make_f64(unsafe { gi_bridge_gtype_double() } as f64)?)?;
        gobj.set_property("TYPE_STRING", &ctx.make_f64(unsafe { gi_bridge_gtype_string() } as f64)?)?;
        gobj.set_property("TYPE_OBJECT", &ctx.make_f64(unsafe { gi_bridge_gtype_object() } as f64)?)?;
        gobj.set_property("TYPE_VARIANT", &ctx.make_f64(unsafe { gi_bridge_gtype_variant() } as f64)?)?;
        gobj.set_property("TYPE_POINTER", &ctx.make_f64(unsafe { gi_bridge_gtype_pointer() } as f64)?)?;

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

        // ParamSpec helpers: int, uint, int64, uint64, boolean, double, string, object, boxed, jsobject, enum, flags
        let ps = ctx.make_object()?;

        let ps_int = ctx.make_function("int", |inv| {
            make_pspec_descriptor(inv, unsafe { gi_bridge_gtype_int() })
        })?;
        ps.set_property("int", &ps_int)?;

        let ps_uint = ctx.make_function("uint", |inv| {
            make_pspec_descriptor(inv, unsafe { gi_bridge_gtype_uint() })
        })?;
        ps.set_property("uint", &ps_uint)?;

        let ps_int64 = ctx.make_function("int64", |inv| {
            make_pspec_descriptor(inv, unsafe { gi_bridge_gtype_int64() })
        })?;
        ps.set_property("int64", &ps_int64)?;

        let ps_uint64 = ctx.make_function("uint64", |inv| {
            make_pspec_descriptor(inv, unsafe { gi_bridge_gtype_uint64() })
        })?;
        ps.set_property("uint64", &ps_uint64)?;

        let ps_bool = ctx.make_function("boolean", |inv| {
            let obj = inv.ctx.make_object()?;
            obj.set_property("name", &inv.args[0])?;
            obj.set_property("nick", &inv.args[1])?;
            obj.set_property("blurb", &inv.args[2])?;
            obj.set_property("flags", &inv.args[3])?;
            obj.set_property("default_value", &inv.args[4])?;
            obj.set_property(
                "value_type",
                &inv.ctx.make_f64(unsafe { gi_bridge_gtype_boolean() } as f64)?,
            )?;
            Ok(obj)
        })?;
        ps.set_property("boolean", &ps_bool)?;

        let ps_double = ctx.make_function("double", |inv| {
            make_pspec_descriptor(inv, unsafe { gi_bridge_gtype_double() })
        })?;
        ps.set_property("double", &ps_double)?;

        let ps_str = ctx.make_function("string", |inv| {
            let obj = inv.ctx.make_object()?;
            obj.set_property("name", &inv.args[0])?;
            obj.set_property("nick", &inv.args[1])?;
            obj.set_property("blurb", &inv.args[2])?;
            obj.set_property("flags", &inv.args[3])?;
            obj.set_property("default_value", &inv.args[4])?;
            obj.set_property(
                "value_type",
                &inv.ctx.make_f64(unsafe { gi_bridge_gtype_string() } as f64)?,
            )?;
            Ok(obj)
        })?;
        ps.set_property("string", &ps_str)?;

        let ps_obj = ctx.make_function("object", |inv| {
            let obj = inv.ctx.make_object()?;
            obj.set_property("name", &inv.args[0])?;
            obj.set_property("nick", &inv.args[1])?;
            obj.set_property("blurb", &inv.args[2])?;
            obj.set_property("flags", &inv.args[3])?;
            let vt = if let Some(t) = inv.args.get(4) {
                extract_gtype_from_js(t).unwrap_or_else(|| unsafe { gi_bridge_gtype_object() })
            } else {
                unsafe { gi_bridge_gtype_object() }
            };
            obj.set_property("value_type", &inv.ctx.make_f64(vt as f64)?)?;
            Ok(obj)
        })?;
        ps.set_property("object", &ps_obj)?;

        let ps_boxed = ctx.make_function("boxed", |inv| {
            let obj = inv.ctx.make_object()?;
            obj.set_property("name", &inv.args[0])?;
            obj.set_property("nick", &inv.args[1])?;
            obj.set_property("blurb", &inv.args[2])?;
            obj.set_property("flags", &inv.args[3])?;
            let vt = inv
                .args
                .get(4)
                .and_then(extract_gtype_from_js)
                .unwrap_or(0);
            obj.set_property("value_type", &inv.ctx.make_f64(vt as f64)?)?;
            Ok(obj)
        })?;
        ps.set_property("boxed", &ps_boxed)?;

        let ps_jsobject = ctx.make_function("jsobject", |inv| {
            let obj = inv.ctx.make_object()?;
            if inv.args.len() >= 4 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            obj.set_property(
                "value_type",
                &inv.ctx.make_f64(unsafe { gi_bridge_gtype_pointer() } as f64)?,
            )?;
            obj.set_property("__is_jsobject", &inv.ctx.make_bool(true)?)?;
            Ok(obj)
        })?;
        ps.set_property("jsobject", &ps_jsobject)?;

        let ps_enum = ctx.make_function("enum", |inv| {
            let obj = inv.ctx.make_object()?;
            if inv.args.len() >= 6 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
                let mut vt = extract_gtype_from_js(&inv.args[4]).unwrap_or(0);
                if vt == 0 {
                    vt = unsafe { gi_bridge_gtype_int() };
                }
                obj.set_property("value_type", &inv.ctx.make_f64(vt as f64)?)?;
                obj.set_property("default_value", &inv.args[5])?;
                obj.set_property("min", &inv.ctx.make_f64(i32::MIN as f64)?)?;
                obj.set_property("max", &inv.ctx.make_f64(i32::MAX as f64)?)?;
            }
            Ok(obj)
        })?;
        ps.set_property("enum", &ps_enum)?;

        let ps_flags = ctx.make_function("flags", |inv| {
            let obj = inv.ctx.make_object()?;
            if inv.args.len() >= 6 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
                let mut vt = extract_gtype_from_js(&inv.args[4]).unwrap_or(0);
                if vt == 0 {
                    vt = unsafe { gi_bridge_gtype_uint() };
                }
                obj.set_property("value_type", &inv.ctx.make_f64(vt as f64)?)?;
                obj.set_property("default_value", &inv.args[5])?;
                obj.set_property("min", &inv.ctx.make_f64(0.0)?)?;
                obj.set_property("max", &inv.ctx.make_f64(u32::MAX as f64)?)?;
            }
            Ok(obj)
        })?;
        ps.set_property("flags", &ps_flags)?;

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

            let mut type_name = klass
                .get_property("name")
                .and_then(|v| v.to_js_string())
                .unwrap_or_else(|_| "GjsAnonymousSubclass".into());
            type_name = format!("Gjs_{type_name}");

            // Determine parent GType from prototype chain
            let mut parent_gtype = unsafe { gi_bridge_gtype_object() };
            if let Ok(proto) = klass.get_property("prototype") {
                if let Ok(parent_proto) = inv.ctx.get_prototype(&proto) {
                    if let Ok(parent_ctor) = parent_proto.get_property("constructor") {
                        if let Some(gt) = extract_gtype_from_js(&parent_ctor) {
                            if gt > 0 {
                                parent_gtype = gt;
                            }
                        }
                    }
                }
            }

            let mut prop_c_strings: Vec<(CString, CString, CString, Option<CString>)> = Vec::new();
            let mut prop_defs: Vec<GiBridgePropDef> = Vec::new();
            let mut jsobj_specs: Vec<(String, bool, bool)> = Vec::new();
            let mut sig_c_names: Vec<CString> = Vec::new();
            let mut sig_param_vecs: Vec<Vec<u64>> = Vec::new();
            let mut sig_defs: Vec<GiBridgeSignalDef> = Vec::new();
            let mut iface_gtypes: Vec<u64> = Vec::new();

            if let Some(meta) = meta_opt {
                if let Ok(tn) = meta.get_property("GTypeName") {
                    if tn.kind() == GjsValueKind::String {
                        type_name = tn.as_string()?;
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
                                .and_then(|v| v.as_f64())
                                .unwrap_or(unsafe { gi_bridge_gtype_int() } as f64)
                                as u64;
                            let flags = spec
                                .get_property("flags")
                                .and_then(|v| v.as_f64())
                                .unwrap_or(3.0) as u32;
                            let is_jsobj = spec
                                .get_property("__is_jsobject")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            if is_jsobj {
                                let readable = (flags & 1) != 0;
                                let writable = (flags & 2) != 0 && (flags & 8) == 0;
                                jsobj_specs.push((to_kebab_case(&pname), readable, writable));
                            }
                            let min_f = spec.get_property("min").and_then(|v| v.as_f64()).unwrap_or(0.0);
                            let max_f = spec.get_property("max").and_then(|v| v.as_f64()).unwrap_or(100.0);
                            let def_v = spec.get_property("default_value").ok();
                            let def_i64 = def_v.as_ref().and_then(|v| v.as_f64().ok()).unwrap_or(0.0) as i64;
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
                                min_i64: min_f as i64,
                                max_i64: max_f as i64,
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
                        let keys = inv.ctx.own_keys(&sigs_obj)?;
                        for k in keys {
                            let sdesc = sigs_obj.get_property(&k)?;
                            let mut ptypes = Vec::new();
                            let mut rtype = unsafe { gi_bridge_gtype_none() };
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
                            }
                            sig_c_names.push(CString::new(k).unwrap_or_default());
                            sig_param_vecs.push(ptypes);
                            sig_defs.push(GiBridgeSignalDef {
                                name: std::ptr::null(),
                                return_gtype: rtype,
                                param_gtypes: std::ptr::null(),
                                n_params: 0,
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

            let c_tname = CString::new(type_name.as_str()).unwrap_or_default();
            let mut err: *mut c_char = std::ptr::null_mut();
            let gtype = unsafe {
                gi_bridge_register_gtype(
                    c_tname.as_ptr(),
                    parent_gtype,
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
                    &mut err,
                )
            };
            if gtype == 0 {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }

            klass.set_property("$gtype", &inv.ctx.make_f64(gtype as f64)?)?;
            if let Ok(proto) = klass.get_property("prototype") {
                gi_reg
                    .inner
                    .borrow_mut()
                    .class_protos_by_gtype
                    .insert(gtype, proto.clone().into_raw());
                gi_reg.install_gtype_property_accessors(inv.ctx, &proto, gtype)?;

                // Override jsobject properties with WeakMap-backed JS accessors (zero cycles, GC-traced)
                if !jsobj_specs.is_empty() {
                    let install_jsobj = inv.ctx.eval_script(
                        r#"(function(proto, aliases, kebab, readable, writable) {
                            const map = new WeakMap();
                            const desc = { configurable: true, enumerable: true };
                            if (readable) {
                                desc.get = function() { return map.has(this) ? map.get(this) : null; };
                            }
                            if (writable) {
                                desc.set = function(v) { map.set(this, v); this.notify(kebab); };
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
        gobj.set_property("registerClass", &reg_fn)?;

        Ok(())
    }

    fn ensure_weakref_helpers(&self, ctx: &EngineContext) -> EngineResult<(GjsValueHandle, GjsValueHandle)> {
        {
            let inner = self.inner.borrow();
            if let (Some(m), Some(d)) = (inner.weakref_make_fn, inner.weakref_deref_fn) {
                return Ok((m, d));
            }
        }
        let make_fn = ctx.eval_script("(function(o) { return new WeakRef(o); })", "<gjs-wr-make>")?;
        let deref_fn = ctx.eval_script("(function(w) { return w.deref(); })", "<gjs-wr-deref>")?;
        let mh = make_fn.into_raw();
        let dh = deref_fn.into_raw();
        let mut inner = self.inner.borrow_mut();
        inner.weakref_make_fn = Some(mh);
        inner.weakref_deref_fn = Some(dh);
        Ok((mh, dh))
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
            emitter_ptr: *mut c_void,
            emitter_weakref: GjsValueHandle,
            deref_fn: GjsValueHandle,
        }

        impl Drop for SignalCbState {
            fn drop(&mut self) {
                if let Some(ctx) = self.ctx_weak.upgrade() {
                    unsafe {
                        (ctx.vt().value_release)(ctx.raw(), self.cb_handle);
                        if self.emitter_weakref != GJS_VALUE_HANDLE_INVALID {
                            (ctx.vt().value_release)(ctx.raw(), self.emitter_weakref);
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
            let mut js_args: [Option<JsValue>; 16] = std::array::from_fn(|_| None);
            let mut raw_handles = [GJS_VALUE_HANDLE_INVALID; 16];
            let mut argc = 0usize;

            for pv in slice {
                if pv.tag == GiBridgeValTag::GObject
                    && pv.ptr_val == state.emitter_ptr
                    && state.emitter_weakref != GJS_VALUE_HANDLE_INVALID
                {
                    let mut deref_h = GJS_VALUE_HANDLE_INVALID;
                    let wr_arg = [state.emitter_weakref];
                    let st = (vt.value_call)(
                        raw_ctx,
                        state.deref_fn,
                        GJS_VALUE_HANDLE_INVALID,
                        1,
                        wr_arg.as_ptr(),
                        &mut deref_h,
                    );
                    if st == GjsStatus::Ok && deref_h != GJS_VALUE_HANDLE_INVALID {
                        let kind = (vt.value_typeof)(raw_ctx, deref_h);
                        if kind != GjsValueKind::Undefined && kind != GjsValueKind::Invalid {
                            raw_handles[argc] = deref_h;
                            // Wrap without extra retain by storing raw handle and releasing after call:
                            // use wrap_retained + release to stay safe with JsValue Drop.
                            if let Ok(jv) = ctx.wrap_retained(deref_h) {
                                (vt.value_release)(raw_ctx, deref_h);
                                raw_handles[argc] = jv.raw();
                                js_args[argc] = Some(jv);
                                argc += 1;
                                continue;
                            }
                        }
                        (vt.value_release)(raw_ctx, deref_h);
                    }
                }
                if let Ok(jv) = gi.bridge_val_to_js(&ctx, pv) {
                    raw_handles[argc] = jv.raw();
                    js_args[argc] = Some(jv);
                    argc += 1;
                }
            }

            let mut out_h = GJS_VALUE_HANDLE_INVALID;
            let st = (vt.value_call)(
                raw_ctx,
                state.cb_handle,
                GJS_VALUE_HANDLE_INVALID,
                argc,
                if argc == 0 {
                    std::ptr::null()
                } else {
                    raw_handles.as_ptr()
                },
                &mut out_h,
            );
            drop(js_args);

            if st == GjsStatus::Ok {
                let _ = ctx.drain_microtasks();
                if out_h != GJS_VALUE_HANDLE_INVALID {
                    if !out_ret.is_null() {
                        let kind = (vt.value_typeof)(raw_ctx, out_h);
                        if kind != GjsValueKind::Undefined {
                            if let Ok(rv) = ctx.wrap_retained(out_h) {
                                if let Ok((bv, _keep)) = gi.js_to_bridge_val(&rv) {
                                    *out_ret = bv;
                                }
                            }
                        }
                    }
                    (vt.value_release)(raw_ctx, out_h);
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

        let (emitter_weakref, deref_fn) = match self.ensure_weakref_helpers(ctx) {
            Ok((make_h, deref_h)) => {
                let mut wr_h = GJS_VALUE_HANDLE_INVALID;
                let arg = [emitter_js.raw()];
                let st = unsafe {
                    (ctx.vt().value_call)(
                        ctx.raw(),
                        make_h,
                        GJS_VALUE_HANDLE_INVALID,
                        1,
                        arg.as_ptr(),
                        &mut wr_h,
                    )
                };
                if st == GjsStatus::Ok {
                    (wr_h, deref_h)
                } else {
                    (GJS_VALUE_HANDLE_INVALID, GJS_VALUE_HANDLE_INVALID)
                }
            }
            Err(_) => (GJS_VALUE_HANDLE_INVALID, GJS_VALUE_HANDLE_INVALID),
        };

        let state = Box::new(SignalCbState {
            ctx_weak: ctx.downgrade(),
            gi_weak: Rc::downgrade(&self.inner),
            cb_handle: cb_fn.into_raw(),
            emitter_ptr: gobj,
            emitter_weakref,
            deref_fn,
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
            GiBridgeValTag::GType => ctx.make_f64(v.gtype_val as f64),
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
            GiBridgeValTag::Pointer | GiBridgeValTag::AsyncCb => {
                if v.ptr_val.is_null() {
                    ctx.null()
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
            GjsValueKind::Undefined | GjsValueKind::Invalid => {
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
            GjsValueKind::Object | GjsValueKind::Function => {
                if let Ok(ptr) = ctx.get_native_ptr(v, CLASS_TAG_GOBJECT) {
                    bv.tag = GiBridgeValTag::GObject;
                    bv.ptr_val = ptr;
                    bv.gtype_val = unsafe { gi_bridge_gobject_get_type(ptr) };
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
    if let Ok(gt) = v.get_property("$gtype") {
        if let Ok(f) = gt.as_f64() {
            if f > 0.0 {
                return Some(f as u64);
            }
        }
    }
    v.as_f64().ok().filter(|&f| f > 0.0).map(|f| f as u64)
}

fn make_pspec_descriptor(
    inv: &gjs_engine_abi::CallbackInvocation<'_>,
    value_gtype: u64,
) -> EngineResult<JsValue> {
    let obj = inv.ctx.make_object()?;
    if inv.args.len() >= 7 {
        obj.set_property("name", &inv.args[0])?;
        obj.set_property("nick", &inv.args[1])?;
        obj.set_property("blurb", &inv.args[2])?;
        obj.set_property("flags", &inv.args[3])?;
        obj.set_property("min", &inv.args[4])?;
        obj.set_property("max", &inv.args[5])?;
        obj.set_property("default_value", &inv.args[6])?;
    }
    obj.set_property("value_type", &inv.ctx.make_f64(value_gtype as f64)?)?;
    Ok(obj)
}

fn build_enum_object(
    ctx: &EngineContext,
    namespace: &str,
    name: &str,
    gtype: u64,
) -> EngineResult<JsValue> {
    let obj = ctx.make_object()?;
    let mut members: Vec<(String, i64)> = Vec::new();
    unsafe extern "C" fn visit_e(member: *const c_char, val: i64, ud: *mut c_void) {
        let vec = &mut *(ud as *mut Vec<(String, i64)>);
        if !member.is_null() {
            vec.push((CStr::from_ptr(member).to_string_lossy().into_owned(), val));
        }
    }
    let c_ns = CString::new(namespace).unwrap_or_default();
    let c_name = CString::new(name).unwrap_or_default();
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
        let _ = obj.set_property("$gtype", &ctx.make_f64(gtype as f64)?);
    }
    Ok(obj)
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
    if cb_fn.kind() != GjsValueKind::Function {
        return Err(EngineError::Status(
            GjsStatus::ErrType,
            "timer callback must be a function".into(),
        ));
    }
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
    if cb_fn.kind() != GjsValueKind::Function {
        return Err(EngineError::Status(
            GjsStatus::ErrType,
            "timer callback must be a function".into(),
        ));
    }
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
    if cb_fn.kind() != GjsValueKind::Function {
        return Err(EngineError::Status(
            GjsStatus::ErrType,
            "idle callback must be a function".into(),
        ));
    }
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

        // 7. Headless Gtk 4.0 namespace loading (no display required)
        let gtk = gi.load_namespace(&ctx, "Gtk", Some("4.0")).unwrap();
        glob.set_property("Gtk", &gtk).unwrap();
        let gtk_script = r#"
            if (Gtk.MAJOR_VERSION !== 4) throw new Error('expected Gtk 4, got ' + Gtk.MAJOR_VERSION);
            if (typeof Gtk.Widget.$gtype !== 'number' || Gtk.Widget.$gtype <= 0) {
                throw new Error('Gtk.Widget.$gtype invalid');
            }
            'gtk4-ok';
        "#;
        let out_gtk = ctx.eval_script(gtk_script, "gtk4_headless.js").unwrap();
        assert_eq!(out_gtk.as_string().unwrap(), "gtk4-ok");

        // 8. GC finalization of GObject wrapper decrements refcount cleanly
        let raw_ptr: *mut c_void;
        {
            let a = ctx
                .eval_script("new Gio.SimpleAction({ name: 'gc-test' })", "gc1.js")
                .unwrap();
            raw_ptr = gi.unwrap_gobject(&ctx, &a).unwrap();
            gobject_ref(raw_ptr);
            assert_eq!(gobject_ref_count(raw_ptr), 2);
        }
        rt.gc(true).unwrap();
        assert_eq!(gobject_ref_count(raw_ptr), 1);
        gobject_unref(raw_ptr);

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
