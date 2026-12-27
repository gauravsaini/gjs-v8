//! Phase 6: Cross-Engine Compatibility & Interoperability Layer (`gjs-interop`).
//!
//! Enforces strict safety invariants between independent JavaScript engines
//! (e.g., Google V8 and Mozilla SpiderMonkey) running in the same process:
//! 1. Raw JS objects/handles are NEVER shared across engine boundaries.
//! 2. Shared native `GObject*` instances are bridged explicitly via `SharedGObjectBridge`
//!    with deterministic `g_object_ref` / `g_object_unref` ownership.
//! 3. Structured values cross boundaries via a pure, cycle-bounded `TransferValue` IR.
//! 4. Cross-engine callbacks acquire an exclusive execution guard so two engines
//!    never execute simultaneously within the same context, and translate exceptions
//!    cleanly without leaking source handles.

use gjs_engine_abi::raw::{GjsErrorKind, GjsStatus, GjsValueHandle, GjsValueKind};
use gjs_engine_abi::{EngineContext, EngineError, EngineResult, JsValue, WeakEngineContext};
use gjs_gi::{gobject_ref, gobject_unref, GiContextState, CLASS_TAG_GOBJECT};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt;
use std::rc::Rc;

const MAX_TRANSFER_DEPTH: usize = 32;

/// Opaque token identifying a native `GObject*` registered in `SharedGObjectBridge`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SharedObjectToken(pub u64);

#[derive(Debug, Clone)]
pub enum InteropError {
    RawJsObjectForbidden(String),
    UnknownToken(SharedObjectToken),
    MaxDepthExceeded(usize),
    SimultaneousExecution(String),
    Engine(EngineError),
}

impl fmt::Display for InteropError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InteropError::RawJsObjectForbidden(msg) => {
                write!(f, "raw JS object cannot be shared across engines: {msg}")
            }
            InteropError::UnknownToken(tok) => {
                write!(f, "unknown shared GObject token {}", tok.0)
            }
            InteropError::MaxDepthExceeded(d) => {
                write!(f, "cross-engine value transfer exceeded max depth {d}")
            }
            InteropError::SimultaneousExecution(msg) => {
                write!(f, "simultaneous execution violation: {msg}")
            }
            InteropError::Engine(e) => write!(f, "engine error: {e}"),
        }
    }
}

impl std::error::Error for InteropError {}

impl From<EngineError> for InteropError {
    fn from(value: EngineError) -> Self {
        InteropError::Engine(value)
    }
}

pub type InteropResult<T> = Result<T, InteropError>;

/// Deterministic native `GObject*` registry shared across engine contexts.
/// Holds exactly one `g_object_ref` per registered token and releases all
/// remaining references deterministically on `release()` or `Drop`.
#[derive(Clone, Default)]
pub struct SharedGObjectBridge {
    inner: Rc<RefCell<BridgeInner>>,
}

#[derive(Default)]
struct BridgeInner {
    next_id: u64,
    objects: HashMap<u64, *mut c_void>,
}

impl Drop for BridgeInner {
    fn drop(&mut self) {
        for (_, ptr) in self.objects.drain() {
            if !ptr.is_null() {
                gobject_unref(ptr);
            }
        }
    }
}

