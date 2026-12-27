# GJS-V8 Engine Abstraction C ABI Specification (v5)

**Header**: [`engine/include/gjs_engine_abi.h`](../engine/include/gjs_engine_abi.h)
**C++ RAII Wrapper**: [`engine/include/gjs_engine_cpp.hpp`](../engine/include/gjs_engine_cpp.hpp)

## 1. Design Principles

1. **Zero Engine Type Leakage**: Neither `v8::*` nor `JS::*` / `JSContext*` nor GLib types appear anywhere in the public ABI.
2. **Dynamic Isolation (`dlopen` + `RTLD_LOCAL`)**: Each adapter compiles into its own shared library (`libgjs_adapter_v8.so`, `libgjs_adapter_spidermonkey.so`, `libgjs_adapter_gjs_legacy.so`) built with `-fvisibility=hidden`, exporting only a single C entrypoint:
   ```c
   const GjsEngineVTable* gjs_engine_adapter_vtable(void);
   ```
3. **Cross-Engine Safety & O(1) Slab Handles by Construction**: Every `GjsValueHandle` encodes a globally unique 24-bit `context_id` in bits `[63:40]` and a 40-bit context-local slab token in bits `[39:0]` (16-bit non-zero `generation` in `[39:24]` + 24-bit `slot_index` in `[23:0]`). Any adapter function receiving a handle with a mismatched `context_id` immediately returns `GJS_ERR_CROSS_ENGINE` without dereferencing any engine state, and stale/released handles are rejected in O(1) via generation mismatch.

## 2. Handle Ownership & Refcounting Contract

| Producer / Consumer | Ownership Rule |
|---|---|
| Adapter out-parameter (`GjsValueHandle* out`) | Returns a handle with refcount = 1 owned by the caller. Caller must call `value_release(ctx, h)`. |
| `value_retain(ctx, h)` | Increments handle refcount by 1. |
| `value_release(ctx, h)` | Decrements handle refcount; destroys the engine root (`v8::Global` / `JS::PersistentRooted`) when refcount hits 0. Releasing `0` is a safe no-op. |
| `GjsNativeCallback` arguments (`this_val`, `argv[i]`) | Borrowed by the callback for the duration of the call. Call `value_retain` to persist beyond return (e.g., JS callback stored in a GLib timer or GObject signal `GClosure`). |
| `GjsNativeCallback` return (`*out_result`) | Transfers 1 reference to the adapter. Adapter unboxes the JS value and calls `value_release(ctx, *out_result)`. Leaving `*out_result = 0` returns JS `undefined`. |
| `GjsOwnedString` | Allocated by adapter; must be freed via `vtable->free_string(str)`. |
| `GjsOwnedBytes` | Raw `uint8_t*` buffer allocated by adapter; must be freed via `vtable->free_bytes(bytes)`. |

## 3. Native Object Attachments & Finalizers

- `value_make_native_object(ctx, class_tag, native_ptr, finalizer, userdata, &out)` allocates an engine object backed by `(class_tag, native_ptr)`.
- `value_set_native_ptr(ctx, existing_obj, class_tag, native_ptr, finalizer, userdata)` attaches `(class_tag, native_ptr)` to an existing JS object (supporting ES6 subclass construction `class Sub extends GObject.Object`).
- `value_get_native_ptr(ctx, h, expected_class_tag, &out_ptr)` verifies `class_tag == expected_class_tag` before returning `native_ptr` (`GJS_ERR_TYPE` on mismatch).
- `finalizer(native_ptr, userdata)` is guaranteed to run **at most once**, either during engine GC when the JS wrapper becomes unreachable, or synchronously during `context_destroy(ctx)`.

## 4. Module Resolution & Synthetic Modules

When `eval_module` (or dynamic `import()`) encounters an import specifier:
1. The adapter calls the host-registered `GjsModuleResolveCallback(ctx, referrer, specifier, &resolved, userdata)`.
2. If `resolved.kind == GJS_MOD_SOURCE`: the adapter compiles `source_utf8` as an ES module, caches it under `canonical_specifier`, and links it.
3. If `resolved.kind == GJS_MOD_SYNTHETIC`: the adapter creates a synthetic module exporting `export_names[0..export_count]`. Upon evaluation, it invokes `resolved.synthetic_eval(ctx, canonical_specifier, set_export, setter_ctx, synthetic_userdata)` so the host can bind engine-neutral `GjsValueHandle` exports (such as `default` for `gi://GLib`).
4. `resolved.release_fn(&resolved)` is called by the adapter once it has copied all metadata.

## 5. Exceptions & Microtask Semantics

- Any engine call that throws returns `GJS_ERR_EXCEPTION` and records the exception in the context's pending slot.
- `has_exception(ctx)` inspects whether a pending exception is present; `take_exception(ctx, &info)` retrieves and clears it.
- Inside a `GjsNativeCallback`, call `throw_error(ctx, kind, msg)` and return `GJS_ERR_EXCEPTION` to propagate a native error as a JS exception.
- Microtasks are drained explicitly via `drain_microtasks(ctx)` at the end of `eval_script`, `eval_module`, and after every native GLib/GObject callback invocation.

