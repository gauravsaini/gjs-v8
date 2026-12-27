# Real Upstream GNOME GJS 1.86.0 Jasmine Test Suite Report

Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** self-contained
GNOME GJS 1.86.0 test suites from `reference/gjs-1.86.0/installed-tests/js/` (excluding suites
that depend on meson-compiled `Regress`/`GIMarshallingTests`/`GjsTestTools` test typelibs or
compiled GResource bundles).

## Suite Results Matrix

| Upstream Suite | Mode | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---|---|---|---|---|
| `testself.js` | `legacy` | Jasmine harness, async/await, Intl, WeakRef, class static blocks | PASS (6/6, 55.54 ms) | PASS (6/6, 95.68 ms) | PASS (6/6, 52.37 ms) |
| `testGlobal.js` | `legacy` | globalThis, window, console, TextEncoder/Decoder, ARGV, print/log | PASS (10/10, 64.36 ms) | PASS (10/10, 114.5 ms) | PASS (10/10, 52.55 ms) |
| `testMainloop.js` | `legacy` | imports.mainloop timeout_add, idle_add, source_remove | PASS (8/8, 168.97 ms) | PASS (8/8, 216.53 ms) | PASS (8/8, 161.39 ms) |
| `testSignals.js` | `legacy` | imports.signals addSignalMethods, connect/connectAfter/disconnect/emit | PASS (42/42, 73.16 ms) | PASS (42/42, 114.16 ms) | PASS (42/42, 68.46 ms) |
| `testLang.js` | `legacy` | imports.lang bind, copyProperties, countProperties | PASS (9/9, 62.9 ms) | PASS (9/9, 103.94 ms) | PASS (9/9, 51.73 ms) |
| `testFormat.js` | `legacy` | imports.format String.prototype.format printf formatting | PASS (12/12, 56.44 ms) | PASS (12/12, 99.71 ms) | PASS (12/12, 51.83 ms) |
| `testGettext.js` | `legacy` | imports.gettext setlocale & LocaleCategory | PASS (1/1, 52.07 ms) | PASS (1/1, 93.58 ms) | PASS (1/1, 45.78 ms) |
| `testCairoModule.js` | `esm` | ESM import Cairo from 'cairo' and gi://cairo | PASS (3/3, 54.63 ms) | PARTIAL (1/3, 2 fail) | PARTIAL (1/3, 2 fail) |
| `testAsync.js` | `esm` | GLib idle/timeout source microtask ordering across 5 priorities | PASS (10/10, 58.73 ms) | TIMEOUT | TIMEOUT |
| `testTimers.js` | `esm` | setTimeout/clearTimeout/setInterval/clearInterval & nested microtasks | PASS (16/16, 2826.87 ms) | PARTIAL (11/16, 5 fail) | PARTIAL (11/16, 5 fail) |
| `testPromise.js` | `legacy` | Promise subclass, GLib.MainLoop & high-priority idle starvation | PASS (3/3, 56.31 ms) | FAIL (0 specs, 1 fail) | FAIL (0 specs, 1 fail) |
| `testGTypeClass.js` | `legacy` | GObject.Object.find_property, ParamSpec & GType marshalling | PASS (8/8, 55.9 ms) | FAIL (8 specs, 8 fail) | FAIL (8 specs, 8 fail) |
| `testConsole.js` | `esm` | WHATWG console API, string substitutions & structured log writer | PASS (68/68, 130.97 ms) | LOAD_ERR (`Error: Module not found: console`) | LOAD_ERR (`Error: Module not found: console`) |
| `testGLibLogWriter.js` | `esm` | GLib.log_structured & GLib.log_set_writer_func | PASS (4/4, 64.69 ms) | FAIL (4 specs, 5 fail) | FAIL (4 specs, 5 fail) |

## Aggregate Jasmine Spec Totals

| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate |
|---|---:|---:|---:|---:|---:|---:|
| System `/usr/bin/gjs` 1.86.0 (Oracle) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=v8` (Google V8 11.3) | 7/14 | **100** | 119 | 23 | 0 | **84.0%** |
| `gjs-v8 --engine=spidermonkey` (SpiderMonkey 140) | 7/14 | **100** | 119 | 23 | 0 | **84.0%** |

## Remaining Upstream Gap Diagnostics (V8)

- `testCairoModule.js` (`v8`: PARTIAL): Cairo imported via GI has the same functionality as imports.cairo: TypeError: giCairo.ImageSurface is not a constructor
- `testAsync.js` (`v8`: TIMEOUT): timed out after 15s
- `testTimers.js` (`v8`: PARTIAL): Timers callback this: Expected undefined to be <global>. Tip: To check for deep equality, use .toEqual() instead of .toBe().
- `testPromise.js` (`v8`: CRASH/ERR): GLib:ERROR:testPromise.js:0:warnsIfRejected: Did not see expected message Gjs-WARNING **: Unhandled promise rejection.*
- `testGTypeClass.js` (`v8`: FAIL): Looking up param specs works: TypeError: Cannot read properties of undefined (reading 'call') | TypeError: Right-hand side of 'instanceof' is not callable
- `testConsole.js` (`v8`: LOAD_ERR): Error: Module not found: console
- `testGLibLogWriter.js` (`v8`: FAIL): GLib Structured logging handler writes a message: TypeError: GLib.log_structured is not a function
