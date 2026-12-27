# GJS-V8 Live Ubuntu 25.10 GNOME 49 Validation Report

Generated: `2026-12-27 15:06:59 AEDT`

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
| `A1_live_ubuntu_session` | Live user D-Bus, dconf GSettings, Adw portal, GTK 4.20 | **PASS** (25322.6 ms) | **PASS** (25379.3 ms) | **PASS** (25352.0 ms) |
| `A2_ubuntu_gnome_typelibs` | Soup 3, Pango, GDesktopEnums, Notify, Secret, static GObject | **PASS** (270.6 ms) | **PASS** (275.1 ms) | **PASS** (244.3 ms) |
| `B1_ubuntu_gresource_esm` | Real org.gnome.Shell.Extensions.src.gresource resource:/// imports | **PASS** (54.2 ms) | **PASS** (48.3 ms) | **PASS** (22.7 ms) |

## 3. Suite C — Real User-Installed GNOME Shell 49 Extensions (`~/.local/share/gnome-shell/extensions/*/prefs.js`)

- **Total discovered**: 18 extensions (`0` pre-GNOME-45 legacy non-ESM)
- **Oracle (`/usr/bin/gjs` 1.86.0) PASS**: **16/18** ESM extensions
- **`gjs-v8 --engine=v8` PASS**: **12/16** of oracle-passing extensions
- **`gjs-v8 --engine=spidermonkey` PASS**: **12/16** of oracle-passing extensions

| Extension UUID | `/usr/bin/gjs` 1.86 | `gjs-v8` (V8) | `gjs-v8` (SpiderMonkey) | Notes / Gap |
|---|---|---|---|---|
| `CoverflowAltTab@palatis.blogspot.com` | **FAIL** | **FAIL** | **FAIL** | Oracle also fails: `Gjs-Console-Message: 15:06:38.598: shortcutbutton constructor` |
| `Vitals@CoreCoding.com` | **PASS** | **FAIL** | **FAIL** | V8: `Uncaught exception: TypeError: GObject.Class is not a constructor` |
| `appindicatorsupport@rgcjonas.gmail.com` | **PASS** | **PASS** | **PASS** | OK (V8 332.3ms, SM 301.6ms) |
| `bigSur-StatusArea@korpsvart` | **FAIL** | **FAIL** | **FAIL** | Oracle also fails: `(gjs:2145556): Gjs-CRITICAL **: 15:06:41.221: JS ERROR: ImportError: No JS module 'misc' found in search path` |
| `blur-my-shell@aunetx` | **PASS** | **FAIL** | **FAIL** | V8: `#` |
| `caffeine@patapon.info` | **PASS** | **FAIL** | **FAIL** | V8: `Segmentation fault (core dumped)` |
| `clipboard-indicator@tudmotu.com` | **PASS** | **PASS** | **PASS** | OK (V8 324.6ms, SM 287.4ms) |
| `compiz-alike-magic-lamp-effect@hermes83.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 404.5ms, SM 325.7ms) |
| `compiz-windows-effect@hermes83.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 395.7ms, SM 324.8ms) |
| `dash2dock-lite@icedman.github.com` | **PASS** | **FAIL** | **FAIL** | V8: `Uncaught exception: TypeError: Gio.DBusProxy.makeProxyWrapper is not a function` |
| `freon@UshakovVasilii_Github.yahoo.com` | **PASS** | **PASS** | **PASS** | OK (V8 334.5ms, SM 294.8ms) |
| `gnome-ui-tune@itstime.tech` | **PASS** | **PASS** | **PASS** | OK (V8 322.7ms, SM 271.0ms) |
| `just-perfection-desktop@just-perfection` | **PASS** | **PASS** | **PASS** | OK (V8 558.1ms, SM 515.5ms) |
| `keylightd-control@jmylchreest.github.io` | **PASS** | **PASS** | **PASS** | OK (V8 374.2ms, SM 335.3ms) |
| `notification-configurator@exposedcat` | **PASS** | **PASS** | **PASS** | OK (V8 343.8ms, SM 294.9ms) |
| `space-bar@luchrioh` | **PASS** | **PASS** | **PASS** | OK (V8 389.3ms, SM 335.4ms) |
| `super-key@tommimon.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 291.5ms, SM 254.9ms) |
| `user-theme@gnome-shell-extensions.gcampax.github.com` | **PASS** | **PASS** | **PASS** | OK (V8 317.1ms, SM 291.1ms) |

## 4. Suite D — Drop-In `libgjs_v8_compat.so` (`<gjs/gjs.h>`) & Packaged `v0.3.0` `.deb`

| Check | Description | Result | Time | Detail |
|---|---|---|---|---|
| `D1_dropin_compat_v8` | Drop-in libgjs_v8_compat.so (v8) | **PASS** | 305.3 ms | `zero libgjs.so.0=True` |
| `D1_dropin_compat_spidermonkey` | Drop-in libgjs_v8_compat.so (spidermonkey) | **PASS** | 289.7 ms | `zero libgjs.so.0=True` |
| `D2_deb_package_v8` | Packaged gjs-v8_0.3.0_amd64.deb (V8) | **PASS** | 290.4 ms | `DROPIN_GNOME_OK=Adwaita-dark` |
