#!/usr/bin/env python3
"""4-Way Head-to-Head Benchmark: System GJS 1.86 vs V8 11.3 vs V8 14.6 vs SpiderMonkey 140.

Compares both cold CLI micro-benchmarks and warmed steady-state benchmarks
(representing long-running GNOME Shell / GTK 4 applications) across:
  1. System `/usr/bin/gjs` 1.86.0 (SpiderMonkey 140.3)
  2. `gjs-v8 --engine=v8` on Ubuntu `libnode.so.115` (Google V8 11.3)
  3. `gjs-v8 --engine=v8` on Linuxbrew `libnode.so.147` (Google V8 14.6)
  4. `gjs-v8 --engine=spidermonkey` on Ubuntu `libmozjs-140` (SpiderMonkey 140.3)

Writes `docs/benchmarks/v8-11-vs-v8-14.md` in ASD-STE100 Simplified Technical English.
"""

import json
import os
import resource
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GJS_V8 = ROOT / "target/release/gjs-v8"
V8_11_DIR = ROOT / "build/adapters"
V8_14_DIR = ROOT / "build-v8-14/adapters"
BREW_LIBFFI = "/home/linuxbrew/.linuxbrew/lib/libffi.so.8"

COLD_BENCHMARKS = {
    "startup_esm": ("Cold ESM Startup (wall)", "print('OK');\n", "wall"),
    "gi_import_esm": (
        "ESM GI Import GLib+GObject+Gio (wall)",
        "import GLib from 'gi://GLib';\nimport GObject from 'gi://GObject';\nimport Gio from 'gi://Gio';\nprint(GLib.PRIORITY_DEFAULT + ':' + typeof Gio.SimpleAction + ':' + typeof GObject.Object);\n",
        "wall",
    ),
    "js_compute_5m": (
        "Cold JS 5M Integer Loop",
        """import GLib from 'gi://GLib';
const t0 = GLib.get_monotonic_time();
let acc = 0;
for (let i = 0; i < 5000000; i++) acc = (acc + ((i * 3) ^ (i >>> 1))) | 0;
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
print(JSON.stringify({ dt_ms, acc }));
""",
        "in_engine",
    ),
    "json_roundtrip_10k": (
        "Cold JSON Parse+Stringify x10,000",
        """import GLib from 'gi://GLib';
const payload = { id: 42, name: 'gnome-shell', items: [1, 2, 3, 4, 5], active: true };
const t0 = GLib.get_monotonic_time();
let len = 0;
for (let i = 0; i < 10000; i++) {
    const s = JSON.stringify(payload);
    const o = JSON.parse(s);
    len += o.items.length;
}
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
print(JSON.stringify({ dt_ms, len }));
""",
        "in_engine",
    ),
    "gi_fn_10k": (
        "Cold GI GLib.get_monotonic_time() x10,000",
        """import GLib from 'gi://GLib';
const t0 = GLib.get_monotonic_time();
let s = 0;
for (let i = 0; i < 10000; i++) s += GLib.get_monotonic_time() & 1;
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
print(JSON.stringify({ dt_ms, s }));
""",
        "in_engine",
    ),
    "gobject_prop_10k": (
        "Cold GObject Property Get+Set x10,000",
        """import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
const act = new Gio.SimpleAction({ name: 'bench', enabled: true });
const t0 = GLib.get_monotonic_time();
let c = 0;
for (let i = 0; i < 10000; i++) {
    act.enabled = (i & 1) === 0;
    if (act.enabled) c++;
}
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
print(JSON.stringify({ dt_ms, c }));
""",
        "in_engine",
    ),
    "gobject_signal_5k": (
        "Cold GObject Signal Emit x5,000",
        """import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
const act = new Gio.SimpleAction({ name: 'sig', enabled: true });
let hits = 0;
const hid = act.connect('activate', () => { hits++; });
const t0 = GLib.get_monotonic_time();
for (let i = 0; i < 5000; i++) act.activate(null);
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
act.disconnect(hid);
print(JSON.stringify({ dt_ms, hits }));
""",
        "in_engine",
    ),
    "event_loop_latency": (
        "GLib 5ms Timer Median Jitter (30 samples)",
        """import GLib from 'gi://GLib';
const loop = new GLib.MainLoop(null, false);
const targetMs = 5;
const deltas = [];
let n = 0;
let last = GLib.get_monotonic_time();
GLib.timeout_add(GLib.PRIORITY_DEFAULT, targetMs, () => {
    const now = GLib.get_monotonic_time();
    deltas.push(Math.abs(((now - last) / 1000.0) - targetMs));
    last = now;
    if (++n >= 30) { loop.quit(); return GLib.SOURCE_REMOVE; }
    return GLib.SOURCE_CONTINUE;
});
loop.run();
deltas.sort((a, b) => a - b);
const dt_ms = deltas[Math.floor(deltas.length / 2)];
print(JSON.stringify({ dt_ms }));
""",
        "in_engine",
    ),
}

