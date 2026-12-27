# Production Readiness, V8 Maintenance & SpiderMonkey Retirement (v0.4.0)

## 1. Compatibility & Verification Sign-Off

| Verification Gate | Status | Evidence |
|---|---|---|
| C11 / C++17 Engine ABI v4 & Embedder Header Purity (`-Wall -Wextra -Werror`) | **PASS** | `engine/include/gjs_engine_abi.h` (`GJS_ENGINE_ABI_VERSION = 4`), `engine/include/gjs_engine_cpp.hpp`, `engine/include/gjs_v8_embed.h` (zero V8/SM/GLib types; `nm -D` exports only `gjs_engine_adapter_vtable`) |
| C++ Adapter ABI v4 Conformance (V8, SpiderMonkey, GJS-Legacy) | **PASS** | `test_adapter_abi` 100% pass on all 3 `.so` adapters (100k V8 Fast API `v8::CFunction` loop, zero-handle `bool`/`i32`/`f64` fast accessors & void methods, real `v8_inspector` CDP, async/cyclic/re-entrant ESM safety guards, ABI v4 unhandled promise rejection callbacks, 0 leaked handles) |
| Rust Workspace Unit & Integration Suite | **PASS (27/27)** | `cargo test --workspace -- --test-threads=1` (`gjs-engine-abi` incl. ABI v4 rejection hooks, `gjs-gi` incl. live GTK 4 `Template`/`ClosureExpression`, D-Bus `wrapJSObject`/`makeProxyWrapper`, `GType`/`ParamSpec`/`GObject.Class`, `GLib.log_structured`, `gjs-cairo`, `gjs-sysprof`, `gjs-interop`, `gjs-runtime` incl. WHATWG `console`, `'console'` ESM, `imports.package`, and sequential runtime drop cycle tests) |
| C11 Embedder (`libgjs_v8_embed.so`) & Drop-In `GjsContext` Shim (`libgjs_v8_compat.so`) | **PASS** | `tests/embedder/test_c_embedder.c` (`-std=c11 -Werror`) and `tests/embedder/test_gjs_dropin_host.c` (`#include <gjs/gjs.h>`, zero `libgjs.so.0` linkage, multi-context sequential creation/teardown) verified on both V8 (`294.9 ms`) and SpiderMonkey (`274.6 ms`) |
| Cross-Engine Compatibility Suite (25 Tests + 4 CLI Smoke Checks) | **PASS (75/75 + 4/4)** | `docs/compatibility-report.md` — 0 failures across V8, SpiderMonkey, and GJS-Legacy vs system `/usr/bin/gjs` 1.86.0 (including live GTK 4 widget trees & `Gtk.Box` subclassing, live D-Bus session RPC, `GObject.bind_property` & `connectObject`/`disconnectObject`, `imports.signals`/`mainloop`, and full-stack GNOME Shell/App workflow), plus `--profile` JSON, real Sysprof `.syscap` (`0xFDCA975E`), `--inspect-stdio` CDP, and stdin REPL smoke checks |
| Real Unmodified Upstream GNOME GJS 1.86.0 Jasmine Suite | **PASS (14/14 Full Suites, 200/200 Specs — 100%)** | `docs/upstream-gjs-tests-report.md` — **100.0% pass rate (200/200 specs, 0 failures, 0 pending)** identically across system `/usr/bin/gjs` 1.86.0, `gjs-v8 --engine=v8`, and `gjs-v8 --engine=spidermonkey` (`testself` 6/6, `testGlobal` 10/10, `testMainloop` 8/8, `testSignals` 42/42, `testLang` 9/9, `testFormat` 12/12, `testGettext` 1/1, `testCairoModule` 3/3, `testAsync` 10/10, `testTimers` 16/16, `testPromise` 3/3, `testGTypeClass` 8/8, `testConsole` 68/68, `testGLibLogWriter` 4/4) |
| Live Ubuntu 25.10 GNOME 49 Validation (Suites A–D) | **PASS (Suite A+B+D 100%, Suite C 16/16 Extensions — 100%)** | `docs/ubuntu-gnome-validation.md` — Suite A (live user D-Bus/dconf/Adw portal, GTK 4.20, libadwaita 1.8, Soup 3, Pango, GDesktopEnums, Notify, Secret), Suite B (`org.gnome.Shell.Extensions.src.gresource` + `org.gnome.Extensions.src.gresource` `resource:///` ESM), Suite C (**16/16** oracle-passing real Ubuntu 25.10 GNOME 49 user extensions PASS on both V8 and SpiderMonkey, incl. `blur-my-shell@aunetx`, `caffeine@patapon.info`, `Vitals@CoreCoding.com`, `dash2dock-lite@icedman.github.com`), Suite D (`libgjs_v8_compat.so` on V8 & SM + `gjs-v8_0.4.0_amd64.deb` live Ubuntu Adw+GSettings) |
| Performance & 50-Cycle Stability Stress | **PASS** | `docs/benchmarks/baseline-vs-v8.md` — ABI v4 V8 Fast API (`v8::CFunction`) & direct C fast accessors deliver `gi_fn_10k`: `2.09 ms` V8 / `1.641 ms` SM (vs `1.77 ms` system GJS), `gobject_prop_10k`: `4.28 ms` V8, `gobject_signal_5k`: `10.653 ms` V8 / `8.728 ms` SM (vs `9.486 ms` system GJS), `js_compute_5m`: `5.546 ms` V8 (vs `6.516 ms` system GJS), `event_loop_latency` p95: `0.134 ms` V8 / `0.162 ms` SM (vs `0.205 ms` system GJS); flat RSS across 50 cycles (`42,540 -> 42,792 KB` V8, `25,496 -> 25,644 KB` SM), 0 crashes |
| Staging & Reproducible `.deb` Packaging Verification | **PASS** | `scripts/install_stage.sh` and `scripts/build_deb.sh` produce and smoke-test `gjs-v8_0.4.0_amd64.deb` (bundling `libgjs_v8_compat.so`) and `gjs-v8-dev_0.4.0_amd64.deb` (no root required) |

