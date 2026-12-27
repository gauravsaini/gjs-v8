# GJS-V8: Incremental JavaScript Engine Migration Layer for GNOME GJS (v0.2.0)

**Philosophy**: *Replace the JavaScript engine, not the GNOME JavaScript ecosystem.*

`gjs-v8` implements an engine-neutral compatibility architecture that enables incremental migration of GNOME GJS from **Mozilla SpiderMonkey** to **Google V8** without modifying existing GNOME applications, Shell extensions, or JavaScript APIs.

---

## Architecture Overview

```
+-----------------------------------------------------------------------+
|  Unmodified GNOME JS Applications, ES Modules & GNOME Shell Extensions |
|  (CLI `gjs-v8` or C/C++ Host via `libgjs_v8_embed.so` / gjs_v8_embed) |
+-----------------------------------------------------------------------+
                                   |
+-----------------------------------------------------------------------+
|  Rust Runtime Manager (`gjs-runtime`, `gjs-embedder`, CLI `gjs-v8`)   |
|  - Pure ES module resolver (`gi://`, `cairo`, `system`, `file://`)    |
|  - Standard globals (`print`, `imports`, `TextEncoder`/`TextDecoder`, |
|    `setTimeout`, `console`, `imports.byteArray`, `imports.cairo`)     |
|  - CLI `--profile`, `-d`/`--debugger`, interactive REPL               |
|  - Engine-neutral GI / GObject / GLib / GVariant / GIO async (`gjs-gi`)|
|  - Engine-neutral native Cairo 2D module (`gjs-cairo`)                |
|  - Deterministic cross-engine GObject interop (`gjs-interop`)         |
+-----------------------------------------------------------------------+
                                   |
        Small Engine-Neutral C11 ABI v2 (`engine/include/gjs_engine_abi.h`)
        Dynamically loaded via `dlopen(..., RTLD_NOW | RTLD_LOCAL)`
                                   |
        +--------------------------+--------------------------+
        |                          |                          |
+-------------------+   +----------------------+   +----------------------+
| C++ V8 Adapter    |   | C++ SpiderMonkey 140 |   | Retained GJS Legacy  |
| libgjs_adapter_v8 |   | libgjs_adapter_      |   | libgjs_adapter_      |
| (V8 11.3 + Slab + |   | spidermonkey         |   | gjs_legacy (libgjs)  |
|  v8::CpuProfiler) |   | (SM 140 + Slab)      |   |                      |
+-------------------+   +----------------------+   +----------------------+
```

## Capabilities & Verification Status (v0.2.0)

- **Cross-Engine Compatibility Suite (`docs/compatibility-report.md`)**: **63/63 backend parity checks + 2/2 CLI smoke checks passing (0 failures)** comparing `gjs-v8 --engine=v8`, `gjs-v8 --engine=spidermonkey`, and `gjs-v8 --engine=gjs-legacy` byte-for-byte against system `/usr/bin/gjs` 1.86.0 across **21 unmodified GJS tests**:
  - Core ECMAScript, ES modules (`import.meta.url`, dynamic `import()`), legacy `imports.gi.*`
  - `GLib`, `GObject`, `Gio`, and headless `Gtk 4.0` GI bindings (constants, enums, functions, boxed structs, interfaces)
  - Full `GLib.Variant` construction (`new GLib.Variant`, static constructors, `unpack`/`deepUnpack`/`recursiveUnpack`), stateful `Gio.SimpleAction.new_stateful` & `change-state`
  - Real GIO async I/O (`GAsyncReadyCallback`) + `Gio._promisify` + `GLib.Bytes` + `Uint8Array`
  - GObject prototype hierarchy inheritance (`instanceof`), `GObject.registerClass` (`ParamSpec` + `CONSTRUCT` flags, `Implements`, `signal_handler_is_connected`), `Gio.Application`
  - Native `cairo` built-in (`Cairo.ImageSurface`, `Cairo.Context`, `writeToPNG`) and `TextEncoder`/`TextDecoder`/`imports.byteArray`
  - GNOME Shell 45+ single-extension and 3-concurrent-extension x 3-cycle `enable()`/`disable()` + `system.gc()` stress tests
  - CLI `--profile=<file>` (real V8 `CpuProfiler` JSON output) and interactive stdin REPL (`.quit`, `.gc`, `.bt`, `.inspect`)
- **M3 Performance & Stability (`docs/benchmarks/baseline-vs-v8.md`)**:
  - O(1) indexed flat handle slabs in V8 and SpiderMonkey adapters + precompiled `GiCompiledFunc` (`GIFunctionInvoker`), cached `GParamSpec*` property dispatch, and cached `GSignalQuery` emission cut GI/GObject/signal hot-path latency by **2.6x–4.3x** (`gi_fn_10k`: 28.3ms -> 7.8ms on V8; `gobject_prop_10k`: 62.4ms -> 23.9ms; `gobject_signal_5k`: 66.8ms -> 26.0ms).
  - 50-cycle GI+Signal+MainLoop+GC stability stress passes with **0 errors** and flat RSS (`41,976 -> 42,140 KB` V8, `24,720 -> 24,872 KB` SpiderMonkey).
- **C/C++ Embedder Shared Library**: `libgjs_v8_embed.so` + pure C11 header `engine/include/gjs_v8_embed.h`, verified by `tests/embedder/test_c_embedder.c` on both V8 and SpiderMonkey.
- **Cross-Engine Interoperability (`gjs-interop`)**: Live Google V8 and Mozilla SpiderMonkey 140 contexts sharing native `GObject*` instances safely in the same process with explicit `TransferValue` conversion and `GJS_ERR_CROSS_ENGINE` raw handle rejection.
- **Reproducible Debian Packaging**: `scripts/build_deb.sh` builds and smoke-tests `dist-stage/gjs-v8_0.2.0_amd64.deb` and `dist-stage/gjs-v8-dev_0.2.0_amd64.deb` with zero root privileges required.

## Quick Start

### 1. Build C++ Engine Adapters & ABI v2 Tests

```bash
cmake -S . -B build -G Ninja
cmake --build build

