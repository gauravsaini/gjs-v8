#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="0.5.0"
DEB_REV="1"
ARCH="$(dpkg --print-architecture)"
STAGE="${ROOT}/dist-stage"

CORE_PKG_DIR="${STAGE}/pkg-gjs-v8"
V8_PKG_DIR="${STAGE}/pkg-gjs-v8-engine-v8"
SM_PKG_DIR="${STAGE}/pkg-gjs-v8-engine-spidermonkey"
LEGACY_PKG_DIR="${STAGE}/pkg-gjs-v8-engine-legacy"
DEV_PKG_DIR="${STAGE}/pkg-gjs-v8-dev"

VERIFY_SM_DIR="${STAGE}/deb-verify-sm-only"
VERIFY_V8_DIR="${STAGE}/deb-verify-v8-only"

CORE_DEB="${STAGE}/gjs-v8_${VERSION}_${ARCH}.deb"
V8_DEB="${STAGE}/gjs-v8-engine-v8_${VERSION}_${ARCH}.deb"
SM_DEB="${STAGE}/gjs-v8-engine-spidermonkey_${VERSION}_${ARCH}.deb"
LEGACY_DEB="${STAGE}/gjs-v8-engine-legacy_${VERSION}_${ARCH}.deb"
DEV_DEB="${STAGE}/gjs-v8-dev_${VERSION}_${ARCH}.deb"

REQUIRED_FILES=(
    "${ROOT}/target/release/gjs-v8"
    "${ROOT}/target/release/libgjs_v8_embed.so"
    "${ROOT}/build/adapters/libgjs_v8_compat.so"
    "${ROOT}/build/adapters/libgjs_adapter_v8.so"
    "${ROOT}/build/adapters/libgjs_adapter_spidermonkey.so"
    "${ROOT}/build/adapters/libgjs_adapter_gjs_legacy.so"
    "${ROOT}/engine/include/gjs_engine_abi.h"
    "${ROOT}/engine/include/gjs_engine_cpp.hpp"
    "${ROOT}/engine/include/gjs_v8_embed.h"
    "${ROOT}/packaging/gjs-v8.pc.in"
)

for f in "${REQUIRED_FILES[@]}"; do
    if [[ ! -f "${f}" ]]; then
        echo "ERROR: Missing build artifact: ${f}" >&2
        echo "Build C++ adapters (cmake --build build), Rust release (cargo build --release --workspace), and compat shim (bash adapters/gjs_compat_shim/build_shim.sh) first." >&2
        exit 1
    fi
done

echo "=== Preparing 5 split Debian package trees (${VERSION}-${DEB_REV}, ${ARCH}) ==="
rm -rf \
    "${CORE_PKG_DIR}" "${V8_PKG_DIR}" "${SM_PKG_DIR}" "${LEGACY_PKG_DIR}" "${DEV_PKG_DIR}" \
    "${VERIFY_SM_DIR}" "${VERIFY_V8_DIR}" \
    "${CORE_DEB}" "${V8_DEB}" "${SM_DEB}" "${LEGACY_DEB}" "${DEV_DEB}"

mkdir -p "${STAGE}"

# ---------------------------------------------------------------------------
# 1. Core runtime package: gjs-v8 (NO hard Depends on V8/libnode/SpiderMonkey)
# ---------------------------------------------------------------------------
install -d -m 0755 "${CORE_PKG_DIR}" \
                   "${CORE_PKG_DIR}/DEBIAN" \
                   "${CORE_PKG_DIR}/usr" \
                   "${CORE_PKG_DIR}/usr/bin" \
                   "${CORE_PKG_DIR}/usr/lib" \
                   "${CORE_PKG_DIR}/usr/lib/gjs-v8" \
                   "${CORE_PKG_DIR}/usr/lib/gjs-v8/adapters"

install -m 0755 "${ROOT}/target/release/gjs-v8" "${CORE_PKG_DIR}/usr/bin/gjs-v8"
install -m 0755 "${ROOT}/target/release/libgjs_v8_embed.so" "${CORE_PKG_DIR}/usr/lib/gjs-v8/libgjs_v8_embed.so"
install -m 0755 "${ROOT}/build/adapters/libgjs_v8_compat.so" "${CORE_PKG_DIR}/usr/lib/gjs-v8/libgjs_v8_compat.so"