## 2. V8 Update & Security Maintenance Procedure

1. **Upstream Tracking**: Track Chromium / Node.js LTS V8 security advisories (CVEs in TurboFan, Maglev, Sparkplug, RegExp, Wasm, and Oilpan/GC).
2. **ABI Isolation Advantage**: Because V8 is strictly encapsulated behind `libgjs_adapter_v8.so` (`GJS_ENGINE_ABI_VERSION = 4`), minor V8 security updates only rebuild `libgjs_adapter_v8.so` without recompiling Rust crates (`gjs-gi`, `gjs-cairo`, `gjs-sysprof`, `gjs-runtime`, `gjs-embedder`) or GNOME applications.
3. **Upgrade Checklist**:
   - Verify V8 ABI flags (`V8_COMPRESS_POINTERS`, `V8_ENABLE_SANDBOX`) match the distro V8/libnode build.
   - Rebuild `libgjs_adapter_v8.so` and run `./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so`.
   - Run `cargo test --workspace -- --test-threads=1`, `python3 scripts/run_compat_suite.py` (must maintain 75/75 parity + 4/4 CLI smoke pass), `python3 scripts/run_upstream_gjs_tests.py` (must maintain 14/14 full suites, 200/200 specs PASS), and `python3 scripts/validate_ubuntu_gnome.py` (Suite A+B+D PASS and 16/16 real GNOME 49 extensions PASS).
   - Run `python3 benchmarks/run_benchmarks.py` and confirm zero memory leaks or >10% regression in startup, GC pause, GI hot-path throughput, or event-loop jitter.
   - Rebuild `libgjs_v8_compat.so` (`bash adapters/gjs_compat_shim/build_shim.sh`) and smoke-test `.deb` packages via `bash scripts/build_deb.sh`.

## 3. Completed Milestones (M1–M11) & Remaining Scope Before GNOME Shell Default Flip

Completed in `v0.4.0` (M11 Full Upstream GJS 1.86.0 & Ubuntu GNOME 49 Parity):
- **ABI v4 Unhandled Promise Rejections & Async/Re-Entrant ESM Safety**: `GJS_ENGINE_ABI_VERSION = 4` adds `context_set_unhandled_rejection_callback` wired to upstream GJS `Gjs-WARNING` formatting on V8 & SpiderMonkey, plus RAII re-entrant microtask-drain guards and chained dynamic `import()` promises eliminating async top-level-`await` ESM crashes.
- **100% Upstream GNOME GJS 1.86.0 Jasmine Suite (14/14 Suites, 200/200 Specs)**: Added built-in `'console'` ESM, full WHATWG `console` over `GLib.log_structured` / `GLib.log_set_writer_func`, canonical `GType` + `GObject.ParamSpec` + `GObject.Class` (`find_property`/`list_properties`), and `imports.package` `.src.gresource`/`initSubmodule`/`requireSymbol` parity.
- **100% Real Ubuntu 25.10 GNOME 49 User Extensions (16/16 Oracle-Passing)**: Added `Gtk.Widget` `Template`/`Children`/`InternalChildren`/`CssName` (via dynamic `dlsym` GTK 4 binding), `Gtk.ClosureExpression`, `Gio.DBusProxy.makeProxyWrapper`, `Gio.DBusExportedObject.wrapJSObject`, safe `GObject.Object.prototype.{get,set}_property` marshalling, and live `.gresource` validation for both `org.gnome.Shell.Extensions.src.gresource` and `org.gnome.Extensions.src.gresource`.
- **v0.4.0 Release Packaging**: Verified `gjs-v8_0.4.0_amd64.deb` + `gjs-v8-dev_0.4.0_amd64.deb` with zero `Rc<ContextInner>` runtime leaks across sequential multi-context embedder hosts on both V8 and SpiderMonkey.

Previously completed in `v0.3.0` (M7–M10):
- **M7 ABI v3 & V8 Fast API (`v8::CFunction`)**: Direct V8 Fast API JIT inlining, zero-handle C primitive property accessors & void methods, fused `WeakRef` signal dispatch, and real `v8_inspector::V8Inspector` CDP integration.
- **M8–M10 Live GTK 4, `Gio.DBus`, Sysprof `.syscap`, CDP Inspector, Drop-In `GjsContext` Shim & Packaging**: Floating-ref-safe GTK 4 widgets, `gjs-sysprof` binary `.syscap` writer, WebSocket/stdio CDP inspector, drop-in `libgjs_v8_compat.so` (`<gjs/gjs.h>`), and reproducible `.deb` packaging.

Remaining scope before flipping GNOME Shell's default backend in production:
- **Live Compositor Integration**: Running full `/usr/bin/gnome-shell` (`Mutter`/`Clutter`/`St`/`Shell` typelibs, not installed on this validation host) linked against `libgjs_v8_compat.so` / `libgjs_v8_embed.so` in nested Wayland sessions across top community extensions.

## 4. Criteria for Retiring SpiderMonkey Support

SpiderMonkey (`libgjs_adapter_spidermonkey.so` / `libgjs_adapter_gjs_legacy.so`) should remain supported as an optional fallback until:
1. Two full GNOME release cycles ship with V8 as the default backend without P0/P1 engine-specific regressions.
2. Top 100 GNOME Shell extensions on `extensions.gnome.org` pass automated enable/disable/GC verification on V8.
3. Distribution maintainers confirm V8 security update cadence matches GNOME's LTS support window.
