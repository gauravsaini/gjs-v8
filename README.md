# GJS-V8: Incremental JavaScript Engine Migration Layer for GNOME GJS (v0.5.0)

**Goal:** Replace the JavaScript engine, not the GNOME JavaScript ecosystem.

`gjs-v8` provides an engine-neutral compatibility layer for GNOME GJS. It runs unmodified GNOME applications, ES modules, and GNOME Shell 49 extensions on **Google V8** or **Mozilla SpiderMonkey 140** through one stable C11 ABI.

---

## Architecture Overview

```text
+-----------------------------------------------------------------------+
|  Unmodified GNOME JS Applications, ES Modules & GNOME Shell 49        |
|  (CLI `gjs-v8`, `libgjs_v8_embed.so`, `libgjs_v8_compat.so`, or       |
|   binary drop-in `build/adapters/dropin/libgjs.so.0` [38/38 public])  |
+-----------------------------------------------------------------------+
                                   |
+-----------------------------------------------------------------------+
|  Rust Runtime Manager (`gjs-runtime`, `gjs-embedder`, `gjs-sysprof`)   |
|  - Pure ES module resolver (`gi://`, `cairo`, `console`, `system`,     |
|    `resource:///`, `file://`)                                          |
|  - Standard globals & legacy modules (WHATWG `console`, `imports.*`,   |
|    `TextEncoder/Decoder`, `window`)                                    |
|  - CLI `--profile=*.{json,syscap}` (Sysprof `sysprof-capture-4`),      |
|    CDP `--inspect` / `--inspect-stdio`, interactive REPL               |
|  - Deep GI/GObject bridge (`gjs-gi`): `vfunc_*` overrides & `super`,   |
|    GObject toggle refs, `inout`/multi-`out` marshalling, live GTK 4 /  |
|    libadwaita / Mutter 17 / `St-17` / `Gio.DBus`                       |
|  - Native Cairo 2D module (`gjs-cairo`) & cross-engine interop         |
+-----------------------------------------------------------------------+
                                   |
        Engine-Neutral C11 ABI v4 (`engine/include/gjs_engine_abi.h`)
        Loaded via `dlopen(..., RTLD_NOW | RTLD_LOCAL)`
                                   |
        +--------------------------+--------------------------+
        |                          |                          |
