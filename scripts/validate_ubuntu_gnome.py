#!/usr/bin/env python3
"""Live Ubuntu 25.10 GNOME 49 Validation Suite for GJS-V8.

Non-destructively validates GJS-V8 (`--engine=v8` and `--engine=spidermonkey`)
against system `/usr/bin/gjs` 1.86.0 directly on the current Ubuntu GNOME host:

  Suite A: Live Ubuntu user session (live D-Bus, live dconf GSettings, live
           Adw.StyleManager portal check, GTK 4.20, libadwaita 1.8, Soup 3.0,
           Pango 1.0, GDesktopEnums 3.0, Notify 0.7, Secret 1.0, GObject static
           symbol metadata).
  Suite B: Real Ubuntu `/usr/share/gnome-shell/org.gnome.Shell.Extensions.src.gresource`
           and `/usr/share/gnome-shell/org.gnome.Extensions.src.gresource`
           ESM module loading directly via `resource:///`.
  Suite C: Real user-installed GNOME 49 Shell extensions under
           `~/.local/share/gnome-shell/extensions/*/prefs.js` (isolated with
           `GSETTINGS_BACKEND=memory` so user preferences are never mutated).
  Suite D: Drop-in `libgjs_v8_compat.so` (`<gjs/gjs.h>`) host & packaged
           `dist-stage/gjs-v8_0.4.0_amd64.deb` live Ubuntu validation.

Generates `docs/ubuntu-gnome-validation.md`.
"""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GJS_V8 = ROOT / "target/release/gjs-v8"
if not GJS_V8.exists():
    GJS_V8 = ROOT / "target/debug/gjs-v8"
SYS_GJS = "/usr/bin/gjs"

ENGINES = [
    ("system_gjs", [SYS_GJS]),
    ("v8", [str(GJS_V8), "--engine=v8"]),
    ("spidermonkey", [str(GJS_V8), "--engine=spidermonkey"]),
]


def base_env(disable_portal=True, memory_gsettings=False):
    env = os.environ.copy()
    env.pop("WAYLAND_DISPLAY", None)
    env["GDK_BACKEND"] = "x11"
    env["GSK_RENDERER"] = "cairo"
    env["GTK_A11Y"] = "none"
    if disable_portal:
        env["ADW_DISABLE_PORTAL"] = "1"
    else:
        env.pop("ADW_DISABLE_PORTAL", None)
    if memory_gsettings:
        env["GSETTINGS_BACKEND"] = "memory"
    return env


def run_js_module(engine_cmd, script_path, *, xvfb=True, disable_portal=True,
                  memory_gsettings=False, timeout=25, extra_env=None):
    env = base_env(disable_portal=disable_portal, memory_gsettings=memory_gsettings)
    if extra_env:
        env.update(extra_env)
    cmd = (["xvfb-run", "-a"] if xvfb else []) + [*engine_cmd, "-m", str(script_path)]
    t0 = time.perf_counter()
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, env=env, timeout=timeout)
        dt_ms = round((time.perf_counter() - t0) * 1000.0, 1)
        return {"rc": proc.returncode, "stdout": proc.stdout, "stderr": proc.stderr, "ms": dt_ms}
    except subprocess.TimeoutExpired as e:
        dt_ms = round((time.perf_counter() - t0) * 1000.0, 1)
        return {
            "rc": 124,
            "stdout": (e.stdout.decode("utf-8", "replace") if isinstance(e.stdout, bytes) else (e.stdout or "")),
            "stderr": f"TIMEOUT after {timeout}s",
            "ms": dt_ms,
        }


def normalize_stdout(text):
    return re.sub(r"DISPLAY=:\d+", "DISPLAY=:X", text).strip()


def first_err_line(res):
    for line in (res["stderr"] + "\n" + res["stdout"]).splitlines():
        s = line.strip()
        if not s:
            continue
        if any(skip in s for skip in (
            "libEGL warning:", "Adwaita-WARNING", "Gtk-WARNING", "fusermount3:",
            "dbus-daemon[", "A connection to the bus", "Gjs-Message:",
        )):
            continue
        return s[:160]
    return f"rc={res['rc']}"


