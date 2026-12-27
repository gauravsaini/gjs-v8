#!/usr/bin/env python3
"""Cross-Engine GJS Compatibility Test Runner (25 Tests = 75 Parity Checks + 4 CLI Smoke Checks).

Executes unmodified GJS ES modules and legacy scripts against:
  1. System `/usr/bin/gjs` 1.86.0 (ground-truth oracle)
  2. `gjs-v8 --engine=v8` (Google V8 11.3)
  3. `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140)
  4. `gjs-v8 --engine=gjs-legacy` (retained libgjs 1.86.0)

Also runs CLI mode smoke checks:
  - `--profile=<file>.json` (Chrome DevTools CPU profile JSON on V8)
  - `--profile=<file>.syscap` (real binary Sysprof `.syscap` capture on V8)
  - `--inspect-stdio` (real CDP `Runtime.evaluate` -> 42 & `Debugger.enable`)
  - stdin interactive REPL (`21 * 2` -> `42`, `.quit`)

Compares exit codes and exact observable stdout line-by-line, and writes
`docs/compatibility-results.json` and `docs/compatibility-report.md`.
"""

import json
import os
import struct
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GJS_V8 = ROOT / "target/release/gjs-v8"
if not GJS_V8.exists():
    GJS_V8 = ROOT / "target/debug/gjs-v8"

# SYSPROF_CAPTURE_MAGIC = htole32(0xFDCA975E)
SYSPROF_CAPTURE_MAGIC_LE = struct.pack("<I", 0xFDCA975E)

# Tuple: (test_id, rel_path, is_module, wrapper_prefix, description)
TESTS = [
    ("01_core_js", "tests/compat/01_core_js.mjs", True, [], "Core ECMAScript & built-in types"),
    ("02_esm_modules", "tests/compat/02_esm_modules.mjs", True, [], "ES module static, re-export, import.meta & dynamic import"),
    ("03_gi_glib_esm", "tests/compat/03_gi_glib_esm.mjs", True, [], "GI GLib versioned import, constants, enums, functions, boxed"),
    ("03_legacy_script", "tests/m1/m1_legacy.js", False, [], "Legacy imports.gi.GLib script mode"),
    ("04_gobject_properties", "tests/compat/04_gobject_properties.mjs", True, [], "GObject properties, constructor bag, notify::prop"),
    ("05_gobject_methods_and_errors", "tests/compat/05_gobject_methods_and_errors.mjs", True, [], "GObject methods, static ctors, GError translation"),
    ("06_gobject_signals", "tests/compat/06_gobject_signals.mjs", True, [], "GObject signal connect, emit, disconnect"),
    ("07_gobject_subclassing", "tests/compat/07_gobject_subclassing.mjs", True, [], "GObject.registerClass custom GType, properties & signals"),
    ("08_promises_and_async", "tests/compat/08_promises_and_async.mjs", True, [], "Promises, async/await & GLib microtask ordering"),
    ("09_timers_and_mainloop", "tests/compat/09_timers_and_mainloop.mjs", True, [], "GLib timers, idle_add, source_remove, setTimeout/clearTimeout"),
    ("10_gc_and_finalization", "tests/compat/10_gc_and_finalization.mjs", True, [], "GC & GObject wrapper finalization under allocation pressure"),
    ("11_errors_and_stacktraces", "tests/compat/11_errors_and_stacktraces.mjs", True, [], "Error subclasses & stack trace frames"),
    ("12_gnome_shell_extension_sim", "tests/compat/12_gnome_shell_extension_sim.mjs", True, [], "GNOME Shell 45+ ESM Extension lifecycle simulation"),
    ("13_gvariant_stateful_actions", "tests/compat/13_gvariant_stateful_actions.mjs", True, [], "GLib.Variant construction, deepUnpack/recursiveUnpack & stateful Gio.SimpleAction"),
    ("14_gio_async_promisify", "tests/compat/14_gio_async_promisify.mjs", True, [], "Gio._promisify async/await file read on GLib.MainLoop + TextDecoder"),
    ("15_gobject_advanced_subclassing", "tests/compat/15_gobject_advanced_subclassing.mjs", True, [], "GObject instanceof hierarchy, ParamSpec CONSTRUCT & signal_handler_is_connected"),
    ("16_cairo_drawing", "tests/compat/16_cairo_drawing.mjs", True, [], "Cairo ImageSurface & Context 2D drawing and PNG output"),
    ("17_text_encoding_bytearray", "tests/compat/17_text_encoding_bytearray.mjs", True, [], "TextEncoder/TextDecoder UTF-8 ASCII + multi-byte emoji round-trip"),
    ("18_gio_application_and_gtk4_gi", "tests/compat/18_gio_application_and_gtk4_gi.mjs", True, [], "Gio.Application lifecycle & headless Gtk 4.0 GI namespace inspection"),
    ("19_gnome_shell_multi_extension_stress", "tests/compat/19_gnome_shell_multi_extension_stress.mjs", True, [], "3 concurrent GNOME Shell 45+ ESM extensions x 3 enable/disable cycles + GC"),
    ("20_gtk4_live_widgets", "tests/compat/20_gtk4_live_widgets.mjs", True, ["xvfb-run", "-a"], "Live GTK 4 widget tree, custom Gtk.Box subclass & clicked signal mutation"),
    ("21_dbus_session_rpc", "tests/compat/21_dbus_session_rpc.mjs", True, ["dbus-run-session", "--"], "Live D-Bus session RPC (Gio.DBus.session, GetId, ListNames, deepUnpack)"),
    ("22_gobject_bindings_and_signals", "tests/compat/22_gobject_bindings_and_signals.mjs", True, [], "GObject.bind_property, connectObject/disconnectObject, imports.signals & imports.mainloop"),
    ("23_gnome_shell_full_stack", "tests/compat/23_gnome_shell_full_stack.mjs", True, ["xvfb-run", "-a", "dbus-run-session", "--"], "Full-stack GNOME Shell/App: GTK 4 subclass + D-Bus + Cairo + Gio._promisify + Variant + GC"),
    ("m1_smoke", "tests/m1/m1_smoke.mjs", True, [], "Initial Milestone M1 end-to-end smoke test"),
]

