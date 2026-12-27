# Real Upstream GNOME GJS 1.86.0 Jasmine Test Suite Report

Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** self-contained
GNOME GJS 1.86.0 test suites from `reference/gjs-1.86.0/installed-tests/js/` (excluding suites
that depend on meson-compiled `Regress`/`GIMarshallingTests`/`GjsTestTools` test typelibs or
compiled GResource bundles).

## Suite Results Matrix

| Upstream Suite | Mode | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---|---|---|---|---|
| `testself.js` | `legacy` | Jasmine harness, async/await, Intl, WeakRef, class static blocks | PASS (6/6, 210.54 ms) | PASS (6/6, 211.68 ms) | PASS (6/6, 128.08 ms) |
| `testGlobal.js` | `legacy` | globalThis, window, console, TextEncoder/Decoder, ARGV, print/log | PASS (10/10, 97.52 ms) | PASS (10/10, 188.83 ms) | PASS (10/10, 106.24 ms) |
| `testMainloop.js` | `legacy` | imports.mainloop timeout_add, idle_add, source_remove | PASS (8/8, 239.2 ms) | PASS (8/8, 333.91 ms) | PASS (8/8, 218.2 ms) |
| `testSignals.js` | `legacy` | imports.signals addSignalMethods, connect/connectAfter/disconnect/emit | PASS (42/42, 132.33 ms) | PASS (42/42, 218.36 ms) | PASS (42/42, 136.54 ms) |
| `testLang.js` | `legacy` | imports.lang bind, copyProperties, countProperties | PASS (9/9, 112.09 ms) | PASS (9/9, 202.19 ms) | PASS (9/9, 97.54 ms) |
| `testFormat.js` | `legacy` | imports.format String.prototype.format printf formatting | PASS (12/12, 98.87 ms) | PASS (12/12, 192.46 ms) | PASS (12/12, 101.62 ms) |
| `testGettext.js` | `legacy` | imports.gettext setlocale & LocaleCategory | PASS (1/1, 90.78 ms) | PASS (1/1, 219.9 ms) | PASS (1/1, 85.23 ms) |
| `testCairoModule.js` | `esm` | ESM import Cairo from 'cairo' and gi://cairo | PASS (3/3, 90.61 ms) | PASS (3/3, 175.08 ms) | PASS (3/3, 85.7 ms) |
| `testAsync.js` | `esm` | GLib idle/timeout source microtask ordering across 5 priorities | PASS (10/10, 112.27 ms) | PASS (10/10, 231.44 ms) | PASS (10/10, 114.9 ms) |
| `testTimers.js` | `esm` | setTimeout/clearTimeout/setInterval/clearInterval & nested microtasks | PASS (16/16, 2881.67 ms) | PASS (16/16, 2997.88 ms) | PASS (16/16, 2872.63 ms) |
| `testPromise.js` | `legacy` | Promise subclass, GLib.MainLoop & high-priority idle starvation | PASS (3/3, 95.65 ms) | PASS (3/3, 266.93 ms) | PASS (3/3, 95.8 ms) |
| `testGTypeClass.js` | `legacy` | GObject.Object.find_property, ParamSpec & GType marshalling | PASS (8/8, 100.9 ms) | PASS (8/8, 190.57 ms) | PASS (8/8, 100.54 ms) |
| `testConsole.js` | `esm` | WHATWG console API, string substitutions & structured log writer | PASS (68/68, 235.26 ms) | PASS (68/68, 310.46 ms) | PASS (68/68, 176.43 ms) |
| `testGLibLogWriter.js` | `esm` | GLib.log_structured & GLib.log_set_writer_func | PASS (4/4, 116.41 ms) | PASS (4/4, 195.1 ms) | PASS (4/4, 92.65 ms) |

## Aggregate Jasmine Spec Totals

| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate |
|---|---:|---:|---:|---:|---:|---:|
| System `/usr/bin/gjs` 1.86.0 (Oracle) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=v8` (Google V8 11.3) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=spidermonkey` (SpiderMonkey 140) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
