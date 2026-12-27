# Real Upstream GNOME GJS 1.86.0 Jasmine Test Suite Report

Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** self-contained
GNOME GJS 1.86.0 test suites from `reference/gjs-1.86.0/installed-tests/js/` (excluding suites
that depend on meson-compiled `Regress`/`GIMarshallingTests`/`GjsTestTools` test typelibs or
compiled GResource bundles).

## Suite Results Matrix

| Upstream Suite | Mode | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---|---|---|---|---|
| `testself.js` | `legacy` | Jasmine harness, async/await, Intl, WeakRef, class static blocks | PASS (6/6, 55.76 ms) | PASS (6/6, 99.47 ms) | PASS (6/6, 52.33 ms) |
| `testGlobal.js` | `legacy` | globalThis, window, console, TextEncoder/Decoder, ARGV, print/log | PASS (10/10, 55.47 ms) | PASS (10/10, 97.46 ms) | PASS (10/10, 51.6 ms) |
| `testMainloop.js` | `legacy` | imports.mainloop timeout_add, idle_add, source_remove | PASS (8/8, 167.46 ms) | PASS (8/8, 208.81 ms) | PASS (8/8, 163.73 ms) |
| `testSignals.js` | `legacy` | imports.signals addSignalMethods, connect/connectAfter/disconnect/emit | PASS (42/42, 71.57 ms) | PASS (42/42, 118.84 ms) | PASS (42/42, 66.39 ms) |
| `testLang.js` | `legacy` | imports.lang bind, copyProperties, countProperties | PASS (9/9, 70.28 ms) | PASS (9/9, 115.21 ms) | PASS (9/9, 53.89 ms) |
| `testFormat.js` | `legacy` | imports.format String.prototype.format printf formatting | PASS (12/12, 60.87 ms) | PASS (12/12, 101.35 ms) | PASS (12/12, 53.13 ms) |
| `testGettext.js` | `legacy` | imports.gettext setlocale & LocaleCategory | PASS (1/1, 53.38 ms) | PASS (1/1, 108.99 ms) | PASS (1/1, 54.9 ms) |
| `testCairoModule.js` | `esm` | ESM import Cairo from 'cairo' and gi://cairo | PASS (3/3, 58.33 ms) | PASS (3/3, 103.75 ms) | PASS (3/3, 50.53 ms) |
| `testAsync.js` | `esm` | GLib idle/timeout source microtask ordering across 5 priorities | PASS (10/10, 59.91 ms) | PASS (10/10, 105.85 ms) | PASS (10/10, 69.19 ms) |
| `testTimers.js` | `esm` | setTimeout/clearTimeout/setInterval/clearInterval & nested microtasks | PASS (16/16, 2828.46 ms) | PASS (16/16, 2872.02 ms) | PASS (16/16, 2822.64 ms) |
| `testPromise.js` | `legacy` | Promise subclass, GLib.MainLoop & high-priority idle starvation | PASS (3/3, 60.34 ms) | PASS (3/3, 105.83 ms) | PASS (3/3, 52.52 ms) |
| `testGTypeClass.js` | `legacy` | GObject.Object.find_property, ParamSpec & GType marshalling | PASS (8/8, 55.47 ms) | PASS (8/8, 99.96 ms) | PASS (8/8, 52.63 ms) |
| `testConsole.js` | `esm` | WHATWG console API, string substitutions & structured log writer | PASS (68/68, 130.31 ms) | PASS (68/68, 168.03 ms) | PASS (68/68, 107.49 ms) |
| `testGLibLogWriter.js` | `esm` | GLib.log_structured & GLib.log_set_writer_func | PASS (4/4, 57.12 ms) | PASS (4/4, 99.71 ms) | PASS (4/4, 51.37 ms) |

## Aggregate Jasmine Spec Totals

| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate |
|---|---:|---:|---:|---:|---:|---:|
| System `/usr/bin/gjs` 1.86.0 (Oracle) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=v8` (Google V8 11.3) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=spidermonkey` (SpiderMonkey 140) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