impl SharedGObjectBridge {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.inner.borrow().objects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.borrow().objects.is_empty()
    }

    /// Export a JS-wrapped `GObject*` from `ctx` into the bridge, acquiring a
    /// strong native reference (`g_object_ref`). Rejects non-GObject raw JS values.
    pub fn export_gobject(
        &self,
        ctx: &EngineContext,
        val: &JsValue,
    ) -> InteropResult<SharedObjectToken> {
        let ptr = ctx.get_native_ptr(val, CLASS_TAG_GOBJECT).map_err(|e| match e {
            EngineError::CrossEngine(m) => InteropError::Engine(EngineError::CrossEngine(m)),
            _ => InteropError::RawJsObjectForbidden(
                "value is not a native GObject wrapper".into(),
            ),
        })?;
        if ptr.is_null() {
            return Err(InteropError::RawJsObjectForbidden("null native pointer".into()));
        }
        gobject_ref(ptr);
        let mut inner = self.inner.borrow_mut();
        inner.next_id += 1;
        let id = inner.next_id;
        inner.objects.insert(id, ptr);
        Ok(SharedObjectToken(id))
    }

    /// Import a previously exported `SharedObjectToken` into `target_ctx`,
    /// creating a fresh engine-native wrapper in `target_ctx` backed by the SAME
    /// underlying `GObject*` (with its own `g_object_ref`).
    pub fn import_gobject(
        &self,
        target_ctx: &EngineContext,
        target_gi: &GiContextState,
        token: SharedObjectToken,
    ) -> InteropResult<JsValue> {
        let ptr = self
            .inner
            .borrow()
            .objects
            .get(&token.0)
            .copied()
            .ok_or(InteropError::UnknownToken(token))?;
        let wrapped = target_gi.wrap_gobject(target_ctx, ptr, true)?;
        Ok(wrapped)
    }

    /// Explicitly release a token and drop the bridge's strong `GObject` reference.
    pub fn release(&self, token: SharedObjectToken) -> bool {
        if let Some(ptr) = self.inner.borrow_mut().objects.remove(&token.0) {
            if !ptr.is_null() {
                gobject_unref(ptr);
            }
            true
        } else {
            false
        }
    }

    /// Inspect raw native pointer for diagnostics/testing.
    pub fn raw_ptr(&self, token: SharedObjectToken) -> Option<*mut c_void> {
        self.inner.borrow().objects.get(&token.0).copied()
    }
}

/// Pure, engine-neutral value transfer IR for explicit cross-engine conversion.
#[derive(Debug, Clone, PartialEq)]
pub enum TransferValue {
    Undefined,
    Null,
    Bool(bool),
    Int32(i32),
    Double(f64),
    String(String),
    Array(Vec<TransferValue>),
    Object(Vec<(String, TransferValue)>),
    SharedGObject(SharedObjectToken),
}

/// Export a JS value from `source_ctx` into pure `TransferValue` IR.
/// Functions, Promises, and cyclic objects > `MAX_TRANSFER_DEPTH` are explicitly rejected.
pub fn export_value(
    source_ctx: &EngineContext,
    bridge: &SharedGObjectBridge,
    val: &JsValue,
) -> InteropResult<TransferValue> {
    export_value_rec(source_ctx, bridge, val, 0)
}

fn export_value_rec(
    ctx: &EngineContext,
    bridge: &SharedGObjectBridge,
    val: &JsValue,
    depth: usize,
) -> InteropResult<TransferValue> {
    if depth > MAX_TRANSFER_DEPTH {
        return Err(InteropError::MaxDepthExceeded(MAX_TRANSFER_DEPTH));
    }
    // Check cross-engine handle ownership first via get_native_ptr / value_typeof
    match ctx.get_native_ptr(val, CLASS_TAG_GOBJECT) {
        Ok(_) => {
            let tok = bridge.export_gobject(ctx, val)?;
            return Ok(TransferValue::SharedGObject(tok));
        }
        Err(EngineError::CrossEngine(m)) => {
            return Err(InteropError::Engine(EngineError::CrossEngine(m)));
        }
        Err(_) => {}
    }

    match val.kind() {
        GjsValueKind::Undefined => Ok(TransferValue::Undefined),
        GjsValueKind::Null => Ok(TransferValue::Null),
        GjsValueKind::Bool => Ok(TransferValue::Bool(val.as_bool()?)),
        GjsValueKind::Int32 => Ok(TransferValue::Int32(val.as_i32()?)),
        GjsValueKind::Double => Ok(TransferValue::Double(val.as_f64()?)),
        GjsValueKind::String => Ok(TransferValue::String(val.as_string()?)),
        GjsValueKind::Array => {
            let len = val.array_length()?;
            let mut items = Vec::with_capacity(len);
            for i in 0..len {
                let elem = val.array_get(i)?;
                items.push(export_value_rec(ctx, bridge, &elem, depth + 1)?);
            }
            Ok(TransferValue::Array(items))
        }
        GjsValueKind::Object => {
            let keys = ctx.own_keys(val)?;
            let mut entries = Vec::with_capacity(keys.len());
            for k in keys {
                let pv = ctx.get_property(val, &k)?;
                let tv = export_value_rec(ctx, bridge, &pv, depth + 1)?;
                entries.push((k, tv));
            }
            Ok(TransferValue::Object(entries))
        }
        GjsValueKind::Function => Err(InteropError::RawJsObjectForbidden(
            "raw JS functions must be bridged explicitly via CrossEngineCallback".into(),
        )),
        GjsValueKind::Promise => Err(InteropError::RawJsObjectForbidden(
            "raw JS Promises cannot cross engines directly".into(),
        )),
        other => Err(InteropError::RawJsObjectForbidden(format!(
            "unsupported cross-engine value kind {:?}",
            other
        ))),
    }
}

