#!/usr/bin/env python3
"""Real Upstream GNOME GJS 1.86.0 Jasmine Test Suite Runner.

Loads UNMODIFIED upstream `jasmine.js` and UNMODIFIED upstream GNOME GJS 1.86.0
test files from `reference/gjs-1.86.0/installed-tests/js/` (self-contained suites
that do not require meson-compiled Regress/GIMarshallingTests/GjsTestTools
typelibs or GResource bundles), executes them against:
  1. System `/usr/bin/gjs` 1.86.0 (oracle)
  2. `gjs-v8 --engine=v8` (Google V8)
  3. `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140)

Parses exact Jasmine spec counts (`X specs, Y failures, Z pending`) and writes
`docs/upstream-gjs-tests-report.md` (and optional JSON summary).
"""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# Locate upstream GNOME GJS 1.86.0 installed-tests/js directory (supports worktrees)
UPSTREAM_CANDIDATES = [
    ROOT / "reference/gjs-1.86.0/installed-tests/js",
    Path("/mnt/sdc2/gjs-v8/reference/gjs-1.86.0/installed-tests/js"),
]
UPSTREAM_DIR = next((p for p in UPSTREAM_CANDIDATES if (p / "jasmine.js").exists()), None)

GJS_V8 = ROOT / "target/release/gjs-v8"
if not GJS_V8.exists():
    GJS_V8 = ROOT / "target/debug/gjs-v8"

# Curated list of UNMODIFIED self-contained upstream GNOME GJS 1.86.0 Jasmine suites
# (name, filename, mode: "esm" | "legacy", category)
UPSTREAM_TESTS = [
    ("testself", "testself.js", "legacy", "Jasmine harness, async/await, Intl, WeakRef, class static blocks"),
    ("testGlobal", "testGlobal.js", "legacy", "globalThis, window, console, TextEncoder/Decoder, ARGV, print/log"),
    ("testMainloop", "testMainloop.js", "legacy", "imports.mainloop timeout_add, idle_add, source_remove"),
    ("testSignals", "testSignals.js", "legacy", "imports.signals addSignalMethods, connect/connectAfter/disconnect/emit"),
    ("testLang", "testLang.js", "legacy", "imports.lang bind, copyProperties, countProperties"),
    ("testFormat", "testFormat.js", "legacy", "imports.format String.prototype.format printf formatting"),
    ("testGettext", "testGettext.js", "legacy", "imports.gettext setlocale & LocaleCategory"),
    ("testCairoModule", "testCairoModule.js", "esm", "ESM import Cairo from 'cairo' and gi://cairo"),
    ("testAsync", "testAsync.js", "esm", "GLib idle/timeout source microtask ordering across 5 priorities"),
    ("testTimers", "testTimers.js", "esm", "setTimeout/clearTimeout/setInterval/clearInterval & nested microtasks"),
    ("testPromise", "testPromise.js", "legacy", "Promise subclass, GLib.MainLoop & high-priority idle starvation"),
    ("testGTypeClass", "testGTypeClass.js", "legacy", "GObject.Object.find_property, ParamSpec & GType marshalling"),
    ("testConsole", "testConsole.js", "esm", "WHATWG console API, string substitutions & structured log writer"),
    ("testGLibLogWriter", "testGLibLogWriter.js", "esm", "GLib.log_structured & GLib.log_set_writer_func"),
]

