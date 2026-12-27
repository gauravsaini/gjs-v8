# Performance, Memory & Stability Benchmark Report (v0.3.0 / M7 ABI v3 Fast API)

Measured on Ubuntu 25.10 (`x86_64`), release builds (`cargo build --release`), comparing:
- **System GJS 1.86.0** (`/usr/bin/gjs`, `JavaScript-C140.3.0`) — baseline
- **GJS-V8 (`v8`)** — Google V8 `11.3.244.8` + ABI v3 V8 Fast API (`v8::CFunction`) + Rust runtime manager + engine-neutral GI
- **GJS-V8 (`spidermonkey`)** — Mozilla SpiderMonkey `140.3.0` + ABI v3 fast paths + Rust runtime manager + engine-neutral GI
- **GJS-V8 (`gjs-legacy`)** — retained `libgjs.so.0` adapter

## 1. Startup, Execution Throughput, GI Overhead & Event-Loop Latency

| Benchmark | Metric | System GJS 1.86 | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) | GJS-V8 (`gjs-legacy`) |
|---|---|---:|---:|---:|---:|
| `startup_esm` | Cold ESM Startup (`wall_median_ms`) | 30.92 ms | **40.23 ms** | 18.21 ms | 32.21 ms |
| `gi_import_esm` | ESM GI Import `GLib+GObject+Gio` (`wall_median_ms`) | 40.01 ms | **46.94 ms** | 19.82 ms | 40.59 ms |
| `js_compute_5m` | JS 5M Integer Compute Loop (in-engine) | 6.571 ms | **5.595 ms** | 6.626 ms | 6.458 ms |
| `json_roundtrip_10k` | JSON Parse+Stringify x10,000 (in-engine) | 9.212 ms | **15.805 ms** | 9.448 ms | 9.091 ms |
| `gi_fn_10k` | GI `GLib.get_monotonic_time()` x10,000 | 1.797 ms | **2.243 ms** | 1.72 ms | 1.782 ms |
| `gobject_prop_10k` | GObject Property Get+Set x10,000 | 3.354 ms | **4.241 ms** | 6.839 ms | 3.398 ms |
| `gobject_signal_5k` | GObject Signal Emit x5,000 | 9.376 ms | **10.298 ms** | 8.562 ms | 8.781 ms |
| `event_loop_latency` | GLib 5ms Timer Median Jitter (30 samples) | 0.168 ms | **0.113 ms** | 0.102 ms | 0.099 ms |

## 2. Resident Memory Consumption (Median Max RSS, KB)

| Workload | System GJS 1.86 | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) | GJS-V8 (`gjs-legacy`) |
|---|---:|---:|---:|---:|
| `startup_esm` | 29,972 KB | **38,996 KB** | 23,424 KB | 30,216 KB |
| `gi_import_esm` | 31,692 KB | **39,884 KB** | 24,468 KB | 32,176 KB |
| `js_compute_5m` | 30,240 KB | **43,040 KB** | 25,092 KB | 30,748 KB |
| `gobject_prop_10k` | 31,808 KB | **44,272 KB** | 25,948 KB | 32,228 KB |

## 3. Isolate Overhead, GC Pauses & 50-Cycle Stability Stress Test

| Metric | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---:|---:|
| Isolate/Runtime Create Median | **2.074 ms** | 6.921 ms |
| Isolate/Runtime Destroy Median | **0.111 ms** | 0.557 ms |
| RSS Before -> After 10 Isolates | 25,048 -> 33,580 KB | 9,340 -> 20,924 KB |
| GC Pause Median (50k objs + 500 GObjects) | **4.546 ms** | 2.523 ms |
| GC Pause Max | **5.149 ms** | 4.464 ms |
| Heap Before -> After GC | 7,141,032 -> 746,032 B | 3,338,240 -> 348,160 B |
| 50-Cycle GI+Signal+MainLoop+GC Stress | **319.76 ms** (0 errors) | 452.67 ms (0 errors) |
| Stress RSS Start -> End (50 cycles) | 42,212 -> 42,276 KB | 24,920 -> 25,116 KB |

## 4. Key Engineering Findings

1. **M7 ABI v3 V8 Fast API (`v8::CFunction`) & Zero-Handle Primitive Fast Paths**: Wiring zero-arg `INT64` GI leaf calls directly to V8 Fast API (`v8::CFunction::Make`) and direct C `bool`/`i32`/`f64` GObject property accessors + fused `WeakRef` signal dispatch slashed GI/GObject/signal latency by an additional **2.5x–5.9x** over v0.2.0 (and **6.5x–14.7x** over M1): `gi_fn_10k` dropped from `7.50 ms -> 2.24 ms` on V8 (`1.72 ms` on SpiderMonkey, faster than system GJS's `1.80 ms`), `gobject_prop_10k` dropped from `25.01 ms -> 4.24 ms` on V8 (5.9x faster), and `gobject_signal_5k` dropped from `26.16 ms -> 10.30 ms` on V8 (`8.56 ms` on SpiderMonkey, faster than system GJS's `9.38 ms`).
2. **Lazy GI Namespace Resolution & Event-Loop Latency**: On-demand GI namespace resolution via JS Proxy keeps SpiderMonkey ESM GI import startup 2x faster than system GJS (`19.82 ms` vs `40.01 ms`, V8 `46.94 ms`) while achieving `0.11 ms` (V8) and `0.10 ms` (SpiderMonkey) median GLib 5ms timer jitter (faster than system GJS `0.17 ms`).
3. **JS Compute & 50-Cycle Stability**: V8 TurboFan leads on pure JS integer compute (`5.60 ms` vs `6.57 ms` system GJS), and both V8 and SpiderMonkey pass 50 consecutive full lifecycle cycles (isolate create -> GI load -> 20x GObject property/signal cycles -> MainLoop -> full GC -> teardown) with zero crashes and flat RSS (`+64 KB` V8, `+196 KB` SpiderMonkey).
