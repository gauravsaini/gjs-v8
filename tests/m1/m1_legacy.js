const GLib = imports.gi.GLib;
print('legacy_glib=' + GLib.MAJOR_VERSION + '.' + GLib.MINOR_VERSION);
const loop = new GLib.MainLoop(null, false);
GLib.timeout_add(GLib.PRIORITY_DEFAULT, 5, () => {
    print('legacy_timer=ok');
    loop.quit();
    return GLib.SOURCE_REMOVE;
});
loop.run();
print('LEGACY_COMPLETE');
