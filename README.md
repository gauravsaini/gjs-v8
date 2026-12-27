# GJS-V8: Engine-Neutral JavaScript Runtime for GNOME GJS (v0.5.0)

**Goal:** Replace the JavaScript engine. Keep the GNOME JavaScript ecosystem unchanged.

`gjs-v8` provides an engine-neutral runtime layer for GNOME GJS. It runs unmodified GNOME applications, ES modules, and GNOME Shell 49 extensions on **Google V8** (V8 11 to V8 14) or **Mozilla SpiderMonkey 140** through one stable C11 ABI.

---

## Status at a Glance (v0.5.0)

| Verification Area | Result | Report |
| --- | --- | --- |
| Cross-engine parity suite | **75/75** parity checks + **4/4** CLI checks pass | [compatibility-report.md](docs/compatibility-report.md) |
| Upstream GNOME GJS 1.86 core Jasmine | **14/14** suites, **200/200** specs pass on V8 11.3, V8 14.6, and SM 140 | [upstream-gjs-tests-report.md](docs/upstream-gjs-tests-report.md) |
| Upstream GNOME GJS 1.86 GI/GObject Jasmine | **12/12** suites pass (**1,655/1,655** active specs pass, **0** failures; 135 upstream tests are marked pending) identically on `/usr/bin/gjs`, V8, and SM 140 | [upstream-gi-tests-report.md](docs/upstream-gi-tests-report.md) |
| Live Chrome DevTools Protocol (CDP) suite | **5/5** multi-frame WebSocket scenarios pass (`--inspect`, `--inspect-brk`, breakpoints, stepping, `scriptParsed`, `consoleAPICalled`, live `GLib.MainLoop` attach, heap snapshots, auto-resume/reconnect) | [test_live_cdp.py](tests/cdp/test_live_cdp.py) |
| Live Ubuntu 25.10 GNOME 49 user `prefs.js` | **16/16** oracle-passing extensions pass on V8 11.3, V8 14.6, and SM 140 | [ubuntu-gnome-validation.md](docs/ubuntu-gnome-validation.md) |
| Live GNOME Shell 49 and Mutter 17 | `Shell-1a/1b/2a/2b` pass; **16/16** extensions load; **5/5** lifecycles pass; **0** remaining gaps | [gnome-shell-validation.md](docs/gnome-shell-validation.md) |
| Public `<gjs/gjs.h>` C/GObject ABI | **38/38** public symbols + **7/7** GNOME Shell 49 imports | [dropin-libgjs-abi.md](docs/dropin-libgjs-abi.md) |
| Rust workspace and C++ ABI tests | **31/31** Rust tests and **3/3** ABI v5 adapters pass; **0** leaked handles; **0** warnings | [c-abi-spec.md](docs/c-abi-spec.md) |
| FOSS split Debian packages | **5** independent `.deb` packages; zero hard V8 dependency | [v8-providers-and-packaging.md](docs/v8-providers-and-packaging.md) |

---

## Architecture Overview

```text
+-----------------------------------------------------------------------+
|  Unmodified GNOME JS Applications, ES Modules, and GNOME Shell 49     |
|  CLI `gjs-v8`, `libgjs_v8_embed.so`, `libgjs_v8_compat.so`, or        |
|  drop-in `build/adapters/dropin/libgjs.so.0` (38/38 public symbols)   |
+-----------------------------------------------------------------------+
                                   |
+-----------------------------------------------------------------------+
|  Rust Runtime Manager (`gjs-runtime`, `gjs-embedder`, `gjs-sysprof`)  |
|  - Pure ES module resolver (`gi://`, `cairo`, `console`, `system`,    |
|    `resource:///`, `file://`)                                         |
|  - Standard globals and legacy modules (WHATWG `console`,             |
|    `imports.*`, `TextEncoder`, `TextDecoder`, `window`)               |
|  - `--profile=*.{json,syscap}` (Sysprof `sysprof-capture-4`),         |
|    live CDP `--inspect` / `--inspect-brk` / `--inspect-stdio`, REPL   |
|  - Engine-neutral GI bridge (`gjs-gi`): `vfunc_*` overrides, toggle   |
|    refs, live GTK 4 / libadwaita / Mutter 17 / `St-17` / `Gio.DBus`   |
|  - Native Cairo 2D module (`gjs-cairo`) and cross-engine interop      |
+-----------------------------------------------------------------------+
                                   |
        Engine-Neutral C11 ABI v5 (`engine/include/gjs_engine_abi.h`)
        Dynamic plugin load via `dlopen(..., RTLD_NOW | RTLD_LOCAL)`
                                   |
        +--------------------------+--------------------------+
        |                          |                          |
