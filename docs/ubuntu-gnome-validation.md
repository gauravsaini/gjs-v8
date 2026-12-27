# GJS-V8 Live Ubuntu 25.10 GNOME 49 Validation Report

Generated: `2026-12-28 00:18:27 AEDT`

## 1. Host Environment

| Component | Detected Version / State |
|---|---|
| OS | Ubuntu 25.10 |
| System GJS Oracle | `gjs 1.86.0` |
| GTK 4 (`gir1.2-gtk-4.0`) | `4.20.1+ds-2` |
| libadwaita (`gir1.2-adw-1`) | `1.8.0-1ubuntu2` |
| `gnome-shell-common` | `49.0-1ubuntu1.3` |
| `libmutter-17-0` | `49.0-2ubuntu5.3` |
| `/usr/bin/gnome-shell` binary | `not installed` |
| Live User D-Bus | `unix:path=/run/user/1000/bus` |

> **Scope Note**: The `/usr/bin/gnome-shell` compositor binary and `Shell`/`St`/`Shew` typelibs are not installed on this host (`gnome-shell-common 49.0` and 18 user-installed GNOME 49 Shell extensions are present). Therefore, this validation exercises live Ubuntu user D-Bus/dconf/portal integration, GTK 4.20 + libadwaita 1.8, Ubuntu GNOME typelibs, Ubuntu's real `/usr/share/gnome-shell/*.gresource` ESM bundles, and the real user-installed GNOME 49 extension `prefs.js` dialogs (with `GSETTINGS_BACKEND=memory` so user settings are never mutated).

## 2. Suite A & B — Live Ubuntu Session, GNOME Typelibs & Real `.gresource` ESM Modules

| Test | Description | `/usr/bin/gjs` 1.86 | `gjs-v8` (V8) | `gjs-v8` (SpiderMonkey) |
|---|---|---|---|---|
| `A1_live_ubuntu_session` | Live user D-Bus, dconf GSettings, Adw portal, GTK 4.20 | **PASS** (25335.1 ms) | **PASS** (25447.8 ms) | **PASS** (25427.6 ms) |
| `A2_ubuntu_gnome_typelibs` | Soup 3, Pango, GDesktopEnums, Notify, Secret, static GObject | **PASS** (244.4 ms) | **PASS** (282.9 ms) | **PASS** (287.0 ms) |
| `B1_ubuntu_gresource_esm` | Real org.gnome.Shell.Extensions.src.gresource resource:/// imports | **PASS** (44.3 ms) | **PASS** (64.4 ms) | **PASS** (44.9 ms) |
| `B2_ubuntu_extensions_app_gresource_esm` | Real org.gnome.Extensions.src.gresource resource:/// imports | **PASS** (40.7 ms) | **PASS** (58.8 ms) | **PASS** (42.2 ms) |

## 3. Suite C — Real User-Installed GNOME Shell 49 Extensions (`~/.local/share/gnome-shell/extensions/*/prefs.js`)

- **Total discovered**: 18 extensions (`0` pre-GNOME-45 legacy non-ESM)
- **Oracle (`/usr/bin/gjs` 1.86.0) PASS**: **16/18** ESM extensions
- **`gjs-v8 --engine=v8` PASS**: **16/16** of oracle-passing extensions
- **`gjs-v8 --engine=spidermonkey` PASS**: **16/16** of oracle-passing extensions

| Extension UUID | `/usr/bin/gjs` 1.86 | `gjs-v8` (V8) | `gjs-v8` (SpiderMonkey) | Notes / Gap |
|---|---|---|---|---|
| `CoverflowAltTab@palatis.blogspot.com` | **FAIL** | **FAIL** | **FAIL** | Oracle also fails: `Gjs-Console-Message: 00:18:02.574: shortcutbutton constructor` |
| `Vitals@CoreCoding.com` | **PASS** | **PASS** | **PASS** | OK (V8 407.4ms, SM 401.3ms) |
| `appindicatorsupport@rgcjonas.gmail.com` | **PASS** | **PASS** | **PASS** | OK (V8 437.8ms, SM 460.2ms) |
| `bigSur-StatusArea@korpsvart` | **FAIL** | **FAIL** | **FAIL** | Oracle also fails: `(gjs:1798376): Gjs-CRITICAL **: 00:18:06.130: JS ERROR: ImportError: No JS module 'misc' found in search path` |
| `blur-my-shell@aunetx` | **PASS** | **PASS** | **PASS** | OK (V8 621.6ms, SM 642.8ms) |
| `caffeine@patapon.info` | **PASS** | **PASS** | **PASS** | OK (V8 548.7ms, SM 536.9ms) |
| `clipboard-indicator@tudmotu.com` | **PASS** | **PASS** | **PASS** | OK (V8 422.4ms, SM 423.0ms) |
| `compiz-alike-magic-lamp-effect@hermes83.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 579.8ms, SM 622.6ms) |
| `compiz-windows-effect@hermes83.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 612.9ms, SM 641.6ms) |
| `dash2dock-lite@icedman.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 769.6ms, SM 842.3ms) |
| `freon@UshakovVasilii_Github.yahoo.com` | **PASS** | **PASS** | **PASS** | OK (V8 409.8ms, SM 412.4ms) |
| `gnome-ui-tune@itstime.tech` | **PASS** | **PASS** | **PASS** | OK (V8 387.0ms, SM 425.0ms) |
| `just-perfection-desktop@just-perfection` | **PASS** | **PASS** | **PASS** | OK (V8 839.7ms, SM 898.7ms) |
| `keylightd-control@jmylchreest.github.io` | **PASS** | **PASS** | **PASS** | OK (V8 510.8ms, SM 513.4ms) |
| `notification-configurator@exposedcat` | **PASS** | **PASS** | **PASS** | OK (V8 467.0ms, SM 483.7ms) |
| `space-bar@luchrioh` | **PASS** | **PASS** | **PASS** | OK (V8 520.4ms, SM 541.7ms) |
| `super-key@tommimon.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 380.9ms, SM 361.1ms) |
| `user-theme@gnome-shell-extensions.gcampax.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 359.8ms, SM 363.4ms) |

## 4. Suite D — Drop-In `libgjs_v8_compat.so` (`<gjs/gjs.h>`) & Packaged `v0.4.0` `.deb`

| Check | Description | Result | Time | Detail |
|---|---|---|---|---|
| `D1_dropin_compat_v8` | Drop-in libgjs_v8_compat.so (v8) | **PASS** | 358.7 ms | `zero libgjs.so.0=True` |
| `D1_dropin_compat_spidermonkey` | Drop-in libgjs_v8_compat.so (spidermonkey) | **PASS** | 366.7 ms | `zero libgjs.so.0=True` |
| `D2_deb_package_v8` | Packaged gjs-v8_0.4.0_amd64.deb (V8) | **PASS** | 274.1 ms | `DROPIN_GNOME_OK=Adwaita-dark` |