def detect_host_info():
    def cmd_out(args):
        try:
            p = subprocess.run(args, capture_output=True, text=True, timeout=5)
            return p.stdout.strip() if p.returncode == 0 else ""
        except Exception:
            return ""

    os_pretty = ""
    for line in Path("/etc/os-release").read_text().splitlines():
        if line.startswith("PRETTY_NAME="):
            os_pretty = line.split("=", 1)[1].strip().strip('"')

    def pkg_ver(pkg):
        return cmd_out(["dpkg-query", "-W", "-f=${Version}", pkg])

    return {
        "os": os_pretty or "Ubuntu",
        "gjs": cmd_out([SYS_GJS, "--version"]),
        "gtk4": pkg_ver("gir1.2-gtk-4.0"),
        "adw1": pkg_ver("gir1.2-adw-1"),
        "gnome_shell_common": pkg_ver("gnome-shell-common"),
        "gnome_shell_bin": shutil.which("gnome-shell") or "not installed",
        "libmutter": pkg_ver("libmutter-17-0"),
        "dbus_addr": os.environ.get("DBUS_SESSION_BUS_ADDRESS", "<unset>"),
    }


def run_suite_a(tmp: Path):
    print("\n=== Suite A: Live Ubuntu 25.10 Session, GTK 4.20, libadwaita 1.8 & GNOME Typelibs ===")
    results = []

    # A1: Live user session (real D-Bus, real dconf, live Adw.StyleManager portal)
    a1_script = tmp / "a1_live_session.mjs"
    a1_script.write_text(
        """import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import Gdk from 'gi://Gdk?version=4.0';
import Gtk from 'gi://Gtk?version=4.0';
import Adw from 'gi://Adw?version=1';

Adw.init();
const display = Gdk.Display.get_default();
const style = Adw.StyleManager.get_default();
const iface = new Gio.Settings({ schema_id: 'org.gnome.desktop.interface' });

const win = new Adw.PreferencesWindow({ title: 'GJS-V8 Ubuntu Validation' });
const page = new Adw.PreferencesPage({ title: 'General' });
const group = new Adw.PreferencesGroup({ title: 'GNOME Integration' });
const row = new Adw.ActionRow({ title: 'Theme', subtitle: iface.get_string('gtk-theme') });
const sw = new Adw.SwitchRow({ title: 'Dark Style', active: style.get_dark() });
group.add(row);
group.add(sw);
page.add(group);
win.add(page);

const names = Gio.DBus.session.call_sync(
    'org.freedesktop.DBus',
    '/org/freedesktop/DBus',
    'org.freedesktop.DBus',
    'ListNames',
    null,
    new GLib.VariantType('(as)'),
    Gio.DBusCallFlags.NONE,
    -1,
    null
).deepUnpack()[0];

print('DISPLAY=' + (display ? display.get_name() : 'null'));
print('GTK_THEME=' + iface.get_string('gtk-theme'));
print('COLOR_SCHEME=' + iface.get_string('color-scheme'));
print('ADW_DARK=' + style.get_dark());
print('ADW_ROW=' + row.get_title() + ':' + row.get_subtitle());
print('ADW_SW=' + sw.get_active());
print('DBUS_DCONF=' + names.includes('ca.desrt.dconf'));
print('DBUS_PORTAL=' + names.includes('org.freedesktop.portal.Desktop'));
print('DBUS_SECRETS=' + names.includes('org.freedesktop.secrets'));
win.destroy();
"""
    )

    a1_runs = {}
    for name, cmd in ENGINES:
        a1_runs[name] = run_js_module(
            cmd, a1_script, xvfb=True, disable_portal=False, memory_gsettings=False, timeout=45
        )
    oracle_out = normalize_stdout(a1_runs["system_gjs"]["stdout"])
    a1_pass = {
        k: (r["rc"] == 0 and normalize_stdout(r["stdout"]) == oracle_out and bool(oracle_out))
        for k, r in a1_runs.items()
    }
    print(f"  [A1] Live Ubuntu session (D-Bus + dconf + Adw portal + GTK4): "
          f"gjs={'PASS' if a1_pass['system_gjs'] else 'FAIL'} ({a1_runs['system_gjs']['ms']}ms) | "
          f"v8={'PASS' if a1_pass['v8'] else 'FAIL'} ({a1_runs['v8']['ms']}ms) | "
          f"sm={'PASS' if a1_pass['spidermonkey'] else 'FAIL'} ({a1_runs['spidermonkey']['ms']}ms)")
    results.append(("A1_live_ubuntu_session", "Live user D-Bus, dconf GSettings, Adw portal, GTK 4.20", a1_runs, a1_pass))

    # A2: Ubuntu GNOME typelibs + GObject static symbol metadata
    a2_script = tmp / "a2_gnome_typelibs.mjs"
    a2_script.write_text(
        """import GObject from 'gi://GObject';
import Gio from 'gi://Gio';
import Gtk from 'gi://Gtk?version=4.0';
import Adw from 'gi://Adw?version=1';
import Soup from 'gi://Soup?version=3.0';
import Pango from 'gi://Pango?version=1.0';
import GDesktopEnums from 'gi://GDesktopEnums?version=3.0';
import Notify from 'gi://Notify?version=0.7';
import Secret from 'gi://Secret?version=1';

Adw.init();

const session = new Soup.Session();
const msg = Soup.Message.new('GET', 'https://example.org/gnome');
const font = Pango.FontDescription.from_string('Cantarell Bold 11');
const colorDark = GDesktopEnums.ColorScheme.PREFER_DARK;

class UbuntuValidationGroup extends Adw.PreferencesGroup {
    static [GObject.GTypeName] = 'GjsV8UbuntuValidationGroup';
    static [GObject.signals] = {
        'validated': {},
    };
    static {
        GObject.registerClass(this);
    }
    constructor() {
        super({ title: 'Ubuntu 25.10 GNOME' });
    }
}

const grp = new UbuntuValidationGroup();
let fired = 0;
grp.connect('validated', () => { fired += 1; });
grp.emit('validated');

let notImplName = '';
try {
    throw new GObject.NotImplementedError();
} catch (e) {
    notImplName = e.name;
}

print('SOUP_URI=' + msg.get_uri().to_string());
print('SOUP_SESSION=' + (session instanceof Soup.Session));
print('PANGO_FONT=' + font.to_string());
print('GDESKTOP_DARK=' + colorDark);
print('NOTIFY_NS=' + (typeof Notify.Notification));
print('SECRET_NS=' + (typeof Secret.Schema));
print('ADW_SUBCLASS=' + grp.get_title() + ':fired=' + fired);
print('NOT_IMPL=' + notImplName);
"""
    )

    a2_runs = {}
    for name, cmd in ENGINES:
        a2_runs[name] = run_js_module(
            cmd, a2_script, xvfb=True, disable_portal=True, memory_gsettings=True, timeout=20
        )
    oracle2 = normalize_stdout(a2_runs["system_gjs"]["stdout"])
    a2_pass = {
        k: (r["rc"] == 0 and normalize_stdout(r["stdout"]) == oracle2 and bool(oracle2))
        for k, r in a2_runs.items()
    }
    print(f"  [A2] Ubuntu GNOME typelibs (Soup3, Pango, GDesktopEnums, Notify, Secret, static GObject): "
          f"gjs={'PASS' if a2_pass['system_gjs'] else 'FAIL'} ({a2_runs['system_gjs']['ms']}ms) | "
          f"v8={'PASS' if a2_pass['v8'] else 'FAIL'} ({a2_runs['v8']['ms']}ms) | "
          f"sm={'PASS' if a2_pass['spidermonkey'] else 'FAIL'} ({a2_runs['spidermonkey']['ms']}ms)")
    if not a2_pass["v8"]:
        print(f"       v8 detail: {first_err_line(a2_runs['v8'])}")
    if not a2_pass["spidermonkey"]:
        print(f"       sm detail: {first_err_line(a2_runs['spidermonkey'])}")
    results.append(("A2_ubuntu_gnome_typelibs", "Soup 3, Pango, GDesktopEnums, Notify, Secret, static GObject", a2_runs, a2_pass))
    return results