CORE_SIZE_KB="$(du -sk "${CORE_PKG_DIR}/usr" | awk '{print $1}')"
cat > "${CORE_PKG_DIR}/DEBIAN/control" <<EOF
Package: gjs-v8
Version: ${VERSION}-${DEB_REV}
Section: interpreters
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${CORE_SIZE_KB}
Depends: libc6, libglib2.0-0t64 | libglib2.0-0, libgirepository-2.0-0, libcairo2
Recommends: gjs-v8-engine-v8 | gjs-v8-engine-spidermonkey
Suggests: gjs-v8-engine-legacy
Maintainer: GJS-V8 Maintainers <dev@gjs-v8.local>
Homepage: https://github.com/gauravsaini/gjs-v8
Description: Engine-neutral GNOME GJS runtime (core CLI, embedder, and compat shim)
 Incremental compatibility layer enabling GNOME JavaScript applications and
 GNOME Shell 49 extensions to execute on pluggable JavaScript engines via a
 strict C11 ABI. Includes the gjs-v8 CLI (ABI v4 V8 Fast API, Chrome DevTools
 JSON and Sysprof .syscap profiling, CDP --inspect/--inspect-stdio, and REPL),
 libgjs_v8_embed.so, and drop-in GjsContext shim libgjs_v8_compat.so.
 .
 Install at least one engine backend package (gjs-v8-engine-v8,
 gjs-v8-engine-spidermonkey, or gjs-v8-engine-legacy).
EOF

# ---------------------------------------------------------------------------
# 2. V8 engine package: gjs-v8-engine-v8
# ---------------------------------------------------------------------------
install -d -m 0755 "${V8_PKG_DIR}" \
                   "${V8_PKG_DIR}/DEBIAN" \
                   "${V8_PKG_DIR}/usr" \
                   "${V8_PKG_DIR}/usr/lib" \
                   "${V8_PKG_DIR}/usr/lib/gjs-v8" \
                   "${V8_PKG_DIR}/usr/lib/gjs-v8/adapters"

install -m 0755 "${ROOT}/build/adapters/libgjs_adapter_v8.so" \
                "${V8_PKG_DIR}/usr/lib/gjs-v8/adapters/libgjs_adapter_v8.so"
HAS_SNAPSHOT=0
if [[ -f "${ROOT}/build/adapters/gjs_v8_snapshot.bin" ]]; then
    install -m 0644 "${ROOT}/build/adapters/gjs_v8_snapshot.bin" \
                    "${V8_PKG_DIR}/usr/lib/gjs-v8/adapters/gjs_v8_snapshot.bin"
    HAS_SNAPSHOT=1
fi

V8_SIZE_KB="$(du -sk "${V8_PKG_DIR}/usr" | awk '{print $1}')"
cat > "${V8_PKG_DIR}/DEBIAN/control" <<EOF
Package: gjs-v8-engine-v8
Version: ${VERSION}-${DEB_REV}
Section: interpreters
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${V8_SIZE_KB}
Depends: gjs-v8 (= ${VERSION}-${DEB_REV}), libc6, libstdc++6, libnode115 | libv8
Provides: gjs-v8-engine
Maintainer: GJS-V8 Maintainers <dev@gjs-v8.local>
Homepage: https://github.com/gauravsaini/gjs-v8
Description: Google V8 engine backend for gjs-v8 (with optional startup snapshot)
 Pluggable Google V8 C++ engine adapter (libgjs_adapter_v8.so) supporting V8
 11/12/13 multi-provider builds (system libnode, standalone system libv8, or
 custom V8) along with an optional version-validated V8 startup snapshot
 (gjs_v8_snapshot.bin) for accelerated cold startup.
EOF

# ---------------------------------------------------------------------------
# 3. SpiderMonkey engine package: gjs-v8-engine-spidermonkey
# ---------------------------------------------------------------------------
install -d -m 0755 "${SM_PKG_DIR}" \
                   "${SM_PKG_DIR}/DEBIAN" \
                   "${SM_PKG_DIR}/usr" \
                   "${SM_PKG_DIR}/usr/lib" \
                   "${SM_PKG_DIR}/usr/lib/gjs-v8" \
                   "${SM_PKG_DIR}/usr/lib/gjs-v8/adapters"

