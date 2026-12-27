/*
 * GJS-V8 Engine-Neutral C ABI
 *
 * Pure C11 contract between the Rust runtime manager (or C/C++ consumers)
 * and pluggable JavaScript engine adapters (Google V8, Mozilla SpiderMonkey,
 * and retained legacy libgjs).
 *
 * INVARIANT: Zero V8, SpiderMonkey, or GLib types may ever appear in this file.
 */
#ifndef GJS_ENGINE_ABI_H
#define GJS_ENGINE_ABI_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define GJS_ENGINE_ABI_VERSION 5u

typedef enum GjsEngineKind {
    GJS_ENGINE_UNKNOWN = 0,
    GJS_ENGINE_V8 = 1,
    GJS_ENGINE_SPIDERMONKEY = 2,
    GJS_ENGINE_GJS_LEGACY = 3
} GjsEngineKind;

typedef enum GjsEngineCaps {
    GJS_CAP_NONE = 0,
    GJS_CAP_VALUE_API = 1u << 0,
    GJS_CAP_ESM = 1u << 1,
    GJS_CAP_SYNTHETIC_MODULES = 1u << 2,
    GJS_CAP_PROMISES = 1u << 3,
    GJS_CAP_NATIVE_GJS_BUILTINS = 1u << 4,
    GJS_CAP_WEAK_FINALIZERS = 1u << 5,
    GJS_CAP_PROFILER = 1u << 6,
    GJS_CAP_DEBUGGER = 1u << 7,
    GJS_CAP_TYPED_ARRAYS = 1u << 8,
    GJS_CAP_FAST_API = 1u << 9,
    GJS_CAP_CDP_INSPECTOR = 1u << 10,
    GJS_CAP_LIVE_CDP_INSPECTOR = 1u << 11
} GjsEngineCaps;

typedef enum GjsStatus {
    GJS_OK = 0,
    GJS_ERR_INVALID_ARG = 1,
    GJS_ERR_EXCEPTION = 2,
    GJS_ERR_MODULE_NOT_FOUND = 3,
    GJS_ERR_TYPE = 4,
    GJS_ERR_UNSUPPORTED = 5,
    GJS_ERR_INTERNAL = 6,
    GJS_ERR_CROSS_ENGINE = 7
} GjsStatus;

typedef enum GjsValueKind {
    GJS_VAL_INVALID = 0,
    GJS_VAL_UNDEFINED = 1,
    GJS_VAL_NULL = 2,
    GJS_VAL_BOOL = 3,
    GJS_VAL_INT32 = 4,
    GJS_VAL_DOUBLE = 5,
    GJS_VAL_STRING = 6,
    GJS_VAL_OBJECT = 7,
    GJS_VAL_ARRAY = 8,
    GJS_VAL_FUNCTION = 9,
    GJS_VAL_PROMISE = 10,
    GJS_VAL_ERROR = 11,
    GJS_VAL_UINT8_ARRAY = 12
} GjsValueKind;

typedef enum GjsErrorKind {
    GJS_ERROR_GENERIC = 0,
    GJS_ERROR_TYPE = 1,
    GJS_ERROR_RANGE = 2,
    GJS_ERROR_REFERENCE = 3,
    GJS_ERROR_SYNTAX = 4
} GjsErrorKind;

typedef enum GjsModuleResolutionKind {
    GJS_MOD_NOT_FOUND = 0,
    GJS_MOD_SOURCE = 1,
    GJS_MOD_SYNTHETIC = 2
} GjsModuleResolutionKind;

/* Opaque engine-neutral runtime and context handles. */
typedef struct GjsEngineRuntime GjsEngineRuntime;
typedef struct GjsEngineContext GjsEngineContext;

/*
 * Opaque JS value handle owned by a specific GjsEngineContext.
 * Layout: upper 24 bits = globally unique non-zero context_id;
 *         lower 40 bits = context-local handle_id (non-zero).
 * 0 represents an invalid/empty handle.
 */
typedef uint64_t GjsValueHandle;
#define GJS_VALUE_HANDLE_INVALID ((GjsValueHandle)0u)

static inline GjsValueHandle gjs_handle_make(uint32_t context_id, uint64_t local_id) {
    return (((uint64_t)(context_id & 0xFFFFFFu)) << 40) | (local_id & 0xFFFFFFFFFFull);
}

