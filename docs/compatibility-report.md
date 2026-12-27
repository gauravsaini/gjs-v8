# Cross-Engine GJS Compatibility Report (v0.4.0)

Executed **25** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + ABI v4 Fast API + Rust runtime + engine-neutral GI/Cairo)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + ABI v4 + Rust runtime + engine-neutral GI/Cairo)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

## Backend Parity Matrix

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 99.24 ms | PASS (71.14 ms) | PASS (46.33 ms) | PASS (71.84 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 67.85 ms | PASS (101.4 ms) | PASS (35.43 ms) | PASS (70.75 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 87.75 ms | PASS (77.57 ms) | PASS (45.01 ms) | PASS (55.79 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 60.55 ms | PASS (99.38 ms) | PASS (39.89 ms) | PASS (62.17 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 71.66 ms | PASS (115.84 ms) | PASS (51.29 ms) | PASS (77.25 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 138.4 ms | PASS (109.89 ms) | PASS (51.53 ms) | PASS (86.25 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 64.95 ms | PASS (94.31 ms) | PASS (49.3 ms) | PASS (70.46 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 60.61 ms | PASS (86.33 ms) | PASS (41.23 ms) | PASS (61.74 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 67.34 ms | PASS (95.64 ms) | PASS (67.45 ms) | PASS (75.12 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 78.03 ms | PASS (95.02 ms) | PASS (48.71 ms) | PASS (79.25 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 72.81 ms | PASS (139.7 ms) | PASS (81.07 ms) | PASS (79.56 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 63.87 ms | PASS (73.95 ms) | PASS (37.24 ms) | PASS (61.25 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 100.82 ms | PASS (135.18 ms) | PASS (157.32 ms) | PASS (164.78 ms) |
| `13_gvariant_stateful_actions` | GLib.Variant construction, deepUnpack/recursiveUnpack & stateful Gio.SimpleAction | 79.17 ms | PASS (105.64 ms) | PASS (96.94 ms) | PASS (133.82 ms) |
| `14_gio_async_promisify` | Gio._promisify async/await file read on GLib.MainLoop + TextDecoder | 83.54 ms | PASS (233.95 ms) | PASS (76.08 ms) | PASS (103.72 ms) |
| `15_gobject_advanced_subclassing` | GObject instanceof hierarchy, ParamSpec CONSTRUCT & signal_handler_is_connected | 339.58 ms | PASS (139.18 ms) | PASS (68.55 ms) | PASS (129.33 ms) |
| `16_cairo_drawing` | Cairo ImageSurface & Context 2D drawing and PNG output | 87.09 ms | PASS (122.94 ms) | PASS (55.4 ms) | PASS (137.41 ms) |
| `17_text_encoding_bytearray` | TextEncoder/TextDecoder UTF-8 ASCII + multi-byte emoji round-trip | 53.13 ms | PASS (117.96 ms) | PASS (47.79 ms) | PASS (103.98 ms) |
| `18_gio_application_and_gtk4_gi` | Gio.Application lifecycle & headless Gtk 4.0 GI namespace inspection | 116.06 ms | PASS (128.45 ms) | PASS (86.89 ms) | PASS (118.64 ms) |
| `19_gnome_shell_multi_extension_stress` | 3 concurrent GNOME Shell 45+ ESM extensions x 3 enable/disable cycles + GC | 104.73 ms | PASS (191.57 ms) | PASS (156.85 ms) | PASS (134.05 ms) |
| `20_gtk4_live_widgets` | Live GTK 4 widget tree, custom Gtk.Box subclass & clicked signal mutation | 496.68 ms | PASS (596.59 ms) | PASS (371.62 ms) | PASS (370.5 ms) |
| `21_dbus_session_rpc` | Live D-Bus session RPC (Gio.DBus.session, GetId, ListNames, deepUnpack) | 118.64 ms | PASS (288.56 ms) | PASS (75.35 ms) | PASS (99.71 ms) |
| `22_gobject_bindings_and_signals` | GObject.bind_property, connectObject/disconnectObject, imports.signals & imports.mainloop | 100.47 ms | PASS (109.51 ms) | PASS (53.82 ms) | PASS (86.06 ms) |
| `23_gnome_shell_full_stack` | Full-stack GNOME Shell/App: GTK 4 subclass + D-Bus + Cairo + Gio._promisify + Variant + GC | 419.15 ms | PASS (569.75 ms) | PASS (462.06 ms) | PASS (436.34 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 104.72 ms | PASS (124.91 ms) | PASS (79.54 ms) | PASS (94.66 ms) |

## CLI Mode Smoke Checks

| Check | Description | Result | Time | Detail |
|---|---|:---:|---:|---|
| `cli_v8_profile_json` | CLI --profile=<file>.json emits valid Chrome DevTools V8 CPU profile JSON | PASS | 147.19 ms | valid JSON with 33 nodes (6746 bytes) |
| `cli_v8_profile_syscap` | CLI --profile=<file>.syscap emits real binary Sysprof capture (.syscap) | PASS | 140.66 ms | valid Sysprof capture (magic 0xFDCA975E, 19968 bytes) |
| `cli_v8_inspect_stdio` | CLI --inspect-stdio handles real CDP Runtime.evaluate (-> 42) & Debugger.enable | PASS | 77.02 ms | CDP Runtime.evaluate('21 * 2')==42 and Debugger.enable ok (3 msgs) |
| `cli_v8_repl` | CLI stdin REPL evaluates '21 * 2' -> '42' and exits cleanly on '.quit' | PASS | 116.79 ms | evaluated '21 * 2' -> 42 and exited cleanly on .quit |

**Overall Result**: **75/75** backend parity checks passed and **4/4** CLI smoke checks passed (**0** failures).