def run_suite_b(tmp: Path):
    print("\n=== Suite B: Real Ubuntu /usr/share/gnome-shell/*.gresource ESM Imports ===")
    gresource_path = "/usr/share/gnome-shell/org.gnome.Shell.Extensions.src.gresource"
    b_script = tmp / "b_gresource_esm.mjs"
    b_script.write_text(
        f"""import Gio from 'gi://Gio';

const res = Gio.Resource.load('{gresource_path}');
res._register();

const Config = await import('resource:///org/gnome/Shell/Extensions/js/misc/config.js');
const Params = await import('resource:///org/gnome/Shell/Extensions/js/misc/params.js');
const ErrorUtils = await import('resource:///org/gnome/Shell/Extensions/js/misc/errorUtils.js');
const ExtUtils = await import('resource:///org/gnome/Shell/Extensions/js/misc/extensionUtils.js');
const Shared = await import('resource:///org/gnome/Shell/Extensions/js/extensions/sharedInternals.js');

const parsed = Params.parse({{ a: 42 }}, {{ a: 1, b: 99 }});
const formatted = ErrorUtils.formatError(new Error('boom'));

print('PKG_NAME=' + Config.PACKAGE_NAME);
print('PKG_VERSION=' + Config.PACKAGE_VERSION);
print('PARAMS=' + parsed.a + ',' + parsed.b);
print('ERR_FMT=' + (formatted.message === 'boom'));
print('EXT_STATE_ACTIVE=' + ExtUtils.ExtensionState.ACTIVE);
print('EXT_TYPE_USER=' + ExtUtils.ExtensionType.PER_USER);
print('SHARED_BASE=' + (typeof Shared.ExtensionBase));
print('SHARED_GETTEXT=' + (typeof Shared.GettextWrapper));
"""
    )

    runs = {}
    for name, cmd in ENGINES:
        runs[name] = run_js_module(cmd, b_script, xvfb=False, disable_portal=True, timeout=20)
    oracle = normalize_stdout(runs["system_gjs"]["stdout"])
    passed = {
        k: (r["rc"] == 0 and normalize_stdout(r["stdout"]) == oracle and bool(oracle))
        for k, r in runs.items()
    }
    print(f"  [B1] Real Ubuntu GNOME 49 .gresource ESM imports: "
          f"gjs={'PASS' if passed['system_gjs'] else 'FAIL'} ({runs['system_gjs']['ms']}ms) | "
          f"v8={'PASS' if passed['v8'] else 'FAIL'} ({runs['v8']['ms']}ms) | "
          f"sm={'PASS' if passed['spidermonkey'] else 'FAIL'} ({runs['spidermonkey']['ms']}ms)")
    if not passed["v8"]:
        print(f"       v8 detail: {first_err_line(runs['v8'])}")
    if not passed["spidermonkey"]:
        print(f"       sm detail: {first_err_line(runs['spidermonkey'])}")

    results = [
        ("B1_ubuntu_gresource_esm", "Real org.gnome.Shell.Extensions.src.gresource resource:/// imports", runs, passed)
    ]

    ext_app_gresource = "/usr/share/gnome-shell/org.gnome.Extensions.src.gresource"
    b2_script = tmp / "b2_extensions_app_gresource_esm.mjs"
    b2_script.write_text(
        f"""import Gio from 'gi://Gio';

const res = Gio.Resource.load('{ext_app_gresource}');
res._register();

const Config = await import('resource:///org/gnome/Extensions/js/misc/config.js');
const ExtUtils = await import('resource:///org/gnome/Extensions/js/misc/extensionUtils.js');

print('EXT_APP_PROFILE=' + Config.PROFILE);
print('EXT_APP_TYPE_SYSTEM=' + ExtUtils.ExtensionType.SYSTEM);
print('EXT_APP_TYPE_USER=' + ExtUtils.ExtensionType.PER_USER);
print('EXT_APP_STATE_ACTIVE=' + ExtUtils.ExtensionState.ACTIVE);
print('EXT_APP_STATE_UNINSTALLED=' + ExtUtils.ExtensionState.UNINSTALLED);
print('EXT_APP_SERIALIZE=' + (typeof ExtUtils.serializeExtension));
print('EXT_APP_DESERIALIZE=' + (typeof ExtUtils.deserializeExtension));
print('EXT_APP_LOAD_META=' + (typeof ExtUtils.loadExtensionMetadata));
"""
    )

    runs2 = {}
    for name, cmd in ENGINES:
        runs2[name] = run_js_module(cmd, b2_script, xvfb=False, disable_portal=True, timeout=20)
    oracle2 = normalize_stdout(runs2["system_gjs"]["stdout"])
    passed2 = {
        k: (r["rc"] == 0 and normalize_stdout(r["stdout"]) == oracle2 and bool(oracle2))
        for k, r in runs2.items()
    }
    print(f"  [B2] Real Ubuntu GNOME 49 Extensions app .gresource ESM imports: "
          f"gjs={'PASS' if passed2['system_gjs'] else 'FAIL'} ({runs2['system_gjs']['ms']}ms) | "
          f"v8={'PASS' if passed2['v8'] else 'FAIL'} ({runs2['v8']['ms']}ms) | "
          f"sm={'PASS' if passed2['spidermonkey'] else 'FAIL'} ({runs2['spidermonkey']['ms']}ms)")
    if not passed2["v8"]:
        print(f"       v8 detail: {first_err_line(runs2['v8'])}")
    if not passed2["spidermonkey"]:
        print(f"       sm detail: {first_err_line(runs2['spidermonkey'])}")
    results.append(
        ("B2_ubuntu_extensions_app_gresource_esm", "Real org.gnome.Extensions.src.gresource resource:/// imports", runs2, passed2)
    )
    return results


