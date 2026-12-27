# FOSS Multi-Provider V8, Startup Snapshots & Split Per-Engine Packaging (v0.5.0)

`gjs-v8` `0.5.0` removes any hard dependency on a single V8 build. Distributions and users can build or install **zero-V8 SpiderMonkey-only** deployments, **system `libnode`** V8 deployments, **standalone system `libv8`** deployments, or **custom standalone V8 12/13** builds.

---

## 1. FOSS Multi-Provider V8 CMake Configuration

`CMakeLists.txt` separates engine selection from V8 provider discovery.

### Engine Build Toggles

| CMake Option | Default | Description |
| --- | --- | --- |
| `-DGJS_BUILD_V8=ON\|OFF` | `ON` | Build `libgjs_adapter_v8.so` and optional `gjs_v8_mksnapshot` |
| `-DGJS_BUILD_SPIDERMONKEY=ON\|OFF` | `ON` | Build `libgjs_adapter_spidermonkey.so` (Mozilla SpiderMonkey 140) |
| `-DGJS_BUILD_GJS_LEGACY=ON\|OFF` | `ON` | Build `libgjs_adapter_gjs_legacy.so` (retained upstream `libgjs` 1.86) |
| `-DGJS_V8_BUILD_SNAPSHOT=ON\|OFF` | `ON` | Build `gjs_v8_mksnapshot` and generate `build/adapters/gjs_v8_snapshot.bin` when `GJS_BUILD_V8=ON` |
| `-DGJS_BUILD_ABI_TESTS=ON\|OFF` | `ON` | Build the engine-neutral C++ ABI conformance test runner (`build/tests/test_adapter_abi`) |

### V8 Provider Selection (`-DGJS_V8_PROVIDER`)

| Value | Resolution Strategy | Required Flags |
| --- | --- | --- |
| `auto` (default) | Uses `custom` if both `GJS_V8_INCLUDE_DIR` and `GJS_V8_LIB` are set. Otherwise tries standalone `system-v8`, then falls back to `system-libnode`. | None |
| `system-v8` | Searches `pkg-config v8` and standard paths for complete V8 headers (`v8.h`, `v8-version.h`, `v8-fast-api-calls.h`, `v8-inspector.h`, `v8-snapshot.h`, `libplatform/libplatform.h`) and `libv8` or `libv8_monolith` (plus optional `libv8_libplatform` and `libv8_libbase`). | None |
| `system-libnode` | Uses Debian/Ubuntu `libnode-dev` headers at `/usr/include/nodejs/deps/v8/include` and links `libnode`. | None |
| `custom` | Links a user-built V8 (such as V8 12/13 `libv8_monolith.a` or shared `libv8.so;libv8_libplatform.so;libv8_libbase.so`). | `-DGJS_V8_INCLUDE_DIR=<inc>` and `-DGJS_V8_LIB=<lib(s)>` |

> **Debian/Ubuntu `libnode-dev` Note:** Ubuntu `libnode-dev` creates a symlink `/usr/include/v8 -> /usr/include/node`. That directory omits `v8-fast-api-calls.h` and `v8-inspector.h`. `gjs_try_resolve_system_v8()` checks for all required headers, skips `/usr/include/v8`, and resolves `system-libnode` at `/usr/include/nodejs/deps/v8/include`.

### Compile/Link-Time V8 ABI Auto-Probe

`CMakeLists.txt` does not hardcode V8 ABI macros. At configure time, it runs three steps:

1. Reads `V8_MAJOR_VERSION` and `V8_MINOR_VERSION` from `v8-version.h`. Selects C++20 automatically when `V8_MAJOR_VERSION >= 13` (C++17 on V8 11 and 12).
2. Compiles, links, and runs `gjs_v8_abi_probe.cpp`, which calls `v8::V8::Initialize()`. That call exercises V8's built-in `kPointerCompression | k31BitSmis | kSandbox` check across candidate profiles:
   - Default (header-defined macros only)
   - `-DV8_COMPRESS_POINTERS -DV8_31BIT_SMIS_ON_64BIT_ARCH -DV8_ENABLE_SANDBOX` (standard standalone V8 12/13 64-bit default)
   - `-DV8_COMPRESS_POINTERS -DV8_31BIT_SMIS_ON_64BIT_ARCH` (pointer compression without sandbox)
