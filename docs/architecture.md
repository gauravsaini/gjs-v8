# GJS-V8 System & Low-Level Design (LLD) Architecture

## 1. High-Level Component Boundaries

`gjs-v8` strictly separates **JavaScript engine execution** from **GNOME platform integration** via a versioned C11 ABI (`engine/include/gjs_engine_abi.h`) and modular Rust/C++ LLD boxes.

```mermaid
flowchart TD
    JS["Unmodified GJS JavaScript / ESM / GNOME Shell Extensions"]
    CLI["gjs-v8 CLI & GjsRuntimeManager (rust/crates/gjs-runtime)"]
    RES["Pure Module Resolver (resolver.rs)"]
    BLT["GJS Globals & Legacy imports (builtins.rs)"]
    GI["Engine-Neutral GI / GObject / GLib (rust/crates/gjs-gi)"]
    GIB["C GI Bridge (c_src/gi_bridge.c -> libgirepository-2.0, GLib, GObject, GIO)"]
    INT["Cross-Engine Interop (rust/crates/gjs-interop)"]
    ABI["Rust ABI Wrapper + RTLD_LOCAL Loader (rust/crates/gjs-engine-abi)"]
    CABI["C11 Engine VTable (engine/include/gjs_engine_abi.h)"]
    V8["C++ Google V8 11.3 Adapter (libgjs_adapter_v8.so)"]
    SM["C++ SpiderMonkey 140 Adapter (libgjs_adapter_spidermonkey.so)"]
    LEG["Retained GJS 1.86 Adapter (libgjs_adapter_gjs_legacy.so)"]

    JS --> CLI
    CLI --> RES
    CLI --> BLT
    CLI --> GI
    CLI --> INT
    GI --> GIB
    BLT --> ABI
    GI --> ABI
    INT --> ABI
    INT --> GI
    ABI --> CABI
    CABI --> V8
    CABI --> SM
    CABI --> LEG
```

## 2. LLD Box Contracts & Side-Effect Isolation

| LLD Box | Owned Files | Pure Contract / Side-Effect Boundary |
|---|---|---|
| **Engine C ABI** | `engine/include/gjs_engine_abi.h`, `gjs_engine_cpp.hpp` | Pure C11 contract (`GJS_ENGINE_ABI_VERSION = 1`). Zero engine or GLib types. Encodes `context_id` into bits `[63:40]` of every `GjsValueHandle` for O(1) cross-engine handle detection. |
| **V8 Adapter** | `adapters/v8/v8_adapter.cpp` | Isolates `v8::Platform`, `v8::Isolate`, `v8::Global`, weak callbacks, `CreateSyntheticModule`, `v8::TryCatch`, `PerformMicrotaskCheckpoint`. Built `-fvisibility=hidden`, exporting only `gjs_engine_adapter_vtable`. |
| **SpiderMonkey Adapter** | `adapters/spidermonkey/sm_adapter.cpp` | Isolates `JS_Init`/`JS_ShutDown`, `JSContext*`, `JS::PersistentRooted`, `JSClassOps::finalize`, `JS::CompileModule`, `js::RunJobs`. Disjoint `context_id` range (`0x200000+`). |
| **GJS Legacy Adapter** | `adapters/gjs_legacy/gjs_legacy_adapter.cpp` | Retains existing `libgjs.so.0` (`GjsContext`) behind `GjsEngineVTable` with `GJS_CAP_NATIVE_GJS_BUILTINS` for zero-risk fallback and baseline differential testing. |
| **Rust ABI Wrapper** | `rust/crates/gjs-engine-abi` | Loads adapters via `dlopen(..., RTLD_NOW | RTLD_LOCAL)`, caches process-wide handles, enforces RAII handle refcounting (`JsValue`), and propagates typed `EngineError`. |
| **GI & GLib Layer** | `rust/crates/gjs-gi` (`bridge.rs`, `lib.rs`, `gi_bridge.c`) | 100% engine-neutral! Lazy JS `Proxy` namespace loading, `GIFunctionInfo*` caching, `GObject` property/signal/subclassing (`GObject.registerClass`), `GInterface` resolution, GLib `GSource` timers with `GDestroyNotify`, and automatic microtask draining on `GLib.MainLoop.run()` and callback returns. |
| **Cross-Engine Interop** | `rust/crates/gjs-interop` | `SharedGObjectBridge`, cycle-bounded pure `TransferValue` IR, `ContextExecutionLock`, and `bridge_callback` with explicit exception boundary translation. |
| **Runtime Manager** | `rust/crates/gjs-runtime` | Pure `resolve_specifier`, GJS standard globals, build-time & runtime engine selection, diagnostics, and `gjs-v8` CLI. |

## 3. Ownership & Cycle-Free Lifetime Model

A critical invariant verified by unit and stress tests is **zero `Rc<ContextInner>` retention cycles**:
- `GiContextState` stores context-local `GjsValueHandle` IDs rather than strong `JsValue` references, so dropping `EngineContext` deterministically invokes `context_destroy`, frees all handles, and fires `g_object_unref` on every wrapped `GObject*`.
- Native GLib `GSource` timers (`SourceCbState`), GObject `GClosure` signal handlers (`SignalCbState`), and cross-engine callbacks (`WeakFnRef`) hold `WeakEngineContext` + retained `GjsValueHandle`, releasing cleanly via `GDestroyNotify` / `GClosureNotify` / `Drop` without keeping dead contexts alive.
- `GiBridgeVal` follows a uniform ownership rule: C bridge values own their temporary `g_object_ref` / `g_boxed_copy`, while `bridge_val_to_js` acquires its own independent ref/copy for the JS wrapper, preventing double-unrefs during signal marshaling.