+-------------------+   +----------------------+   +----------------------+
| C++ V8 Adapter    |   | C++ SpiderMonkey 140 |   | Retained GJS Legacy  |
| libgjs_adapter_v8 |   | libgjs_adapter_      |   | libgjs_adapter_      |
| (V8 11-14 FOSS    |   | spidermonkey         |   | gjs_legacy (libgjs)  |
|  multi-provider + |   | (SM 140 + fast paths |   |                      |
|  O(1) slots +     |   |  + CDP dispatcher)   |   |                      |
|  optional snap)   |   |                      |   |                      |
+-------------------+   +----------------------+   +----------------------+
```

---

## Verified Capabilities

### 1. GNOME Shell 49 Readiness

- `Shell-1a` (`Meta-17`, `Clutter-17`, `Cogl-17`, `Mtk-17`, `Shell-17`, `St-17`, and `Mtk.Rectangle` dictionary construction) passes on `/usr/bin/gjs`, V8, and SpiderMonkey.
- Live headless Mutter 17 (`Meta.create_context`, `configure`, `setup`, `St.Label`, and `St.BoxLayout`) passes on `/usr/bin/gjs`, V8, and SpiderMonkey.
- Unmodified `org.gnome.Extensions.{src,data}.gresource`, GTK 4 `ExtensionRow`, and `libshell-17.so` core modules pass with exact oracle parity.
- Across all 20 installed Ubuntu 25.10 GNOME 49 `extension.js` files, all 16 of 16 oracle-loading extensions load on both V8 and SpiderMonkey (17 of 20 total). All 5 oracle-passing headless `enable()` and `disable()` lifecycles pass on both engines.
- `gjs-runtime` provides `imports.tweener.tweener` and `imports._gi.{gobject_prototype_symbol, hook_up_vfunc_symbol}` for GNOME Shell 49 extensions and `InjectionManager` overrides. This release resolves all previously tracked GNOME Shell 49 gaps (0 remaining).
- Both `libgjs_v8_compat.so` and `build/adapters/dropin/libgjs.so.0` provide all 7 `gjs_*` symbols that `/usr/bin/gnome-shell` and `libshell-17.so` import.
- The standalone lifecycle test [test_gnome_shell49_lifecycle.mjs](tests/shell/test_gnome_shell49_lifecycle.mjs) passes on all three engines with zero GLib or GObject warnings.
- Read the full results in [docs/gnome-shell-validation.md](docs/gnome-shell-validation.md).

### 2. GI and GObject Machinery

- `gjs-gi` implements `vfunc_*` overrides for GObject classes and `GInterface` types through `libffi` closures. Subclasses chain to parent methods with `super.vfunc_*`.
- GObject toggle references (`g_object_add_toggle_ref`) use a thread-safe integer token registry and post-GC teardown hooks. They keep JavaScript wrapper properties alive during garbage collection while C holds a reference. The runtime frees each wrapper cleanly after C releases its reference.
- Deep GI marshalling supports `inout` and multi-`out` array pairs, caller-allocated structs, `GClosure`, `GArray`, `GPtrArray`, `GByteArray`, `GList`, `GSList`, `GHashTable`, `GDestroyNotify`, `GObject.Value`, `GLib.Error.matches`, `GObject.ParamSpec.jsobject`, 64-bit `BigInt`, and `GObject.Interface`.
- All 14 unmodified upstream GNOME GJS 1.86.0 core Jasmine suites (200 of 200 specs) pass on `/usr/bin/gjs`, V8 11.3, V8 14.6, and SpiderMonkey 140.
- Against locally compiled `Regress-1.0`, `GIMarshallingTests-1.0`, `WarnLib-1.0`, `Utility-1.0`, and `GjsTestTools-1.0` typelibs (pinned to upstream `gobject-introspection-tests` commit `56dae4fa`), all 12 of 12 upstream GI/GObject Jasmine suites pass with zero failures and zero crashes on `/usr/bin/gjs`, V8, and SpiderMonkey 140.
- All three runtimes pass all 1,655 active specs (0 failures; 135 of the 1,790 upstream specs are marked pending in upstream GJS): `testWarnLib` (3/3), `testParamSpec` (29/29), `testGObjectValue` (183/183 active, 14 pending), `testExceptions` (31/31 active, 1 pending), `testGLib` (55/55 active, 1 pending), `testGio` (46/46), `testIntrospection` (16/16 active, 5 pending), `testGObjectInterface` (37/37), `testGObjectClass` (130/130 active, 2 pending), `testGObjectDestructionAccess` (53/53 active, 1 pending), `testRegress` (340/340 active, 41 pending), and `testGIMarshalling` (732/732 active, 70 pending).
- Read the reports in [docs/upstream-gjs-tests-report.md](docs/upstream-gjs-tests-report.md) and [docs/upstream-gi-tests-report.md](docs/upstream-gi-tests-report.md).

### 3. Live Chrome DevTools Protocol (CDP) Debugging

- `gjs-v8 --engine=v8` provides a full-duplex HTTP and RFC6455 WebSocket CDP inspector through C ABI v5 (`--inspect[=HOST:PORT]`, `--inspect-brk[=HOST:PORT]`, and `--inspect-stdio`).
- The background server answers `/json/version`, `/json`, and `/json/list` concurrently while a WebSocket debugging session is open.
- Every `V8Inspector` response and push notification streams immediately as a separate WebSocket text frame (`Runtime.executionContextCreated`, `Debugger.scriptParsed`, `Runtime.consoleAPICalled`, `Debugger.paused`, `Debugger.resumed`, and `HeapProfiler.addHeapSnapshotChunk`).
- `--inspect-brk` waits for `Runtime.runIfWaitingForDebugger` and pauses on the first executable statement of both classic `.js` scripts and ES `.mjs` modules (skipping internal `<gjs-*` and `<gi-*` helpers).
- Incoming CDP messages wake both running V8 JavaScript (via `v8::Isolate::RequestInterrupt`) and sleeping `GLib.MainLoop` event loops (via `g_main_context_invoke_full`), so DevTools attaches live to running GLib and GTK applications.
- If a DevTools client disconnects while execution is paused, the adapter skips remaining pauses and resumes execution automatically. A second client can reconnect and receive a fresh session.
- [tests/cdp/test_live_cdp.py](tests/cdp/test_live_cdp.py) validates all 5 multi-frame scenarios with a pure-stdlib RFC6455 WebSocket client (5/5 PASS, 0 failures).

### 4. Drop-In `libgjs.so.0` C ABI

- [gjs_compat_shim.c](adapters/gjs_compat_shim/gjs_compat_shim.c) implements all 38 public `<gjs/gjs.h>` symbols.
- Supported APIs include `GjsContext` (all 7 GObject properties), `GjsProfiler` (binary `.syscap` `0xFDCA975E` via `set_filename` and `set_fd`), `GjsCoverage` (LCOV output), `GjsJSError`, `gjs_dumpstack`, `gjs_memory_report`, `gjs_context_run_in_realm`, `gjs_context_register_module`, and `gjs_context_eval_module`.
- [build_shim.sh](adapters/gjs_compat_shim/build_shim.sh) builds `build/adapters/libgjs_v8_compat.so` by default. Pass `--soname-dropin` to build `build/adapters/dropin/libgjs.so.0` with `SONAME=libgjs.so.0`. Neither binary links system `/usr/lib/.../libgjs.so.0`.
- `libgjs_v8_embed.so` exports 18 C11 `gjs_v8_*` functions and supports `resource://` and `file://` module URIs.
- Read the symbol audit in [docs/dropin-libgjs-abi.md](docs/dropin-libgjs-abi.md).

