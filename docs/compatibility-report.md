# Phase 7: Cross-Engine GJS Compatibility Report

Executed **14** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + Rust runtime + engine-neutral GI)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + Rust runtime + engine-neutral GI)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 29.05 ms | PASS (30.33 ms) | PASS (16.95 ms) | PASS (33.8 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 31.82 ms | PASS (46.5 ms) | PASS (27.81 ms) | PASS (33.26 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 32.1 ms | PASS (45.92 ms) | PASS (29.99 ms) | PASS (38.7 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 37.29 ms | PASS (51.37 ms) | PASS (31.2 ms) | PASS (40.71 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 41.13 ms | PASS (103.82 ms) | PASS (52.93 ms) | PASS (40.84 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 41.38 ms | PASS (113.76 ms) | PASS (62.57 ms) | PASS (39.71 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 39.53 ms | PASS (84.72 ms) | PASS (48.72 ms) | PASS (39.15 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 34.84 ms | PASS (36.51 ms) | PASS (20.2 ms) | PASS (35.83 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 43.26 ms | PASS (56.64 ms) | PASS (38.64 ms) | PASS (42.5 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 53.86 ms | PASS (60.93 ms) | PASS (40.86 ms) | PASS (51.37 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 41.8 ms | PASS (108.69 ms) | PASS (62.7 ms) | PASS (42.36 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 28.52 ms | PASS (27.62 ms) | PASS (15.97 ms) | PASS (28.92 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 66.98 ms | PASS (137.66 ms) | PASS (92.43 ms) | PASS (66.58 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 61.47 ms | PASS (122.01 ms) | PASS (80.08 ms) | PASS (62.27 ms) |

**Overall Result**: **42/42** backend parity checks passed (**0** failures).
