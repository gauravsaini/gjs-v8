# Cross-Engine GJS Compatibility Report (v0.4.0)

Executed **25** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + ABI v4 Fast API + Rust runtime + engine-neutral GI/Cairo)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + ABI v4 + Rust runtime + engine-neutral GI/Cairo)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

## Backend Parity Matrix

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 36.27 ms | PASS (48.24 ms) | PASS (22.46 ms) | PASS (32.88 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 31.75 ms | PASS (41.32 ms) | PASS (19.97 ms) | PASS (40.67 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 38.8 ms | PASS (48.98 ms) | PASS (22.15 ms) | PASS (43.55 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 42.27 ms | PASS (53.98 ms) | PASS (27.39 ms) | PASS (37.12 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 39.97 ms | PASS (43.82 ms) | PASS (21.64 ms) | PASS (41.95 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 43.24 ms | PASS (52.03 ms) | PASS (30.52 ms) | PASS (50.51 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 44.94 ms | PASS (47.84 ms) | PASS (25.38 ms) | PASS (45.42 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 38.0 ms | PASS (42.99 ms) | PASS (21.42 ms) | PASS (38.1 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 46.31 ms | PASS (53.73 ms) | PASS (30.15 ms) | PASS (43.61 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 50.93 ms | PASS (55.84 ms) | PASS (36.08 ms) | PASS (52.46 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 42.2 ms | PASS (54.44 ms) | PASS (29.37 ms) | PASS (42.9 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 29.62 ms | PASS (39.69 ms) | PASS (19.03 ms) | PASS (30.59 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 65.87 ms | PASS (70.21 ms) | PASS (49.54 ms) | PASS (66.94 ms) |
| `13_gvariant_stateful_actions` | GLib.Variant construction, deepUnpack/recursiveUnpack & stateful Gio.SimpleAction | 39.05 ms | PASS (43.35 ms) | PASS (22.43 ms) | PASS (41.05 ms) |
| `14_gio_async_promisify` | Gio._promisify async/await file read on GLib.MainLoop + TextDecoder | 39.17 ms | PASS (48.26 ms) | PASS (28.39 ms) | PASS (41.0 ms) |
| `15_gobject_advanced_subclassing` | GObject instanceof hierarchy, ParamSpec CONSTRUCT & signal_handler_is_connected | 42.07 ms | PASS (46.55 ms) | PASS (23.7 ms) | PASS (48.52 ms) |
| `16_cairo_drawing` | Cairo ImageSurface & Context 2D drawing and PNG output | 44.1 ms | PASS (52.57 ms) | PASS (29.38 ms) | PASS (42.8 ms) |
| `17_text_encoding_bytearray` | TextEncoder/TextDecoder UTF-8 ASCII + multi-byte emoji round-trip | 28.52 ms | PASS (39.47 ms) | PASS (20.2 ms) | PASS (30.52 ms) |
| `18_gio_application_and_gtk4_gi` | Gio.Application lifecycle & headless Gtk 4.0 GI namespace inspection | 51.45 ms | PASS (60.7 ms) | PASS (37.94 ms) | PASS (52.92 ms) |
| `19_gnome_shell_multi_extension_stress` | 3 concurrent GNOME Shell 45+ ESM extensions x 3 enable/disable cycles + GC | 60.81 ms | PASS (77.72 ms) | PASS (48.21 ms) | PASS (60.98 ms) |
| `20_gtk4_live_widgets` | Live GTK 4 widget tree, custom Gtk.Box subclass & clicked signal mutation | 172.18 ms | PASS (191.37 ms) | PASS (165.16 ms) | PASS (173.91 ms) |
| `21_dbus_session_rpc` | Live D-Bus session RPC (Gio.DBus.session, GetId, ListNames, deepUnpack) | 50.66 ms | PASS (50.67 ms) | PASS (29.78 ms) | PASS (52.38 ms) |
| `22_gobject_bindings_and_signals` | GObject.bind_property, connectObject/disconnectObject, imports.signals & imports.mainloop | 46.6 ms | PASS (52.69 ms) | PASS (33.52 ms) | PASS (48.41 ms) |
| `23_gnome_shell_full_stack` | Full-stack GNOME Shell/App: GTK 4 subclass + D-Bus + Cairo + Gio._promisify + Variant + GC | 230.42 ms | PASS (275.74 ms) | PASS (230.47 ms) | PASS (226.58 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 59.86 ms | PASS (62.39 ms) | PASS (42.84 ms) | PASS (60.97 ms) |

## CLI Mode Smoke Checks

| Check | Description | Result | Time | Detail |
|---|---|:---:|---:|---|
| `cli_v8_profile_json` | CLI --profile=<file>.json emits valid Chrome DevTools V8 CPU profile JSON | PASS | 67.53 ms | valid JSON with 13 nodes (3072 bytes) |
| `cli_v8_profile_syscap` | CLI --profile=<file>.syscap emits real binary Sysprof capture (.syscap) | PASS | 67.37 ms | valid Sysprof capture (magic 0xFDCA975E, 10848 bytes) |
| `cli_v8_inspect_stdio` | CLI --inspect-stdio handles real CDP Runtime.evaluate (-> 42) & Debugger.enable | PASS | 43.19 ms | CDP Runtime.evaluate('21 * 2')==42 and Debugger.enable ok (3 msgs) |
| `cli_v8_repl` | CLI stdin REPL evaluates '21 * 2' -> '42' and exits cleanly on '.quit' | PASS | 38.83 ms | evaluated '21 * 2' -> 42 and exited cleanly on .quit |

**Overall Result**: **75/75** backend parity checks passed and **4/4** CLI smoke checks passed (**0** failures).
