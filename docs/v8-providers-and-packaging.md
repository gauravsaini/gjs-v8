# FOSS Multi-Provider V8, Startup Snapshots & Split Per-Engine Packaging (`v0.5.0`)

`gjs-v8` `0.5.0` decouples the runtime from any single V8 distribution and allows Linux distributions and end users to build or install **zero-V8 SpiderMonkey-only** deployments, **system `libnode`** V8 deployments, **standalone system `libv8`** deployments, or **custom standalone V8 12/13** builds.

---

## 1. FOSS Multi-Provider V8 CMake Configuration

`CMakeLists.txt` exposes two orthogonal axes: independent per-engine opt-in toggles and a FOSS multi-provider V8 selector.

### Engine Build Toggles

| CMake Option | Default | Description |
| --- | --- | --- |
| `-DGJS_BUILD_V8=ON\|OFF` | `ON` | Build `libgjs_adapter_v8.so` (and optionally `gjs_v8_mksnapshot`) |
| `-DGJS_BUILD_SPIDERMONKEY=ON\|OFF` | `ON` | Build `libgjs_adapter_spidermonkey.so` (Mozilla SpiderMonkey 140) |
| `-DGJS_BUILD_GJS_LEGACY=ON\|OFF` | `ON` | Build `libgjs_adapter_gjs_legacy.so` (retained upstream `libgjs` 1.86) |
| `-DGJS_V8_BUILD_SNAPSHOT=ON\|OFF` | `ON` | Build `gjs_v8_mksnapshot` and generate `build/adapters/gjs_v8_snapshot.bin` when `GJS_BUILD_V8=ON` |
| `-DGJS_BUILD_ABI_TESTS=ON\|OFF` | `ON` | Build the engine-neutral C++ ABI conformance test runner (`build/tests/test_adapter_abi`) |

### V8 Provider Selection (`-DGJS_V8_PROVIDER`)

| Value | Resolution Strategy | Required Flags |
| --- | --- | --- |
| `auto` (default) | Uses `custom` if both `GJS_V8_INCLUDE_DIR` and `GJS_V8_LIB` are set; else tries standalone `system-v8`; else falls back to `system-libnode`. | None |
| `system-v8` | Searches `pkg-config v8` and standard include/lib paths for a complete standalone V8 header set (`v8.h`, `v8-version.h`, `v8-fast-api-calls.h`, `v8-inspector.h`, `v8-snapshot.h`, `libplatform/libplatform.h`) and `libv8` / `libv8_monolith` (+ optional `libv8_libplatform`, `libv8_libbase`). | None |
| `system-libnode` | Uses Debian/Ubuntu `libnode-dev` full V8 headers at `/usr/include/nodejs/deps/v8/include` and links against `libnode`. | None |
| `custom` | Links against any user-built standalone V8 (e.g., V8 12/13 `libv8_monolith.a` or shared `libv8.so;libv8_libplatform.so;libv8_libbase.so`). | `-DGJS_V8_INCLUDE_DIR=<inc>` and `-DGJS_V8_LIB=<lib(s)>` |

> **Debian/Ubuntu `libnode-dev` Note:** On Ubuntu 25.10, `libnode-dev` installs a compatibility symlink `/usr/include/v8 -> /usr/include/node`, which omits `v8-fast-api-calls.h` and `v8-inspector.h`. Because `gjs_try_resolve_system_v8()` requires the complete V8 header set (`v8-fast-api-calls.h`, `v8-inspector.h`, `v8-snapshot.h`), `GJS_V8_PROVIDER=auto` skips the incomplete `/usr/include/v8` symlink and cleanly resolves `system-libnode` at `/usr/include/nodejs/deps/v8/include`.

### Compile/Link-Time V8 ABI Auto-Probe

Instead of hardcoding V8 build macros, `CMakeLists.txt` probes the resolved V8 headers and library at configure time:

