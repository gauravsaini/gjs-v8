# Performance, Snapshot & Stability Benchmark Report (v0.5.0)

Measured on Ubuntu 25.10 (`x86_64`) with release builds (`cargo build --release --workspace`, `cmake -DCMAKE_BUILD_TYPE=Release`). This report compares four runtimes:

- **System GJS 1.86.0** (`/usr/bin/gjs`, `JavaScript-C140.3.0`) — upstream baseline
- **GJS-V8 (`v8`)** — Google V8 `11.3.244.8-node.29` with ABI v4 Fast API (`v8::CFunction`), optional `gjs_v8_snapshot.bin`, Rust runtime manager, and deep `gjs-gi`
- **GJS-V8 (`spidermonkey`)** — Mozilla SpiderMonkey `140.3.0` with ABI v4 fast paths, Rust runtime manager, and deep `gjs-gi`
- **GJS-V8 (`gjs-legacy`)** — retained `libgjs.so.0` adapter

Raw JSON data is stored in [docs/benchmarks/results.json](results.json).

---

## 1. Startup, Execution Throughput, GI Overhead & Event-Loop Latency

| Benchmark | Metric | System GJS 1.86 | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) | GJS-V8 (`gjs-legacy`) |
| --- | --- | ---: | ---: | ---: | ---: |
| `startup_esm` | Cold ESM Startup (`wall_median_ms`) | 30.95 ms | **41.56 ms** | 19.47 ms | 32.04 ms |
| `gi_import_esm` | ESM GI Import `GLib+GObject+Gio` (`wall_median_ms`) | 40.41 ms | **44.83 ms** | 23.58 ms | 40.56 ms |
| `js_compute_5m` | JS 5M Integer Compute Loop (in-engine) | 6.449 ms | **5.835 ms** | 6.670 ms | 6.560 ms |
| `json_roundtrip_10k` | JSON Parse+Stringify x10,000 (in-engine) | 9.069 ms | **16.050 ms** | 9.171 ms | 9.127 ms |
| `gi_fn_10k` | GI `GLib.get_monotonic_time()` x10,000 | 1.834 ms | **1.933 ms** | 0.794 ms | 1.769 ms |
| `gobject_prop_10k` | GObject Property Get+Set x10,000 | 3.376 ms | **3.717 ms** | 1.325 ms | 3.355 ms |
| `gobject_signal_5k` | GObject Signal Emit x5,000 | 9.178 ms | **12.329 ms** | 5.807 ms | 9.085 ms |
| `event_loop_latency` | GLib 5 ms Timer Median Jitter (30 samples) | 0.169 ms | **0.120 ms** | 0.098 ms | 0.097 ms |
| `event_loop_latency` (p95) | GLib 5 ms Timer p95 Jitter (30 samples) | 0.205 ms | **0.133 ms** | 0.140 ms | 0.148 ms |

---

## 2. Resident Memory Consumption (Median Max RSS, KB)

| Workload | System GJS 1.86 | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) | GJS-V8 (`gjs-legacy`) |
| --- | ---: | ---: | ---: | ---: |
| `startup_esm` | 30,016 KB | **38,720 KB** | 24,000 KB | 30,332 KB |
| `gi_import_esm` | 31,716 KB | **40,556 KB** | 26,180 KB | 32,268 KB |
| `js_compute_5m` | 30,312 KB | **42,996 KB** | 25,480 KB | 30,916 KB |
| `gobject_prop_10k` | 31,760 KB | **44,816 KB** | 27,056 KB | 32,380 KB |

---

## 3. Isolate Overhead, GC Pauses & 50-Cycle Stability Stress Test

| Metric | GJS-V8 (`v8`) | GJS-V8 (`spidermonkey`) |
| --- | ---: | ---: |
| Isolate/Runtime Create Median | **2.063 ms** | 6.928 ms |
| Isolate/Runtime Destroy Median | **0.113 ms** | 0.572 ms |
| RSS Before -> After 10 Isolates | 25,132 -> 33,604 KB | 9,412 -> 21,060 KB |
| GC Pause Median (50k objs + 500 GObjects) | **4.912 ms** | 2.777 ms |
| GC Pause Max | **5.480 ms** | 3.868 ms |
| Heap Before -> After GC | 7,218,784 -> 841,320 B | 3,391,488 -> 446,464 B |
| 50-Cycle GI+Signal+MainLoop+GC Stress | **412.37 ms** (0 errors) | 523.26 ms (0 errors) |
| Stress RSS Start -> End (50 cycles) | 43,028 -> 43,200 KB (+172 KB) | 25,992 -> 26,156 KB (+164 KB) |

---

## 4. V8 Optional Startup Snapshot Comparison (`gjs_v8_snapshot.bin`)

Measured over 30 cold CLI invocations (`gjs-v8 --engine=v8 -c "1+1"`, 3 warmups) on Google V8 `11.3.244.8-node.29` (`libnode115`) with `build/adapters/gjs_v8_snapshot.bin` (`280,002` bytes):

| Cold Startup Mode | Median | Mean | Min | p95 |
| --- | ---: | ---: | ---: | ---: |
| **WITH `gjs_v8_snapshot.bin` (default)** | **38.79 ms** | **38.92 ms** | **38.15 ms** | **39.82 ms** |
| **WITHOUT snapshot (`GJS_V8_NO_SNAPSHOT=1`)** | 38.63 ms | 39.47 ms | 38.07 ms | 44.54 ms |

Ubuntu's `libnode.so.115` embeds V8's built-in snapshot directly in the shared library. Loading `gjs_v8_snapshot.bin` matches baseline median cold startup (`+0.16 ms`), lowers mean (`-0.55 ms`) and p95 (`-4.72 ms`) latency, and pre-initializes pure-JS runtime utilities (`__gjsV8Preinit`) with zero parse or compile cost at isolate creation.

---

## 5. Key Engineering Findings

1. **Fast GI and GObject Hot Paths Under Deep v0.5.0 Machinery:** Adding `vfunc_*` overrides, GObject toggle references, and deep GI marshalling preserved ABI v4 fast-path throughput. On V8, `gi_fn_10k` runs in `1.933 ms` and `gobject_prop_10k` drops to `3.717 ms` (faster than v0.4.0's `4.28 ms` and close to system GJS's `3.376 ms`). On SpiderMonkey, `gi_fn_10k` (`0.794 ms`), `gobject_prop_10k` (`1.325 ms`), and `gobject_signal_5k` (`5.807 ms`) are 1.6x to 2.5x faster than system GJS 1.86.
2. **Compute Throughput & Event-Loop Precision:** V8 TurboFan leads on `js_compute_5m` (`5.835 ms` vs `6.449 ms` on system GJS). Both V8 (`0.120 ms` median, `0.133 ms` p95) and SpiderMonkey (`0.098 ms` median, `0.140 ms` p95) beat system GJS (`0.169 ms` median, `0.205 ms` p95) on GLib timer jitter.
3. **Zero-V8 SpiderMonkey Efficiency:** In zero-V8 deployments (`gjs-v8` + `gjs-v8-engine-spidermonkey`), cold ESM startup is `19.47 ms` (1.59x faster than system GJS) with `24,000 KB` median RSS (6 MB lower than system GJS).
4. **Long-Lived Lifecycle Stability:** Both V8 (`412.37 ms`) and SpiderMonkey (`523.26 ms`) complete 50 consecutive isolate, GI, signal, MainLoop, GC, and teardown cycles with zero errors and flat RSS (`+172 KB` V8, `+164 KB` SpiderMonkey).
