//! Raw C ABI declarations matching `engine/include/gjs_engine_abi.h`.

use std::ffi::c_void;
use std::os::raw::c_char;

pub const GJS_ENGINE_ABI_VERSION: u32 = 5;
pub const GJS_VALUE_HANDLE_INVALID: GjsValueHandle = 0;

pub type GjsValueHandle = u64;

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GjsEngineKind {
    Unknown = 0,
    V8 = 1,
    SpiderMonkey = 2,
    GjsLegacy = 3,
}

pub const GJS_CAP_NONE: u32 = 0;
pub const GJS_CAP_VALUE_API: u32 = 1 << 0;
pub const GJS_CAP_ESM: u32 = 1 << 1;
pub const GJS_CAP_SYNTHETIC_MODULES: u32 = 1 << 2;
pub const GJS_CAP_PROMISES: u32 = 1 << 3;
pub const GJS_CAP_NATIVE_GJS_BUILTINS: u32 = 1 << 4;
pub const GJS_CAP_WEAK_FINALIZERS: u32 = 1 << 5;
pub const GJS_CAP_PROFILER: u32 = 1 << 6;
pub const GJS_CAP_DEBUGGER: u32 = 1 << 7;
pub const GJS_CAP_TYPED_ARRAYS: u32 = 1 << 8;
pub const GJS_CAP_FAST_API: u32 = 1 << 9;
pub const GJS_CAP_CDP_INSPECTOR: u32 = 1 << 10;
pub const GJS_CAP_LIVE_CDP_INSPECTOR: u32 = 1 << 11;

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GjsStatus {
    Ok = 0,
    ErrInvalidArg = 1,
    ErrException = 2,
    ErrModuleNotFound = 3,
    ErrType = 4,
    ErrUnsupported = 5,
    ErrInternal = 6,
    ErrCrossEngine = 7,
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GjsValueKind {
    Invalid = 0,
    Undefined = 1,
    Null = 2,
    Bool = 3,
    Int32 = 4,
    Double = 5,
    String = 6,
    Object = 7,
    Array = 8,
    Function = 9,
    Promise = 10,
    Error = 11,
    Uint8Array = 12,
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GjsErrorKind {
    Generic = 0,
    Type = 1,
    Range = 2,
    Reference = 3,
    Syntax = 4,
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GjsModuleResolutionKind {
    NotFound = 0,
    Source = 1,
    Synthetic = 2,
}

#[repr(C)]
pub struct GjsEngineRuntime {
    _private: [u8; 0],
}

#[repr(C)]
pub struct GjsEngineContext {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GjsOwnedString {
    pub data: *mut c_char,
    pub len: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GjsOwnedBytes {
    pub data: *mut u8,
    pub len: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GjsEngineInfo {
    pub abi_version: u32,
    pub kind: GjsEngineKind,
    pub caps: u32,
    pub engine_name: *const c_char,
    pub engine_version: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GjsRuntimeConfig {
    pub max_heap_bytes: usize,
    pub enable_diagnostics: bool,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct GjsMemoryStats {
    pub used_heap_bytes: usize,
    pub total_heap_bytes: usize,
    pub external_bytes: usize,
    pub gc_count: u64,
    pub live_handles: u64,
    pub live_native_objects: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GjsExceptionInfo {
    pub message: GjsOwnedString,
    pub stack: GjsOwnedString,
    pub filename: GjsOwnedString,
    pub line: u32,
    pub column: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GjsCallbackArgs {
    pub ctx: *mut GjsEngineContext,
    pub this_val: GjsValueHandle,
    pub argv: *const GjsValueHandle,
    pub argc: usize,
    pub is_construct: bool,
    pub userdata: *mut c_void,
}

pub type GjsNativeCallback =
    Option<unsafe extern "C" fn(args: *const GjsCallbackArgs, out_result: *mut GjsValueHandle) -> GjsStatus>;

pub type GjsFinalizerCallback =
    Option<unsafe extern "C" fn(native_ptr: *mut c_void, userdata: *mut c_void)>;

pub type GjsSyntheticExportSetter = Option<
    unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        export_name: *const c_char,
        value: GjsValueHandle,
        setter_ctx: *mut c_void,
    ) -> GjsStatus,
>;

pub type GjsSyntheticEvalCallback = Option<
    unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        canonical_specifier: *const c_char,
        set_export: GjsSyntheticExportSetter,
        setter_ctx: *mut c_void,
        userdata: *mut c_void,
    ) -> GjsStatus,
>;

#[repr(C)]
pub struct GjsResolvedModule {
    pub kind: GjsModuleResolutionKind,
    pub canonical_specifier: *mut c_char,
    pub source_utf8: *mut c_char,
    pub source_len: usize,
    pub export_names: *mut *mut c_char,
    pub export_count: usize,
    pub synthetic_eval: GjsSyntheticEvalCallback,
    pub synthetic_userdata: *mut c_void,
    pub release_fn: Option<unsafe extern "C" fn(self_: *mut GjsResolvedModule)>,
}

pub type GjsModuleResolveCallback = Option<
    unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        referrer: *const c_char,
        specifier: *const c_char,
        out_resolved: *mut GjsResolvedModule,
        userdata: *mut c_void,
    ) -> GjsStatus,
>;

pub type GjsUnhandledRejectionCallback = Option<
    unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        reason_utf8: *const c_char,
        stack_utf8: *const c_char,
        userdata: *mut c_void,
    ),
>;

pub type GjsInspectorSendCallback = Option<
    unsafe extern "C" fn(message_json: *const c_char, len: usize, userdata: *mut c_void),
>;

pub type GjsInspectorWaitMessageCallback = Option<
    unsafe extern "C" fn(
        out_msg: *mut *const c_char,
        out_len: *mut usize,
        userdata: *mut c_void,
    ) -> bool,
>;

pub type GjsInspectorRunIfWaitingCallback = Option<unsafe extern "C" fn(userdata: *mut c_void)>;

pub type GjsInspectorInterruptCallback =
    Option<unsafe extern "C" fn(ctx: *mut GjsEngineContext, userdata: *mut c_void)>;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GjsInspectorCallbacks {
    pub send_message: GjsInspectorSendCallback,
    pub wait_for_message: GjsInspectorWaitMessageCallback,
    pub run_if_waiting_for_debugger: GjsInspectorRunIfWaitingCallback,
    pub userdata: *mut c_void,
}

pub type GjsFastI64Fn0 = Option<unsafe extern "C" fn() -> i64>;
pub type GjsFastBoolGetter =
    Option<unsafe extern "C" fn(native_ptr: *mut c_void, userdata: *mut c_void) -> bool>;
pub type GjsFastBoolSetter =
    Option<unsafe extern "C" fn(native_ptr: *mut c_void, value: bool, userdata: *mut c_void)>;
pub type GjsFastI32Getter =
    Option<unsafe extern "C" fn(native_ptr: *mut c_void, userdata: *mut c_void) -> i32>;
pub type GjsFastI32Setter =
    Option<unsafe extern "C" fn(native_ptr: *mut c_void, value: i32, userdata: *mut c_void)>;
pub type GjsFastF64Getter =
    Option<unsafe extern "C" fn(native_ptr: *mut c_void, userdata: *mut c_void) -> f64>;
pub type GjsFastF64Setter =
    Option<unsafe extern "C" fn(native_ptr: *mut c_void, value: f64, userdata: *mut c_void)>;
pub type GjsFastVoidMethod =
    Option<unsafe extern "C" fn(native_ptr: *mut c_void, userdata: *mut c_void)>;

#[repr(C)]
pub struct GjsEngineVTable {
    pub abi_version: u32,

    pub get_engine_info: unsafe extern "C" fn(out_info: *mut GjsEngineInfo),
    pub free_string: unsafe extern "C" fn(s: GjsOwnedString),

    pub runtime_create: unsafe extern "C" fn(
        config: *const GjsRuntimeConfig,
        out_rt: *mut *mut GjsEngineRuntime,
    ) -> GjsStatus,
    pub runtime_destroy: unsafe extern "C" fn(rt: *mut GjsEngineRuntime),
    pub runtime_gc: unsafe extern "C" fn(rt: *mut GjsEngineRuntime, full: bool) -> GjsStatus,
    pub runtime_memory_stats: unsafe extern "C" fn(
        rt: *mut GjsEngineRuntime,
        out_stats: *mut GjsMemoryStats,
    ) -> GjsStatus,

    pub context_create: unsafe extern "C" fn(
        rt: *mut GjsEngineRuntime,
        out_ctx: *mut *mut GjsEngineContext,
    ) -> GjsStatus,
    pub context_destroy: unsafe extern "C" fn(ctx: *mut GjsEngineContext),
    pub context_global: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        out_global: *mut GjsValueHandle,
    ) -> GjsStatus,

    pub value_retain: unsafe extern "C" fn(ctx: *mut GjsEngineContext, h: GjsValueHandle) -> GjsStatus,
    pub value_release: unsafe extern "C" fn(ctx: *mut GjsEngineContext, h: GjsValueHandle),
    pub value_typeof: unsafe extern "C" fn(ctx: *mut GjsEngineContext, h: GjsValueHandle) -> GjsValueKind,

    pub value_make_undefined: unsafe extern "C" fn(ctx: *mut GjsEngineContext, out: *mut GjsValueHandle) -> GjsStatus,
    pub value_make_null: unsafe extern "C" fn(ctx: *mut GjsEngineContext, out: *mut GjsValueHandle) -> GjsStatus,
    pub value_make_bool: unsafe extern "C" fn(ctx: *mut GjsEngineContext, v: bool, out: *mut GjsValueHandle) -> GjsStatus,
    pub value_make_i32: unsafe extern "C" fn(ctx: *mut GjsEngineContext, v: i32, out: *mut GjsValueHandle) -> GjsStatus,
    pub value_make_f64: unsafe extern "C" fn(ctx: *mut GjsEngineContext, v: f64, out: *mut GjsValueHandle) -> GjsStatus,
    pub value_make_string: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        utf8: *const c_char,
        len: usize,
        out: *mut GjsValueHandle,
    ) -> GjsStatus,

    pub value_get_bool: unsafe extern "C" fn(ctx: *mut GjsEngineContext, h: GjsValueHandle, out: *mut bool) -> GjsStatus,
    pub value_get_i32: unsafe extern "C" fn(ctx: *mut GjsEngineContext, h: GjsValueHandle, out: *mut i32) -> GjsStatus,
    pub value_get_f64: unsafe extern "C" fn(ctx: *mut GjsEngineContext, h: GjsValueHandle, out: *mut f64) -> GjsStatus,
    pub value_get_string: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        h: GjsValueHandle,
        out: *mut GjsOwnedString,
    ) -> GjsStatus,
    pub value_to_string: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        h: GjsValueHandle,
        out: *mut GjsOwnedString,
    ) -> GjsStatus,

    pub value_make_object: unsafe extern "C" fn(ctx: *mut GjsEngineContext, out: *mut GjsValueHandle) -> GjsStatus,
    pub value_make_native_object: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        class_tag: u64,
        native_ptr: *mut c_void,
        finalizer: GjsFinalizerCallback,
        finalizer_userdata: *mut c_void,
        out: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub value_get_native_ptr: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        h: GjsValueHandle,
        expected_class_tag: u64,
        out_ptr: *mut *mut c_void,
    ) -> GjsStatus,
    pub value_set_native_ptr: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        h: GjsValueHandle,
        class_tag: u64,
        native_ptr: *mut c_void,
        finalizer: GjsFinalizerCallback,
        finalizer_userdata: *mut c_void,
    ) -> GjsStatus,

    pub value_make_array: unsafe extern "C" fn(ctx: *mut GjsEngineContext, len: usize, out: *mut GjsValueHandle) -> GjsStatus,
    pub array_length: unsafe extern "C" fn(ctx: *mut GjsEngineContext, arr: GjsValueHandle, out_len: *mut usize) -> GjsStatus,
    pub array_get: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        arr: GjsValueHandle,
        index: usize,
        out: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub array_set: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        arr: GjsValueHandle,
        index: usize,
        val: GjsValueHandle,
    ) -> GjsStatus,

    pub object_get_property: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        key: *const c_char,
        out: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub object_set_property: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        key: *const c_char,
        val: GjsValueHandle,
    ) -> GjsStatus,
    pub object_has_property: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        key: *const c_char,
        out: *mut bool,
    ) -> GjsStatus,
    pub object_define_accessor: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        key: *const c_char,
        getter: GjsNativeCallback,
        setter: GjsNativeCallback,
        userdata: *mut c_void,
        userdata_finalizer: GjsFinalizerCallback,
    ) -> GjsStatus,
    pub object_get_own_keys: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        out_array: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub object_set_prototype: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        proto: GjsValueHandle,
    ) -> GjsStatus,
    pub object_get_prototype: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        out_proto: *mut GjsValueHandle,
    ) -> GjsStatus,

    pub value_make_function: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        name: *const c_char,
        cb: GjsNativeCallback,
        userdata: *mut c_void,
        userdata_finalizer: GjsFinalizerCallback,
        out: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub value_call: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        func: GjsValueHandle,
        recv: GjsValueHandle,
        argc: usize,
        argv: *const GjsValueHandle,
        out_result: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub value_construct: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        ctor: GjsValueHandle,
        argc: usize,
        argv: *const GjsValueHandle,
        out_result: *mut GjsValueHandle,
    ) -> GjsStatus,

    pub eval_script: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        source: *const c_char,
        len: usize,
        filename: *const c_char,
        out_result: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub set_module_resolver: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        cb: GjsModuleResolveCallback,
        userdata: *mut c_void,
    ) -> GjsStatus,
    pub eval_module: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        source: *const c_char,
        len: usize,
        specifier: *const c_char,
        out_result: *mut GjsValueHandle,
    ) -> GjsStatus,

    pub has_exception: unsafe extern "C" fn(ctx: *mut GjsEngineContext) -> bool,
    pub take_exception: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        out_exc: *mut GjsExceptionInfo,
    ) -> GjsStatus,
    pub throw_error: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        kind: GjsErrorKind,
        message: *const c_char,
    ),

    pub promise_new: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        out_promise: *mut GjsValueHandle,
        out_resolve: *mut GjsValueHandle,
        out_reject: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub drain_microtasks: unsafe extern "C" fn(ctx: *mut GjsEngineContext) -> GjsStatus,

    pub free_bytes: unsafe extern "C" fn(bytes: GjsOwnedBytes),
    pub value_make_uint8_array: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        bytes: *const u8,
        len: usize,
        out: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub value_get_uint8_array: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        h: GjsValueHandle,
        out_buf: *mut GjsOwnedBytes,
    ) -> GjsStatus,
    pub value_instanceof: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        ctor: GjsValueHandle,
        out_bool: *mut bool,
    ) -> GjsStatus,
    pub profiler_start: unsafe extern "C" fn(
        rt: *mut GjsEngineRuntime,
        title: *const c_char,
    ) -> GjsStatus,
    pub profiler_stop: unsafe extern "C" fn(
        rt: *mut GjsEngineRuntime,
        out_json: *mut GjsOwnedString,
    ) -> GjsStatus,
    pub debugger_eval_inspect: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        expr: *const c_char,
        len: usize,
        out_json: *mut GjsOwnedString,
    ) -> GjsStatus,
    pub debugger_get_stack: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        out_json: *mut GjsOwnedString,
    ) -> GjsStatus,

    pub value_make_fast_i64_0: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        name: *const c_char,
        func: GjsFastI64Fn0,
        out: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub object_define_fast_bool_accessor: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        key: *const c_char,
        class_tag: u64,
        getter: GjsFastBoolGetter,
        setter: GjsFastBoolSetter,
        userdata: *mut c_void,
        userdata_finalizer: GjsFinalizerCallback,
    ) -> GjsStatus,
    pub object_define_fast_i32_accessor: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        key: *const c_char,
        class_tag: u64,
        getter: GjsFastI32Getter,
        setter: GjsFastI32Setter,
        userdata: *mut c_void,
        userdata_finalizer: GjsFinalizerCallback,
    ) -> GjsStatus,
    pub object_define_fast_f64_accessor: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        obj: GjsValueHandle,
        key: *const c_char,
        class_tag: u64,
        getter: GjsFastF64Getter,
        setter: GjsFastF64Setter,
        userdata: *mut c_void,
        userdata_finalizer: GjsFinalizerCallback,
    ) -> GjsStatus,
    pub value_make_fast_void_method: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        name: *const c_char,
        class_tag: u64,
        func: GjsFastVoidMethod,
        userdata: *mut c_void,
        userdata_finalizer: GjsFinalizerCallback,
        out: *mut GjsValueHandle,
    ) -> GjsStatus,
    pub inspector_cdp_dispatch: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        request_json: *const c_char,
        len: usize,
        out_response_json: *mut GjsOwnedString,
    ) -> GjsStatus,
    pub context_set_unhandled_rejection_callback: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        cb: GjsUnhandledRejectionCallback,
        userdata: *mut c_void,
    ) -> GjsStatus,
    pub inspector_attach: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        callbacks: *const GjsInspectorCallbacks,
        wait_for_debugger: bool,
    ) -> GjsStatus,
    pub inspector_detach: unsafe extern "C" fn(ctx: *mut GjsEngineContext),
    pub inspector_dispatch_message: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        message_json: *const c_char,
        len: usize,
    ) -> GjsStatus,
    pub inspector_reset_session: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        wait_for_debugger: bool,
    ) -> GjsStatus,
    pub inspector_schedule_pause: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        reason_utf8: *const c_char,
    ) -> GjsStatus,
    pub inspector_request_interrupt: unsafe extern "C" fn(
        ctx: *mut GjsEngineContext,
        cb: GjsInspectorInterruptCallback,
        userdata: *mut c_void,
    ) -> GjsStatus,
}

pub type GjsEngineAdapterEntryFn = unsafe extern "C" fn() -> *const GjsEngineVTable;
