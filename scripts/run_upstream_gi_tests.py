#!/usr/bin/env python3
"""Real Upstream GNOME GJS 1.86.0 GI/GObject Jasmine Test Suite Runner.

Loads UNMODIFIED upstream `jasmine.js` and UNMODIFIED upstream GNOME GJS 1.86.0
GI/GObject test suites from `reference/gjs-1.86.0/installed-tests/js/` with
`GI_TYPELIB_PATH=build/gi-tests` and `LD_LIBRARY_PATH=build/gi-tests`, executing
them against:
  1. System `/usr/bin/gjs` 1.86.0 (oracle)
  2. `gjs-v8 --engine=v8` (Google V8)
  3. `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140)

Parses exact Jasmine spec counts (`X specs, Y failures, Z pending`) and writes
`docs/upstream-gi-tests-report.md`.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GI_TESTS_DIR = ROOT / "build/gi-tests"

UPSTREAM_CANDIDATES = [
    ROOT / "reference/gjs-1.86.0/installed-tests/js",
    Path("/mnt/sdc2/gjs-v8/reference/gjs-1.86.0/installed-tests/js"),
]
UPSTREAM_DIR = next((p for p in UPSTREAM_CANDIDATES if (p / "jasmine.js").exists()), None)

GJS_V8 = ROOT / "target/release/gjs-v8"
if not GJS_V8.exists():
    GJS_V8 = ROOT / "target/debug/gjs-v8"

# Unmodified upstream GNOME GJS 1.86.0 GI/GObject Jasmine suites
# (id, filename, mode, needs_xvfb, description)
UPSTREAM_GI_TESTS = [
    ("testWarnLib", "testWarnLib.js", "legacy", False, "WarnLib interface vfunc overrides, unpaired GError.matches, numeric enums"),
    ("testParamSpec", "testParamSpec.js", "legacy", False, "GObject.ParamSpec constructors, metadata, flags & default values"),
    ("testGObjectValue", "testGObjectValue.js", "legacy", False, "GObject.Value init/get/set across signed/unsigned/float/string/object/boxed/enum"),
    ("testExceptions", "testExceptions.js", "legacy", False, "GError domain/code matching, JS property/callback exceptions & GLog"),
    ("testGLib", "testGLib.js", "legacy", False, "GLib.Variant construction/unpacking, Bytes, strings & GLib helpers"),
    ("testGio", "testGio.js", "legacy", False, "Gio.ListStore, Gio.File, Gio.ActionMap, Gio.Settings & GIO overrides"),
    ("testIntrospection", "testIntrospection.js", "legacy", True, "GI introspection edge cases, GDestroyNotify, unsafe int64 & struct fields"),
    ("testGObjectInterface", "testGObjectInterface.js", "legacy", False, "GObject.Interface registration, prerequisites, properties & signals"),
    ("testGObjectClass", "testGObjectClass.js", "legacy", True, "GObject.registerClass properties, signals, vfuncs, inheritance & super"),
    ("testGObjectDestructionAccess", "testGObjectDestructionAccess.js", "legacy", True, "GObject toggle refs, disposal & destroyed-object access guards"),
    ("testRegress", "testRegress.js", "legacy", True, "GI Regress-1.0 marshalling: scalars, structs, callbacks, vfuncs, GList/GHashTable"),
    ("testGIMarshalling", "testGIMarshalling.js", "legacy", False, "GIMarshallingTests-1.0: in/out/inout, arrays, boxed, GValue, GError, overrides"),
]

HARNESS_TEMPLATE = r"""// Auto-generated Jasmine runner for unmodified upstream GNOME GJS 1.86.0 GI tests
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';

const JASMINE_PATH = __JASMINE_PATH__;
const TEST_PATH = __TEST_PATH__;
const TEST_MODE = __TEST_MODE__;
const GRESOURCE_PATH = __GRESOURCE_PATH__;

if (GRESOURCE_PATH) {
    try {
        const res = Gio.Resource.load(GRESOURCE_PATH);
        Gio.resources_register(res);
    } catch (_e) {
        // Optional resource bundle
    }
}
if (typeof imports !== 'undefined' && Array.isArray(imports.searchPath)) {
    imports.searchPath.unshift('resource:///org/gjs/jsunit/modules');
}

