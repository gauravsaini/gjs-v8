# Upstream GNOME GJS 1.86.0 GI/GObject Jasmine Test Suite Report

Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** GNOME GJS 1.86.0
GI/GObject test suites from `reference/gjs-1.86.0/installed-tests/js/` against freshly built
`Regress-1.0`, `RegressUnix-1.0`, `GIMarshallingTests-1.0`, `WarnLib-1.0`, `Utility-1.0`, and
`GjsTestTools-1.0` typelibs in `build/gi-tests/` (`bash scripts/build_gi_test_typelibs.sh`).

## Suite Results Matrix

| Upstream Suite | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---|---|---|---|
| `testWarnLib.js` | WarnLib interface vfunc overrides, unpaired GError.matches, numeric enums | PASS (3/3, 97.98 ms) | PASS (3/3, 201.0 ms) | PASS (3/3, 107.73 ms) |
| `testParamSpec.js` | GObject.ParamSpec constructors, metadata, flags & default values | PASS (29/29, 125.31 ms) | PASS (29/29, 218.76 ms) | PASS (29/29, 109.25 ms) |
| `testGObjectValue.js` | GObject.Value init/get/set across signed/unsigned/float/string/object/boxed/enum | PASS (183/197, 14 pend, 196.23 ms) | PASS (183/197, 14 pend, 288.62 ms) | PASS (183/197, 14 pend, 157.46 ms) |
| `testExceptions.js` | GError domain/code matching, JS property/callback exceptions & GLog | PASS (31/32, 1 pend, 139.54 ms) | PASS (31/32, 1 pend, 219.47 ms) | PASS (31/32, 1 pend, 142.51 ms) |
| `testGLib.js` | GLib.Variant construction/unpacking, Bytes, strings & GLib helpers | PASS (55/56, 1 pend, 147.23 ms) | PASS (52/56, 4 pend, 228.96 ms) | PASS (52/56, 4 pend, 122.63 ms) |
| `testGio.js` | Gio.ListStore, Gio.File, Gio.ActionMap, Gio.Settings & GIO overrides | PASS (46/46, 166.36 ms) | PASS (46/46, 312.96 ms) | PASS (46/46, 178.11 ms) |
| `testIntrospection.js` | GI introspection edge cases, GDestroyNotify, unsafe int64 & struct fields | PASS (16/21, 5 pend, 308.03 ms) | PARTIAL (7/21, 6 fail) | PARTIAL (7/21, 6 fail) |
| `testGObjectInterface.js` | GObject.Interface registration, prerequisites, properties & signals | PASS (37/37, 132.7 ms) | PARTIAL (33/37, 4 fail) | PARTIAL (33/37, 4 fail) |
| `testGObjectClass.js` | GObject.registerClass properties, signals, vfuncs, inheritance & super | PARTIAL (128/132, 2 fail) | PARTIAL (74/132, 56 fail) | PARTIAL (74/132, 56 fail) |
| `testGObjectDestructionAccess.js` | GObject toggle refs, disposal & destroyed-object access guards | PASS (53/54, 1 pend, 1957.3 ms) | PARTIAL (48/54, 5 fail) | PARTIAL (48/54, 5 fail) |
| `testRegress.js` | GI Regress-1.0 marshalling: scalars, structs, callbacks, vfuncs, GList/GHashTable | PARTIAL (327/381, 13 fail) | PARTIAL (248/381, 92 fail) | PARTIAL (248/381, 92 fail) |
| `testGIMarshalling.js` | GIMarshallingTests-1.0: in/out/inout, arrays, boxed, GValue, GError, overrides | PARTIAL (720/802, 12 fail) | PARTIAL (659/802, 77 fail) | PARTIAL (659/802, 77 fail) |

## Aggregate Jasmine Spec Totals

| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate (of executed) |
|---|---:|---:|---:|---:|---:|---:|
| System `/usr/bin/gjs` 1.86.0 (Oracle) | 9/12 | **1628** | 1790 | 27 | 135 | **90.9%** |
| `gjs-v8 --engine=v8` (Google V8 11.3) | 6/12 | **1413** | 1790 | 240 | 137 | **78.9%** |
| `gjs-v8 --engine=spidermonkey` (SpiderMonkey 140) | 6/12 | **1413** | 1790 | 240 | 137 | **78.9%** |

## Remaining Upstream Gap Diagnostics (V8)

- `testIntrospection.js` (`v8`: PARTIAL): GLib.DestroyNotify parameter throws when encountering a GDestroyNotify not associated with a callback: Expected function to throw an exception with a message matching /destroy/, bu
- `testGObjectInterface.js` (`v8`: PARTIAL): GObject interface has a toString() defintion: Expected '[object instance wrapper GIName:GObject.Object jsobj@0x10000100190000c8 native@0x5e5e73eafcb0]' to match /\[object instance 
- `testGObjectClass.js` (`v8`: PARTIAL): GObject class with decorator throws an error when not used with a GObject-derived class: Expected function to throw an exception.
- `testGObjectDestructionAccess.js` (`v8`: PARTIAL): Disposed or finalized GObject is marked as disposed when it is a manually disposed property garbage collected: TypeError: gicon.run_dispose is not a function
- `testRegress.js` (`v8`: PARTIAL): Life, the Universe and Everything includes 8-bit integers: Expected function to throw an exception. | Expected function to throw an exception.
- `testGIMarshalling.js` (`v8`: PARTIAL): In-out array in the style of gtk_init() marshals null: Expected null to equal [  ].
