# GJS-V8 Live GNOME Shell 49 Readiness Validation Report

Generated: `2026-12-27 16:20:50 AEDT`

## 1. Reference Environment

| Component | Version / Path |
|---|---|
| Host OS | Ubuntu 25.10 |
| Oracle GJS | `gjs 1.86.0` |
| Reference `gnome-shell` `.deb` | `gnome-shell_49.0-1ubuntu1.3_amd64.deb` |
| Reference `gir1.2-mutter-17` `.deb` | `gir1.2-mutter-17_49.0-2ubuntu5.3_amd64.deb` |
| Host `libmutter-17-0` | `49.0-2ubuntu5.3` |
| Host `gnome-shell-common` | `49.0-1ubuntu1.3` |
| Drop-in `build/adapters/dropin/libgjs.so.0` active | `True` |

All tests execute non-destructively with `GSETTINGS_BACKEND=memory`, `GDK_BACKEND=x11`, `GSK_RENDERER=cairo`, `ADW_DISABLE_PORTAL=1`, and `xvfb-run -a`. Neither `~/.local/share/gnome-shell/` nor user dconf is mutated.

## 2. Shell-1 & Shell-2 — Mutter 17 / Shell 17 Typelibs & Real GNOME Shell 49 Core JS

| Check | Description | `/usr/bin/gjs` 1.86 | `gjs-v8` (V8) | `gjs-v8` (SpiderMonkey) | Notes |
|---|---|---|---|---|---|
| `Shell-1a` | Meta/Clutter/Cogl/Mtk/Shell/St-17 typelibs, enums, classes & subclasses | **PASS** (116.9 ms) | **FAIL** (163.8 ms) | **FAIL** (123.4 ms) | v8: `line 13: expected `MTK_RECT_DICT=10,20,300,400` got `MTK_RECT_DICT=undefined,undefined,undefined,undefined``; spidermonkey: `line 13: expected `MTK_RECT_DICT=10,20,300,400` got `MTK_RECT_DICT=undefined,undefined,undefined,undefined`` |
| `Shell-1b` | Headless Mutter 17 MetaContext + real St.Label & St.BoxLayout | **PASS** (191.2 ms) | **FAIL** (1219.0 ms) | **FAIL** (1202.6 ms) | v8: `SIGSEGV (rc=139)`; spidermonkey: `SIGSEGV (rc=139)` |
| `Shell-2a` | Real org.gnome.Extensions.{src,data}.gresource & GTK4 ExtensionRow | **PASS** (247.3 ms) | **PASS** (263.0 ms) | **PASS** (236.1 ms) | Exact oracle parity |
| `Shell-2b` | Real libshell-17.so core JS (params, signalTracker, extensionUtils, Extension) | **PASS** (45.3 ms) | **PASS** (50.6 ms) | **PASS** (30.0 ms) | Exact oracle parity |

## 3. Shell-3 — All 20 Real Installed GNOME 49 `extension.js` Files

- **Total discovered**: **20** extensions (`20` GNOME 45+ ESM, `0` pre-GNOME-45 legacy non-ESM)
- **ESM Load + `Extension` Instantiation**: Oracle **16/20** | **V8 17/16** | **SpiderMonkey 17/16**
- **Headless `enable()`/`disable()` Lifecycle**: Oracle **5/20** | **V8 5/5** | **SpiderMonkey 5/5**
- **Exact Stage Parity vs Oracle (all 20)**: **V8 17/20** | **SpiderMonkey 17/20**