/// Import a pure `TransferValue` IR into `target_ctx`.
pub fn import_value(
    target_ctx: &EngineContext,
    target_gi: &GiContextState,
    bridge: &SharedGObjectBridge,
    tv: &TransferValue,
) -> InteropResult<JsValue> {
    match tv {
        TransferValue::Undefined => Ok(target_ctx.undefined()?),
        TransferValue::Null => Ok(target_ctx.null()?),
        TransferValue::Bool(b) => Ok(target_ctx.make_bool(*b)?),
        TransferValue::Int32(i) => Ok(target_ctx.make_i32(*i)?),
        TransferValue::Double(d) => Ok(target_ctx.make_f64(*d)?),
        TransferValue::String(s) => Ok(target_ctx.make_string(s)?),
        TransferValue::Array(items) => {
            let arr = target_ctx.make_array(items.len())?;
            for (i, item) in items.iter().enumerate() {
                let jv = import_value(target_ctx, target_gi, bridge, item)?;
                arr.array_set(i, &jv)?;
            }
            Ok(arr)
        }
        TransferValue::Object(entries) => {
            let obj = target_ctx.make_object()?;
            for (k, v) in entries {
                let jv = import_value(target_ctx, target_gi, bridge, v)?;
                obj.set_property(k, &jv)?;
            }
            Ok(obj)
        }
        TransferValue::SharedGObject(tok) => bridge.import_gobject(target_ctx, target_gi, *tok),
    }
}

/// Per-context exclusivity lock enforcing that no two engines execute
/// simultaneously within the same context (and guarding against re-entrant races).
#[derive(Clone, Default)]
pub struct ContextExecutionLock {
    busy: Rc<Cell<bool>>,
}

pub struct ExecutionGuard {
    busy: Rc<Cell<bool>>,
}

impl Drop for ExecutionGuard {
    fn drop(&mut self) {
        self.busy.set(false);
    }
}

impl ContextExecutionLock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enter(&self, label: &str) -> InteropResult<ExecutionGuard> {
        if self.busy.get() {
            return Err(InteropError::SimultaneousExecution(format!(
                "context '{}' is already executing",
                label
            )));
        }
        self.busy.set(true);
        Ok(ExecutionGuard {
            busy: self.busy.clone(),
        })
    }
}

