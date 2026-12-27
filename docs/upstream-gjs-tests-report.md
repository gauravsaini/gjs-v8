# Real Upstream GNOME GJS 1.86.0 Jasmine Test Suite Report

Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** self-contained
GNOME GJS 1.86.0 test suites from `reference/gjs-1.86.0/installed-tests/js/` (excluding suites
that depend on meson-compiled `Regress`/`GIMarshallingTests`/`GjsTestTools` test typelibs or
compiled GResource bundles).

## Suite Results Matrix

| Upstream Suite | Mode | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---|---|---|---|---|
| `testself.js` | `legacy` | Jasmine harness, async/await, Intl, WeakRef, class static blocks | PASS (6/6, 55.3 ms) | PASS (6/6, 98.37 ms) | PASS (6/6, 50.38 ms) |
| `testGlobal.js` | `legacy` | globalThis, window, console, TextEncoder/Decoder, ARGV, print/log | PASS (10/10, 54.59 ms) | PASS (10/10, 95.44 ms) | PASS (10/10, 49.11 ms) |
| `testMainloop.js` | `legacy` | imports.mainloop timeout_add, idle_add, source_remove | PASS (8/8, 166.42 ms) | PASS (8/8, 206.8 ms) | PASS (8/8, 164.59 ms) |
| `testSignals.js` | `legacy` | imports.signals addSignalMethods, connect/connectAfter/disconnect/emit | PASS (42/42, 70.84 ms) | PASS (42/42, 110.32 ms) | PASS (42/42, 62.68 ms) |
| `testLang.js` | `legacy` | imports.lang bind, copyProperties, countProperties | PASS (9/9, 56.53 ms) | PASS (9/9, 98.27 ms) | PASS (9/9, 52.27 ms) |
| `testFormat.js` | `legacy` | imports.format String.prototype.format printf formatting | PASS (12/12, 56.5 ms) | PASS (12/12, 97.84 ms) | PASS (12/12, 50.48 ms) |
| `testGettext.js` | `legacy` | imports.gettext setlocale & LocaleCategory | PASS (1/1, 52.67 ms) | PASS (1/1, 91.74 ms) | PASS (1/1, 45.36 ms) |
| `testCairoModule.js` | `esm` | ESM import Cairo from 'cairo' and gi://cairo | PASS (3/3, 56.85 ms) | PASS (3/3, 93.28 ms) | PASS (3/3, 47.81 ms) |
| `testAsync.js` | `esm` | GLib idle/timeout source microtask ordering across 5 priorities | PASS (10/10, 57.85 ms) | PASS (10/10, 97.11 ms) | PASS (10/10, 51.46 ms) |
| `testTimers.js` | `esm` | setTimeout/clearTimeout/setInterval/clearInterval & nested microtasks | PASS (16/16, 2826.3 ms) | PASS (16/16, 2868.28 ms) | PASS (16/16, 2825.64 ms) |
| `testPromise.js` | `legacy` | Promise subclass, GLib.MainLoop & high-priority idle starvation | PASS (3/3, 57.26 ms) | FAIL (0 specs, 1 fail) | FAIL (0 specs, 1 fail) |
| `testGTypeClass.js` | `legacy` | GObject.Object.find_property, ParamSpec & GType marshalling | PASS (8/8, 56.26 ms) | FAIL (8 specs, 8 fail) | FAIL (8 specs, 8 fail) |
| `testConsole.js` | `esm` | WHATWG console API, string substitutions & structured log writer | PASS (68/68, 136.99 ms) | LOAD_ERR (`Error: Module not found: console`) | LOAD_ERR (`Error: Module not found: console`) |
| `testGLibLogWriter.js` | `esm` | GLib.log_structured & GLib.log_set_writer_func | PASS (4/4, 58.06 ms) | FAIL (4 specs, 5 fail) | FAIL (4 specs, 5 fail) |

## Aggregate Jasmine Spec Totals

| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate |
|---|---:|---:|---:|---:|---:|---:|
| System `/usr/bin/gjs` 1.86.0 (Oracle) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=v8` (Google V8 11.3) | 10/14 | **117** | 129 | 15 | 0 | **90.7%** |
| `gjs-v8 --engine=spidermonkey` (SpiderMonkey 140) | 10/14 | **117** | 129 | 15 | 0 | **90.7%** |

## Remaining Upstream Gap Diagnostics (V8)

- `testPromise.js` (`v8`: CRASH/ERR): GLib:ERROR:testPromise.js:0:warnsIfRejected: Did not see expected message Gjs-WARNING **: Unhandled promise rejection.*
- `testGTypeClass.js` (`v8`: FAIL): Looking up param specs works: TypeError: Cannot read properties of undefined (reading 'call') | TypeError: Right-hand side of 'instanceof' is not callable
- `testConsole.js` (`v8`: LOAD_ERR): Error: Module not found: console
- `testGLibLogWriter.js` (`v8`: FAIL): GLib Structured logging handler writes a message: TypeError: GLib.log_structured is not a function