BACKENDS = [
    ("system_gjs", ["/usr/bin/gjs"]),
    ("v8", [str(GJS_V8), "--engine=v8"]),
    ("spidermonkey", [str(GJS_V8), "--engine=spidermonkey"]),
    ("gjs_legacy", [str(GJS_V8), "--engine=gjs-legacy"]),
]


def run_one(base_cmd, rel_path, is_module, wrapper):
    cmd = [*wrapper, *base_cmd]
    if is_module:
        cmd.append("-m")
    cmd.append(str(ROOT / rel_path))
    t0 = time.perf_counter()
    proc = subprocess.run(cmd, capture_output=True, text=True, timeout=45)
    dt_ms = round((time.perf_counter() - t0) * 1000.0, 2)
    return {
        "rc": proc.returncode,
        "stdout": proc.stdout,
        "stderr": proc.stderr,
        "ms": dt_ms,
    }


def run_cli_smoke_checks():
    checks = []

    # 1. --profile CPU profiler JSON output on V8
    prof_json = Path("/tmp/gjs_v8_prof.json")
    if prof_json.exists():
        prof_json.unlink()
    t0 = time.perf_counter()
    proc = subprocess.run(
        [
            str(GJS_V8),
            "--engine=v8",
            f"--profile={prof_json}",
            "-m",
            str(ROOT / "tests/m1/m1_smoke.mjs"),
        ],
        capture_output=True,
        text=True,
        timeout=30,
    )
    dt_ms = round((time.perf_counter() - t0) * 1000.0, 2)
    prof_ok = False
    prof_detail = ""
    if proc.returncode == 0 and prof_json.exists() and prof_json.stat().st_size > 0:
        try:
            data = json.loads(prof_json.read_text())
            nodes = data.get("nodes") if isinstance(data, dict) else None
            if isinstance(nodes, list) and len(nodes) > 0:
                prof_ok = True
                prof_detail = f"valid JSON with {len(nodes)} nodes ({prof_json.stat().st_size} bytes)"
            else:
                prof_detail = f"missing or empty 'nodes' key in {list(data.keys()) if isinstance(data, dict) else type(data)}"
        except Exception as exc:
            prof_detail = f"invalid JSON: {exc}"
    else:
        prof_detail = f"rc={proc.returncode}, exists={prof_json.exists()}, stderr={proc.stderr.strip()!r}"
    if prof_json.exists():
        prof_json.unlink()
    checks.append({
        "id": "cli_v8_profile_json",
        "description": "CLI --profile=<file>.json emits valid Chrome DevTools V8 CPU profile JSON",
        "pass": prof_ok,
        "ms": dt_ms,
        "detail": prof_detail,
    })

    # 2. --profile real Sysprof .syscap binary capture output on V8
    prof_syscap = Path("/tmp/gjs_v8_prof.syscap")
    if prof_syscap.exists():
        prof_syscap.unlink()
    t0 = time.perf_counter()
    proc = subprocess.run(
        [
            str(GJS_V8),
            "--engine=v8",
            f"--profile={prof_syscap}",
            "-m",
            str(ROOT / "tests/m1/m1_smoke.mjs"),
        ],
        capture_output=True,
        text=True,
        timeout=30,
    )
    dt_ms = round((time.perf_counter() - t0) * 1000.0, 2)
    syscap_ok = False
    syscap_detail = ""
    if proc.returncode == 0 and prof_syscap.exists() and prof_syscap.stat().st_size >= 16:
        raw = prof_syscap.read_bytes()
        magic = raw[:4]
        if magic == SYSPROF_CAPTURE_MAGIC_LE:
            syscap_ok = True
            syscap_detail = f"valid Sysprof capture (magic 0xFDCA975E, {len(raw)} bytes)"
        else:
            syscap_detail = f"unexpected magic {magic.hex()} (expected {SYSPROF_CAPTURE_MAGIC_LE.hex()}, {len(raw)} bytes)"
    else:
        syscap_detail = f"rc={proc.returncode}, exists={prof_syscap.exists()}, stderr={proc.stderr.strip()!r}"
    if prof_syscap.exists():
        prof_syscap.unlink()
    checks.append({
        "id": "cli_v8_profile_syscap",
        "description": "CLI --profile=<file>.syscap emits real binary Sysprof capture (.syscap)",
        "pass": syscap_ok,
        "ms": dt_ms,
        "detail": syscap_detail,
    })

    # 3. --inspect-stdio real Chrome DevTools Protocol (CDP) Runtime.evaluate -> 42 & Debugger.enable
    cdp_input = "\n".join([
        json.dumps({"id": 1, "method": "Runtime.enable", "params": {}}),
        json.dumps({"id": 2, "method": "Runtime.evaluate", "params": {"expression": "21 * 2"}}),
        json.dumps({"id": 3, "method": "Debugger.enable", "params": {}}),
    ]) + "\n"
    t0 = time.perf_counter()
    proc = subprocess.run(
        [str(GJS_V8), "--engine=v8", "--inspect-stdio"],
        input=cdp_input,
        capture_output=True,
        text=True,
        timeout=30,
    )
    dt_ms = round((time.perf_counter() - t0) * 1000.0, 2)
    cdp_ok = False
    cdp_detail = ""
    if proc.returncode == 0:
        parsed = []
        for line in proc.stdout.splitlines():
            line = line.strip()
            if not line.startswith("{"):
                continue
            try:
                parsed.append(json.loads(line))
            except json.JSONDecodeError:
                pass
        by_id = {m.get("id"): m for m in parsed if isinstance(m, dict) and "id" in m}
        eval_msg = by_id.get(2, {})
        dbg_msg = by_id.get(3, {})
        eval_val = (
            eval_msg.get("result", {}).get("result", {}).get("value")
            if isinstance(eval_msg.get("result"), dict)
            else None
        )
        dbg_ok = isinstance(dbg_msg, dict) and ("result" in dbg_msg) and ("error" not in dbg_msg)
        if eval_val == 42 and dbg_ok:
            cdp_ok = True
            cdp_detail = f"CDP Runtime.evaluate('21 * 2')==42 and Debugger.enable ok ({len(parsed)} msgs)"
        else:
            cdp_detail = f"eval_val={eval_val!r}, dbg_ok={dbg_ok}, msgs={len(parsed)}, stdout={proc.stdout[:200]!r}"
    else:
        cdp_detail = f"rc={proc.returncode}, stderr={proc.stderr.strip()!r}"
    checks.append({
        "id": "cli_v8_inspect_stdio",
        "description": "CLI --inspect-stdio handles real CDP Runtime.evaluate (-> 42) & Debugger.enable",
        "pass": cdp_ok,
        "ms": dt_ms,
        "detail": cdp_detail,
    })

    # 4. Stdin interactive REPL: evaluates `21 * 2` -> `42` and exits cleanly on `.quit`
    t0 = time.perf_counter()
    proc = subprocess.run(
        [str(GJS_V8), "--engine=v8"],
        input="21 * 2\n.quit\n",
        capture_output=True,
        text=True,
        timeout=30,
    )
    dt_ms = round((time.perf_counter() - t0) * 1000.0, 2)
    repl_ok = (proc.returncode == 0 and "42" in proc.stdout)
    repl_detail = (
        "evaluated '21 * 2' -> 42 and exited cleanly on .quit"
        if repl_ok
        else f"rc={proc.returncode}, stdout={proc.stdout!r}, stderr={proc.stderr.strip()!r}"
    )
    checks.append({
        "id": "cli_v8_repl",
        "description": "CLI stdin REPL evaluates '21 * 2' -> '42' and exits cleanly on '.quit'",
        "pass": repl_ok,
        "ms": dt_ms,
        "detail": repl_detail,
    })

    return checks


