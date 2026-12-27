# Upstream GNOME GJS 1.86.0 GI/GObject Jasmine Test Suite Report

Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** GNOME GJS 1.86.0
GI/GObject test suites from `reference/gjs-1.86.0/installed-tests/js/` against freshly built
`Regress-1.0`, `RegressUnix-1.0`, `GIMarshallingTests-1.0`, `WarnLib-1.0`, `Utility-1.0`, and
`GjsTestTools-1.0` typelibs in `build/gi-tests/` (`bash scripts/build_gi_test_typelibs.sh`).

## Suite Results Matrix

| Upstream Suite | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---|---|---|---|
| `testWarnLib.js` | WarnLib interface vfunc overrides, unpaired GError.matches, numeric enums | PASS (3/3, 54.15 ms) | PASS (3/3, 101.56 ms) | PASS (3/3, 55.05 ms) |
| `testParamSpec.js` | GObject.ParamSpec constructors, metadata, flags & default values | PASS (29/29, 67.97 ms) | PASS (29/29, 108.62 ms) | PASS (29/29, 56.99 ms) |
| `testGObjectValue.js` | GObject.Value init/get/set across signed/unsigned/float/string/object/boxed/enum | PASS (183/197, 14 pend, 112.42 ms) | PARTIAL (124/140, 8 fail) | PARTIAL (123/140, 9 fail) |
| `testExceptions.js` | GError domain/code matching, JS property/callback exceptions & GLog | PASS (31/32, 1 pend, 64.34 ms) | CRASH/ERR (`GLib:ERROR:testExceptions.js:0:testExceptionInPr`) | CRASH/ERR (`GLib:ERROR:testExceptions.js:0:testExceptionInPr`) |
| `testGLib.js` | GLib.Variant construction/unpacking, Bytes, strings & GLib helpers | PASS (55/56, 1 pend, 77.36 ms) | PARTIAL (37/56, 15 fail) | PARTIAL (37/56, 15 fail) |
| `testGio.js` | Gio.ListStore, Gio.File, Gio.ActionMap, Gio.Settings & GIO overrides | PASS (46/46, 96.67 ms) | PARTIAL (41/46, 5 fail) | PARTIAL (41/46, 5 fail) |
| `testIntrospection.js` | GI introspection edge cases, GDestroyNotify, unsafe int64 & struct fields | PASS (16/21, 5 pend, 158.77 ms) | CRASH/ERR (`Aborted (core dumped)`) | CRASH/ERR (`Aborted (core dumped)`) |
| `testGObjectInterface.js` | GObject.Interface registration, prerequisites, properties & signals | PASS (37/37, 74.4 ms) | PARTIAL (26/37, 11 fail) | PARTIAL (26/37, 11 fail) |
| `testGObjectClass.js` | GObject.registerClass properties, signals, vfuncs, inheritance & super | PARTIAL (128/132, 2 fail) | CRASH/ERR (`Trace/breakpoint trap (core dumped)`) | CRASH/ERR (`Aborted (core dumped)`) |
| `testGObjectDestructionAccess.js` | GObject toggle refs, disposal & destroyed-object access guards | PASS (53/54, 1 pend, 1722.26 ms) | CRASH/ERR (`Aborted (core dumped)`) | CRASH/ERR (`Aborted (core dumped)`) |
| `testRegress.js` | GI Regress-1.0 marshalling: scalars, structs, callbacks, vfuncs, GList/GHashTable | PARTIAL (327/381, 13 fail) | PARTIAL (237/381, 103 fail) | PARTIAL (237/381, 103 fail) |
| `testGIMarshalling.js` | GIMarshallingTests-1.0: in/out/inout, arrays, boxed, GValue, GError, overrides | PARTIAL (720/802, 12 fail) | CRASH/ERR (`ERROR:/usr/share/gobject-introspection-1.0/tests`) | CRASH/ERR (`rc=-11, no summary`) |

## Aggregate Jasmine Spec Totals

| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate (of executed) |
|---|---:|---:|---:|---:|---:|---:|
| System `/usr/bin/gjs` 1.86.0 (Oracle) | 9/12 | **1628** | 1790 | 27 | 135 | **90.9%** |
| `gjs-v8 --engine=v8` (Google V8 11.3) | 2/12 | **497** | 692 | 147 | 53 | **71.8%** |
| `gjs-v8 --engine=spidermonkey` (SpiderMonkey 140) | 2/12 | **496** | 692 | 148 | 53 | **71.7%** |

## Remaining Upstream Gap Diagnostics (V8)

- `testGObjectValue.js` (`v8`: PARTIAL): GObject value (GValue) initialized sets and gets param: Expected object not to have properties
- `testExceptions.js` (`v8`: CRASH/ERR): GLib:ERROR:testExceptions.js:0:testExceptionInPropertySetterFromConstructor: Did not see expected message Gjs-CRITICAL **: JS ERROR: Error: set*
- `testGLib.js` (`v8`: PARTIAL): GVariantDict lookup returns the unpacked variant: TypeError: variantDict.lookup is not a function
- `testGio.js` (`v8`: PARTIAL): Promisify function can guess the finish function: Expected function not to throw, but it threw Error: undefined has no method named read_async.
- `testIntrospection.js` (`v8`: CRASH/ERR): Aborted (core dumped)
- `testGObjectInterface.js` (`v8`: PARTIAL): GObject interface must be implemented by a class that implements all required interfaces: Expected function to throw an exception.
- `testGObjectClass.js` (`v8`: CRASH/ERR): Trace/breakpoint trap (core dumped)
- `testGObjectDestructionAccess.js` (`v8`: CRASH/ERR): Aborted (core dumped)
- `testRegress.js` (`v8`: PARTIAL): Life, the Universe and Everything includes 8-bit integers: Expected function to throw an exception. | Expected function to throw an exception.
- `testGIMarshalling.js` (`v8`: CRASH/ERR): ERROR:/usr/share/gobject-introspection-1.0/tests/gimarshallingtests.c:6061:gi_marshalling_tests_gclosure_in: assertion failed (g_value_get_int (&return_value) == 42): (0 == 42)
