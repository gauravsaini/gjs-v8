# Cross-Engine GJS Compatibility Report (v0.3.0)

Executed **25** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + ABI v3 Fast API + Rust runtime + engine-neutral GI/Cairo)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + ABI v3 + Rust runtime + engine-neutral GI/Cairo)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

## Backend Parity Matrix

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 29.11 ms | PASS (38.58 ms) | PASS (17.87 ms) | PASS (29.48 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 31.53 ms | PASS (38.75 ms) | PASS (18.37 ms) | PASS (33.19 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 30.8 ms | PASS (38.56 ms) | PASS (18.17 ms) | PASS (34.57 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 43.03 ms | PASS (49.46 ms) | PASS (24.12 ms) | PASS (38.75 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 42.33 ms | PASS (41.44 ms) | PASS (19.11 ms) | PASS (39.78 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 38.8 ms | PASS (44.35 ms) | PASS (23.48 ms) | PASS (40.29 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 39.21 ms | PASS (40.0 ms) | PASS (19.96 ms) | PASS (39.46 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 35.3 ms | PASS (39.79 ms) | PASS (18.73 ms) | PASS (36.86 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 42.21 ms | PASS (49.93 ms) | PASS (28.23 ms) | PASS (42.85 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 50.54 ms | PASS (54.79 ms) | PASS (37.05 ms) | PASS (53.17 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 41.29 ms | PASS (52.06 ms) | PASS (27.64 ms) | PASS (42.85 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 28.98 ms | PASS (38.61 ms) | PASS (18.3 ms) | PASS (29.07 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 66.7 ms | PASS (66.31 ms) | PASS (45.82 ms) | PASS (67.02 ms) |
| `13_gvariant_stateful_actions` | GLib.Variant construction, deepUnpack/recursiveUnpack & stateful Gio.SimpleAction | 39.05 ms | PASS (41.32 ms) | PASS (20.09 ms) | PASS (42.42 ms) |
| `14_gio_async_promisify` | Gio._promisify async/await file read on GLib.MainLoop + TextDecoder | 40.09 ms | PASS (48.49 ms) | PASS (25.17 ms) | PASS (42.95 ms) |
| `15_gobject_advanced_subclassing` | GObject instanceof hierarchy, ParamSpec CONSTRUCT & signal_handler_is_connected | 42.55 ms | PASS (43.92 ms) | PASS (20.82 ms) | PASS (42.47 ms) |
| `16_cairo_drawing` | Cairo ImageSurface & Context 2D drawing and PNG output | 42.2 ms | PASS (50.0 ms) | PASS (25.64 ms) | PASS (44.09 ms) |
| `17_text_encoding_bytearray` | TextEncoder/TextDecoder UTF-8 ASCII + multi-byte emoji round-trip | 37.88 ms | PASS (43.32 ms) | PASS (21.23 ms) | PASS (36.02 ms) |
| `18_gio_application_and_gtk4_gi` | Gio.Application lifecycle & headless Gtk 4.0 GI namespace inspection | 67.65 ms | PASS (65.23 ms) | PASS (35.97 ms) | PASS (54.51 ms) |
| `19_gnome_shell_multi_extension_stress` | 3 concurrent GNOME Shell 45+ ESM extensions x 3 enable/disable cycles + GC | 62.02 ms | PASS (78.03 ms) | PASS (45.39 ms) | PASS (67.52 ms) |
| `20_gtk4_live_widgets` | Live GTK 4 widget tree, custom Gtk.Box subclass & clicked signal mutation | 175.27 ms | PASS (200.95 ms) | PASS (172.97 ms) | PASS (176.49 ms) |
| `21_dbus_session_rpc` | Live D-Bus session RPC (Gio.DBus.session, GetId, ListNames, deepUnpack) | 54.07 ms | PASS (48.41 ms) | PASS (27.12 ms) | PASS (52.22 ms) |
| `22_gobject_bindings_and_signals` | GObject.bind_property, connectObject/disconnectObject, imports.signals & imports.mainloop | 46.72 ms | PASS (50.9 ms) | PASS (30.6 ms) | PASS (47.92 ms) |
| `23_gnome_shell_full_stack` | Full-stack GNOME Shell/App: GTK 4 subclass + D-Bus + Cairo + Gio._promisify + Variant + GC | 193.99 ms | PASS (220.95 ms) | PASS (185.91 ms) | PASS (195.05 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 62.42 ms | PASS (64.67 ms) | PASS (41.54 ms) | PASS (65.58 ms) |

## CLI Mode Smoke Checks

| Check | Description | Result | Time | Detail |
|---|---|:---:|---:|---|
| `cli_v8_profile_json` | CLI --profile=<file>.json emits valid Chrome DevTools V8 CPU profile JSON | PASS | 64.0 ms | valid JSON with 10 nodes (2509 bytes) |
| `cli_v8_profile_syscap` | CLI --profile=<file>.syscap emits real binary Sysprof capture (.syscap) | PASS | 66.09 ms | valid Sysprof capture (magic 0xFDCA975E, 10304 bytes) |
| `cli_v8_inspect_stdio` | CLI --inspect-stdio handles real CDP Runtime.evaluate (-> 42) & Debugger.enable | PASS | 40.25 ms | CDP Runtime.evaluate('21 * 2')==42 and Debugger.enable ok (3 msgs) |
| `cli_v8_repl` | CLI stdin REPL evaluates '21 * 2' -> '42' and exits cleanly on '.quit' | PASS | 38.04 ms | evaluated '21 * 2' -> 42 and exited cleanly on .quit |

**Overall Result**: **75/75** backend parity checks passed and **4/4** CLI smoke checks passed (**0** failures).