1. Parses `V8_MAJOR_VERSION` and `V8_MINOR_VERSION` from `v8-version.h`, automatically switching the V8 C++ targets to C++20 when `V8_MAJOR_VERSION >= 13` (C++17 on V8 11/12).
2. Compiles, links, and executes a small probe (`gjs_v8_abi_probe.cpp`) that invokes `v8::V8::Initialize()` — which exercises V8's own built-in `kPointerCompression | k31BitSmis | kSandbox` ABI verifier — against candidate macro profiles:
   - Default (header-defined macros only)
   - `-DV8_COMPRESS_POINTERS -DV8_31BIT_SMIS_ON_64BIT_ARCH -DV8_ENABLE_SANDBOX` (standard standalone V8 12/13 64-bit default)
   - `-DV8_COMPRESS_POINTERS -DV8_31BIT_SMIS_ON_64BIT_ARCH` (pointer compression without sandbox)
3. Applies the verified ABI definitions identically to both `gjs_adapter_v8` and `gjs_v8_mksnapshot`. Cross-compilation builds fall back to `try_compile` verification against the target sysroot headers.

### Example Builds

#### Zero-V8 SpiderMonkey-Only Build (No V8 or `libnode` Required)

```bash
cmake -S . -B build-sm -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DGJS_BUILD_V8=OFF \
  -DGJS_BUILD_GJS_LEGACY=OFF
cmake --build build-sm
./build-sm/tests/test_adapter_abi ./build-sm/adapters/libgjs_adapter_spidermonkey.so
```

Verified output:
- `GJS-V8 V8 adapter: DISABLED (-DGJS_BUILD_V8=OFF)`
- Produces only `libgjs_adapter_spidermonkey.so` (zero V8 `.so`, zero snapshot, zero `libnode`/`libv8` links).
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

`adapters/v8/v8_adapter.cpp` and `tools/v8_mksnapshot/v8_mksnapshot.cpp` guard V8 12 and V8 13 C++ API shifts behind `#if V8_MAJOR_VERSION` while compiling with **0 warnings** (`-Wall -Wextra -Wno-unused-parameter`) on Ubuntu 25.10 V8 11.3 (`libnode115`):

| V8 API Surface | V8 11 (`< 12`) | V8 12 (`>= 12`) | V8 13 (`>= 13`) |
| --- | --- | --- | --- |
| `v8::ScriptOrigin` | `ScriptOrigin(iso, name, ...)` | `ScriptOrigin(name, ...)` (dropped `Isolate*` param) | `ScriptOrigin(name, ...)` |
| `v8::SnapshotCreator` | `SnapshotCreator(kExternalReferences)` | `SnapshotCreator(Isolate::CreateParams)` | `SnapshotCreator(Isolate::CreateParams)` |
| `v8::Isolate::CreateParams::external_references` | Set when snapshot attached | Always populated with `kExternalReferences` | Always populated with `kExternalReferences` |
| `v8::CFunction` receiver type | `v8::Local<v8::Object>` | `v8::Local<v8::Object>` | `v8::Local<v8::Value>` |
| `v8::FastApiCallbackOptions` fallback | `options.fallback = true` | `options.fallback = true` | Uses `options.isolate` directly (`fallback` removed in V8 13) |
| `<v8-debug.h>` include | Included when `__has_include(<v8-debug.h>)` | Guarded via `__has_include` | Guarded via `__has_include` |
| C++ language standard | C++17 | C++17 | C++20 (auto-selected by CMake) |

---

## 3. Optional V8 Startup Snapshots (`gjs_v8_mksnapshot`)

When `GJS_BUILD_V8=ON` and `GJS_V8_BUILD_SNAPSHOT=ON` (default), CMake builds `build/tools/gjs_v8_mksnapshot` and runs it automatically to generate `build/adapters/gjs_v8_snapshot.bin`.

### Snapshot Container Format (`adapters/v8/v8_snapshot_format.hpp`)