### 5. FOSS Multi-Provider V8 and Split Packages

- [CMakeLists.txt](CMakeLists.txt) supports `-DGJS_V8_PROVIDER=auto|system-libnode|system-v8|custom`. CMake detects `V8_MAJOR_VERSION`, `V8_COMPRESS_POINTERS`, and `V8_ENABLE_SANDBOX` automatically at configure time.
- Independent engine toggles (`-DGJS_BUILD_V8=OFF`, `-DGJS_BUILD_SPIDERMONKEY=ON|OFF`, `-DGJS_BUILD_GJS_LEGACY=ON|OFF`) let users and distributions build SpiderMonkey-only binaries with zero V8 dependency.
- [v8_adapter.cpp](adapters/v8/v8_adapter.cpp) supports V8 11, 12, 13, and 14 with zero compiler warnings. It stores native GObject pointers in O(1) internal fields.
- [v8_mksnapshot.cpp](tools/v8_mksnapshot/v8_mksnapshot.cpp) creates an optional startup snapshot (`gjs_v8_snapshot.bin`). Set `GJS_V8_NO_SNAPSHOT=1` to disable it. The adapter falls back silently if the snapshot is absent or does not match the V8 version.
- [build_deb.sh](scripts/build_deb.sh) builds 5 split `v0.5.0` Debian packages: `gjs-v8`, `gjs-v8-engine-v8`, `gjs-v8-engine-spidermonkey`, `gjs-v8-engine-legacy`, and `gjs-v8-dev`. The core `gjs-v8` package does not require V8 or `libnode` (`Recommends: gjs-v8-engine-v8 | gjs-v8-engine-spidermonkey`).
- Read the provider guide in [docs/v8-providers-and-packaging.md](docs/v8-providers-and-packaging.md).