def main():
    results = []
    parity_failures = 0

    for test_id, rel_path, is_module, wrapper, desc in TESTS:
        row = {
            "id": test_id,
            "file": rel_path,
            "module": is_module,
            "wrapper": wrapper,
            "description": desc,
            "runs": {},
        }
        for bname, bcmd in BACKENDS:
            row["runs"][bname] = run_one(bcmd, rel_path, is_module, wrapper)

        oracle = row["runs"]["system_gjs"]
        row["parity"] = {}
        for bname in ("v8", "spidermonkey", "gjs_legacy"):
            r = row["runs"][bname]
            ok = (oracle["rc"] == 0 and r["rc"] == 0 and r["stdout"] == oracle["stdout"])
            row["parity"][bname] = ok
            if not ok:
                parity_failures += 1
                print(f"FAIL [{test_id}] on {bname}:")
                print(f"  oracle (rc={oracle['rc']}): {oracle['stdout']!r}")
                print(f"  actual (rc={r['rc']}): {r['stdout']!r}")
                if r["stderr"]:
                    print(f"  stderr: {r['stderr'].strip()}")
        results.append(row)
        status_str = " ".join(
            f"{b}={'PASS' if row['parity'][b] else 'FAIL'}({row['runs'][b]['ms']}ms)"
            for b in ("v8", "spidermonkey", "gjs_legacy")
        )
        print(f"[{test_id:38s}] oracle({oracle['ms']}ms) | {status_str}")

    cli_checks = run_cli_smoke_checks()
    cli_failures = 0
    for chk in cli_checks:
        status = "PASS" if chk["pass"] else "FAIL"
        if not chk["pass"]:
            cli_failures += 1
        print(f"[{chk['id']:38s}] {status} ({chk['ms']}ms) | {chk['detail']}")

    total_checks = len(TESTS) * 3
    passed_checks = total_checks - parity_failures
    cli_passed = len(cli_checks) - cli_failures
    total_failures = parity_failures + cli_failures

    out_json = ROOT / "docs/compatibility-results.json"
    out_json.write_text(
        json.dumps(
            {
                "binary": str(GJS_V8),
                "summary": {
                    "tests": len(TESTS),
                    "parity_passed": passed_checks,
                    "parity_total": total_checks,
                    "cli_passed": cli_passed,
                    "cli_total": len(cli_checks),
                    "failures": total_failures,
                },
                "tests": results,
                "cli_smoke": cli_checks,
            },
            indent=2,
        )
        + "\n"
    )

    # Generate Markdown report
    lines = [
        "# Cross-Engine GJS Compatibility Report (v0.3.0)",
        "",
        f"Executed **{len(TESTS)}** unmodified GJS scripts & ES modules identically across:",
        "- **Oracle**: System `/usr/bin/gjs` 1.86.0 (`JavaScript-C140.3.0`)",
        "- **V8**: `gjs-v8 --engine=v8` (Google V8 11.3.244.8 + ABI v3 Fast API + Rust runtime + engine-neutral GI/Cairo)",
        "- **SpiderMonkey**: `gjs-v8 --engine=spidermonkey` (Mozilla SpiderMonkey 140.3.0 + ABI v3 + Rust runtime + engine-neutral GI/Cairo)",
        "- **GJS-Legacy**: `gjs-v8 --engine=gjs-legacy` (retained `libgjs.so.0` behind `GjsEngineVTable`)",
        "",
        "## Backend Parity Matrix",
        "",
        "| Test | Category | System GJS | V8 Parity | SpiderMonkey Parity | GJS-Legacy Parity |",
        "|---|---|---:|:---:|:---:|:---:|",
    ]
    for r in results:
        o = r["runs"]["system_gjs"]
        v = r["parity"]["v8"]
        s = r["parity"]["spidermonkey"]
        l = r["parity"]["gjs_legacy"]
        lines.append(
            f"| `{r['id']}` | {r['description']} | {o['ms']} ms | "
            f"{'PASS' if v else 'FAIL'} ({r['runs']['v8']['ms']} ms) | "
            f"{'PASS' if s else 'FAIL'} ({r['runs']['spidermonkey']['ms']} ms) | "
            f"{'PASS' if l else 'FAIL'} ({r['runs']['gjs_legacy']['ms']} ms) |"
        )

    lines.extend([
        "",
        "## CLI Mode Smoke Checks",
        "",
        "| Check | Description | Result | Time | Detail |",
        "|---|---|:---:|---:|---|",
    ])
    for chk in cli_checks:
        lines.append(
            f"| `{chk['id']}` | {chk['description']} | {'PASS' if chk['pass'] else 'FAIL'} | "
            f"{chk['ms']} ms | {chk['detail']} |"
        )

    lines.extend([
        "",
        f"**Overall Result**: **{passed_checks}/{total_checks}** backend parity checks passed and "
        f"**{cli_passed}/{len(cli_checks)}** CLI smoke checks passed (**{total_failures}** failures).",
        "",
    ])
    out_md = ROOT / "docs/compatibility-report.md"
    out_md.write_text("\n".join(lines))
    print(
        f"\nSummary: {passed_checks}/{total_checks} parity checks passed, "
        f"{cli_passed}/{len(cli_checks)} CLI checks passed, {total_failures} failures."
    )
    print(f"Wrote {out_md} and {out_json}")
    return 1 if total_failures else 0


if __name__ == "__main__":
    sys.exit(main())
