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
pub const CLASS_TAG_GTYPE: u64 = 0x474A53_47545950;
pub const CLASS_TAG_PSPEC: u64 = 0x474A53_50535043;
pub const CLASS_TAG_EXPRESSION: u64 = 0x474A53_45585052;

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
        } else if namespace == "Gtk" {
            self.apply_gtk_overrides(ctx, &target_obj)?;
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

        if namespace == "Gio" {
            self.install_gio_dbus_namespace(ctx, &target_obj, &ns_proxy)?;
        }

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
                    r#"({
                        toString() {
                            return `[object GType for '${this.name}']`;
                        }
                    })"#,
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
                    enumerable: true,
                });
            })"#,
            "<gjs-gtype-name>",
        )?;
        let _ = ctx.call(&def_name, None, &[&obj, &name_js])?;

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

        obj.set_property("name", &ctx.make_string(name)?)?;
        obj.set_property("nick", &ctx.make_string(nick)?)?;
        obj.set_property("blurb", &ctx.make_string(blurb)?)?;
        obj.set_property("flags", &ctx.make_f64(flags as f64)?)?;
        obj.set_property("value_type", &self.wrap_gtype(ctx, value_type)?)?;
        obj.set_property("owner_type", &self.wrap_gtype(ctx, owner_type)?)?;
        obj.set_property("default_value", &def_js)?;
        Ok(obj)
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
            if bag.kind() == GjsValueKind::Object {
                let keys = ctx.own_keys(bag)?;
                for k in keys {
                    let v = bag.get_property(&k)?;
                    if let Some(ref jps) = jsobj_props {
                        let kebab = to_kebab_case(&k);
                        if let Some((_, map_h)) = jps.iter().find(|(kn, _)| *kn == kebab) {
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
            ctx.set_native_ptr(
                this_val,
                CLASS_TAG_GOBJECT,
                gobj,
                Some(gobject_finalizer),
                std::ptr::null_mut(),
            )?;
        }

        for (map_h, val) in jsobj_init {
            if let Ok(map_obj) = ctx.wrap_retained(map_h) {
                if let Ok(set_fn) = map_obj.get_property("set") {
                    let _ = ctx.call(&set_fn, Some(&map_obj), &[this_val, &val]);
                }
            }
        }
        Ok(())
    }

    fn install_gobject_base_methods(&self, ctx: &EngineContext, proto: &JsValue) -> EngineResult<()> {
        // _init(params) — constructs the underlying C GObject if not yet initialized
        // (supporting GJS `super._init(params)` in subclasses), or updates properties if already initialized.
        let gi_init = self.clone();
        let init_fn = ctx.make_function("_init", move |inv| {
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
            })"#,
            "<gjs-gobject-connect-object>",
        )?;
        let _ = ctx.call(&install_modern_helpers, None, &[proto])?;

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
            if !ok {
                drop(keepers_stack);
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }
            let js_ret = gi_emit.bridge_val_to_js(inv.ctx, &ret)?;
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
            if compiled_new == 0 {
                // Zero-initialize boxed/plain GIR structs that have no `new` constructor
                // (e.g. `new giCairo.RectangleInt()`).
                let c_ns2 = CString::new(ns_s.as_str()).unwrap_or_default();
                let c_owner2 = CString::new(name_s.as_str()).unwrap_or_default();
                let mut alloc_gt = 0u64;
                let raw_ptr = unsafe {
                    gi_bridge_struct_alloc_zero(c_ns2.as_ptr(), c_owner2.as_ptr(), &mut alloc_gt)
                };
                if !raw_ptr.is_null() {
                    let skey = format!("{ns_s}.{name_s}");
                    return gi.wrap_boxed(inv.ctx, alloc_gt, Some(&skey), raw_ptr, true);
                }
            }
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

        // Special struct overrides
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

        let gi = self.clone();
        let ctor = ctx.make_function(obj_name, move |inv| {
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

        // GJS per-class prototype overrides (lazy, zero startup cost until class is resolved)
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

                // ABI v3 zero-handle direct C fast accessors for bool / i32 / f64 properties!
                if has_fast_api && (val_type == t_bool || val_type == t_int || val_type == t_double) {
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
                        continue;
                    }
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
        is_gobject_owner: bool,
    ) -> EngineResult<JsValue> {
        let c_ns = CString::new(namespace).unwrap_or_default();
        let c_owner = owner.map(|s| CString::new(s).unwrap_or_default());
        let c_fn = CString::new(func_name).unwrap_or_default();

        // ABI v3 V8 Fast API (`v8::CFunction`) & zero-handle SpiderMonkey fast path
        // for zero-arg non-throwing INT64 GI leaf functions (e.g. GLib.get_monotonic_time, GLib.get_real_time)
        if !is_method && owner.is_none() && ctx.info().has_fast_api() {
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
        let needs_mainloop_drain = (namespace == "GLib" && owner == Some("MainLoop") && func_name == "run")
            || ((namespace == "Gio" || namespace == "Gtk") && owner == Some("Application") && func_name == "run");

        // ABI v3 zero-handle fast void method for 0-arg non-throwing void GObject methods
        if is_method && is_gobject_owner && !has_out && !has_async && !needs_mainloop_drain && ctx.info().has_fast_api() {
            if let Some(ref c_own) = c_owner {
                let raw_fn = unsafe {
                    gi_bridge_get_fast_void_method_0_fn_ptr(c_ns.as_ptr(), c_own.as_ptr(), c_fn.as_ptr())
                };
                if !raw_fn.is_null() {
                    let fn_addr = raw_fn as usize;
                    if let Ok(fast_m) = ctx.make_fast_void_method(func_name, CLASS_TAG_GOBJECT, move |ptr| unsafe {
                        gi_bridge_invoke_fast_void_method_0(ptr, fn_addr as *mut c_void);
                    }) {
                        return Ok(fast_m);
                    }
                }
            }
        }

        let fn_display = func_name.to_string();
        let gi = self.clone();

        // Fast-path closure for simple methods (no out args, no async cb, no mainloop drain)
        // Avoids zero-initializing 2KB of stack arrays on hot calls like `act.activate(null)`.
        if is_method && !has_out && !has_async && !needs_mainloop_drain && cfn_addr != 0 {
            return ctx.make_function(func_name, move |inv| {
                let cfn = cfn_addr as *const GiCompiledFunc;
                let instance_ptr = if let Ok(p) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_GOBJECT) {
                    p
                } else if let Ok(hp) = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_BOXED) {
                    unsafe { (*(hp as *const BoxedHolder)).ptr }
                } else {
                    return Err(EngineError::Status(
                        GjsStatus::ErrType,
                        format!("method {} called on non-native receiver", fn_display),
                    ));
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
            });
        }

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
            if !ok {
                drop(keepers_stack);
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
                ("TYPE_JSOBJECT", gi_bridge_gtype_pointer()),
            ]
        };
        for &(name, gt) in fundamental_types {
            gobj.set_property(name, &self.wrap_gtype(ctx, gt)?)?;
        }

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
            ("int", gi_bridge_gtype_int as unsafe extern "C" fn() -> u64),
            ("uint", gi_bridge_gtype_uint as unsafe extern "C" fn() -> u64),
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

        let gi_bool = self.clone();
        let ps_bool = ctx.make_function("boolean", move |inv| {
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 5 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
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
            let obj = inv.ctx.make_object()?;
            if let Ok(p) = inv.ctx.wrap_retained(ps_proto_h) {
                let _ = inv.ctx.set_prototype(&obj, &p);
            }
            if inv.args.len() >= 5 {
                obj.set_property("name", &inv.args[0])?;
                obj.set_property("nick", &inv.args[1])?;
                obj.set_property("blurb", &inv.args[2])?;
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
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            let vt = if let Some(t) = inv.args.get(4) {
                extract_gtype_from_js(t).unwrap_or_else(|| unsafe { gi_bridge_gtype_object() })
            } else {
                unsafe { gi_bridge_gtype_object() }
            };
            obj.set_property("value_type", &gi_obj.wrap_gtype(inv.ctx, vt)?)?;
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
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            let vt = inv
                .args
                .get(4)
                .and_then(extract_gtype_from_js)
                .unwrap_or(0);
            obj.set_property("value_type", &gi_box.wrap_gtype(inv.ctx, vt)?)?;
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
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            obj.set_property(
                "value_type",
                &gi_jso.wrap_gtype(inv.ctx, unsafe { gi_bridge_gtype_pointer() })?,
            )?;
            obj.set_property("__is_jsobject", &inv.ctx.make_bool(true)?)?;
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
                obj.set_property("blurb", &inv.args[2])?;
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
                obj.set_property("blurb", &inv.args[2])?;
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
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            if let Some(def) = inv.args.get(5) {
                obj.set_property("default_value", def)?;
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
                obj.set_property("blurb", &inv.args[2])?;
                obj.set_property("flags", &inv.args[3])?;
            }
            let vt = inv
                .args
                .get(4)
                .and_then(extract_gtype_from_js)
                .unwrap_or_else(|| unsafe { gi_bridge_gtype_param() });
            obj.set_property("value_type", &gi_param.wrap_gtype(inv.ctx, vt)?)?;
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
            let mut css_name_cstr: Option<CString> = None;
            let mut tmpl_res_cstr: Option<CString> = None;
            let mut tmpl_bytes_vec: Option<Vec<u8>> = None;
            let mut child_names: Vec<String> = Vec::new();
            let mut internal_child_names: Vec<String> = Vec::new();

            if let Some(meta) = meta_opt {
                if let Ok(tn) = meta.get_property("GTypeName") {
                    if tn.kind() == GjsValueKind::String {
                        type_name = tn.as_string()?;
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

            let c_tname = CString::new(type_name.as_str()).unwrap_or_default();
            let mut err: *mut c_char = std::ptr::null_mut();
            let gtype = unsafe {
                gi_bridge_register_gtype_ex(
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
                    if has_tmpl_def {
                        &tmpl_def
                    } else {
                        std::ptr::null()
                    },
                    &mut err,
                )
            };
            drop(child_cstrs);
            drop(ichild_cstrs);
            drop(css_name_cstr);
            drop(tmpl_res_cstr);
            drop(tmpl_bytes_vec);
            if gtype == 0 {
                let msg = unsafe { take_c_err(err) };
                return Err(EngineError::Status(GjsStatus::ErrException, msg));
            }

            klass.set_property("$gtype", &gi_reg.wrap_gtype(inv.ctx, gtype)?)?;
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
                gi_reg
                    .inner
                    .borrow_mut()
                    .class_protos_by_gtype
                    .insert(gtype, proto.clone().into_raw());
                gi_reg.install_gtype_property_accessors(inv.ctx, &proto, gtype)?;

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
                        const hasSymMeta =
                            klass[symGTypeName] !== undefined ||
                            klass[symProperties] !== undefined ||
                            klass[symSignals] !== undefined ||
                            klass[symInterfaces] !== undefined ||
                            klass[symGtkTemplate] !== undefined ||
                            klass[symGtkChildren] !== undefined ||
                            klass[symGtkInternalChildren] !== undefined ||
                            klass[symGtkCssName] !== undefined;
                        if (hasSymMeta) {
                            if (!meta) meta = {};
                            if (meta.GTypeName === undefined && klass[symGTypeName] !== undefined)
                                meta.GTypeName = klass[symGTypeName];
                            if (meta.Properties === undefined && klass[symProperties] !== undefined)
                                meta.Properties = klass[symProperties];
                            if (meta.Signals === undefined && klass[symSignals] !== undefined)
                                meta.Signals = klass[symSignals];
                            if (meta.Implements === undefined && klass[symInterfaces] !== undefined)
                                meta.Implements = klass[symInterfaces];
                            if (meta.Template === undefined && klass[symGtkTemplate] !== undefined)
                                meta.Template = klass[symGtkTemplate];
                            if (meta.Children === undefined && klass[symGtkChildren] !== undefined)
                                meta.Children = klass[symGtkChildren];
                            if (meta.InternalChildren === undefined && klass[symGtkInternalChildren] !== undefined)
                                meta.InternalChildren = klass[symGtkInternalChildren];
                            if (meta.CssName === undefined && klass[symGtkCssName] !== undefined)
                                meta.CssName = klass[symGtkCssName];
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
                if let Ok(jv) = gi.bridge_val_to_js(&ctx, pv) {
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
                    let kind = (vt.value_typeof)(raw_ctx, out_h);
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
                if let Ok(gt_ptr) = ctx.get_native_ptr(v, CLASS_TAG_GTYPE) {
                    bv.tag = GiBridgeValTag::GType;
                    bv.gtype_val = gt_ptr as usize as u64;
                    Ok((bv, BridgeKeeper::None))
                } else if let Ok(ptr) = ctx.get_native_ptr(v, CLASS_TAG_GOBJECT) {
                    bv.tag = GiBridgeValTag::GObject;
                    bv.ptr_val = ptr;
                    bv.gtype_val = unsafe { gi_bridge_gobject_get_type(ptr) };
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
                } else if let Ok(gt) = v.get_property("$gtype") {
                    if let Some(gt_u64) = extract_gtype_from_js(&gt) {
                        bv.tag = GiBridgeValTag::GType;
                        bv.gtype_val = gt_u64;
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
            let _ = obj.set_property("$gtype", &self.wrap_gtype(ctx, gtype)?);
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
        obj.set_property("blurb", &inv.args[2])?;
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
