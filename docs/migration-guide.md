# Phase 8: Gradual Migration Playbook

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

## 2. Runtime Engine Selection & Diagnostics

Precedence order:
1. CLI flag: `--engine=v8 | spidermonkey | gjs-legacy`
2. Environment variable: `GJS_ENGINE=v8 | spidermonkey | gjs-legacy`
3. Compile-time Cargo feature default

Diagnostics:
- CLI: `gjs-v8 --engine=v8 --diagnostics ...` (or `GJS_DIAGNOSTICS=1`)
- In-JS API: `imports.system.engineInfo()` / `import system from 'system'; system.engineInfo()`

## 3. Staged Migration Rollout

| Stage | Scope | Engine Setting | Rollback Path | Acceptance Gate |
|---|---|---|---|---|
| **Stage 1** | Standalone ES modules & CLI scripts | `GJS_ENGINE=v8` opt-in | `GJS_ENGINE=gjs-legacy` | 100% pass on `01_core_js`, `02_esm_modules`, `08_promises_and_async` |
| **Stage 2** | GLib/GIO/GObject utilities & daemons | `GJS_ENGINE=v8` opt-in | `GJS_ENGINE=spidermonkey` or `gjs-legacy` | 100% pass on `03..11` compat tests + zero RSS leak in 50-cycle stress |
| **Stage 3** | Representative GTK4 / GNOME apps | Per-app `GJS_ENGINE=v8` | Per-app env unset | Functional parity + <10% regression on interactive frame latency |
| **Stage 4** | GNOME Shell in dedicated nested Wayland dev session (`dbus-run-session -- gnome-shell --nested --wayland`) | Dev build with `GJS_ENGINE=v8` + diagnostics | Instant fallback to `gjs-legacy` | Top 50 extensions pass `enable()`/`disable()` without leak or crash |
| **Stage 5** | Default flip to V8 | `default-v8`, SpiderMonkey retained as fallback | `GJS_ENGINE=spidermonkey` | All Phase 10 production readiness criteria met |
