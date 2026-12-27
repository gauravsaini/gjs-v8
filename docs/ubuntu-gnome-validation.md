# GJS-V8 Live Ubuntu 25.10 GNOME 49 Validation Report

Generated: `2026-12-27 15:52:32 AEDT`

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
| `A1_live_ubuntu_session` | Live user D-Bus, dconf GSettings, Adw portal, GTK 4.20 | **PASS** (25328.3 ms) | **PASS** (25382.8 ms) | **PASS** (25318.9 ms) |
| `A2_ubuntu_gnome_typelibs` | Soup 3, Pango, GDesktopEnums, Notify, Secret, static GObject | **PASS** (242.7 ms) | **PASS** (252.6 ms) | **PASS** (233.5 ms) |
| `B1_ubuntu_gresource_esm` | Real org.gnome.Shell.Extensions.src.gresource resource:/// imports | **PASS** (43.1 ms) | **PASS** (43.1 ms) | **PASS** (24.0 ms) |
| `B2_ubuntu_extensions_app_gresource_esm` | Real org.gnome.Extensions.src.gresource resource:/// imports | **PASS** (39.8 ms) | **PASS** (41.6 ms) | **PASS** (21.4 ms) |

## 3. Suite C — Real User-Installed GNOME Shell 49 Extensions (`~/.local/share/gnome-shell/extensions/*/prefs.js`)

- **Total discovered**: 18 extensions (`0` pre-GNOME-45 legacy non-ESM)
- **Oracle (`/usr/bin/gjs` 1.86.0) PASS**: **16/18** ESM extensions
- **`gjs-v8 --engine=v8` PASS**: **16/16** of oracle-passing extensions
- **`gjs-v8 --engine=spidermonkey` PASS**: **16/16** of oracle-passing extensions

| Extension UUID | `/usr/bin/gjs` 1.86 | `gjs-v8` (V8) | `gjs-v8` (SpiderMonkey) | Notes / Gap |
|---|---|---|---|---|
| `CoverflowAltTab@palatis.blogspot.com` | **FAIL** | **FAIL** | **FAIL** | Oracle also fails: `Gjs-Console-Message: 15:52:13.424: shortcutbutton constructor` |
| `Vitals@CoreCoding.com` | **PASS** | **PASS** | **PASS** | OK (V8 318.2ms, SM 280.2ms) |
| `appindicatorsupport@rgcjonas.gmail.com` | **PASS** | **PASS** | **PASS** | OK (V8 370.0ms, SM 321.3ms) |
| `bigSur-StatusArea@korpsvart` | **FAIL** | **FAIL** | **FAIL** | Oracle also fails: `(gjs:2544227): Gjs-CRITICAL **: 15:52:16.239: JS ERROR: ImportError: No JS module 'misc' found in search path` |
| `blur-my-shell@aunetx` | **PASS** | **PASS** | **PASS** | OK (V8 455.2ms, SM 412.2ms) |
| `caffeine@patapon.info` | **PASS** | **PASS** | **PASS** | OK (V8 385.9ms, SM 323.5ms) |
| `clipboard-indicator@tudmotu.com` | **PASS** | **PASS** | **PASS** | OK (V8 330.4ms, SM 287.2ms) |
| `compiz-alike-magic-lamp-effect@hermes83.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 400.1ms, SM 325.7ms) |
| `compiz-windows-effect@hermes83.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 390.9ms, SM 328.2ms) |
| `dash2dock-lite@icedman.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 593.4ms, SM 464.6ms) |
| `freon@UshakovVasilii_Github.yahoo.com` | **PASS** | **PASS** | **PASS** | OK (V8 340.1ms, SM 367.2ms) |
| `gnome-ui-tune@itstime.tech` | **PASS** | **PASS** | **PASS** | OK (V8 323.9ms, SM 269.3ms) |
| `just-perfection-desktop@just-perfection` | **PASS** | **PASS** | **PASS** | OK (V8 561.9ms, SM 500.5ms) |
| `keylightd-control@jmylchreest.github.io` | **PASS** | **PASS** | **PASS** | OK (V8 388.3ms, SM 323.2ms) |
| `notification-configurator@exposedcat` | **PASS** | **PASS** | **PASS** | OK (V8 345.8ms, SM 303.1ms) |
| `space-bar@luchrioh` | **PASS** | **PASS** | **PASS** | OK (V8 419.6ms, SM 364.5ms) |
| `super-key@tommimon.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 297.5ms, SM 282.4ms) |
| `user-theme@gnome-shell-extensions.gcampax.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 322.5ms, SM 258.7ms) |

## 4. Suite D — Drop-In `libgjs_v8_compat.so` (`<gjs/gjs.h>`) & Packaged `v0.4.0` `.deb`

| Check | Description | Result | Time | Detail |
|---|---|---|---|---|
| `D1_dropin_compat_v8` | Drop-in libgjs_v8_compat.so (v8) | **PASS** | 306.1 ms | `zero libgjs.so.0=True` |
| `D1_dropin_compat_spidermonkey` | Drop-in libgjs_v8_compat.so (spidermonkey) | **PASS** | 274.6 ms | `zero libgjs.so.0=True` |
| `D2_deb_package_v8` | Packaged gjs-v8_0.4.0_amd64.deb (V8) | **PASS** | 281.9 ms | `DROPIN_GNOME_OK=Adwaita-dark` |