install -m 0755 "${ROOT}/build/adapters/libgjs_adapter_spidermonkey.so" \
                "${SM_PKG_DIR}/usr/lib/gjs-v8/adapters/libgjs_adapter_spidermonkey.so"

SM_SIZE_KB="$(du -sk "${SM_PKG_DIR}/usr" | awk '{print $1}')"
cat > "${SM_PKG_DIR}/DEBIAN/control" <<EOF
Package: gjs-v8-engine-spidermonkey
Version: ${VERSION}-${DEB_REV}
Section: interpreters
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${SM_SIZE_KB}
Depends: gjs-v8 (= ${VERSION}-${DEB_REV}), libc6, libstdc++6, libmozjs-140-0
Provides: gjs-v8-engine
Maintainer: GJS-V8 Maintainers <dev@gjs-v8.local>
Homepage: https://github.com/gauravsaini/gjs-v8
Description: Mozilla SpiderMonkey 140 engine backend for gjs-v8
 Pluggable Mozilla SpiderMonkey 140 C++ engine adapter
 (libgjs_adapter_spidermonkey.so). Enables zero-V8 deployments with no
 dependency on Google V8 or libnode.
EOF

# ---------------------------------------------------------------------------
# 4. Legacy libgjs engine package: gjs-v8-engine-legacy
# ---------------------------------------------------------------------------
install -d -m 0755 "${LEGACY_PKG_DIR}" \
                   "${LEGACY_PKG_DIR}/DEBIAN" \
                   "${LEGACY_PKG_DIR}/usr" \
                   "${LEGACY_PKG_DIR}/usr/lib" \
                   "${LEGACY_PKG_DIR}/usr/lib/gjs-v8" \
                   "${LEGACY_PKG_DIR}/usr/lib/gjs-v8/adapters"

install -m 0755 "${ROOT}/build/adapters/libgjs_adapter_gjs_legacy.so" \
                "${LEGACY_PKG_DIR}/usr/lib/gjs-v8/adapters/libgjs_adapter_gjs_legacy.so"

LEGACY_SIZE_KB="$(du -sk "${LEGACY_PKG_DIR}/usr" | awk '{print $1}')"
cat > "${LEGACY_PKG_DIR}/DEBIAN/control" <<EOF
Package: gjs-v8-engine-legacy
Version: ${VERSION}-${DEB_REV}
Section: interpreters
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${LEGACY_SIZE_KB}
Depends: gjs-v8 (= ${VERSION}-${DEB_REV}), libc6, libstdc++6, libgjs0
Provides: gjs-v8-engine
Maintainer: GJS-V8 Maintainers <dev@gjs-v8.local>
Homepage: https://github.com/gauravsaini/gjs-v8
Description: Retained legacy libgjs engine backend for gjs-v8
 Pluggable retained upstream libgjs 1.86 fallback adapter
 (libgjs_adapter_gjs_legacy.so) for compatibility validation and incremental
 migration.
EOF

# ---------------------------------------------------------------------------
# 5. Development package: gjs-v8-dev
# ---------------------------------------------------------------------------
install -d -m 0755 "${DEV_PKG_DIR}" \
                   "${DEV_PKG_DIR}/DEBIAN" \
                   "${DEV_PKG_DIR}/usr" \
                   "${DEV_PKG_DIR}/usr/include" \
                   "${DEV_PKG_DIR}/usr/include/gjs-v8" \
                   "${DEV_PKG_DIR}/usr/lib" \
                   "${DEV_PKG_DIR}/usr/lib/pkgconfig"

install -m 0644 "${ROOT}/engine/include/gjs_engine_abi.h" "${DEV_PKG_DIR}/usr/include/gjs-v8/"
install -m 0644 "${ROOT}/engine/include/gjs_engine_cpp.hpp" "${DEV_PKG_DIR}/usr/include/gjs-v8/"
install -m 0644 "${ROOT}/engine/include/gjs_v8_embed.h" "${DEV_PKG_DIR}/usr/include/gjs-v8/"
sed "s|@PREFIX@|/usr|g" "${ROOT}/packaging/gjs-v8.pc.in" > "${DEV_PKG_DIR}/usr/lib/pkgconfig/gjs-v8.pc"
chmod 0644 "${DEV_PKG_DIR}/usr/lib/pkgconfig/gjs-v8.pc"

