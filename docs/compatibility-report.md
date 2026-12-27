# Cross-Engine GJS Compatibility Report (v0.4.0)

Executed **25** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + ABI v4 Fast API + Rust runtime + engine-neutral GI/Cairo)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + ABI v4 + Rust runtime + engine-neutral GI/Cairo)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

## Backend Parity Matrix

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 32.28 ms | PASS (42.72 ms) | PASS (21.72 ms) | PASS (38.77 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 37.92 ms | PASS (53.4 ms) | PASS (21.23 ms) | PASS (33.99 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 30.76 ms | PASS (42.31 ms) | PASS (20.59 ms) | PASS (34.65 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 37.04 ms | PASS (46.15 ms) | PASS (24.86 ms) | PASS (37.23 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 38.59 ms | PASS (58.52 ms) | PASS (22.98 ms) | PASS (40.75 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 45.76 ms | PASS (48.71 ms) | PASS (27.31 ms) | PASS (42.46 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 41.89 ms | PASS (48.72 ms) | PASS (24.08 ms) | PASS (45.97 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 51.33 ms | PASS (42.88 ms) | PASS (21.11 ms) | PASS (37.11 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 43.51 ms | PASS (52.2 ms) | PASS (29.56 ms) | PASS (43.9 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 51.1 ms | PASS (58.99 ms) | PASS (36.28 ms) | PASS (53.61 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 43.14 ms | PASS (56.41 ms) | PASS (29.72 ms) | PASS (44.66 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 30.4 ms | PASS (40.96 ms) | PASS (19.05 ms) | PASS (32.83 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 67.22 ms | PASS (70.99 ms) | PASS (49.58 ms) | PASS (67.2 ms) |
| `13_gvariant_stateful_actions` | GLib.Variant construction, deepUnpack/recursiveUnpack & stateful Gio.SimpleAction | 39.76 ms | PASS (44.92 ms) | PASS (22.34 ms) | PASS (41.08 ms) |
| `14_gio_async_promisify` | Gio._promisify async/await file read on GLib.MainLoop + TextDecoder | 39.86 ms | PASS (49.31 ms) | PASS (27.94 ms) | PASS (41.65 ms) |
| `15_gobject_advanced_subclassing` | GObject instanceof hierarchy, ParamSpec CONSTRUCT & signal_handler_is_connected | 40.92 ms | PASS (44.64 ms) | PASS (23.19 ms) | PASS (41.7 ms) |
| `16_cairo_drawing` | Cairo ImageSurface & Context 2D drawing and PNG output | 40.06 ms | PASS (48.37 ms) | PASS (27.74 ms) | PASS (40.93 ms) |
| `17_text_encoding_bytearray` | TextEncoder/TextDecoder UTF-8 ASCII + multi-byte emoji round-trip | 28.69 ms | PASS (41.38 ms) | PASS (19.54 ms) | PASS (30.45 ms) |
| `18_gio_application_and_gtk4_gi` | Gio.Application lifecycle & headless Gtk 4.0 GI namespace inspection | 53.96 ms | PASS (59.22 ms) | PASS (39.22 ms) | PASS (52.62 ms) |
| `19_gnome_shell_multi_extension_stress` | 3 concurrent GNOME Shell 45+ ESM extensions x 3 enable/disable cycles + GC | 61.41 ms | PASS (86.91 ms) | PASS (50.57 ms) | PASS (67.76 ms) |
| `20_gtk4_live_widgets` | Live GTK 4 widget tree, custom Gtk.Box subclass & clicked signal mutation | 174.84 ms | PASS (192.43 ms) | PASS (165.42 ms) | PASS (175.19 ms) |
| `21_dbus_session_rpc` | Live D-Bus session RPC (Gio.DBus.session, GetId, ListNames, deepUnpack) | 51.22 ms | PASS (50.93 ms) | PASS (29.5 ms) | PASS (52.15 ms) |
| `22_gobject_bindings_and_signals` | GObject.bind_property, connectObject/disconnectObject, imports.signals & imports.mainloop | 47.0 ms | PASS (53.22 ms) | PASS (33.71 ms) | PASS (48.14 ms) |
| `23_gnome_shell_full_stack` | Full-stack GNOME Shell/App: GTK 4 subclass + D-Bus + Cairo + Gio._promisify + Variant + GC | 226.19 ms | PASS (263.08 ms) | PASS (226.0 ms) | PASS (229.59 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 61.47 ms | PASS (67.61 ms) | PASS (43.69 ms) | PASS (63.68 ms) |

## CLI Mode Smoke Checks

| Check | Description | Result | Time | Detail |
|---|---|:---:|---:|---|
| `cli_v8_profile_json` | CLI --profile=<file>.json emits valid Chrome DevTools V8 CPU profile JSON | PASS | 68.67 ms | valid JSON with 12 nodes (2912 bytes) |
| `cli_v8_profile_syscap` | CLI --profile=<file>.syscap emits real binary Sysprof capture (.syscap) | PASS | 67.55 ms | valid Sysprof capture (magic 0xFDCA975E, 10800 bytes) |
| `cli_v8_inspect_stdio` | CLI --inspect-stdio handles real CDP Runtime.evaluate (-> 42) & Debugger.enable | PASS | 40.7 ms | CDP Runtime.evaluate('21 * 2')==42 and Debugger.enable ok (3 msgs) |
| `cli_v8_repl` | CLI stdin REPL evaluates '21 * 2' -> '42' and exits cleanly on '.quit' | PASS | 40.16 ms | evaluated '21 * 2' -> 42 and exited cleanly on .quit |

**Overall Result**: **75/75** backend parity checks passed and **4/4** CLI smoke checks passed (**0** failures).