HARNESS_TEMPLATE = r"""// Auto-generated Jasmine runner for unmodified upstream GNOME GJS 1.86.0 tests
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';

const JASMINE_PATH = __JASMINE_PATH__;
const TEST_PATH = __TEST_PATH__;
const TEST_MODE = __TEST_MODE__;

function readUtf8(path) {
    const file = Gio.File.new_for_path(path);
    const [, bytes] = file.load_contents(null);
    return new TextDecoder('utf-8').decode(bytes);
}

// Load unmodified upstream jasmine.js with `this === globalThis`
const jasmineSrc = readUtf8(JASMINE_PATH);
const getJasmineRequireObj = new Function(
    jasmineSrc + '\nreturn getJasmineRequireObj;'
).call(globalThis);

const jasmineRequire = getJasmineRequireObj();
const jasmineCore = jasmineRequire.core(jasmineRequire);
const env = jasmineCore.getEnv();
env.configure({ random: false });

const jasmineInterface = jasmineRequire.interface(jasmineCore, env);
Object.assign(globalThis, jasmineInterface);
jasmine.DEFAULT_TIMEOUT_INTERVAL = 2000;

const loop = GLib.MainLoop.new(null, false);
let totalSpecs = 0;
let passedSpecs = 0;
let failedSpecs = 0;
let pendingSpecs = 0;
let suiteErrors = 0;
const failureMessages = [];

env.addReporter({
    specDone(result) {
        totalSpecs += 1;
        if (result.status === 'passed') {
            passedSpecs += 1;
        } else if (result.status === 'failed') {
            failedSpecs += 1;
            const msgs = (result.failedExpectations || []).map(f => f.message).join(' | ');
            failureMessages.push(`${result.fullName}: ${msgs}`);
        } else {
            pendingSpecs += 1;
        }
    },
    suiteDone(result) {
        if (result.failedExpectations && result.failedExpectations.length > 0) {
            suiteErrors += result.failedExpectations.length;
            for (const f of result.failedExpectations) {
                failureMessages.push(`[suite] ${result.fullName}: ${f.message}`);
            }
        }
    },
    jasmineDone() {
        const totalFailures = failedSpecs + suiteErrors;
        print(`JASMINE_SUMMARY: ${totalSpecs} specs, ${totalFailures} failures, ${pendingSpecs} pending`);
        for (const msg of failureMessages.slice(0, 10)) {
            print(`JASMINE_FAIL: ${msg}`);
        }
        loop.quit();
    },
});

function reportLoadError(e) {
    const detail = (e && e.message) ? `${e.name || 'Error'}: ${e.message}` : String(e);
    print(`JASMINE_LOAD_ERROR: ${detail}`);
    print(`JASMINE_SUMMARY: 0 specs, 1 failures, 0 pending`);
    loop.quit();
}

function startExecution() {
    try {
        env.execute();
    } catch (e) {
        print(`JASMINE_EXEC_ERROR: ${e}`);
        print(`JASMINE_SUMMARY: 0 specs, 1 failures, 0 pending`);
        loop.quit();
    }
}

GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
    if (TEST_MODE === 'esm') {
        import(`file://${TEST_PATH}`)
            .then(() => startExecution())
            .catch(e => reportLoadError(e));
    } else {
        try {
            const testSrc = readUtf8(TEST_PATH);
            (0, eval)(testSrc);
            startExecution();
        } catch (e) {
            reportLoadError(e);
        }
    }
    return GLib.SOURCE_REMOVE;
});

loop.run();
"""

SUMMARY_RE = re.compile(r"JASMINE_SUMMARY:\s*(\d+)\s+specs,\s*(\d+)\s+failures(?:,\s*(\d+)\s+pending)?")


