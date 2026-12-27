# Production Readiness, V8 Maintenance & SpiderMonkey Retirement (v0.5.0)

## 1. Compatibility & Verification Sign-Off

| Verification Gate | Status | Evidence |
| --- | --- | --- |
| C11 / C++17 Engine ABI v4 & Embedder Header Purity (`-Wall -Wextra -Werror -Wpedantic`) | **PASS** | `engine/include/gjs_engine_abi.h` (`GJS_ENGINE_ABI_VERSION = 4`), `engine/include/gjs_engine_cpp.hpp`, `engine/include/gjs_v8_embed.h` (18 clean `gjs_v8_*` exports; zero V8/SM/GLib types; `nm -D` exports only `gjs_engine_adapter_vtable`) |
| C++ Adapter ABI v4 Conformance & Snapshot Verification | **PASS** | `test_adapter_abi` passes with `live handles: 0` on `libgjs_adapter_v8.so` (both with `gjs_v8_snapshot.bin` and with `GJS_V8_NO_SNAPSHOT=1`), `libgjs_adapter_spidermonkey.so`, and `libgjs_adapter_gjs_legacy.so`. Zero warnings on V8 11.3. |
| FOSS Multi-Provider V8 & Zero-V8 CMake Build | **PASS** | `docs/v8-providers-and-packaging.md` — `-DGJS_BUILD_V8=OFF` configures and builds SpiderMonkey-only cleanly with zero V8 references. `-DGJS_V8_PROVIDER=auto\|system-libnode\|system-v8\|custom` probes `V8_MAJOR_VERSION`, `V8_COMPRESS_POINTERS`, and `V8_ENABLE_SANDBOX` automatically. |
| Rust Workspace Unit & Integration Suite | **PASS (30/30)** | `xvfb-run -a cargo test --workspace -- --test-threads=1` passes across `gjs-engine-abi`, `gjs-gi` (`vfunc_*` parent chaining, toggle-ref GC survival and zero-leak weak pointer teardown, `GError.matches`, `GObject.Value`, struct dict-init), `gjs-cairo`, `gjs-sysprof`, `gjs-interop`, `gjs-runtime`, and `gjs-embedder` (0 warnings under `RUSTFLAGS="-D warnings"`). |
| Complete Public `<gjs/gjs.h>` Drop-In `libgjs.so.0` Shim | **PASS (38/38 Public, 7/7 Shell 49)** | `docs/dropin-libgjs-abi.md` — `libgjs_v8_compat.so` (`SONAME=libgjs_v8_compat.so`) and `build/adapters/dropin/libgjs.so.0` (`SONAME=libgjs.so.0`) implement 38/38 public `<gjs/gjs.h>` symbols and 7/7 Ubuntu GNOME Shell 49 imports. `test_c_embedder`, `test_gjs_dropin_host`, and `test_gjs_full_abi` pass on V8 and SpiderMonkey with zero system `libgjs.so.0` linkage. |
| Live GNOME Shell 49 Readiness (`scripts/validate_gnome_shell.py`) | **PASS (Shell-1b, 2a, 2b, 3 Lifecycle 5/5, 4 7/7)** | `docs/gnome-shell-validation.md` — Headless Mutter 17 `MetaContext` + real `St.Label`/`St.BoxLayout` passes on `/usr/bin/gjs`, V8, and SpiderMonkey. Real `libshell-17.so` core JS and `org.gnome.Extensions.gresource` pass at 100%. Real user `extension.js` files: 15/16 oracle-loading (`17/20` total) and 5/5 (100%) headless `enable()`/`disable()` lifecycle pass on V8 and SpiderMonkey. `test_gnome_shell49_lifecycle.mjs` passes with zero GLib/GObject warnings. |
| Cross-Engine Compatibility Suite (25 Tests + 4 CLI Smoke Checks) | **PASS (75/75 + 4/4)** | `docs/compatibility-report.md` — Zero failures across V8, SpiderMonkey, and GJS-Legacy vs system `/usr/bin/gjs` 1.86.0. |
| Upstream GNOME GJS 1.86.0 Core Jasmine Suite | **PASS (14/14 Suites, 200/200 Specs — 100%)** | `docs/upstream-gjs-tests-report.md` — 200/200 specs pass identically on system `/usr/bin/gjs` 1.86.0, V8, and SpiderMonkey. |
| Upstream GNOME GJS 1.86.0 GI/GObject Jasmine Suites | **497/692 Executed (71.8% V8, 71.7% SM)** | `docs/upstream-gi-tests-report.md` — `testWarnLib` (3/3) and `testParamSpec` (29/29) pass 100%; `testGObjectValue` (124/140), `testGio` (41/46), `testGLib` (37/56), `testGObjectInterface` (26/37), and `testRegress` (237/381) execute on locally compiled typelibs. |
| Live Ubuntu 25.10 GNOME 49 Validation (Suites A–D) | **PASS (Suites A+B+D 100%, Suite C 16/16)** | `docs/ubuntu-gnome-validation.md` — Live user D-Bus/dconf/GTK 4.20/libadwaita 1.8, real GNOME Shell `.gresource` ESM, and 16/16 oracle-passing user extensions pass `prefs.js` on V8 and SpiderMonkey. |
| Performance, Snapshot & 50-Cycle Stability Stress | **PASS** | `docs/benchmarks/baseline-vs-v8.md` — `gi_fn_10k`: `1.933 ms` V8 / `0.794 ms` SM; `gobject_prop_10k`: `3.717 ms` V8 / `1.325 ms` SM; `js_compute_5m`: `5.835 ms` V8; `event_loop_latency` p95: `0.133 ms` V8 / `0.140 ms` SM. 50-cycle stress passes with 0 errors and flat RSS (`+172 KB` V8, `+164 KB` SM). |
| Split 5-Package `v0.5.0` Debian Packaging | **PASS (5/5 `.deb` + Isolated Smoke Tests)** | `scripts/install_stage.sh` and `scripts/build_deb.sh` build and verify `gjs-v8`, `gjs-v8-engine-v8`, `gjs-v8-engine-spidermonkey`, `gjs-v8-engine-legacy`, and `gjs-v8-dev`. Zero-V8 extraction (`gjs-v8` + `gjs-v8-engine-spidermonkey`) runs with zero `libnode`/`libv8` links. |

