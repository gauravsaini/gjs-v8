# Cross-Engine GJS Compatibility Report (v0.4.0)

Executed **25** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + ABI v4 Fast API + Rust runtime + engine-neutral GI/Cairo)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + ABI v4 + Rust runtime + engine-neutral GI/Cairo)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

## Backend Parity Matrix

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 28.37 ms | PASS (41.48 ms) | PASS (20.72 ms) | PASS (33.14 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 33.04 ms | PASS (43.45 ms) | PASS (21.38 ms) | PASS (36.81 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 32.36 ms | PASS (43.32 ms) | PASS (22.43 ms) | PASS (33.43 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 37.86 ms | PASS (45.47 ms) | PASS (24.91 ms) | PASS (36.61 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 39.58 ms | PASS (42.27 ms) | PASS (21.59 ms) | PASS (40.55 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 38.5 ms | PASS (45.25 ms) | PASS (25.52 ms) | PASS (42.27 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 40.74 ms | PASS (45.41 ms) | PASS (24.64 ms) | PASS (42.78 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 38.3 ms | PASS (43.33 ms) | PASS (21.28 ms) | PASS (35.62 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 41.83 ms | PASS (50.13 ms) | PASS (30.41 ms) | PASS (42.65 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 51.21 ms | PASS (55.95 ms) | PASS (35.71 ms) | PASS (52.16 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 41.59 ms | PASS (52.87 ms) | PASS (31.13 ms) | PASS (43.17 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 27.99 ms | PASS (39.34 ms) | PASS (18.99 ms) | PASS (30.16 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 66.46 ms | PASS (71.22 ms) | PASS (50.47 ms) | PASS (67.2 ms) |
| `13_gvariant_stateful_actions` | GLib.Variant construction, deepUnpack/recursiveUnpack & stateful Gio.SimpleAction | 40.43 ms | PASS (45.16 ms) | PASS (22.74 ms) | PASS (41.75 ms) |
| `14_gio_async_promisify` | Gio._promisify async/await file read on GLib.MainLoop + TextDecoder | 41.56 ms | PASS (52.8 ms) | PASS (30.02 ms) | PASS (44.13 ms) |
| `15_gobject_advanced_subclassing` | GObject instanceof hierarchy, ParamSpec CONSTRUCT & signal_handler_is_connected | 55.87 ms | PASS (72.46 ms) | PASS (25.38 ms) | PASS (43.58 ms) |
| `16_cairo_drawing` | Cairo ImageSurface & Context 2D drawing and PNG output | 62.47 ms | PASS (55.69 ms) | PASS (27.95 ms) | PASS (42.47 ms) |
| `17_text_encoding_bytearray` | TextEncoder/TextDecoder UTF-8 ASCII + multi-byte emoji round-trip | 30.64 ms | PASS (40.66 ms) | PASS (19.74 ms) | PASS (32.47 ms) |
| `18_gio_application_and_gtk4_gi` | Gio.Application lifecycle & headless Gtk 4.0 GI namespace inspection | 57.66 ms | PASS (67.7 ms) | PASS (40.91 ms) | PASS (55.44 ms) |
| `19_gnome_shell_multi_extension_stress` | 3 concurrent GNOME Shell 45+ ESM extensions x 3 enable/disable cycles + GC | 64.6 ms | PASS (86.15 ms) | PASS (49.97 ms) | PASS (73.6 ms) |
| `20_gtk4_live_widgets` | Live GTK 4 widget tree, custom Gtk.Box subclass & clicked signal mutation | 175.76 ms | PASS (200.66 ms) | PASS (165.97 ms) | PASS (174.63 ms) |
| `21_dbus_session_rpc` | Live D-Bus session RPC (Gio.DBus.session, GetId, ListNames, deepUnpack) | 51.1 ms | PASS (50.92 ms) | PASS (30.21 ms) | PASS (51.17 ms) |
| `22_gobject_bindings_and_signals` | GObject.bind_property, connectObject/disconnectObject, imports.signals & imports.mainloop | 46.92 ms | PASS (53.11 ms) | PASS (33.75 ms) | PASS (49.99 ms) |
| `23_gnome_shell_full_stack` | Full-stack GNOME Shell/App: GTK 4 subclass + D-Bus + Cairo + Gio._promisify + Variant + GC | 234.31 ms | PASS (256.28 ms) | PASS (223.42 ms) | PASS (233.81 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 67.36 ms | PASS (67.05 ms) | PASS (44.37 ms) | PASS (61.95 ms) |

## CLI Mode Smoke Checks

| Check | Description | Result | Time | Detail |
|---|---|:---:|---:|---|
| `cli_v8_profile_json` | CLI --profile=<file>.json emits valid Chrome DevTools V8 CPU profile JSON | PASS | 67.36 ms | valid JSON with 10 nodes (2643 bytes) |
| `cli_v8_profile_syscap` | CLI --profile=<file>.syscap emits real binary Sysprof capture (.syscap) | PASS | 67.11 ms | valid Sysprof capture (magic 0xFDCA975E, 10664 bytes) |
| `cli_v8_inspect_stdio` | CLI --inspect-stdio handles real CDP Runtime.evaluate (-> 42) & Debugger.enable | PASS | 41.19 ms | CDP Runtime.evaluate('21 * 2')==42 and Debugger.enable ok (3 msgs) |
| `cli_v8_repl` | CLI stdin REPL evaluates '21 * 2' -> '42' and exits cleanly on '.quit' | PASS | 38.44 ms | evaluated '21 * 2' -> 42 and exited cleanly on .quit |

**Overall Result**: **75/75** backend parity checks passed and **4/4** CLI smoke checks passed (**0** failures).