static inline uint32_t gjs_handle_context_id(GjsValueHandle handle) {
    return (uint32_t)((handle >> 40) & 0xFFFFFFu);
}

static inline uint64_t gjs_handle_local_id(GjsValueHandle handle) {
    return (uint64_t)(handle & 0xFFFFFFFFFFull);
}

/* UTF-8 string allocated by the adapter; always release with vtable->free_string. */
typedef struct GjsOwnedString {
    char* data;
    size_t len;
} GjsOwnedString;

/* Raw byte buffer allocated by the adapter; always release with vtable->free_bytes. */
typedef struct GjsOwnedBytes {
    uint8_t* data;
    size_t len;
} GjsOwnedBytes;

typedef struct GjsEngineInfo {
    uint32_t abi_version;
    GjsEngineKind kind;
    uint32_t caps;
    const char* engine_name;
    const char* engine_version;
} GjsEngineInfo;

typedef struct GjsRuntimeConfig {
    size_t max_heap_bytes;
    bool enable_diagnostics;
} GjsRuntimeConfig;

typedef struct GjsMemoryStats {
    size_t used_heap_bytes;
    size_t total_heap_bytes;
    size_t external_bytes;
    uint64_t gc_count;
    uint64_t live_handles;
    uint64_t live_native_objects;
} GjsMemoryStats;

typedef struct GjsExceptionInfo {
    GjsOwnedString message;
    GjsOwnedString stack;
    GjsOwnedString filename;
    uint32_t line;
    uint32_t column;
} GjsExceptionInfo;

/* Arguments passed from JS into a native host callback.
 * Handles in `this_val` and `argv[0..argc]` are borrowed for the duration
 * of the callback; call `value_retain` if you need to keep any handle after return.
 * On return, if `*out_result != 0`, ownership of that handle transfers to the
 * adapter (which extracts its value and releases the handle).
 */
typedef struct GjsCallbackArgs {
    GjsEngineContext* ctx;
    GjsValueHandle this_val;
    const GjsValueHandle* argv;
    size_t argc;
    bool is_construct;
    void* userdata;
} GjsCallbackArgs;

typedef GjsStatus (*GjsNativeCallback)(const GjsCallbackArgs* args,
                                       GjsValueHandle* out_result);

typedef void (*GjsFinalizerCallback)(void* native_ptr, void* userdata);

typedef GjsStatus (*GjsSyntheticExportSetter)(GjsEngineContext* ctx,
                                              const char* export_name,
                                              GjsValueHandle value,
                                              void* setter_ctx);

typedef GjsStatus (*GjsSyntheticEvalCallback)(GjsEngineContext* ctx,
                                              const char* canonical_specifier,
                                              GjsSyntheticExportSetter set_export,
                                              void* setter_ctx,
                                              void* userdata);

typedef struct GjsResolvedModule {
    GjsModuleResolutionKind kind;
    char* canonical_specifier;
    char* source_utf8;
    size_t source_len;
    char** export_names;
    size_t export_count;
    GjsSyntheticEvalCallback synthetic_eval;
    void* synthetic_userdata;
    void (*release_fn)(struct GjsResolvedModule* self);
} GjsResolvedModule;

typedef GjsStatus (*GjsModuleResolveCallback)(GjsEngineContext* ctx,
                                              const char* referrer,
                                              const char* specifier,
                                              GjsResolvedModule* out_resolved,
                                              void* userdata);

typedef void (*GjsUnhandledRejectionCallback)(GjsEngineContext* ctx,
                                              const char* reason_utf8,
                                              const char* stack_utf8,
                                              void* userdata);

/* ABI v5: Live bidirectional Chrome DevTools Protocol (CDP) Inspector host callbacks. */
typedef void (*GjsInspectorSendCallback)(const char* message_json,
                                         size_t len,
                                         void* userdata);

typedef bool (*GjsInspectorWaitMessageCallback)(const char** out_msg,
                                                size_t* out_len,
                                                void* userdata);

typedef void (*GjsInspectorRunIfWaitingCallback)(void* userdata);

typedef void (*GjsInspectorInterruptCallback)(GjsEngineContext* ctx,
                                              void* userdata);

typedef struct GjsInspectorCallbacks {
    GjsInspectorSendCallback send_message;
    GjsInspectorWaitMessageCallback wait_for_message;
    GjsInspectorRunIfWaitingCallback run_if_waiting_for_debugger;
    void* userdata;
} GjsInspectorCallbacks;

