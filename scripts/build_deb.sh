#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="0.4.0"
DEB_REV="1"
ARCH="$(dpkg --print-architecture)"
STAGE="${ROOT}/dist-stage"
RUNTIME_PKG_DIR="${STAGE}/pkg-gjs-v8"
DEV_PKG_DIR="${STAGE}/pkg-gjs-v8-dev"
VERIFY_DIR="${STAGE}/deb-verify"
RUNTIME_DEB="${STAGE}/gjs-v8_${VERSION}_${ARCH}.deb"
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

echo "=== Preparing Debian package trees (${VERSION}-${DEB_REV}, ${ARCH}) ==="
rm -rf "${RUNTIME_PKG_DIR}" "${DEV_PKG_DIR}" "${VERIFY_DIR}" "${RUNTIME_DEB}" "${DEV_DEB}"

# 1. Runtime package: gjs-v8
install -d -m 0755 "${RUNTIME_PKG_DIR}" \
                   "${RUNTIME_PKG_DIR}/DEBIAN" \
                   "${RUNTIME_PKG_DIR}/usr" \
                   "${RUNTIME_PKG_DIR}/usr/bin" \
                   "${RUNTIME_PKG_DIR}/usr/lib" \
                   "${RUNTIME_PKG_DIR}/usr/lib/gjs-v8" \
                   "${RUNTIME_PKG_DIR}/usr/lib/gjs-v8/adapters"

install -m 0755 "${ROOT}/target/release/gjs-v8" "${RUNTIME_PKG_DIR}/usr/bin/gjs-v8"
install -m 0755 "${ROOT}/target/release/libgjs_v8_embed.so" "${RUNTIME_PKG_DIR}/usr/lib/gjs-v8/libgjs_v8_embed.so"
install -m 0755 "${ROOT}/build/adapters/libgjs_v8_compat.so" "${RUNTIME_PKG_DIR}/usr/lib/gjs-v8/libgjs_v8_compat.so"
install -m 0755 "${ROOT}/build/adapters/libgjs_adapter_v8.so" "${RUNTIME_PKG_DIR}/usr/lib/gjs-v8/adapters/"
install -m 0755 "${ROOT}/build/adapters/libgjs_adapter_spidermonkey.so" "${RUNTIME_PKG_DIR}/usr/lib/gjs-v8/adapters/"
install -m 0755 "${ROOT}/build/adapters/libgjs_adapter_gjs_legacy.so" "${RUNTIME_PKG_DIR}/usr/lib/gjs-v8/adapters/"

RUNTIME_SIZE_KB="$(du -sk "${RUNTIME_PKG_DIR}/usr" | awk '{print $1}')"
cat > "${RUNTIME_PKG_DIR}/DEBIAN/control" <<EOF
Package: gjs-v8
Version: ${VERSION}-${DEB_REV}
Section: interpreters
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${RUNTIME_SIZE_KB}
Depends: libc6, libglib2.0-0t64 | libglib2.0-0, libgirepository-2.0-0, libcairo2, libnode115 | libmozjs-140-0
Maintainer: GJS-V8 Maintainers <dev@gjs-v8.local>
Homepage: https://github.com/gauravsaini/gjs-v8
Description: Engine-neutral GNOME GJS runtime with pluggable V8 and SpiderMonkey backends
 Incremental compatibility layer enabling GNOME JavaScript applications and
 GNOME Shell extensions to execute on Google V8 while retaining SpiderMonkey
 and legacy libgjs adapters as runtime fallbacks. Includes the gjs-v8 CLI
 (ABI v4 V8 Fast API, Chrome DevTools JSON and Sysprof .syscap profiling,
 CDP --inspect/--inspect-stdio, and REPL), pluggable engine adapters,
 libgjs_v8_embed.so, and drop-in GjsContext shim libgjs_v8_compat.so.
EOF

# 2. Development package: gjs-v8-dev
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

echo "=== Building .deb packages via dpkg-deb (no root required) ==="
dpkg-deb --root-owner-group --build "${RUNTIME_PKG_DIR}" "${RUNTIME_DEB}"
dpkg-deb --root-owner-group --build "${DEV_PKG_DIR}" "${DEV_DEB}"

echo "=== Inspecting gjs-v8 package ==="
dpkg-deb -I "${RUNTIME_DEB}"
dpkg-deb -c "${RUNTIME_DEB}"

echo "=== Inspecting gjs-v8-dev package ==="
dpkg-deb -I "${DEV_DEB}"
dpkg-deb -c "${DEV_DEB}"

echo "=== Extracting and smoke-testing packaged binary ==="
mkdir -p "${VERIFY_DIR}"
dpkg-deb -x "${RUNTIME_DEB}" "${VERIFY_DIR}"
dpkg-deb -x "${DEV_DEB}" "${VERIFY_DIR}"

(cd /tmp && "${VERIFY_DIR}/usr/bin/gjs-v8" --engine=v8 --version)
(cd /tmp && "${VERIFY_DIR}/usr/bin/gjs-v8" --engine=v8 -m "${ROOT}/tests/m1/m1_smoke.mjs")

echo "=== Built and verified packages ==="
ls -lh "${RUNTIME_DEB}" "${DEV_DEB}"
echo "DEB PACKAGING VERIFICATION: PASS"