def build_prefs_host_gresource(tmp: Path) -> Path:
    """Compile a minimal GNOME 49 ExtensionPreferences GResource using Ubuntu's real
    sharedInternals.js & misc/config.js (without gi://Shew, which requires gnome-shell)."""
    src_gresource = "/usr/share/gnome-shell/org.gnome.Shell.Extensions.src.gresource"
    res_dir = tmp / "res_src"
    (res_dir / "extensions").mkdir(parents=True, exist_ok=True)
    (res_dir / "misc").mkdir(parents=True, exist_ok=True)

    for rel, gpath in [
        ("extensions/sharedInternals.js", "/org/gnome/Shell/Extensions/js/extensions/sharedInternals.js"),
        ("misc/config.js", "/org/gnome/Shell/Extensions/js/misc/config.js"),
    ]:
        data = subprocess.check_output(["gresource", "extract", src_gresource, gpath])
        (res_dir / rel).write_bytes(data)

    # Shew-free ExtensionPreferences matching Ubuntu GNOME 49 prefs.js API
    (res_dir / "extensions/prefs.js").write_text(
        """import Adw from 'gi://Adw';
import GObject from 'gi://GObject';
import {ExtensionBase, GettextWrapper} from './sharedInternals.js';

const _registry = new Map();
export function __registerExtension(uuid, extObj) {
    _registry.set(uuid, extObj);
}

export class ExtensionPreferences extends ExtensionBase {
    static lookupByUUID(uuid) {
        return _registry.get(uuid) ?? null;
    }

    static defineTranslationFunctions(url) {
        const wrapper = new GettextWrapper(this, url);
        return wrapper.defineTranslationFunctions();
    }

    getPreferencesWidget() {
        throw new GObject.NotImplementedError();
    }

    async fillPreferencesWindow(window) {
        const widget = await this.getPreferencesWidget();
        const page = this._wrapWidget(widget);
        window.add(page);
    }

    _wrapWidget(widget) {
        if (widget instanceof Adw.PreferencesPage)
            return widget;
        const page = new Adw.PreferencesPage();
        if (widget instanceof Adw.PreferencesGroup) {
            page.add(widget);
            return page;
        }
        const group = new Adw.PreferencesGroup();
        group.add(widget);
        page.add(group);
        return page;
    }
}

export const {
    gettext, ngettext, pgettext,
} = ExtensionPreferences.defineTranslationFunctions();
"""
    )

    xml_path = tmp / "prefs-host.gresource.xml"
    xml_path.write_text(
        """<?xml version="1.0" encoding="UTF-8"?>
<gresources>
  <gresource prefix="/org/gnome/Shell/Extensions/js">
    <file>extensions/prefs.js</file>
    <file>extensions/sharedInternals.js</file>
    <file>misc/config.js</file>
  </gresource>
</gresources>
"""
    )
    out_bundle = tmp / "prefs-host.gresource"
    subprocess.run(
        [
            "glib-compile-resources",
            f"--sourcedir={res_dir}",
            f"--target={out_bundle}",
            str(xml_path),
        ],
        check=True,
    )
    return out_bundle


