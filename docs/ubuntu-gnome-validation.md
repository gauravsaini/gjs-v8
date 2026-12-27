# GJS-V8 Live Ubuntu 25.10 GNOME 49 Validation Report

Generated: `2026-12-27 22:42:07 AEDT`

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
| `A1_live_ubuntu_session` | Live user D-Bus, dconf GSettings, Adw portal, GTK 4.20 | **PASS** (25589.7 ms) | **PASS** (25791.5 ms) | **PASS** (25610.6 ms) |
| `A2_ubuntu_gnome_typelibs` | Soup 3, Pango, GDesktopEnums, Notify, Secret, static GObject | **PASS** (438.6 ms) | **PASS** (455.3 ms) | **PASS** (423.8 ms) |
| `B1_ubuntu_gresource_esm` | Real org.gnome.Shell.Extensions.src.gresource resource:/// imports | **PASS** (117.7 ms) | **PASS** (100.0 ms) | **PASS** (64.1 ms) |
| `B2_ubuntu_extensions_app_gresource_esm` | Real org.gnome.Extensions.src.gresource resource:/// imports | **PASS** (136.1 ms) | **PASS** (104.4 ms) | **PASS** (51.6 ms) |

## 3. Suite C — Real User-Installed GNOME Shell 49 Extensions (`~/.local/share/gnome-shell/extensions/*/prefs.js`)

- **Total discovered**: 18 extensions (`0` pre-GNOME-45 legacy non-ESM)
- **Oracle (`/usr/bin/gjs` 1.86.0) PASS**: **16/18** ESM extensions
- **`gjs-v8 --engine=v8` PASS**: **16/16** of oracle-passing extensions
- **`gjs-v8 --engine=spidermonkey` PASS**: **16/16** of oracle-passing extensions

| Extension UUID | `/usr/bin/gjs` 1.86 | `gjs-v8` (V8) | `gjs-v8` (SpiderMonkey) | Notes / Gap |
|---|---|---|---|---|
| `CoverflowAltTab@palatis.blogspot.com` | **FAIL** | **FAIL** | **FAIL** | Oracle also fails: `Gjs-Console-Message: 22:41:38.323: shortcutbutton constructor` |
| `Vitals@CoreCoding.com` | **PASS** | **PASS** | **PASS** | OK (V8 626.6ms, SM 515.6ms) |
| `appindicatorsupport@rgcjonas.gmail.com` | **PASS** | **PASS** | **PASS** | OK (V8 644.4ms, SM 545.3ms) |
| `bigSur-StatusArea@korpsvart` | **FAIL** | **FAIL** | **FAIL** | Oracle also fails: `(gjs:1383024): Gjs-CRITICAL **: 22:41:43.555: JS ERROR: ImportError: No JS module 'misc' found in search path` |
| `blur-my-shell@aunetx` | **PASS** | **PASS** | **PASS** | OK (V8 949.1ms, SM 840.7ms) |
| `caffeine@patapon.info` | **PASS** | **PASS** | **PASS** | OK (V8 817.4ms, SM 649.4ms) |
| `clipboard-indicator@tudmotu.com` | **PASS** | **PASS** | **PASS** | OK (V8 616.0ms, SM 536.8ms) |
| `compiz-alike-magic-lamp-effect@hermes83.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 776.7ms, SM 601.7ms) |
| `compiz-windows-effect@hermes83.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 757.1ms, SM 641.3ms) |
| `dash2dock-lite@icedman.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 751.6ms, SM 483.8ms) |
| `freon@UshakovVasilii_Github.yahoo.com` | **PASS** | **PASS** | **PASS** | OK (V8 485.5ms, SM 454.3ms) |
| `gnome-ui-tune@itstime.tech` | **PASS** | **PASS** | **PASS** | OK (V8 327.8ms, SM 301.9ms) |
| `just-perfection-desktop@just-perfection` | **PASS** | **PASS** | **PASS** | OK (V8 1059.4ms, SM 928.1ms) |
| `keylightd-control@jmylchreest.github.io` | **PASS** | **PASS** | **PASS** | OK (V8 549.5ms, SM 464.1ms) |
| `notification-configurator@exposedcat` | **PASS** | **PASS** | **PASS** | OK (V8 442.9ms, SM 364.8ms) |
| `space-bar@luchrioh` | **PASS** | **PASS** | **PASS** | OK (V8 449.0ms, SM 394.8ms) |
| `super-key@tommimon.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 345.6ms, SM 286.9ms) |
| `user-theme@gnome-shell-extensions.gcampax.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 335.9ms, SM 293.1ms) |

## 4. Suite D — Drop-In `libgjs_v8_compat.so` (`<gjs/gjs.h>`) & Packaged `v0.4.0` `.deb`

| Check | Description | Result | Time | Detail |
|---|---|---|---|---|
| `D1_dropin_compat_v8` | Drop-in libgjs_v8_compat.so (v8) | **PASS** | 364.3 ms | `zero libgjs.so.0=True` |
| `D1_dropin_compat_spidermonkey` | Drop-in libgjs_v8_compat.so (spidermonkey) | **PASS** | 319.6 ms | `zero libgjs.so.0=True` |
| `D2_deb_package_v8` | Packaged gjs-v8_0.4.0_amd64.deb (V8) | **PASS** | 295.2 ms | `DROPIN_GNOME_OK=Adwaita-dark` |
