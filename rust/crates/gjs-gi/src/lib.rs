//! Engine-neutral GObject Introspection, GObject, and GLib integration (Phase 5).
//!
//! Communicates exclusively through `gjs_engine_abi` — zero V8 or SpiderMonkey
//! symbols exist in this crate.

pub mod bridge;

use bridge::*;
use gjs_engine_abi::raw::{GjsStatus, GjsValueHandle, GjsValueKind};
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

/// Per-context GI cache (loaded namespaces + prototypes by GType).
#[derive(Clone, Default)]
pub struct GiContextState {
    inner: Rc<RefCell<GiContextInner>>,
}

#[derive(Default)]
struct GiContextInner {
    namespaces: HashMap<String, GjsValueHandle>,
    gobject_base_proto: Option<GjsValueHandle>,
    class_protos_by_gtype: HashMap<u64, GjsValueHandle>,
    struct_protos_by_gtype: HashMap<u64, GjsValueHandle>,
    struct_protos_by_name: HashMap<String, GjsValueHandle>,
    loaded_namespace_names: Vec<String>,
}

impl GiContextState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn loaded_namespaces(&self) -> Vec<String> {
        self.inner.borrow().loaded_namespace_names.clone()
    }

    /// Load (or retrieve cached) GI namespace object such as `GLib`, `GObject`, `Gio`.
    pub fn load_namespace(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        version: Option<&str>,
    ) -> EngineResult<JsValue> {
        if let Some(&h) = self.inner.borrow().namespaces.get(namespace) {
            return ctx.wrap_retained(h);
        }

        // Ensure GObject base prototype exists before loading object classes
        self.ensure_gobject_base_proto(ctx)?;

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

        // Apply GJS compatibility overrides for GLib and GObject up front (only ~12 properties)
        if namespace == "GLib" {
            self.apply_glib_overrides(ctx, &target_obj)?;
        } else if namespace == "GObject" {
            self.apply_gobject_overrides(ctx, &target_obj)?;
        }

        // Wrap namespace in a lazy JS Proxy resolving GI symbols on first access
        // (matching GNOME GJS gi/ns.cpp) and caching them directly on target_obj!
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
                    unsafe { gi_bridge_val_clear(&mut bval) };
                    Ok(jsv)
                } else {
                    ctx.undefined()
                }
            }
            GiBridgeInfoKind::Enum | GiBridgeInfoKind::Flags => {
                build_enum_object(ctx, namespace, item_name)
            }
            GiBridgeInfoKind::Function => {
                self.make_gi_function(ctx, namespace, None, item_name, false)
            }
            GiBridgeInfoKind::Struct | GiBridgeInfoKind::Union => {
                self.build_struct_class(ctx, namespace, item_name, gtype)
            }
            GiBridgeInfoKind::Object | GiBridgeInfoKind::Interface => {
                self.build_object_class(ctx, namespace, item_name, gtype)
            }
            GiBridgeInfoKind::Unknown => ctx.undefined(),
        }
    }

    fn ensure_gobject_base_proto(&self, ctx: &EngineContext) -> EngineResult<JsValue> {
        if let Some(h) = self.inner.borrow().gobject_base_proto {
            return ctx.wrap_retained(h);
        }

        let proto = ctx.make_object()?;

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
                        if !ok {
                            unsafe {
                                if !err.is_null() {
                                    gi_bridge_free_str(err);
                                }
                            }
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
                let id = gi_conn.connect_signal_js(inv.ctx, ptr, &sig_name, cb_fn, after)?;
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
            let mut bvals = Vec::with_capacity(inv.args.len() - 1);
            let mut keepers = Vec::new();
            for a in &inv.args[1..] {
                let (bv, keep) = gi_emit.js_to_bridge_val(a)?;
                bvals.push(bv);
                keepers.push(keep);
            }
            let mut ret = GiBridgeVal::default();
            let mut err: *mut c_char = std::ptr::null_mut();
            let ok = unsafe {
                gi_bridge_signal_emit(
                    ptr,
                    c_sig.as_ptr(),
                    if bvals.is_empty() {
                        std::ptr::null()
                    } else {
                        bvals.as_ptr()
                    },
                    bvals.len(),
                    &mut ret,
                    &mut err,
                )
            };
            drop(keepers);
            if !ok {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            let js_ret = gi_emit.bridge_val_to_js(inv.ctx, &ret)?;
            unsafe { gi_bridge_val_clear(&mut ret) };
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

        self.inner.borrow_mut().gobject_base_proto = Some(proto.clone().into_raw());
        Ok(proto)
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
        if add_ref {
            unsafe { gi_bridge_gobject_ref_sink(ptr) };
        }
        let gtype = unsafe { gi_bridge_gobject_get_type(ptr) };
        let obj = unsafe {
            ctx.make_native_object(
                CLASS_TAG_GOBJECT,
                ptr,
                Some(gobject_finalizer),
                std::ptr::null_mut(),
            )?
        };
        let proto = self.resolve_proto_for_gtype(ctx, gtype)?;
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
        // Try finding GI info for this gtype and lazily building its prototype
        let mut ns_ptr: *mut c_char = std::ptr::null_mut();
        let mut name_ptr: *mut c_char = std::ptr::null_mut();
        if unsafe { gi_bridge_find_gtype_info(gtype, &mut ns_ptr, &mut name_ptr) } {
            let ns = unsafe { take_c_err(ns_ptr) };
            let name = unsafe { take_c_err(name_ptr) };
            if !ns.is_empty() && !name.is_empty() {
                if let Ok(ctor) = self.build_object_class(ctx, &ns, &name, gtype) {
                    if let Ok(proto) = ctor.get_property("prototype") {
                        return Ok(proto);
                    }
                }
            }
        }
        self.ensure_gobject_base_proto(ctx)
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
        }
        Ok(obj)
    }

    fn build_struct_class(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        struct_name: &str,
        gtype: u64,
    ) -> EngineResult<JsValue> {
        let ns_s = namespace.to_string();
        let name_s = struct_name.to_string();
        let gi = self.clone();

        let ctor = ctx.make_function(struct_name, move |inv| {
            // `new GLib.MainLoop(ctx, is_running)` -> invokes GI constructor "new"
            let mut bvals = Vec::with_capacity(inv.args.len());
            let mut keepers = Vec::new();
            for a in &inv.args {
                let (bv, keep) = gi.js_to_bridge_val(a)?;
                bvals.push(bv);
                keepers.push(keep);
            }
            let c_ns = CString::new(ns_s.as_str()).unwrap_or_default();
            let c_owner = CString::new(name_s.as_str()).unwrap_or_default();
            let c_fn = CString::new("new").unwrap();
            let mut ret = GiBridgeVal::default();
            let mut out_cnt = 0usize;
            let mut err: *mut c_char = std::ptr::null_mut();
            let ok = unsafe {
                gi_bridge_invoke(
                    c_ns.as_ptr(),
                    c_owner.as_ptr(),
                    c_fn.as_ptr(),
                    std::ptr::null_mut(),
                    if bvals.is_empty() {
                        std::ptr::null()
                    } else {
                        bvals.as_ptr()
                    },
                    bvals.len(),
                    std::ptr::null_mut(),
                    0,
                    &mut out_cnt,
                    &mut ret,
                    &mut err,
                )
            };
            drop(keepers);
            if !ok {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            // If constructed with `new`, return the wrapped boxed object directly (JS constructor return override)
            let wrapped = gi.bridge_val_to_js(inv.ctx, &ret)?;
            unsafe { gi_bridge_val_clear(&mut ret) };
            Ok(wrapped)
        })?;

        let proto = ctor.get_property("prototype")?;
        let full_key = format!("{namespace}.{struct_name}");
        let gtype_none = unsafe { gi_bridge_gtype_none() };
        self.inner
            .borrow_mut()
            .struct_protos_by_name
            .insert(full_key, proto.clone().into_raw());
        if gtype != 0 && gtype != gtype_none {
            let gt_val = ctx.make_f64(gtype as f64)?;
            ctor.set_property("$gtype", &gt_val)?;
            self.inner
                .borrow_mut()
                .struct_protos_by_gtype
                .insert(gtype, proto.clone().into_raw());
        }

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

        Ok(ctor)
    }

    fn build_object_class(
        &self,
        ctx: &EngineContext,
        namespace: &str,
        obj_name: &str,
        gtype: u64,
    ) -> EngineResult<JsValue> {
        let base_proto = self.ensure_gobject_base_proto(ctx)?;
        let gi = self.clone();

        let ctor = ctx.make_function(obj_name, move |inv| {
            // Determine target GType: prefer `this.constructor.$gtype` (supports GObject.registerClass subclasses!)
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
            let mut c_names: Vec<CString> = Vec::new();
            let mut prop_vals: Vec<GiBridgeVal> = Vec::new();
            let mut keepers: Vec<Option<CString>> = Vec::new();
            if let Some(bag) = inv.args.first() {
                if bag.kind() == GjsValueKind::Object {
                    let keys = inv.ctx.own_keys(bag)?;
                    for k in keys {
                        let v = bag.get_property(&k)?;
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

            // Attach GObject* to `this` (works for both `new Gio.SimpleAction({...})` and `class Sub extends GObject.Object`)
            unsafe {
                inv.ctx.set_native_ptr(
                    &inv.this_val,
                    CLASS_TAG_GOBJECT,
                    gobj,
                    Some(gobject_finalizer),
                    std::ptr::null_mut(),
                )?;
            }

            // Return undefined so JS constructor returns `this`
            inv.ctx.undefined()
        })?;

        let proto = ctor.get_property("prototype")?;
        if namespace == "GObject" && obj_name == "Object" {
            // Merge base_proto methods directly onto GObject.Object.prototype
            let keys = ctx.own_keys(&base_proto)?;
            for k in keys {
                let v = base_proto.get_property(&k)?;
                proto.set_property(&k, &v)?;
            }
            self.inner.borrow_mut().gobject_base_proto = Some(proto.clone().into_raw());
        } else {
            ctx.set_prototype(&proto, &base_proto)?;
        }

        if gtype != 0 {
            let gt_val = ctx.make_f64(gtype as f64)?;
            ctor.set_property("$gtype", &gt_val)?;
            self.inner
                .borrow_mut()
                .class_protos_by_gtype
                .insert(gtype, proto.clone().into_raw());
            self.install_gtype_property_accessors(ctx, &proto, gtype)?;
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
            // Preserve GObject.Object.prototype built-in connect/disconnect/emit/notify/_init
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
                let prop_g = kebab.clone();
                let gi_g = self.clone();
                let getter = if readable {
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                        let cp = CString::new(prop_g.as_str()).unwrap_or_default();
                        let mut bval = GiBridgeVal::default();
                        let mut err: *mut c_char = std::ptr::null_mut();
                        let ok = unsafe {
                            gi_bridge_gobject_get_property(ptr, cp.as_ptr(), &mut bval, &mut err)
                        };
                        if !ok {
                            let msg = unsafe { take_c_err(err) };
                            return Err(EngineError::Status(GjsStatus::ErrException, msg));
                        }
                        let jsv = gi_g.bridge_val_to_js(inv.ctx, &bval)?;
                        unsafe { gi_bridge_val_clear(&mut bval) };
                        Ok(jsv)
                    })
                } else {
                    None
                };

                let prop_s = kebab.clone();
                let gi_s = self.clone();
                let setter = if writable {
                    Some(move |inv: &gjs_engine_abi::CallbackInvocation<'_>| {
                        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT)?;
                        let val = inv.args.first().ok_or_else(|| {
                            EngineError::Status(GjsStatus::ErrInvalidArg, "missing setter value".into())
                        })?;
                        let (bval, _keep) = gi_s.js_to_bridge_val(val)?;
                        let cp = CString::new(prop_s.as_str()).unwrap_or_default();
                        let mut err: *mut c_char = std::ptr::null_mut();
                        let ok = unsafe {
                            gi_bridge_gobject_set_property(ptr, cp.as_ptr(), &bval, &mut err)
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
        let ns_s = namespace.to_string();
        let owner_s = owner.map(|s| s.to_string());
        let fn_s = func_name.to_string();
        let gi = self.clone();

        ctx.make_function(func_name, move |inv| {
            let instance_ptr = if is_method {
                if let Ok(p) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT) {
                    p
                } else if let Ok(hp) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED) {
                    unsafe { (*(hp as *const BoxedHolder)).ptr }
                } else {
                    return Err(EngineError::Status(
                        GjsStatus::ErrType,
                        format!("method {} called on non-native receiver", fn_s),
                    ));
                }
            } else {
                std::ptr::null_mut()
            };

            let mut bvals = Vec::with_capacity(inv.args.len());
            let mut keepers = Vec::new();
            for a in &inv.args {
                let (bv, keep) = gi.js_to_bridge_val(a)?;
                bvals.push(bv);
                keepers.push(keep);
            }

            let c_ns = CString::new(ns_s.as_str()).unwrap_or_default();
            let c_owner = owner_s.as_ref().map(|s| CString::new(s.as_str()).unwrap_or_default());
            let c_fn = CString::new(fn_s.as_str()).unwrap_or_default();

            let mut out_vals = [GiBridgeVal::default(); 8];
            let mut out_count = 0usize;
            let mut ret = GiBridgeVal::default();
            let mut err: *mut c_char = std::ptr::null_mut();

            if ns_s == "GLib" && owner_s.as_deref() == Some("MainLoop") && fn_s == "run" {
                // Schedule a high-priority idle callback so pending Promise microtasks
                // (e.g., `import(...).then(() => loop.quit())` or top-level `async` calls)
                // drain as soon as the GLib MainLoop starts running, matching GJS's
                // PromiseJobDispatcher GSource behavior.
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

            let ok = unsafe {
                gi_bridge_invoke(
                    c_ns.as_ptr(),
                    c_owner.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                    c_fn.as_ptr(),
                    instance_ptr,
                    if bvals.is_empty() {
                        std::ptr::null()
                    } else {
                        bvals.as_ptr()
                    },
                    bvals.len(),
                    out_vals.as_mut_ptr(),
                    out_vals.len(),
                    &mut out_count,
                    &mut ret,
                    &mut err,
                )
            };
            drop(keepers);
            if !ok {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }

            // GJS convention: if out params exist, return [ret, out0, ...] (or [out0, ...] if ret is void)
            if out_count > 0 {
                let has_ret = ret.tag != GiBridgeValTag::Void;
                let total = out_count + if has_ret { 1 } else { 0 };
                let arr = inv.ctx.make_array(total)?;
                let mut idx = 0usize;
                if has_ret {
                    let rv = gi.bridge_val_to_js(inv.ctx, &ret)?;
                    unsafe { gi_bridge_val_clear(&mut ret) };
                    arr.array_set(idx, &rv)?;
                    idx += 1;
                }
                for ov in &mut out_vals[..out_count] {
                    let jv = gi.bridge_val_to_js(inv.ctx, ov)?;
                    unsafe { gi_bridge_val_clear(ov) };
                    arr.array_set(idx, &jv)?;
                    idx += 1;
                }
                Ok(arr)
            } else {
                let rv = gi.bridge_val_to_js(inv.ctx, &ret)?;
                unsafe { gi_bridge_val_clear(&mut ret) };
                Ok(rv)
            }
        })
    }

    fn apply_glib_overrides(&self, ctx: &EngineContext, glib: &JsValue) -> EngineResult<()> {
        // timeout_add(priority, interval, callback)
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

        // timeout_add_seconds(priority, interval, callback)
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

        // idle_add(priority, callback)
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

        // source_remove(id)
        let f_remove = ctx.make_function("source_remove", |inv| {
            let id = inv
                .args
                .first()
                .ok_or_else(|| {
                    EngineError::Status(GjsStatus::ErrInvalidArg, "source_remove requires id".into())
                })?
                .as_f64()? as u32;
            let removed = source_remove(id);
            inv.ctx.make_bool(removed)
        })?;
        glib.set_property("source_remove", &f_remove)?;

        // Standard GJS GLib constants guaranteed present
        glib.set_property("SOURCE_CONTINUE", &ctx.make_bool(true)?)?;
        glib.set_property("SOURCE_REMOVE", &ctx.make_bool(false)?)?;
        Ok(())
    }

    fn apply_gobject_overrides(&self, ctx: &EngineContext, gobj: &JsValue) -> EngineResult<()> {
        // Fundamental GTypes
        gobj.set_property("TYPE_NONE", &ctx.make_f64(unsafe { gi_bridge_gtype_none() } as f64)?)?;
        gobj.set_property("TYPE_BOOLEAN", &ctx.make_f64(unsafe { gi_bridge_gtype_boolean() } as f64)?)?;
        gobj.set_property("TYPE_INT", &ctx.make_f64(unsafe { gi_bridge_gtype_int() } as f64)?)?;
        gobj.set_property("TYPE_UINT", &ctx.make_f64(unsafe { gi_bridge_gtype_uint() } as f64)?)?;
        gobj.set_property("TYPE_INT64", &ctx.make_f64(unsafe { gi_bridge_gtype_int64() } as f64)?)?;
        gobj.set_property("TYPE_DOUBLE", &ctx.make_f64(unsafe { gi_bridge_gtype_double() } as f64)?)?;
        gobj.set_property("TYPE_STRING", &ctx.make_f64(unsafe { gi_bridge_gtype_string() } as f64)?)?;
        gobj.set_property("TYPE_OBJECT", &ctx.make_f64(unsafe { gi_bridge_gtype_object() } as f64)?)?;
        gobj.set_property("TYPE_VARIANT", &ctx.make_f64(unsafe { gi_bridge_gtype_variant() } as f64)?)?;

        // ParamSpec helpers: GObject.ParamSpec.{int,uint,boolean,double,string,object}
        let ps = ctx.make_object()?;

        let ps_int = ctx.make_function("int", |inv| {
            make_pspec_descriptor(inv, unsafe { gi_bridge_gtype_int() })
        })?;
        ps.set_property("int", &ps_int)?;

        let ps_uint = ctx.make_function("uint", |inv| {
            make_pspec_descriptor(inv, unsafe { gi_bridge_gtype_uint() })
        })?;
        ps.set_property("uint", &ps_uint)?;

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
                if let Ok(gt) = t.get_property("$gtype") {
                    gt
                } else {
                    t.clone()
                }
            } else {
                inv.ctx.make_f64(unsafe { gi_bridge_gtype_object() } as f64)?
            };
            obj.set_property("value_type", &vt)?;
            Ok(obj)
        })?;
        ps.set_property("object", &ps_obj)?;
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
                        if let Ok(gt) = parent_ctor.get_property("$gtype") {
                            if let Ok(gtf) = gt.as_f64() {
                                if gtf > 0.0 {
                                    parent_gtype = gtf as u64;
                                }
                            }
                        }
                    }
                }
            }

            let mut prop_c_strings: Vec<(CString, CString, CString, Option<CString>)> = Vec::new();
            let mut prop_defs: Vec<GiBridgePropDef> = Vec::new();
            let mut sig_c_names: Vec<CString> = Vec::new();
            let mut sig_param_vecs: Vec<Vec<u64>> = Vec::new();
            let mut sig_defs: Vec<GiBridgeSignalDef> = Vec::new();

            if let Some(meta) = meta_opt {
                if let Ok(tn) = meta.get_property("GTypeName") {
                    if tn.kind() == GjsValueKind::String {
                        type_name = tn.as_string()?;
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
                                            let gt = if let Ok(g) = elem.get_property("$gtype") {
                                                g.as_f64().unwrap_or(0.0) as u64
                                            } else {
                                                elem.as_f64().unwrap_or(0.0) as u64
                                            };
                                            ptypes.push(gt);
                                        }
                                    }
                                }
                                if let Ok(rt_v) = sdesc.get_property("return_type") {
                                    if let Ok(f) = rt_v.as_f64() {
                                        rtype = f as u64;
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
            }
            Ok(klass)
        })?;
        gobj.set_property("registerClass", &reg_fn)?;

        Ok(())
    }

    fn connect_signal_js(
        &self,
        ctx: &EngineContext,
        gobj: *mut c_void,
        signal_name: &str,
        cb_fn: JsValue,
        after: bool,
    ) -> EngineResult<u64> {
        struct SignalCbState {
            ctx_weak: WeakEngineContext,
            gi_weak: std::rc::Weak<RefCell<GiContextInner>>,
            cb_handle: gjs_engine_abi::raw::GjsValueHandle,
        }

        impl Drop for SignalCbState {
            fn drop(&mut self) {
                if let Some(ctx) = self.ctx_weak.upgrade() {
                    unsafe {
                        (ctx.vt().value_release)(ctx.raw(), self.cb_handle);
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
            let Ok(cb_fn) = ctx.wrap_retained(state.cb_handle) else {
                return;
            };
            let slice = if params.is_null() || n_params == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(params, n_params as usize)
            };
            let mut js_args = Vec::with_capacity(slice.len());
            for pv in slice {
                if let Ok(jv) = gi.bridge_val_to_js(&ctx, pv) {
                    js_args.push(jv);
                }
            }
            let arg_refs: Vec<&JsValue> = js_args.iter().collect();
            match ctx.call(&cb_fn, None, &arg_refs) {
                Ok(rv) => {
                    let _ = ctx.drain_microtasks();
                    if !out_ret.is_null() && !rv.is_undefined() {
                        if let Ok((bv, _keep)) = gi.js_to_bridge_val(&rv) {
                            *out_ret = bv;
                        }
                    }
                }
                Err(e) => {
                    eprintln!("Gjs-GI signal callback error: {e}");
                }
            }
        }

        unsafe extern "C" fn sig_destroy(ud: *mut c_void) {
            if !ud.is_null() {
                drop(Box::from_raw(ud as *mut SignalCbState));
            }
        }

        let state = Box::new(SignalCbState {
            ctx_weak: ctx.downgrade(),
            gi_weak: Rc::downgrade(&self.inner),
            cb_handle: cb_fn.into_raw(),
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
                // Always acquire a fresh ref for the JS wrapper; caller frees its own GiBridgeVal.
                self.wrap_gobject(ctx, v.ptr_val, true)
            }
            GiBridgeValTag::Boxed => {
                let skey = if !v.str_val.is_null() {
                    Some(unsafe { CStr::from_ptr(v.str_val).to_string_lossy().into_owned() })
                } else {
                    None
                };
                let gtype_none = unsafe { gi_bridge_gtype_none() };
                let (ptr, owned) = if v.gtype_val != 0 && v.gtype_val != gtype_none && !v.ptr_val.is_null() {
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
            GiBridgeValTag::Pointer | GiBridgeValTag::Bytes => {
                if v.ptr_val.is_null() {
                    ctx.null()
                } else {
                    ctx.make_f64((v.ptr_val as usize) as f64)
                }
            }
        }
    }

    fn js_to_bridge_val(&self, v: &JsValue) -> EngineResult<(GiBridgeVal, Option<CString>)> {
        let ctx = v.context();
        let mut bv = GiBridgeVal::default();
        match v.kind() {
            GjsValueKind::Undefined | GjsValueKind::Invalid => {
                bv.tag = GiBridgeValTag::Void;
                Ok((bv, None))
            }
            GjsValueKind::Null => {
                bv.tag = GiBridgeValTag::Null;
                Ok((bv, None))
            }
            GjsValueKind::Bool => {
                bv.tag = GiBridgeValTag::Bool;
                bv.i64_val = if v.as_bool()? { 1 } else { 0 };
                Ok((bv, None))
            }
            GjsValueKind::Int32 => {
                bv.tag = GiBridgeValTag::Int64;
                bv.i64_val = v.as_i32()? as i64;
                Ok((bv, None))
            }
            GjsValueKind::Double => {
                bv.tag = GiBridgeValTag::Double;
                bv.f64_val = v.as_f64()?;
                Ok((bv, None))
            }
            GjsValueKind::String => {
                let s = v.as_string()?;
                let len = s.len();
                let cs = CString::new(s).unwrap_or_default();
                bv.tag = GiBridgeValTag::String;
                bv.str_val = cs.as_ptr() as *mut c_char;
                bv.len = len;
                Ok((bv, Some(cs)))
            }
            GjsValueKind::Object | GjsValueKind::Function | GjsValueKind::Array => {
                if let Ok(ptr) = ctx.get_native_ptr(v, CLASS_TAG_GOBJECT) {
                    bv.tag = GiBridgeValTag::GObject;
                    bv.ptr_val = ptr;
                    bv.gtype_val = unsafe { gi_bridge_gobject_get_type(ptr) };
                    Ok((bv, None))
                } else if let Ok(hp) = ctx.get_native_ptr(v, CLASS_TAG_BOXED) {
                    let holder = unsafe { &*(hp as *const BoxedHolder) };
                    bv.tag = GiBridgeValTag::Boxed;
                    bv.ptr_val = holder.ptr;
                    bv.gtype_val = holder.gtype;
                    Ok((bv, None))
                } else {
                    bv.tag = GiBridgeValTag::Null;
                    Ok((bv, None))
                }
            }
            _ => {
                bv.tag = GiBridgeValTag::Null;
                Ok((bv, None))
            }
        }
    }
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

fn build_enum_object(ctx: &EngineContext, namespace: &str, name: &str) -> EngineResult<JsValue> {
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
    Ok(obj)
}

/* ---------------- GLib Timer / Idle JS Callback Scheduling ---------------- */

struct SourceCbState {
    ctx_weak: WeakEngineContext,
    cb_handle: gjs_engine_abi::raw::GjsValueHandle,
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

        // 2. Gio.SimpleAction properties + notify::enabled + activate signal + disconnect
        let prop_script = r#"
            const events = [];
            const act = new Gio.SimpleAction({ name: 'save', enabled: true });
            if (act.name !== 'save' || act.enabled !== true) throw new Error('init props failed');
            const hid = act.connect('notify::enabled', () => {
                events.push('enabled=' + act.enabled);
            });
            act.enabled = false;
            act.disconnect(hid);
            act.enabled = true;
            events.join(',');
        "#;
        let out2 = ctx.eval_script(prop_script, "gobject_props.js").unwrap();
        assert_eq!(out2.as_string().unwrap(), "enabled=false");

        // 3. GObject.registerClass custom GType + Properties + Signals
        let sub_script = format!(
            r#"
            const MyCounter = GObject.registerClass({{
                GTypeName: 'GjsV8TestCounter_{suffix}',
                Properties: {{
                    'count': GObject.ParamSpec.int('count', 'Count', 'Counter',
                        GObject.ParamFlags.READWRITE, 0, 100, 5),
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
            const c = new MyCounter({{ count: 10 }});
            let seen = 0;
            c.connect('bumped', (_obj, val) => {{ seen = val; }});
            c.bump(7);
            c.count * 1000 + seen;
            "#
        );
        let out3 = ctx.eval_script(&sub_script, "gobject_subclass.js").unwrap();
        assert_eq!(out3.as_i32().unwrap(), 17017);

        // 4. GC finalization of GObject wrapper decrements refcount cleanly
        let raw_ptr: *mut c_void;
        {
            let a = ctx
                .eval_script("new Gio.SimpleAction({ name: 'gc-test' })", "gc1.js")
                .unwrap();
            raw_ptr = gi.unwrap_gobject(&ctx, &a).unwrap();
            // Add our own guard ref so we can inspect refcount safely after JS drops it
            gobject_ref(raw_ptr);
            assert_eq!(gobject_ref_count(raw_ptr), 2);
        }
        rt.gc(true).unwrap();
        assert_eq!(gobject_ref_count(raw_ptr), 1);
        gobject_unref(raw_ptr);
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