```text
Offset  Size  Field
0       8     Magic bytes: "GJSV8SN1"
8       4     Format version (uint32 LE, currently 1)
12      4     V8 ABI flags bitmask (V8_COMPRESS_POINTERS | V8_ENABLE_SANDBOX | V8_31BIT_SMIS | sizeof(void*))
16      4     version_len (uint32 LE)
20      4     blob_size (uint32 LE)
24      V     Exact ASCII bytes of v8::V8::GetVersion() (e.g., "11.3.244.8-node.29")
24+V    B     Raw v8::StartupData blob bytes produced by v8::SnapshotCreator::CreateBlob()
```

The snapshot pre-warms ES built-ins (`Object`, `Array`, `Map`, `Set`, `JSON`, `RegExp`, `Uint8Array`) and installs frozen, **non-enumerable** pure-JS utilities on `globalThis` (`__gjsV8Snapshot` and `__gjsV8Preinit`: `utf8Encode`, `utf8Decode`, `toCamelCase`, `toKebabCase`, `escapeRegExp`, `createSignalRegistry`) so `Object.keys(globalThis)` remains identical to stock V8 / upstream GJS.

### Runtime Loading & Silent Fallback

In `adapters/v8/v8_adapter.cpp`:
- **Default lookup:** Resolves `gjs_v8_snapshot.bin` next to `libgjs_adapter_v8.so` via `dladdr()`.
- **Path override:** `GJS_V8_SNAPSHOT_PATH=/path/to/snapshot.bin` overrides the lookup path.
- **Disable toggle:** `GJS_V8_NO_SNAPSHOT=1` (or `true`/`yes`) skips snapshot loading completely.
- **Safety & fallback:** Validates container magic, format version, ABI bitmask, exact `v8::V8::GetVersion()` string match, and `v8::StartupData::IsValid()`. If the file is missing, unreadable, corrupt, or built for a different V8 version/ABI, the adapter falls back **silently** to V8's built-in startup data with zero errors or stderr noise.

### Snapshot Verification & Cold Startup Measurements

Environment: Ubuntu 25.10 (`x86_64`), Google V8 `11.3.244.8-node.29` (`libnode115`), snapshot size `280,002` bytes (~274 KB).

| Verification Check | Result |
| --- | --- |
| `./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so` (snapshot ON) | **PASS** (`live handles: 0`) |
| `GJS_V8_NO_SNAPSHOT=1 ./build/tests/test_adapter_abi ./build/adapters/libgjs_adapter_v8.so` | **PASS** (`live handles: 0`) |
| `GJS_V8_SNAPSHOT_PATH=/nonexistent/missing.bin` | **PASS** (silent fallback, `typeof __gjsV8Snapshot === "undefined"`) |
| Corrupt magic bytes (`BADMAGIC...`) | **PASS** (silent fallback, zero stderr) |
| Version-mismatched `V8::GetVersion()` byte flip | **PASS** (silent fallback, zero stderr) |
| `xvfb-run -a cargo test --workspace -- --test-threads=1` (snapshot ON) | **PASS** (27/27 tests) |

| Cold Startup Benchmark | WITH `gjs_v8_snapshot.bin` | WITHOUT (`GJS_V8_NO_SNAPSHOT=1`) | Delta |
| --- | --- | --- | --- |
| CLI process startup (`gjs-v8 --engine=v8 -c "1+1"`, 30 runs) | **38.82 ms** median (39.79 ms mean, 38.17 ms min, 42.78 ms p95) | **38.56 ms** median (40.14 ms mean, 37.91 ms min, 44.35 ms p95) | +0.26 ms median / -0.35 ms mean (parity) |
| Fresh `Isolate + Context + eval("1+1")` (50 isolates) | **2.031 ms** median (2.033 ms mean, 1.939 ms min) | **1.953 ms** median (1.948 ms mean, 1.861 ms min) | +0.078 ms |
| Fresh `Isolate + Context + preinit utils` (50 isolates) | **2.287 ms** median (2.348 ms mean, 2.154 ms min) | **2.197 ms** median (2.253 ms mean, 2.114 ms min) | +0.090 ms |

