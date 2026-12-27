# Real Upstream GNOME GJS 1.86.0 Jasmine Test Suite Report

Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** self-contained
GNOME GJS 1.86.0 test suites from `reference/gjs-1.86.0/installed-tests/js/` (excluding suites
that depend on meson-compiled `Regress`/`GIMarshallingTests`/`GjsTestTools` test typelibs or
compiled GResource bundles).

## Suite Results Matrix

| Upstream Suite | Mode | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---|---|---|---|---|
| `testself.js` | `legacy` | Jasmine harness, async/await, Intl, WeakRef, class static blocks | PASS (6/6, 55.46 ms) | PASS (6/6, 108.87 ms) | PASS (6/6, 66.58 ms) |
| `testGlobal.js` | `legacy` | globalThis, window, console, TextEncoder/Decoder, ARGV, print/log | PASS (10/10, 55.82 ms) | PASS (10/10, 106.8 ms) | PASS (10/10, 66.92 ms) |
| `testMainloop.js` | `legacy` | imports.mainloop timeout_add, idle_add, source_remove | PASS (8/8, 168.36 ms) | PASS (8/8, 220.75 ms) | PASS (8/8, 177.93 ms) |
| `testSignals.js` | `legacy` | imports.signals addSignalMethods, connect/connectAfter/disconnect/emit | PASS (42/42, 71.07 ms) | PASS (42/42, 123.41 ms) | PASS (42/42, 79.49 ms) |
| `testLang.js` | `legacy` | imports.lang bind, copyProperties, countProperties | PASS (9/9, 58.93 ms) | PASS (9/9, 110.7 ms) | PASS (9/9, 68.21 ms) |
| `testFormat.js` | `legacy` | imports.format String.prototype.format printf formatting | PASS (12/12, 58.74 ms) | PASS (12/12, 117.17 ms) | PASS (12/12, 71.73 ms) |
| `testGettext.js` | `legacy` | imports.gettext setlocale & LocaleCategory | PASS (1/1, 57.29 ms) | PASS (1/1, 105.85 ms) | PASS (1/1, 63.35 ms) |
| `testCairoModule.js` | `esm` | ESM import Cairo from 'cairo' and gi://cairo | PASS (3/3, 54.77 ms) | PASS (3/3, 104.48 ms) | PASS (3/3, 66.29 ms) |
| `testAsync.js` | `esm` | GLib idle/timeout source microtask ordering across 5 priorities | PASS (10/10, 56.11 ms) | PASS (10/10, 111.03 ms) | PASS (10/10, 70.67 ms) |
| `testTimers.js` | `esm` | setTimeout/clearTimeout/setInterval/clearInterval & nested microtasks | PASS (16/16, 2828.39 ms) | PASS (16/16, 2882.2 ms) | PASS (16/16, 2836.11 ms) |
| `testPromise.js` | `legacy` | Promise subclass, GLib.MainLoop & high-priority idle starvation | PASS (3/3, 54.95 ms) | PASS (3/3, 111.36 ms) | PASS (3/3, 68.62 ms) |
| `testGTypeClass.js` | `legacy` | GObject.Object.find_property, ParamSpec & GType marshalling | PASS (8/8, 55.17 ms) | PASS (8/8, 112.32 ms) | PASS (8/8, 74.09 ms) |
| `testConsole.js` | `esm` | WHATWG console API, string substitutions & structured log writer | PASS (68/68, 130.5 ms) | PASS (68/68, 177.34 ms) | PASS (68/68, 119.66 ms) |
| `testGLibLogWriter.js` | `esm` | GLib.log_structured & GLib.log_set_writer_func | PASS (4/4, 57.29 ms) | PASS (4/4, 107.81 ms) | PASS (4/4, 66.75 ms) |

## Aggregate Jasmine Spec Totals

| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate |
|---|---:|---:|---:|---:|---:|---:|
| System `/usr/bin/gjs` 1.86.0 (Oracle) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=v8` (Google V8 11.3) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=spidermonkey` (SpiderMonkey 140) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