/* ABI v3: Zero-handle fast native call & primitive property accessor signatures. */
typedef int64_t (*GjsFastI64Fn0)(void);
typedef bool (*GjsFastBoolGetter)(void* native_ptr, void* userdata);
typedef void (*GjsFastBoolSetter)(void* native_ptr, bool value, void* userdata);
typedef int32_t (*GjsFastI32Getter)(void* native_ptr, void* userdata);
typedef void (*GjsFastI32Setter)(void* native_ptr, int32_t value, void* userdata);
typedef double (*GjsFastF64Getter)(void* native_ptr, void* userdata);
typedef void (*GjsFastF64Setter)(void* native_ptr, double value, void* userdata);
typedef void (*GjsFastVoidMethod)(void* native_ptr, void* userdata);

typedef struct GjsEngineVTable {
    uint32_t abi_version;

    /* Metadata & allocator */
    void (*get_engine_info)(GjsEngineInfo* out_info);
    void (*free_string)(GjsOwnedString str);

    /* Runtime lifecycle & GC */
    GjsStatus (*runtime_create)(const GjsRuntimeConfig* config,
                                GjsEngineRuntime** out_rt);
    void (*runtime_destroy)(GjsEngineRuntime* rt);
    GjsStatus (*runtime_gc)(GjsEngineRuntime* rt, bool full);
    GjsStatus (*runtime_memory_stats)(GjsEngineRuntime* rt,
                                      GjsMemoryStats* out_stats);

    /* Context lifecycle */
    GjsStatus (*context_create)(GjsEngineRuntime* rt,
                                GjsEngineContext** out_ctx);
    void (*context_destroy)(GjsEngineContext* ctx);
    GjsStatus (*context_global)(GjsEngineContext* ctx,
                                GjsValueHandle* out_global);

    /* Opaque handle refcounting & inspection */
    GjsStatus (*value_retain)(GjsEngineContext* ctx, GjsValueHandle handle);
    void (*value_release)(GjsEngineContext* ctx, GjsValueHandle handle);
    GjsValueKind (*value_typeof)(GjsEngineContext* ctx, GjsValueHandle handle);

    /* Primitive value constructors & extractors */
    GjsStatus (*value_make_undefined)(GjsEngineContext* ctx,
                                      GjsValueHandle* out);
    GjsStatus (*value_make_null)(GjsEngineContext* ctx, GjsValueHandle* out);
    GjsStatus (*value_make_bool)(GjsEngineContext* ctx, bool v,
                                 GjsValueHandle* out);
    GjsStatus (*value_make_i32)(GjsEngineContext* ctx, int32_t v,
                                GjsValueHandle* out);
    GjsStatus (*value_make_f64)(GjsEngineContext* ctx, double v,
                                GjsValueHandle* out);
    GjsStatus (*value_make_string)(GjsEngineContext* ctx, const char* utf8,
                                   size_t len, GjsValueHandle* out);

    GjsStatus (*value_get_bool)(GjsEngineContext* ctx, GjsValueHandle h,
                                bool* out);
    GjsStatus (*value_get_i32)(GjsEngineContext* ctx, GjsValueHandle h,
                               int32_t* out);
    GjsStatus (*value_get_f64)(GjsEngineContext* ctx, GjsValueHandle h,
                               double* out);
    GjsStatus (*value_get_string)(GjsEngineContext* ctx, GjsValueHandle h,
                                  GjsOwnedString* out);
    GjsStatus (*value_to_string)(GjsEngineContext* ctx, GjsValueHandle h,
                                 GjsOwnedString* out);

    /* Objects & native pointer attachments */
    GjsStatus (*value_make_object)(GjsEngineContext* ctx, GjsValueHandle* out);
    GjsStatus (*value_make_native_object)(GjsEngineContext* ctx,
                                          uint64_t class_tag,
                                          void* native_ptr,
                                          GjsFinalizerCallback finalizer,
                                          void* finalizer_userdata,
                                          GjsValueHandle* out);
    GjsStatus (*value_get_native_ptr)(GjsEngineContext* ctx, GjsValueHandle h,
                                      uint64_t expected_class_tag,
                                      void** out_ptr);
    GjsStatus (*value_set_native_ptr)(GjsEngineContext* ctx, GjsValueHandle h,
                                      uint64_t class_tag,
                                      void* native_ptr,
                                      GjsFinalizerCallback finalizer,
                                      void* finalizer_userdata);

    /* Arrays */
    GjsStatus (*value_make_array)(GjsEngineContext* ctx, size_t len,
                                  GjsValueHandle* out);
    GjsStatus (*array_length)(GjsEngineContext* ctx, GjsValueHandle arr,
                              size_t* out_len);
    GjsStatus (*array_get)(GjsEngineContext* ctx, GjsValueHandle arr,
                           size_t index, GjsValueHandle* out);
    GjsStatus (*array_set)(GjsEngineContext* ctx, GjsValueHandle arr,
                           size_t index, GjsValueHandle val);

    /* Object properties & prototypes */
    GjsStatus (*object_get_property)(GjsEngineContext* ctx, GjsValueHandle obj,
                                     const char* key, GjsValueHandle* out);
    GjsStatus (*object_set_property)(GjsEngineContext* ctx, GjsValueHandle obj,
                                     const char* key, GjsValueHandle val);
    GjsStatus (*object_has_property)(GjsEngineContext* ctx, GjsValueHandle obj,
                                     const char* key, bool* out);
    GjsStatus (*object_define_accessor)(GjsEngineContext* ctx,
                                        GjsValueHandle obj,
                                        const char* key,
                                        GjsNativeCallback getter,
                                        GjsNativeCallback setter,
                                        void* userdata,
                                        GjsFinalizerCallback userdata_finalizer);
    GjsStatus (*object_get_own_keys)(GjsEngineContext* ctx, GjsValueHandle obj,
                                     GjsValueHandle* out_array);
    GjsStatus (*object_set_prototype)(GjsEngineContext* ctx, GjsValueHandle obj,
                                      GjsValueHandle proto);
    GjsStatus (*object_get_prototype)(GjsEngineContext* ctx, GjsValueHandle obj,
                                      GjsValueHandle* out_proto);

    /* Functions & invocation */
    GjsStatus (*value_make_function)(GjsEngineContext* ctx,
                                     const char* name,
                                     GjsNativeCallback cb,
                                     void* userdata,
                                     GjsFinalizerCallback userdata_finalizer,
                                     GjsValueHandle* out);
    GjsStatus (*value_call)(GjsEngineContext* ctx, GjsValueHandle func,
                            GjsValueHandle recv, size_t argc,
                            const GjsValueHandle* argv,
                            GjsValueHandle* out_result);
    GjsStatus (*value_construct)(GjsEngineContext* ctx, GjsValueHandle ctor,
                                 size_t argc, const GjsValueHandle* argv,
                                 GjsValueHandle* out_result);

    /* Script & ES module evaluation */
    GjsStatus (*eval_script)(GjsEngineContext* ctx, const char* source,
                             size_t len, const char* filename,
                             GjsValueHandle* out_result);
    GjsStatus (*set_module_resolver)(GjsEngineContext* ctx,
                                     GjsModuleResolveCallback cb,
                                     void* userdata);
    GjsStatus (*eval_module)(GjsEngineContext* ctx, const char* source,
                             size_t len, const char* specifier,
                             GjsValueHandle* out_result);

    /* Exceptions */
    bool (*has_exception)(GjsEngineContext* ctx);
    GjsStatus (*take_exception)(GjsEngineContext* ctx,
                                GjsExceptionInfo* out_exc);
    void (*throw_error)(GjsEngineContext* ctx, GjsErrorKind kind,
                        const char* message);

    /* Promises & microtasks */
    GjsStatus (*promise_new)(GjsEngineContext* ctx,
                             GjsValueHandle* out_promise,
                             GjsValueHandle* out_resolve,
                             GjsValueHandle* out_reject);
    GjsStatus (*drain_microtasks)(GjsEngineContext* ctx);

    /* ABI v2: Byte buffers & TypedArrays (Uint8Array) */
    void (*free_bytes)(GjsOwnedBytes bytes);
    GjsStatus (*value_make_uint8_array)(GjsEngineContext* ctx,
                                        const uint8_t* bytes,
                                        size_t len,
                                        GjsValueHandle* out);
    GjsStatus (*value_get_uint8_array)(GjsEngineContext* ctx,
                                       GjsValueHandle h,
                                       GjsOwnedBytes* out_buf);

    /* ABI v2: Prototype / instanceof operator */
    GjsStatus (*value_instanceof)(GjsEngineContext* ctx,
                                  GjsValueHandle obj,
                                  GjsValueHandle ctor,
                                  bool* out_bool);

    /* ABI v2: CPU Profiler (Chrome DevTools / Sysprof-compatible JSON) */
    GjsStatus (*profiler_start)(GjsEngineRuntime* rt, const char* title);
    GjsStatus (*profiler_stop)(GjsEngineRuntime* rt, GjsOwnedString* out_json);

    /* ABI v2: Debugger inspection & stack capture (JSON) */
    GjsStatus (*debugger_eval_inspect)(GjsEngineContext* ctx,
                                       const char* expr,
                                       size_t len,
                                       GjsOwnedString* out_json);
    GjsStatus (*debugger_get_stack)(GjsEngineContext* ctx,
                                    GjsOwnedString* out_json);

    /* ABI v3: V8 Fast API & zero-handle primitive fast paths */
    GjsStatus (*value_make_fast_i64_0)(GjsEngineContext* ctx,
                                       const char* name,
                                       GjsFastI64Fn0 fn,
                                       GjsValueHandle* out);
    GjsStatus (*object_define_fast_bool_accessor)(
        GjsEngineContext* ctx,
        GjsValueHandle obj,
        const char* key,
        uint64_t class_tag,
        GjsFastBoolGetter getter,
        GjsFastBoolSetter setter,
        void* userdata,
        GjsFinalizerCallback userdata_finalizer);
    GjsStatus (*object_define_fast_i32_accessor)(
        GjsEngineContext* ctx,
        GjsValueHandle obj,
        const char* key,
        uint64_t class_tag,
        GjsFastI32Getter getter,
        GjsFastI32Setter setter,
        void* userdata,
        GjsFinalizerCallback userdata_finalizer);
    GjsStatus (*object_define_fast_f64_accessor)(
        GjsEngineContext* ctx,
        GjsValueHandle obj,
        const char* key,
        uint64_t class_tag,
        GjsFastF64Getter getter,
        GjsFastF64Setter setter,
        void* userdata,
        GjsFinalizerCallback userdata_finalizer);
    GjsStatus (*value_make_fast_void_method)(
        GjsEngineContext* ctx,
        const char* name,
        uint64_t class_tag,
        GjsFastVoidMethod fn,
        void* userdata,
        GjsFinalizerCallback userdata_finalizer,
        GjsValueHandle* out);

    /* ABI v3: Chrome DevTools Protocol (CDP) Inspector */
    GjsStatus (*inspector_cdp_dispatch)(GjsEngineContext* ctx,
                                        const char* request_json,
                                        size_t len,
                                        GjsOwnedString* out_response_json);

    /* ABI v4: Unhandled Promise rejection callback (reason & stack UTF-8) */
    GjsStatus (*context_set_unhandled_rejection_callback)(
        GjsEngineContext* ctx,
        GjsUnhandledRejectionCallback cb,
        void* userdata);

    /* ABI v5: Live bidirectional CDP Inspector (breakpoints, stepping, notifications,
     * `--inspect-brk`, and thread-safe interrupt wakeup) */
    GjsStatus (*inspector_attach)(GjsEngineContext* ctx,
                                  const GjsInspectorCallbacks* callbacks,
                                  bool wait_for_debugger);
    void (*inspector_detach)(GjsEngineContext* ctx);
    GjsStatus (*inspector_dispatch_message)(GjsEngineContext* ctx,
                                            const char* message_json,
                                            size_t len);
    GjsStatus (*inspector_reset_session)(GjsEngineContext* ctx,
                                         bool wait_for_debugger);
    GjsStatus (*inspector_schedule_pause)(GjsEngineContext* ctx,
                                          const char* reason_utf8);
    GjsStatus (*inspector_request_interrupt)(GjsEngineContext* ctx,
                                             GjsInspectorInterruptCallback cb,
                                             void* userdata);
} GjsEngineVTable;

/* Symbol exported by every dynamically loadable C++ engine adapter (.so). */
typedef const GjsEngineVTable* (*GjsEngineAdapterEntryFn)(void);
#define GJS_ENGINE_ADAPTER_ENTRY_SYMBOL "gjs_engine_adapter_vtable"

#ifdef __cplusplus
}
#endif

#endif /* GJS_ENGINE_ABI_H */
