# Cross-Engine GJS Compatibility Report

Executed **21** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + Rust runtime + engine-neutral GI/Cairo)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + Rust runtime + engine-neutral GI/Cairo)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

## Backend Parity Matrix

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 29.15 ms | PASS (37.9 ms) | PASS (17.18 ms) | PASS (30.95 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 30.72 ms | PASS (39.26 ms) | PASS (17.45 ms) | PASS (32.72 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 32.44 ms | PASS (38.6 ms) | PASS (17.48 ms) | PASS (32.85 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 35.89 ms | PASS (43.74 ms) | PASS (22.49 ms) | PASS (37.29 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 38.4 ms | PASS (39.27 ms) | PASS (18.12 ms) | PASS (39.62 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 38.92 ms | PASS (43.11 ms) | PASS (22.77 ms) | PASS (42.01 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 40.1 ms | PASS (40.55 ms) | PASS (19.53 ms) | PASS (40.69 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 35.04 ms | PASS (41.85 ms) | PASS (18.43 ms) | PASS (38.39 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 42.63 ms | PASS (49.52 ms) | PASS (27.93 ms) | PASS (45.41 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 52.8 ms | PASS (62.11 ms) | PASS (33.52 ms) | PASS (61.47 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 54.27 ms | PASS (51.47 ms) | PASS (27.02 ms) | PASS (53.84 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 39.52 ms | PASS (44.76 ms) | PASS (20.65 ms) | PASS (37.8 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 69.84 ms | PASS (71.78 ms) | PASS (44.84 ms) | PASS (67.15 ms) |
| `13_gvariant_stateful_actions` | GLib.Variant construction, deepUnpack/recursiveUnpack & stateful Gio.SimpleAction | 39.97 ms | PASS (41.92 ms) | PASS (19.46 ms) | PASS (41.96 ms) |
| `14_gio_async_promisify` | Gio._promisify async/await file read on GLib.MainLoop + TextDecoder | 40.89 ms | PASS (47.99 ms) | PASS (23.61 ms) | PASS (42.63 ms) |
| `15_gobject_advanced_subclassing` | GObject instanceof hierarchy, ParamSpec CONSTRUCT & signal_handler_is_connected | 41.02 ms | PASS (41.1 ms) | PASS (18.99 ms) | PASS (43.77 ms) |
| `16_cairo_drawing` | Cairo ImageSurface & Context 2D drawing and PNG output | 41.85 ms | PASS (45.58 ms) | PASS (22.66 ms) | PASS (45.27 ms) |
| `17_text_encoding_bytearray` | TextEncoder/TextDecoder UTF-8 ASCII + multi-byte emoji round-trip | 31.32 ms | PASS (40.26 ms) | PASS (17.58 ms) | PASS (31.77 ms) |
| `18_gio_application_and_gtk4_gi` | Gio.Application lifecycle & headless Gtk 4.0 GI namespace inspection | 50.78 ms | PASS (54.35 ms) | PASS (33.05 ms) | PASS (52.67 ms) |
| `19_gnome_shell_multi_extension_stress` | 3 concurrent GNOME Shell 45+ ESM extensions x 3 enable/disable cycles + GC | 60.73 ms | PASS (73.63 ms) | PASS (43.26 ms) | PASS (61.04 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 59.87 ms | PASS (62.35 ms) | PASS (39.95 ms) | PASS (72.96 ms) |

## CLI Mode Smoke Checks

| Check | Description | Result | Time | Detail |
|---|---|:---:|---:|---|
| `cli_v8_profile` | CLI --profile=<file> emits valid non-empty V8 CPU profile JSON with nodes | PASS | 68.02 ms | valid JSON with 8 nodes (2257 bytes) |
| `cli_v8_repl` | CLI stdin REPL evaluates '21 * 2' -> '42' and exits cleanly on '.quit' | PASS | 41.64 ms | evaluated '21 * 2' -> 42 and exited cleanly on .quit |

**Overall Result**: **63/63** backend parity checks passed and **2/2** CLI smoke checks passed (**0** failures).
