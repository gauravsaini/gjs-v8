# Cross-Engine GJS Compatibility Report (v0.4.0)

Executed **25** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + ABI v4 Fast API + Rust runtime + engine-neutral GI/Cairo)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + ABI v4 + Rust runtime + engine-neutral GI/Cairo)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

## Backend Parity Matrix

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 30.23 ms | PASS (39.45 ms) | PASS (19.89 ms) | PASS (29.78 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 30.76 ms | PASS (44.13 ms) | PASS (23.19 ms) | PASS (33.96 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 31.55 ms | PASS (43.14 ms) | PASS (23.75 ms) | PASS (33.83 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 37.1 ms | PASS (47.66 ms) | PASS (28.06 ms) | PASS (38.44 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 38.36 ms | PASS (64.32 ms) | PASS (44.1 ms) | PASS (40.18 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 38.51 ms | PASS (58.76 ms) | PASS (42.64 ms) | PASS (40.82 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 39.1 ms | PASS (59.98 ms) | PASS (45.56 ms) | PASS (39.68 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 35.12 ms | PASS (45.7 ms) | PASS (26.06 ms) | PASS (36.69 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 41.66 ms | PASS (53.34 ms) | PASS (33.67 ms) | PASS (42.65 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 51.36 ms | PASS (61.91 ms) | PASS (41.82 ms) | PASS (54.17 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 45.7 ms | PASS (87.11 ms) | PASS (72.47 ms) | PASS (46.3 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 30.76 ms | PASS (40.4 ms) | PASS (20.54 ms) | PASS (29.43 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 67.04 ms | PASS (89.36 ms) | PASS (71.56 ms) | PASS (67.39 ms) |
| `13_gvariant_stateful_actions` | GLib.Variant construction, deepUnpack/recursiveUnpack & stateful Gio.SimpleAction | 43.25 ms | PASS (63.47 ms) | PASS (47.44 ms) | PASS (40.6 ms) |
| `14_gio_async_promisify` | Gio._promisify async/await file read on GLib.MainLoop + TextDecoder | 39.58 ms | PASS (66.38 ms) | PASS (47.43 ms) | PASS (42.79 ms) |
| `15_gobject_advanced_subclassing` | GObject instanceof hierarchy, ParamSpec CONSTRUCT & signal_handler_is_connected | 40.22 ms | PASS (63.83 ms) | PASS (47.91 ms) | PASS (40.27 ms) |
| `16_cairo_drawing` | Cairo ImageSurface & Context 2D drawing and PNG output | 41.53 ms | PASS (64.12 ms) | PASS (42.61 ms) | PASS (41.2 ms) |
| `17_text_encoding_bytearray` | TextEncoder/TextDecoder UTF-8 ASCII + multi-byte emoji round-trip | 28.64 ms | PASS (40.66 ms) | PASS (19.97 ms) | PASS (30.59 ms) |
| `18_gio_application_and_gtk4_gi` | Gio.Application lifecycle & headless Gtk 4.0 GI namespace inspection | 52.07 ms | PASS (83.9 ms) | PASS (68.21 ms) | PASS (53.36 ms) |
| `19_gnome_shell_multi_extension_stress` | 3 concurrent GNOME Shell 45+ ESM extensions x 3 enable/disable cycles + GC | 60.75 ms | PASS (97.84 ms) | PASS (71.06 ms) | PASS (62.86 ms) |
| `20_gtk4_live_widgets` | Live GTK 4 widget tree, custom Gtk.Box subclass & clicked signal mutation | 188.1 ms | PASS (215.37 ms) | PASS (201.33 ms) | PASS (173.79 ms) |
| `21_dbus_session_rpc` | Live D-Bus session RPC (Gio.DBus.session, GetId, ListNames, deepUnpack) | 52.1 ms | PASS (75.74 ms) | PASS (60.88 ms) | PASS (52.13 ms) |
| `22_gobject_bindings_and_signals` | GObject.bind_property, connectObject/disconnectObject, imports.signals & imports.mainloop | 46.86 ms | PASS (60.38 ms) | PASS (41.6 ms) | PASS (48.58 ms) |
| `23_gnome_shell_full_stack` | Full-stack GNOME Shell/App: GTK 4 subclass + D-Bus + Cairo + Gio._promisify + Variant + GC | 227.25 ms | PASS (298.11 ms) | PASS (282.16 ms) | PASS (239.61 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 62.2 ms | PASS (89.19 ms) | PASS (67.23 ms) | PASS (61.38 ms) |

## CLI Mode Smoke Checks

| Check | Description | Result | Time | Detail |
|---|---|:---:|---:|---|
| `cli_v8_profile_json` | CLI --profile=<file>.json emits valid Chrome DevTools V8 CPU profile JSON | PASS | 88.19 ms | valid JSON with 32 nodes (6544 bytes) |
| `cli_v8_profile_syscap` | CLI --profile=<file>.syscap emits real binary Sysprof capture (.syscap) | PASS | 88.13 ms | valid Sysprof capture (magic 0xFDCA975E, 21776 bytes) |
| `cli_v8_inspect_stdio` | CLI --inspect-stdio handles real CDP Runtime.evaluate (-> 42) & Debugger.enable | PASS | 42.2 ms | CDP Runtime.evaluate('21 * 2')==42 and Debugger.enable ok (3 msgs) |
| `cli_v8_repl` | CLI stdin REPL evaluates '21 * 2' -> '42' and exits cleanly on '.quit' | PASS | 39.92 ms | evaluated '21 * 2' -> 42 and exited cleanly on .quit |

**Overall Result**: **75/75** backend parity checks passed and **4/4** CLI smoke checks passed (**0** failures).
