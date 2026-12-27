# Phase 1: Existing GJS 1.86.0 Architecture & SpiderMonkey Dependency Audit

**Target Audited**: Upstream GNOME GJS `1.86.0` (commit `27dabfb50aa35fc35336fa796099c4a07af65093`) running on Mozilla SpiderMonkey `JavaScript-C140.3.0` (`libmozjs-140.so.0`) and GLib/libgirepository-2.0 `2.86.0` on Ubuntu 25.10 (`x86_64`).
**Quantitative Data Source**: Generated automatically by `scripts/audit_gjs.py` into `docs/phase1-audit-data.json`.

---

## 1. Existing GJS 1.86.0 Architecture Map

GJS is organized into four core C/C++ layers plus embedded JS standard libraries:

| Directory | C/C++ Files | C/C++ LOC | JS Files | JS LOC | Primary Responsibility |
|---|---:|---:|---:|---:|---|
| `gi/` | 50 | 27,903 | 0 | 0 | GObject Introspection (`libgirepository-2.0`), `ObjectInstance`, boxed/union/struct/enum/interface/function/closure/arg marshaling, toggle refs |
| `gjs/` | 55 | 13,931 | 0 | 0 | `GjsContext`, `GjsContextPrivate`, SpiderMonkey engine init (`engine.cpp`), ESM loader (`module.cpp`), promises (`promise.cpp`), debugger, Sysprof profiler, legacy importer |
| `modules/` | 23 | 4,683 | 45 | 12,046 | Built-in modules (`system`, `cairo`, `console`, `gettext`, ESM `gi://` & overrides for `GLib`, `GObject`, `Gio`, `Gtk`) |
| `libgjs-private/` | 6 | 1,739 | 0 | 0 | Pure GLib/GObject C helper utilities (zero SpiderMonkey dependency) |
| `test/` & `installed-tests/` | 16 | 5,754 | 122 | 28,776 | C++ unit tests (`ToggleQueue`, `GjsMaybeOwned`, profiler) & Jasmine JS compatibility suite |
| `util/` | 6 | 642 | 0 | 0 | Logging, glib helpers |

**Key Architectural Observation**: `gi/` (27,903 LOC) accounts for **51% of all C++ code** and **46% of all `JS::` calls**, because SpiderMonkey rooting (`JS::RootedObject`, `JS::HandleValue`), `JSContext*`, and `JSClass` callbacks are woven directly into GI argument marshaling and `ObjectInstance` wrappers. Extracting an engine-neutral C ABI boundary decouples GI/GObject/GLib from engine internals completely.

---

## 2. SpiderMonkey / JSAPI Dependency Inventory

Across the GJS 1.86.0 source tree, **109 C/C++ files** directly depend on SpiderMonkey headers and symbols:

| Category / Pattern | Total Occurrences | `gi/` | `gjs/` | `modules/` | `test/` |
|---|---:|---:|---:|---:|---:|
| `JS::*` (C++ JSAPI namespace) | 2,860 | 1,321 | 1,135 | 317 | 87 |
| `JSContext` references | 1,329 | 807 | 361 | 150 | 11 |
| `JS_*` (C-style JSAPI calls) | 1,039 | 302 | 406 | 256 | 75 |
| `JS::Handle*` / `MutableHandle*` | 845 | 564 | 257 | 22 | 2 |
| `JS::Rooted*` (stack rooting) | 679 | 315 | 268 | 64 | 32 |
| `JSObject` pointers | 326 | 144 | 134 | 46 | 2 |
| `JS::Value` boxed values | 271 | 118 | 79 | 73 | 1 |
| `ObjectInstance` wrapper | 176 | 159 | 2 | 0 | 15 |
| `ToggleQueue` (toggle-ref sync) | 175 | 44 | 0 | 0 | 131 |
| `Profiler` / `GjsProfiler` | 129 | 3 | 113 | 4 | 9 |
| `js::*` (SpiderMonkey friend/internal) | 120 | 28 | 70 | 22 | 0 |
| `JSClass` / `JSClassOps` | 103 | 64 | 25 | 14 | 0 |
| `Promise` integration | 63 | 0 | 63 | 0 | 0 |
| `JSTracer` (custom GC trace hooks) | 38 | 21 | 15 | 0 | 2 |
| `GjsMaybeOwned` (rooted/weak toggle) | 28 | 3 | 12 | 0 | 13 |
| `JS::Heap<T>` (heap-stored GC edges) | 22 | 4 | 18 | 0 | 0 |
| `Debugger` | 11 | 0 | 11 | 0 | 0 |
| `JS::PersistentRooted` | 5 | 0 | 5 | 0 | 0 |