## 6. ABI v2 Extensions (Capabilities, TypedArrays, `instanceof`, Profiler & Debugger)

### Capability Flags (`GjsEngineCaps`)
- `GJS_CAP_PROFILER = 1u << 6`: Adapter implements `profiler_start` / `profiler_stop`.
- `GJS_CAP_DEBUGGER = 1u << 7`: Adapter implements `debugger_eval_inspect` / `debugger_get_stack`.
- `GJS_CAP_TYPED_ARRAYS = 1u << 8`: Adapter implements `GJS_VAL_UINT8_ARRAY`, `value_make_uint8_array`, and `value_get_uint8_array`.

### `Uint8Array` & `instanceof`
- `GJS_VAL_UINT8_ARRAY = 12` is returned by `value_typeof` for `Uint8Array` instances (detected prior to generic `GJS_VAL_OBJECT`/`GJS_VAL_ARRAY`).
- `value_make_uint8_array(ctx, bytes, len, out)` creates a new `Uint8Array` copying `len` bytes from `bytes` (`bytes` may be `NULL` when `len == 0`).
- `value_get_uint8_array(ctx, h, out_buf)` copies the view's bytes into a `GjsOwnedBytes` buffer (released with `free_bytes`), respecting `byteOffset` and `byteLength`.
- `value_instanceof(ctx, obj, ctor, out_bool)` evaluates ECMAScript `obj instanceof ctor` (honoring prototype chains and `Symbol.hasInstance`).

### CPU Profiler
- `profiler_start(rt, title)` starts CPU profiling on the runtime.
- `profiler_stop(rt, out_json)` stops profiling and returns Chrome DevTools / Sysprof-compatible `.cpuprofile` JSON (`title`, `engine`, `startTime`, `endTime`, `nodes`, `samples`, `timeDeltas`) in a `GjsOwnedString`.
- Adapters lacking `GJS_CAP_PROFILER` (such as `gjs_legacy`) return `GJS_ERR_UNSUPPORTED`.

### Debugger / Inspector
- `debugger_eval_inspect(ctx, expr, len, out_json)` evaluates `expr` and returns a structured JSON preview (`type`, `className`, `description`, `value`, `preview`) in a `GjsOwnedString`.
- `debugger_get_stack(ctx, out_json)` captures the current JavaScript call stack (`engine`, `frames: [{functionName, url, lineNumber, columnNumber, scriptId, isEval, isConstructor}]`) as JSON in a `GjsOwnedString`.

## 7. ABI v3 Extensions (V8 Fast API, Zero-Handle Primitive Fast Paths & CDP Inspector)

### Capability Flags (`GjsEngineCaps`)
- `GJS_CAP_FAST_API = 1u << 9`: Adapter implements `value_make_fast_i64_0`, `object_define_fast_bool_accessor`, `object_define_fast_i32_accessor`, `object_define_fast_f64_accessor`, and `value_make_fast_void_method`.
- `GJS_CAP_CDP_INSPECTOR = 1u << 10`: Adapter implements `inspector_cdp_dispatch`.
- Both flags are set on V8 and SpiderMonkey adapters and omitted on `gjs_legacy` (which returns `GJS_ERR_UNSUPPORTED`).

### Zero-Handle Fast Native Call & Property VTable Functions
- `value_make_fast_i64_0(ctx, name, fn, out)`:
  - Wraps a 0-argument `int64_t (*GjsFastI64Fn0)(void)` C function (such as `g_get_monotonic_time`).
  - On V8, wires a real `v8::CFunction` via `<v8-fast-api-calls.h>` (static 64-slot compile-time `v8::CFunction::Make` dispatch table) paired with a zero-handle slow trampoline so both Ignition and TurboFan execute with zero `GjsValueHandle` allocations.
  - On SpiderMonkey, dispatches through a direct zero-handle `JSNative`.
- `object_define_fast_bool_accessor`, `object_define_fast_i32_accessor`, `object_define_fast_f64_accessor`:
  - Define zero-handle primitive getter/setter accessors on `obj` (either an instance or a prototype).
  - The adapter extracts `native_ptr` directly from the receiver's internal field / private key (V8) or reserved slot / private symbol (SpiderMonkey), verifies `class_tag`, and invokes the C getter/setter with zero `GjsValueHandle` allocations. Throws a JS `TypeError` if the receiver does not match `class_tag`.
  - `userdata_finalizer(userdata, NULL)` runs at most once when the context is destroyed.
- `value_make_fast_void_method(ctx, name, class_tag, fn, userdata, userdata_finalizer, out)`:
  - Creates a zero-handle 0-argument void method bound to `class_tag` that unwraps `native_ptr` directly from `this` and calls `fn(native_ptr, userdata)`.
  - On V8, wires a `v8::CFunction` fast path (falling back cleanly to the zero-handle slow callback for private-key subclass receivers or invalid receivers).