def run_suite_c(tmp: Path):
    print("\n=== Suite C: Real User-Installed GNOME Shell 49 Extensions (prefs.js) ===")
    ext_root = Path.home() / ".local/share/gnome-shell/extensions"
    if not ext_root.is_dir():
        print("  No user extensions directory found.")
        return []

    bundle = build_prefs_host_gresource(tmp)
    ext_dirs = sorted(
        d for d in ext_root.iterdir()
        if d.is_dir() and (d / "metadata.json").is_file() and (d / "prefs.js").is_file()
    )
    print(f"  Discovered {len(ext_dirs)} installed user extensions with metadata.json + prefs.js")

    rows = []
    for ext_dir in ext_dirs:
        uuid = ext_dir.name
        meta = json.loads((ext_dir / "metadata.json").read_text(errors="replace"))
        harness = tmp / f"ext_{re.sub(r'[^a-zA-Z0-9_]', '_', uuid)}.mjs"
        harness.write_text(
            f"""import Gio from 'gi://Gio';
import Gtk from 'gi://Gtk?version=4.0';
import Adw from 'gi://Adw?version=1';

const res = Gio.Resource.load({json.dumps(str(bundle))});
res._register();

Adw.init();

const extDirPath = {json.dumps(str(ext_dir))};
const extDir = Gio.File.new_for_path(extDirPath);
const metadata = {json.dumps(meta)};
const prefsMod = await import('file://' + extDirPath + '/prefs.js');
if (typeof prefsMod.default !== 'function') {{
    print('EXT_NON_ESM=' + {json.dumps(uuid)});
}} else {{
    const hostMod = await import('resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js');
    const prefsObj = new prefsMod.default({{ ...metadata, dir: extDir, path: extDirPath }});
    hostMod.__registerExtension({json.dumps(uuid)}, prefsObj);
    const win = new Adw.PreferencesWindow({{ title: metadata.name || {json.dumps(uuid)} }});
    await prefsObj.fillPreferencesWindow(win);
    const hasPage = win.get_visible_page() !== null;
    print('EXT_PREFS_OK=' + {json.dumps(uuid)} + ':has_page=' + hasPage);
    win.destroy();
}}
"""
        )

        runs = {}
        status = {}
        detail = {}
        for name, cmd in ENGINES:
            r = run_js_module(
                cmd, harness, xvfb=True, disable_portal=True, memory_gsettings=True, timeout=20
            )
            runs[name] = r
            out = r["stdout"]
            if r["rc"] == 0 and f"EXT_PREFS_OK={uuid}:has_page=true" in out:
                status[name] = "PASS"
                detail[name] = f"{r['ms']}ms"
            elif r["rc"] == 0 and f"EXT_NON_ESM={uuid}" in out:
                status[name] = "LEGACY"
                detail[name] = "pre-GNOME-45 non-ESM"
            else:
                status[name] = "FAIL"
                detail[name] = first_err_line(r)

        print(f"  [{uuid}] gjs={status['system_gjs']} | v8={status['v8']} | sm={status['spidermonkey']}"
              + ("" if status["v8"] == "PASS" and status["system_gjs"] == "PASS"
                 else f"  (gjs: {detail['system_gjs']} | v8: {detail['v8']})"))
        rows.append({
            "uuid": uuid,
            "name": meta.get("name", uuid),
            "shell_versions": meta.get("shell-version", []),
            "status": status,
            "detail": detail,
            "runs": runs,
        })
    return rows