DEV_SIZE_KB="$(du -sk "${DEV_PKG_DIR}/usr" | awk '{print $1}')"
cat > "${DEV_PKG_DIR}/DEBIAN/control" <<EOF
Package: gjs-v8-dev
Version: ${VERSION}-${DEB_REV}
Section: libdevel
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${DEV_SIZE_KB}
Depends: gjs-v8 (= ${VERSION}-${DEB_REV})
Maintainer: GJS-V8 Maintainers <dev@gjs-v8.local>
Homepage: https://github.com/gauravsaini/gjs-v8
Description: Development headers and pkg-config metadata for gjs-v8 and libgjs_v8_embed
 Contains the engine-neutral C11 ABI v4 header (gjs_engine_abi.h), C++17 RAII
 wrapper (gjs_engine_cpp.hpp), C11 embedder API header (gjs_v8_embed.h), and
 pkg-config metadata for embedding gjs-v8 or building custom JS engine adapters.
EOF

echo "=== Building 5 split .deb packages via dpkg-deb (no root required) ==="
dpkg-deb --root-owner-group --build "${CORE_PKG_DIR}" "${CORE_DEB}"
dpkg-deb --root-owner-group --build "${V8_PKG_DIR}" "${V8_DEB}"
dpkg-deb --root-owner-group --build "${SM_PKG_DIR}" "${SM_DEB}"
dpkg-deb --root-owner-group --build "${LEGACY_PKG_DIR}" "${LEGACY_DEB}"
dpkg-deb --root-owner-group --build "${DEV_PKG_DIR}" "${DEV_DEB}"

for pkg in "${CORE_DEB}" "${V8_DEB}" "${SM_DEB}" "${LEGACY_DEB}" "${DEV_DEB}"; do
    echo "=== Inspecting $(basename "${pkg}") ==="
    dpkg-deb -I "${pkg}"
    dpkg-deb -c "${pkg}"
done

# Assert core package has NO hard dependency on V8/libnode and Recommends engine backends
CORE_DEPENDS="$(dpkg-deb -f "${CORE_DEB}" Depends)"
CORE_RECOMMENDS="$(dpkg-deb -f "${CORE_DEB}" Recommends)"
if echo "${CORE_DEPENDS}" | grep -qiE "libnode|libv8|libmozjs|libgjs"; then
    echo "ERROR: Core gjs-v8 package must NOT hard-depend on JS engine libraries: ${CORE_DEPENDS}" >&2
    exit 1
fi
if ! echo "${CORE_RECOMMENDS}" | grep -q "gjs-v8-engine-v8 | gjs-v8-engine-spidermonkey"; then
    echo "ERROR: Core gjs-v8 package missing expected Recommends: ${CORE_RECOMMENDS}" >&2
    exit 1
fi

echo "=== Smoke Test 1: Zero-V8 extraction (gjs-v8 + gjs-v8-engine-spidermonkey ONLY) ==="
mkdir -p "${VERIFY_SM_DIR}"
dpkg-deb -x "${CORE_DEB}" "${VERIFY_SM_DIR}"
dpkg-deb -x "${SM_DEB}" "${VERIFY_SM_DIR}"

if [[ -e "${VERIFY_SM_DIR}/usr/lib/gjs-v8/adapters/libgjs_adapter_v8.so" ]] || \
   [[ -e "${VERIFY_SM_DIR}/usr/lib/gjs-v8/adapters/gjs_v8_snapshot.bin" ]]; then
    echo "ERROR: Zero-V8 extraction unexpectedly contains V8 artifacts!" >&2
    exit 1
fi

for bin in \
    "${VERIFY_SM_DIR}/usr/bin/gjs-v8" \
    "${VERIFY_SM_DIR}/usr/lib/gjs-v8/libgjs_v8_embed.so" \
    "${VERIFY_SM_DIR}/usr/lib/gjs-v8/libgjs_v8_compat.so" \
    "${VERIFY_SM_DIR}/usr/lib/gjs-v8/adapters/libgjs_adapter_spidermonkey.so"; do
    if ldd "${bin}" | grep -qiE "libnode|libv8"; then
        echo "ERROR: ${bin} links against V8/libnode in zero-V8 installation!" >&2
        ldd "${bin}" >&2
        exit 1
    fi
done

(cd /tmp && GJS_ADAPTER_DIR="${VERIFY_SM_DIR}/usr/lib/gjs-v8/adapters" \
    "${VERIFY_SM_DIR}/usr/bin/gjs-v8" --engine=spidermonkey --version)