WARMED_BENCHMARKS = {
    "int_loop_50m": (
        "Warmed JS 50M Integer Loop",
        """import GLib from 'gi://GLib';
function work() {
    let s = 0;
    for (let i = 0; i < 50000000; i++) s = (s + ((i * 3) ^ (i >>> 1))) | 0;
    return s;
}
work();
const t0 = GLib.get_monotonic_time();
const chk = work();
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
print(JSON.stringify({ dt_ms, chk }));
""",
    ),
    "obj_sort_100k": (
        "Warmed 100k Object Alloc + Sort",
        """import GLib from 'gi://GLib';
function work() {
    const arr = new Array(100000);
    for (let i = 0; i < 100000; i++) arr[i] = { id: i, score: ((i * 2654435761) >>> 0) % 100000 };
    arr.sort((a, b) => a.score - b.score);
    return arr[50000].score;
}
work();
const t0 = GLib.get_monotonic_time();
const chk = work();
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
print(JSON.stringify({ dt_ms, chk }));
""",
    ),
    "json_roundtrip_50k": (
        "Warmed JSON Parse+Stringify x50,000",
        """import GLib from 'gi://GLib';
const payload = { id: 42, name: 'gnome-shell', items: [1, 2, 3, 4, 5], active: true };
function work(n) {
    let len = 0;
    for (let i = 0; i < n; i++) {
        const o = JSON.parse(JSON.stringify(payload));
        len += o.items.length;
    }
    return len;
}
work(5000);
const t0 = GLib.get_monotonic_time();
const chk = work(50000);
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
print(JSON.stringify({ dt_ms, chk }));
""",
    ),
    "gi_fn_100k": (
        "Warmed GI GLib.get_monotonic_time() x100,000",
        """import GLib from 'gi://GLib';
function work(n) {
    let s = 0;
    for (let i = 0; i < n; i++) s += GLib.get_monotonic_time() & 1;
    return s;
}
work(20000);
const t0 = GLib.get_monotonic_time();
const chk = work(100000);
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
print(JSON.stringify({ dt_ms, chk }));
""",
    ),
    "gobject_prop_100k": (
        "Warmed GObject Property Get+Set x100,000",
        """import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
const act = new Gio.SimpleAction({ name: 'bench', enabled: true });
function work(n) {
    let c = 0;
    for (let i = 0; i < n; i++) {
        act.enabled = (i & 1) === 0;
        if (act.enabled) c++;
    }
    return c;
}
work(10000);
const t0 = GLib.get_monotonic_time();
const chk = work(100000);
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
print(JSON.stringify({ dt_ms, chk }));
""",
    ),
    "gobject_signal_50k": (
        "Warmed GObject Signal Emit x50,000",
        """import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
const act = new Gio.SimpleAction({ name: 'sig', enabled: true });
let hits = 0;
const hid = act.connect('activate', () => { hits++; });
function work(n) {
    for (let i = 0; i < n; i++) act.activate(null);
    return hits;
}
work(5000);
hits = 0;
const t0 = GLib.get_monotonic_time();
const chk = work(50000);
const dt_ms = (GLib.get_monotonic_time() - t0) / 1000.0;
act.disconnect(hid);
print(JSON.stringify({ dt_ms, chk }));
""",
    ),
}


def run_timed(cmd, script_path, extra_env=None, runs=5):
    env = os.environ.copy()
    if extra_env:
        env.update(extra_env)
    wall_ms = []
    in_ms = []
    rss_kb = []
    for _ in range(runs):
        t0 = time.perf_counter()
        p = subprocess.run(
            ["/usr/bin/time", "-f", "MAXRSS=%M", *cmd, "-m", str(script_path)],
            capture_output=True,
            text=True,
            env=env,
            timeout=60,
        )
        dt = (time.perf_counter() - t0) * 1000.0
        if p.returncode != 0:
            raise RuntimeError(f"Bench failed rc={p.returncode}: {cmd} {script_path}\n{p.stderr}")
        wall_ms.append(dt)
        for line in p.stderr.splitlines():
            if line.startswith("MAXRSS="):
                rss_kb.append(int(line.split("=", 1)[1]))
        out_line = p.stdout.strip().splitlines()[-1] if p.stdout.strip() else ""
        if out_line.startswith("{"):
            data = json.loads(out_line)
            if "dt_ms" in data:
                in_ms.append(float(data["dt_ms"]))
    return {
        "wall_median_ms": round(statistics.median(wall_ms), 2),
        "in_median_ms": round(statistics.median(in_ms), 2) if in_ms else None,
        "rss_median_kb": int(statistics.median(rss_kb)) if rss_kb else 0,
    }


