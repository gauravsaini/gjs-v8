# Cross-Engine GJS Compatibility Report (v0.3.0)

Executed **25** unmodified GJS scripts & ES modules identically across:
- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)
- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + ABI v3 Fast API + Rust runtime + engine-neutral GI/Cairo)
- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + ABI v3 + Rust runtime + engine-neutral GI/Cairo)
- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)

## Backend Parity Matrix

| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |
|---|---|---:|:---:|:---:|:---:|
| `01_core_js` | Core ECMAScript & built-in types | 29.47 ms | PASS (38.59 ms) | PASS (17.71 ms) | PASS (30.87 ms) |
| `02_esm_modules` | ES module static, re-export, import.meta & dynamic import | 31.9 ms | PASS (39.62 ms) | PASS (18.26 ms) | PASS (31.76 ms) |
| `03_gi_glib_esm` | GI GLib versioned import, constants, enums, functions, boxed | 30.59 ms | PASS (39.56 ms) | PASS (18.34 ms) | PASS (31.98 ms) |
| `03_legacy_script` | Legacy imports.gi.GLib script mode | 36.7 ms | PASS (44.08 ms) | PASS (24.53 ms) | PASS (38.06 ms) |
| `04_gobject_properties` | GObject properties, constructor bag, notify::prop | 38.17 ms | PASS (42.46 ms) | PASS (18.98 ms) | PASS (39.71 ms) |
| `05_gobject_methods_and_errors` | GObject methods, static ctors, GError translation | 40.45 ms | PASS (44.63 ms) | PASS (24.25 ms) | PASS (40.16 ms) |
| `06_gobject_signals` | GObject signal connect, emit, disconnect | 38.03 ms | PASS (40.23 ms) | PASS (19.26 ms) | PASS (39.41 ms) |
| `07_gobject_subclassing` | GObject.registerClass custom GType, properties & signals | 35.07 ms | PASS (40.0 ms) | PASS (18.56 ms) | PASS (37.27 ms) |
| `08_promises_and_async` | Promises, async/await & GLib microtask ordering | 41.68 ms | PASS (48.92 ms) | PASS (30.46 ms) | PASS (41.64 ms) |
| `09_timers_and_mainloop` | GLib timers, idle_add, source_remove, setTimeout/clearTimeout | 51.1 ms | PASS (54.45 ms) | PASS (34.92 ms) | PASS (52.3 ms) |
| `10_gc_and_finalization` | GC & GObject wrapper finalization under allocation pressure | 41.93 ms | PASS (53.38 ms) | PASS (26.6 ms) | PASS (42.35 ms) |
| `11_errors_and_stacktraces` | Error subclasses & stack trace frames | 29.1 ms | PASS (39.21 ms) | PASS (18.66 ms) | PASS (30.12 ms) |
| `12_gnome_shell_extension_sim` | GNOME Shell 45+ ESM Extension lifecycle simulation | 66.02 ms | PASS (68.49 ms) | PASS (47.38 ms) | PASS (72.66 ms) |
| `13_gvariant_stateful_actions` | GLib.Variant construction, deepUnpack/recursiveUnpack & stateful Gio.SimpleAction | 56.69 ms | PASS (47.31 ms) | PASS (21.07 ms) | PASS (43.06 ms) |
| `14_gio_async_promisify` | Gio._promisify async/await file read on GLib.MainLoop + TextDecoder | 49.39 ms | PASS (48.85 ms) | PASS (26.44 ms) | PASS (43.68 ms) |
| `15_gobject_advanced_subclassing` | GObject instanceof hierarchy, ParamSpec CONSTRUCT & signal_handler_is_connected | 43.0 ms | PASS (57.86 ms) | PASS (23.74 ms) | PASS (47.7 ms) |
| `16_cairo_drawing` | Cairo ImageSurface & Context 2D drawing and PNG output | 48.95 ms | PASS (48.94 ms) | PASS (24.96 ms) | PASS (42.77 ms) |
| `17_text_encoding_bytearray` | TextEncoder/TextDecoder UTF-8 ASCII + multi-byte emoji round-trip | 29.28 ms | PASS (41.42 ms) | PASS (19.82 ms) | PASS (38.75 ms) |
| `18_gio_application_and_gtk4_gi` | Gio.Application lifecycle & headless Gtk 4.0 GI namespace inspection | 55.3 ms | PASS (59.93 ms) | PASS (38.02 ms) | PASS (56.37 ms) |
| `19_gnome_shell_multi_extension_stress` | 3 concurrent GNOME Shell 45+ ESM extensions x 3 enable/disable cycles + GC | 61.32 ms | PASS (77.06 ms) | PASS (45.06 ms) | PASS (62.73 ms) |
| `20_gtk4_live_widgets` | Live GTK 4 widget tree, custom Gtk.Box subclass & clicked signal mutation | 182.7 ms | PASS (196.9 ms) | PASS (165.45 ms) | PASS (175.42 ms) |
| `21_dbus_session_rpc` | Live D-Bus session RPC (Gio.DBus.session, GetId, ListNames, deepUnpack) | 52.29 ms | PASS (48.37 ms) | PASS (26.96 ms) | PASS (53.61 ms) |
| `22_gobject_bindings_and_signals` | GObject.bind_property, connectObject/disconnectObject, imports.signals & imports.mainloop | 48.04 ms | PASS (56.92 ms) | PASS (31.97 ms) | PASS (50.31 ms) |
| `23_gnome_shell_full_stack` | Full-stack GNOME Shell/App: GTK 4 subclass + D-Bus + Cairo + Gio._promisify + Variant + GC | 198.03 ms | PASS (220.27 ms) | PASS (187.28 ms) | PASS (193.55 ms) |
| `m1_smoke` | Initial Milestone M1 end-to-end smoke test | 60.5 ms | PASS (61.32 ms) | PASS (40.84 ms) | PASS (60.95 ms) |

## CLI Mode Smoke Checks

| Check | Description | Result | Time | Detail |
|---|---|:---:|---:|---|
| `cli_v8_profile_json` | CLI --profile=<file>.json emits valid Chrome DevTools V8 CPU profile JSON | PASS | 64.76 ms | valid JSON with 8 nodes (2139 bytes) |
| `cli_v8_profile_syscap` | CLI --profile=<file>.syscap emits real binary Sysprof capture (.syscap) | PASS | 68.93 ms | valid Sysprof capture (magic 0xFDCA975E, 9664 bytes) |
| `cli_v8_inspect_stdio` | CLI --inspect-stdio handles real CDP Runtime.evaluate (-> 42) & Debugger.enable | PASS | 44.84 ms | CDP Runtime.evaluate('21 * 2')==42 and Debugger.enable ok (3 msgs) |
| `cli_v8_repl` | CLI stdin REPL evaluates '21 * 2' -> '42' and exits cleanly on '.quit' | PASS | 38.83 ms | evaluated '21 * 2' -> 42 and exited cleanly on .quit |

**Overall Result**: **75/75** backend parity checks passed and **4/4** CLI smoke checks passed (**0** failures).
