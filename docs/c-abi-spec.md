# GJS-V8 Engine Abstraction C ABI Specification (v1)

**Header**: [`engine/include/gjs_engine_abi.h`](../engine/include/gjs_engine_abi.h)
**C++ RAII Wrapper**: [`engine/include/gjs_engine_cpp.hpp`](../engine/include/gjs_engine_cpp.hpp)

## 1. Design Principles

1. **Zero Engine Type Leakage**: Neither `v8::*` nor `JS::*` / `JSContext*` nor GLib types appear anywhere in the public ABI.
2. **Dynamic Isolation (`dlopen` + `RTLD_LOCAL`)**: Each adapter compiles into its own shared library (`libgjs_adapter_v8.so`, `libgjs_adapter_spidermonkey.so`, `libgjs_adapter_gjs_legacy.so`) built with `-fvisibility=hidden`, exporting only a single C entrypoint:
   ```c
   const GjsEngineVTable* gjs_engine_adapter_vtable(void);
   ```
3. **Cross-Engine Safety by Construction**: Every `GjsValueHandle` encodes a globally unique 24-bit `context_id` in bits `[63:40]` and a 40-bit context-local slot ID in bits `[39:0]`. Any adapter function receiving a handle with a mismatched `context_id` immediately returns `GJS_ERR_CROSS_ENGINE` without dereferencing any engine state.

## 2. Handle Ownership & Refcounting Contract

| Producer / Consumer | Ownership Rule |
|---|---|
| Adapter out-parameter (`GjsValueHandle* out`) | Returns a handle with refcount = 1 owned by the caller. Caller must call `value_release(ctx, h)`. |
| `value_retain(ctx, h)` | Increments handle refcount by 1. |
| `value_release(ctx, h)` | Decrements handle refcount; destroys the engine root (`v8::Global` / `JS::PersistentRooted`) when refcount hits 0. Releasing `0` is a safe no-op. |
| `GjsNativeCallback` arguments (`this_val`, `argv[i]`) | Borrowed by the callback for the duration of the call. Call `value_retain` to persist beyond return (e.g., JS callback stored in a GLib timer or GObject signal `GClosure`). |
| `GjsNativeCallback` return (`*out_result`) | Transfers 1 reference to the adapter. Adapter unboxes the JS value and calls `value_release(ctx, *out_result)`. Leaving `*out_result = 0` returns JS `undefined`. |
| `GjsOwnedString` | Allocated by adapter; must be freed via `vtable->free_string(str)`. |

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