def main():
    engines = [
        ("system_gjs", "System GJS 1.86 (SM 140)", ["/usr/bin/gjs"], {}),
        ("v8_11", "GJS-V8 V8 11.3 (`libnode.so.115`)", [str(GJS_V8), "--engine=v8"], {"GJS_ADAPTER_DIR": str(V8_11_DIR)}),
        (
            "v8_14",
            "GJS-V8 V8 14.6 (`libnode.so.147`)",
            [str(GJS_V8), "--engine=v8"],
            {"GJS_ADAPTER_DIR": str(V8_14_DIR), "LD_PRELOAD": BREW_LIBFFI},
        ),
        (
            "spidermonkey",
            "GJS-V8 SpiderMonkey 140",
            [str(GJS_V8), "--engine=spidermonkey"],
            {"GJS_ADAPTER_DIR": str(V8_11_DIR)},
        ),
    ]

    tmp = Path(tempfile.mkdtemp(prefix="gjs_v8_4way_"))
    try:
        cold_res = {}
        print("=== Running Cold Benchmarks (5 runs median) ===")
        for key, (label, code, mode) in COLD_BENCHMARKS.items():
            sp = tmp / f"cold_{key}.mjs"
            sp.write_text(code)
            cold_res[key] = {}
            parts = []
            for eid, _, cmd, env in engines:
                r = run_timed(cmd, sp, env, runs=5)
                cold_res[key][eid] = r
                val = r["wall_median_ms"] if mode == "wall" else r["in_median_ms"]
                parts.append(f"{eid}={val}ms({r['rss_median_kb']}KB)")
            print(f"  [{key:20s}] " + " | ".join(parts))

        warm_res = {}
        print("\n=== Running Warmed Steady-State Benchmarks (5 runs median) ===")
        for key, (label, code) in WARMED_BENCHMARKS.items():
            sp = tmp / f"warm_{key}.mjs"
            sp.write_text(code)
            warm_res[key] = {}
            parts = []
            for eid, _, cmd, env in engines:
                r = run_timed(cmd, sp, env, runs=5)
                warm_res[key][eid] = r
                parts.append(f"{eid}={r['in_median_ms']}ms")
            print(f"  [{key:20s}] " + " | ".join(parts))

        print("\n=== Running V8 14.6 Snapshot Comparison (15 runs) ===")
        sp_snap = tmp / "cold_startup_esm.mjs"
        snap_on = run_timed(
            [str(GJS_V8), "--engine=v8"],
            sp_snap,
            {"GJS_ADAPTER_DIR": str(V8_14_DIR), "LD_PRELOAD": BREW_LIBFFI},
            runs=15,
        )
        snap_off = run_timed(
            [str(GJS_V8), "--engine=v8"],
            sp_snap,
            {"GJS_ADAPTER_DIR": str(V8_14_DIR), "LD_PRELOAD": BREW_LIBFFI, "GJS_V8_NO_SNAPSHOT": "1"},
            runs=15,
        )
        print(f"  V8 14.6 snapshot ON : {snap_on['wall_median_ms']}ms (RSS {snap_on['rss_median_kb']} KB)")
        print(f"  V8 14.6 snapshot OFF: {snap_off['wall_median_ms']}ms (RSS {snap_off['rss_median_kb']} KB)")

        def speedup(base, cand):
            if not cand or cand <= 0:
                return "-"
            ratio = base / cand
            return f"{ratio:.2f}x"

        lines = [
            "# 4-Way Benchmark Report: System GJS 1.86 vs V8 11.3 vs V8 14.6 vs SpiderMonkey 140",
            "",
            "This report compares four JavaScript engines on Ubuntu 25.10 (`x86_64`).",
            "All runs use the same release binary `target/release/gjs-v8` with zero Rust or GI recompilation.",
            "Only the dynamically loaded `libgjs_adapter_v8.so` plugin changes between V8 11.3 and V8 14.6.",
            "",
            "## 1. Tested Engine Providers",
            "",
            "| Engine | Library | Version | V8 Internal Fields |",
            "|---|---|---|---|",
            "| System GJS 1.86 | `/usr/lib/x86_64-linux-gnu/libmozjs-140.so.0` | SpiderMonkey `140.3.0` | N/A |",
            "| GJS-V8 (`v8_11`) | Ubuntu `/usr/lib/x86_64-linux-gnu/libnode.so.115` | Google V8 `11.3.244.8-node.29` | O(1) 2-field slot + V8 Fast API |",
            "| GJS-V8 (`v8_14`) | Linuxbrew `/home/linuxbrew/.linuxbrew/opt/node/lib/libnode.so.147` | Google V8 `14.6.202.34-node.59` | O(1) 2-field slot (C++20, stripped Node headers) |",
            "| GJS-V8 (`spidermonkey`) | Ubuntu `/usr/lib/x86_64-linux-gnu/libmozjs-140.so.0` | SpiderMonkey `140.3.0` | Fixed JSClass reserved slots |",
            "",
            "## 2. Warmed Steady-State Benchmarks (Long-Running App / Shell Workload, 5-Run Median)",
            "",
            "| Benchmark | System GJS 1.86 | V8 11.3 | V8 14.6 | GJS-V8 SM 140 | V8 14.6 vs System GJS |",
            "|---|---:|---:|---:|---:|---:|",
        ]
        for key, (label, _) in WARMED_BENCHMARKS.items():
            r = warm_res[key]
            sg = r["system_gjs"]["in_median_ms"]
            v11 = r["v8_11"]["in_median_ms"]
            v14 = r["v8_14"]["in_median_ms"]
            sm = r["spidermonkey"]["in_median_ms"]
            lines.append(f"| {label} | {sg} ms | {v11} ms | **{v14} ms** | {sm} ms | **{speedup(sg, v14)}** |")

        lines += [
            "",
            "## 3. Cold Micro-Benchmarks (Fresh Process, No Warmup, 5-Run Median)",
            "",
            "| Benchmark | System GJS 1.86 | V8 11.3 | V8 14.6 | GJS-V8 SM 140 | V8 14.6 vs System GJS |",
            "|---|---:|---:|---:|---:|---:|",
        ]
        for key, (label, _, mode) in COLD_BENCHMARKS.items():
            r = cold_res[key]
            f = "wall_median_ms" if mode == "wall" else "in_median_ms"
            sg, v11, v14, sm = r["system_gjs"][f], r["v8_11"][f], r["v8_14"][f], r["spidermonkey"][f]
            lines.append(f"| {label} | {sg} ms | {v11} ms | **{v14} ms** | {sm} ms | **{speedup(sg, v14)}** |")

        lines += [
            "",
            "## 4. Peak Resident Memory (Max RSS, KB)",
            "",
            "| Workload | System GJS 1.86 | V8 11.3 (`libnode.so.115`) | V8 14.6 (`libnode.so.147`) | GJS-V8 SM 140 |",
            "|---|---:|---:|---:|---:|",
        ]
        for key in ("startup_esm", "gi_import_esm", "js_compute_5m", "gobject_prop_10k"):
            r = cold_res[key]
            lines.append(
                f"| `{key}` | {r['system_gjs']['rss_median_kb']:,} KB | {r['v8_11']['rss_median_kb']:,} KB | "
                f"**{r['v8_14']['rss_median_kb']:,} KB** | {r['spidermonkey']['rss_median_kb']:,} KB |"
            )

        lines += [
            "",
            "## 5. V8 14.6 Startup Snapshot Check (15 Runs)",
            "",
            "| Mode | Cold ESM Startup Median | Max RSS |",
            "|---|---:|---:|",
            f"| With `gjs_v8_snapshot.bin` | {snap_on['wall_median_ms']} ms | {snap_on['rss_median_kb']:,} KB |",
            f"| Without snapshot (`GJS_V8_NO_SNAPSHOT=1`) | {snap_off['wall_median_ms']} ms | {snap_off['rss_median_kb']:,} KB |",
            "",
            "## 6. Reproducible V8 14.6 Build Command",
            "",
            "```bash",
            "cmake -S . -B build-v8-14 -G Ninja \\",
            "  -DGJS_V8_PROVIDER=custom \\",
            "  -DGJS_V8_INCLUDE_DIR=/home/linuxbrew/.linuxbrew/opt/node/include/node \\",
            "  -DGJS_V8_LIB=/home/linuxbrew/.linuxbrew/opt/node/lib/libnode.so.147 \\",
            "  -DGJS_BUILD_SPIDERMONKEY=OFF -DGJS_BUILD_GJS_LEGACY=OFF",
            "cmake --build build-v8-14",
            "```",
        ]

        out_md = ROOT / "docs/benchmarks/v8-11-vs-v8-14.md"
        out_md.write_text("\n".join(lines) + "\n")
        print(f"\nWrote 4-way benchmark report: {out_md}")
    finally:
        import shutil
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