+-------------------+   +----------------------+   +----------------------+
| C++ V8 Adapter    |   | C++ SpiderMonkey 140 |   | Retained GJS Legacy  |
| libgjs_adapter_v8 |   | libgjs_adapter_      |   | libgjs_adapter_      |
| (V8 11/12/13 FOSS |   | spidermonkey         |   | gjs_legacy (libgjs)  |
|  multi-provider + |   | (SM 140 + Fast Paths |   |                      |
|  optional snapshot|   |  + CDP Dispatcher)   |   |                      |
|  + v8_inspector)  |   |                      |   |                      |
+-------------------+   +----------------------+   +----------------------+
```

---

## Verified Capabilities (v0.5.0)

### 1. Live GNOME Shell 49 Readiness (`docs/gnome-shell-validation.md`)

- **Mutter 17 & `St-17` Live Compositor Context (`Shell-1b`)**: Headless `Meta.create_context` -> `configure(['--headless', '--virtual-monitor', '800x600'])` -> `setup()` -> real `St.Label` and `St.BoxLayout` passes on `/usr/bin/gjs` (`196.3 ms`), **V8 (`236.0 ms`)**, and **SpiderMonkey (`221.9 ms`)**.
- **Real GNOME Shell 49 Core JS & `.gresource` (`Shell-2a`, `Shell-2b`)**: Unmodified `org.gnome.Extensions.{src,data}.gresource`, GTK 4 `ExtensionRow`, and `libshell-17.so` core modules (`params`, `signalTracker`, `extensionUtils`, `Extension`, `InjectionManager`) pass with exact oracle parity on V8 and SpiderMonkey.
- **All 20 Real Ubuntu 25.10 GNOME 49 `extension.js` Files (`Shell-3`)**:
  - ESM load and `Extension` instantiation: **15/16** of oracle-loading extensions (`17/20` total) pass on both V8 and SpiderMonkey.
  - Headless `enable()`/`disable()` lifecycle: **5/5 (100%)** of oracle-passing extensions pass on both V8 and SpiderMonkey.
- **GNOME Shell 49 `libgjs.so.0` Symbol Coverage (`Shell-4`)**: Both `libgjs_v8_compat.so` and `build/adapters/dropin/libgjs.so.0` cover **7/7 (100%)** symbols imported by `/usr/bin/gnome-shell` and `/usr/lib/gnome-shell/libshell-17.so`.
- **Lifecycle Regression (`tests/shell/test_gnome_shell49_lifecycle.mjs`)**: Passes on `/usr/bin/gjs`, V8, and SpiderMonkey with zero GLib or GObject warnings.

### 2. Deep GI/GObject Machinery & Upstream GI Test Suites (`docs/upstream-gi-tests-report.md`)

- **Core GI/GObject Machinery**: `gjs-gi` implements `vfunc_*` class and `GInterface` overrides via `libffi` closures with `super.vfunc_*` parent chaining, GObject toggle references (`g_object_add_toggle_ref` with GC expando survival and zero-leak disposal), and deep GI marshalling (`inout` and multi-`out` including array+length pairs, caller-allocated structs, `GArray`/`GPtrArray`/`GByteArray`, `GList`/`GSList`/`GHashTable`, `GDestroyNotify`, `GObject.Value`, `GLib.Error.matches`, `BigInt` 64-bit, `GObject.Interface`).
- **Upstream GNOME GJS 1.86.0 Core Jasmine Suites (`docs/upstream-gjs-tests-report.md`)**: **14/14 full suites, 200/200 specs (100.0%)** pass identically on `/usr/bin/gjs` 1.86.0, V8, and SpiderMonkey.
- **Upstream GNOME GJS 1.86.0 GI/GObject Jasmine Suites (`docs/upstream-gi-tests-report.md`)**: Against locally compiled `Regress-1.0`, `GIMarshallingTests-1.0`, `WarnLib-1.0`, `Utility-1.0`, and `GjsTestTools-1.0` typelibs, V8 passes **497/692 executed specs (71.8%)** and SpiderMonkey passes **496/692 (71.7%)**, with `testWarnLib` (3/3) and `testParamSpec` (29/29) at 100%.

### 3. Complete Public `<gjs/gjs.h>` Drop-In `libgjs.so.0` ABI (`docs/dropin-libgjs-abi.md`)

- **100% Public C/GObject ABI Parity**: `adapters/gjs_compat_shim/gjs_compat_shim.c` implements **38/38** public `<gjs/gjs.h>` symbols (`GjsContext` with all 7 properties, `GjsProfiler` with real `.syscap` `0xFDCA975E` via `set_filename` and `set_fd`, `GjsCoverage` with LCOV output, `GjsJSError` enum, `gjs_dumpstack`, `gjs_memory_report`, `gjs_context_run_in_realm`, `gjs_context_register_module`, `gjs_context_eval_module`).
- **Dual Build Modes**: `build_shim.sh` builds `build/adapters/libgjs_v8_compat.so` (`SONAME=libgjs_v8_compat.so`). `build_shim.sh --soname-dropin` builds `build/adapters/dropin/libgjs.so.0` (`SONAME=libgjs.so.0`). Both link zero system `libgjs.so.0`.
- **C11 Embedder**: `libgjs_v8_embed.so` exports 18 clean `gjs_v8_*` C11 functions with `resource://` and `file://` URI support.

### 4. FOSS Multi-Provider V8, Optional Snapshots & Split `.deb` Packaging (`docs/v8-providers-and-packaging.md`)

