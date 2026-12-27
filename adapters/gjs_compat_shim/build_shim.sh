#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
TARGET_BASE="${CARGO_TARGET_DIR:-${ROOT}/target}"

EMBED_DIR=""
if [[ -f "${TARGET_BASE}/release/libgjs_v8_embed.so" ]]; then
    EMBED_DIR="${TARGET_BASE}/release"
elif [[ -f "${TARGET_BASE}/debug/libgjs_v8_embed.so" ]]; then
    EMBED_DIR="${TARGET_BASE}/debug"
else
    echo "libgjs_v8_embed.so not found in ${TARGET_BASE}/{release,debug}; building gjs-embedder..."
    (cd "${ROOT}" && cargo build --release -p gjs-embedder)
    EMBED_DIR="${TARGET_BASE}/release"
fi

OUT_DIR="${GJS_COMPAT_OUT_DIR:-${ROOT}/build/adapters}"
mkdir -p "${OUT_DIR}"
OUT_SO="${OUT_DIR}/libgjs_v8_compat.so"

GLIB_CFLAGS="$(pkg-config --cflags glib-2.0 gobject-2.0)"
GLIB_LIBS="$(pkg-config --libs glib-2.0 gobject-2.0)"

# shellcheck disable=SC2086
gcc -std=gnu11 -shared -fPIC -O2 -Wall -Wextra -Wno-unused-parameter \
    -I"${ROOT}/third_party/sysroot/usr/include/gjs-1.0" \
    -I"${ROOT}/engine/include" \
    ${GLIB_CFLAGS} \
    "${SCRIPT_DIR}/gjs_compat_shim.c" \
    -L"${EMBED_DIR}" -lgjs_v8_embed \
    ${GLIB_LIBS} \
    -Wl,-soname,libgjs_v8_compat.so \
    -Wl,-rpath,'$ORIGIN:$ORIGIN/..:$ORIGIN/../../target/release' \
    -Wl,-rpath,"${EMBED_DIR}" \
    -o "${OUT_SO}"

echo "Built drop-in GJS compatibility library: ${OUT_SO}"
