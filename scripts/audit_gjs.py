#!/usr/bin/env python3
"""Quantitative Phase 1 audit of upstream GNOME GJS 1.86.0 source tree + baseline /usr/bin/gjs benchmarks."""

import json
import os
import re
import statistics
import subprocess
import tempfile
import time
from collections import Counter, defaultdict
from pathlib import Path

GJS_SRC = Path("/mnt/sdc2/gjs-v8/reference/gjs-1.86.0")
OUT_JSON = Path("/mnt/sdc2/gjs-v8/docs/phase1-audit-data.json")

CPP_EXTS = {".cpp", ".h", ".c", ".hpp"}
JS_EXTS = {".js", ".mjs"}

PATTERNS = {
    "js_namespace_call": re.compile(r"\bJS::[A-Za-z0-9_]+"),
    "js_c_api_call": re.compile(r"\bJS_[A-Za-z0-9_]+"),
    "js_internal_call": re.compile(r"\bjs::[A-Za-z0-9_]+"),
    "JSContext": re.compile(r"\bJSContext\b"),
    "JSObject": re.compile(r"\bJSObject\b"),
    "JS_Value": re.compile(r"\bJS::Value\b"),
    "JS_Rooted": re.compile(r"\bJS::Rooted[A-Za-z0-9_<]*"),
    "JS_Heap": re.compile(r"\bJS::Heap\b"),
    "JS_PersistentRooted": re.compile(r"\bJS::PersistentRooted\b"),
    "JS_Handle": re.compile(r"\bJS::(?:Mutable)?Handle[A-Za-z0-9_<]*"),
    "JSClass": re.compile(r"\bJSClass(?:Ops)?\b"),
    "ToggleQueue": re.compile(r"\bToggleQueue\b"),
    "ObjectInstance": re.compile(r"\bObjectInstance\b"),
    "Promise": re.compile(r"\b(?:JS::)?[A-Za-z0-9_]*Promise[A-Za-z0-9_]*\b"),
    "Debugger": re.compile(r"\b(?:JS::)?[Dd]ebugger\b"),
    "Profiler": re.compile(r"\b(?:GjsProfiler|JS::Profiling|profiler)\b"),
    "JSTracer": re.compile(r"\bJSTracer\b"),
    "GjsMaybeOwned": re.compile(r"\bGjsMaybeOwned\b"),
}

JS_INCLUDE_RE = re.compile(r'#include\s*[<"](js[a-zA-Z0-9_/.-]*|mozilla/[a-zA-Z0-9_/.-]*)[>"]')


def audit_source_tree():
    dir_stats = defaultdict(lambda: {"cpp_files": 0, "cpp_loc": 0, "js_files": 0, "js_loc": 0})
    pattern_totals = Counter()
    pattern_by_dir = defaultdict(Counter)
    top_jsapi_symbols = Counter()
    top_js_c_symbols = Counter()
    header_includes = Counter()
    file_heatmap = []

    for root, dirs, files in os.walk(GJS_SRC):
        dirs[:] = [d for d in dirs if d != ".git"]
        rel_root = Path(root).relative_to(GJS_SRC)
        top_dir = rel_root.parts[0] if rel_root.parts else "."
        for fname in sorted(files):
            fpath = Path(root) / fname
            ext = fpath.suffix
            if ext not in CPP_EXTS and ext not in JS_EXTS:
                continue
            try:
                text = fpath.read_text(encoding="utf-8", errors="replace")
            except OSError:
                continue
            loc = text.count("\n") + (1 if text and not text.endswith("\n") else 0)
            if ext in CPP_EXTS:
                dir_stats[top_dir]["cpp_files"] += 1
                dir_stats[top_dir]["cpp_loc"] += loc
            else:
                dir_stats[top_dir]["js_files"] += 1
                dir_stats[top_dir]["js_loc"] += loc

            if ext in CPP_EXTS:
                file_counts = {}
                total_sm = 0
                for key, rx in PATTERNS.items():
                    matches = rx.findall(text)
                    c = len(matches)
                    if c:
                        pattern_totals[key] += c
                        pattern_by_dir[top_dir][key] += c
                        file_counts[key] = c
                        if key in ("js_namespace_call", "js_c_api_call", "js_internal_call"):
                            total_sm += c
                        if key == "js_namespace_call":
                            top_jsapi_symbols.update(matches)
                        elif key == "js_c_api_call":
                            top_js_c_symbols.update(matches)
                for inc in JS_INCLUDE_RE.findall(text):
                    header_includes[inc] += 1
                if total_sm > 0:
                    file_heatmap.append({
                        "file": str(fpath.relative_to(GJS_SRC)),
                        "loc": loc,
                        "total_jsapi_refs": total_sm,
                        "breakdown": file_counts,
                    })

    file_heatmap.sort(key=lambda x: x["total_jsapi_refs"], reverse=True)
    return {
        "dir_stats": dict(sorted(dir_stats.items())),
        "pattern_totals": dict(pattern_totals.most_common()),
        "pattern_by_dir": {k: dict(v) for k, v in sorted(pattern_by_dir.items())},
        "top_js_namespace_symbols": top_jsapi_symbols.most_common(35),
        "top_js_c_symbols": top_js_c_symbols.most_common(35),
        "top_spidermonkey_headers": header_includes.most_common(30),
        "top_coupled_files": file_heatmap[:30],
        "total_coupled_files": len(file_heatmap),
    }


