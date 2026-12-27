# GJS-V8: Incremental JavaScript Engine Migration Layer for GNOME GJS (v0.4.0)

**Philosophy**: *Replace the JavaScript engine, not the GNOME JavaScript ecosystem.*

`gjs-v8` implements an engine-neutral compatibility architecture that enables incremental migration of GNOME GJS from **Mozilla SpiderMonkey** to **Google V8** without modifying existing GNOME applications, Shell extensions, or JavaScript APIs.

---

## Architecture Overview

```
+-----------------------------------------------------------------------+
|  Unmodified GNOME JS Applications, ES Modules & GNOME Shell Extensions |
|  (CLI `gjs-v8`, `libgjs_v8_embed.so`, or drop-in `libgjs_v8_compat.so` |
|   implementing upstream `<gjs/gjs.h>` `GjsContext` GObject ABI)        |
+-----------------------------------------------------------------------+
                                   |
+-----------------------------------------------------------------------+
|  Rust Runtime Manager (`gjs-runtime`, `gjs-embedder`, `gjs-sysprof`)   |
|  - Pure ES module resolver (`gi://`, `cairo`, `console`, `system`,     |
|    `resource:///`, `file://`)                                          |
|  - Standard globals & legacy modules (WHATWG `console` via             |
|    `GLib.log_structured`, `imports.{signals,mainloop,lang,format,      |
|    gettext,byteArray,package}`, `TextEncoder/Decoder`, `window`)       |
|  - CLI `--profile=*.{json,syscap}` (real Sysprof `sysprof-capture-4`), |
|    CDP `--inspect` (WebSocket) / `--inspect-stdio`, interactive REPL   |
|  - Engine-neutral GI / GObject / Live GTK 4 (`Gtk.Template`,           |
|    `ClosureExpression`) / libadwaita / Gio.DBus (`makeProxyWrapper`,   |
|    `wrapJSObject`) (`gjs-gi`)                                          |
|  - Engine-neutral native Cairo 2D module (`gjs-cairo`)                 |
|  - Deterministic cross-engine GObject interop (`gjs-interop`)          |
+-----------------------------------------------------------------------+
                                   |
        Small Engine-Neutral C11 ABI v4 (`engine/include/gjs_engine_abi.h`)
        Dynamically loaded via `dlopen(..., RTLD_NOW | RTLD_LOCAL)`
                                   |
        +--------------------------+--------------------------+
        |                          |                          |
