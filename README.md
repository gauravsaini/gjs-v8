# GJS-V8: Incremental JavaScript Engine Migration Layer for GNOME GJS

**Philosophy**: *Replace the JavaScript engine, not the GNOME JavaScript ecosystem.*

`gjs-v8` implements an engine-neutral compatibility architecture that enables incremental migration of GNOME GJS from **Mozilla SpiderMonkey** to **Google V8** without modifying existing GNOME applications, Shell extensions, or JavaScript APIs.

---

## Architecture Overview

```
+-----------------------------------------------------------------------+
|  Unmodified GNOME JS Applications, ES Modules & GNOME Shell Extensions |
+-----------------------------------------------------------------------+
                                   |
+-----------------------------------------------------------------------+
|  Rust Runtime Manager (`gjs-runtime` / CLI `gjs-v8`)                  |
|  - Pure ES module specifier resolver (`gi://`, `system`, `file://`)   |
|  - GJS standard globals (`print`, `imports`, `setTimeout`, `console`) |
|  - Build-time & runtime engine selection (`--engine=`, `GJS_ENGINE`)  |
|  - Engine-neutral GNOME GI / GObject / GLib layer (`gjs-gi`)          |
|  - Deterministic cross-engine GObject interop (`gjs-interop`)         |
+-----------------------------------------------------------------------+
                                   |
        Small Engine-Neutral C11 ABI (`engine/include/gjs_engine_abi.h`)
        Dynamically loaded via `dlopen(..., RTLD_NOW | RTLD_LOCAL)`
                                   |
        +--------------------------+--------------------------+
        |                          |                          |
+-------------------+   +----------------------+   +----------------------+
| C++ V8 Adapter    |   | C++ SpiderMonkey 140 |   | Retained GJS Legacy  |
| libgjs_adapter_v8 |   | libgjs_adapter_      |   | libgjs_adapter_      |
| (Google V8 11.3)  |   | spidermonkey         |   | gjs_legacy (libgjs)  |
+-------------------+   +----------------------+   +----------------------+
```

## Milestone M1 & Compatibility Status

- **Milestone M1 (100% Verified)**: V8 initialization, JS execution, GJS-compatible `print()`, ES module imports (relative + `gi://GLib`), `GLib` timers (`GLib.MainLoop`, `timeout_add`, `idle_add`, `source_remove`), and native callbacks — **zero modifications** to existing GJS JavaScript source.
- **Cross-Engine Compatibility Suite (`docs/compatibility-report.md`)**: **42/42 backend parity checks passing (0 failures)** comparing `gjs-v8 --engine=v8`, `gjs-v8 --engine=spidermonkey`, and `gjs-v8 --engine=gjs-legacy` byte-for-byte against system `/usr/bin/gjs` 1.86.0 across:
  - Core ECMAScript semantics, ES modules (`import.meta.url`, dynamic `import()`), legacy `imports.gi.*`
  - `GLib`, `GObject`, `Gio` GI bindings (constants, enums, functions, boxed structs, interfaces)
  - GObject properties (`camelCase`/`snake_case`/`kebab-case`, `notify::prop`), signals (`connect`/`emit`/`disconnect`), `GObject.registerClass` subclassing
  - Promises, `async`/`await`, microtask draining with `GLib.MainLoop`
  - GC finalization, error stack traces, and a GNOME Shell 45+ ESM `Extension` lifecycle simulation
- **Cross-Engine Interoperability (`gjs-interop`)**: Live Google V8 and Mozilla SpiderMonkey 140 contexts sharing native `GObject*` instances safely in the same process with explicit `TransferValue` conversion, exclusivity guards, cross-engine callbacks/exceptions, and `GJS_ERR_CROSS_ENGINE` raw handle rejection.

## Quick Start

### 1. Build C++ Engine Adapters & ABI Tests

```bash
cmake -S . -B build -G Ninja
cmake --build build

# Verify ABI conformance across all 3 adapters
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_spidermonkey.so
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_gjs_legacy.so
```

### 2. Build & Test Rust Workspace

```bash
cargo build --release --workspace
cargo test --workspace -- --test-threads=1
```

### 3. Run Unmodified GJS Scripts on Any Backend

```bash
# Run Milestone M1 ES module on Google V8 (default)
./target/release/gjs-v8 --engine=v8 -m tests/m1/m1_smoke.mjs

# Run the exact same unmodified file on SpiderMonkey 140 or retained libgjs
./target/release/gjs-v8 --engine=spidermonkey -m tests/m1/m1_smoke.mjs
./target/release/gjs-v8 --engine=gjs-legacy -m tests/m1/m1_smoke.mjs

# Runtime diagnostics
./target/release/gjs-v8 --engine=v8 --version --diagnostics

# Build with SpiderMonkey as the compile-time default backend
cargo build --release -p gjs-runtime --no-default-features --features default-spidermonkey
```

### 4. Run Compatibility & Benchmark Suites

```bash
python3 scripts/run_compat_suite.py
python3 benchmarks/run_benchmarks.py
bash scripts/install_stage.sh
```

## Documentation Index

- **Phase 1 Audit**: [docs/phase1-gjs-audit.md](docs/phase1-gjs-audit.md) (quantitative SpiderMonkey dependency map of upstream GJS 1.86.0)
- **C ABI Contract**: [docs/c-abi-spec.md](docs/c-abi-spec.md)
- **System & LLD Architecture**: [docs/architecture.md](docs/architecture.md)
- **Cross-Engine Interoperability**: [docs/cross-engine-interop.md](docs/cross-engine-interop.md)
- **Compatibility Report (42/42 PASS)**: [docs/compatibility-report.md](docs/compatibility-report.md)
- **Performance & Stability Benchmarks**: [docs/benchmarks/baseline-vs-v8.md](docs/benchmarks/baseline-vs-v8.md)
- **Phase 8 Gradual Migration Guide**: [docs/migration-guide.md](docs/migration-guide.md)
- **Phase 10 Production Readiness & Security Maintenance**: [docs/production-readiness.md](docs/production-readiness.md)