function readUtf8(path) {
    const file = Gio.File.new_for_path(path);
    const [, bytes] = file.load_contents(null);
    return new TextDecoder('utf-8').decode(bytes);
}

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
jasmine.DEFAULT_TIMEOUT_INTERVAL = 3000;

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
        for (const msg of failureMessages.slice(0, 15)) {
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
            (0, eval)(`${testSrc}\n//# sourceURL=file://${TEST_PATH}\n`);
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


def build_env():
    env = os.environ.copy()
    env.pop("WAYLAND_DISPLAY", None)
    env["GDK_BACKEND"] = "x11"
    env["GSK_RENDERER"] = "cairo"
    env["ADW_DISABLE_PORTAL"] = "1"
    gi_dir = str(GI_TESTS_DIR)
    env["GI_TYPELIB_PATH"] = f"{gi_dir}:{env['GI_TYPELIB_PATH']}" if env.get("GI_TYPELIB_PATH") else gi_dir
    env["LD_LIBRARY_PATH"] = f"{gi_dir}:{env['LD_LIBRARY_PATH']}" if env.get("LD_LIBRARY_PATH") else gi_dir
    env["GSETTINGS_SCHEMA_DIR"] = gi_dir
    env["G_FILENAME_ENCODING"] = "latin1"
    return env


def run_suite(base_cmd, test_path: Path, mode: str, needs_xvfb: bool, jasmine_path: Path,
              gresource_path: str, env: dict, timeout_s: int = 30):
    harness_src = (
        HARNESS_TEMPLATE
        .replace("__JASMINE_PATH__", json.dumps(str(jasmine_path)))
        .replace("__TEST_PATH__", json.dumps(str(test_path)))
        .replace("__TEST_MODE__", json.dumps(mode))
        .replace("__GRESOURCE_PATH__", json.dumps(gresource_path))
    )
    with tempfile.TemporaryDirectory(dir=str(ROOT)) as td:
        harness_file = Path(td) / "run_gi_jasmine_suite.mjs"
        harness_file.write_text(harness_src)
        prefix = ["xvfb-run", "-a"] if (needs_xvfb and shutil.which("xvfb-run")) else []
        cmd = [*prefix, *base_cmd, "-m", str(harness_file)]
        t0 = time.perf_counter()
        try:
            proc = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout_s, env=env)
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
        stderr_lines = [l for l in proc.stderr.strip().splitlines() if l.strip()]
        err = stderr_lines[-1] if stderr_lines else f"rc={proc.returncode}, no summary"
        return {
            "rc": proc.returncode,
            "specs": 0,
            "failures": 1,
            "pending": 0,
            "ms": dt_ms,
            "status": "CRASH/ERR",
            "error": err,
            "fail_details": fail_details,
        }

    if load_error:
        status = "LOAD_ERR"
    elif specs > 0 and failures == 0:
        status = "PASS"
    elif specs > 0 and (specs - failures - pending) > 0:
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
    passed = max(0, res["specs"] - res["failures"] - res["pending"])
    if res["status"] == "PASS":
        extra = f", {res['pending']} pend" if res["pending"] else ""
        return f"PASS ({passed}/{res['specs']}{extra}, {res['ms']} ms)"
    if res["status"] == "PARTIAL":
        return f"PARTIAL ({passed}/{res['specs']}, {res['failures']} fail)"
    if res["status"] == "LOAD_ERR":
        return f"LOAD_ERR (`{res['error'][:48]}`)"
    if res["status"] == "CRASH/ERR":
        return f"CRASH/ERR (`{res['error'][:48]}`)"
    if res["status"] == "TIMEOUT":
        return "TIMEOUT"
    return f"FAIL ({passed}/{res['specs']}, {res['failures']} fail)"