+-------------------+   +----------------------+   +----------------------+
| C++ V8 Adapter    |   | C++ SpiderMonkey 140 |   | Retained GJS Legacy  |
| libgjs_adapter_v8 |   | libgjs_adapter_      |   | libgjs_adapter_      |
| (V8 11.3 + Fast   |   | spidermonkey         |   | gjs_legacy (libgjs)  |
|  API v8::CFunction|   | (SM 140 + Fast Paths |   |                      |
|  + v8_inspector)  |   |  + CDP Dispatcher)   |   |                      |
+-------------------+   +----------------------+   +----------------------+
```

## Capabilities & Verification Status (v0.4.0)

- **Cross-Engine Compatibility Suite (`docs/compatibility-report.md`)**: **75/75 backend parity checks + 4/4 CLI smoke checks passing (0 failures)** comparing `gjs-v8 --engine=v8`, `gjs-v8 --engine=spidermonkey`, and `gjs-v8 --engine=gjs-legacy` byte-for-byte against system `/usr/bin/gjs` 1.86.0 across **25 unmodified GJS tests**:
  - Core ECMAScript, ES modules (`import.meta.url`, dynamic `import()`, top-level `await`, `resource:///`, `'console'`), legacy `imports.gi.*`
  - **Live GTK 4 GUI Widgets (`xvfb-run`)**: `GInitiallyUnowned` floating ref sinking, `Gtk.init()`, `Gtk.Box`, `Gtk.Label`, `Gtk.Button`, `GObject.registerClass` custom `Gtk.Box`/`Adw.PreferencesGroup` subclassing, `Gtk.Widget` `Template`/`Children`/`InternalChildren`/`CssName`, `Gtk.ClosureExpression`, child widget tree traversal, and `clicked` signal mutation
  - **Live D-Bus Session RPC (`dbus-run-session`)**: `Gio.DBus.session`/`system`, `get_unique_name()`, `call_sync` (`GetId`, `ListNames`, `NameHasOwner`) with `GLib.VariantType` and `GLib.Variant.deepUnpack()`, plus `Gio.DBusProxy.makeProxyWrapper` and `Gio.DBusExportedObject.wrapJSObject`
  - **GObject Bindings & Legacy Modules**: `GObject.bind_property` (`SYNC_CREATE | BIDIRECTIONAL` + `unbind()`), `connectObject`/`disconnectObject`, canonical `GType`/`GObject.ParamSpec`/`GObject.Class`, WHATWG `console` + `GLib.log_structured`/`log_set_writer_func`, `imports.{signals,mainloop,lang,format,gettext,package}`
  - Full `GLib.Variant`, real GIO async I/O + `Gio._promisify`, `GLib.Bytes`, `Uint8Array`, `TextEncoder`/`TextDecoder`, native `cairo` 2D drawing, `Gio.Application`, 3-concurrent-extension x 3-cycle stress, and full-stack GNOME Shell/App integration (`23_gnome_shell_full_stack.mjs`)
  - **CLI Tooling**: `--profile=*.json` (Chrome DevTools CPU profile), `--profile=*.syscap` (real binary GNOME Sysprof capture with `0xFDCA975E` magic), `--inspect-stdio` & `--inspect[=127.0.0.1:9229]` (real `v8_inspector` CDP), and interactive stdin REPL
- **Real Upstream GNOME GJS 1.86.0 Jasmine Suite (`docs/upstream-gjs-tests-report.md`)**:
  - Executes unmodified upstream `jasmine.js` (3.6.0) + 14 self-contained upstream GNOME GJS 1.86.0 test suites (200/200 specs on system `/usr/bin/gjs` oracle).
  - **14/14 full suites 100% PASS — 200/200 specs (100.0%, 0 failures, 0 pending)** identically across system `/usr/bin/gjs` 1.86.0, `gjs-v8 --engine=v8`, and `gjs-v8 --engine=spidermonkey` (`testself` 6/6, `testGlobal` 10/10, `testMainloop` 8/8, `testSignals` 42/42, `testLang` 9/9, `testFormat` 12/12, `testGettext` 1/1, `testCairoModule` 3/3, `testAsync` 10/10, `testTimers` 16/16, `testPromise` 3/3, `testGTypeClass` 8/8, `testConsole` 68/68, `testGLibLogWriter` 4/4).
- **Live Ubuntu 25.10 GNOME 49 Validation (`docs/ubuntu-gnome-validation.md`)**:
  - **Suite A (Live Ubuntu session + GNOME typelibs)**: Live user D-Bus, dconf `Gio.Settings`, `Adw.StyleManager` portal, GTK 4.20, libadwaita 1.8, Soup 3.0, Pango 1.0, GDesktopEnums 3.0, Notify 0.7, Secret 1.0 — **100% PASS** on `/usr/bin/gjs`, V8, and SpiderMonkey.
  - **Suite B (Real Ubuntu `/usr/share/gnome-shell/*.gresource` ESM)**: Real `org.gnome.Shell.Extensions.src.gresource` AND `org.gnome.Extensions.src.gresource` `resource:///` module imports — **100% PASS** on `/usr/bin/gjs`, V8, and SpiderMonkey.
  - **Suite C (Real User-Installed GNOME 49 Shell Extensions)**: **16/16 (100%)** of oracle-passing real Ubuntu 25.10 GNOME 49 user extensions pass `prefs.js` execution on **both V8 and SpiderMonkey** (including `blur-my-shell@aunetx`, `caffeine@patapon.info`, `Vitals@CoreCoding.com`, `dash2dock-lite@icedman.github.com`, `just-perfection-desktop@just-perfection`, `appindicatorsupport@rgcjonas.gmail.com`, and 10 more).
  - **Suite D (Drop-In Shim & Packaged `.deb`)**: `libgjs_v8_compat.so` (`<gjs/gjs.h>`, zero `libgjs.so.0`) **PASS** on V8 (`294.9 ms`) and SpiderMonkey (`274.6 ms`); extracted `gjs-v8_0.4.0_amd64.deb` live Ubuntu Adw + GSettings **PASS** (`320.0 ms`).