*Interpretation:* Ubuntu's `libnode.so.115` already compiles V8's base snapshot directly into the shared library, so a small ~274 KB custom snapshot matches baseline cold startup within noise (~0.08 ms per isolate) while verifying the full snapshot creation, version-checking, and deserialization pipeline. The snapshot infrastructure becomes a net startup win as larger pure-JS runtime/polyfill payloads are folded into `gjs_v8_mksnapshot` or when targeting standalone V8 builds configured with external startup data.

---

## 4. Split Per-Engine Debian Packaging (`v0.5.0`)

`scripts/build_deb.sh` and `packaging/debian/control` split `gjs-v8` into **5 independent `.deb` packages** under `dist-stage/`:

| Package | Size (`amd64`) | Contents | Engine Dependencies |
| --- | --- | --- | --- |
| `gjs-v8_0.5.0_amd64.deb` | ~642 KB | `/usr/bin/gjs-v8`, `/usr/lib/gjs-v8/libgjs_v8_embed.so`, `/usr/lib/gjs-v8/libgjs_v8_compat.so` | **None** in `Depends:`; `Recommends: gjs-v8-engine-v8 \| gjs-v8-engine-spidermonkey`; `Suggests: gjs-v8-engine-legacy` |
| `gjs-v8-engine-v8_0.5.0_amd64.deb` | ~122 KB | `/usr/lib/gjs-v8/adapters/libgjs_adapter_v8.so`, `/usr/lib/gjs-v8/adapters/gjs_v8_snapshot.bin` | `Depends: gjs-v8 (= 0.5.0-1), libnode115 \| libv8`; `Provides: gjs-v8-engine` |
| `gjs-v8-engine-spidermonkey_0.5.0_amd64.deb` | ~78 KB | `/usr/lib/gjs-v8/adapters/libgjs_adapter_spidermonkey.so` | `Depends: gjs-v8 (= 0.5.0-1), libmozjs-140-0`; `Provides: gjs-v8-engine` |
| `gjs-v8-engine-legacy_0.5.0_amd64.deb` | ~6.9 KB | `/usr/lib/gjs-v8/adapters/libgjs_adapter_gjs_legacy.so` | `Depends: gjs-v8 (= 0.5.0-1), libgjs0`; `Provides: gjs-v8-engine` |
| `gjs-v8-dev_0.5.0_amd64.deb` | ~6.8 KB | `/usr/include/gjs-v8/{gjs_engine_abi.h,gjs_engine_cpp.hpp,gjs_v8_embed.h}`, `/usr/lib/pkgconfig/gjs-v8.pc` (`0.5.0`) | `Depends: gjs-v8 (= 0.5.0-1)` |

### Isolated Package Smoke Tests (Automated in `scripts/build_deb.sh`)

1. **Zero-V8 Extraction (`gjs-v8` + `gjs-v8-engine-spidermonkey` ONLY):**
   - Asserts `libgjs_adapter_v8.so` and `gjs_v8_snapshot.bin` are absent from the extracted tree.
   - Asserts `ldd` on `gjs-v8`, `libgjs_v8_embed.so`, `libgjs_v8_compat.so`, and `libgjs_adapter_spidermonkey.so` contains zero references to `libnode` or `libv8`.
   - Executes `gjs-v8 --engine=spidermonkey --version` and `gjs-v8 --engine=spidermonkey -m tests/m1/m1_smoke.mjs` from `/tmp`: **PASS**.
2. **V8 Extraction (`gjs-v8` + `gjs-v8-engine-v8` + `gjs-v8-dev` ONLY):**
   - Asserts SpiderMonkey and legacy adapters are absent.
   - Executes `gjs-v8 --engine=v8 --version` and `m1_smoke.mjs` both **with** `gjs_v8_snapshot.bin` (`__gjsV8Snapshot.preinitialized === true`) and **without** (`GJS_V8_NO_SNAPSHOT=1`, `typeof __gjsV8Snapshot === "undefined"`): **PASS**.
   - Asserts `pkg-config --modversion gjs-v8` reports `0.5.0`: **PASS**.