def run_suite(base_cmd, test_path: Path, mode: str, jasmine_path: Path, timeout_s: int = 15):
    harness_src = (
        HARNESS_TEMPLATE
        .replace("__JASMINE_PATH__", json.dumps(str(jasmine_path)))
        .replace("__TEST_PATH__", json.dumps(str(test_path)))
        .replace("__TEST_MODE__", json.dumps(mode))
    )
    with tempfile.TemporaryDirectory(dir=str(ROOT)) as td:
        harness_file = Path(td) / "run_jasmine_suite.mjs"
        harness_file.write_text(harness_src)
        cmd = [*base_cmd, "-m", str(harness_file)]
        t0 = time.perf_counter()
        try:
            proc = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout_s)
            dt_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        except subprocess.TimeoutExpired:
            return {
                "rc": -1,
                "specs": 0,
                "failures": 1,
                "pending": 0,
                "ms": round(timeout_s * 1000.0, 2),
                "status": "TIMEOUT",
                "error": f"timed out after {timeout_s}s",
                "fail_details": [],
            }

    specs = 0
    failures = 0
    pending = 0
    found_summary = False
    fail_details = []
    load_error = None
    for line in proc.stdout.splitlines():
        m = SUMMARY_RE.search(line)
        if m:
            specs = int(m.group(1))
            failures = int(m.group(2))
            pending = int(m.group(3) or 0)
            found_summary = True
        elif line.startswith("JASMINE_FAIL:"):
            fail_details.append(line[len("JASMINE_FAIL:"):].strip())
        elif line.startswith("JASMINE_LOAD_ERROR:") or line.startswith("JASMINE_EXEC_ERROR:"):
            load_error = line.split(":", 1)[1].strip()

    if not found_summary:
        status = "CRASH/ERR"
        err = proc.stderr.strip().splitlines()[-1] if proc.stderr.strip() else f"rc={proc.returncode}, no summary"
        return {
            "rc": proc.returncode,
            "specs": 0,
            "failures": 1,
            "pending": 0,
            "ms": dt_ms,
            "status": status,
            "error": err,
            "fail_details": fail_details,
        }

    if load_error:
        status = "LOAD_ERR"
    elif specs > 0 and failures == 0:
        status = "PASS"
    elif specs > 0 and failures < specs:
        status = "PARTIAL"
    else:
        status = "FAIL"

    return {
        "rc": proc.returncode,
        "specs": specs,
        "failures": failures,
        "pending": pending,
        "ms": dt_ms,
        "status": status,
        "error": load_error or "",
        "fail_details": fail_details,
    }


def fmt_cell(res: dict) -> str:
    if res is None:
        return "—"
    if res["status"] == "PASS":
        passed = res["specs"] - res["failures"] - res["pending"]
        return f"PASS ({passed}/{res['specs']}, {res['ms']} ms)"
    if res["status"] == "PARTIAL":
        passed = max(0, res["specs"] - res["failures"] - res["pending"])
        return f"PARTIAL ({passed}/{res['specs']}, {res['failures']} fail)"
    if res["status"] == "LOAD_ERR":
        return f"LOAD_ERR (`{res['error'][:48]}`)"
    if res["status"] == "TIMEOUT":
        return "TIMEOUT"
    return f"FAIL ({res['specs']} specs, {res['failures']} fail)"