### Top Coupled Files (Migration Hotspots)
1. `gi/object.cpp` (4,000 LOC, **273** JSAPI refs) — `ObjectInstance`, GObject toggle refs, GObject subclassing, properties, signals, GC tracing/finalization.
2. `gi/arg.cpp` (4,347 LOC, **202** JSAPI refs) — Bidirectional `GIArgument` ↔ `JS::Value` conversion.
3. `gjs/module.cpp` (767 LOC, **170** JSAPI refs) — ES Module loader, `JS::CompileModule`, `JS::SetModuleResolveHook`, `import.meta`, dynamic `import()`.
4. `gjs/context.cpp` (1,959 LOC, **169** JSAPI refs) — `GjsContextPrivate`, GC scheduling, promise job queue draining, exceptions, Sysprof & debugger setup.
5. `modules/cairo-context.cpp` (981 LOC, **161** JSAPI refs) — Manual JSClass wrapper around Cairo C API.
6. `gjs/jsapi-util.cpp` (742 LOC, **145** JSAPI refs) — Shared SpiderMonkey helpers & UTF-8 conversion.
7. `gi/arg-cache.cpp` (3,792 LOC, **141** JSAPI refs, 179 `JSContext`) — Pre-compiled GI argument marshalers.
8. `gjs/internal.cpp` (650 LOC, **138** JSAPI refs) — Bootstrap realm & internal module loader primitives.

### Most Frequently Used SpiderMonkey Headers
`js/TypeDecls.h` (109 includes), `js/RootingAPI.h` (69), `jsapi.h` (46), `js/Value.h` (42), `js/Utility.h` (37), `js/CallArgs.h` (37), `js/PropertyAndElement.h` (34), `js/PropertySpec.h` (29), `js/PropertyDescriptor.h` (28), `js/ErrorReport.h` (26), `js/Class.h` (21), `js/Exception.h` (19), `js/GCAPI.h` (16), `js/Realm.h` (13), `jsfriendapi.h` (11).

---

## 3. Engine-Dependent Memory Management Audit

1. **Exact Stack Rooting vs. Handle Scopes**:
   - SpiderMonkey uses moving/compacting GC requiring explicit `JS::Rooted<T>` on the C++ stack (679 sites) and `JS::Handle<T>` parameters (845 sites).
   - V8 uses `v8::HandleScope` + `v8::Local<T>` for stack references and `v8::Global<T>` (with `SetWeak`) for heap references.
   - **Abstraction Strategy**: Expose opaque `uint64_t GjsValueHandle` IDs backed by a per-context handle table (`v8::Global<v8::Value>` in V8, `std::unique_ptr<JS::PersistentRooted<JS::Value>>` in SpiderMonkey) with explicit `value_retain` / `value_release`. Neither engine's rooting types ever cross the ABI.
2. **GObject Wrapper & Toggle-Ref Lifecycle (`gi/object.cpp`, `gi/toggle.cpp`)**:
   - In GJS, each wrapped `GObject*` uses `g_object_add_toggle_ref` to switch its JS wrapper (`GjsMaybeOwned<JSObject*>`) between strongly rooted (when native C code holds an extra ref, preserving JS expando properties) and weak (when only JS holds a ref, allowing GC to finalize the wrapper and `g_object_unref`).
   - Toggle notifications can arrive from background threads, so GJS queues them in thread-safe `ToggleQueue` and drains them on the GLib main thread.
   - **Abstraction Strategy**: Provide `value_make_native_object` + `value_set_native_ptr` with weak GC finalizers (`v8::Global::SetWeak` / `JSClassOps::finalize`) and explicit `value_retain` / `value_release` so the engine-neutral `gjs-gi` layer manages GObject refcounting identically across V8 and SpiderMonkey.
3. **Finalization & Sweeping**:
   - SpiderMonkey runs `JSClassOps::finalize` during sweep (potentially off-thread unless `JSCLASS_FOREGROUND_FINALIZE` is set). V8 invokes weak callbacks on the isolate thread during GC/second-pass callbacks.
   - **Abstraction Strategy**: Adapters guarantee `GjsFinalizerCallback` runs safely on the owning engine thread and flushes remaining live native wrappers deterministically during `context_destroy`.

---

## 4. Exception, Promise & Microtask Audit

1. **Exceptions (`gjs/jsapi-util-error.cpp`, `gjs/context.cpp`)**:
   - SpiderMonkey stores pending exceptions on `JSContext*` (`JS_IsExceptionPending`, `JS_GetPendingException`, `JS::ExceptionStack`), formatted with `JS::ErrorReportBuilder`.
   - V8 captures exceptions per-scope with `v8::TryCatch` (`Exception()`, `Message()`, `StackTrace(ctx)`).
   - **Abstraction Strategy**: Unify behind `GJS_ERR_EXCEPTION` status + `has_exception(ctx)` + `take_exception(ctx, &GjsExceptionInfo)` (UTF-8 message, stack trace, filename, line, column) + `throw_error(ctx, kind, message)`.