def main():
    parser = argparse.ArgumentParser(description="Run unmodified upstream GNOME GJS 1.86.0 GI/GObject Jasmine tests")
    parser.add_argument("--only-oracle", action="store_true", help="Only run against system /usr/bin/gjs")
    parser.add_argument("--only", help="Comma-separated suite IDs to run (e.g. testWarnLib,testParamSpec)")
    parser.add_argument("--no-report", action="store_true", help="Do not write docs/upstream-gi-tests-report.md")
    parser.add_argument("--show-failures", type=int, default=3, help="Number of failure lines to print per suite")
    args = parser.parse_args()

    if UPSTREAM_DIR is None:
        print("ERROR: Could not locate reference/gjs-1.86.0/installed-tests/js/jasmine.js", file=sys.stderr)
        return 1

    if not (GI_TESTS_DIR / "Regress-1.0.typelib").exists():
        print(f"ERROR: Missing {GI_TESTS_DIR}/Regress-1.0.typelib — run scripts/build_gi_test_typelibs.sh first", file=sys.stderr)
        return 1

    jasmine_path = UPSTREAM_DIR / "jasmine.js"
    gresource_file = GI_TESTS_DIR / "jsunit.gresource"
    gresource_path = str(gresource_file) if gresource_file.exists() else ""
    env = build_env()

    backends = [("system_gjs", ["/usr/bin/gjs"])]
    if not args.only_oracle:
        if not GJS_V8.exists():
            print(f"ERROR: Missing gjs-v8 binary at {GJS_V8}", file=sys.stderr)
            return 1
        backends.extend([
            ("v8", [str(GJS_V8), "--engine=v8"]),
            ("spidermonkey", [str(GJS_V8), "--engine=spidermonkey"]),
        ])

    only_set = set(args.only.split(",")) if args.only else None

    rows = []
    totals = {
        b: {"suites_pass": 0, "specs": 0, "passed": 0, "failures": 0, "pending": 0}
        for b, _ in backends
    }

    for tid, fname, mode, needs_xvfb, desc in UPSTREAM_GI_TESTS:
        if only_set and tid not in only_set:
            continue
        tpath = UPSTREAM_DIR / fname
        if not tpath.exists():
            print(f"WARN: Missing upstream test file {tpath}", file=sys.stderr)
            continue
        row = {"id": tid, "file": fname, "mode": mode, "description": desc, "runs": {}}
        for bname, bcmd in backends:
            res = run_suite(bcmd, tpath, mode, needs_xvfb, jasmine_path, gresource_path, env)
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
            f"{b}={row['runs'][b]['status']}({max(0, row['runs'][b]['specs']-row['runs'][b]['failures']-row['runs'][b]['pending'])}/{row['runs'][b]['specs']},{row['runs'][b]['failures']}f,{row['runs'][b]['ms']}ms)"
            for b, _ in backends
        )
        print(f"[{tid:28s}] {summary_line}", flush=True)
        for b, _ in backends:
            r = row["runs"][b]
            if r["error"]:
                print(f"    {b} error: {r['error']}")
            elif r["fail_details"] and args.show_failures > 0:
                for fd in r["fail_details"][:args.show_failures]:
                    print(f"    {b} fail: {fd[:160]}")

    print("\nTotals:")
    for b, _ in backends:
        t = totals[b]
        denom = max(1, t["specs"])
        pct = (t["passed"] / denom) * 100.0
        print(
            f"  {b:14s}: {t['suites_pass']}/{len(rows)} suites 100% PASS | "
            f"{t['passed']}/{t['specs']} specs passed ({pct:.1f}%, {t['failures']} failures, {t['pending']} pending)"
        )

    if not args.no_report and not args.only_oracle and not only_set:
        out_md = ROOT / "docs/upstream-gi-tests-report.md"
        lines = [
            "# Upstream GNOME GJS 1.86.0 GI/GObject Jasmine Test Suite Report",
            "",
            "Executes **unmodified** upstream `jasmine.js` (Jasmine 3.6.0) and **unmodified** GNOME GJS 1.86.0",
            "GI/GObject test suites from `reference/gjs-1.86.0/installed-tests/js/` against freshly built",
            "`Regress-1.0`, `RegressUnix-1.0`, `GIMarshallingTests-1.0`, `WarnLib-1.0`, `Utility-1.0`, and",
            "`GjsTestTools-1.0` typelibs in `build/gi-tests/` (`bash scripts/build_gi_test_typelibs.sh`).",
            "",
            "## Suite Results Matrix",
            "",
            "| Upstream Suite | Coverage | System GJS 1.86.0 (Oracle) | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |",
            "|---|---|---|---|---|",
        ]
        for row in rows:
            o = fmt_cell(row["runs"].get("system_gjs"))
            v = fmt_cell(row["runs"].get("v8"))
            s = fmt_cell(row["runs"].get("spidermonkey"))
            lines.append(
                f"| `{row['file']}` | {row['description']} | {o} | {v} | {s} |"
            )

        lines.extend([
            "",
            "## Aggregate Jasmine Spec Totals",
            "",
            "| Backend | Full Suites Passed | Specs Passed | Total Specs | Failures | Pending | Pass Rate (of executed) |",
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

        notes = []
        for row in rows:
            v = row["runs"].get("v8", {})
            if v.get("status") != "PASS":
                detail = v.get("error") or (v.get("fail_details")[0] if v.get("fail_details") else v.get("status"))
                notes.append(f"- `{row['file']}` (`v8`: {v.get('status')}): {detail[:180]}")
        if notes:
            lines.extend(["", "## Remaining Upstream Gap Diagnostics (V8)", ""] + notes)

        lines.append("")
        out_md.write_text("\n".join(lines))
        print(f"Wrote {out_md}")

    return 0


if __name__ == "__main__":
    sys.exit(main())