---

## 2. V8 Update & Security Maintenance Procedure

1. **Track Upstream Advisories:** Monitor Chromium and Node.js LTS V8 security advisories (TurboFan, Maglev, Sparkplug, RegExp, Wasm, and GC).
2. **Isolate Rebuilds Behind ABI v4:** `libgjs_adapter_v8.so` encapsulates V8 behind `GJS_ENGINE_ABI_VERSION = 4`. Minor V8 security updates rebuild only `libgjs_adapter_v8.so` and `gjs_v8_snapshot.bin`. Rust crates and GNOME applications do not recompile.
3. **Run the Upgrade Checklist:**
   - Configure CMake against the updated V8 provider (`auto`, `system-libnode`, `system-v8`, or `custom`). Confirm the configure-time ABI probe detects `V8_MAJOR_VERSION`, `V8_COMPRESS_POINTERS`, and `V8_ENABLE_SANDBOX` accurately.
   - Rebuild `build/` and regenerate `build/adapters/gjs_v8_snapshot.bin`.
   - Run `./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so` both with the snapshot and with `GJS_V8_NO_SNAPSHOT=1`. Confirm `live handles: 0`.
   - Run `xvfb-run -a cargo test --workspace -- --test-threads=1`, `scripts/run_compat_suite.py` (75/75 + 4/4 PASS), `scripts/run_upstream_gjs_tests.py` (14/14, 200/200 PASS), `scripts/run_upstream_gi_tests.py`, `scripts/validate_ubuntu_gnome.py`, and `scripts/validate_gnome_shell.py`.
   - Run `python3 benchmarks/run_benchmarks.py` and verify no memory leak and no regression above 10% in startup, GC pause, GI throughput, or event-loop jitter.
   - Rebuild `libgjs_v8_compat.so` and `dropin/libgjs.so.0`, then run `bash scripts/build_deb.sh` to verify all 5 split `.deb` packages.

---

## 3. Completed Milestones (`v0.5.0`) & Remaining Scope

### Completed in `v0.5.0` (Targets 1–4)

- **Target 1 (Live GNOME Shell 49 Readiness):** Added non-sudo Ubuntu GNOME Shell 49 reference fetcher, live headless Mutter 17 + `St-17` compositor test (`Shell-1b`), real `libshell-17.so` core JS validation (`Shell-2`), all-20 real `extension.js` loader/lifecycle audit (`Shell-3`), `nm -D -u` symbol audit (`Shell-4`), and zero-warning lifecycle regression test.
- **Target 2 (Deep GI/GObject Machinery & Upstream GI Suites):** Implemented `vfunc_*` class and interface overrides with `super.vfunc_*` chaining, GObject toggle references, deep GI marshalling (`inout`/multi-`out`, structs, arrays, `GList`/`GHashTable`, `GDestroyNotify`, `GObject.Value`, `GLib.Error.matches`), local typelib builder, and 12-suite upstream GI Jasmine runner.
- **Target 3 (Complete Drop-In `libgjs.so.0` ABI):** Implemented 38/38 public `<gjs/gjs.h>` symbols (7/7 GNOME Shell 49 imports), real `.syscap` `GjsProfiler` (`set_filename` and `set_fd`), LCOV `GjsCoverage`, 18 C11 embedder functions, and `--soname-dropin` producing `build/adapters/dropin/libgjs.so.0`.
- **Target 4 (FOSS Multi-Provider V8, Snapshots & Split Packaging):** Added multi-provider V8 CMake with compile/link ABI auto-probing, zero-V8 `-DGJS_BUILD_V8=OFF` builds, V8 11/12/13 `#if V8_MAJOR_VERSION` compatibility, optional version-validated `gjs_v8_mksnapshot` snapshots, and 5 split `.deb` packages with isolated zero-V8 and V8 smoke tests.

### Remaining Scope Before GNOME Shell Default Flip

1. **Full Interactive Nested GNOME Shell Session:** Launch full `/usr/bin/gnome-shell --nested --wayland` linked to `dropin/libgjs.so.0` and verify top 100 community extensions from `extensions.gnome.org` through full desktop sessions.
2. **Remaining Upstream GI Edge Cases:** Close the remaining crashes and partial specs in `testGIMarshalling.js`, `testGObjectClass.js`, `testGObjectDestructionAccess.js`, `testIntrospection.js`, and `testExceptions.js`, plus boxed struct dict-init when a positional C constructor exists (`new Mtk.Rectangle({...})`).
3. **Optional Private Extension Hooks:** Evaluate support for private `imports._gi.{gobject_prototype_symbol, hook_up_vfunc_symbol}` (used by `InjectionManager.overrideMethod`) and legacy `imports.tweener.tweener` if needed by third-party extensions.

---

## 4. Criteria for Retiring SpiderMonkey Support

Keep `gjs-v8-engine-spidermonkey` and `gjs-v8-engine-legacy` supported until all three criteria hold:

1. Two consecutive GNOME releases ship with V8 as the default backend with zero P0 or P1 engine-specific regressions.
2. The top 100 GNOME Shell extensions on `extensions.gnome.org` pass automated enable, disable, and GC verification on V8.
3. Linux distribution maintainers confirm that V8 security updates match the GNOME LTS support window.