def run_suite_d(tmp: Path):
    print("\n=== Suite D: Drop-In libgjs_v8_compat.so (<gjs/gjs.h>) & Packaged v0.4.0 .deb ===")
    results = []

    # D1: Compile & run drop-in <gjs/gjs.h> host against live Ubuntu Adw + GSettings
    probe_js = tmp / "d1_dropin_gnome.mjs"
    probe_js.write_text(
        """import Gio from 'gi://Gio';
import Gtk from 'gi://Gtk?version=4.0';
import Adw from 'gi://Adw?version=1';

Adw.init();
const iface = new Gio.Settings({ schema_id: 'org.gnome.desktop.interface' });
const grp = new Adw.PreferencesGroup({ title: iface.get_string('gtk-theme') });
print('DROPIN_GNOME_OK=' + grp.get_title());
"""
    )

    host_bin = tmp / "test_gjs_dropin_host"
    glib_cflags = subprocess.check_output(
        ["pkg-config", "--cflags", "glib-2.0", "gobject-2.0"], text=True
    ).split()
    glib_libs = subprocess.check_output(
        ["pkg-config", "--libs", "glib-2.0", "gobject-2.0"], text=True
    ).split()
    compile_cmd = [
        "gcc",
        "-O2",
        "-Wall",
        "-Wextra",
        f"-I{ROOT / 'third_party/sysroot/usr/include/gjs-1.0'}",
        *glib_cflags,
        str(ROOT / "tests/embedder/test_gjs_dropin_host.c"),
        f"-L{ROOT / 'build/adapters'}",
        f"-L{ROOT / 'target/release'}",
        f"-Wl,-rpath,{ROOT / 'build/adapters'}:{ROOT / 'target/release'}",
        "-lgjs_v8_compat",
        "-lgjs_v8_embed",
        *glib_libs,
        "-o",
        str(host_bin),
    ]
    subprocess.run(compile_cmd, check=True)

    ldd_out = subprocess.check_output(["ldd", str(host_bin)], text=True)
    zero_libgjs = "libgjs.so.0" not in ldd_out

    for eng in ("v8", "spidermonkey"):
        env = base_env(disable_portal=True, memory_gsettings=False)
        env["GJS_ENGINE"] = eng
        env["GJS_ADAPTER_DIR"] = str(ROOT / "build/adapters")
        t0 = time.perf_counter()
        p = subprocess.run(
            ["xvfb-run", "-a", str(host_bin), str(probe_js)],
            capture_output=True, text=True, env=env, timeout=25,
        )
        dt_ms = round((time.perf_counter() - t0) * 1000.0, 1)
        ok = p.returncode == 0 and "DROPIN_GNOME_OK=" in p.stdout and "GJS_DROPIN_HOST_PASS" in p.stdout and zero_libgjs
        print(f"  [D1-{eng}] libgjs_v8_compat.so (<gjs/gjs.h>, zero libgjs.so.0={zero_libgjs}): "
              f"{'PASS' if ok else 'FAIL'} ({dt_ms}ms)")
        if not ok:
            print(f"       detail: rc={p.returncode} out={p.stdout.strip()[:120]} err={p.stderr.strip()[:120]}")
        results.append((f"D1_dropin_compat_{eng}", f"Drop-in libgjs_v8_compat.so ({eng})", ok, dt_ms,
                        f"zero libgjs.so.0={zero_libgjs}"))

    # D2: Packaged v0.4.0 .deb extraction & live Ubuntu GNOME execution (fallback to 0.3.0 only if 0.4.0 is absent)
    deb_path = ROOT / "dist-stage/gjs-v8_0.4.0_amd64.deb"
    if not deb_path.is_file():
        fallback_deb = ROOT / "dist-stage/gjs-v8_0.3.0_amd64.deb"
        if fallback_deb.is_file():
            deb_path = fallback_deb
    deb_name = deb_path.name
    deb_ok = False
    deb_detail = f"missing {deb_name}"
    deb_ms = 0.0
    if deb_path.is_file():
        deb_root = tmp / "deb_root"
        subprocess.run(["dpkg-deb", "-x", str(deb_path), str(deb_root)], check=True)
        deb_bin = deb_root / "usr/bin/gjs-v8"
        deb_adapters = deb_root / "usr/lib/gjs-v8/adapters"
        deb_lib = deb_root / "usr/lib/gjs-v8"
        env = base_env(disable_portal=True, memory_gsettings=False)
        env["GJS_ADAPTER_DIR"] = str(deb_adapters)
        env["LD_LIBRARY_PATH"] = f"{deb_lib}:{env.get('LD_LIBRARY_PATH', '')}"
        t0 = time.perf_counter()
        p = subprocess.run(
            ["xvfb-run", "-a", str(deb_bin), "--engine=v8", "-m", str(probe_js)],
            capture_output=True, text=True, env=env, timeout=25,
        )
        deb_ms = round((time.perf_counter() - t0) * 1000.0, 1)
        deb_ok = p.returncode == 0 and "DROPIN_GNOME_OK=" in p.stdout
        deb_detail = p.stdout.strip().splitlines()[-1] if deb_ok else first_err_line(
            {"rc": p.returncode, "stdout": p.stdout, "stderr": p.stderr}
        )
    print(f"  [D2] Packaged {deb_name} live Ubuntu Adw+GSettings: "
          f"{'PASS' if deb_ok else 'FAIL'} ({deb_ms}ms) [{deb_detail}]")
    results.append(("D2_deb_package_v8", f"Packaged {deb_name} (V8)", deb_ok, deb_ms, deb_detail))
    return results


