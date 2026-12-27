# Phase 10: Production Readiness, V8 Maintenance & SpiderMonkey Retirement

## 1. Compatibility & Verification Sign-Off

| Verification Gate | Status | Evidence |
|---|---|---|
| C11 / C++17 Engine ABI Purity (`-Wall -Wextra -Werror`) | **PASS** | `engine/include/gjs_engine_abi.h`, `engine/include/gjs_engine_cpp.hpp` |
| C++ Adapter ABI Conformance (V8, SpiderMonkey, GJS-Legacy) | **PASS** | `test_adapter_abi` 100% pass on all 3 `.so` adapters, 0 leaked handles |
| Rust Workspace Unit & Integration Suite | **PASS** | `cargo test --workspace -- --test-threads=1` (ABI, GI/GObject/GLib, Cross-Engine Interop, Resolver) |
| Milestone M1 Unmodified GJS Parity | **PASS** | Byte-for-byte identical stdout across V8, SpiderMonkey, GJS-Legacy, and system `/usr/bin/gjs` 1.86.0 |
| Phase 7 Cross-Engine Compatibility Suite | **PASS (42/42)** | `docs/compatibility-report.md` (including GNOME Shell 45+ ESM extension simulation) |
| Phase 9 Performance & 50-Cycle Stability Stress | **PASS** | `docs/benchmarks/baseline-vs-v8.md` (flat RSS across 50 cycles, 0 crashes) |
| Staging Package Installation Verification | **PASS** | `scripts/install_stage.sh` installs to prefix and runs M1 smoke test from outside build tree |

## 2. V8 Update & Security Maintenance Procedure

1. **Upstream Tracking**: Track Chromium / Node.js LTS V8 security advisories (CVEs in TurboFan, Maglev, Sparkplug, RegExp, Wasm, and Oilpan/GC).
2. **ABI Isolation Advantage**: Because V8 is strictly encapsulated behind `libgjs_adapter_v8.so` (`GJS_ENGINE_ABI_VERSION = 1`), minor V8 security updates only rebuild `libgjs_adapter_v8.so` without recompiling Rust crates (`gjs-gi`, `gjs-runtime`) or GNOME applications.
3. **Upgrade Checklist**:
   - Verify V8 ABI flags (`V8_COMPRESS_POINTERS`, `V8_ENABLE_SANDBOX`) match the distro V8/libnode build.
   - Rebuild `libgjs_adapter_v8.so` and run `./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so`.
   - Run `cargo test --workspace -- --test-threads=1` and `python3 scripts/run_compat_suite.py` (must maintain 100% parity).
   - Run `python3 benchmarks/run_benchmarks.py` and confirm zero memory leaks or >10% regression in startup, GC pause, or event-loop jitter.

## 3. Known Remaining Gaps Before GNOME Shell Default Flip

While the compatibility layer, GI/GObject/GLib core, cross-engine interop, and M1–M12 test surface are complete and verified:
- **Pre-compiled GI Arg-Cache / V8 Fast API Calls**: Adding a compiled `GIArgCache` + `v8::CFunction` fast path will close the remaining tight-loop GI invocation gap measured in Phase 9 (`gi_fn_10k`, `gobject_prop_10k`).
- **Cairo & GVariant Full Marshaling**: Porting `modules/cairo-*.cpp` (4.7k LOC) and deep `GLib.Variant` recursive packing behind `gjs-engine-abi`.
- **Debugger & Sysprof Profiler**: Bridging `v8_inspector::V8Inspector` and `v8::CpuProfiler` into `-d` and `--profile`.

## 4. Criteria for Retiring SpiderMonkey Support

SpiderMonkey (`libgjs_adapter_spidermonkey.so` / `libgjs_adapter_gjs_legacy.so`) should remain supported as an optional fallback until:
1. Two full GNOME release cycles ship with V8 as the default backend without P0/P1 engine-specific regressions.
2. Top 100 GNOME Shell extensions on `extensions.gnome.org` pass automated enable/disable/GC verification on V8.
3. Distribution maintainers confirm V8 security update cadence matches GNOME's LTS support window.
