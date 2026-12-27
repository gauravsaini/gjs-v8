#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
TARGET_BASE="${CARGO_TARGET_DIR:-${ROOT}/target}"

SONAME_DROPIN=0
for arg in "$@"; do
    case "${arg}" in
        --soname-dropin)
            SONAME_DROPIN=1
            ;;
        -h|--help)
            echo "Usage: $0 [--soname-dropin]"
            echo "  Default:         build/adapters/libgjs_v8_compat.so (SONAME libgjs_v8_compat.so)"
            echo "  --soname-dropin: build/adapters/dropin/libgjs.so.0 (SONAME libgjs.so.0)"
            exit 0
            ;;
        *)
            echo "Unknown argument: ${arg}" >&2
            exit 2
            ;;
    esac
done

EMBED_DIR=""
if [[ -f "${TARGET_BASE}/release/libgjs_v8_embed.so" ]]; then
    EMBED_DIR="${TARGET_BASE}/release"
elif [[ -f "${TARGET_BASE}/debug/libgjs_v8_embed.so" ]]; then
    EMBED_DIR="${TARGET_BASE}/debug"
else
    echo "libgjs_v8_embed.so not found in ${TARGET_BASE}/{release,debug}; building gjs-embedder..."
    (cd "${ROOT}" && CARGO_TARGET_DIR="${TARGET_BASE}" cargo build --release -p gjs-embedder)
    EMBED_DIR="${TARGET_BASE}/release"
fi

if [[ "${SONAME_DROPIN}" -eq 1 ]]; then
    OUT_DIR="${GJS_COMPAT_DROPIN_DIR:-${ROOT}/build/adapters/dropin}"
    SONAME="libgjs.so.0"
    OUT_SO="${OUT_DIR}/libgjs.so.0"
    RPATH_EXPR='$ORIGIN:$ORIGIN/..:$ORIGIN/../..:$ORIGIN/../../../target/release'
else
    OUT_DIR="${GJS_COMPAT_OUT_DIR:-${ROOT}/build/adapters}"
    SONAME="libgjs_v8_compat.so"
    OUT_SO="${OUT_DIR}/libgjs_v8_compat.so"
    RPATH_EXPR='$ORIGIN:$ORIGIN/..:$ORIGIN/../../target/release'
fi

mkdir -p "${OUT_DIR}"

GLIB_CFLAGS="$(pkg-config --cflags glib-2.0 gobject-2.0 gio-2.0)"
GLIB_LIBS="$(pkg-config --libs glib-2.0 gobject-2.0 gio-2.0)"

# shellcheck disable=SC2086
gcc -std=gnu11 -shared -fPIC -O2 -Wall -Wextra -Werror \
    -I"${ROOT}/third_party/sysroot/usr/include/gjs-1.0" \
    -I"${ROOT}/engine/include" \
    ${GLIB_CFLAGS} \
    "${SCRIPT_DIR}/gjs_compat_shim.c" \
    -L"${EMBED_DIR}" -lgjs_v8_embed \
    ${GLIB_LIBS} \
    -Wl,-soname,"${SONAME}" \
    -Wl,-rpath,"${RPATH_EXPR}" \
    -Wl,-rpath,"${EMBED_DIR}" \
    -o "${OUT_SO}"

if [[ "${SONAME_DROPIN}" -eq 1 ]]; then
    ln -sfn libgjs.so.0 "${OUT_DIR}/libgjs.so"
    echo "Built drop-in SONAME library: ${OUT_SO} (SONAME=${SONAME})"
else
    echo "Built drop-in GJS compatibility library: ${OUT_SO} (SONAME=${SONAME})"
fi