(cd /tmp && GJS_ADAPTER_DIR="${VERIFY_SM_DIR}/usr/lib/gjs-v8/adapters" \
    "${VERIFY_SM_DIR}/usr/bin/gjs-v8" --engine=spidermonkey -m "${ROOT}/tests/m1/m1_smoke.mjs")

echo "=== Smoke Test 2: V8 extraction (gjs-v8 + gjs-v8-engine-v8 + gjs-v8-dev ONLY) ==="
mkdir -p "${VERIFY_V8_DIR}"
dpkg-deb -x "${CORE_DEB}" "${VERIFY_V8_DIR}"
dpkg-deb -x "${V8_DEB}" "${VERIFY_V8_DIR}"
dpkg-deb -x "${DEV_DEB}" "${VERIFY_V8_DIR}"

if [[ -e "${VERIFY_V8_DIR}/usr/lib/gjs-v8/adapters/libgjs_adapter_spidermonkey.so" ]] || \
   [[ -e "${VERIFY_V8_DIR}/usr/lib/gjs-v8/adapters/libgjs_adapter_gjs_legacy.so" ]]; then
    echo "ERROR: V8-only extraction unexpectedly contains non-V8 adapters!" >&2
    exit 1
fi

(cd /tmp && GJS_ADAPTER_DIR="${VERIFY_V8_DIR}/usr/lib/gjs-v8/adapters" \
    "${VERIFY_V8_DIR}/usr/bin/gjs-v8" --engine=v8 --version)
(cd /tmp && GJS_ADAPTER_DIR="${VERIFY_V8_DIR}/usr/lib/gjs-v8/adapters" \
    "${VERIFY_V8_DIR}/usr/bin/gjs-v8" --engine=v8 -m "${ROOT}/tests/m1/m1_smoke.mjs")
(cd /tmp && GJS_ADAPTER_DIR="${VERIFY_V8_DIR}/usr/lib/gjs-v8/adapters" GJS_V8_NO_SNAPSHOT=1 \
    "${VERIFY_V8_DIR}/usr/bin/gjs-v8" --engine=v8 -m "${ROOT}/tests/m1/m1_smoke.mjs")

if [[ "${HAS_SNAPSHOT}" -eq 1 ]]; then
    echo "=== Verifying V8 snapshot activation & GJS_V8_NO_SNAPSHOT=1 toggle ==="
    SNAP_ON="$(cd /tmp && GJS_ADAPTER_DIR="${VERIFY_V8_DIR}/usr/lib/gjs-v8/adapters" \
        "${VERIFY_V8_DIR}/usr/bin/gjs-v8" --engine=v8 -c 'print(Boolean(globalThis.__gjsV8Snapshot && globalThis.__gjsV8Snapshot.preinitialized))')"
    SNAP_OFF="$(cd /tmp && GJS_ADAPTER_DIR="${VERIFY_V8_DIR}/usr/lib/gjs-v8/adapters" GJS_V8_NO_SNAPSHOT=1 \
        "${VERIFY_V8_DIR}/usr/bin/gjs-v8" --engine=v8 -c 'print(typeof globalThis.__gjsV8Snapshot)')"
    echo "  Snapshot enabled (__gjsV8Snapshot.preinitialized): ${SNAP_ON}"
    echo "  Snapshot disabled (typeof __gjsV8Snapshot):        ${SNAP_OFF}"
    if [[ "${SNAP_ON}" != "true" ]] || [[ "${SNAP_OFF}" != "undefined" ]]; then
        echo "ERROR: Snapshot activation verification failed!" >&2
        exit 1
    fi
fi

PKG_MODVER="$(PKG_CONFIG_PATH="${VERIFY_V8_DIR}/usr/lib/pkgconfig" pkg-config --modversion gjs-v8)"
if [[ "${PKG_MODVER}" != "${VERSION}" ]]; then
    echo "ERROR: Expected packaged pkg-config --modversion gjs-v8 == ${VERSION}, got ${PKG_MODVER}" >&2
    exit 1
fi

echo "=== Built and verified 5 split packages ==="
ls -lh "${CORE_DEB}" "${V8_DEB}" "${SM_DEB}" "${LEGACY_DEB}" "${DEV_DEB}"
echo "DEB PACKAGING VERIFICATION: PASS"