- **ABI v4 V8 Fast API Performance & Stability (`docs/benchmarks/baseline-vs-v8.md`)**:
  - V8 Fast API (`v8::CFunction::Make`) + zero-handle direct C `bool`/`i32`/`f64` GObject property accessors + fused `WeakRef` signal dispatch sustain **2.5x–5.8x** lower GI/GObject/signal latency than v0.2.0 (**6.5x–14.7x** over M1):
    - `gi_fn_10k`: **`2.09 ms`** on V8, **`1.641 ms`** on SpiderMonkey (faster than system `/usr/bin/gjs` `1.77 ms`)
    - `gobject_prop_10k`: **`4.28 ms`** on V8 (5.8x faster than v0.2.0's `25.01 ms`, approaching system GJS `3.337 ms`)
    - `gobject_signal_5k`: **`10.653 ms`** on V8, **`8.728 ms`** on SpiderMonkey (faster than system GJS `9.486 ms`)
    - `js_compute_5m`: **`5.546 ms`** on V8 (faster than system GJS `6.516 ms`)
    - `event_loop_latency`: **`0.156 ms`** median (`0.134 ms` p95) on V8 and **`0.114 ms`** median (`0.162 ms` p95) on SpiderMonkey (both lower jitter than system GJS `0.168 ms` median / `0.205 ms` p95)
  - 50-cycle GI+Signal+MainLoop+GC stability stress passes with **0 errors** and flat RSS (`42,540 -> 42,792 KB` V8 in `382.82 ms`, `25,496 -> 25,644 KB` SpiderMonkey in `485.07 ms`).
- **Drop-In `GjsContext` Shim & C11 Embedder**:
  - `libgjs_v8_compat.so` implements upstream `<gjs/gjs.h>` `GjsContext` GObject ABI backed by `libgjs_v8_embed.so` (verified by `tests/embedder/test_gjs_dropin_host.c` with zero `libgjs.so.0` linkage on V8 & SpiderMonkey).
- **Reproducible Debian Packaging**: `scripts/build_deb.sh` builds and smoke-tests `dist-stage/gjs-v8_0.4.0_amd64.deb` (including `libgjs_v8_compat.so`) and `dist-stage/gjs-v8-dev_0.4.0_amd64.deb` with zero root privileges required.

## Quick Start

### 1. Build C++ Engine Adapters & ABI v4 Tests

```bash
cmake -S . -B build -G Ninja
cmake --build build

# Verify ABI v4 conformance across all 3 adapters
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_spidermonkey.so
./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_gjs_legacy.so
```

### 2. Build & Test Rust Workspace, C11 Embedder & Drop-In `GjsContext` Shim

```bash
cargo build --release --workspace
cargo test --workspace -- --test-threads=1

# Build drop-in GjsContext compatibility library (build/adapters/libgjs_v8_compat.so)
bash adapters/gjs_compat_shim/build_shim.sh

# Compile and run C11 embedder test against libgjs_v8_embed.so
gcc -std=c11 -Wall -Wextra -Werror tests/embedder/test_c_embedder.c \
  -Iengine/include -Ltarget/release -lgjs_v8_embed \
  -Wl,-rpath,$(pwd)/target/release -o /tmp/test_c_embedder
/tmp/test_c_embedder

# Compile and run drop-in <gjs/gjs.h> host linked ONLY to libgjs_v8_compat.so (no libgjs.so.0)
gcc -Wall -Wextra -Werror tests/embedder/test_gjs_dropin_host.c \
  -Ithird_party/sysroot/usr/include/gjs-1.0 $(pkg-config --cflags --libs glib-2.0 gobject-2.0) \
  -Lbuild/adapters -Ltarget/release -lgjs_v8_compat -lgjs_v8_embed \
  -Wl,-rpath,$(pwd)/build/adapters:$(pwd)/target/release -o /tmp/test_gjs_dropin_host
GJS_ENGINE=v8 /tmp/test_gjs_dropin_host tests/m1/m1_smoke.mjs
GJS_ENGINE=spidermonkey /tmp/test_gjs_dropin_host tests/m1/m1_smoke.mjs
```

### 3. Run Unmodified GJS Scripts, Sysprof `.syscap` Profiler, CDP Inspector & REPL

```bash
# Run unmodified GJS ES module on Google V8 (default), SpiderMonkey 140, or retained libgjs
./target/release/gjs-v8 --engine=v8 -m tests/m1/m1_smoke.mjs
./target/release/gjs-v8 --engine=spidermonkey -m tests/m1/m1_smoke.mjs
./target/release/gjs-v8 --engine=gjs-legacy -m tests/m1/m1_smoke.mjs

# Capture a Chrome DevTools JSON profile OR a real binary GNOME Sysprof .syscap capture
./target/release/gjs-v8 --engine=v8 --profile=/tmp/gjs-v8-prof.json -m tests/compat/19_gnome_shell_multi_extension_stress.mjs
./target/release/gjs-v8 --engine=v8 --profile=/tmp/gjs-v8-prof.syscap -m tests/compat/19_gnome_shell_multi_extension_stress.mjs

# Remote Chrome DevTools Protocol (CDP) inspector (WebSocket or stdio)
./target/release/gjs-v8 --engine=v8 --inspect=127.0.0.1:9229 -m tests/m1/m1_smoke.mjs
printf '{"id":1,"method":"Runtime.evaluate","params":{"expression":"21 * 2"}}\n' | ./target/release/gjs-v8 --engine=v8 --inspect-stdio

# Interactive REPL / debugger
./target/release/gjs-v8 --engine=v8 -d

# Build with SpiderMonkey as the compile-time default backend
cargo build --release -p gjs-runtime --no-default-features --features default-spidermonkey
```

### 4. Run Compatibility, Upstream Jasmine, Live Ubuntu GNOME, Benchmark & Packaging Suites

```bash
python3 scripts/run_compat_suite.py
python3 scripts/run_upstream_gjs_tests.py
python3 scripts/validate_ubuntu_gnome.py
python3 benchmarks/run_benchmarks.py
bash scripts/install_stage.sh
bash scripts/build_deb.sh
```

## Documentation Index

- **Phase 1 Audit**: [docs/phase1-gjs-audit.md](docs/phase1-gjs-audit.md) (quantitative SpiderMonkey dependency map of upstream GJS 1.86.0)
- **C ABI v4 Contract**: [docs/c-abi-spec.md](docs/c-abi-spec.md)
- **System & LLD Architecture**: [docs/architecture.md](docs/architecture.md)
- **Cross-Engine Interoperability**: [docs/cross-engine-interop.md](docs/cross-engine-interop.md)
- **Compatibility Report (75/75 Parity + 4/4 CLI PASS)**: [docs/compatibility-report.md](docs/compatibility-report.md)
- **Upstream GNOME GJS 1.86.0 Jasmine Report (14/14, 200/200 PASS)**: [docs/upstream-gjs-tests-report.md](docs/upstream-gjs-tests-report.md)
- **Live Ubuntu 25.10 GNOME 49 Validation Report (16/16 Extensions + All Suites PASS)**: [docs/ubuntu-gnome-validation.md](docs/ubuntu-gnome-validation.md)
- **Performance & Stability Benchmarks (v0.4.0 ABI v4 Fast API)**: [docs/benchmarks/baseline-vs-v8.md](docs/benchmarks/baseline-vs-v8.md)
- **Gradual Migration & Embedding Guide**: [docs/migration-guide.md](docs/migration-guide.md)
- **Production Readiness & Security Maintenance**: [docs/production-readiness.md](docs/production-readiness.md)
