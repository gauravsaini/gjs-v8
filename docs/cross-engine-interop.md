# Phase 6: Cross-Engine Compatibility & Interoperability Design

**Implementation**: [`rust/crates/gjs-interop/src/lib.rs`](../rust/crates/gjs-interop/src/lib.rs)

## 1. Core Safety Invariants

1. **No Raw JS Object Sharing**: A `GjsValueHandle` produced by Engine A (e.g., V8 `context_id = 0x100001`) can NEVER be dereferenced by Engine B (e.g., SpiderMonkey `context_id = 0x200001`). Both adapters reject foreign handles in O(1) with `GJS_ERR_CROSS_ENGINE`.
2. **Native GObject Interoperability (`SharedGObjectBridge`)**:
   - Separate engine contexts share native GNOME objects exclusively via the underlying C `GObject*` pointer.
   - `export_gobject(ctx_a, js_val)` verifies `CLASS_TAG_GOBJECT`, calls `g_object_ref(ptr)`, and issues an opaque `SharedObjectToken(u64)`.
   - `import_gobject(ctx_b, gi_b, token)` wraps the exact same `GObject*` in a fresh Engine B wrapper (`g_object_ref(ptr)`).
   - Property mutations in V8 (`action.enabled = false`) immediately trigger GLib `notify::enabled` signals observed by SpiderMonkey listeners (and vice versa).
3. **Explicit Value Conversion (`TransferValue`)**:
   - Plain data crosses engine boundaries only via the pure, deterministic `TransferValue` IR (`Undefined`, `Null`, `Bool`, `Int32`, `Double`, `String`, `Array`, `Object`, `SharedGObject`) with a strict cycle-depth cap (`MAX_TRANSFER_DEPTH = 32`).
   - Raw JS functions and Promises are rejected with `InteropError::RawJsObjectForbidden`.
4. **Callback & Exception Boundaries (`bridge_callback`)**:
   - Exposes a JS function from Engine A inside Engine B by marshaling arguments through `TransferValue`, acquiring `ContextExecutionLock` on Engine A, invoking the function, draining Engine A microtasks, and marshaling the return value back.
   - Exceptions thrown in Engine A are caught at the boundary and re-thrown as standard `Error` objects in Engine B prefixed with `[cross-engine boundary: <name>]`, never leaking Engine A exception handles.
5. **No Simultaneous Execution**:
   - `ContextExecutionLock` enforces exclusive entry per context, returning `InteropError::SimultaneousExecution` on illegal re-entrant / concurrent execution.
6. **Deterministic Ownership & Cleanup**:
   - Verified by `cross_engine_shared_gobject_and_callbacks_v8_spidermonkey`: after sharing a `Gio.SimpleAction` across V8 and SpiderMonkey, registering signals, invoking bidirectional callbacks, and dropping both contexts + `SharedGObjectBridge`, the native `GObject` refcount deterministically returns to `1`.
