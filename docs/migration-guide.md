# Gradual Migration & Embedding Playbook (v0.2.0)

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

### C++ Adapters (`CMakeLists.txt` options)
```bash
cmake -S . -B build -G Ninja \
  -DGJS_BUILD_V8_ADAPTER=ON \
  -DGJS_BUILD_SPIDERMONKEY_ADAPTER=ON \
  -DGJS_BUILD_GJS_LEGACY_ADAPTER=ON
```

## 2. Runtime Engine Selection, Diagnostics, Profiling & REPL

Precedence order:
1. CLI flag: `--engine=v8 | spidermonkey | gjs-legacy`
2. Environment variable: `GJS_ENGINE=v8 | spidermonkey | gjs-legacy`
3. Compile-time Cargo feature default

Tooling & diagnostics:
- Diagnostics: `gjs-v8 --engine=v8 --diagnostics ...` (or `GJS_DIAGNOSTICS=1`, or in JS: `import system from 'system'; system.engineInfo()`)
- CPU Profiler: `gjs-v8 --engine=v8 --profile=profile.json -m app.mjs` (emits Chrome DevTools/Sysprof-compatible JSON)
- Interactive REPL & Debugger: `gjs-v8 --engine=v8` or `gjs-v8 --engine=v8 -d` (supports `.help`, `.info`, `.gc`, `.bt`, `.inspect <expr>`, `.quit`)

## 3. Embedding `libgjs_v8_embed.so` in C/C++ Hosts (e.g. GNOME Shell)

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
#   dist-stage/gjs-v8_0.2.0_amd64.deb
#   dist-stage/gjs-v8-dev_0.2.0_amd64.deb
```

## 5. Staged Migration Rollout

| Stage | Scope | Engine Setting | Rollback Path | Acceptance Gate |
|---|---|---|---|---|
| **Stage 1** | Standalone ES modules & CLI scripts | `GJS_ENGINE=v8` opt-in | `GJS_ENGINE=gjs-legacy` | 100% pass on `01_core_js`, `02_esm_modules`, `08_promises_and_async`, `17_text_encoding_bytearray` |
| **Stage 2** | GLib/GIO/GObject/Cairo utilities & daemons | `GJS_ENGINE=v8` opt-in | `GJS_ENGINE=spidermonkey` or `gjs-legacy` | 100% pass on `03..16` compat tests + zero RSS leak in 50-cycle stress |
| **Stage 3** | Representative GTK4 / GNOME apps | Per-app `GJS_ENGINE=v8` | Per-app env unset | Pass `18_gio_application_and_gtk4_gi` + functional parity + <10% interactive frame latency regression |
| **Stage 4** | GNOME Shell in dedicated nested Wayland dev session (`dbus-run-session -- gnome-shell --nested --wayland`) via `libgjs_v8_embed.so` | Dev build with `GJS_ENGINE=v8` + `--profile` / diagnostics | Instant fallback to `gjs-legacy` | Pass `19_gnome_shell_multi_extension_stress` + top 50 extensions pass `enable()`/`disable()` without leak or crash |
| **Stage 5** | Default flip to V8 | `default-v8`, SpiderMonkey retained as fallback | `GJS_ENGINE=spidermonkey` | All `docs/production-readiness.md` criteria met |