3. Applies the verified ABI definitions to `gjs_adapter_v8` and `gjs_v8_mksnapshot`. Cross-compilation builds fall back to `try_compile` verification against target headers.

### Example Builds

#### Zero-V8 SpiderMonkey-Only Build

```bash
cmake -S . -B build-sm -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DGJS_BUILD_V8=OFF \
  -DGJS_BUILD_GJS_LEGACY=OFF
cmake --build build-sm
./build-sm/tests/test_adapter_abi ./build-sm/adapters/libgjs_adapter_spidermonkey.so
```

Verified result:
- `GJS-V8 V8 adapter: DISABLED (-DGJS_BUILD_V8=OFF)`
- Builds only `libgjs_adapter_spidermonkey.so` with zero V8 artifacts and zero `libnode`/`libv8` links.
- `ALL ABI TESTS PASSED: Mozilla SpiderMonkey (JavaScript-C140.3.0)` (`live handles: 0`).

#### Custom Standalone V8 12/13 Build

```bash
cmake -S . -B build-v8-custom -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DGJS_V8_PROVIDER=custom \
  -DGJS_V8_INCLUDE_DIR=/opt/v8/include \
  -DGJS_V8_LIB=/opt/v8/lib/libv8_monolith.a
cmake --build build-v8-custom
```

---

## 2. V8 11 / 12 / 13 C++ API Compatibility

`adapters/v8/v8_adapter.cpp` and `tools/v8_mksnapshot/v8_mksnapshot.cpp` guard V8 12 and V8 13 C++ API changes behind `#if V8_MAJOR_VERSION`. Both compile with **0 warnings** (`-Wall -Wextra -Wno-unused-parameter`) on V8 11.3 (`libnode115`):

| V8 API Surface | V8 11 (`< 12`) | V8 12 (`>= 12`) | V8 13 (`>= 13`) |
| --- | --- | --- | --- |
| `v8::ScriptOrigin` | `ScriptOrigin(iso, name, ...)` | `ScriptOrigin(name, ...)` (drops `Isolate*`) | `ScriptOrigin(name, ...)` |
| `v8::SnapshotCreator` | `SnapshotCreator(kExternalReferences)` | `SnapshotCreator(Isolate::CreateParams)` | `SnapshotCreator(Isolate::CreateParams)` |
| `v8::Isolate::CreateParams::external_references` | Set when snapshot attached | Always populated with `kExternalReferences` | Always populated with `kExternalReferences` |
| `v8::CFunction` receiver type | `v8::Local<v8::Object>` | `v8::Local<v8::Object>` | `v8::Local<v8::Value>` |
| `v8::FastApiCallbackOptions` fallback | `options.fallback = true` | `options.fallback = true` | Uses `options.isolate` directly (`fallback` removed in V8 13) |
| `<v8-debug.h>` include | Guarded via `__has_include` | Guarded via `__has_include` | Guarded via `__has_include` |
| C++ language standard | C++17 | C++17 | C++20 (auto-selected by CMake) |

---

## 3. Optional V8 Startup Snapshots (`gjs_v8_mksnapshot`)

When `GJS_BUILD_V8=ON` and `GJS_V8_BUILD_SNAPSHOT=ON` (default), CMake builds `build/tools/gjs_v8_mksnapshot` and runs it to create `build/adapters/gjs_v8_snapshot.bin`.

### Snapshot Container Format (`adapters/v8/v8_snapshot_format.hpp`)

```text
Offset  Size  Field
0       8     Magic bytes: "GJSV8SN1"
8       4     Format version (uint32 LE, value 1)
12      4     V8 ABI flags bitmask (V8_COMPRESS_POINTERS | V8_ENABLE_SANDBOX | V8_31BIT_SMIS | sizeof(void*))
16      4     version_len (uint32 LE)
20      4     blob_size (uint32 LE)
24      V     Exact ASCII bytes of v8::V8::GetVersion() (for example "11.3.244.8-node.29")
24+V    B     Raw v8::StartupData bytes from v8::SnapshotCreator::CreateBlob()
```

The snapshot warms ES built-ins (`Object`, `Array`, `Map`, `Set`, `JSON`, `RegExp`, `Uint8Array`) and installs frozen, **non-enumerable** pure-JS utilities on `globalThis` (`__gjsV8Snapshot` and `__gjsV8Preinit`). Because these properties are non-enumerable, `Object.keys(globalThis)` stays identical to stock V8 and upstream GJS.

