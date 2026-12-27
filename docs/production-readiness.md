# Production Readiness, V8 Maintenance & SpiderMonkey Retirement (v0.2.0)

## 1. Compatibility & Verification Sign-Off

| Verification Gate | Status | Evidence |
|---|---|---|
| C11 / C++17 Engine ABI v2 & Embedder Header Purity (`-Wall -Wextra -Werror`) | **PASS** | `engine/include/gjs_engine_abi.h` (`GJS_ENGINE_ABI_VERSION = 2`), `engine/include/gjs_engine_cpp.hpp`, `engine/include/gjs_v8_embed.h` |
| C++ Adapter ABI v2 Conformance (V8, SpiderMonkey, GJS-Legacy) | **PASS** | `test_adapter_abi` 100% pass on all 3 `.so` adapters (including `Uint8Array`, `instanceof`, profiler, debugger, O(1) handle slabs), 0 leaked handles |
| Rust Workspace Unit & Integration Suite | **PASS (14/14)** | `cargo test --workspace -- --test-threads=1` (`gjs-engine-abi`, `gjs-gi`, `gjs-cairo`, `gjs-interop`, `gjs-runtime`) |
| C11 Embedder Library (`libgjs_v8_embed.so`) | **PASS** | `tests/embedder/test_c_embedder.c` compiled with `gcc -std=c11 -Wall -Wextra -Werror` and verified on both V8 and SpiderMonkey |
| Cross-Engine Compatibility Suite (21 Tests + CLI Smoke) | **PASS (63/63 + 2/2)** | `docs/compatibility-report.md` — 0 failures across V8, SpiderMonkey, and GJS-Legacy vs system `/usr/bin/gjs` 1.86.0 (including `GLib.Variant`, `Gio._promisify`, `Cairo`, `TextEncoder`/`TextDecoder`, `Gio.Application`, headless `Gtk 4.0`, and 3-extension x 3-cycle GNOME Shell stress), plus `--profile` JSON & stdin REPL smoke checks |
| Performance & 50-Cycle Stability Stress (M3 Refresh) | **PASS** | `docs/benchmarks/baseline-vs-v8.md` — 2.6x–4.3x GI/GObject/signal speedup via O(1) handle slabs & precompiled GI dispatch; flat RSS across 50 cycles (`41,976 -> 42,140 KB` V8, `24,720 -> 24,872 KB` SM), 0 crashes |
| Staging & Reproducible `.deb` Packaging Verification | **PASS** | `scripts/install_stage.sh` and `scripts/build_deb.sh` produce and verify `gjs-v8_0.2.0_amd64.deb` and `gjs-v8-dev_0.2.0_amd64.deb` (no root required) |

## 2. V8 Update & Security Maintenance Procedure

1. **Upstream Tracking**: Track Chromium / Node.js LTS V8 security advisories (CVEs in TurboFan, Maglev, Sparkplug, RegExp, Wasm, and Oilpan/GC).
2. **ABI Isolation Advantage**: Because V8 is strictly encapsulated behind `libgjs_adapter_v8.so` (`GJS_ENGINE_ABI_VERSION = 2`), minor V8 security updates only rebuild `libgjs_adapter_v8.so` without recompiling Rust crates (`gjs-gi`, `gjs-cairo`, `gjs-runtime`, `gjs-embedder`) or GNOME applications.
3. **Upgrade Checklist**:
   - Verify V8 ABI flags (`V8_COMPRESS_POINTERS`, `V8_ENABLE_SANDBOX`) match the distro V8/libnode build.
   - Rebuild `libgjs_adapter_v8.so` and run `./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so`.
   - Run `cargo test --workspace -- --test-threads=1` and `python3 scripts/run_compat_suite.py` (must maintain 63/63 parity + 2/2 CLI smoke pass).
   - Run `python3 benchmarks/run_benchmarks.py` and confirm zero memory leaks or >10% regression in startup, GC pause, GI hot-path throughput, or event-loop jitter.
   - Rebuild and smoke-test `.deb` packages via `bash scripts/build_deb.sh`.

## 3. Completed Milestones (M1–M6) & Remaining Gaps Before GNOME Shell Default Flip

Completed in `v0.2.0`:
- **ABI v2 & O(1) Handle Slabs**: `Uint8Array`, `instanceof`, `v8::CpuProfiler`, debugger inspection, and indexed flat handle slabs in V8 and SpiderMonkey adapters.
- **M3 GI Hot-Path Optimization**: Precompiled `GiCompiledFunc` with `GIFunctionInvoker`, cached `GParamSpec*` property dispatch, and cached `GSignalQuery` emission (`2.6x–4.3x` faster than M1).
- **M2 Ecosystem Completeness**: Full `GLib.Variant`, GIO async + `Gio._promisify`, `GLib.Bytes`, real GI prototype inheritance, `GObject.registerClass` (`Implements`, `CONSTRUCT`/`CONSTRUCT_ONLY`, `signal_handler_is_connected`), native `cairo` module, `TextEncoder`/`TextDecoder`/`imports.byteArray`, `Gio.Application`, and headless `Gtk 4.0` GI loading.
- **M4–M6 Tooling & Delivery**: CLI `--profile`, `-d`/`--debugger`, interactive REPL, `libgjs_v8_embed.so` C11 embedder library, 21-test compatibility suite, and reproducible `.deb` packaging.

Remaining gaps before flipping GNOME Shell's default backend in production:
- **V8 Fast API (`v8::CFunction`) JIT Inlining**: Bridging hot GI C leaf calls directly to V8 Fast API callbacks to close the remaining gap between ~7.8ms (`gi_fn_10k`) and native GJS's ~1.8ms.
- **Full Remote Inspector Protocol**: Wiring `v8_inspector::V8Inspector` over a WebSocket/stdio channel for IDE/DevTools breakpoint debugging alongside the built-in `-d` CLI inspector.
- **Live Compositor Integration**: Running full `gnome-shell` (`Mutter`/`Clutter`/`St`) against `libgjs_v8_embed.so` in nested Wayland sessions across top community extensions.

## 4. Criteria for Retiring SpiderMonkey Support

SpiderMonkey (`libgjs_adapter_spidermonkey.so` / `libgjs_adapter_gjs_legacy.so`) should remain supported as an optional fallback until:
1. Two full GNOME release cycles ship with V8 as the default backend without P0/P1 engine-specific regressions.
2. Top 100 GNOME Shell extensions on `extensions.gnome.org` pass automated enable/disable/GC verification on V8.
3. Distribution maintainers confirm V8 security update cadence matches GNOME's LTS support window.
