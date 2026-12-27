# GJS-V8 Live GNOME Shell 49 Readiness Validation Report

Generated: `2026-12-27 17:07:52 AEDT`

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

All tests run non-destructively with `GSETTINGS_BACKEND=memory`, `GDK_BACKEND=x11`, `GSK_RENDERER=cairo`, `ADW_DISABLE_PORTAL=1`, and `xvfb-run -a`. The suite never modifies `~/.local/share/gnome-shell/` or user dconf.

## 2. Shell-1 & Shell-2 — Mutter 17 / Shell 17 Typelibs & Real GNOME Shell 49 Core JS

| Check | Description | `/usr/bin/gjs` 1.86 | `gjs-v8` (V8) | `gjs-v8` (SpiderMonkey) | Notes |
|---|---|---|---|---|---|
| `Shell-1a` | Meta/Clutter/Cogl/Mtk/Shell/St-17 typelibs, enums, classes & subclasses | **PASS** (118.3 ms) | **FAIL** (178.2 ms) | **FAIL** (139.9 ms) | v8: `line 13: expected 'MTK_RECT_DICT=10,20,300,400' got 'MTK_RECT_DICT=0,0,0,0'`; spidermonkey: `line 13: expected 'MTK_RECT_DICT=10,20,300,400' got 'MTK_RECT_DICT=0,0,0,0'` |
| `Shell-1b` | Headless Mutter 17 MetaContext + real St.Label & St.BoxLayout | **PASS** (196.3 ms) | **PASS** (236.0 ms) | **PASS** (221.9 ms) | Exact oracle parity |
| `Shell-2a` | Real org.gnome.Extensions.{src,data}.gresource & GTK4 ExtensionRow | **PASS** (251.7 ms) | **PASS** (276.5 ms) | **PASS** (243.0 ms) | Exact oracle parity |
| `Shell-2b` | Real libshell-17.so core JS (params, signalTracker, extensionUtils, Extension) | **PASS** (45.8 ms) | **PASS** (52.8 ms) | **PASS** (30.8 ms) | Exact oracle parity |

## 3. Shell-3 — All 20 Real Installed GNOME 49 `extension.js` Files

- **Total discovered**: **20** extensions (`19` user + `1` system; `1` pre-GNOME-45 legacy `bigSur-StatusArea@korpsvart`)
- **ESM Load + `Extension` Instantiation**: Oracle **16/20** | **V8 15/16** of oracle-loading (`17/20` total) | **SpiderMonkey 15/16** of oracle-loading (`17/20` total)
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
| `compiz-alike-magic-lamp-effect@hermes83.github.com` | user | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | Parity (137.0ms) |
| `compiz-windows-effect@hermes83.github.com` | user | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | Parity (143.0ms) |
| `dash2dock-lite@icedman.github.com` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (TypeError: Cannot set properties of undefined (setting 'reactive')) |
| `focused-window-dbus@flexagoon.com` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (loaded; enable() SIGSEGV (rc=139)) |
| `freon@UshakovVasilii_Github.yahoo.com` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (loaded; enable() SIGABRT (rc=134)) |
| `gnome-ui-tune@itstime.tech` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (TypeError: Cannot read properties of null (reading 'ease')) |
| `just-perfection-desktop@just-perfection` | user | **LOAD_ONLY** | **LOAD_ONLY** | **LOAD_ONLY** | Parity (TypeError: bannerBin.get_y_align is not a function) |
| `keylightd-control@jmylchreest.github.io` | user | **FAIL** | **LOAD_ONLY** | **LOAD_ONLY** | V8: `loaded; enable() SIGSEGV (rc=139)`; SM: `loaded; enable() SIGSEGV (rc=139)` |
| `notification-configurator@exposedcat` | user | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | Parity (142.5ms) |
| `space-bar@luchrioh` | user | **FAIL** | **LOAD_ONLY** | **LOAD_ONLY** | V8: `loaded; enable() SIGSEGV (rc=139)`; SM: `loaded; enable() SIGSEGV (rc=139)` |
| `super-key@tommimon.github.com` | user | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | Parity (131.2ms) |
| `user-theme@gnome-shell-extensions.gcampax.github.com` | user | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | **LIFECYCLE_PASS** | Parity (132.6ms) |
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

## 5. Standalone Regression Test & Remaining Gaps

- **Standalone regression (`tests/shell/test_gnome_shell49_lifecycle.mjs`)**: Verifies GNOME Shell 49 `Extension`, `SignalTracker`, `TransientSignalHolder`, `InjectionManager`, and `GObject.registerClass` subclassing lifecycle. Passes on `/usr/bin/gjs`, V8, and SpiderMonkey with zero GLib/GObject warnings.
- **Remaining minor gaps vs `/usr/bin/gjs` 1.86.0**:
  1. `new Mtk.Rectangle({ x, y, width, height })` initializes fields to `0` when the boxed struct also exposes a positional C constructor (`mtk_rectangle_new`); field mutation (`r.x = 5`) works on both engines.
  2. Legacy `imports.tweener.tweener` (referenced by `blur-my-shell@aunetx/components/appfolders.js`) is not bundled.
  3. Private `imports._gi.{gobject_prototype_symbol, hook_up_vfunc_symbol}` (used by `InjectionManager.overrideMethod` for `vfunc_*` hooks) is not exposed.