### 6. Performance Summary

Measured on Ubuntu 25.10 (`x86_64`) with one unchanged `target/release/gjs-v8` binary loading Ubuntu `libnode.so.115` (**V8 11.3**), Linuxbrew `libnode.so.147` (**V8 14.6**), or Ubuntu `libmozjs-140` (**SpiderMonkey 140**).

| Benchmark (5-Run Median) | System GJS 1.86 | V8 11.3 | V8 14.6 | GJS-V8 SM 140 |
| --- | ---: | ---: | ---: | ---: |
| Cold ESM startup (wall) | 29.00 ms | 40.14 ms | **28.47 ms** | **19.30 ms** |
| Cold GI import `GLib+GObject+Gio` (wall) | 39.31 ms | 44.31 ms | **34.25 ms** | **24.88 ms** |
| Warmed JS 50M integer loop | 101.52 ms | 42.10 ms | **36.34 ms** | 60.88 ms |
| Warmed JSON round-trip x50,000 | 43.01 ms | 68.81 ms | **33.43 ms** | 42.48 ms |
| Warmed GI `get_monotonic_time()` x100,000 | 16.32 ms | **9.73 ms** | 14.57 ms | **3.87 ms** |
| Warmed GObject prop get+set x100,000 | 36.17 ms | **13.40 ms** | 32.16 ms | **11.00 ms** |
| Cold GObject prop get+set x10,000 | 3.60 ms | **2.12 ms** | 3.85 ms | **1.37 ms** |
| Peak RSS (`startup_esm`) | 29.7 MB | 38.7 MB | 38.1 MB | **24.0 MB** |

50-cycle GI, signal, MainLoop, and GC stress tests complete with 0 errors and flat RSS (`+144 KB` on V8 11.3, `+188 KB` on SpiderMonkey 140). Read the full tables in [docs/benchmarks/v8-11-vs-v8-14.md](docs/benchmarks/v8-11-vs-v8-14.md) and [docs/benchmarks/baseline-vs-v8.md](docs/benchmarks/baseline-vs-v8.md).

---

## Quick Start

### 1. Build the C++ Adapters and Optional V8 Snapshot

```bash
# Build all three adapters and the optional V8 startup snapshot.
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build

# Build SpiderMonkey only (zero V8 or libnode dependency).
cmake -S . -B build-sm -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DGJS_BUILD_V8=OFF -DGJS_BUILD_GJS_LEGACY=OFF
cmake --build build-sm

# Build against a custom V8 12, 13, or 14 library (example: libnode.so.147).
cmake -S . -B build-v8 -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DGJS_V8_PROVIDER=custom \
  -DGJS_V8_INCLUDE_DIR=/opt/v8/include \
  -DGJS_V8_LIB=/opt/v8/lib/libv8_monolith.a
cmake --build build-v8

# Run ABI v5 tests on each adapter.
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so
GJS_V8_NO_SNAPSHOT=1 ./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_spidermonkey.so
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_gjs_legacy.so
```

### 2. Build the Rust Runtime, Embedder, and Drop-In Shim

```bash
cargo build --release --workspace
xvfb-run -a dbus-run-session -- cargo test --workspace -- --test-threads=1

# Build libgjs_v8_compat.so and drop-in SONAME=libgjs.so.0.
bash adapters/gjs_compat_shim/build_shim.sh
bash adapters/gjs_compat_shim/build_shim.sh --soname-dropin
```

