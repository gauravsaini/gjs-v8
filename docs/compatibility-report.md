# Phase 7: Cross-Engine GJS Compatibility Report

Executed **14** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + Rust runtime + engine-neutral GI)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + Rust runtime + engine-neutral GI)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 28.96 ms | PASS (27.86 ms) | PASS (15.18 ms) | PASS (29.83 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 30.8 ms | PASS (28.25 ms) | PASS (15.56 ms) | PASS (34.13 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 31.9 ms | PASS (28.23 ms) | PASS (15.47 ms) | PASS (33.16 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 36.66 ms | PASS (33.87 ms) | PASS (21.57 ms) | PASS (36.97 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 37.83 ms | PASS (29.26 ms) | PASS (16.02 ms) | PASS (39.6 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 38.17 ms | PASS (32.87 ms) | PASS (19.3 ms) | PASS (39.08 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 38.2 ms | PASS (28.27 ms) | PASS (15.35 ms) | PASS (40.37 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 36.02 ms | PASS (28.73 ms) | PASS (16.55 ms) | PASS (35.6 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 44.67 ms | PASS (39.47 ms) | PASS (27.8 ms) | PASS (48.2 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 55.4 ms | PASS (48.74 ms) | PASS (33.83 ms) | PASS (51.57 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 46.4 ms | PASS (49.54 ms) | PASS (26.08 ms) | PASS (41.59 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 33.05 ms | PASS (27.54 ms) | PASS (14.77 ms) | PASS (29.9 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 68.13 ms | PASS (55.08 ms) | PASS (42.86 ms) | PASS (67.46 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 60.31 ms | PASS (49.23 ms) | PASS (37.71 ms) | PASS (60.51 ms) |

**Overall Result**: **42/42** backend parity checks passed (**0** failures).