| Extension UUID | Origin | `/usr/bin/gjs` 1.86 | `gjs-v8` (V8) | `gjs-v8` (SM) | Notes |
|---|---|---|---|---|---|
| `CoverflowAltTab@palatis.blogspot.com` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (TypeError: Cannot read properties of null (reading 'connect')) |
| `Vitals@CoreCoding.com` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (loaded; enable() SIGABRT (rc=134)) |
| `appindicatorsupport@rgcjonas.gmail.com` | user | **FAIL** | **FAIL** | **FAIL** | Parity (Uncaught exception: Error: undefined has no method named read) |
| `bigSur-StatusArea@korpsvart` | user | **FAIL** | **FAIL** | **FAIL** | Parity (Uncaught exception: TypeError: Cannot read properties of undefined (reading 'main')) |
| `blur-my-shell@aunetx` | user | **LOAD_ONLY** | **FAIL** | **FAIL** | V8: `Uncaught exception: TypeError: Cannot read properties of undefined (reading 'tweener')`; SM: `Uncaught exception: file:///home/gsai/.local/share/gnome-shell/extensions/blur-my-shell@aunetx/components/appfolders.js:9: can't access property "twee` |
| `caffeine@patapon.info` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (loaded; enable() SIGSEGV (rc=139)) |
| `clipboard-indicator@tudmotu.com` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (loaded; enable() SIGABRT (rc=134)) |
| `compiz-alike-magic-lamp-effect@hermes83.github.com` | user | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | Parity (132.8ms) |
| `compiz-windows-effect@hermes83.github.com` | user | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | Parity (139.9ms) |
| `dash2dock-lite@icedman.github.com` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (TypeError: Cannot set properties of undefined (setting 'reactive')) |
| `focused-window-dbus@flexagoon.com` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (loaded; enable() SIGSEGV (rc=139)) |
| `freon@UshakovVasilii_Github.yahoo.com` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (loaded; enable() SIGABRT (rc=134)) |
| `gnome-ui-tune@itstime.tech` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (TypeError: Cannot read properties of null (reading 'ease')) |
| `just-perfection-desktop@just-perfection` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (TypeError: bannerBin.get_y_align is not a function) |
| `keylightd-control@jmylchreest.github.io` | user | **FAIL** | **LOAD_ONLY** | **LOAD_ONLY** | V8: `loaded; enable() SIGSEGV (rc=139)`; SM: `loaded; enable() SIGSEGV (rc=139)` |
| `notification-configurator@exposedcat` | user | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | Parity (138.3ms) |
| `space-bar@luchrioh` | user | **FAIL** | **LOAD_ONLY** | **LOAD_ONLY** | V8: `loaded; enable() SIGSEGV (rc=139)`; SM: `loaded; enable() SIGSEGV (rc=139)` |
| `super-key@tommimon.github.com` | user | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | Parity (128.6ms) |
| `user-theme@gnome-shell-extensions.gcampax.github.com` | user | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | Parity (128.5ms) |
| `snapd-prompting@canonical.com` | system | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (TypeError: Cannot read properties of undefined (reading 'gobject_prototype_symbol')) |

## 4. Shell-4 — Real Ubuntu GNOME Shell 49 `nm -D -u` `gjs_*` Symbol Audit

Ubuntu 25.10's `/usr/bin/gnome-shell` (`6` imports) and `/usr/lib/gnome-shell/libshell-17.so` (`1` import) together require **7 unique `gjs_*` symbols** from `libgjs.so.0` (out of `92` exported by system `/usr/lib/x86_64-linux-gnu/libgjs.so.0`).

| Target Shared Library | Present | `SONAME` | GNOME Shell 49 Coverage | Total `gjs_*` Exports |
|---|---|---|---|---|
| `build/adapters/libgjs_v8_compat.so` | `True` | `libgjs_v8_compat.so` | **7/7** | `38` |
| `build/adapters/dropin/libgjs.so.0` | `True` | `libgjs.so.0` | **7/7** | `38` |

| Required `gjs_*` Symbol | Imported By | `libgjs_v8_compat.so` | `dropin/libgjs.so.0` |
|---|---|---|---|
| `gjs_context_eval_module_file` | `/usr/bin/gnome-shell` | **YES** | **YES** |
| `gjs_context_get_profiler` | `/usr/bin/gnome-shell` | **YES** | **YES** |
| `gjs_context_get_type` | `libshell-17.so` | **YES** | **YES** |
| `gjs_dumpstack` | `/usr/bin/gnome-shell` | **YES** | **YES** |
| `gjs_profiler_set_fd` | `/usr/bin/gnome-shell` | **YES** | **YES** |
| `gjs_profiler_start` | `/usr/bin/gnome-shell` | **YES** | **YES** |
| `gjs_profiler_stop` | `/usr/bin/gnome-shell` | **YES** | **YES** |
