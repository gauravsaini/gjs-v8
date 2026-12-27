# Phase 7: Cross-Engine GJS Compatibility Report

Executed **14** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + Rust runtime + engine-neutral GI)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + Rust runtime + engine-neutral GI)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 32.98 ms | PASS (32.74 ms) | PASS (15.57 ms) | PASS (31.08 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 33.27 ms | PASS (30.88 ms) | PASS (18.45 ms) | PASS (32.05 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 30.95 ms | PASS (29.24 ms) | PASS (15.45 ms) | PASS (31.38 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 36.75 ms | PASS (33.15 ms) | PASS (21.03 ms) | PASS (36.93 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 40.06 ms | PASS (30.28 ms) | PASS (15.53 ms) | PASS (39.97 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 41.08 ms | PASS (35.41 ms) | PASS (21.92 ms) | PASS (40.55 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 40.02 ms | PASS (31.68 ms) | PASS (16.66 ms) | PASS (41.68 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 38.19 ms | PASS (31.81 ms) | PASS (17.35 ms) | PASS (40.44 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 44.5 ms | PASS (54.16 ms) | PASS (26.6 ms) | PASS (52.41 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 60.83 ms | PASS (47.13 ms) | PASS (31.83 ms) | PASS (51.49 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 43.04 ms | PASS (45.06 ms) | PASS (27.65 ms) | PASS (43.95 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 38.55 ms | PASS (38.13 ms) | PASS (16.78 ms) | PASS (33.57 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 67.24 ms | PASS (64.66 ms) | PASS (42.34 ms) | PASS (67.93 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 61.83 ms | PASS (50.5 ms) | PASS (38.08 ms) | PASS (60.92 ms) |

**Overall Result**: **42/42** backend parity checks passed (**0** failures).