/// Bridge a JS function owned by `source_ctx` as a callable JS function inside
/// `target_ctx` with explicit `TransferValue` marshaling, microtask draining,
/// exclusivity locking, and exception boundary translation.
pub fn bridge_callback(
    name: &str,
    source_ctx: &EngineContext,
    source_gi: &GiContextState,
    source_lock: &ContextExecutionLock,
    source_fn: JsValue,
    target_ctx: &EngineContext,
    target_gi: &GiContextState,
    bridge: &SharedGObjectBridge,
) -> EngineResult<JsValue> {
    if source_fn.kind() != GjsValueKind::Function {
        return Err(EngineError::Status(
            GjsStatus::ErrType,
            "bridge_callback requires a JS function".into(),
        ));
    }

    struct WeakFnRef {
        ctx_weak: WeakEngineContext,
        handle: GjsValueHandle,
    }
    impl Drop for WeakFnRef {
        fn drop(&mut self) {
            if let Some(ctx) = self.ctx_weak.upgrade() {
                unsafe {
                    (ctx.vt().value_release)(ctx.raw(), self.handle);
                }
            }
        }
    }

    let weak_fn = WeakFnRef {
        ctx_weak: source_ctx.downgrade(),
        handle: source_fn.into_raw(),
    };
    let src_gi = source_gi.clone();
    let src_lock = source_lock.clone();
    let tgt_gi = target_gi.clone();
    let shared_bridge = bridge.clone();
    let cb_name = name.to_string();

    target_ctx.make_function(name, move |inv| {
        let Some(src_ctx) = weak_fn.ctx_weak.upgrade() else {
            let msg = format!("[cross-engine boundary: {}] source engine context was destroyed", cb_name);
            inv.ctx.throw_error(GjsErrorKind::Generic, &msg);
            return Err(EngineError::Status(GjsStatus::ErrException, msg));
        };
        let source_fn = src_ctx.wrap_retained(weak_fn.handle)?;
        // 1. Export all arguments from target_ctx -> TransferValue IR
        let mut transferred_args = Vec::with_capacity(inv.args.len());
        for a in &inv.args {
            let tv = export_value(inv.ctx, &shared_bridge, a).map_err(|e| {
                inv.ctx.throw_error(GjsErrorKind::Type, &e.to_string());
                EngineError::Status(GjsStatus::ErrException, e.to_string())
            })?;
            transferred_args.push(tv);
        }

        // 2. Acquire exclusive execution guard on source context
        let _guard = src_lock.enter(&cb_name).map_err(|e| {
            inv.ctx.throw_error(GjsErrorKind::Generic, &e.to_string());
            EngineError::Status(GjsStatus::ErrException, e.to_string())
        })?;

        // 3. Import arguments into source_ctx and invoke source_fn
        let mut src_args = Vec::with_capacity(transferred_args.len());
        for tv in &transferred_args {
            let v = import_value(&src_ctx, &src_gi, &shared_bridge, tv).map_err(|e| {
                inv.ctx.throw_error(GjsErrorKind::Generic, &e.to_string());
                EngineError::Status(GjsStatus::ErrException, e.to_string())
            })?;
            src_args.push(v);
        }
        let arg_refs: Vec<&JsValue> = src_args.iter().collect();

        let src_result = match src_ctx.call(&source_fn, None, &arg_refs) {
            Ok(v) => {
                let _ = src_ctx.drain_microtasks();
                v
            }
            Err(err) => {
                let boundary_msg = format!("[cross-engine boundary: {}] {}", cb_name, err);
                inv.ctx.throw_error(GjsErrorKind::Generic, &boundary_msg);
                return Err(EngineError::Status(GjsStatus::ErrException, boundary_msg));
            }
        };

        // 4. Export return value from source_ctx -> TransferValue -> import into target_ctx
        let ret_tv = export_value(&src_ctx, &shared_bridge, &src_result).map_err(|e| {
            inv.ctx.throw_error(GjsErrorKind::Type, &e.to_string());
            EngineError::Status(GjsStatus::ErrException, e.to_string())
        })?;
        drop(_guard);

        let tgt_val = import_value(inv.ctx, &tgt_gi, &shared_bridge, &ret_tv).map_err(|e| {
            inv.ctx.throw_error(GjsErrorKind::Generic, &e.to_string());
            EngineError::Status(GjsStatus::ErrException, e.to_string())
        })?;
        Ok(tgt_val)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gjs_engine_abi::{AdapterLibrary, EngineRuntime};
    use gjs_gi::gobject_ref_count;
    use std::path::PathBuf;

    fn adapter_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../build/adapters")
            .join(name)
    }

    #[test]
    fn cross_engine_shared_gobject_and_callbacks_v8_spidermonkey() {
        let v8_lib = AdapterLibrary::load(adapter_path("libgjs_adapter_v8.so")).unwrap();
        let sm_lib = AdapterLibrary::load(adapter_path("libgjs_adapter_spidermonkey.so")).unwrap();

        let rt_v8 = EngineRuntime::new(v8_lib, 0, false).unwrap();
        let rt_sm = EngineRuntime::new(sm_lib, 0, false).unwrap();

        let bridge = SharedGObjectBridge::new();
        let raw_gobj_ptr: *mut c_void;

        {
            let ctx_v8 = rt_v8.create_context().unwrap();
            let ctx_sm = rt_sm.create_context().unwrap();
            let gi_v8 = GiContextState::new();
            let gi_sm = GiContextState::new();
            let lock_v8 = ContextExecutionLock::new();
            let lock_sm = ContextExecutionLock::new();

            let gio_v8 = gi_v8.load_namespace(&ctx_v8, "Gio", Some("2.0")).unwrap();
            ctx_v8.global().unwrap().set_property("Gio", &gio_v8).unwrap();
            let gio_sm = gi_sm.load_namespace(&ctx_sm, "Gio", Some("2.0")).unwrap();
            ctx_sm.global().unwrap().set_property("Gio", &gio_sm).unwrap();

            // 1. Create a Gio.SimpleAction inside V8, export via SharedGObjectBridge, import into SpiderMonkey
            let act_v8 = ctx_v8
                .eval_script("new Gio.SimpleAction({ name: 'shared-op', enabled: true })", "v8.js")
                .unwrap();
            let tok = bridge.export_gobject(&ctx_v8, &act_v8).unwrap();
            raw_gobj_ptr = bridge.raw_ptr(tok).unwrap();
            gobject_ref(raw_gobj_ptr); // test sentinel ref

            let act_sm = bridge.import_gobject(&ctx_sm, &gi_sm, tok).unwrap();
            ctx_v8.global().unwrap().set_property("sharedAct", &act_v8).unwrap();
            ctx_sm.global().unwrap().set_property("sharedAct", &act_sm).unwrap();

            // Attach notify::enabled signal listener inside SpiderMonkey!
            ctx_sm
                .eval_script(
                    "globalThis.smEvents = []; sharedAct.connect('notify::enabled', () => smEvents.push(sharedAct.enabled));",
                    "sm_listen.js",
                )
                .unwrap();

            // Mutate property in V8 -> SpiderMonkey sees updated value AND signal fired!
            ctx_v8.eval_script("sharedAct.enabled = false;", "v8_mut.js").unwrap();
            let sm_check = ctx_sm
                .eval_script(
                    "sharedAct.name + ':' + sharedAct.enabled + ':' + smEvents.join(',')",
                    "sm_check.js",
                )
                .unwrap();
            assert_eq!(sm_check.as_string().unwrap(), "shared-op:false:false");

            // 2. Reject exporting a raw non-GObject JS object via export_gobject
            let raw_js = ctx_v8.eval_script("({ a: 1 })", "raw.js").unwrap();
            assert!(matches!(
                bridge.export_gobject(&ctx_v8, &raw_js),
                Err(InteropError::RawJsObjectForbidden(_))
            ));

            // 3. Reject passing raw V8 handle into SpiderMonkey directly
            let cross_err = ctx_sm.global().unwrap().set_property("illegal", &act_v8);
            assert!(matches!(cross_err, Err(EngineError::CrossEngine(_))));

            // 4. Explicit TransferValue round-trip (V8 -> TransferValue -> SpiderMonkey)
            let complex_v8 = ctx_v8
                .eval_script("({ label: 'hello', nums: [1, 2, 3], ok: true, act: sharedAct })", "tv.js")
                .unwrap();
            let tv = export_value(&ctx_v8, &bridge, &complex_v8).unwrap();
            let complex_sm = import_value(&ctx_sm, &gi_sm, &bridge, &tv).unwrap();
            ctx_sm.global().unwrap().set_property("transferred", &complex_sm).unwrap();
            let tv_ok = ctx_sm
                .eval_script(
                    "transferred.label === 'hello' && transferred.nums[2] === 3 && transferred.act.name === 'shared-op'",
                    "tv_check.js",
                )
                .unwrap();
            assert!(tv_ok.as_bool().unwrap());

            // 5. Cross-engine callback: SpiderMonkey calls a V8 function & V8 calls a SpiderMonkey function
            let v8_fn = ctx_v8
                .eval_script("(x, obj) => ({ doubled: x * 2, tag: obj.tag + '!' })", "v8_cb.js")
                .unwrap();
            let bridged_v8_in_sm = bridge_callback(
                "callV8",
                &ctx_v8,
                &gi_v8,
                &lock_v8,
                v8_fn,
                &ctx_sm,
                &gi_sm,
                &bridge,
            )
            .unwrap();
            ctx_sm.global().unwrap().set_property("callV8", &bridged_v8_in_sm).unwrap();
            let cb_res = ctx_sm
                .eval_script("const r = callV8(21, { tag: 'ok' }); r.doubled + ':' + r.tag", "sm_call.js")
                .unwrap();
            assert_eq!(cb_res.as_string().unwrap(), "42:ok!");

            // 6. Cross-engine exception boundary (V8 throws -> SpiderMonkey catches cleanly!)
            let v8_throw = ctx_v8
                .eval_script("() => { throw new Error('v8-boom'); }", "v8_err.js")
                .unwrap();
            let bridged_throw = bridge_callback(
                "v8Boom",
                &ctx_v8,
                &gi_v8,
                &lock_v8,
                v8_throw,
                &ctx_sm,
                &gi_sm,
                &bridge,
            )
            .unwrap();
            ctx_sm.global().unwrap().set_property("v8Boom", &bridged_throw).unwrap();
            let caught = ctx_sm
                .eval_script("try { v8Boom(); 'no'; } catch (e) { e.message; }", "sm_catch.js")
                .unwrap();
            assert!(caught.as_string().unwrap().contains("v8-boom"));

            // 7. Reverse direction: V8 calls SpiderMonkey callback
            let sm_fn = ctx_sm.eval_script("(s) => 'from-sm:' + s", "sm_cb.js").unwrap();
            let bridged_sm_in_v8 = bridge_callback(
                "callSM",
                &ctx_sm,
                &gi_sm,
                &lock_sm,
                sm_fn,
                &ctx_v8,
                &gi_v8,
                &bridge,
            )
            .unwrap();
            ctx_v8.global().unwrap().set_property("callSM", &bridged_sm_in_v8).unwrap();
            let rev_res = ctx_v8.eval_script("callSM('hi')", "v8_call.js").unwrap();
            assert_eq!(rev_res.as_string().unwrap(), "from-sm:hi");

            // 8. Exclusivity lock rejects simultaneous execution on same context
            let _g = lock_v8.enter("v8").unwrap();
            assert!(matches!(
                lock_v8.enter("v8"),
                Err(InteropError::SimultaneousExecution(_))
            ));
        }

        // Release all tokens in bridge and GC both engines -> sentinel refcount must return to 1!
        drop(bridge);
        rt_v8.gc(true).unwrap();
        rt_sm.gc(true).unwrap();
        assert_eq!(gobject_ref_count(raw_gobj_ptr), 1);
        gobject_unref(raw_gobj_ptr);
    }
}