def measure_cmd(cmd, runs=7):
    times_ms = []
    max_rss_kb = []
    for _ in range(runs):
        t0 = time.perf_counter()
        proc = subprocess.run(
            ["/usr/bin/time", "-f", "RSS:%M", *cmd],
            capture_output=True,
            text=True,
        )
        dt = (time.perf_counter() - t0) * 1000.0
        if proc.returncode != 0:
            raise RuntimeError(f"Command failed: {cmd}\nstderr={proc.stderr}")
        times_ms.append(dt)
        for line in proc.stderr.splitlines():
            if line.startswith("RSS:"):
                max_rss_kb.append(int(line.split(":", 1)[1].strip()))
    return {
        "median_ms": round(statistics.median(times_ms), 2),
        "min_ms": round(min(times_ms), 2),
        "max_ms": round(max(times_ms), 2),
        "median_rss_kb": int(statistics.median(max_rss_kb)) if max_rss_kb else None,
    }


def run_baseline_benchmarks():
    gjs_ver = subprocess.check_output(["gjs", "--version"], text=True).strip()
    js_ver = subprocess.check_output(["gjs", "--jsversion"], text=True).strip()
    results = {"gjs_version": gjs_ver, "js_version": js_ver}

    with tempfile.TemporaryDirectory(dir="/mnt/sdc2/gjs-v8") as td:
        td_path = Path(td)
        f_startup = td_path / "startup.mjs"
        f_startup.write_text("print('ok');\n")
        results["startup_esm"] = measure_cmd(["gjs", "-m", str(f_startup)], runs=7)

        f_gi = td_path / "gi_import.mjs"
        f_gi.write_text(
            "import GLib from 'gi://GLib';\n"
            "import GObject from 'gi://GObject';\n"
            "import Gio from 'gi://Gio';\n"
            "print(GLib.MAJOR_VERSION, GObject.Object.name, Gio.SimpleAction.name);\n"
        )
        results["gi_import_esm"] = measure_cmd(["gjs", "-m", str(f_gi)], runs=7)

        f_loop = td_path / "js_loop.mjs"
        f_loop.write_text(
            "const t0 = Date.now();\n"
            "let acc = 0;\n"
            "for (let i = 0; i < 2000000; i++) acc = (acc + (i * 3) ^ (i >>> 1)) | 0;\n"
            "const dt = Date.now() - t0;\n"
            "print(JSON.stringify({acc, dt_ms: dt}));\n"
        )
        proc = subprocess.run(["gjs", "-m", str(f_loop)], capture_output=True, text=True, check=True)
        results["js_compute_2m"] = json.loads(proc.stdout.strip())
        results["js_compute_2m_wall"] = measure_cmd(["gjs", "-m", str(f_loop)], runs=5)

        f_gi_calls = td_path / "gi_calls.mjs"
        f_gi_calls.write_text(
            "import GLib from 'gi://GLib';\n"
            "const t0 = GLib.get_monotonic_time();\n"
            "let s = 0;\n"
            "for (let i = 0; i < 10000; i++) s += GLib.get_monotonic_time() & 1;\n"
            "const dt_us = GLib.get_monotonic_time() - t0;\n"
            "print(JSON.stringify({calls: 10000, dt_ms: dt_us / 1000.0, s}));\n"
        )
        proc = subprocess.run(["gjs", "-m", str(f_gi_calls)], capture_output=True, text=True, check=True)
        results["gi_10k_calls"] = json.loads(proc.stdout.strip())

    return results


def main():
    data = {
        "source_audit": audit_source_tree(),
        "baseline_benchmarks": run_baseline_benchmarks(),
    }
    OUT_JSON.write_text(json.dumps(data, indent=2) + "\n")
    print(f"Wrote {OUT_JSON}")
    sa = data["source_audit"]
    print(f"Total coupled C/C++ files: {sa['total_coupled_files']}")
    print("Top patterns:", list(sa["pattern_totals"].items())[:10])
    print("Baseline benchmarks:", json.dumps(data["baseline_benchmarks"], indent=2))


if __name__ == "__main__":
    main()