def write_report(host, suite_a, suite_b, suite_c, suite_d):
    lines = [
        "# GJS-V8 Live Ubuntu 25.10 GNOME 49 Validation Report",
        "",
        f"Generated: `{time.strftime('%Y-%m-%d %H:%M:%S %Z')}`",
        "",
        "## 1. Host Environment",
        "",
        "| Component | Detected Version / State |",
        "|---|---|",
        f"| OS | {host['os']} |",
        f"| System GJS Oracle | `{host['gjs']}` |",
        f"| GTK 4 (`gir1.2-gtk-4.0`) | `{host['gtk4']}` |",
        f"| libadwaita (`gir1.2-adw-1`) | `{host['adw1']}` |",
        f"| `gnome-shell-common` | `{host['gnome_shell_common']}` |",
        f"| `libmutter-17-0` | `{host['libmutter']}` |",
        f"| `/usr/bin/gnome-shell` binary | `{host['gnome_shell_bin']}` |",
        f"| Live User D-Bus | `{host['dbus_addr']}` |",
        "",
        "> **Scope Note**: The `/usr/bin/gnome-shell` compositor binary and `Shell`/`St`/`Shew` typelibs are not installed on this host (`gnome-shell-common 49.0` and 18 user-installed GNOME 49 Shell extensions are present). Therefore, this validation exercises live Ubuntu user D-Bus/dconf/portal integration, GTK 4.20 + libadwaita 1.8, Ubuntu GNOME typelibs, Ubuntu's real `/usr/share/gnome-shell/*.gresource` ESM bundles, and the real user-installed GNOME 49 extension `prefs.js` dialogs (with `GSETTINGS_BACKEND=memory` so user settings are never mutated).",
        "",
        "## 2. Suite A & B — Live Ubuntu Session, GNOME Typelibs & Real `.gresource` ESM Modules",
        "",
        "| Test | Description | `/usr/bin/gjs` 1.86 | `gjs-v8` (V8) | `gjs-v8` (SpiderMonkey) |",
        "|---|---|---|---|---|",
    ]
    for tid, desc, runs, passed in suite_a + suite_b:
        def cell(k):
            st = "PASS" if passed[k] else "FAIL"
            return f"**{st}** ({runs[k]['ms']} ms)"
        lines.append(f"| `{tid}` | {desc} | {cell('system_gjs')} | {cell('v8')} | {cell('spidermonkey')} |")

    oracle_esm_pass = sum(1 for r in suite_c if r["status"]["system_gjs"] == "PASS")
    v8_pass = sum(1 for r in suite_c if r["status"]["v8"] == "PASS")
    sm_pass = sum(1 for r in suite_c if r["status"]["spidermonkey"] == "PASS")
    legacy_cnt = sum(1 for r in suite_c if r["status"]["system_gjs"] == "LEGACY")

    lines += [
        "",
        "## 3. Suite C — Real User-Installed GNOME Shell 49 Extensions (`~/.local/share/gnome-shell/extensions/*/prefs.js`)",
        "",
        f"- **Total discovered**: {len(suite_c)} extensions (`{legacy_cnt}` pre-GNOME-45 legacy non-ESM)",
        f"- **Oracle (`/usr/bin/gjs` 1.86.0) PASS**: **{oracle_esm_pass}/{len(suite_c) - legacy_cnt}** ESM extensions",
        f"- **`gjs-v8 --engine=v8` PASS**: **{v8_pass}/{oracle_esm_pass}** of oracle-passing extensions",
        f"- **`gjs-v8 --engine=spidermonkey` PASS**: **{sm_pass}/{oracle_esm_pass}** of oracle-passing extensions",
        "",
        "| Extension UUID | `/usr/bin/gjs` 1.86 | `gjs-v8` (V8) | `gjs-v8` (SpiderMonkey) | Notes / Gap |",
        "|---|---|---|---|---|",
    ]
    for r in suite_c:
        note = ""
        if r["status"]["v8"] == "PASS" and r["status"]["spidermonkey"] == "PASS":
            note = f"OK (V8 {r['detail']['v8']}, SM {r['detail']['spidermonkey']})"
        elif r["status"]["system_gjs"] == "LEGACY":
            note = "Pre-GNOME-45 non-ESM extension"
        elif r["status"]["system_gjs"] == "FAIL":
            note = f"Oracle also fails: `{r['detail']['system_gjs']}`"
        else:
            note = f"V8: `{r['detail']['v8']}`"
        lines.append(
            f"| `{r['uuid']}` | **{r['status']['system_gjs']}** | **{r['status']['v8']}** | **{r['status']['spidermonkey']}** | {note} |"
        )

    lines += [
        "",
        "## 4. Suite D — Drop-In `libgjs_v8_compat.so` (`<gjs/gjs.h>`) & Packaged `v0.4.0` `.deb`",
        "",
        "| Check | Description | Result | Time | Detail |",
        "|---|---|---|---|---|",
    ]
    for cid, desc, ok, ms, det in suite_d:
        lines.append(f"| `{cid}` | {desc} | **{'PASS' if ok else 'FAIL'}** | {ms} ms | `{det}` |")

    report_path = ROOT / "docs/ubuntu-gnome-validation.md"
    report_path.write_text("\n".join(lines) + "\n")
    print(f"\nWrote report: {report_path}")


