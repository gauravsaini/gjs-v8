#!/usr/bin/env bash
# Idempotent, non-sudo builder for upstream GObject Introspection test shared libraries,
# .gir metadata, and compiled .typelib files under build/gi-tests/.
#
# Builds:
#   - Utility-1.0.typelib
#   - Regress-1.0.typelib (regress + annotation + drawable + foo)
#   - RegressUnix-1.0.typelib
#   - GIMarshallingTests-1.0.typelib
#   - WarnLib-1.0.typelib
#   - GjsTestTools-1.0.typelib (if reference/gjs-1.86.0 is present)
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${GJS_GI_TESTS_OUT_DIR:-${ROOT_DIR}/build/gi-tests}"
GI_TESTS_REV="56dae4fa1d0cf9b2e936361b945879e4ebf647d4"
GI_TESTS_REF="${ROOT_DIR}/reference/gobject-introspection-tests"

# Prefer upstream gobject-introspection-tests pinned to GJS 1.86.0's wrap commit
# (provides regressextra.c and gimarshallingtestsextra.c); fall back to system
# /usr/share/gobject-introspection-1.0/tests if offline.
if [[ ! -f "${GI_TESTS_REF}/regressextra.c" ]]; then
    if command -v git >/dev/null 2>&1; then
        mkdir -p "${GI_TESTS_REF}"
        if (cd "${GI_TESTS_REF}" && \
            git init -q && \
            (git remote get-url origin >/dev/null 2>&1 || git remote add origin https://gitlab.gnome.org/GNOME/gobject-introspection-tests.git) && \
            git fetch -q --depth 1 origin "${GI_TESTS_REV}" && \
            git checkout -q FETCH_HEAD); then
            echo "[gi-tests] Checked out gobject-introspection-tests @ ${GI_TESTS_REV}"
        fi
    fi
fi

if [[ -f "${GI_TESTS_REF}/regress.c" ]]; then
    GI_TEST_SRC="${GI_TESTS_REF}"
else
    GI_TEST_SRC="/usr/share/gobject-introspection-1.0/tests"
fi

if [[ ! -d "${GI_TEST_SRC}" ]]; then
    echo "ERROR: Missing ${GI_TEST_SRC} (install libgirepository1.0-dev / gobject-introspection)" >&2
    exit 1
fi

GI_TEST_EXTERN_DEF='-DGI_TEST_EXTERN=__attribute__((visibility("default"))) extern'

mkdir -p "${OUT_DIR}"

# Locate upstream gjs reference directory (supports git worktrees)
GJS_REF_DIR=""
for cand in "${ROOT_DIR}/reference/gjs-1.86.0" "/mnt/sdc2/gjs-v8/reference/gjs-1.86.0"; do
    if [[ -d "${cand}/installed-tests/js/libgjstesttools" ]]; then
        GJS_REF_DIR="${cand}"
        break
    fi
done

GLIB_CFLAGS="$(pkg-config --cflags glib-2.0 gobject-2.0 gio-2.0)"
GLIB_LIBS="$(pkg-config --libs glib-2.0 gobject-2.0 gio-2.0)"
CAIRO_CFLAGS="$(pkg-config --cflags cairo cairo-gobject)"
CAIRO_LIBS="$(pkg-config --libs cairo cairo-gobject)"

needs_rebuild() {
    local target="$1"
    shift
    if [[ ! -f "${target}" ]]; then
        return 0
    fi
    for dep in "$@"; do
        if [[ "${dep}" -nt "${target}" ]]; then
            return 0
        fi
    done
    return 1
}

# 1. Utility-1.0
if needs_rebuild "${OUT_DIR}/Utility-1.0.typelib" \
    "${GI_TEST_SRC}/utility.c" "${GI_TEST_SRC}/utility.h"; then
    echo "[gi-tests] Building Utility-1.0..."
    # shellcheck disable=SC2086
    gcc -shared -fPIC -O2 -Wno-deprecated-declarations \
        -I"${GI_TEST_SRC}" ${GLIB_CFLAGS} \
        "${GI_TEST_SRC}/utility.c" \
        -Wl,-soname,libutility.so \
        -o "${OUT_DIR}/libutility.so" ${GLIB_LIBS}

    g-ir-scanner --quiet --no-libtool \
        --namespace=Utility --nsversion=1.0 \
        --identifier-prefix=Utility --symbol-prefix=utility \
        --include=GObject-2.0 \
        --library=utility --library-path="${OUT_DIR}" \
        --pkg=gobject-2.0 \
        -I"${GI_TEST_SRC}" \
        --output="${OUT_DIR}/Utility-1.0.gir" \
        "${GI_TEST_SRC}/utility.h" "${GI_TEST_SRC}/utility.c"

    g-ir-compiler --includedir="${OUT_DIR}" \
        "${OUT_DIR}/Utility-1.0.gir" \
        -o "${OUT_DIR}/Utility-1.0.typelib"
fi

# 2. Regress-1.0 (regress + annotation + drawable + foo [+ regressextra])
REGRESS_EXTRA_C=()
REGRESS_EXTRA_H=()
if [[ -f "${GI_TEST_SRC}/regressextra.c" ]]; then
    REGRESS_EXTRA_C=("${GI_TEST_SRC}/regressextra.c")
    REGRESS_EXTRA_H=("${GI_TEST_SRC}/regressextra.h")
fi
if needs_rebuild "${OUT_DIR}/Regress-1.0.typelib" \
    "${GI_TEST_SRC}/regress.c" "${GI_TEST_SRC}/regress.h" \
    "${GI_TEST_SRC}/annotation.c" "${GI_TEST_SRC}/annotation.h" \
    "${GI_TEST_SRC}/drawable.c" "${GI_TEST_SRC}/drawable.h" \
    "${GI_TEST_SRC}/foo.c" "${GI_TEST_SRC}/foo.h" \
    "${REGRESS_EXTRA_C[@]}" "${REGRESS_EXTRA_H[@]}" \
    "${OUT_DIR}/Utility-1.0.typelib"; then
    echo "[gi-tests] Building Regress-1.0..."
    # shellcheck disable=SC2086
    gcc -shared -fPIC -O2 -Wno-deprecated-declarations \
        "${GI_TEST_EXTERN_DEF}" \
        -I"${GI_TEST_SRC}" ${GLIB_CFLAGS} ${CAIRO_CFLAGS} \
        "${GI_TEST_SRC}/regress.c" \
        "${GI_TEST_SRC}/annotation.c" \
        "${GI_TEST_SRC}/drawable.c" \
        "${GI_TEST_SRC}/foo.c" \
        "${REGRESS_EXTRA_C[@]}" \
        -L"${OUT_DIR}" -Wl,-rpath,'$ORIGIN' -lutility \
        -Wl,-soname,libregress.so \
        -o "${OUT_DIR}/libregress.so" ${GLIB_LIBS} ${CAIRO_LIBS} -lm

    LD_LIBRARY_PATH="${OUT_DIR}${LD_LIBRARY_PATH:+:${LD_LIBRARY_PATH}}" \
    g-ir-scanner --quiet --no-libtool \
        --namespace=Regress --nsversion=1.0 \
        --identifier-prefix=Regress --symbol-prefix=regress \
        --include=Gio-2.0 --include=cairo-1.0 --include=Utility-1.0 \
        --add-include-path="${OUT_DIR}" \
        --library=regress --library-path="${OUT_DIR}" \
        --pkg=gio-2.0 --pkg=cairo-gobject \
        -I"${GI_TEST_SRC}" \
        --output="${OUT_DIR}/Regress-1.0.gir" \
        "${GI_TEST_SRC}/regress.h" "${GI_TEST_SRC}/regress.c" \
        "${GI_TEST_SRC}/annotation.h" "${GI_TEST_SRC}/annotation.c" \
        "${GI_TEST_SRC}/drawable.h" "${GI_TEST_SRC}/drawable.c" \
        "${GI_TEST_SRC}/foo.h" "${GI_TEST_SRC}/foo.c" \
        "${REGRESS_EXTRA_H[@]}" "${REGRESS_EXTRA_C[@]}"

    g-ir-compiler --includedir="${OUT_DIR}" \
        "${OUT_DIR}/Regress-1.0.gir" \
        -o "${OUT_DIR}/Regress-1.0.typelib"
fi

# 3. RegressUnix-1.0
if [[ -f "${GI_TEST_SRC}/regress-unix.c" ]] && needs_rebuild "${OUT_DIR}/RegressUnix-1.0.typelib" \
    "${GI_TEST_SRC}/regress-unix.c" "${GI_TEST_SRC}/regress-unix.h"; then
    echo "[gi-tests] Building RegressUnix-1.0..."
    # shellcheck disable=SC2086
    gcc -shared -fPIC -O2 -Wno-deprecated-declarations \
        -I"${GI_TEST_SRC}" ${GLIB_CFLAGS} \
        "${GI_TEST_SRC}/regress-unix.c" \
        -Wl,-soname,libregress_unix.so \
        -o "${OUT_DIR}/libregress_unix.so" ${GLIB_LIBS}

    g-ir-scanner --quiet --no-libtool \
        --namespace=RegressUnix --nsversion=1.0 \
        --identifier-prefix=RegressUnix --symbol-prefix=regress_unix \
        --include=GLib-2.0 --include=GObject-2.0 \
        --library=regress_unix --library-path="${OUT_DIR}" \
        --pkg=gobject-2.0 \
        -I"${GI_TEST_SRC}" \
        --output="${OUT_DIR}/RegressUnix-1.0.gir" \
        "${GI_TEST_SRC}/regress-unix.h" "${GI_TEST_SRC}/regress-unix.c"

    g-ir-compiler --includedir="${OUT_DIR}" \
        "${OUT_DIR}/RegressUnix-1.0.gir" \
        -o "${OUT_DIR}/RegressUnix-1.0.typelib"
fi

# 4. GIMarshallingTests-1.0
GIM_EXTRA_C=()
GIM_EXTRA_H=()
if [[ -f "${GI_TEST_SRC}/gimarshallingtestsextra.c" ]]; then
    GIM_EXTRA_C=("${GI_TEST_SRC}/gimarshallingtestsextra.c")
    GIM_EXTRA_H=("${GI_TEST_SRC}/gimarshallingtestsextra.h")
fi
if needs_rebuild "${OUT_DIR}/GIMarshallingTests-1.0.typelib" \
    "${GI_TEST_SRC}/gimarshallingtests.c" "${GI_TEST_SRC}/gimarshallingtests.h" \
    "${GIM_EXTRA_C[@]}" "${GIM_EXTRA_H[@]}"; then
    echo "[gi-tests] Building GIMarshallingTests-1.0..."
    # shellcheck disable=SC2086
    gcc -shared -fPIC -O2 -Wno-deprecated-declarations \
        "${GI_TEST_EXTERN_DEF}" \
        -I"${GI_TEST_SRC}" ${GLIB_CFLAGS} \
        "${GI_TEST_SRC}/gimarshallingtests.c" \
        "${GIM_EXTRA_C[@]}" \
        -Wl,-soname,libgimarshallingtests.so \
        -o "${OUT_DIR}/libgimarshallingtests.so" ${GLIB_LIBS}

    g-ir-scanner --quiet --no-libtool \
        --namespace=GIMarshallingTests --nsversion=1.0 \
        --identifier-prefix=GIMarshallingTests --symbol-prefix=gi_marshalling_tests \
        --include=Gio-2.0 \
        --library=gimarshallingtests --library-path="${OUT_DIR}" \
        --pkg=gio-2.0 \
        -I"${GI_TEST_SRC}" \
        --output="${OUT_DIR}/GIMarshallingTests-1.0.gir" \
        "${GI_TEST_SRC}/gimarshallingtests.h" "${GI_TEST_SRC}/gimarshallingtests.c" \
        "${GIM_EXTRA_H[@]}" "${GIM_EXTRA_C[@]}"

    g-ir-compiler --includedir="${OUT_DIR}" \
        "${OUT_DIR}/GIMarshallingTests-1.0.gir" \
        -o "${OUT_DIR}/GIMarshallingTests-1.0.typelib"
fi

# 5. WarnLib-1.0
if needs_rebuild "${OUT_DIR}/WarnLib-1.0.typelib" \
    "${GI_TEST_SRC}/warnlib.c" "${GI_TEST_SRC}/warnlib.h"; then
    echo "[gi-tests] Building WarnLib-1.0..."
    # shellcheck disable=SC2086
    gcc -shared -fPIC -O2 -Wno-deprecated-declarations \
        -I"${GI_TEST_SRC}" ${GLIB_CFLAGS} \
        "${GI_TEST_SRC}/warnlib.c" \
        -Wl,-soname,libwarnlib.so \
        -o "${OUT_DIR}/libwarnlib.so" ${GLIB_LIBS}

    g-ir-scanner --quiet --no-libtool \
        --namespace=WarnLib --nsversion=1.0 \
        --identifier-prefix=WarnLib --symbol-prefix=warnlib \
        --include=Gio-2.0 \
        --library=warnlib --library-path="${OUT_DIR}" \
        --pkg=gio-2.0 \
        -I"${GI_TEST_SRC}" \
        --output="${OUT_DIR}/WarnLib-1.0.gir" \
        "${GI_TEST_SRC}/warnlib.h" "${GI_TEST_SRC}/warnlib.c"

    g-ir-compiler --includedir="${OUT_DIR}" \
        "${OUT_DIR}/WarnLib-1.0.gir" \
        -o "${OUT_DIR}/WarnLib-1.0.typelib"
fi

# 6. GjsTestTools-1.0 (optional helper from reference/gjs-1.86.0 for destruction/GC tests)
if [[ -n "${GJS_REF_DIR}" ]]; then
    TOOLS_DIR="${GJS_REF_DIR}/installed-tests/js/libgjstesttools"
    if needs_rebuild "${OUT_DIR}/GjsTestTools-1.0.typelib" \
        "${TOOLS_DIR}/gjs-test-tools.cpp" "${TOOLS_DIR}/gjs-test-tools.h"; then
        echo "[gi-tests] Building GjsTestTools-1.0..."
        mkdir -p "${OUT_DIR}/include/gjs"
        cat > "${OUT_DIR}/include/gjs/auto.h" <<'EOF'
#pragma once
#include <atomic>
#include <glib.h>
namespace Gjs {
template <typename T, typename V, void (*free_fn)(V*)>
class AutoPointer {
    T* ptr_;
public:
    explicit AutoPointer(T* p = nullptr) : ptr_(p) {}
    ~AutoPointer() { if (ptr_) free_fn(ptr_); }
    AutoPointer(const AutoPointer&) = delete;
    AutoPointer& operator=(const AutoPointer&) = delete;
    T* operator->() const { return ptr_; }
    T* get() const { return ptr_; }
};
}
EOF
        # shellcheck disable=SC2086
        g++ -shared -fPIC -O2 -std=c++17 -Wno-deprecated-declarations \
            -I"${OUT_DIR}/include" -I"${GJS_REF_DIR}" ${GLIB_CFLAGS} \
            "${TOOLS_DIR}/gjs-test-tools.cpp" \
            -Wl,-soname,libgjstesttools.so \
            -o "${OUT_DIR}/libgjstesttools.so" ${GLIB_LIBS}

        g-ir-scanner --quiet --no-libtool \
            --namespace=GjsTestTools --nsversion=1.0 \
            --symbol-prefix=gjs_test_tools \
            --include=GObject-2.0 --include=Gio-2.0 \
            --library=gjstesttools --library-path="${OUT_DIR}" \
            --pkg=gio-2.0 \
            -I"${OUT_DIR}/include" -I"${GJS_REF_DIR}" \
            --output="${OUT_DIR}/GjsTestTools-1.0.gir" \
            "${TOOLS_DIR}/gjs-test-tools.h" "${TOOLS_DIR}/gjs-test-tools.cpp"

        g-ir-compiler --includedir="${OUT_DIR}" \
            "${OUT_DIR}/GjsTestTools-1.0.gir" \
            -o "${OUT_DIR}/GjsTestTools-1.0.typelib"
    fi

    # 7. jsunit.gresource (provides resource:///org/gjs/jsunit/modules/overrides etc.)
    JS_TEST_DIR="${GJS_REF_DIR}/installed-tests/js"
    if command -v glib-compile-resources >/dev/null 2>&1 && \
       needs_rebuild "${OUT_DIR}/jsunit.gresource" "${JS_TEST_DIR}/jsunit.gresources.xml"; then
        echo "[gi-tests] Building jsunit.gresource..."
        glib-compile-resources \
            --sourcedir="${JS_TEST_DIR}" \
            --target="${OUT_DIR}/jsunit.gresource" \
            "${JS_TEST_DIR}/jsunit.gresources.xml"
    fi

    # 8. GSettings test schema (org.gnome.GjsTest)
    if command -v glib-compile-schemas >/dev/null 2>&1 && \
       [[ -f "${JS_TEST_DIR}/org.gnome.GjsTest.gschema.xml" ]] && \
       needs_rebuild "${OUT_DIR}/gschemas.compiled" "${JS_TEST_DIR}/org.gnome.GjsTest.gschema.xml"; then
        echo "[gi-tests] Compiling GSettings test schema..."
        cp "${JS_TEST_DIR}/org.gnome.GjsTest.gschema.xml" "${OUT_DIR}/"
        glib-compile-schemas "${OUT_DIR}"
    fi
fi

echo "[gi-tests] Ready in ${OUT_DIR}:"
ls -1 "${OUT_DIR}"/*.typelib