def main():
    parser = argparse.ArgumentParser(description="Run real unmodified upstream GNOME GJS 1.86.0 Jasmine tests")
    parser.add_argument("--only-oracle", action="store_true", help="Only run against system /usr/bin/gjs")
    parser.add_argument("--no-report", action="store_true", help="Do not write docs/upstream-gjs-tests-report.md")
    args = parser.parse_args()

    if UPSTREAM_DIR is None:
        print("ERROR: Could not locate reference/gjs-1.86.0/installed-tests/js/jasmine.js", file=sys.stderr)
        return 1

    jasmine_path = UPSTREAM_DIR / "jasmine.js"

    backends = [("system_gjs", ["/usr/bin/gjs"])]
    if not args.only_oracle:
        if not GJS_V8.exists():
            print(f"ERROR: Missing gjs-v8 binary at {GJS_V8}", file=sys.stderr)
            return 1
        backends.extend([
            ("v8", [str(GJS_V8), "--engine=v8"]),
            ("spidermonkey", [str(GJS_V8), "--engine=spidermonkey"]),
        ])

    rows = []
    totals = {
        b: {"suites_pass": 0, "specs": 0, "passed": 0, "failures": 0, "pending": 0}
        for b, _ in backends
    }

    for tid, fname, mode, desc in UPSTREAM_TESTS:
        tpath = UPSTREAM_DIR / fname
        if not tpath.exists():
            print(f"WARN: Missing upstream test file {tpath}", file=sys.stderr)
            continue
        row = {"id": tid, "file": fname, "mode": mode, "description": desc, "runs": {}}
        for bname, bcmd in backends:
            res = run_suite(bcmd, tpath, mode, jasmine_path)
            row["runs"][bname] = res
            t = totals[bname]
            t["specs"] += res["specs"]
            t["failures"] += res["failures"]
            t["pending"] += res["pending"]
            t["passed"] += max(0, res["specs"] - res["failures"] - res["pending"])
            if res["status"] == "PASS":
                t["suites_pass"] += 1
        rows.append(row)
        summary_line = " | ".join(
            f"{b}={row['runs'][b]['status']}({row['runs'][b]['specs']}s/{row['runs'][b]['failures']}f,{row['runs'][b]['ms']}ms)"
            for b, _ in backends
        )
        print(f"[{tid:18s}] {summary_line}")
        for b, _ in backends:
            r = row["runs"][b]
            if r["error"]:
                print(f"    {b} error: {r['error']}")
            elif r["fail_details"]:
                print(f"    {b} first fail: {r['fail_details'][0][:120]}")

    print("\nTotals:")
    for b, _ in backends:
        t = totals[b]
        print(
            f"  {b:14s}: {t['suites_pass']}/{len(rows)} suites 100% PASS | "
            f"{t['passed']}/{t['specs']} specs passed ({t['failures']} failures, {t['pending']} pending)"
        )

    if not args.no_report and not args.only_oracle:
        out_md = ROOT / "docs/upstream-gjs-tests-report.md"
        lines = [
            "# Real Upstream GNOME GJS 1.86.0 Jasmine Test Suite Report",
            "",
            "Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** self-contained",
            "GNOME GJS 1.86.0 test suites from `reference/gjs-1.86.0/installed-tests/js/` (excluding suites",
            "that depend on meson-compiled `Regress`/`GIMarshallingTests`/`GjsTestTools` test typelibs or",
            "compiled GResource bundles).",
            "",
            "## Suite Results Matrix",
            "",
            "| Upstream Suite | Mode | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |",
            "|---|---|---|---|---|---|",
        ]
        for row in rows:
            o = fmt_cell(row["runs"].get("system_gjs"))
            v = fmt_cell(row["runs"].get("v8"))
            s = fmt_cell(row["runs"].get("spidermonkey"))
            lines.append(
                f"| `{row['file']}` | `{row['mode']}` | {row['description']} | {o} | {v} | {s} |"
            )

        lines.extend([
            "",
            "## Aggregate Jasmine Spec Totals",
            "",
            "| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate |",
            "|---|---:|---:|---:|---:|---:|---:|",
        ])
        for b, label in [
            ("system_gjs", "System `/usr/bin/gjs` 1.86.0 (Oracle)"),
            ("v8", "`gjs-v8 --engine=v8` (Google V8 11.3)"),
            ("spidermonkey", "`gjs-v8 --engine=spidermonkey` (SpiderMonkey 140)"),
        ]:
            t = totals[b]
            denom = max(1, t["specs"])
            pct = (t["passed"] / denom) * 100.0
            lines.append(
                f"| {label} | {t['suites_pass']}/{len(rows)} | **{t['passed']}** | {t['specs']} | "
                f"{t['failures']} | {t['pending']} | **{pct:.1f}%** |"
            )

        # Document any non-passing suites clearly for engineering transparency
        notes = []
        for row in rows:
            v = row["runs"].get("v8", {})
            if v.get("status") != "PASS":
                detail = v.get("error") or (v.get("fail_details")[0] if v.get("fail_details") else v.get("status"))
                notes.append(f"- `{row['file']}` (`v8`: {v.get('status')}): {detail}")
        if notes:
            lines.extend(["", "## Remaining Upstream Gap Diagnostics (V8)", ""] + notes)

        lines.append("")
        out_md.write_text("\n".join(lines))
        print(f"Wrote {out_md}")

    # Exit non-zero only if the oracle itself fails to load/run
    oracle_failures = totals["system_gjs"]["failures"]
    return 1 if oracle_failures > 0 else 0


if __name__ == "__main__":
    sys.exit(main())
