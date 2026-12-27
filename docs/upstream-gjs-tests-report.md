# Real Upstream GNOME GJS 1.86.0 Jasmine Test Suite Report

Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** self-contained
GNOME GJS 1.86.0 test suites from `reference/gjs-1.86.0/installed-tests/js/` (excluding suites
that depend on meson-compiled `Regress`/`GIMarshallingTests`/`GjsTestTools` test typelibs or
compiled GResource bundles).

## Suite Results Matrix

| Upstream Suite | Mode | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---|---|---|---|---|
| `testself.js` | `legacy` | Jasmine harness, async/await, Intl, WeakRef, class static blocks | PASS (6/6, 55.81 ms) | PASS (6/6, 99.91 ms) | PASS (6/6, 51.82 ms) |
| `testGlobal.js` | `legacy` | globalThis, window, console, TextEncoder/Decoder, ARGV, print/log | PASS (10/10, 54.98 ms) | PASS (10/10, 97.32 ms) | PASS (10/10, 51.98 ms) |
| `testMainloop.js` | `legacy` | imports.mainloop timeout_add, idle_add, source_remove | PASS (8/8, 167.61 ms) | PASS (8/8, 213.85 ms) | PASS (8/8, 163.45 ms) |
| `testSignals.js` | `legacy` | imports.signals addSignalMethods, connect/connectAfter/disconnect/emit | PASS (42/42, 69.58 ms) | PASS (42/42, 111.08 ms) | PASS (42/42, 65.07 ms) |
| `testLang.js` | `legacy` | imports.lang bind, copyProperties, countProperties | PASS (9/9, 58.23 ms) | PASS (9/9, 99.82 ms) | PASS (9/9, 53.65 ms) |
| `testFormat.js` | `legacy` | imports.format String.prototype.format printf formatting | PASS (12/12, 56.33 ms) | PASS (12/12, 97.97 ms) | PASS (12/12, 52.02 ms) |
| `testGettext.js` | `legacy` | imports.gettext setlocale & LocaleCategory | PASS (1/1, 52.59 ms) | PASS (1/1, 123.27 ms) | PASS (1/1, 51.69 ms) |
| `testCairoModule.js` | `esm` | ESM import Cairo from 'cairo' and gi://cairo | PASS (3/3, 61.79 ms) | PASS (3/3, 96.95 ms) | PASS (3/3, 49.51 ms) |
| `testAsync.js` | `esm` | GLib idle/timeout source microtask ordering across 5 priorities | PASS (10/10, 58.13 ms) | PASS (10/10, 99.76 ms) | PASS (10/10, 54.57 ms) |
| `testTimers.js` | `esm` | setTimeout/clearTimeout/setInterval/clearInterval & nested microtasks | PASS (16/16, 2828.15 ms) | PASS (16/16, 2871.95 ms) | PASS (16/16, 2821.91 ms) |
| `testPromise.js` | `legacy` | Promise subclass, GLib.MainLoop & high-priority idle starvation | PASS (3/3, 55.87 ms) | PASS (3/3, 103.01 ms) | PASS (3/3, 62.96 ms) |
| `testGTypeClass.js` | `legacy` | GObject.Object.find_property, ParamSpec & GType marshalling | PASS (8/8, 70.77 ms) | PASS (8/8, 118.52 ms) | PASS (8/8, 53.42 ms) |
| `testConsole.js` | `esm` | WHATWG console API, string substitutions & structured log writer | PASS (68/68, 132.5 ms) | PASS (68/68, 173.62 ms) | PASS (68/68, 111.04 ms) |
| `testGLibLogWriter.js` | `esm` | GLib.log_structured & GLib.log_set_writer_func | PASS (4/4, 58.77 ms) | PASS (4/4, 101.63 ms) | PASS (4/4, 51.94 ms) |

## Aggregate Jasmine Spec Totals

| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate |
|---|---:|---:|---:|---:|---:|---:|
| System `/usr/bin/gjs` 1.86.0 (Oracle) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=v8` (Google V8 11.3) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
| `gjs-v8 --engine=spidermonkey` (SpiderMonkey 140) | 14/14 | **200** | 200 | 0 | 0 | **100.0%** |
