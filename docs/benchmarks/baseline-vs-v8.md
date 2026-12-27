# Performance, Memory & Stability Benchmark Report (v0.3.0 / M7 ABI v3 Fast API)

Measured on Ubuntu 25.10 (`x86_64`), release builds (`cargo build --release`), comparing:
- **System GJS 1.86.0** (`/usr/bin/gjs`, `JavaScript-C140.3.0`) — baseline
- **GJS-V8 (`v8`)** — Google V8 `11.3.244.8` + ABI v3 V8 Fast API (`v8::CFunction`) + Rust runtime manager + engine-neutral GI
- **GJS-V8 (`spidermonkey`)** — Mozilla SpiderMonkey `140.3.0` + ABI v3 fast paths + Rust runtime manager + engine-neutral GI
- **GJS-V8 (`gjs-legacy`)** — retained `libgjs.so.0` adapter

## 1. Startup, Execution Throughput, GI Overhead & Event-Loop Latency

| Benchmark | Metric | System GJS 1.86 | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) | GJS-V8 (`gjs-legacy`) |
|---|---|---:|---:|---:|---:|
| `startup_esm` | Cold ESM Startup (`wall_median_ms`) | 29.61 ms | **39.21 ms** | 17.96 ms | 31.54 ms |
| `gi_import_esm` | ESM GI Import `GLib+GObject+Gio` (`wall_median_ms`) | 41.34 ms | **41.23 ms** | 20.29 ms | 40.6 ms |
| `js_compute_5m` | JS 5M Integer Compute Loop (in-engine) | 6.445 ms | **5.506 ms** | 6.71 ms | 6.561 ms |
| `json_roundtrip_10k` | JSON Parse+Stringify x10,000 (in-engine) | 9.097 ms | **15.832 ms** | 9.584 ms | 9.751 ms |
| `gi_fn_10k` | GI `GLib.get_monotonic_time()` x10,000 | 1.828 ms | **2.082 ms** | 1.742 ms | 1.776 ms |
| `gobject_prop_10k` | GObject Property Get+Set x10,000 | 3.561 ms | **4.367 ms** | 6.965 ms | 3.449 ms |
| `gobject_signal_5k` | GObject Signal Emit x5,000 | 9.166 ms | **10.573 ms** | 8.621 ms | 9.291 ms |
| `event_loop_latency` | GLib 5ms Timer Median Jitter (30 samples) | 0.108 ms | **0.1 ms** | 0.1 ms | 0.117 ms |

## 2. Resident Memory Consumption (Median Max RSS, KB)

| Workload | System GJS 1.86 | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) | GJS-V8 (`gjs-legacy`) |
|---|---:|---:|---:|---:|
| `startup_esm` | 29,840 KB | **38,728 KB** | 23,236 KB | 30,232 KB |
| `gi_import_esm` | 31,728 KB | **39,896 KB** | 24,460 KB | 32,276 KB |
| `js_compute_5m` | 30,384 KB | **43,020 KB** | 25,044 KB | 30,748 KB |
| `gobject_prop_10k` | 31,724 KB | **44,124 KB** | 25,968 KB | 32,240 KB |

## 3. Isolate Overhead, GC Pauses & 50-Cycle Stability Stress Test

| Metric | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
|---|---:|---:|
| Isolate/Runtime Create Median | **1.903 ms** | 7.137 ms |
| Isolate/Runtime Destroy Median | **0.101 ms** | 0.586 ms |
| RSS Before -> After 10 Isolates | 25,056 -> 33,592 KB | 9,452 -> 21,052 KB |
| GC Pause Median (50k objs + 500 GObjects) | **4.021 ms** | 2.626 ms |
| GC Pause Max | **4.541 ms** | 4.642 ms |
| Heap Before -> After GC | 6,953,512 -> 746,032 B | 3,338,240 -> 348,160 B |
| 50-Cycle GI+Signal+MainLoop+GC Stress | **310.68 ms** (0 errors) | 453.1 ms (0 errors) |
| Stress RSS Start -> End (50 cycles) | 42,068 -> 42,164 KB | 24,948 -> 25,096 KB |

## 4. Key Engineering Findings

1. **M7 ABI v3 V8 Fast API (`v8::CFunction`) & Zero-Handle Primitive Fast Paths**: Wiring zero-arg `INT64` GI leaf calls directly to V8 Fast API (`v8::CFunction::Make`) and direct C `bool`/`i32`/`f64` GObject property accessors + fused `WeakRef` signal dispatch slashed GI/GObject/signal latency by an additional **2.5x–5.7x** over v0.2.0 (and **6.3x–14.3x** over M1): `gi_fn_10k` dropped from `7.50 ms -> 2.08 ms` on V8 (`1.74 ms` on SpiderMonkey, faster than system GJS's `1.83 ms`), `gobject_prop_10k` dropped from `25.01 ms -> 4.37 ms` on V8 (5.7x faster), and `gobject_signal_5k` dropped from `26.16 ms -> 10.57 ms` on V8 (`8.62 ms` on SpiderMonkey, faster than system GJS's `9.17 ms`).
2. **Lazy GI Namespace Resolution & Event-Loop Latency**: On-demand GI namespace resolution via JS Proxy keeps ESM GI import startup competitive with or 2x faster than system GJS (`41.23 ms` V8, `20.29 ms` SpiderMonkey vs `41.34 ms` system GJS) while achieving `0.10 ms` median GLib 5ms timer jitter on both V8 and SpiderMonkey.
3. **JS Compute & 50-Cycle Stability**: V8 TurboFan leads on pure JS integer compute (`5.51 ms` vs `6.45 ms` system GJS), and both V8 and SpiderMonkey pass 50 consecutive full lifecycle cycles (isolate create -> GI load -> 20x GObject property/signal cycles -> MainLoop -> full GC -> teardown) with zero crashes and flat RSS (`+96 KB` V8, `+148 KB` SpiderMonkey).