- **Multi-Provider V8 CMake**: `CMakeLists.txt` supports `-DGJS_V8_PROVIDER=auto|system-libnode|system-v8|custom` (`-DGJS_V8_INCLUDE_DIR`, `-DGJS_V8_LIB`) and probes `V8_MAJOR_VERSION`, `V8_COMPRESS_POINTERS`, and `V8_ENABLE_SANDBOX` automatically at configure time.
- **Zero-V8 Builds**: Independent toggles (`-DGJS_BUILD_V8=OFF`, `-DGJS_BUILD_SPIDERMONKEY=ON|OFF`, `-DGJS_BUILD_GJS_LEGACY=ON|OFF`) allow distributions to build SpiderMonkey-only packages with zero V8 or `libnode` dependencies.
- **V8 11 / 12 / 13 Compatibility**: `adapters/v8/v8_adapter.cpp` guards V8 12 and V8 13 C++ API shifts with `#if V8_MAJOR_VERSION` and compiles with zero warnings on V8 11.3.
- **Optional V8 Startup Snapshot**: `gjs_v8_mksnapshot` creates `build/adapters/gjs_v8_snapshot.bin` (`280,002` bytes, magic `GJSV8SN1`, exact `V8::GetVersion()` and ABI bitmask validation). Runtime loading supports `GJS_V8_NO_SNAPSHOT=1`, `GJS_V8_SNAPSHOT_PATH`, and silent fallback when absent or mismatched.
- **5 Split `v0.5.0` Debian Packages**: `scripts/build_deb.sh` builds and smoke-tests `gjs-v8`, `gjs-v8-engine-v8`, `gjs-v8-engine-spidermonkey`, `gjs-v8-engine-legacy`, and `gjs-v8-dev`. The core `gjs-v8` package has zero hard dependency on V8 or `libnode` (`Recommends: gjs-v8-engine-v8 | gjs-v8-engine-spidermonkey`).

### 5. Cross-Engine Parity, Live Ubuntu GNOME 49 & Performance (`docs/benchmarks/baseline-vs-v8.md`)

- **Cross-Engine Compatibility Suite (`docs/compatibility-report.md`)**: **75/75 parity checks + 4/4 CLI smoke checks PASS (0 failures)** across 25 tests (live GTK 4, D-Bus RPC, Cairo, GIO async, GVariant, Sysprof `.syscap`, CDP inspector, REPL).
- **Live Ubuntu 25.10 GNOME 49 Validation (`docs/ubuntu-gnome-validation.md`)**: Suites A, B, and D pass at 100%. **16/16 (100%)** oracle-passing user GNOME 49 extensions pass `prefs.js` on V8 and SpiderMonkey.
- **v0.5.0 Benchmarks**:
  - `js_compute_5m`: **5.835 ms** on V8 vs `6.449 ms` on system GJS 1.86.
  - `gi_fn_10k`: **1.933 ms** on V8 and **0.794 ms** on SpiderMonkey vs `1.834 ms` on system GJS.
  - `gobject_prop_10k`: **3.717 ms** on V8 and **1.325 ms** on SpiderMonkey vs `3.376 ms` on system GJS.
  - `gobject_signal_5k`: **12.329 ms** on V8 and **5.807 ms** on SpiderMonkey vs `9.178 ms` on system GJS.
  - `event_loop_latency`: **0.120 ms** median (`0.133 ms` p95) on V8 and **0.098 ms** median (`0.140 ms` p95) on SpiderMonkey vs `0.169 ms` (`0.205 ms` p95) on system GJS.
  - 50-cycle GI+Signal+MainLoop+GC stress: **0 errors** with flat RSS (`43,028 -> 43,200 KB` V8, `25,992 -> 26,156 KB` SpiderMonkey).

---

## Quick Start

### 1. Build C++ Engine Adapters & Optional V8 Startup Snapshot

```bash
# Default auto-detected FOSS multi-provider build (all 3 adapters + V8 snapshot)
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build

# Zero-V8 SpiderMonkey-only build (no V8 or libnode required)
cmake -S . -B build-sm -G Ninja -DCMAKE_BUILD_TYPE=Release -DGJS_BUILD_V8=OFF -DGJS_BUILD_GJS_LEGACY=OFF
cmake --build build-sm

# Custom standalone V8 12/13 build
cmake -S . -B build-v8 -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DGJS_V8_PROVIDER=custom \
  -DGJS_V8_INCLUDE_DIR=/opt/v8/include \
  -DGJS_V8_LIB=/opt/v8/lib/libv8_monolith.a
cmake --build build-v8

# Verify ABI v4 conformance (with and without V8 startup snapshot)
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so
GJS_V8_NO_SNAPSHOT=1 ./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_spidermonkey.so
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_gjs_legacy.so
```

### 2. Build Rust Workspace, C11 Embedder & Drop-In `libgjs.so.0` Shim

```bash
cargo build --release --workspace
xvfb-run -a cargo test --workspace -- --test-threads=1

# Build both libgjs_v8_compat.so and drop-in SONAME=libgjs.so.0
bash adapters/gjs_compat_shim/build_shim.sh
bash adapters/gjs_compat_shim/build_shim.sh --soname-dropin
```