def main():
    host = detect_host_info()
    print(f"Host: {host['os']} | {host['gjs']} | GTK4={host['gtk4']} | Adw={host['adw1']} | gnome-shell={host['gnome_shell_bin']}")
    tmp = Path(tempfile.mkdtemp(prefix="gjs_v8_gnome_val_"))
    try:
        suite_a = run_suite_a(tmp)
        suite_b = run_suite_b(tmp)
        suite_c = run_suite_c(tmp)
        suite_d = run_suite_d(tmp)
        write_report(host, suite_a, suite_b, suite_c, suite_d)

        core_ok = (
            all(all(p.values()) for _, _, _, p in suite_a)
            and all(all(p.values()) for _, _, _, p in suite_b)
            and all(ok for _, _, ok, _, _ in suite_d)
        )
        oracle_c = sum(1 for r in suite_c if r["status"]["system_gjs"] == "PASS")
        v8_c = sum(1 for r in suite_c if r["status"]["v8"] == "PASS")
        sm_c = sum(1 for r in suite_c if r["status"]["spidermonkey"] == "PASS")
        print(f"\nSUMMARY: Suite A+B+D={'ALL PASS' if core_ok else 'FAIL'} | "
              f"Suite C User Extensions: V8={v8_c}/{oracle_c}, SM={sm_c}/{oracle_c} (of oracle-passing)")
        return 0 if core_ok else 1
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