### Runtime Loading & Silent Fallback

`adapters/v8/v8_adapter.cpp` controls snapshot loading at runtime:

- **Default lookup:** Resolves `gjs_v8_snapshot.bin` next to `libgjs_adapter_v8.so` via `dladdr()`.
- **Path override:** `GJS_V8_SNAPSHOT_PATH=/path/to/snapshot.bin` overrides the default path.
- **Disable toggle:** `GJS_V8_NO_SNAPSHOT=1` (or `true`/`yes`) skips snapshot loading.
- **Silent fallback:** Validates container magic, format version, ABI bitmask, exact `v8::V8::GetVersion()` string match, and `v8::StartupData::IsValid()`. If the file is absent, unreadable, corrupt, or built for a different V8 version or ABI, the adapter falls back silently to V8's built-in startup data with zero errors.

### Verification & Cold Startup Measurements

Environment: Ubuntu 25.10 (`x86_64`), Google V8 `11.3.244.8-node.29` (`libnode115`), snapshot size `280,002` bytes (~274 KB).

| Verification Check | Result |
| --- | --- |
| `./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so` (snapshot ON) | **PASS** (`live handles: 0`) |
| `GJS_V8_NO_SNAPSHOT=1 ./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so` | **PASS** (`live handles: 0`) |
| `GJS_V8_SNAPSHOT_PATH=/nonexistent/missing.bin` | **PASS** (silent fallback, `typeof __gjsV8Snapshot === "undefined"`) |
| Corrupt magic bytes (`BADMAGIC...`) | **PASS** (silent fallback, zero stderr) |
| Version-mismatched `V8::GetVersion()` byte flip | **PASS** (silent fallback, zero stderr) |

| Cold Startup Benchmark | WITH `gjs_v8_snapshot.bin` | WITHOUT (`GJS_V8_NO_SNAPSHOT=1`) | Delta |
| --- | --- | --- | --- |
| CLI startup (`gjs-v8 --engine=v8 -c "1+1"`, 30 runs) | **38.79 ms** median (38.92 ms mean, 38.15 ms min, 39.82 ms p95) | **38.63 ms** median (39.47 ms mean, 38.07 ms min, 44.54 ms p95) | +0.16 ms median / -0.55 ms mean / -4.72 ms p95 |
| Fresh `Isolate + Context + eval("1+1")` (50 isolates) | **2.031 ms** median (2.033 ms mean, 1.939 ms min) | **1.953 ms** median (1.948 ms mean, 1.861 ms min) | +0.078 ms |

---

## 4. Split Per-Engine Debian Packaging (v0.5.0)

`scripts/build_deb.sh` and `packaging/debian/control` build **5 independent `.deb` packages** under `dist-stage/`:

| Package | Size (`amd64`) | Contents | Engine Dependencies |
| --- | --- | --- | --- |
| `gjs-v8_0.5.0_amd64.deb` | ~747 KB | `/usr/bin/gjs-v8`, `/usr/lib/gjs-v8/libgjs_v8_embed.so`, `/usr/lib/gjs-v8/libgjs_v8_compat.so` | **None** in `Depends:`; `Recommends: gjs-v8-engine-v8 \| gjs-v8-engine-spidermonkey`; `Suggests: gjs-v8-engine-legacy` |
| `gjs-v8-engine-v8_0.5.0_amd64.deb` | ~122 KB | `/usr/lib/gjs-v8/adapters/libgjs_adapter_v8.so`, `/usr/lib/gjs-v8/adapters/gjs_v8_snapshot.bin` | `Depends: gjs-v8 (= 0.5.0-1), libnode115 \| libv8`; `Provides: gjs-v8-engine` |
| `gjs-v8-engine-spidermonkey_0.5.0_amd64.deb` | ~78 KB | `/usr/lib/gjs-v8/adapters/libgjs_adapter_spidermonkey.so` | `Depends: gjs-v8 (= 0.5.0-1), libmozjs-140-0`; `Provides: gjs-v8-engine` |
| `gjs-v8-engine-legacy_0.5.0_amd64.deb` | ~7.0 KB | `/usr/lib/gjs-v8/adapters/libgjs_adapter_gjs_legacy.so` | `Depends: gjs-v8 (= 0.5.0-1), libgjs0`; `Provides: gjs-v8-engine` |
| `gjs-v8-dev_0.5.0_amd64.deb` | ~7.4 KB | `/usr/include/gjs-v8/{gjs_engine_abi.h,gjs_engine_cpp.hpp,gjs_v8_embed.h}`, `/usr/lib/pkgconfig/gjs-v8.pc` (`0.5.0`) | `Depends: gjs-v8 (= 0.5.0-1)` |

