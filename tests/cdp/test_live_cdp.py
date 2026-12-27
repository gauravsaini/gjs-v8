#!/usr/bin/env python3
"""Real multi-frame RFC6455 WebSocket Chrome DevTools Protocol (CDP) test suite.

Exercises live Chrome DevTools debugging against `gjs-v8 --engine=v8`:
  1. `--inspect-brk` + concurrent `/json/version` & `/json/list` while WS is open +
     `Runtime.executionContextCreated` + `Debugger.scriptParsed` + pause on line 1 of
     an ES module importing `gi://GLib?version=2.0` + `Debugger.stepOver` +
     `Debugger.stepInto` + `Debugger.evaluateOnCallFrame` + `Debugger.resume` +
     `Runtime.consoleAPICalled` (`log`, `warning`, `error`).
  2. `Debugger.setBreakpointByUrl` + `debugger;` statement + local scope inspection.
  3. Live `GLib.MainLoop` attach mid-execution (`--inspect`, timers running live,
     `Runtime.evaluate`, `Runtime.consoleAPICalled`, breakpoint inside timer callback,
     `evaluateOnCallFrame`, `stepOver`, `resume`, `stopLoop()`).
  4. `HeapProfiler.takeHeapSnapshot` multi-frame `HeapProfiler.addHeapSnapshotChunk` streaming.
  5. Abrupt disconnect while paused (auto-resume without deadlock) + second client reconnect.

Zero third-party dependencies (pure Python 3 standard library).
"""

import base64
import hashlib
import json
import os
import re
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
GJS_V8 = ROOT / "target/release/gjs-v8"
if not GJS_V8.exists():
    GJS_V8 = ROOT / "target/debug/gjs-v8"

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def http_get_json(host: str, port: int, path: str, timeout: float = 5.0):
    url = f"http://{host}:{port}{path}"
    with urllib.request.urlopen(url, timeout=timeout) as resp:
        assert resp.status == 200, f"GET {url} returned status {resp.status}"
        return json.loads(resp.read().decode("utf-8"))