2. **Promises & Microtasks (`gjs/promise.cpp`, `gjs/context.cpp`)**:
   - GJS implements a custom `JS::JobQueue` subclass (`PromiseJobDispatcher`) that schedules a GLib `GSource` idle callback whenever microtasks are enqueued, ensuring microtasks drain cleanly in the GLib main loop and immediately after JS callbacks.
   - GJS hooks `JS::SetHostPromiseRejectionTracker` to warn on unhandled rejections.
   - **Abstraction Strategy**: Configure V8 with `v8::MicrotasksPolicy::kExplicit` and SpiderMonkey with `js::UseInternalJobQueues`, expose `drain_microtasks(ctx)` + `promise_new` + `set_unhandled_rejection_hook`, and drain microtasks deterministically after script/module evaluation and after every GLib timer/idle/signal callback.

---

## 5. Debugger & Profiler Audit

- **Debugger (`gjs/debugger.cpp`)**: Uses SpiderMonkey's `Debugger` JS API (11 C++ references + `modules/script/_bootstrap/debugger.js`) to provide CLI `-d` interactive debugging in a separate debuggee realm. Under V8, the equivalent surface is `v8_inspector::V8Inspector` (Chrome DevTools Protocol). In incremental migration, debugger support remains optional behind capability flags.
- **Profiler (`gjs/profiler.cpp`)**: Uses `JS::EnableContextProfilingStack` / `JS::SetContextProfilingStack` + `SIGPROF` sampling to emit Sysprof `.syscap` capture files (129 references across `gjs/`). Under V8, equivalent profiling maps to `v8::CpuProfiler` / `v8::SamplingHeapProfiler` bridged to Sysprof capture writers.

---

## 6. GJS Compatibility Requirements Surface

To run existing GNOME JavaScript applications and GNOME Shell 45+ extensions unmodified:
1. **Standard ECMAScript & ESM**: ES2022+, static `import`/`export`, `import.meta.url`, dynamic `import()`, top-level `await`, `Promise`, `async`/`await`, `Proxy`, `BigInt`, `TypedArray`.
2. **GI Module Specifiers**: `import GLib from 'gi://GLib'`, `import GLib from 'gi://GLib?version=2.0'`, `import GObject from 'gi://GObject'`, `import Gio from 'gi://Gio'`, plus legacy `imports.gi.*` and `imports.gi.versions.*`.
3. **Built-in Modules & Globals**: `print()`, `printerr()`, `log()`, `logError()`, `console.*`, `setTimeout`/`clearTimeout`/`setInterval`/`clearInterval`, `queueMicrotask`, `ARGV`, `system` (`gc()`, `exit()`, `version`, `programArgs`), `gettext`.
4. **GI Bindings**: Constants, enums/flags, functions (including out-params & `GError` → JS `Error`), boxed structs (`GLib.MainLoop`, `GLib.Bytes`), `GObject` classes (property-bag constructors, camelCase/snake_case/kebab-case properties, `notify::prop`, `connect`/`disconnect`/`emit`, interfaces, `GObject.registerClass` with `GTypeName`, `Properties`, `Signals`).
5. **GLib MainLoop & Async**: `GLib.MainLoop`, `GLib.timeout_add`, `GLib.timeout_add_seconds`, `GLib.idle_add`, `GLib.source_remove`, `GLib.SOURCE_CONTINUE`/`SOURCE_REMOVE`, `GLib.PRIORITY_DEFAULT`, with deterministic microtask draining after every native callback.

---

## 7. System GJS 1.86.0 Baseline Benchmarks

Measured on this host (`Ubuntu 25.10`, `x86_64`, `gjs 1.86.0` / `JavaScript-C140.3.0`):

| Benchmark | Median Time (ms) | Min / Max (ms) | Median Max RSS (KB) | Notes |
|---|---:|---:|---:|---|
| ESM Startup (`print('ok')`) | **29.23** | 28.64 / 32.84 | **29,568** (~28.9 MB) | Cold process spawn + SpiderMonkey init |
| ESM GI Imports (`GLib`, `GObject`, `Gio`) | **40.19** | 38.46 / 46.50 | **31,460** (~30.7 MB) | Includes typelib loading |
| JS 2M Integer Loop (in-engine) | **4.00** | — | — | Pure JS compute (`acc = -1424670976`) |
| JS 2M Integer Loop (wall clock) | **33.91** | 32.47 / 35.05 | **29,532** (~28.8 MB) | Process startup + compute |
| GI `GLib.get_monotonic_time()` × 10,000 | **1.867** | — | — | ~187 ns/call in GJS arg-cache fast path |

These baselines serve as our Phase 9 comparison target for the new V8 and SpiderMonkey adapters.
