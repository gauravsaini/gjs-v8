#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="0.5.0"
PREFIX="${PREFIX:-${ROOT}/dist-stage/usr/local}"
RUN_SMOKE=1
if [[ "${1:-}" == "--no-smoke" ]]; then
    RUN_SMOKE=0
fi

echo "Staging gjs-v8 ${VERSION} install into ${PREFIX}..."
rm -rf "${PREFIX}"
install -d "${PREFIX}/bin" \
           "${PREFIX}/lib/gjs-v8/adapters" \
           "${PREFIX}/include/gjs-v8" \
           "${PREFIX}/lib/pkgconfig"

install -m 0755 "${ROOT}/target/release/gjs-v8" "${PREFIX}/bin/gjs-v8"
install -m 0755 "${ROOT}/target/release/libgjs_v8_embed.so" "${PREFIX}/lib/gjs-v8/libgjs_v8_embed.so"
install -m 0755 "${ROOT}/build/adapters/libgjs_v8_compat.so" "${PREFIX}/lib/gjs-v8/libgjs_v8_compat.so"

STAGED_ADAPTERS=0
if [[ -f "${ROOT}/build/adapters/libgjs_adapter_v8.so" ]]; then
    install -m 0755 "${ROOT}/build/adapters/libgjs_adapter_v8.so" "${PREFIX}/lib/gjs-v8/adapters/"
    STAGED_ADAPTERS=$((STAGED_ADAPTERS + 1))
    if [[ -f "${ROOT}/build/adapters/gjs_v8_snapshot.bin" ]]; then
        install -m 0644 "${ROOT}/build/adapters/gjs_v8_snapshot.bin" "${PREFIX}/lib/gjs-v8/adapters/"
    fi
fi
if [[ -f "${ROOT}/build/adapters/libgjs_adapter_spidermonkey.so" ]]; then
    install -m 0755 "${ROOT}/build/adapters/libgjs_adapter_spidermonkey.so" "${PREFIX}/lib/gjs-v8/adapters/"
    STAGED_ADAPTERS=$((STAGED_ADAPTERS + 1))
fi
if [[ -f "${ROOT}/build/adapters/libgjs_adapter_gjs_legacy.so" ]]; then
    install -m 0755 "${ROOT}/build/adapters/libgjs_adapter_gjs_legacy.so" "${PREFIX}/lib/gjs-v8/adapters/"
    STAGED_ADAPTERS=$((STAGED_ADAPTERS + 1))
fi

if [[ "${STAGED_ADAPTERS}" -eq 0 ]]; then
    echo "ERROR: No engine adapters found under ${ROOT}/build/adapters/." >&2
    exit 1
fi

install -m 0644 "${ROOT}/engine/include/gjs_engine_abi.h" "${PREFIX}/include/gjs-v8/"
install -m 0644 "${ROOT}/engine/include/gjs_engine_cpp.hpp" "${PREFIX}/include/gjs-v8/"
install -m 0644 "${ROOT}/engine/include/gjs_v8_embed.h" "${PREFIX}/include/gjs-v8/"

sed "s|@PREFIX@|${PREFIX}|g" "${ROOT}/packaging/gjs-v8.pc.in" > "${PREFIX}/lib/pkgconfig/gjs-v8.pc"

echo "Staged files:"
find "${PREFIX}" -maxdepth 4 -type f | sort

if [[ "${RUN_SMOKE}" == "1" ]]; then
    echo "=== Verifying pkg-config metadata ==="
    MODVER="$(PKG_CONFIG_PATH="${PREFIX}/lib/pkgconfig" pkg-config --modversion gjs-v8)"
    echo "${MODVER}"
    if [[ "${MODVER}" != "${VERSION}" ]]; then
        echo "ERROR: Expected pkg-config --modversion gjs-v8 == ${VERSION}, got ${MODVER}" >&2
        exit 1
    fi
    PKG_CONFIG_PATH="${PREFIX}/lib/pkgconfig" pkg-config --cflags --libs gjs-v8
    echo "=== Verifying staged gjs-v8 binary from outside build tree ==="
    if [[ -f "${PREFIX}/lib/gjs-v8/adapters/libgjs_adapter_v8.so" ]]; then
        (cd /tmp && GJS_ADAPTER_DIR="${PREFIX}/lib/gjs-v8/adapters" "${PREFIX}/bin/gjs-v8" --engine=v8 --version)
        (cd /tmp && GJS_ADAPTER_DIR="${PREFIX}/lib/gjs-v8/adapters" "${PREFIX}/bin/gjs-v8" --engine=v8 -m "${ROOT}/tests/m1/m1_smoke.mjs")
        (cd /tmp && GJS_ADAPTER_DIR="${PREFIX}/lib/gjs-v8/adapters" GJS_V8_NO_SNAPSHOT=1 "${PREFIX}/bin/gjs-v8" --engine=v8 -m "${ROOT}/tests/m1/m1_smoke.mjs")
    fi
    if [[ -f "${PREFIX}/lib/gjs-v8/adapters/libgjs_adapter_spidermonkey.so" ]]; then
        (cd /tmp && GJS_ADAPTER_DIR="${PREFIX}/lib/gjs-v8/adapters" "${PREFIX}/bin/gjs-v8" --engine=spidermonkey --version)
        (cd /tmp && GJS_ADAPTER_DIR="${PREFIX}/lib/gjs-v8/adapters" "${PREFIX}/bin/gjs-v8" --engine=spidermonkey -m "${ROOT}/tests/m1/m1_smoke.mjs")
    fi
    echo "STAGING INSTALL VERIFICATION: PASS"
fi