class LiveCdpClient:
    """Real full-duplex multi-frame RFC6455 WebSocket CDP client."""

    def __init__(self, host: str, port: int, path: str = "/gjs-v8", timeout: float = 10.0):
        self.sock = socket.create_connection((host, port), timeout=timeout)
        self.sock.settimeout(None)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)

        key = base64.b64encode(os.urandom(16)).decode("ascii")
        expected_accept = base64.b64encode(
            hashlib.sha1((key + WS_GUID).encode("ascii")).digest()
        ).decode("ascii")

        req = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            f"Upgrade: websocket\r\n"
            f"Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(req.encode("ascii"))

        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("EOF during WebSocket handshake")
            buf += chunk
        header_bytes, leftover = buf.split(b"\r\n\r\n", 1)
        header_text = header_bytes.decode("utf-8", errors="replace")
        if "101 Switching Protocols" not in header_text:
            raise RuntimeError(f"WebSocket handshake failed: {header_text}")
        if f"Sec-WebSocket-Accept: {expected_accept}" not in header_text:
            raise RuntimeError(f"Invalid Sec-WebSocket-Accept in: {header_text}")

        self._leftover = bytearray(leftover)
        self._send_lock = threading.Lock()
        self._cond = threading.Condition()
        self._next_id = 1
        self._responses = {}
        self._events = []
        self._closed = False
        self._reader_err = None
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()

    def _recv_exact(self, n: int) -> bytes:
        out = bytearray()
        if self._leftover:
            take = min(n, len(self._leftover))
            out.extend(self._leftover[:take])
            del self._leftover[:take]
        while len(out) < n:
            chunk = self.sock.recv(n - len(out))
            if not chunk:
                raise EOFError("WebSocket closed")
            out.extend(chunk)
        return bytes(out)

    def _send_frame(self, opcode: int, payload: bytes):
        mask = os.urandom(4)
        length = len(payload)
        header = bytearray([0x80 | (opcode & 0x0F)])
        if length <= 125:
            header.append(0x80 | length)
        elif length <= 65535:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        with self._send_lock:
            self.sock.sendall(bytes(header) + masked)

    def _read_loop(self):
        frag = bytearray()
        in_frag = False
        try:
            while True:
                b0, b1 = self._recv_exact(2)
                fin = (b0 & 0x80) != 0
                opcode = b0 & 0x0F
                masked = (b1 & 0x80) != 0
                length = b1 & 0x7F
                if length == 126:
                    length = struct.unpack("!H", self._recv_exact(2))[0]
                elif length == 127:
                    length = struct.unpack("!Q", self._recv_exact(8))[0]
                mask = self._recv_exact(4) if masked else None
                payload = self._recv_exact(length) if length > 0 else b""
                if mask is not None:
                    payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))

                if opcode == 0x1:
                    if fin:
                        self._handle_text(payload.decode("utf-8"))
                    else:
                        frag.clear()
                        frag.extend(payload)
                        in_frag = True
                elif opcode == 0x0 and in_frag:
                    frag.extend(payload)
                    if fin:
                        self._handle_text(frag.decode("utf-8"))
                        frag.clear()
                        in_frag = False
                elif opcode == 0x9:
                    self._send_frame(0xA, payload)
                elif opcode == 0x8:
                    break
        except Exception as exc:
            self._reader_err = exc
        finally:
            with self._cond:
                self._closed = True
                self._cond.notify_all()

    def _handle_text(self, text: str):
        msg = json.loads(text)
        with self._cond:
            if "id" in msg:
                self._responses[msg["id"]] = msg
            else:
                self._events.append(msg)
            self._cond.notify_all()

    def call(self, method: str, params: dict | None = None, timeout: float = 10.0) -> dict:
        with self._cond:
            cid = self._next_id
            self._next_id += 1
        req = {"id": cid, "method": method}
        if params is not None:
            req["params"] = params
        self._send_frame(0x1, json.dumps(req).encode("utf-8"))

        deadline = time.monotonic() + timeout
        with self._cond:
            while cid not in self._responses:
                if self._closed:
                    raise RuntimeError(
                        f"WebSocket closed waiting for response to {method} (id={cid})"
                    )
                rem = deadline - time.monotonic()
                if rem <= 0:
                    raise TimeoutError(f"Timed out waiting for CDP response to {method} (id={cid})")
                self._cond.wait(rem)
            resp = self._responses.pop(cid)
        if "error" in resp:
            raise RuntimeError(f"CDP error for {method}: {resp['error']}")
        return resp.get("result", {})

    def wait_event(
        self,
        method: str,
        predicate=None,
        timeout: float = 10.0,
        consume: bool = True,
    ) -> dict:
        deadline = time.monotonic() + timeout
        with self._cond:
            while True:
                for idx, ev in enumerate(self._events):
                    if ev.get("method") == method:
                        params = ev.get("params", {})
                        if predicate is None or predicate(params):
                            if consume:
                                self._events.pop(idx)
                            return params
                if self._closed:
                    raise RuntimeError(
                        f"WebSocket closed waiting for event {method}; "
                        f"captured events={[e.get('method') for e in self._events]}"
                    )
                rem = deadline - time.monotonic()
                if rem <= 0:
                    raise TimeoutError(
                        f"Timed out waiting for CDP event {method}; "
                        f"captured events={[e.get('method') for e in self._events]}"
                    )
                self._cond.wait(rem)

    def drain_events(self, method: str) -> list[dict]:
        with self._cond:
            matched = []
            keep = []
            for ev in self._events:
                if ev.get("method") == method:
                    matched.append(ev.get("params", {}))
                else:
                    keep.append(ev)
            self._events = keep
            return matched

    def close(self, abrupt: bool = False):
        try:
            if not abrupt:
                self._send_frame(0x8, b"")
        except Exception:
            pass
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except Exception:
            pass
        try:
            self.sock.close()
        except Exception:
            pass
        self._reader.join(timeout=3.0)