### 3. Run GJS Scripts, Profiler, Inspector, and REPL

```bash
./target/release/gjs-v8 --engine=v8 -m tests/m1/m1_smoke.mjs
./target/release/gjs-v8 --engine=spidermonkey -m tests/m1/m1_smoke.mjs
./target/release/gjs-v8 --engine=gjs-legacy -m tests/m1/m1_smoke.mjs

# Skip the optional V8 startup snapshot at runtime.
GJS_V8_NO_SNAPSHOT=1 ./target/release/gjs-v8 --engine=v8 -m tests/m1/m1_smoke.mjs

# Record Chrome DevTools JSON or binary GNOME Sysprof .syscap profiles.
./target/release/gjs-v8 --engine=v8 --profile=/tmp/gjs-v8-prof.json -m tests/compat/19_gnome_shell_multi_extension_stress.mjs
./target/release/gjs-v8 --engine=v8 --profile=/tmp/gjs-v8-prof.syscap -m tests/compat/19_gnome_shell_multi_extension_stress.mjs

# Start the live CDP inspector (attach mid-run, break on line 1, or stdio) or interactive REPL.
./target/release/gjs-v8 --engine=v8 --inspect=127.0.0.1:9229 -m tests/m1/m1_smoke.mjs
./target/release/gjs-v8 --engine=v8 --inspect-brk=127.0.0.1:9229 -m tests/m1/m1_smoke.mjs
printf '{"id":1,"method":"Runtime.evaluate","params":{"expression":"21 * 2"}}\n' | ./target/release/gjs-v8 --engine=v8 --inspect-stdio
./target/release/gjs-v8 --engine=v8 -d
```

### 4. Run Verification, Benchmarks, and Split Packaging

```bash
python3 tests/cdp/test_live_cdp.py
python3 scripts/run_compat_suite.py
python3 scripts/run_upstream_gjs_tests.py
bash scripts/build_gi_test_typelibs.sh
python3 scripts/run_upstream_gi_tests.py
python3 scripts/validate_ubuntu_gnome.py
bash scripts/fetch_gnome_shell_ref.sh
python3 scripts/validate_gnome_shell.py
python3 benchmarks/run_benchmarks.py
python3 scripts/bench_v8_providers.py
bash scripts/install_stage.sh
bash scripts/build_deb.sh
```

---

## Documentation Index

- **Phase 1 GJS Audit**: [docs/phase1-gjs-audit.md](docs/phase1-gjs-audit.md)
- **C ABI v5 Specification**: [docs/c-abi-spec.md](docs/c-abi-spec.md)
- **System and LLD Architecture**: [docs/architecture.md](docs/architecture.md)
- **Cross-Engine Interoperability**: [docs/cross-engine-interop.md](docs/cross-engine-interop.md)
- **FOSS V8 Providers, Snapshots, and Split Packaging**: [docs/v8-providers-and-packaging.md](docs/v8-providers-and-packaging.md)
- **Drop-In `libgjs.so.0` C/GObject ABI**: [docs/dropin-libgjs-abi.md](docs/dropin-libgjs-abi.md)
- **GNOME Shell 49 Validation Report**: [docs/gnome-shell-validation.md](docs/gnome-shell-validation.md)
- **Cross-Engine Compatibility Report**: [docs/compatibility-report.md](docs/compatibility-report.md)
- **Upstream GJS 1.86 Core Jasmine Report**: [docs/upstream-gjs-tests-report.md](docs/upstream-gjs-tests-report.md)
- **Upstream GJS 1.86 GI/GObject Jasmine Report**: [docs/upstream-gi-tests-report.md](docs/upstream-gi-tests-report.md)
- **Live Ubuntu 25.10 GNOME 49 Validation Report**: [docs/ubuntu-gnome-validation.md](docs/ubuntu-gnome-validation.md)
- **4-Way V8 11.3 vs V8 14.6 vs SpiderMonkey Benchmarks**: [docs/benchmarks/v8-11-vs-v8-14.md](docs/benchmarks/v8-11-vs-v8-14.md)
- **Baseline Performance and Stability Benchmarks**: [docs/benchmarks/baseline-vs-v8.md](docs/benchmarks/baseline-vs-v8.md)
- **Gradual Migration and Embedding Guide**: [docs/migration-guide.md](docs/migration-guide.md)
- **Production Readiness and Security Maintenance**: [docs/production-readiness.md](docs/production-readiness.md)