### 3. Run Unmodified GJS Scripts, Profiler, CDP Inspector & REPL

```bash
./target/release/gjs-v8 --engine=v8 -m tests/m1/m1_smoke.mjs
./target/release/gjs-v8 --engine=spidermonkey -m tests/m1/m1_smoke.mjs
./target/release/gjs-v8 --engine=gjs-legacy -m tests/m1/m1_smoke.mjs

# Disable optional V8 startup snapshot at runtime
GJS_V8_NO_SNAPSHOT=1 ./target/release/gjs-v8 --engine=v8 -m tests/m1/m1_smoke.mjs

# Capture Chrome DevTools JSON or binary GNOME Sysprof .syscap profile
./target/release/gjs-v8 --engine=v8 --profile=/tmp/gjs-v8-prof.json -m tests/compat/19_gnome_shell_multi_extension_stress.mjs
./target/release/gjs-v8 --engine=v8 --profile=/tmp/gjs-v8-prof.syscap -m tests/compat/19_gnome_shell_multi_extension_stress.mjs

# Remote CDP inspector (WebSocket or stdio) and interactive REPL
./target/release/gjs-v8 --engine=v8 --inspect=127.0.0.1:9229 -m tests/m1/m1_smoke.mjs
printf '{"id":1,"method":"Runtime.evaluate","params":{"expression":"21 * 2"}}\n' | ./target/release/gjs-v8 --engine=v8 --inspect-stdio
./target/release/gjs-v8 --engine=v8 -d
```

### 4. Run Verification, Benchmark & Split `.deb` Packaging Suites

```bash
python3 scripts/run_compat_suite.py
python3 scripts/run_upstream_gjs_tests.py
bash scripts/build_gi_test_typelibs.sh
python3 scripts/run_upstream_gi_tests.py
python3 scripts/validate_ubuntu_gnome.py
bash scripts/fetch_gnome_shell_ref.sh
python3 scripts/validate_gnome_shell.py
python3 benchmarks/run_benchmarks.py
bash scripts/install_stage.sh
bash scripts/build_deb.sh
```

---

## Documentation Index

- **Phase 1 Audit**: [docs/phase1-gjs-audit.md](docs/phase1-gjs-audit.md)
- **C ABI v4 Contract**: [docs/c-abi-spec.md](docs/c-abi-spec.md)
- **System & LLD Architecture**: [docs/architecture.md](docs/architecture.md)
- **Cross-Engine Interoperability**: [docs/cross-engine-interop.md](docs/cross-engine-interop.md)
- **FOSS V8 Providers, Snapshots & Split Packaging (v0.5.0)**: [docs/v8-providers-and-packaging.md](docs/v8-providers-and-packaging.md)
- **Drop-In `libgjs.so.0` C/GObject ABI Parity (38/38 Public Symbols)**: [docs/dropin-libgjs-abi.md](docs/dropin-libgjs-abi.md)
- **Live GNOME Shell 49 Validation Report**: [docs/gnome-shell-validation.md](docs/gnome-shell-validation.md)
- **Compatibility Report (75/75 Parity + 4/4 CLI PASS)**: [docs/compatibility-report.md](docs/compatibility-report.md)
- **Upstream GNOME GJS 1.86.0 Core Jasmine Report (14/14, 200/200 PASS)**: [docs/upstream-gjs-tests-report.md](docs/upstream-gjs-tests-report.md)
- **Upstream GNOME GJS 1.86.0 GI/GObject Jasmine Report**: [docs/upstream-gi-tests-report.md](docs/upstream-gi-tests-report.md)
- **Live Ubuntu 25.10 GNOME 49 Validation Report**: [docs/ubuntu-gnome-validation.md](docs/ubuntu-gnome-validation.md)
- **Performance, Snapshot & Stability Benchmarks (v0.5.0)**: [docs/benchmarks/baseline-vs-v8.md](docs/benchmarks/baseline-vs-v8.md)
- **Gradual Migration & Embedding Guide**: [docs/migration-guide.md](docs/migration-guide.md)
- **Production Readiness & Security Maintenance**: [docs/production-readiness.md](docs/production-readiness.md)
