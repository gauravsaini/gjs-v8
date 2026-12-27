#!/usr/bin/env bash
# Non-sudo, idempotent fetcher for Ubuntu 25.10 GNOME Shell 49 reference
# binaries, typelibs (Meta-17, Clutter-17, Cogl-17, Mtk-17, Shell-17, St-17),
# and embedded JS resources.
#
# Extracts into gitignored third_party/gnome-shell-sysroot/ (never under /home).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
THIRD_PARTY_DIR="$(readlink -f "$ROOT_DIR/third_party" 2>/dev/null || echo "$ROOT_DIR/third_party")"
SYSROOT_DIR="${GJS_GNOME_SHELL_SYSROOT:-$THIRD_PARTY_DIR/gnome-shell-sysroot}"
DEBS_DIR="$SYSROOT_DIR/debs"
STAMP_FILE="$SYSROOT_DIR/.fetched-packages"

# Core Ubuntu 25.10 GNOME Shell 49 packages + direct typelib dependencies
PACKAGES=(
    gnome-shell
    gir1.2-mutter-17
    gir1.2-nm-1.0
    gir1.2-polkit-1.0
    gir1.2-gcr-4
    gir1.2-gck-2
    gir1.2-gnomedesktop-4.0
    gir1.2-gnomebg-4.0
    gir1.2-upowerglib-1.0
)

FORCE=0
if [[ "${1:-}" == "--force" ]]; then
    FORCE=1
fi

mkdir -p "$SYSROOT_DIR" "$DEBS_DIR"

EXPECTED_MANIFEST="$(printf '%s\n' "${PACKAGES[@]}" | sort)"
if [[ "$FORCE" -eq 0 && -f "$STAMP_FILE" && -x "$SYSROOT_DIR/usr/bin/gnome-shell" && -f "$SYSROOT_DIR/usr/lib/gnome-shell/libshell-17.so" ]]; then
    if [[ "$(cat "$STAMP_FILE")" == "$EXPECTED_MANIFEST" ]]; then
        echo "[fetch_gnome_shell_ref] Already populated at $SYSROOT_DIR (pass --force to re-extract)"
        exit 0
    fi
fi

echo "[fetch_gnome_shell_ref] Downloading packages into $DEBS_DIR ..."
(
    cd "$DEBS_DIR"
    for pkg in "${PACKAGES[@]}"; do
        if compgen -G "${pkg}_*.deb" >/dev/null 2>&1 && [[ "$FORCE" -eq 0 ]]; then
            echo "  [cached] $pkg"
            continue
        fi
        echo "  [apt-get download] $pkg"
        apt-get download "$pkg" >/dev/null
    done
)

echo "[fetch_gnome_shell_ref] Extracting .deb archives into $SYSROOT_DIR ..."
for deb in "$DEBS_DIR"/*.deb; do
    echo "  [dpkg-deb -x] $(basename "$deb")"
    dpkg-deb -x "$deb" "$SYSROOT_DIR"
done

printf '%s\n' "$EXPECTED_MANIFEST" > "$STAMP_FILE"
echo "[fetch_gnome_shell_ref] Done. Key artifacts:"
ls -lh "$SYSROOT_DIR/usr/bin/gnome-shell" "$SYSROOT_DIR/usr/lib/gnome-shell/libshell-17.so" "$SYSROOT_DIR/usr/lib/gnome-shell/libst-17.so"
find "$SYSROOT_DIR/usr" -name '*.typelib' | sort
