# Gradual Migration & Embedding Playbook (v0.4.0)

## 1. Build-Time Engine Selection

### Rust Runtime Manager (`Cargo.toml` features)
```bash
# Default: Google V8
cargo build --release -p gjs-runtime

# Build with Mozilla SpiderMonkey 140 as default
cargo build --release -p gjs-runtime --no-default-features --features default-spidermonkey

# Build with retained legacy libgjs 1.86 as default
cargo build --release -p gjs-runtime --no-default-features --features default-gjs-legacy
```

### C++ Adapters (`CMakeLists.txt` options) & Drop-In `GjsContext` Shim
```bash
cmake -S . -B build -G Ninja \
  -DGJS_BUILD_V8_ADAPTER=ON \
  -DGJS_BUILD_SPIDERMONKEY_ADAPTER=ON \
  -DGJS_BUILD_GJS_LEGACY_ADAPTER=ON
cmake --build build

# Build drop-in GjsContext C/GObject shim (build/adapters/libgjs_v8_compat.so)
bash adapters/gjs_compat_shim/build_shim.sh
```

## 2. Runtime Engine Selection, Diagnostics, Profiling, CDP Inspector & REPL

Precedence order:
1. CLI flag: `--engine=v8 | spidermonkey | gjs-legacy`
2. Environment variable: `GJS_ENGINE=v8 | spidermonkey | gjs-legacy`
3. Compile-time Cargo feature default

Tooling & diagnostics:
- **Diagnostics**: `gjs-v8 --engine=v8 --diagnostics ...` (or `GJS_DIAGNOSTICS=1`, or in JS: `import system from 'system'; system.engineInfo()`)
- **Chrome DevTools CPU Profile**: `gjs-v8 --engine=v8 --profile=profile.json -m app.mjs`
- **Native GNOME Sysprof Capture**: `gjs-v8 --engine=v8 --profile=profile.syscap -m app.mjs` (emits a real binary `sysprof-capture-4` `.syscap` file with `0xFDCA975E` magic, directly readable by GNOME Sysprof!)
- **Remote Chrome DevTools Protocol (CDP) Inspector**:
  - Stdio JSON-RPC: `gjs-v8 --engine=v8 --inspect-stdio` (supports `Runtime.enable`, `Runtime.evaluate`, `Debugger.enable`, `HeapProfiler.collectGarbage`)
  - WebSocket + HTTP discovery: `gjs-v8 --engine=v8 --inspect=127.0.0.1:9229 -m app.mjs` (serves `/json/version`, `/json`, and RFC6455 WebSocket CDP)
- **Interactive REPL & CLI Debugger**: `gjs-v8 --engine=v8` or `gjs-v8 --engine=v8 -d` (supports `.help`, `.info`, `.gc`, `.bt`, `.inspect <expr>`, `.quit`)

## 3. Embedding in C/C++ Hosts (`libgjs_v8_embed.so` & Drop-In `libgjs_v8_compat.so`)

### Option A: Drop-In Upstream `GjsContext` ABI (`libgjs_v8_compat.so`)
Existing GNOME C/GObject hosts (such as `gnome-shell`) that `#include <gjs/gjs.h>` and call `gjs_context_new()`, `gjs_context_eval()`, `gjs_context_eval_module_file()`, `gjs_context_gc()`, etc. can link directly against `/usr/lib/gjs-v8/libgjs_v8_compat.so` (zero `libgjs.so.0` dependency) and select the backend at runtime via `GJS_ENGINE=v8` or `GJS_ENGINE=spidermonkey` (verified by `tests/embedder/test_gjs_dropin_host.c`).

### Option B: Direct C11 Embedder API (`libgjs_v8_embed.so`)
`gjs-v8-dev` installs the pure C11 header `/usr/include/gjs-v8/gjs_v8_embed.h` and `gjs-v8.pc`:
```bash
gcc -std=c11 app.c $(pkg-config --cflags --libs gjs-v8) -Wl,-rpath,/usr/lib/gjs-v8 -o app
```
Core C11 API (`engine/include/gjs_v8_embed.h`):
- `gjs_v8_context_new(engine_name)` (`NULL` for default, or `"v8"`, `"spidermonkey"`, `"gjs-legacy"`)
- `gjs_v8_context_eval(...)` / `gjs_v8_context_eval_module_file(...)`
- `gjs_v8_context_gc(...)` / `gjs_v8_context_diagnostics(...)` / `gjs_v8_context_destroy(...)`

## 4. Debian Packaging & Distribution Staging

```bash
# Local staging prefix install + pkg-config/smoke check
bash scripts/install_stage.sh

# Build reproducible .deb packages (no root required) and verify extracted binary
bash scripts/build_deb.sh
# Outputs:
#   dist-stage/gjs-v8_0.4.0_amd64.deb      (CLI + adapters + libgjs_v8_embed.so + libgjs_v8_compat.so)
#   dist-stage/gjs-v8-dev_0.4.0_amd64.deb  (ABI v4 headers + gjs-v8.pc)
```

## 5. Staged Migration Rollout

| Stage | Scope | Engine Setting | Rollback Path | Acceptance Gate |
|---|---|---|---|---|
| **Stage 1** | Standalone ES modules & CLI scripts | `GJS_ENGINE=v8` opt-in | `GJS_ENGINE=gjs-legacy` | 100% pass on `01_core_js`, `02_esm_modules`, `08_promises_and_async`, `17_text_encoding_bytearray` + upstream `testself`/`testGlobal`/`testFormat` |
| **Stage 2** | GLib/GIO/GObject/D-Bus/Cairo utilities & daemons | `GJS_ENGINE=v8` opt-in | `GJS_ENGINE=spidermonkey` or `gjs-legacy` | 100% pass on `03..16`, `21_dbus_session_rpc`, `22_gobject_bindings_and_signals` + zero RSS leak in 50-cycle stress |
| **Stage 3** | Representative GTK 4 / GNOME apps | Per-app `GJS_ENGINE=v8` | Per-app env unset | Pass `18_gio_application_and_gtk4_gi`, `20_gtk4_live_widgets`, `23_gnome_shell_full_stack` + Sysprof `.syscap` frame-time check |
| **Stage 4** | GNOME Shell in dedicated nested Wayland dev session (`dbus-run-session -- gnome-shell --nested --wayland`) via `libgjs_v8_compat.so` | Dev build with `GJS_ENGINE=v8` + `--profile=*.syscap` / `--inspect` | Instant fallback to `GJS_ENGINE=spidermonkey` or `gjs-legacy` | Pass `19_gnome_shell_multi_extension_stress` + `23_gnome_shell_full_stack` + top 50 extensions pass `enable()`/`disable()` without leak or crash |
| **Stage 5** | Default flip to V8 | `default-v8`, SpiderMonkey retained as fallback | `GJS_ENGINE=spidermonkey` | All `docs/production-readiness.md` criteria met |