# Verify ABI v2 conformance across all 3 adapters
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_spidermonkey.so
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_gjs_legacy.so
```

### 2. Build & Test Rust Workspace + C11 Embedder

```bash
cargo build --release --workspace
cargo test --workspace -- --test-threads=1

# Compile and run standalone C11 embedder test against libgjs_v8_embed.so
gcc -std=c11 -Wall -Wextra -Werror tests/embedder/test_c_embedder.c \
  -Iengine/include -Ltarget/release -lgjs_v8_embed \
  -Wl,-rpath,$(pwd)/target/release -o /tmp/test_c_embedder
/tmp/test_c_embedder
```

### 3. Run Unmodified GJS Scripts, CPU Profiler & REPL

```bash
# Run unmodified GJS ES module on Google V8 (default), SpiderMonkey 140, or retained libgjs
./target/release/gjs-v8 --engine=v8 -m tests/m1/m1_smoke.mjs
./target/release/gjs-v8 --engine=spidermonkey -m tests/m1/m1_smoke.mjs
./target/release/gjs-v8 --engine=gjs-legacy -m tests/m1/m1_smoke.mjs

# Capture a V8 CPU profile (Chrome DevTools / Sysprof-compatible JSON)
./target/release/gjs-v8 --engine=v8 --profile=/tmp/gjs-v8-prof.json -m tests/compat/19_gnome_shell_multi_extension_stress.mjs

# Interactive REPL / debugger
./target/release/gjs-v8 --engine=v8 -d

# Build with SpiderMonkey as the compile-time default backend
cargo build --release -p gjs-runtime --no-default-features --features default-spidermonkey
```

### 4. Run Compatibility, Benchmark & Packaging Suites

```bash
python3 scripts/run_compat_suite.py
python3 benchmarks/run_benchmarks.py
bash scripts/install_stage.sh
bash scripts/build_deb.sh
```

## Documentation Index

- **Phase 1 Audit**: [docs/phase1-gjs-audit.md](docs/phase1-gjs-audit.md) (quantitative SpiderMonkey dependency map of upstream GJS 1.86.0)
- **C ABI v2 Contract**: [docs/c-abi-spec.md](docs/c-abi-spec.md)
- **System & LLD Architecture**: [docs/architecture.md](docs/architecture.md)
- **Cross-Engine Interoperability**: [docs/cross-engine-interop.md](docs/cross-engine-interop.md)
- **Compatibility Report (63/63 Parity + 2/2 CLI PASS)**: [docs/compatibility-report.md](docs/compatibility-report.md)
- **Performance & Stability Benchmarks (M3 Refresh)**: [docs/benchmarks/baseline-vs-v8.md](docs/benchmarks/baseline-vs-v8.md)
- **Gradual Migration & Embedding Guide**: [docs/migration-guide.md](docs/migration-guide.md)
- **Production Readiness & Security Maintenance**: [docs/production-readiness.md](docs/production-readiness.md)
