# Real Upstream GNOME GJS 1.86.0 Jasmine Test Suite Report

Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** self-contained
GNOME GJS 1.86.0 test suites from `reference/gjs-1.86.0/installed-tests/js/` (excluding suites
that depend on meson-compiled `Regress`/`GIMarshallingTests`/`GjsTestTools` test typelibs or
compiled GResource bundles).

## Suite Results Matrix

| Upstream Suite | Mode | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---|---|---|---|---|
| `testself.js` | `legacy` | Jasmine harness, async/await, Intl, WeakRef, class static blocks | PASS (6/6, 55.25 ms) | PASS (6/6, 98.02 ms) | PASS (6/6, 51.78 ms) |
| `testGlobal.js` | `legacy` | globalThis, window, console, TextEncoder/Decoder, ARGV, print/log | PASS (10/10, 54.99 ms) | PASS (10/10, 97.51 ms) | PASS (10/10, 51.93 ms) |
| `testMainloop.js` | `legacy` | imports.mainloop timeout_add, idle_add, source_remove | PASS (8/8, 166.28 ms) | PASS (8/8, 221.44 ms) | PASS (8/8, 166.0 ms) |
| `testSignals.js` | `legacy` | imports.signals addSignalMethods, connect/connectAfter/disconnect/emit | PASS (42/42, 74.1 ms) | PASS (42/42, 140.56 ms) | PASS (42/42, 93.98 ms) |
| `testLang.js` | `legacy` | imports.lang bind, copyProperties, countProperties | PASS (9/9, 63.38 ms) | PASS (9/9, 109.64 ms) | PASS (9/9, 53.72 ms) |
| `testFormat.js` | `legacy` | imports.format String.prototype.format printf formatting | PASS (12/12, 57.84 ms) | PASS (12/12, 100.64 ms) | PASS (12/12, 57.6 ms) |
| `testGettext.js` | `legacy` | imports.gettext setlocale & LocaleCategory | PASS (1/1, 56.47 ms) | PASS (1/1, 97.95 ms) | PASS (1/1, 48.29 ms) |
| `testCairoModule.js` | `esm` | ESM import Cairo from 'cairo' and gi://cairo | PASS (3/3, 53.93 ms) | PASS (3/3, 99.27 ms) | PASS (3/3, 51.41 ms) |
| `testAsync.js` | `esm` | GLib idle/timeout source microtask ordering across 5 priorities | PASS (10/10, 58.02 ms) | PASS (10/10, 105.92 ms) | PASS (10/10, 55.15 ms) |
| `testTimers.js` | `esm` | setTimeout/clearTimeout/setInterval/clearInterval & nested microtasks | PASS (16/16, 2827.35 ms) | PASS (16/16, 2872.6 ms) | PASS (16/16, 2824.94 ms) |
| `testPromise.js` | `legacy` | Promise subclass, GLib.MainLoop & high-priority idle starvation | PASS (3/3, 54.27 ms) | PASS (3/3, 97.4 ms) | PASS (3/3, 51.36 ms) |
| `testGTypeClass.js` | `legacy` | GObject.Object.find_property, ParamSpec & GType marshalling | PASS (8/8, 56.74 ms) | PASS (8/8, 101.47 ms) | PASS (8/8, 53.3 ms) |
| `testConsole.js` | `esm` | WHATWG console API, string substitutions & structured log writer | PASS (68/68, 129.03 ms) | PASS (68/68, 170.56 ms) | PASS (68/68, 109.9 ms) |
| `testGLibLogWriter.js` | `esm` | GLib.log_structured & GLib.log_set_writer_func | PASS (4/4, 57.3 ms) | PASS (4/4, 98.27 ms) | PASS (4/4, 51.08 ms) |

## Aggregate Jasmine Spec Totals

| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate |
|---|---:|---:|---:|---:|---:|---:|
| System `/usr/bin/gjs` 1.86.0 (Oracle) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=v8` (Google V8 11.3) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=spidermonkey` (SpiderMonkey 140) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
