# Upstream GNOME GJS 1.86.0 GI/GObject Jasmine Test Suite Report

Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** GNOME GJS 1.86.0
GI/GObject test suites from `reference/gjs-1.86.0/installed-tests/js/` against freshly built
`Regress-1.0`, `RegressUnix-1.0`, `GIMarshallingTests-1.0`, `WarnLib-1.0`, `Utility-1.0`, and
`GjsTestTools-1.0` typelibs in `build/gi-tests/` (`bash scripts/build_gi_test_typelibs.sh`).

## Suite Results Matrix

| Upstream Suite | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---|---|---|---|
| `testWarnLib.js` | WarnLib interface vfunc overrides, unpaired GError.matches, numeric enums | PASS (3/3, 54.97 ms) | PASS (3/3, 111.3 ms) | PASS (3/3, 68.38 ms) |
| `testParamSpec.js` | GObject.ParamSpec constructors, metadata, flags & default values | PASS (29/29, 63.34 ms) | PASS (29/29, 114.64 ms) | PASS (29/29, 71.88 ms) |
| `testGObjectValue.js` | GObject.Value init/get/set across signed/unsigned/float/string/object/boxed/enum | PASS (183/197, 14 pend, 114.4 ms) | PASS (183/197, 14 pend, 154.34 ms) | PASS (183/197, 14 pend, 105.3 ms) |
| `testExceptions.js` | GError domain/code matching, JS property/callback exceptions & GLog | PASS (31/32, 1 pend, 64.0 ms) | PASS (31/32, 1 pend, 122.41 ms) | PASS (31/32, 1 pend, 97.04 ms) |
| `testGLib.js` | GLib.Variant construction/unpacking, Bytes, strings & GLib helpers | PASS (55/56, 1 pend, 81.43 ms) | PASS (55/56, 1 pend, 126.88 ms) | PASS (55/56, 1 pend, 85.05 ms) |
| `testGio.js` | Gio.ListStore, Gio.File, Gio.ActionMap, Gio.Settings & GIO overrides | PASS (46/46, 95.67 ms) | PASS (46/46, 177.09 ms) | PASS (46/46, 155.43 ms) |
| `testIntrospection.js` | GI introspection edge cases, GDestroyNotify, unsafe int64 & struct fields | PASS (16/21, 5 pend, 154.16 ms) | PASS (16/21, 5 pend, 277.24 ms) | PASS (16/21, 5 pend, 232.41 ms) |
| `testGObjectInterface.js` | GObject.Interface registration, prerequisites, properties & signals | PASS (37/37, 73.88 ms) | PASS (37/37, 130.39 ms) | PASS (37/37, 87.34 ms) |
| `testGObjectClass.js` | GObject.registerClass properties, signals, vfuncs, inheritance & super | PASS (130/132, 2 pend, 185.85 ms) | PASS (130/132, 2 pend, 298.75 ms) | PASS (130/132, 2 pend, 252.36 ms) |
| `testGObjectDestructionAccess.js` | GObject toggle refs, disposal & destroyed-object access guards | PASS (53/54, 1 pend, 1714.2 ms) | PASS (53/54, 1 pend, 2191.83 ms) | PASS (53/54, 1 pend, 1809.4 ms) |
| `testRegress.js` | GI Regress-1.0 marshalling: scalars, structs, callbacks, vfuncs, GList/GHashTable | PASS (340/381, 41 pend, 253.29 ms) | PASS (340/381, 41 pend, 333.26 ms) | PASS (340/381, 41 pend, 266.09 ms) |
| `testGIMarshalling.js` | GIMarshallingTests-1.0: in/out/inout, arrays, boxed, GValue, GError, overrides | PASS (732/802, 70 pend, 403.49 ms) | PASS (732/802, 70 pend, 358.02 ms) | PASS (732/802, 70 pend, 297.22 ms) |

## Aggregate Jasmine Spec Totals

| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate (of executed) |
|---|---:|---:|---:|---:|---:|---:|
| System `/usr/bin/gjs` 1.86.0 (Oracle) | 12/12 | **1655** | 1790 | 0 | 135 | **92.5%** |
| `gjs-v8 --engine=v8` (Google V8 11.3) | 12/12 | **1655** | 1790 | 0 | 135 | **92.5%** |
| `gjs-v8 --engine=spidermonkey` (SpiderMonkey 140) | 12/12 | **1655** | 1790 | 0 | 135 | **92.5%** |