def start_gjs_inspector(args: list[str], timeout: float = 10.0):
    proc = subprocess.Popen(
        [str(GJS_V8), "--engine=v8", *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    ws_url = None
    stderr_lines = []
    stdout_lines = []
    stdout_cond = threading.Condition()

    def read_stdout():
        for line in proc.stdout:
            with stdout_cond:
                stdout_lines.append(line.rstrip("\n"))
                stdout_cond.notify_all()

    t_out = threading.Thread(target=read_stdout, daemon=True)
    t_out.start()

    deadline = time.monotonic() + timeout
    pattern = re.compile(r"Debugger listening on ws://([^:]+):(\d+)(/\S*)")
    host = None
    port = None
    ws_path = None
    while time.monotonic() < deadline:
        line = proc.stderr.readline()
        if not line:
            if proc.poll() is not None:
                break
            time.sleep(0.01)
            continue
        stderr_lines.append(line.rstrip("\n"))
        m = pattern.search(line)
        if m:
            host, port, ws_path = m.group(1), int(m.group(2)), m.group(3)
            ws_url = f"ws://{host}:{port}{ws_path}"
            break

    # Keep draining stderr in background so subprocess never blocks on stderr pipe.
    def drain_stderr():
        for line in proc.stderr:
            stderr_lines.append(line.rstrip("\n"))

    threading.Thread(target=drain_stderr, daemon=True).start()

    if not ws_url:
        proc.kill()
        raise RuntimeError(
            f"Failed to read ws:// URL from gjs-v8 stderr. rc={proc.poll()} stderr={stderr_lines}"
        )

    def wait_stdout(substring: str, wait_timeout: float = 10.0):
        end = time.monotonic() + wait_timeout
        with stdout_cond:
            while True:
                if any(substring in l for l in stdout_lines):
                    return
                rem = end - time.monotonic()
                if rem <= 0:
                    raise TimeoutError(
                        f"Timed out waiting for stdout '{substring}'; got={stdout_lines} stderr={stderr_lines}"
                    )
                stdout_cond.wait(rem)

    return proc, host, port, ws_path, stdout_lines, stderr_lines, wait_stdout


def test_1_inspect_brk_stepping_and_console(tmpdir: Path):
    script = tmpdir / "brk_step_console.mjs"
    script.write_text(
        "import GLib from 'gi://GLib?version=2.0';\n"
        "const a = 10;\n"
        "const b = compute(a);\n"
        "console.log('cdp-log', b, { ok: true });\n"
        "console.warn('cdp-warn', GLib.MAJOR_VERSION);\n"
        "console.error('cdp-err', 'boom');\n"
        "print(`RESULT=${b}`);\n"
        "function compute(x) {\n"
        "    const doubled = x * 2;\n"
        "    return doubled + 2;\n"
        "}\n"
    )

    proc, host, port, ws_path, stdout_lines, stderr_lines, _ = start_gjs_inspector(
        ["--inspect-brk=127.0.0.1:0", "-m", str(script)]
    )
    try:
        # HTTP discovery BEFORE WebSocket connect
        ver = http_get_json(host, port, "/json/version")
        assert ver["Protocol-Version"] == "1.3", ver
        assert f"ws://{host}:{port}/gjs-v8" in ver["webSocketDebuggerUrl"], ver
        targets = http_get_json(host, port, "/json/list")
        assert isinstance(targets, list) and len(targets) == 1, targets
        assert targets[0]["title"] == "brk_step_console.mjs", targets

        client = LiveCdpClient(host, port, ws_path)
        try:
            # Concurrent HTTP discovery WHILE WebSocket is actively connected
            ver_concurrent = http_get_json(host, port, "/json/version")
            assert ver_concurrent["Protocol-Version"] == "1.3"

            client.call("Runtime.enable")
            ctx_ev = client.wait_event("Runtime.executionContextCreated")
            assert ctx_ev["context"]["id"] == 1, ctx_ev

            dbg_res = client.call("Debugger.enable")
            assert "debuggerId" in dbg_res, dbg_res

            client.call("Runtime.runIfWaitingForDebugger")

            parsed = client.wait_event(
                "Debugger.scriptParsed",
                predicate=lambda p: p.get("url", "").endswith("brk_step_console.mjs"),
            )
            script_id = parsed["scriptId"]

            # First pause MUST be inside our user ES module (NOT inside <gjs-*> helpers!)
            paused1 = client.wait_event("Debugger.paused")
            frame0 = paused1["callFrames"][0]
            assert frame0["location"]["scriptId"] == script_id, (
                f"Expected pause in user scriptId={script_id}, got {frame0}"
            )
            line1 = frame0["location"]["lineNumber"]
            assert line1 == 1, f"Expected initial break on 'const a = 10;' (line 1), got {line1}"

            # Step Over -> advances to 'const b = compute(a);' (line 2)
            client.call("Debugger.stepOver")
            client.wait_event("Debugger.resumed")
            paused2 = client.wait_event("Debugger.paused")
            line2 = paused2["callFrames"][0]["location"]["lineNumber"]
            assert line2 == 2, f"Expected stepOver to line 2, got {line2}"

            # Step Into -> enters compute(x)
            client.call("Debugger.stepInto")
            client.wait_event("Debugger.resumed")
            paused3 = client.wait_event("Debugger.paused")
            cf3 = paused3["callFrames"][0]
            assert cf3["functionName"] == "compute", f"Expected stepInto compute(), got {cf3}"

            # Evaluate expression on active call frame
            eval_res = client.call(
                "Debugger.evaluateOnCallFrame",
                {"callFrameId": cf3["callFrameId"], "expression": "x * 2"},
            )
            assert eval_res["result"]["value"] == 20, eval_res

            # Resume -> runs to completion and emits Runtime.consoleAPICalled
            client.call("Debugger.resume")
            client.wait_event("Debugger.resumed")

            log_ev = client.wait_event(
                "Runtime.consoleAPICalled",
                predicate=lambda p: p.get("type") == "log"
                and any(a.get("value") == "cdp-log" for a in p.get("args", [])),
            )
            assert any(a.get("value") == 22 for a in log_ev["args"]), log_ev

            warn_ev = client.wait_event(
                "Runtime.consoleAPICalled",
                predicate=lambda p: p.get("type") == "warning"
                and any(a.get("value") == "cdp-warn" for a in p.get("args", [])),
            )
            assert len(warn_ev["args"]) == 2, warn_ev

            err_ev = client.wait_event(
                "Runtime.consoleAPICalled",
                predicate=lambda p: p.get("type") == "error"
                and any(a.get("value") == "cdp-err" for a in p.get("args", [])),
            )
            assert any(a.get("value") == "boom" for a in err_ev["args"]), err_ev
        finally:
            client.close()

        rc = proc.wait(timeout=10.0)
        assert rc == 0, f"rc={rc} stdout={stdout_lines} stderr={stderr_lines}"
        assert any("RESULT=22" in l for l in stdout_lines), stdout_lines
    finally:
        if proc.poll() is None:
            proc.kill()


def test_2_breakpoints_by_url_and_debugger_stmt(tmpdir: Path):
    script = tmpdir / "bp_and_debugger.js"
    script.write_text(
        "function accumulate(n) {\n"
        "    let sum = 0;\n"
        "    for (let i = 1; i <= n; i++) {\n"
        "        sum += i;\n"
        "    }\n"
        "    const total = sum * 10;\n"
        "    debugger;\n"
        "    return total;\n"
        "}\n"
        "const out = accumulate(4);\n"
        "print('OUT=' + out);\n"
    )

    proc, host, port, ws_path, stdout_lines, stderr_lines, _ = start_gjs_inspector(
        ["--inspect-brk=127.0.0.1:0", str(script)]
    )
    try:
        client = LiveCdpClient(host, port, ws_path)
        try:
            client.call("Runtime.enable")
            client.wait_event("Runtime.executionContextCreated")
            client.call("Debugger.enable")

            # Set URL breakpoint on line 5 ('const total = sum * 10;') BEFORE starting
            bp = client.call(
                "Debugger.setBreakpointByUrl",
                {"lineNumber": 5, "url": str(script.resolve())},
            )
            assert "breakpointId" in bp, bp

            client.call("Runtime.runIfWaitingForDebugger")
            client.wait_event(
                "Debugger.scriptParsed",
                predicate=lambda p: p.get("url", "").endswith("bp_and_debugger.js"),
            )

            # Hit break-on-start -> resume to URL breakpoint
            client.wait_event("Debugger.paused")
            client.call("Debugger.resume")
            client.wait_event("Debugger.resumed")

            # Hit URL breakpoint at line 5 inside accumulate()
            paused_bp = client.wait_event("Debugger.paused")
            cf_bp = paused_bp["callFrames"][0]
            assert cf_bp["functionName"] == "accumulate", cf_bp
            assert cf_bp["location"]["lineNumber"] == 5, cf_bp
            ev_sum = client.call(
                "Debugger.evaluateOnCallFrame",
                {"callFrameId": cf_bp["callFrameId"], "expression": "sum"},
            )
            assert ev_sum["result"]["value"] == 10, ev_sum

            # Resume -> hits explicit `debugger;` statement at line 6
            client.call("Debugger.resume")
            client.wait_event("Debugger.resumed")
            paused_dbg = client.wait_event("Debugger.paused")
            cf_dbg = paused_dbg["callFrames"][0]
            assert cf_dbg["location"]["lineNumber"] == 6, cf_dbg
            ev_total = client.call(
                "Debugger.evaluateOnCallFrame",
                {"callFrameId": cf_dbg["callFrameId"], "expression": "total"},
            )
            assert ev_total["result"]["value"] == 100, ev_total

            client.call("Debugger.resume")
            client.wait_event("Debugger.resumed")
        finally:
            client.close()

        rc = proc.wait(timeout=10.0)
        assert rc == 0, f"rc={rc} stdout={stdout_lines} stderr={stderr_lines}"
        assert any("OUT=100" in l for l in stdout_lines), stdout_lines
    finally:
        if proc.poll() is None:
            proc.kill()


def write_mainloop_script(tmpdir: Path, name: str) -> Path:
    script = tmpdir / name
    script.write_text(
        "import GLib from 'gi://GLib?version=2.0';\n"
        "const loop = new GLib.MainLoop(null, false);\n"
        "globalThis.tickCount = 0;\n"
        "globalThis.stopLoop = () => {\n"
        "    loop.quit();\n"
        "    return globalThis.tickCount;\n"
        "};\n"
        "function onTick() {\n"
        "    globalThis.tickCount += 1;\n"
        "    const doubled = globalThis.tickCount * 2;\n"
        "    console.log('ml-tick', globalThis.tickCount, doubled);\n"
        "    if (globalThis.tickCount === 1) print('READY');\n"
        "    print(`TICK=${globalThis.tickCount}`);\n"
        "    if (globalThis.tickCount >= 400) {\n"
        "        loop.quit();\n"
        "        return GLib.SOURCE_REMOVE;\n"
        "    }\n"
        "    return GLib.SOURCE_CONTINUE;\n"
        "}\n"
        "GLib.timeout_add(GLib.PRIORITY_DEFAULT, 40, onTick);\n"
        "loop.run();\n"
        "print('LOOP_DONE');\n"
    )
    return script


def test_3_live_glib_mainloop_attach(tmpdir: Path):
    script = write_mainloop_script(tmpdir, "live_mainloop.mjs")

    # Note: `--inspect`, NOT `--inspect-brk`! Script starts immediately and enters GLib.MainLoop.
    proc, host, port, ws_path, stdout_lines, stderr_lines, wait_stdout = start_gjs_inspector(
        ["--inspect=127.0.0.1:0", "-m", str(script)]
    )
    try:
        # Prove GLib.MainLoop is already ticking live before DevTools connects!
        wait_stdout("READY", wait_timeout=10.0)

        client = LiveCdpClient(host, port, ws_path)
        try:
            client.call("Runtime.enable")
            client.wait_event("Runtime.executionContextCreated")

            client.call("Debugger.enable")
            parsed = client.wait_event(
                "Debugger.scriptParsed",
                predicate=lambda p: p.get("url", "").endswith("live_mainloop.mjs"),
            )
            mod_url = parsed["url"]

            # Live Runtime.evaluate while GLib.MainLoop is actively ticking
            ev_ticks = client.call(
                "Runtime.evaluate",
                {"expression": "globalThis.tickCount", "returnByValue": True},
            )
            assert isinstance(ev_ticks["result"]["value"], int) and ev_ticks["result"]["value"] >= 1, ev_ticks

            # Live Runtime.consoleAPICalled pushed from timer callback
            con_ev = client.wait_event(
                "Runtime.consoleAPICalled",
                predicate=lambda p: p.get("type") == "log"
                and any(a.get("value") == "ml-tick" for a in p.get("args", [])),
            )
            assert len(con_ev["args"]) == 3, con_ev

            # Set breakpoint on line 10 ('console.log(...)') inside onTick()
            bp = client.call(
                "Debugger.setBreakpointByUrl",
                {"lineNumber": 10, "url": mod_url},
            )
            assert "breakpointId" in bp, bp

            # Wait for the next GLib timer tick to hit the live breakpoint
            paused = client.wait_event("Debugger.paused")
            cf = paused["callFrames"][0]
            assert cf["functionName"] == "onTick", cf
            assert cf["location"]["lineNumber"] == 10, cf

            # Inspect local `doubled` on call frame
            eval_local = client.call(
                "Debugger.evaluateOnCallFrame",
                {"callFrameId": cf["callFrameId"], "expression": "doubled === globalThis.tickCount * 2"},
            )
            assert eval_local["result"]["value"] is True, eval_local

            # Step Over inside live GLib timer callback
            client.call("Debugger.stepOver")
            client.wait_event("Debugger.resumed")
            paused_next = client.wait_event("Debugger.paused")
            assert paused_next["callFrames"][0]["location"]["lineNumber"] == 11, paused_next

            # Remove breakpoint, resume, and cleanly quit GLib.MainLoop via CDP
            client.call("Debugger.removeBreakpoint", {"breakpointId": bp["breakpointId"]})
            client.call("Debugger.resume")
            client.wait_event("Debugger.resumed")

            stop_res = client.call(
                "Runtime.evaluate",
                {"expression": "globalThis.stopLoop()", "returnByValue": True},
            )
            assert isinstance(stop_res["result"]["value"], int) and stop_res["result"]["value"] >= 1, stop_res
        finally:
            client.close()

        rc = proc.wait(timeout=10.0)
        assert rc == 0, f"rc={rc} stdout={stdout_lines} stderr={stderr_lines}"
        assert any("LOOP_DONE" in l for l in stdout_lines), stdout_lines
    finally:
        if proc.poll() is None:
            proc.kill()


def test_4_heap_snapshot_streaming(tmpdir: Path):
    script = tmpdir / "heap_snap.js"
    script.write_text("globalThis.__heapSentinel = { label: 'gjs-v8-cdp-snapshot', nums: [1, 2, 3] };\n")

    proc, host, port, ws_path, stdout_lines, stderr_lines, _ = start_gjs_inspector(
        ["--inspect-brk=127.0.0.1:0", str(script)]
    )
    try:
        client = LiveCdpClient(host, port, ws_path)
        try:
            client.call("Runtime.enable")
            client.wait_event("Runtime.executionContextCreated")
            client.call("Debugger.enable")
            client.call("Runtime.runIfWaitingForDebugger")
            client.wait_event("Debugger.paused")
            client.call("Debugger.resume")
            client.wait_event("Debugger.resumed")

            # After script finishes, server stays alive while client is connected;
            # take a full HeapProfiler snapshot streaming multi-frame chunks!
            client.call("HeapProfiler.enable")
            client.call("HeapProfiler.takeHeapSnapshot", {"reportProgress": False}, timeout=15.0)

            chunks = client.drain_events("HeapProfiler.addHeapSnapshotChunk")
            assert len(chunks) >= 1, "Expected streamed HeapProfiler.addHeapSnapshotChunk frames"
            full_json = "".join(c["chunk"] for c in chunks)
            snap = json.loads(full_json)
            assert "snapshot" in snap and "nodes" in snap, list(snap.keys())
            assert "gjs-v8-cdp-snapshot" in full_json, "Heap snapshot missing live JS sentinel string"
        finally:
            client.close()

        rc = proc.wait(timeout=10.0)
        assert rc == 0, f"rc={rc} stdout={stdout_lines} stderr={stderr_lines}"
    finally:
        if proc.poll() is None:
            proc.kill()


def test_5_disconnect_while_paused_and_reconnect(tmpdir: Path):
    script = write_mainloop_script(tmpdir, "disconnect_reconnect.mjs")

    proc, host, port, ws_path, stdout_lines, stderr_lines, wait_stdout = start_gjs_inspector(
        ["--inspect=127.0.0.1:0", "-m", str(script)]
    )
    try:
        wait_stdout("READY", wait_timeout=10.0)

        # Client 1 connects, sets breakpoint, hits Debugger.paused, then drops TCP abruptly!
        c1 = LiveCdpClient(host, port, ws_path)
        c1.call("Runtime.enable")
        c1.wait_event("Runtime.executionContextCreated")
        c1.call("Debugger.enable")
        parsed1 = c1.wait_event(
            "Debugger.scriptParsed",
            predicate=lambda p: p.get("url", "").endswith("disconnect_reconnect.mjs"),
        )
        c1.call("Debugger.setBreakpointByUrl", {"lineNumber": 10, "url": parsed1["url"]})
        paused = c1.wait_event("Debugger.paused")
        cf = paused["callFrames"][0]
        tick_at_pause = c1.call(
            "Debugger.evaluateOnCallFrame",
            {"callFrameId": cf["callFrameId"], "expression": "globalThis.tickCount"},
        )["result"]["value"]

        # Abrupt disconnect WITHOUT Debugger.resume -> V8 must auto-resume cleanly!
        c1.close(abrupt=True)

        # Confirm MainLoop auto-resumed and ticks advanced past tick_at_pause!
        wait_stdout(f"TICK={tick_at_pause + 2}", wait_timeout=10.0)

        # Client 2 reconnects to the SAME live process -> fresh session & full events!
        c2 = LiveCdpClient(host, port, ws_path)
        try:
            c2.call("Runtime.enable")
            ctx2 = c2.wait_event("Runtime.executionContextCreated")
            assert ctx2["context"]["id"] == 1, ctx2

            c2.call("Debugger.enable")
            parsed2 = c2.wait_event(
                "Debugger.scriptParsed",
                predicate=lambda p: p.get("url", "").endswith("disconnect_reconnect.mjs"),
            )
            assert parsed2["url"].endswith("disconnect_reconnect.mjs"), parsed2

            tick_after = c2.call(
                "Runtime.evaluate",
                {"expression": "globalThis.tickCount", "returnByValue": True},
            )["result"]["value"]
            assert tick_after >= tick_at_pause + 2, (tick_at_pause, tick_after)

            c2.call("Runtime.evaluate", {"expression": "globalThis.stopLoop()"})
        finally:
            c2.close()

        rc = proc.wait(timeout=10.0)
        assert rc == 0, f"rc={rc} stdout={stdout_lines} stderr={stderr_lines}"
        assert any("LOOP_DONE" in l for l in stdout_lines), stdout_lines
    finally:
        if proc.poll() is None:
            proc.kill()


def main():
    if not GJS_V8.exists():
        print(f"ERROR: gjs-v8 binary not found at {GJS_V8}", file=sys.stderr)
        sys.exit(2)

    tests = [
        ("1_inspect_brk_stepping_and_console", test_1_inspect_brk_stepping_and_console),
        ("2_breakpoints_by_url_and_debugger_stmt", test_2_breakpoints_by_url_and_debugger_stmt),
        ("3_live_glib_mainloop_attach", test_3_live_glib_mainloop_attach),
        ("4_heap_snapshot_streaming", test_4_heap_snapshot_streaming),
        ("5_disconnect_while_paused_and_reconnect", test_5_disconnect_while_paused_and_reconnect),
    ]

    passed = 0
    with tempfile.TemporaryDirectory(prefix="gjs_v8_cdp_") as td:
        tmpdir = Path(td)
        for name, fn in tests:
            t0 = time.perf_counter()
            fn(tmpdir)
            dt_ms = (time.perf_counter() - t0) * 1000.0
            print(f"[PASS] {name} ({dt_ms:.1f} ms)")
            passed += 1

    print(f"\nLIVE CDP SUITE: {passed}/{len(tests)} PASS (0 failures)")


if __name__ == "__main__":
    main()