### Chrome DevTools Protocol (CDP) Inspector
- `inspector_cdp_dispatch(ctx, request_json, len, out_response_json)`:
  - Dispatches a synchronous JSON-RPC Chrome DevTools Protocol message (`Runtime.enable`, `Runtime.evaluate`, `Debugger.enable`, `HeapProfiler.collectGarbage`, etc.) and returns the JSON response string in `out_response_json` (freed via `free_string`).
  - On V8, backed by real `v8_inspector::V8Inspector` + `V8InspectorSession` from `<v8-inspector.h>`.
  - On SpiderMonkey, backed by a compatible JSON-RPC CDP dispatcher over SpiderMonkey's `JS_ParseJSON` / `JS::Evaluate` / `JS_GC`.

## 8. ABI v4 Extensions (Unhandled Promise Rejections & Async ESM Re-entrancy Safety)

### Unhandled Promise Rejection Callback
```c
typedef void (*GjsUnhandledRejectionCallback)(GjsEngineContext* ctx,
                                              const char* reason_utf8,
                                              const char* stack_utf8,
                                              void* userdata);

GjsStatus (*context_set_unhandled_rejection_callback)(
    GjsEngineContext* ctx,
    GjsUnhandledRejectionCallback cb,
    void* userdata);
```
- **Contract**:
  - Registers a per-context callback invoked with UTF-8 `reason_utf8` and `stack_utf8` (never `NULL`; `""` when no stack is present) for every Promise that remains unhandled after microtasks finish draining. Passing `cb = NULL` unregisters the callback cleanly (`GJS_OK`).
  - **V8**: Wired to `v8::Isolate::SetPromiseRejectCallback` tracking `kPromiseRejectWithNoHandler` and removing entries on `kPromiseHandlerAddedAfterReject`. Still-unhandled rejections are flushed once at the end of `drain_microtasks` (after `PerformMicrotaskCheckpoint()`).
  - **SpiderMonkey**: Wired to `JS::SetPromiseRejectionTrackerCallback` tracking `JS::PromiseRejectionHandlingState::Unhandled` and removing entries on `JS::PromiseRejectionHandlingState::Handled`. Still-unhandled rejections are flushed once at the end of `drain_microtasks` (after `js::RunJobs(cx)`).
  - **GJS Legacy**: Returns `GJS_ERR_UNSUPPORTED`.

### Re-entrant Microtask & Async ESM Evaluation Safety
- Nested `eval_script`, `debugger_eval_inspect`, and `inspector_cdp_dispatch` calls invoked re-entrantly from within a native callback during JS or ESM evaluation do **not** drain the microtask/job queue mid-frame; draining occurs only at the outermost exit or via explicit `drain_microtasks`.
- Dynamic `import()` on V8 chains `.Then(on_fulfilled, on_rejected)` onto the module evaluation promise instead of synchronously draining microtasks inside `HostImportModuleDynamicallyCallback`, preventing re-entrant `AsyncModuleExecutionFulfilled` assertions on top-level-`await` module graphs.

## 9. ABI v5 Extensions (Live Bidirectional Chrome DevTools Protocol Inspector)

### Capability Flag (`GjsEngineCaps`)
- `GJS_CAP_LIVE_CDP_INSPECTOR = 1u << 11`: The adapter supports live bidirectional Chrome DevTools Protocol (CDP) debugging.
- The V8 adapter sets `GJS_CAP_CDP_INSPECTOR | GJS_CAP_LIVE_CDP_INSPECTOR` when `<v8-inspector.h>` is present.
- The SpiderMonkey adapter keeps `GJS_CAP_CDP_INSPECTOR` only. The GJS Legacy adapter sets neither flag.

### Host Callbacks and VTable Functions
```c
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
```

### Contract Rules
- `inspector_attach` creates the inspector session before script or module evaluation starts. Every response and event notification (`Runtime.executionContextCreated`, `Debugger.scriptParsed`, `Runtime.consoleAPICalled`, `Debugger.paused`, `Debugger.resumed`, `HeapProfiler.addHeapSnapshotChunk`) calls `send_message` immediately on the context thread.
- When execution pauses at a breakpoint, a `debugger;` statement, or `--inspect-brk`, the adapter calls `wait_for_message` in a loop until the client resumes or disconnects.
- If `wait_for_message` returns `false`, the adapter skips remaining pauses and resumes execution so a dropped client never deadlocks the runtime.
- `inspector_reset_session` stops the old session and connects a clean session so reconnecting clients receive fresh context and script events.
- `inspector_request_interrupt` is thread-safe. A background transport thread calls it without holding the JS context lock to wake running JavaScript on the context thread.
- The host must join all background transport threads before it calls `inspector_detach` or `context_destroy`.
- Adapters without `GJS_CAP_LIVE_CDP_INSPECTOR` return `GJS_ERR_UNSUPPORTED` for the ABI v5 functions and treat `inspector_detach` as a no-op.