### Isolated Package Smoke Tests (Automated in `scripts/build_deb.sh`)

1. **Zero-V8 Extraction (`gjs-v8` + `gjs-v8-engine-spidermonkey` ONLY):**
   - Verifies `libgjs_adapter_v8.so` and `gjs_v8_snapshot.bin` are absent.
   - Verifies `ldd` on `gjs-v8`, `libgjs_v8_embed.so`, `libgjs_v8_compat.so`, and `libgjs_adapter_spidermonkey.so` shows zero `libnode` or `libv8` links.
   - Runs `gjs-v8 --engine=spidermonkey --version` and `m1_smoke.mjs` from `/tmp`: **PASS**.
2. **V8 Extraction (`gjs-v8` + `gjs-v8-engine-v8` + `gjs-v8-dev` ONLY):**
   - Verifies SpiderMonkey and legacy adapters are absent.
   - Runs `gjs-v8 --engine=v8 --version` and `m1_smoke.mjs` both with `gjs_v8_snapshot.bin` (`__gjsV8Snapshot.preinitialized === true`) and with `GJS_V8_NO_SNAPSHOT=1` (`typeof __gjsV8Snapshot === "undefined"`): **PASS**.
   - Verifies `pkg-config --modversion gjs-v8` returns `0.5.0`: **PASS**.

---

## 5. Verified V8 14.6 (`libnode.so.147`) Provider and 4-Way Results

We compiled `libgjs_adapter_v8.so` and `gjs_v8_snapshot.bin` against Linuxbrew Node 26.15.1 (`V8 14.6.202.34-node.59`, `libnode.so.147`) using `-DGJS_V8_PROVIDER=custom`. CMake selected C++20 automatically, detected `V8_COMPRESS_POINTERS=OFF` and `V8_ENABLE_SANDBOX=OFF`, and produced zero compiler warnings. The same `target/release/gjs-v8` binary loaded the V8 14.6 plugin with zero Rust or GI recompilation.

### V8 14.6 Parity Verification

- `./build-v8-14/tests/test_adapter_abi`: **PASS** with snapshot (`447,483` bytes) and with `GJS_V8_NO_SNAPSHOT=1` (`live handles: 0`).
- `scripts/run_compat_suite.py`: **75/75 parity checks + 4/4 CLI checks PASS**.
- `scripts/run_upstream_gjs_tests.py`: **14/14 suites, 200/200 specs PASS**.
- `scripts/validate_ubuntu_gnome.py`: **Suites A+B1+B2+D ALL PASS** and **16/16** oracle-passing GNOME 49 user extensions PASS.

### 4-Way Benchmark Highlights (`docs/benchmarks/v8-11-vs-v8-14.md`)

- **Cold ESM startup**: V8 14.6 runs in `28.47 ms` versus `29.00 ms` for System GJS 1.86 and `40.14 ms` for V8 11.3.
- **Cold GI import (`GLib+GObject+Gio`)**: V8 14.6 runs in `34.25 ms` versus `39.31 ms` for System GJS 1.86 and `44.31 ms` for V8 11.3.
- **Warmed JS 50M integer loop**: V8 14.6 runs in `36.34 ms` versus `101.52 ms` for System GJS 1.86 (**2.79x faster**).
- **Warmed JSON round-trip x50,000**: V8 14.6 runs in `33.43 ms` versus `43.01 ms` for System GJS 1.86 and `68.81 ms` for V8 11.3 (**2.06x faster** than V8 11.3).
- **Warmed GObject property get+set x100,000**: With O(1) internal-field native slots, V8 11.3 runs in `13.40 ms` and SpiderMonkey 140 runs in `11.00 ms`, versus `36.17 ms` for System GJS 1.86 (**2.70x–3.29x faster**).

See [v8-11-vs-v8-14.md](benchmarks/v8-11-vs-v8-14.md) for the complete 4-way tables and build command.
