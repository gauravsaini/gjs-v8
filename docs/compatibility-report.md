# Cross-Engine GJS Compatibility Report

Executed **21** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + Rust runtime + engine-neutral GI/Cairo)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + Rust runtime + engine-neutral GI/Cairo)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

## Backend Parity Matrix

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 28.94 ms | PASS (38.25 ms) | PASS (17.03 ms) | PASS (30.93 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 31.29 ms | PASS (39.88 ms) | PASS (17.53 ms) | PASS (32.23 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 29.86 ms | PASS (38.86 ms) | PASS (17.36 ms) | PASS (30.91 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 35.89 ms | PASS (43.17 ms) | PASS (22.5 ms) | PASS (37.04 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 39.18 ms | PASS (41.06 ms) | PASS (20.32 ms) | PASS (39.42 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 38.87 ms | PASS (43.35 ms) | PASS (23.38 ms) | PASS (40.07 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 38.17 ms | PASS (39.36 ms) | PASS (18.03 ms) | PASS (41.34 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 33.77 ms | PASS (38.57 ms) | PASS (18.68 ms) | PASS (37.48 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 50.94 ms | PASS (53.46 ms) | PASS (30.53 ms) | PASS (44.9 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 52.3 ms | PASS (55.85 ms) | PASS (33.0 ms) | PASS (54.5 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 52.1 ms | PASS (51.4 ms) | PASS (26.34 ms) | PASS (43.54 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 38.69 ms | PASS (41.16 ms) | PASS (17.83 ms) | PASS (35.22 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 70.28 ms | PASS (70.36 ms) | PASS (46.35 ms) | PASS (69.25 ms) |
| `13_gvariant_stateful_actions` | GLib.Variant construction, deepUnpack/recursiveUnpack & stateful Gio.SimpleAction | 40.25 ms | PASS (42.9 ms) | PASS (19.93 ms) | PASS (41.81 ms) |
| `14_gio_async_promisify` | Gio._promisify async/await file read on GLib.MainLoop + TextDecoder | 44.23 ms | PASS (47.47 ms) | PASS (25.33 ms) | PASS (52.3 ms) |
| `15_gobject_advanced_subclassing` | GObject instanceof hierarchy, ParamSpec CONSTRUCT & signal_handler_is_connected | 48.86 ms | PASS (41.49 ms) | PASS (18.83 ms) | PASS (43.45 ms) |
| `16_cairo_drawing` | Cairo ImageSurface & Context 2D drawing and PNG output | 40.52 ms | PASS (45.83 ms) | PASS (22.67 ms) | PASS (43.13 ms) |
| `17_text_encoding_bytearray` | TextEncoder/TextDecoder UTF-8 ASCII + multi-byte emoji round-trip | 31.6 ms | PASS (39.06 ms) | PASS (17.91 ms) | PASS (31.95 ms) |
| `18_gio_application_and_gtk4_gi` | Gio.Application lifecycle & headless Gtk 4.0 GI namespace inspection | 52.38 ms | PASS (55.65 ms) | PASS (31.89 ms) | PASS (54.76 ms) |
| `19_gnome_shell_multi_extension_stress` | 3 concurrent GNOME Shell 45+ ESM extensions x 3 enable/disable cycles + GC | 61.85 ms | PASS (76.0 ms) | PASS (44.65 ms) | PASS (61.14 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 59.91 ms | PASS (63.69 ms) | PASS (39.39 ms) | PASS (66.75 ms) |

## CLI Mode Smoke Checks

| Check | Description | Result | Time | Detail |
|---|---|:---:|---:|---|
| `cli_v8_profile` | CLI --profile=<file> emits valid non-empty V8 CPU profile JSON with nodes | PASS | 68.42 ms | valid JSON with 8 nodes (2167 bytes) |
| `cli_v8_repl` | CLI stdin REPL evaluates '21 * 2' -> '42' and exits cleanly on '.quit' | PASS | 37.11 ms | evaluated '21 * 2' -> 42 and exited cleanly on .quit |

**Overall Result**: **63/63** backend parity checks passed and **2/2** CLI smoke checks passed (**0** failures).
